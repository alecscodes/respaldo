use laravel::auth::Authenticated;
use laravel::http::Json;
use laravel::prelude::*;
use serde_json::Value;

use crate::models::User;
use crate::names::{IsName, Name};
use crate::services::vault::Vault;

#[laravel::query]
pub struct Place {
    #[validate(required, IsName)]
    machine: String,
    #[validate(required, max_length(200))]
    part: String,
    #[validate(required, max_length(5000))]
    path: String,
}

/// Every version of one file, oldest first.
pub async fn index(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(app)): Params<Name>,
    Query(Place { machine, part, path }): Query<Place>,
) -> laravel::Result<Json<Value>> {
    let account = vault.account(&user);
    Ok(Json(account.versions(&app, &machine, &part, &path).await?))
}
