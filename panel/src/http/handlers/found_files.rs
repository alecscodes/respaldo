use laravel::auth::Authenticated;
use laravel::http::Json;
use laravel::prelude::*;
use serde_json::Value;

use crate::models::User;
use crate::names::Name;
use crate::services::vault::Vault;

#[laravel::query]
pub struct Search {
    #[validate(required, min_length(2), max_length(1000))]
    text: String,
    /// How many of the results the browser already has.
    #[default = 0]
    skip: u64,
}

/// Searches all backups of an app.
pub async fn index(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(app)): Params<Name>,
    Query(Search { text, skip }): Query<Search>,
) -> laravel::Result<Json<Value>> {
    Ok(Json(vault.account(&user).find(&app, &text, skip).await?))
}
