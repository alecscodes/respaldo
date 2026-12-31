use laravel::auth::Authenticated;
use laravel::head::{self, Head};
use laravel::http::Json;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::Value;

use crate::models::User;
use crate::names::Name;
use crate::services::vault::Vault;

/// The browser asks for the files themselves, folder by folder.
pub async fn index(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(app)): Params<Name>,
) -> laravel::Result<Page> {
    head::merge(Head::new().title(format!("Files of {app}")));
    let backups = vault.account(&user).backups(&app).await?;
    Ok(inertia::render("Files/Index", props! { name => app, backups }))
}

#[laravel::query]
pub struct Folder {
    #[validate(required, max_length(5000))]
    path: String,
    /// How many of its files the browser already has.
    #[default = 0]
    skip: u64,
}

pub async fn show(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params((Name(app), number)): Params<(Name, u64)>,
    Query(Folder { path, skip }): Query<Folder>,
) -> laravel::Result<Json<Value>> {
    Ok(Json(vault.account(&user).folder(&app, number, &path, skip).await?))
}
