use laravel::auth::{Authenticated, TwoFactor};
use laravel::hash::Password;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::http::handlers::recovery_codes;
use crate::models::{AuditEntry, User};

/// Without a second factor this is the only page a user gets.
pub async fn show(user: Authenticated<User>, two_factor: TwoFactor<User>) -> laravel::Result<Page> {
    laravel::abort_if(user.has_two_factor(), 404)?;
    two_factor.enable().await?; // the same key until it is confirmed
    let setup = two_factor.pending()?.or_abort(404)?;
    Ok(inertia::render(
        "Auth/TwoFactor",
        props! { qrCode => setup.qr_code_svg()?, secret => setup.secret() },
    )
    .encrypt_history(true))
}

#[laravel::input]
#[validate(authenticated)]
pub struct Code {
    #[validate(required, max_length(100))]
    code: Password,
}

pub async fn store(
    user: Authenticated<User>,
    two_factor: TwoFactor<User>,
    form: Valid<Code>,
) -> laravel::Result<Redirect> {
    two_factor.confirm(&form.code).await?;
    AuditEntry::record(&user, &user.name, "Set up two-factor.").await?;
    Ok(redirect!(recovery_codes::index))
}

/// For another phone. The user sets it up again right after this, and can do nothing else until then.
pub async fn destroy(user: Authenticated<User>, two_factor: TwoFactor<User>) -> laravel::Result<Redirect> {
    two_factor.disable().await?;
    AuditEntry::record(&user, &user.name, "Started to move two-factor to another app.").await?;
    Ok(redirect!(show))
}
