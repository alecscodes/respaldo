use std::time::SystemTime;

use laravel::auth::{Auth, Authenticated, TwoFactor};
use laravel::hash::Password;
use laravel::inertia::{self, Page};
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::validation::ValidRequest;

use crate::http::handlers::home;
use crate::models::User;

pub const MINUTES: i64 = 10;

/// The same answer that `RequirePassword` gives on the routes of dangerous actions, from the same place.
pub fn is_confirmed(session: &Session) -> bool {
    let confirmed_at = session.get::<SystemTime>("auth.password_confirmed_at");
    confirmed_at
        .and_then(|time| Timestamp::try_from(time).ok())
        .is_some_and(|time| time + MINUTES.minutes() > laravel::now().timestamp())
}

#[laravel::auth::page(confirm_password)]
pub async fn create(_user: Authenticated<User>) -> Page {
    inertia::render("Auth/Confirm", ())
}

#[laravel::input]
#[validate(authenticated, form = "confirmation")]
pub struct Confirmation {
    #[validate(required, current_password)]
    password: Password,
    #[validate(required, max_length(100))]
    code: Password,
}

/// The code comes first, because a confirmed password is all that the routes ask for.
pub async fn store(
    user: Authenticated<User>,
    auth: Auth<User>,
    two_factor: TwoFactor<User>,
    form: ValidRequest<Confirmation>,
) -> laravel::Result<Response> {
    two_factor.verify(&user, &form.code).await?;
    auth.confirm_password(&form.password).await?;
    // A page that asks in a side panel stays where it is.
    if form.request().expects_json() {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    Ok(Redirect::intended(home::index, ()).into_response())
}
