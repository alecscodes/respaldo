use laravel::auth::{Auth, TwoFactor};
use laravel::hash::Password;
use laravel::inertia;
use laravel::prelude::*;

use crate::http::handlers::{home, sessions};
use crate::models::{AuditEntry, User};

#[laravel::auth::page(two_factor_challenge)]
pub async fn create(two_factor: TwoFactor<User>) -> laravel::Result<Response> {
    if two_factor.challenged_user().await?.is_none() {
        return Ok(redirect!(sessions::create).into_response());
    }
    Ok(inertia::render("Auth/Challenge", ()).into_response())
}

#[laravel::input]
#[validate(anyone)]
pub struct Code {
    #[validate(required, max_length(100))]
    code: Password,
}

pub async fn store(auth: Auth<User>, two_factor: TwoFactor<User>, form: Valid<Code>) -> laravel::Result<Redirect> {
    two_factor.challenge(&form.code).await?;
    if let Some(user) = auth.user().await? {
        AuditEntry::record(&user, &user.name, "Signed in.").await?;
    }
    Ok(Redirect::intended(home::index, ()))
}
