//! What only the owner of the server may do. Until there is a panel, through a socket on the server:
//! `curl --unix-socket <data>/admin/socket http://vault/site`

use crate::{Fail, Res, Vault, io, maintenance, registry::Book, space};
use anyhow::Context;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use respaldo_protocol::{Trashed, TrashedBy, warn};
use std::{fs, os::unix::fs::DirBuilderExt, sync::Arc};
use tokio::net::UnixListener;

pub fn listen(vault: Arc<Vault>) -> anyhow::Result<()> {
    // The folder is private from the start. The socket would be open to all for a moment.
    let folder = vault.data.join("admin");
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    let path = folder.join("socket");
    let _ = fs::remove_file(&path); // left by the last vault
    let listener = UnixListener::bind(&path).with_context(|| format!("cannot open {}", path.display()))?;
    let router = Router::new()
        .route("/{app}", get(list))
        .route("/{app}/space", get(show_space))
        .route("/{app}/{number}/{action}", post(act))
        .route("/{app}/trust/{machine}", post(trust))
        .with_state(vault);
    tokio::spawn(async move { axum::serve(listener, router).await });
    Ok(())
}

async fn list(State(vault): State<Arc<Vault>>, Path(app): Path<String>) -> Res<String> {
    vault.registry.list(&app).await
}

/// What is used, and what each backup would free.
async fn show_space(State(vault): State<Arc<Vault>>, Path(app): Path<String>) -> Res<Json<serde_json::Value>> {
    vault.registry.list(&app).await?; // is there such an app?
    let space = space::measure(&vault, &app).await.map_err(io)?;
    let gains = space::gains(&vault, &app).await.map_err(|e| {
        warn(format!("{app}: {e:#}"));
        (StatusCode::INTERNAL_SERVER_ERROR, "restic could not measure the backups")
    })?;
    Ok(Json(serde_json::json!({ "space": space, "notice": space.notice(), "backups": gains })))
}

async fn act(
    State(vault): State<Arc<Vault>>,
    Path((app, number, action)): Path<(String, u64, String)>,
) -> Res<StatusCode> {
    // On its own task: see `handle`.
    let change = tokio::spawn(async move {
        vault.registry.change(&vault, &app, |book| apply(book, number, &action)).await?;
        maintenance::clean_now(&vault, &app);
        Ok(StatusCode::OK)
    });
    change.await.expect("the task does not panic")
}

/// The owner has looked at the alarm about a copied key.
async fn trust(State(vault): State<Arc<Vault>>, Path((app, machine)): Path<(String, String)>) -> Res<StatusCode> {
    let trust = |book: &mut Book| book.suspects.remove(&machine).ok_or((StatusCode::NOT_FOUND, "there is no alarm"));
    vault.registry.change(&vault, &app, trust).await.map(|_| StatusCode::OK)
}

fn apply(book: &mut Book, number: u64, action: &str) -> Res<()> {
    const KEPT: Fail = (StatusCode::CONFLICT, "this backup is marked Keep. Remove that first");
    let backup = book.find(number)?;
    match action {
        "keep" => return book.keep(number),
        "unkeep" => backup.keep = false,
        "trash" if backup.keep => return Err(KEPT),
        "trash" => backup.trashed = Some(Trashed { age_ms: 0, by: TrashedBy::Owner }),
        // With Keep, because the policy may still not need it and would move it back within the hour.
        "untrash" => (backup.trashed, backup.keep) = (None, true),
        "delete" => return book.delete(number),
        _ => return Err((StatusCode::NOT_FOUND, "the actions are keep, unkeep, trash, untrash and delete")),
    }
    Ok(())
}
