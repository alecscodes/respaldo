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
        .change_backup(&app, number, BackupAction::Keep)
        .await?;
    AuditEntry::record(&user, &user.name, format!("Marked backup {number} of {app} as Keep.")).await?;
    back_with("This backup stays until you remove Keep.")
}

pub async fn destroy(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params((Name(app), number)): Params<(Name, u64)>,
) -> laravel::Result<Redirect> {
    vault
        .account(&user)
        .change_backup(&app, number, BackupAction::Unkeep)
        .await?;
    AuditEntry::record(
        &user,
        &user.name,
        format!("Removed Keep from backup {number} of {app}."),
    )
    .await?;
    back_with("Keep is removed.")
}
