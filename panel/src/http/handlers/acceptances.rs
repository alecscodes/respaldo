use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User};
use crate::names::Name;
use crate::services::vault::Vault;

/// The user has seen why the vault stopped deleting old backups.
pub async fn store(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(app)): Params<Name>,
) -> laravel::Result<Redirect> {
    vault.account(&user).accept(&app).await?;
    let text = format!("Accepted what happened to {app}. Old backups are deleted again.");
    AuditEntry::record(&user, &user.name, text).await?;
    back_with("Old backups are deleted again when their time comes.")
}
