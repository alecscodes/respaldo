//! What only the owner of the server may do. The panel has a socket of its own, which cannot delete anything at
//! once: `curl --unix-socket <data>/admin/socket http://vault/site/space`

use crate::{
    Fail, Res, Vault, archives,
    catalogue::{self, Change, Entry, Found},
    download::{self, Order},
    io,
    link::{self, Welcome},
    maintenance, offsite,
    registry::{Book, Choice, sure},
    report_path,
    retention::{Policy, surplus},
    settings::{Config, NO_APP, NO_MACHINE},
    space,
};
use anyhow::Context;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::StatusCode,
    routing::{delete, get, post, put},
};
use respaldo_protocol::{
    Access, Backup, Disk, Finish, Trashed, TrashedBy, account, fingerprint, public, valid_name, warn,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path,
    sync::{Arc, atomic::Ordering},
    time::UNIX_EPOCH,
};
use tokio::net::UnixListener;

type Shared = State<Arc<Vault>>;

/// Opens the socket of the owner, and that of the panel if there is one.
pub fn listen(vault: &Arc<Vault>, panel: Option<&path::Path>) -> anyhow::Result<()> {
    // The folder is private from the start. The socket would be open to all for a moment.
    let folder = vault.data.join("admin");
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    let owner = router().route("/{app}/{number}/delete", post(delete_now)).route("/{app}/release", post(release));
    serve(&folder.join("socket"), owner.with_state(vault.clone()))?;
    panel.map_or(Ok(()), |panel| serve(panel, router().with_state(vault.clone())))
}

fn serve(path: &path::Path, router: Router) -> anyhow::Result<()> {
    let _ = fs::remove_file(path); // left by the last vault
    let listener = UnixListener::bind(path).with_context(|| format!("cannot open {}", path.display()))?;
    tokio::spawn(async move { axum::serve(listener, router).await });
    Ok(())
}

fn router() -> Router<Arc<Vault>> {
    Router::new()
        .route("/overview", get(overview))
        .route("/accounts/{account}", put(set_account))
        .route("/links/{code}", get(show_link).post(approve_link))
        .route("/tokens", post(make_token))
        .route("/machines/{id}", put(set_machine).delete(revoke_machine))
        .route("/{app}", get(list).put(set_app).delete(remove_app))
        .route("/offsite", put(choose_offsite).delete(stop_offsite))
        .route("/offsite/kit", get(show_kit))
        .route("/offsite/key", get(show_key))
        .route("/{app}/back", post(bring_back))
        .route("/{app}/accept", post(accept))
        .route("/{app}/now", post(back_up_now))
        .route("/{app}/kit", get(show_app_kit))
        .route("/{app}/preview", get(preview))
        .route("/{app}/space", get(show_space))
        .route("/{app}/find", get(find))
        .route("/{app}/versions", get(versions))
        // An upload can have 10000 files.
        .route("/{app}/uploads", get(list_uploads).post(start_upload).layer(DefaultBodyLimit::max(64 << 20)))
        .route("/{app}/uploads/{id}", delete(remove_upload))
        .route("/{app}/uploads/{id}/ticket", post(allow_upload))
        .route("/{app}/{number}/files", get(folder))
        .route("/{app}/{number}/compare/{other}", get(compare))
        .route("/{app}/{number}/ticket", post(order))
        .route("/{app}/{number}/{action}", post(act))
        .route("/{app}/trust/{machine}", post(trust))
}

/// Changes a part of the state on a task of its own, so that a caller that hangs up does not stop it halfway.
async fn whole<T: Send + 'static>(change: impl Future<Output = Res<T>> + Send + 'static) -> Res<T> {
    tokio::spawn(change).await.expect("the task does not panic")
}

#[derive(Deserialize)]
struct Filter {
    /// Without it, everything on the server.
    account: Option<String>,
}

