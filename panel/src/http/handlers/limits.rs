use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User};
use crate::names::Name;
use crate::services::vault::{Choice, MB_PER_GB, Vault};

#[laravel::input]
#[validate(authenticated)]
pub struct Limit {
    /// Empty for the limit of the server.
    #[validate(between(1, 1_000_000))]
    limit_gb: Option<u64>,
}

pub async fn update(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(app)): Params<Name>,
    Valid(form): Valid<Limit>,
) -> laravel::Result<Redirect> {
    let limit_mb = form.limit_gb.map(|limit| limit * MB_PER_GB);
    let change = |choice| Choice { limit_mb, ..choice };
    vault.account(&user).choose(&app, change).await?;
    let text = form.limit_gb.map_or("none".to_owned(), |limit| format!("{limit} GB"));
    AuditEntry::record(&user, &user.name, format!("Changed the limit of {app}: {text}.")).await?;
    back_with("Saved.")
}
