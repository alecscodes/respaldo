use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User};
use crate::names::Name;
use crate::services::vault::Vault;

pub async fn destroy(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(app)): Params<Name>,
) -> laravel::Result<Redirect> {
    vault.account(&user).bring_app_back(&app).await?;
    AuditEntry::record(&user, &user.name, format!("Brought the app {app} back.")).await?;
    back_with(format!("{app} is back."))
}
