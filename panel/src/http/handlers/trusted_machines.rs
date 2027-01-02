use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User};
use crate::names::Name;
use crate::services::vault::Vault;

/// The user has looked at the alarm about a copied key, and it was nothing.
pub async fn store(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params((Name(app), Name(machine))): Params<(Name, Name)>,
) -> laravel::Result<Redirect> {
    vault.account(&user).trust(&app, &machine).await?;
    AuditEntry::record(
        &user,
        &user.name,
        format!("Ended the alarm about the key of {machine} in {app}."),
    )
    .await?;
    back_with("The alarm is over.")
}