/// Everything that changes by itself, from memory, so that the panel can ask often.
async fn overview(State(vault): Shared, Query(filter): Query<Filter>) -> Res<Json<Value>> {
    let config = vault.settings.now();
    let wanted = |id: &String| filter.account.is_none() || account(id) == filter.account.as_deref();
    let mut apps = vec![];
    for id in config.apps.keys().filter(|id| wanted(id)) {
        let space = vault.spaces.lock().expect("spaces").get(id).cloned();
        let notices = maintenance::notices(&vault, id, space.clone()).await;
        let book = |book: &Book| {
            let mut live = book.backups.iter().filter(|backup| backup.trashed.is_none());
            json!({
                "count": live.clone().count(), "last": live.next_back().map(show),
                "choice": book.choice, "removed_ms": book.removed.then_some(book.removed_ms), "asked": book.asked, "suspects": book.suspects,
            })
        };
        // An app without a book is being deleted at this moment.
        let Ok(backups) = vault.registry.read(id, book).await else { continue };
        apps.push(json!({
            "id": id, "space": space, "backups": backups, "notices": notices, "running": vault.runs.running(id),
        }));
    }
    let mut machines = vec![];
    for (id, machine) in config.machines.iter().filter(|(id, _)| wanted(id)) {
        let path = report_path(&vault.data, id);
        let report: Option<Value> = fs::read(&path).ok().and_then(|text| serde_json::from_slice(&text).ok());
        let reported = fs::metadata(&path).and_then(|file| file.modified()).ok();
        let reported_ms = reported.and_then(|time| Some(time.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64));
        let seen_ms = vault.seen.lock().expect("seen").get(id).copied();
        let fingerprint = fingerprint(&machine.public);
        machines.push(json!({
            "id": id, "apps": machine.apps, "revoked": machine.revoked, "public": machine.public,
            "fingerprint": fingerprint, "seen_ms": seen_ms, "report": report, "reported_ms": reported_ms,
        }));
    }
    let disk = Disk::of(&vault.data).map_err(io)?;
    Ok(Json(json!({
        "version": env!("CARGO_PKG_VERSION"), "server": public(&vault.settings.key), "started_ms": vault.started.load(Ordering::Relaxed),
        "disk": { "free": disk.free, "total": disk.total, "reserve": space::reserve(&vault, &disk) },
        "offsite": vault.offsite.status(), "retention": config.retention, "accounts": config.accounts, "apps": apps, "machines": machines,
    })))
}

/// A backup as the panel shows it.
fn show(backup: &Backup) -> Value {
    let Finish { parts, label, warnings, .. } =
        Finish::parse(&backup.proof.body).expect("checked when it was confirmed");
    json!({
        "number": backup.number, "time_ms": backup.time_ms, "machine": backup.machine, "keep": backup.keep,
        "trashed": backup.trashed, "label": label, "warnings": warnings, "parts": parts,
    })
}

async fn list(State(vault): Shared, Path(app): Path<String>) -> Res<Json<Vec<Value>>> {
    let mut backups: Vec<Value> = vault.registry.read(&app, |book| book.backups.iter().map(show).collect()).await?;
    let sizes = catalogue::ask(&vault, &app, catalogue::sizes).await.unwrap_or_default();
    for backup in &mut backups {
        let (size, added) = backup["number"].as_u64().and_then(|number| sizes.get(&number)).copied().unzip();
        (backup["size"], backup["added"]) = (json!(size), json!(added));
    }
    Ok(Json(backups))
}

/// Everything that opens the backups of an app: its password, and the keys of the machines that signed them.
async fn show_app_kit(State(vault): Shared, Path(app): Path<String>) -> Res<Json<Access>> {
    link::access(&vault, &app).await.map(Json)
}

/// The backups that this policy would put into the trash, together with those it has there already.
async fn preview(State(vault): Shared, Path(app): Path<String>, Query(policy): Query<Policy>) -> Res<Json<Vec<u64>>> {
    vault.registry.read(&app, |book| surplus(&book.backups, policy)).await.map(Json)
}

/// How much an account may use in MB, or nothing for as much as there is.
async fn set_account(
    State(vault): Shared,
    Path(account): Path<String>,
    Json(limit_mb): Json<Option<u64>>,
) -> Res<StatusCode> {
    if !valid_name(&account) {
        return Err((StatusCode::BAD_REQUEST, "an account needs a name of a-z, 0-9 and dashes"));
    }
    let change = move |config: &mut Config| {
        match limit_mb {
            Some(limit) => config.accounts.insert(account, limit),
            None => config.accounts.remove(&account),
        };
        Ok(())
    };
    change_settings(vault, change).await
}

/// Where the off-site copy goes. It is tried at once, and the answer says what is wrong.
async fn choose_offsite(
    State(vault): Shared,
    Json(place): Json<offsite::Place>,
) -> Result<StatusCode, (StatusCode, String)> {
    whole(async move { Ok(offsite::choose(&vault, place).await) })
        .await
        .expect("only the inner one fails")
        .map_err(told)?;
    Ok(StatusCode::OK)
}

async fn stop_offsite(State(vault): Shared) -> Result<StatusCode, (StatusCode, String)> {
    offsite::stop(&vault).await.map(|()| StatusCode::OK).map_err(told)
}

/// The recovery password. Without it nobody can read the copy.
async fn show_kit(State(vault): Shared) -> Res<Json<offsite::Kit>> {
    vault.offsite.kit().map(Json)
}

