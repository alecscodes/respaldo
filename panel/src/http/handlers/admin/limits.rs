use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User, UserPolicy};
use crate::services::vault::{MB_PER_GB, Vault};

#[laravel::input]
#[validate(authorize(UserPolicy::administer))]
pub struct Limit {
    /// Empty for as much as there is.
    #[validate(between(1, 1_000_000))]
    limit_gb: Option<u64>,
}

pub async fn update(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    other: User,
    Valid(form): Valid<Limit>,
) -> laravel::Result<Redirect> {
    vault
        .set_account_limit(&other.name, form.limit_gb.map(|limit| limit * MB_PER_GB))
        .await?;
    let text = form.limit_gb.map_or("none".to_owned(), |limit| format!("{limit} GB"));
    AuditEntry::record(
        &user,
        &other.name,
        format!("Changed the limit of {}: {text}.", other.name),
    )
    .await?;
    back_with("Saved.")
}
