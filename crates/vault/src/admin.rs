//! What only the owner of the server may do. Until there is a panel, through a socket on the server:
//! `curl --unix-socket <data>/admin/socket http://vault/site`

use crate::{Fail, Res, Vault, registry::Book};
use axum::{
    Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use respaldo_protocol::{Trashed, TrashedBy};
use std::{fs, os::unix::fs::DirBuilderExt, sync::Arc};
use tokio::net::UnixListener;

pub fn listen(vault: Arc<Vault>) -> std::io::Result<()> {
    // The folder is private from the start. The socket would be open to all for a moment.
    let folder = vault.data.join("admin");
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    let path = folder.join("socket");
    let _ = fs::remove_file(&path); // left by the last vault
    let listener = UnixListener::bind(path)?;
    let router =
        Router::new()
            .route(
                "/{app}",
                get(|State(vault): State<Arc<Vault>>, Path(app): Path<String>| async move {
                    vault.registry.list(&app).await
                }),
            )
            .route("/{app}/{number}/{action}", post(act))
            .with_state(vault);
    tokio::spawn(async move { axum::serve(listener, router).await });
    Ok(())
}

async fn act(
    State(vault): State<Arc<Vault>>,
    Path((app, number, action)): Path<(String, u64, String)>,
) -> Res<StatusCode> {
    // On its own task: see `handle`.
    let change =
        tokio::spawn(async move { vault.registry.change(&vault, &app, |book| apply(book, number, &action)).await });
    change.await.expect("the task does not panic").map(|()| StatusCode::OK)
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
        _ => return Err((StatusCode::NOT_FOUND, "the actions are keep, unkeep, trash and untrash")),
    }
    Ok(())
}