/// The SSH key that the owner allows on the SFTP server.
async fn show_key(State(vault): Shared) -> Result<Json<Value>, (StatusCode, String)> {
    offsite::public_key(&vault).await.map(|key| Json(json!({ "key": key }))).map_err(told)
}

/// What the other place answers is different every time.
fn told(error: anyhow::Error) -> (StatusCode, String) {
    (StatusCode::BAD_GATEWAY, format!("{error:#}"))
}

async fn show_link(State(vault): Shared, Path(code): Path<String>) -> Res<Json<link::Visit>> {
    vault.links.visit(&code).map(Json)
}

async fn approve_link(State(vault): Shared, Path(code): Path<String>, Json(welcome): Json<Welcome>) -> Res<StatusCode> {
    whole(async move { link::approve(&vault, &code, welcome).await.map(|()| StatusCode::OK) }).await
}

async fn make_token(State(vault): Shared, Json(welcome): Json<Welcome>) -> Json<Value> {
    Json(json!({ "token": vault.links.new_token(welcome) }))
}

/// Which apps a machine may use, all in its own account.
async fn set_machine(State(vault): Shared, Path(id): Path<String>, Json(apps): Json<Vec<String>>) -> Res<StatusCode> {
    let change = move |config: &mut Config| {
        if !apps.iter().all(|app| config.apps.contains_key(app) && account(app) == account(&id)) {
            return Err(NO_APP);
        }
        config.machines.get_mut(&id).ok_or(NO_MACHINE)?.apps = apps;
        Ok(())
    };
    change_settings(vault, change).await
}

async fn revoke_machine(State(vault): Shared, Path(id): Path<String>) -> Res<StatusCode> {
    let change = move |config: &mut Config| {
        config.machines.get_mut(&id).ok_or(NO_MACHINE)?.revoked = true;
        Ok(())
    };
    change_settings(vault, change).await
}

async fn set_app(State(vault): Shared, Path(app): Path<String>, Json(choice): Json<Choice>) -> Res<StatusCode> {
    let config = vault.settings.now();
    let default = (config.retention, config.limit_mb);
    change_book(vault, app, sure(move |book| book.choose(choice, default))).await
}

/// Closes an app to its machines. Its backups are deleted after 7 days.
async fn remove_app(State(vault): Shared, Path(app): Path<String>) -> Res<StatusCode> {
    change_book(vault, app, sure(|book| book.remove())).await
}

async fn bring_back(State(vault): Shared, Path(app): Path<String>) -> Res<StatusCode> {
    change_book(vault, app, Book::bring_back).await
}

/// The owner has seen why nothing is deleted.
async fn accept(State(vault): Shared, Path(app): Path<String>) -> Res<StatusCode> {
    change_book(vault, app, sure(Book::accept)).await
}

/// Its machines make a backup when they ask for their plan again, within 5 minutes.
async fn back_up_now(State(vault): Shared, Path(app): Path<String>) -> Res<StatusCode> {
    let config = vault.settings.now();
    let machines = config.machines.iter().filter(|(id, machine)| !machine.revoked && config.may_use(id, &app));
    let asked = machines.map(|(id, _)| id.clone()).collect();
    change_book(vault, app, sure(|book| book.asked = asked)).await
}

/// What is used, and what each backup would free.
async fn show_space(State(vault): Shared, Path(app): Path<String>) -> Res<Json<Value>> {
    vault.registry.read(&app, |_| ()).await?;
    let space = space::measure(&vault, &app).await.map_err(io)?;
    let gains = space::gains(&vault, &app).await.map_err(|e| {
        warn(format!("{app}: {e:#}"));
        (StatusCode::INTERNAL_SERVER_ERROR, "restic could not measure the backups")
    })?;
    Ok(Json(json!({ "space": space, "notice": space.notice(), "backups": gains })))
}

async fn list_uploads(State(vault): Shared, Path(app): Path<String>) -> Res<Json<Vec<Value>>> {
    archives::list(&vault, &app).await.map(Json)
}

async fn start_upload(
    State(vault): Shared,
    Path(app): Path<String>,
    Json(order): Json<archives::Order>,
) -> Res<Json<Value>> {
    let id = whole(async move { archives::start(&vault, &app, order).await }).await?;
    Ok(Json(json!({ "id": id })))
}

async fn remove_upload(State(vault): Shared, Path((app, id)): Path<(String, String)>) -> Res<StatusCode> {
    whole(async move { archives::remove(&vault, &app, &id).await.map(|()| StatusCode::OK) }).await
}

