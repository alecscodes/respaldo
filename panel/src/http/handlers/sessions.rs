use laravel::auth::{Auth, Authenticated};
use laravel::db;
use laravel::hash::Password;
use laravel::inertia::{self, Page};
use laravel::prelude::*;
use laravel::validation::invalid;

use crate::http::handlers::{back_with, home, landing};
use crate::models::{AuditEntry, User};

#[laravel::auth::page(login)]
pub async fn create() -> Page {
    inertia::render("Auth/SignIn", ())
}

#[laravel::input]
#[validate(anyone)]
pub struct Credentials {
    #[transform(lowercase)]
    #[validate(required, max_length(100))]
    name: String,
    #[validate(required)]
    password: Password,
}

pub async fn store(auth: Auth<User>, form: Valid<Credentials>) -> laravel::Result<Redirect> {
    let Some(user) = auth.validate(&form.name, &form.password).await? else {
        invalid!(name => "This name and password do not belong together.");
    };
    if user.closed_at.is_some() {
        invalid!(name => "This user was closed by the administrator.");
    }
    auth.login(&user).with_two_factor().await?;
    // Only a user without two-factor gets here: everybody else has to give a code first. The next page sets it up and
    // the one after that has the recovery codes, for which the password was just given.
    auth.confirm_password(&form.password).await?;
    AuditEntry::record(&user, &user.name, "Signed in.").await?;
    Ok(Redirect::intended(home::index, ()))
}

/// Ends another session of the user.
pub async fn destroy(user: Authenticated<User>, Params(number): Params<i64>) -> laravel::Result<Redirect> {
    let user_id = user.id;
    let ended = db::query!("DELETE FROM sessions WHERE rowid = {number} AND user_id = {user_id}")
        .delete()
        .await?;
    laravel::abort_if(ended == 0, 404)?;
    AuditEntry::record(&user, &user.name, "Ended another session.").await?;
    back_with("The session is over.")
}

pub async fn destroy_current(auth: Auth<User>) -> laravel::Result<Redirect> {
    inertia::clear_history()?;
    auth.logout().await?;
    Ok(redirect!(landing::show))
}
