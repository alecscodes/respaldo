//! The vault receives, stores and serves backups. Machines have no way to delete or replace data.

mod admin;
mod auth;
mod maintenance;
mod registry;
mod retention;
mod runs;
mod space;
mod store;

use anyhow::{Context, bail, ensure};
use auth::Caller;
use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use clap::Parser;
use respaldo_protocol::{TERMS, now_ms, valid_hash, valid_name, warn};
use serde::Deserialize;
use std::{
    collections::HashMap,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::fs;

const KINDS: [&str; 5] = ["data", "index", "keys", "locks", "snapshots"];

#[derive(Parser)]
#[command(
    name = "respaldo-vault",
    version,
    about,
    after_help = "Free to use, not for sale. Provided as is, without warranty: you use it at your own risk."
)]
struct Args {
    /// Folder that holds the backups
    #[arg(long)]
    data: Option<PathBuf>,
    /// JSON file with the machines and the apps they may write to
    #[arg(long)]
    config: Option<PathBuf>,
    /// Address to listen on. Put an HTTPS proxy in front of it
    #[arg(long, default_value = "127.0.0.1:8900")]
    listen: String,
    /// Confirm that you have read LICENSE and DISCLAIMER.md, have checked the code, and accept them
    #[arg(long, env = "RESPALDO_ACCEPT_TERMS", value_parser = clap::builder::FalseyValueParser::new())]
    accept_terms: bool,
    /// Print the license and the disclaimer
    #[arg(long, exclusive = true)]
    terms: bool,
    /// The restic program
    #[arg(long, default_value = "restic")]
    restic: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    machines: HashMap<String, Machine>,
    apps: HashMap<String, AppConfig>,
    /// For the apps that do not have their own.
    #[serde(default)]
    retention: retention::Policy,
    /// How much the backups of an app may use, for the apps that do not have their own limit.
    limit_mb: Option<u64>,
    /// Space on the disk that new backups may not use. The vault needs some to delete old ones.
    reserve_mb: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Machine {
    public: String,
    apps: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppConfig {
    password_file: PathBuf,
    retention: Option<retention::Policy>,
    limit_mb: Option<u64>,
}

struct Vault {
    /// Held until the vault and every restic it started have stopped, even after a sudden stop. Two at
    /// once on one folder would remove each other's work.
    lock: std::fs::File,
    data: PathBuf,
    restic: PathBuf,
    config: Config,
    started: u64,
    nonces: auth::Nonces,
    runs: runs::Runs,
    registry: registry::Registry,
    /// Held while the vault cleans up.
    cleaning: tokio::sync::Mutex<()>,
    /// What was last said about the space of each app.
    notices: std::sync::Mutex<HashMap<String, Option<String>>>,
    /// The space that each app used after the last time its data was cleaned up.
    pruned: std::sync::Mutex<HashMap<String, u64>>,
    uploads: store::Uploads,
}

impl Vault {
    fn repo(&self, app: &str) -> PathBuf {
        self.data.join("apps").join(app)
    }

    /// Stops the vault when another disk was mounted over its folder. What it knows is not about the backups
    /// on that disk, and writing it there would destroy them.
    fn require_same_folder(&self) {
        let id = |file: std::io::Result<std::fs::Metadata>| file.map(|file| (file.dev(), file.ino())).ok();
        if id(self.lock.metadata()) != id(std::fs::metadata(lock_path(&self.data))) {
            warn(format!("{} is not the folder it was at the start. Start the vault again", self.data.display()));
            std::process::exit(1);
        }
    }
}

type Fail = (StatusCode, &'static str);
type Res<T> = Result<T, Fail>;

const fn deny(why: &'static str) -> Fail {
    (StatusCode::FORBIDDEN, why)
}

fn io(e: std::io::Error) -> Fail {
    warn(format!("storage error: {e}"));
    match e.kind() {
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => {
            (StatusCode::INSUFFICIENT_STORAGE, "the server is out of space")
        }
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "storage error"),
    }
}

async fn handle(State(vault): State<Arc<Vault>>, request: Request) -> Response {
    vault.require_same_folder();
    let (parts, body) = request.into_parts();
    // On its own task, because a machine that hangs up must not stop the vault between two steps.
    let answer = tokio::spawn(async move {
        route(&vault, &parts, body).await.unwrap_or_else(|(code, why)| {
            if code == StatusCode::FORBIDDEN {
                warn(format!("refused {} {}: {why}", parts.method, parts.uri));
            }
            (code, why).into_response()
        })
    });
    answer.await.expect("the task does not panic")
}

async fn route(vault: &Arc<Vault>, request: &Parts, body: Body) -> Res<Response> {
    const BAD_PATH: Fail = (StatusCode::BAD_REQUEST, "bad path");
    let parts: Vec<&str> = request.uri.path().split('/').filter(|p| !p.is_empty()).collect();
    let (app, rest) = parts.split_first().ok_or(BAD_PATH)?;
    if !valid_name(app) {
        return Err(BAD_PATH);
    }
    let caller = auth::check(vault, request, app)?;
    let repo = vault.repo(app);

    let (kind, path) = match (&request.method, rest) {
        (&Method::POST, []) => return create(vault, app, &caller).await,
        (&Method::POST, ["run", "begin"]) => {
            return Ok(match runs::begin(vault, app, &caller, body).await? {
                Some(number) => number.to_string().into_response(),
                None => StatusCode::ACCEPTED.into_response(),
            });
        }
        (&Method::POST, ["run", "finish"]) => {
            runs::finish(vault, app, caller, body).await?;
            let notice = maintenance::notice(vault, app).await;
            maintenance::clean_now(vault, app);
            return Ok(serde_json::json!({ "notice": notice }).to_string().into_response());
        }
        (&Method::POST, ["backups", number, "keep"]) => {
            let number = number.parse().map_err(|_| BAD_PATH)?;
            vault.registry.change(vault, app, |book| book.keep(number)).await?;
            return Ok(StatusCode::OK.into_response());
        }
        (&Method::GET, ["backups"]) => {
            // After the disk was not mounted, "no backups yet" would be a false answer.
            runs::require_app(vault, app).await?;
            return Ok(vault.registry.list(app).await?.into_response());
        }
        (&Method::GET, [kind]) if KINDS.contains(kind) => {
            vault.runs.reading(app, &caller.machine)?;
            return store::list(repo.join(kind)).await;
        }
        (_, ["config"]) => ("config", repo.join("config")),
        (_, [kind, name]) if KINDS.contains(kind) && valid_hash(name) => {
            if request.method == Method::POST && *name != caller.body_hash {
                return Err((StatusCode::BAD_REQUEST, "the name is not the hash of the content"));
            }
            let folder = if *kind == "data" { repo.join(kind).join(&name[..2]) } else { repo.join(kind) };
            (*kind, folder.join(name))
        }
        _ => return Err(BAD_PATH),
    };
    if request.method == Method::GET {
        vault.runs.reading(app, &caller.machine)?;
    }
    match request.method {
        Method::HEAD => store::size(&path).await,
        Method::GET => {
            store::read(&path, request.headers.get(header::RANGE).and_then(|range| range.to_str().ok())).await
        }
        Method::POST => {
            let exists = fs::try_exists(repo.join("config")).await.map_err(io)?;
            match kind {
                "keys" if exists => return Err(deny("machines cannot add keys")),
                "config" if exists => {} // a retry after a lost answer, or refused by the store
                _ => vault.runs.require_open(app, &caller.machine)?,
            }
            let answer = store::write(vault, &path, &caller.body_hash, body).await?;
            if kind == "config" && !exists {
                vault.runs.clear(app); // the app is ready, for every machine
            }
            Ok(answer)
        }
        // Restic removes its own lock when it is done. Nothing else can go.
        Method::DELETE if kind == "locks" => {
            vault.runs.require_open(app, &caller.machine)?;
            fs::remove_file(&path).await.map_err(|_| (StatusCode::NOT_FOUND, "not found"))?;
            Ok(StatusCode::OK.into_response())
        }
        Method::DELETE => Err(deny("machines cannot delete")),
        _ => Err((StatusCode::METHOD_NOT_ALLOWED, "method not allowed")),
    }
}

async fn create(vault: &Vault, app: &str, caller: &Caller) -> Res<Response> {
    let repo = vault.repo(app);
    if fs::try_exists(repo.join("config")).await.map_err(io)? {
        return Err((StatusCode::CONFLICT, "this app is already set up"));
    }
    vault.runs.open_new(app, caller)?;
    // Without a config there are no backups, only the key of an `init` that was cut short.
    match fs::remove_dir_all(repo.join("keys")).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
        _ => {}
    }
    vault.registry.create(&vault.data, app).await?;
    for kind in KINDS {
        fs::create_dir_all(repo.join(kind)).await.map_err(io)?;
    }
    for i in 0..=255u8 {
        fs::create_dir_all(repo.join(format!("data/{i:02x}"))).await.map_err(io)?;
    }
    Ok(StatusCode::OK.into_response())
}

fn lock_path(data: &Path) -> PathBuf {
    data.join("lock")
}

fn load(path: &Path) -> anyhow::Result<Config> {
    let text = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let config: Config = serde_json::from_slice(&text).with_context(|| format!("cannot parse {}", path.display()))?;
    for name in config.apps.keys().chain(config.machines.keys()) {
        ensure!(valid_name(name), "{name:?} is not a valid name: use a-z, 0-9 and dashes");
    }
    for (id, machine) in &config.machines {
        for app in &machine.apps {
            ensure!(config.apps.contains_key(app), "machine {id} refers to the unknown app {app}");
        }
    }
    Ok(config)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    if args.terms {
        println!("{TERMS}");
        return Ok(());
    }
    let (Some(data), Some(config)) = (args.data, args.config) else { bail!("--data and --config are required") };
    ensure!(
        args.accept_terms,
        "Respaldo is free to use and not for sale. It comes without any warranty, and you use it at your own risk.\n\
         Read the terms with `respaldo-vault --terms` and check the code. If you accept them, start again with \
         --accept-terms or RESPALDO_ACCEPT_TERMS=yes. If you do not, do not use Respaldo."
    );
    let config = load(&config)?;
    for folder in ["apps", "state"] {
        std::fs::create_dir_all(data.join(folder))?;
    }
    let lock = std::fs::File::options().read(true).write(true).create(true).truncate(true).open(lock_path(&data))?;
    ensure!(
        lock.try_lock().is_ok(),
        "another respaldo-vault, or a restic that it started, already uses {}",
        data.display()
    );
    let vault = Vault {
        lock,
        runs: runs::Runs::load(&data, config.apps.keys())?,
        registry: registry::Registry::load(&data, config.apps.keys())?,
        uploads: store::Uploads::reset(&data)?,
        data,
        restic: args.restic,
        config,
        started: now_ms(),
        nonces: Default::default(),
        cleaning: Default::default(),
        notices: Default::default(),
        pruned: Default::default(),
    };
    let vault = Arc::new(vault);
    admin::listen(vault.clone())?;
    tokio::spawn(maintenance::every_hour(vault.clone()));
    let listener = tokio::net::TcpListener::bind(&args.listen).await?;
    println!("listening on {}", listener.local_addr()?);
    axum::serve(listener, Router::new().fallback(handle).with_state(vault)).await?;
    Ok(())
}
