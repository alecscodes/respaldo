use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User};
use crate::names::Name;
use crate::services::vault::{BackupAction, Vault};

pub async fn store(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params((Name(app), number)): Params<(Name, u64)>,
) -> laravel::Result<Redirect> {
    vault
        .account(&user)
        .change_backup(&app, number, BackupAction::Trash)
        .await?;
    AuditEntry::record(
        &user,
        &user.name,
        format!("Moved backup {number} of {app} to the trash."),
    )
    .await?;
    back_with("This backup is in the trash. It is deleted after 7 days.")
}

pub async fn destroy(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params((Name(app), number)): Params<(Name, u64)>,
) -> laravel::Result<Redirect> {
    vault
        .account(&user)
        .change_backup(&app, number, BackupAction::Untrash)
        .await?;
    AuditEntry::record(
        &user,
        &user.name,
        format!("Took backup {number} of {app} out of the trash."),
    )
    .await?;
    back_with("This backup is back, and marked Keep.")
}
