use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::save_text;
use crate::kits;
use crate::models::{AuditEntry, User};
use crate::names::Name;
use crate::services::vault::Vault;

/// The recovery kit of an app. It is not kept anywhere here.
pub async fn show(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(app)): Params<Name>,
) -> laravel::Result<Response> {
    let account = vault.account(&user);
    let (kit, overview) = (account.kit(&app).await?, account.overview().await?);
    AuditEntry::record(&user, &user.name, format!("Downloaded the recovery kit of {app}.")).await?;
    let text = kits::of_app(&format!("{}.{app}", user.name), &kit, &overview.server);
    Ok(save_text(format!("respaldo-{app}.txt"), text))
}
