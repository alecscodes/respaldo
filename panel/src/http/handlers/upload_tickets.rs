use laravel::auth::Authenticated;
use laravel::http::Json;
use laravel::prelude::*;
use serde_json::Value;

use crate::models::User;
use crate::names::UploadId;
use crate::services::vault::Vault;

/// The browser then sends the files to the vault itself, and asks again when the ticket is too old.
pub async fn store(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(UploadId(id)): Params<UploadId>,
) -> laravel::Result<Json<Value>> {
    Ok(Json(vault.account(&user).upload_ticket(&id).await?))
}
