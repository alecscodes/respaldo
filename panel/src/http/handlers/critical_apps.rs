use laravel::auth::Authenticated;
use laravel::model::create;
use laravel::prelude::*;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, CriticalApp, User};
use crate::names::Name;
use crate::services::vault::Vault;

pub async fn store(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(app)): Params<Name>,
) -> laravel::Result<Redirect> {
    vault.account(&user).app(&app).await?;
    let is_same = CriticalApp::user_id.eq(user.id) & CriticalApp::name.eq(&app);
    CriticalApp::first_or_create(is_same, create!(CriticalApp { .. })).await?;
    AuditEntry::record(&user, &user.name, format!("Marked {app} as critical.")).await?;
    back_with("You are told about its problems at night too.")
}

pub async fn destroy(user: Authenticated<User>, Params(Name(app)): Params<Name>) -> laravel::Result<Redirect> {
    CriticalApp::query()
        .filter(CriticalApp::user_id.eq(user.id) & CriticalApp::name.eq(&app))
        .delete()
        .await?;
    AuditEntry::record(&user, &user.name, format!("Marked {app} as not critical.")).await?;
    back_with("You are told about its problems during the day.")
}