/// The browser sends the pieces to `/-/uploads/<ticket>/<number>`.
async fn allow_upload(State(vault): Shared, Path((app, id)): Path<(String, String)>) -> Res<Json<Value>> {
    let ticket = archives::ticket(&vault, &app, &id).await?;
    Ok(Json(json!({ "ticket": ticket })))
}

#[derive(Deserialize)]
struct Look {
    /// Without it, all parts of the backup.
    part: Option<String>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    machine: String,
    #[serde(default)]
    text: String,
    /// How many rows the panel already has.
    #[serde(default)]
    skip: usize,
}

async fn folder(
    State(vault): Shared,
    Path((app, number)): Path<(String, u64)>,
    Query(look): Query<Look>,
) -> Res<Json<Vec<Entry>>> {
    catalogue::ask(&vault, &app, move |db| catalogue::folder(db, number, look.part.as_deref(), &look.path, look.skip))
        .await
        .map(Json)
}

async fn find(State(vault): Shared, Path(app): Path<String>, Query(look): Query<Look>) -> Res<Json<Vec<Found>>> {
    catalogue::ask(&vault, &app, move |db| catalogue::find(db, &look.text, look.skip)).await.map(Json)
}

async fn versions(State(vault): Shared, Path(app): Path<String>, Query(look): Query<Look>) -> Res<Json<Vec<Entry>>> {
    catalogue::ask(&vault, &app, move |db| catalogue::versions(db, &look.machine, look.part.as_deref(), &look.path))
        .await
        .map(Json)
}

async fn compare(
    State(vault): Shared,
    Path((app, number, other)): Path<(String, u64, u64)>,
    Query(look): Query<Look>,
) -> Res<Json<Vec<Change>>> {
    catalogue::ask(&vault, &app, move |db| catalogue::compare(db, number, other, look.skip)).await.map(Json)
}

/// The browser gets the files at `/-/files/<ticket>/<any name>`.
async fn order(
    State(vault): Shared,
    Path((app, number)): Path<(String, u64)>,
    Json(order): Json<Order>,
) -> Res<Json<Value>> {
    let ticket = download::order(&vault, &app, number, order).await?;
    Ok(Json(json!({ "ticket": ticket })))
}

async fn act(State(vault): Shared, Path((app, number, action)): Path<(String, u64, String)>) -> Res<StatusCode> {
    change_book(vault, app, move |book| apply(book, number, &action)).await
}

/// Without waiting 7 days. Only for somebody who is on the server itself.
async fn delete_now(State(vault): Shared, Path((app, number)): Path<(String, u64)>) -> Res<StatusCode> {
    change_book(vault, app, move |book| book.delete(number)).await
}

/// Lets the vault empty the trash early again, when the disk is full and the owner cannot wait.
async fn release(State(vault): Shared, Path(app): Path<String>) -> Res<StatusCode> {
    change_book(vault, app, sure(Book::release)).await
}

async fn change_settings(
    vault: Arc<Vault>,
    change: impl FnOnce(&mut Config) -> Res<()> + Send + 'static,
) -> Res<StatusCode> {
    whole(async move { vault.settings.change(&vault, change).await.map(|()| StatusCode::OK) }).await
}

async fn change_book(
    vault: Arc<Vault>,
    app: String,
    change: impl FnOnce(&mut Book) -> Res<()> + Send + 'static,
) -> Res<StatusCode> {
    whole(async move {
        vault.registry.change(&vault, &app, change).await?;
        maintenance::clean_now(&vault, &app);
        Ok(StatusCode::OK)
    })
    .await
}

/// The owner has looked at the alarm about a copied key.
async fn trust(State(vault): Shared, Path((app, machine)): Path<(String, String)>) -> Res<StatusCode> {
    const NO_ALARM: Fail = (StatusCode::NOT_FOUND, "there is no alarm");
    change_book(vault, app, move |book| book.suspects.remove(&machine).map(drop).ok_or(NO_ALARM)).await
}

fn apply(book: &mut Book, number: u64, action: &str) -> Res<()> {
    const KEPT: Fail = (StatusCode::CONFLICT, "this backup is marked Keep. Remove that first");
    let backup = book.find(number)?;
    match action {
        "keep" => return book.keep(number),
        "unkeep" => {
            backup.keep = false;
            book.hold();
        }
        "trash" if backup.keep => return Err(KEPT),
        "trash" => backup.trashed = Some(Trashed { age_ms: 0, by: TrashedBy::Owner }),
        // With Keep, because the policy may still not need it and would move it back within the hour.
        "untrash" => (backup.trashed, backup.keep) = (None, true),
        _ => return Err((StatusCode::NOT_FOUND, "the actions are keep, unkeep, trash and untrash")),
    }
    Ok(())
}
