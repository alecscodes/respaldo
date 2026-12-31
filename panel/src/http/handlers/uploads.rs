use laravel::auth::Authenticated;
use laravel::http::Json;
use laravel::prelude::*;
use serde::Serialize;
use serde_json::Value;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User};
use crate::names::UploadId;
use crate::services::vault::{Vault, VaultError};

#[laravel::input]
#[validate(authenticated)]
#[derive(Serialize)]
pub struct NewUpload {
    #[validate(required, max_length(100), regex(r"\A[^,\p{Cc}]+\z"))]
    label: String,
    #[validate(required, max_items(10_000))]
    files: Vec<NewFile>,
}

#[laravel::input]
#[derive(Serialize)]
pub struct NewFile {
    #[validate(required, max_length(1000))]
    path: String,
    #[validate(required)]
    size: u64,
    #[validate(required)]
    time_ms: u64,
}

/// The files of an upload, in the order in which the vault counts their pieces.
pub async fn show(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(UploadId(id)): Params<UploadId>,
) -> laravel::Result<Json<Vec<Value>>> {
    let uploads = vault.account(&user).uploads().await?;
    let upload = uploads.into_iter().find(|upload| upload.id == id);
    let gone = || VaultError::NotFound("this upload does not exist any more".to_owned());
    Ok(Json(upload.ok_or_else(gone)?.files))
}

pub async fn store(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Valid(order): Valid<NewUpload>,
) -> laravel::Result<Json<Value>> {
    let upload = vault.account(&user).start_upload(&order).await?;
    AuditEntry::record(&user, &user.name, format!("Began the upload {}.", order.label)).await?;
    Ok(Json(upload))
}

pub async fn destroy(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(UploadId(id)): Params<UploadId>,
) -> laravel::Result<Redirect> {
    vault.account(&user).remove_upload(&id).await?;
    AuditEntry::record(&user, &user.name, "Gave up an upload.").await?;
    back_with("The upload is given up, and what had arrived is deleted.")
}
