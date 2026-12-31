use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::models::User;
use crate::services::vault::{Vault, VaultError};

#[laravel::query]
pub struct Code {
    #[default]
    #[transform(uppercase)]
    #[validate(regex(r"\A[B-DF-HJ-NP-TV-XZ2-9]{8}\z"))]
    code: String,
}

pub async fn create(
    _user: Authenticated<User>,
    vault: Inject<Vault>,
    Query(Code { code }): Query<Code>,
) -> laravel::Result<Page> {
    let visit = if code.is_empty() {
        None
    } else {
        match vault.visit(&code).await {
            Err(VaultError::NotFound(_)) => None,
            visit => Some(visit?),
        }
    };
    Ok(inertia::render("Machines/Link", props! { code, visit }))
}
