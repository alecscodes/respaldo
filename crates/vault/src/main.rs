//! The vault receives, stores and serves backups. Machines have no way to delete or replace data.

mod auth;
mod runs;
mod store;

use anyhow::{Context, bail, ensure};
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use clap::Parser;
use respaldo_protocol::{TERMS, now_ms, valid_name};
use serde::Deserialize;
use std::{
    collections::HashMap,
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
}

struct Vault {
    data: PathBuf,
    restic: PathBuf,
    config: Config,
    started: u64,
    nonces: auth::Nonces,
    runs: runs::Runs,
    uploads: store::Uploads,
}

impl Vault {
    fn repo(&self, app: &str) -> PathBuf {
        self.data.join("apps").join(app)
    }
}

type Fail = (StatusCode, &'static str);
type Res<T> = Result<T, Fail>;

const fn deny(why: &'static str) -> Fail {
    (StatusCode::FORBIDDEN, why)
}

fn io(e: std::io::Error) -> Fail {
    eprintln!("storage error: {e}");
    match e.kind() {
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => {
            (StatusCode::INSUFFICIENT_STORAGE, "the server is out of space")
        }
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "storage error"),
    }
}

async fn handle(State(vault): State<Arc<Vault>>, request: Request) -> Response {
    let (method, uri) = (request.method().clone(), request.uri().clone());
    route(&vault, request).await.unwrap_or_else(|(code, why)| {
        if code == StatusCode::FORBIDDEN {
            eprintln!("refused {method} {uri}: {why}");
        }
        (code, why).into_response()
    })
}

async fn route(vault: &Arc<Vault>, request: Request) -> Res<Response> {
    const BAD_PATH: Fail = (StatusCode::BAD_REQUEST, "bad path");
    let (method, uri, headers) = (request.method().clone(), request.uri().clone(), request.headers().clone());
    let parts: Vec<&str> = uri.path().split('/').filter(|p| !p.is_empty()).collect();
    let (app, rest) = parts.split_first().ok_or(BAD_PATH)?;
    if !valid_name(app) {
        return Err(BAD_PATH);
    }
    let caller = auth::check(vault, &method, &uri.to_string(), app, &headers)?;
    let repo = vault.repo(app);

    match (&method, rest) {
        (&Method::POST, []) => {
            create(&repo).await?;
            Ok(StatusCode::OK.into_response())
        }
        (&Method::POST, ["run", "begin"]) => runs::begin(vault, app, &caller.machine).await,
        (&Method::POST, ["run", "finish", snapshot]) if is_hash(snapshot) => {
            runs::finish(vault, app, &caller.machine, snapshot).await
        }
        (&Method::GET, [kind]) if KINDS.contains(kind) => store::list(repo.join(kind)).await,
        (_, ["config"]) => file(vault, app, &caller, request, &headers, "config", repo.join("config"), None).await,
        (_, [kind, name]) if KINDS.contains(kind) && is_hash(name) => {
            let folder = if *kind == "data" { repo.join(kind).join(&name[..2]) } else { repo.join(kind) };
            file(vault, app, &caller, request, &headers, kind, folder.join(name), Some(name)).await
        }
        _ => Err(BAD_PATH),
    }
}

#[allow(clippy::too_many_arguments)]
async fn file(
    vault: &Vault,
    app: &str,
    caller: &auth::Caller,
    request: Request,
    headers: &HeaderMap,
    kind: &str,
    path: PathBuf,
    name: Option<&str>,
) -> Res<Response> {
    match *request.method() {
        Method::HEAD => store::size(&path).await,
        Method::GET => store::read(&path, headers.get(header::RANGE).and_then(|v| v.to_str().ok())).await,
        // Restic removes its own lock when it is done. Nothing else can go.
        Method::DELETE if kind == "locks" => {
            fs::remove_file(&path).await.map_err(|_| (StatusCode::NOT_FOUND, "not found"))?;
            Ok(StatusCode::OK.into_response())
        }
        Method::DELETE => Err(deny("machines cannot delete")),
        Method::POST => {
            if name.is_some_and(|n| n != caller.body) {
                return Err((StatusCode::BAD_REQUEST, "the name is not the hash of the content"));
            }
            match kind {
                // Backup data is only accepted from the machine whose run is open.
                "data" | "index" | "snapshots" => vault.runs.require(vault, app, &caller.machine).await?,
                "keys" if fs::try_exists(vault.repo(app).join("config")).await.map_err(io)? => {
                    return Err(deny("machines cannot add keys"));
                }
                _ => {}
            }
            store::write(vault, &path, &caller.body, request.into_body()).await
        }
        _ => Err((StatusCode::METHOD_NOT_ALLOWED, "method not allowed")),
    }
}

async fn create(repo: &Path) -> Res<()> {
    if !fs::try_exists(repo.join("config")).await.map_err(io)? {
        // Without a config there are no backups, only the key of an `init` that was cut short.
        match fs::remove_dir_all(repo.join("keys")).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
            _ => {}
        }
    }
    for kind in KINDS {
        fs::create_dir_all(repo.join(kind)).await.map_err(io)?;
    }
    for i in 0..=255u8 {
        fs::create_dir_all(repo.join(format!("data/{i:02x}"))).await.map_err(io)?;
    }
    Ok(())
}

fn is_hash(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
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
    let vault = Vault {
        uploads: store::Uploads::reset(&data)?,
        data,
        restic: args.restic,
        config,
        started: now_ms(),
        nonces: Default::default(),
        runs: Default::default(),
    };
    let listener = tokio::net::TcpListener::bind(&args.listen).await?;
    println!("listening on {}", listener.local_addr()?);
    axum::serve(listener, Router::new().fallback(handle).with_state(Arc::new(vault))).await?;
    Ok(())
}
