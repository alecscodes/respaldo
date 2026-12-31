use laravel::auth::Authenticated;
use laravel::http::Json;
use laravel::prelude::*;
use serde_json::Value;

use crate::models::User;
use crate::names::Name;
use crate::services::vault::Vault;

#[laravel::query]
pub struct Position {
    /// How many of the differences the browser already has.
    #[default = 0]
    skip: u64,
}

/// What is different between two backups of one machine.
pub async fn show(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params((Name(app), before, after)): Params<(Name, u64, u64)>,
    Query(Position { skip }): Query<Position>,
) -> laravel::Result<Json<Value>> {
    Ok(Json(vault.account(&user).compare(&app, before, after, skip).await?))
}
