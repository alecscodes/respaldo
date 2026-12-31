use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User};
use crate::names::Name;
use crate::services::vault::Vault;

pub async fn store(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(app)): Params<Name>,
) -> laravel::Result<Redirect> {
    vault.account(&user).back_up_now(&app).await?;
    AuditEntry::record(&user, &user.name, format!("Asked for a backup of {app}.")).await?;
    back_with("Its machines start within 5 minutes.")
}
