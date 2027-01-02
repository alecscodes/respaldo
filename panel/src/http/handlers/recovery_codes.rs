use laravel::auth::{Authenticated, TwoFactor};
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::models::{AuditEntry, User};

pub async fn index(user: Authenticated<User>) -> Page {
    let codes = user.two_factor.as_ref().map(|credentials| credentials.recovery_codes());
    inertia::render("Settings/RecoveryCodes", props! { codes => codes }).encrypt_history(true)
}

pub async fn store(user: Authenticated<User>, two_factor: TwoFactor<User>) -> laravel::Result<Redirect> {
    two_factor.regenerate_recovery_codes().await?;
    AuditEntry::record(&user, &user.name, "Made new recovery codes.").await?;
    Ok(redirect!(index))
}
