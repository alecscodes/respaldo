use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::back_with;
use crate::http::handlers::confirmations::{self, confirmed_until};
use crate::models::{AuditEntry, User};
use crate::names::Name;
use crate::services::vault::{Choice, Retention, Vault};

#[laravel::input]
#[validate(authenticated)]
pub struct Numbers {
    #[validate(required, between(1, 366))]
    daily: usize,
    #[validate(required, between(0, 366))]
    weekly: usize,
    #[validate(required, between(0, 366))]
    monthly: usize,
}

/// Only keeping less asks for the password again.
pub async fn update(
    session: Session,
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(app)): Params<Name>,
    Valid(Numbers { daily, weekly, monthly }): Valid<Numbers>,
) -> laravel::Result<Redirect> {
    let account = vault.account(&user);
    let retention = Retention { daily, weekly, monthly };
    if account.retention(&app).await?.keeps_more_than(&retention)
        && confirmed_until(&session).is_none_or(|until| until <= laravel::now().timestamp())
    {
        return Ok(redirect!(confirmations::create));
    }
    let change = |choice| Choice {
        retention: Some(retention),
        ..choice
    };
    account.choose(&app, change).await?;
    let text = format!("Changed what {app} keeps: {daily} days, {weekly} weeks, {monthly} months.");
    AuditEntry::record(&user, &user.name, text).await?;
    back_with("Saved. Nothing is deleted earlier than in 7 days.")
}
