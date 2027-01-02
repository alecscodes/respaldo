//! The vault receives, stores and serves backups. Machines have no way to delete or replace data.

mod admin;
mod archives;
mod auth;
mod catalogue;
mod check;
mod download;
mod link;
mod maintenance;
mod offsite;
mod registry;
mod retention;
mod runs;
mod settings;
mod space;
mod store;
mod tickets;

use anyhow::{Context, bail, ensure};
use auth::Caller;
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{Method, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use clap::Parser;
use registry::{Book, sure};
use respaldo_protocol::{
    Answer, H_SERVER, Hello, Plan, Schedule, TERMS, account, now_ms, sha256_hex, valid_hash, valid_id, warn,
};
use serde::Serialize;
use settings::{App, Config};
use std::{
    collections::HashMap,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicU64},
    time::SystemTime,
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
    /// JSON file with the machines and the apps. The vault makes it, with the passwords of the apps beside it
    #[arg(long)]
    config: Option<PathBuf>,
    /// Socket for the panel. Whoever can open it can see and change everything except delete at once
    #[arg(long)]
    panel: Option<PathBuf>,
    /// Folder in which the panel leaves a copy of its data. It becomes a part of the off-site copy
    #[arg(long)]
    panel_data: Option<PathBuf>,
    /// Get everything back from this off-site copy, into empty folders, and stop. The recovery password is in
    /// RESPALDO_RECOVERY_PASSWORD, and the keys of the other place are in the variables of restic
    #[arg(long)]
    recover: Option<String>,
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

struct Vault {
    /// Held until the vault and every restic it started have stopped, even after a sudden stop. Two at
    /// once on one folder would remove each other's work.
    lock: std::fs::File,
    data: PathBuf,
    restic: PathBuf,
    settings: settings::Settings,
    /// Machines that ask to be let in.
    links: link::Links,
    /// When each machine was heard last, since the start.
    seen: std::sync::Mutex<HashMap<String, u64>>,
    /// When the vault began, or earlier if its clock was fast then.
    started: AtomicU64,
    nonces: auth::Nonces,
    runs: runs::Runs,
    registry: registry::Registry,
    downloads: download::Downloads,
    uploading: archives::Uploading,
    offsite: offsite::Offsite,
    /// The folder in which the panel leaves a copy of its data.
    panel_data: Option<PathBuf>,
    /// Held while the vault cleans up.
    cleaning: tokio::sync::Mutex<()>,
    /// What was last said about the space of each app.
    notices: std::sync::Mutex<HashMap<String, Option<space::Notice>>>,
    /// The space that each app used when it was measured last.
    spaces: std::sync::Mutex<HashMap<String, space::Space>>,
    /// How much each app receives now.
    arriving: std::sync::Mutex<HashMap<String, u64>>,
    /// The space that each app used after the last time its data was cleaned up.
    pruned: std::sync::Mutex<HashMap<String, u64>>,
    uploads: store::Uploads,
}

impl Vault {
    fn repo(&self, app: &str) -> PathBuf {
        self.data.join("apps").join(app)
    }

    /// Also when the disk has lost the config, because setting the app up again would delete the key of its backups.
    async fn is_set_up(&self, app: &str) -> bool {
        self.repo(app).join("config").exists()
            || self.registry.read(app, |book| !book.used().is_empty()).await == Ok(true)
    }

    fn password_file(&self, app: &str) -> anyhow::Result<PathBuf> {
        let config = self.settings.now();
        let app = config.apps.get(app).context("there is no such app")?;
        Ok(self.settings.path(&app.password_file))
    }

    /// Signed, so that the machine knows that this server said it, and about this request.
    fn answer(&self, caller: &Caller, value: &impl Serialize) -> Response {
        self.signed(caller, serde_json::to_string(value).expect("plain data"))
    }

    /// Also for a piece of data. Otherwise somebody between the machine and the vault could say that it has
    /// arrived, and throw it away.
    fn done(&self, caller: &Caller) -> Response {
        self.signed(caller, String::new())
    }

    fn signed(&self, caller: &Caller, body: String) -> Response {
        let answer = Answer { nonce: &caller.nonce, body_hash: &sha256_hex(body.as_bytes()) };
        ([(H_SERVER, answer.sign(&self.settings.key))], body).into_response()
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
const BAD_PATH: Fail = (StatusCode::BAD_REQUEST, "bad path");
const BAD_REQUEST: Fail = (StatusCode::BAD_REQUEST, "bad request");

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
    let mut body = store::Incoming::new(body);
    // On its own task, because a machine that hangs up must not stop the vault between two steps.
    let answer = tokio::spawn(async move {
        let answer = route(&vault, &parts, &mut body).await;
        body.skip().await;
        answer.unwrap_or_else(|(code, why)| {
            if code == StatusCode::FORBIDDEN {
                // Without the ticket of a browser.
                let shown = if parts.uri.path().starts_with("/-/") { 3 } else { usize::MAX };
                let path = parts.uri.path().split('/').take(shown).collect::<Vec<_>>().join("/");
                warn(format!("refused {} {path}: {why}", parts.method));
            }
            (code, why).into_response()
        })
    });
    answer.await.expect("the task does not panic")
}

async fn route(vault: &Arc<Vault>, request: &Parts, body: &mut store::Incoming) -> Res<Response> {
    let parts: Vec<&str> = request.uri.path().split('/').filter(|p| !p.is_empty()).collect();
    let (app, rest) = parts.split_first().ok_or(BAD_PATH)?;
    if *app == "-" {
        return route_machine(vault, request, rest, body).await;
    }
    if !valid_id(app) {
        return Err(BAD_PATH);
    }
    let caller = auth::check(vault, request)?;
    if (&request.method, rest) == (&Method::POST, &[]) && vault.settings.now().may_create(&caller.machine, app) {
        add(vault, app, Some(&caller.machine)).await?;
    }
    if vault.settings.now().may_create(&caller.machine, app) {
        return Err((StatusCode::NOT_FOUND, "this app is not on the server yet. Add it with `respaldo init`"));
    }
    if !vault.settings.now().may_use(&caller.machine, app) {
        return Err(deny("this machine may not use this app. Its owner can allow that in the panel"));
    }
    if vault.registry.read(app, |book| book.removed).await? {
        return Err(deny("this app was removed from the server"));
    }
    let repo = vault.repo(app);

    let (kind, path) = match (&request.method, rest) {
        (&Method::POST, []) => return create(vault, app, &caller).await,
        (&Method::POST, ["run", "begin"]) => {
            return Ok(match runs::begin(vault, app, &caller, body).await? {
                Some(number) => vault.answer(&caller, &number),
                None => (StatusCode::ACCEPTED, vault.done(&caller)).into_response(),
            });
        }
        (&Method::POST, ["run", "finish"]) => {
            runs::finish(vault, app, &caller, body).await?;
            let notices = maintenance::notices(vault, app, space::measure(vault, app).await.ok()).await;
            let notice = notices.into_iter().map(|notice| notice.text).reduce(|a, b| format!("{a}. {b}"));
            maintenance::clean_now(vault, app);
            return Ok(vault.answer(&caller, &serde_json::json!({ "notice": notice })));
        }
        (&Method::POST, ["backups", number, "keep"]) => {
            let number = number.parse().map_err(|_| BAD_PATH)?;
            vault.registry.change(vault, app, |book| book.keep(number)).await?;
            return Ok(vault.done(&caller));
        }
        (&Method::GET, ["backups"]) => {
            // After the disk was not mounted, "no backups yet" would be a false answer.
            runs::require_app(vault, app).await?;
            let backups = vault.registry.read(app, |book| book.backups.clone()).await?;
            return Ok(vault.answer(&caller, &backups));
        }
        (&Method::GET, ["access"]) => return Ok(vault.answer(&caller, &link::access(vault, app).await?)),
        (&Method::POST, ["schedule"]) => {
            let at = serde_json::from_str(&runs::read_text(body, &caller).await?)
                .map_err(|_| (StatusCode::BAD_REQUEST, "these are not times of the day"))?;
            vault.registry.change(vault, app, sure(|book| book.choice.at = at)).await?;
            return Ok(vault.done(&caller));
        }
        (&Method::GET, [kind]) if KINDS.contains(kind) => {
            vault.runs.reading(app, &caller.machine)?;
            let list = vault.signed(&caller, store::list(repo.join(kind)).await?);
            return Ok(([(header::CONTENT_TYPE, "application/vnd.x.restic.rest.v2")], list).into_response());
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
            let exists = vault.is_set_up(app).await;
            match kind {
                "keys" if exists => return Err(deny("machines cannot add keys")),
                "config" if exists => {} // a retry after a lost answer, or refused by the store
                "snapshots" => vault.runs.require_open_for_snapshot(app, &caller.machine)?,
                _ => vault.runs.require_open(app, &caller.machine)?,
            }
            space::require_account(vault, app)?;
            let length =
                request.headers.get(header::CONTENT_LENGTH).and_then(|length| length.to_str().ok()?.parse().ok());
            let size = length.ok_or((StatusCode::LENGTH_REQUIRED, "say how much you send"))?;
            let _arriving = space::Arriving::new(vault, app, size)?;
            store::write(vault, &path, &caller.body_hash, body).await?;
            space::grew(vault, app, size);
            if kind == "config" && !exists {
                vault.runs.clear(app); // the app is ready, for every machine
            }
            Ok(vault.done(&caller))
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

/// What is not about one app. No app has the name `-`.
async fn route_machine(
    vault: &Arc<Vault>,
    request: &Parts,
    rest: &[&str],
    body: &mut store::Incoming,
) -> Res<Response> {
    match (&request.method, rest) {
        (&Method::POST, ["link"]) => {
            let caller = auth::check_guest(vault, request)?;
            let hello = Hello::parse(&runs::read_text(body, &caller).await?).ok_or(BAD_REQUEST)?;
            // The proxy in front of the vault adds the last address, some in a header of its own.
            let list = request.headers.get_all("x-forwarded-for").iter().next_back();
            let address = list.and_then(|list| list.to_str().ok()?.rsplit(',').next());
            let greeting = link::hello(vault, &caller.machine, hello, address.unwrap_or_default().trim()).await?;
            Ok(vault.answer(&caller, &greeting))
        }
        // For a browser. The name at the end is only for the person who sees the address.
        (&Method::GET, ["files", ticket, _name]) => download::serve(vault, ticket, &request.headers).await,
        // For a browser too. It shows a ticket of the panel, and the hash of the piece that it sends.
        (&Method::GET, ["uploads", ticket]) => Ok(Json(archives::show(vault, ticket).await?).into_response()),
        (&Method::PUT, ["uploads", ticket, piece]) => {
            archives::receive(vault, ticket, piece.parse().map_err(|_| BAD_PATH)?, &request.headers, body).await?;
            Ok(StatusCode::OK.into_response())
        }
        (&Method::POST, ["report"]) => {
            let caller = auth::check(vault, request)?;
            let text = runs::read_text(body, &caller).await?;
            serde_json::from_str::<serde_json::Value>(&text).map_err(|_| BAD_REQUEST)?;
            let path = report_path(&vault.data, &caller.machine);
            if fs::read_to_string(&path).await.ok().is_none_or(|last| last != text) {
                vault.require_same_folder();
                store::replace(&path, text.as_bytes()).await.map_err(io)?;
            } else {
                // The time of the file says when the machine was here, also after a restart.
                let touch = std::fs::File::open(&path).and_then(|file| file.set_modified(SystemTime::now()));
                touch.map_err(io)?;
            }
            let (mut plan, config) = (Plan::default(), vault.settings.now());
            for app in &config.machines.get(&caller.machine).ok_or(settings::NO_MACHINE)?.apps {
                let schedule =
                    |book: &Book| Schedule { at: book.choice.at.clone(), now: book.asked.contains(&caller.machine) };
                plan.apps.insert(app.clone(), vault.registry.read(app, schedule).await?);
            }
            Ok(vault.answer(&caller, &plan))
        }
        _ => Err(BAD_PATH),
    }
}

/// What a machine last said about itself. The panel shows it, and the vault never looks inside.
fn report_path(data: &Path, machine: &str) -> PathBuf {
    data.join("state").join(format!("{machine}.report"))
}

/// Adds an app, for a machine of the same account or for the owner. The vault makes the password, so that the
/// owner can open the files in the panel, and still has them if the machine is lost.
async fn add(vault: &Vault, app: &str, machine: Option<&str>) -> Res<()> {
    /// More are a mistake, or a machine that wants to fill the disk with empty apps.
    const MOST_APPS: usize = 200;
    // Nobody knows the password of a folder that is not in the settings.
    if fs::try_exists(vault.repo(app)).await.map_err(io)? {
        return Err((StatusCode::CONFLICT, "there is an old folder with the name of this app on the server"));
    }
    // An old app of this name may be on its way out, and would take the new password with it.
    vault.runs.require_not_closed(app)?;
    let has_room = |config: &Config| {
        let apps = config.apps.keys().filter(|id| account(id) == account(app)).count();
        (apps < MOST_APPS).then_some(()).ok_or((StatusCode::CONFLICT, "this account has too many apps"))
    };
    has_room(&vault.settings.now())?;
    let add = |config: &mut Config| {
        has_room(config)?;
        if machine.is_some_and(|machine| !config.may_create(machine, app)) {
            return Err(deny("not an app of this machine"));
        }
        // Here only one at a time makes it. Two could otherwise get different ones.
        let password_file = vault.settings.new_password(app).map_err(io)?;
        config.apps.insert(app.into(), App { password_file });
        if let Some(machine) = machine {
            config.machines.get_mut(machine).ok_or(settings::NO_MACHINE)?.apps.push(app.into());
        }
        Ok(())
    };
    // The book first, because everybody expects one for each app in the settings.
    vault.registry.create(&vault.data, app).await?;
    vault.settings.change(vault, add).await
}

async fn create(vault: &Vault, app: &str, caller: &Caller) -> Res<Response> {
    let repo = vault.repo(app);
    if vault.is_set_up(app).await {
        return Err((StatusCode::CONFLICT, "this app is already set up"));
    }
    vault.runs.open_new(app, caller)?;
    remove_keys(vault, app).await.map_err(io)?;
    vault.registry.create(&vault.data, app).await?;
    for kind in KINDS {
        fs::create_dir_all(repo.join(kind)).await.map_err(io)?;
    }
    for i in 0..=255u8 {
        fs::create_dir_all(repo.join(format!("data/{i:02x}"))).await.map_err(io)?;
    }
    // From here on its data counts for the limit of the account.
    space::measure(vault, app).await.map_err(io)?;
    Ok(vault.done(caller))
}

/// Without a config there are no backups, only the key of an `init` that was cut short.
async fn remove_keys(vault: &Vault, app: &str) -> std::io::Result<()> {
    match fs::remove_dir_all(vault.repo(app).join("keys")).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn lock_path(data: &Path) -> PathBuf {
    data.join("lock")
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
    let (data, config) = (std::path::absolute(data)?, std::path::absolute(config)?);
    // SAFETY: this only changes a number of this process. All that it makes is for its own user, because the names
    // of files can be private too.
    unsafe { libc::umask(0o077) };
    for folder in ["apps", "state"] {
        std::fs::create_dir_all(data.join(folder))?;
    }
    let lock = std::fs::File::options().read(true).write(true).create(true).truncate(true).open(lock_path(&data))?;
    ensure!(
        lock.try_lock().is_ok(),
        "another respaldo-vault, or a restic that it started, already uses {}",
        data.display()
    );
    let (recover, unfinished) = (args.recover.is_some(), data.join(offsite::UNFINISHED));
    ensure!(recover || !unfinished.exists(), "the recovery of this server did not end. Start it again with --recover");
    let mut is_whole = true;
    if let Some(repository) = args.recover {
        is_whole =
            offsite::restore(repository, args.restic.clone(), &data, &config, args.panel_data.as_deref()).await?;
    }
    let settings = settings::Settings::load(&config, &data)?;
    let offsite = offsite::Offsite::load(&config)?;
    let config = settings.now();
    let vault = Vault {
        lock,
        runs: runs::Runs::load(&data, config.apps.keys())?,
        registry: registry::Registry::load(&data, config.apps.keys())?,
        uploads: store::Uploads::reset(&data)?,
        data,
        restic: args.restic,
        settings,
        links: Default::default(),
        seen: Default::default(),
        started: now_ms().into(),
        nonces: Default::default(),
        downloads: Default::default(),
        uploading: Default::default(),
        offsite,
        panel_data: args.panel_data,
        cleaning: Default::default(),
        notices: Default::default(),
        spaces: Default::default(),
        arriving: Default::default(),
        pruned: Default::default(),
    };
    let vault = Arc::new(vault);
    if recover {
        is_whole &= offsite::tidy_after_restore(&vault).await;
        std::fs::remove_file(unfinished)?;
        let what =
            if is_whole { "Everything is back" } else { "The server is back, but not everything in it: see above" };
        println!("{what}. Start the vault without --recover");
        return Ok(());
    }
    admin::listen(&vault, args.panel.as_deref())?;
    tokio::spawn(maintenance::every_hour(vault.clone()));
    tokio::spawn(archives::work(vault.clone()));
    tokio::spawn(check::every_day(vault.clone()));
    tokio::spawn(offsite::work(vault.clone()));
    let listener = tokio::net::TcpListener::bind(&args.listen).await?;
    println!("listening on {}", listener.local_addr()?);
    axum::serve(listener, Router::new().fallback(handle).with_state(vault)).await?;
    Ok(())
}
