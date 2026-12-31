use laravel::auth::Authenticated;
use laravel::http::Json;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::models::{User, UserPolicy};
use crate::services::vault::Vault;

/// The public half of the key with which the vault signs in to an SFTP server.
pub async fn show(user: Authenticated<User>, vault: Inject<Vault>) -> laravel::Result<Json<Value>> {
    user.authorize(UserPolicy::administer, ()).await?;
    Ok(Json(json!({ "key": vault.offsite_key().await? })))
}
