use laravel::auth::Auth;
use laravel::db;
use laravel::hash::Password;
use laravel::inertia::{self, Page, props};
use laravel::model::create;
use laravel::prelude::*;
use laravel::validation::invalid;

use crate::actions::is_setup_code;
use crate::http::handlers::two_factor;
use crate::models::{AuditEntry, User};
use crate::names::IsName;

pub async fn create() -> laravel::Result<Page> {
    laravel::abort_if(User::query().exists().await?, 404)?;
    Ok(inertia::render("Auth/SignUp", props! { needsCode => true }))
}

#[laravel::input]
#[validate(anyone)]
pub struct FirstUser {
    #[validate(required, max_length(100))]
    code: Password,
    #[validate(required, IsName)]
    name: String,
    #[validate(required, password(min = 12), confirmed)]
    password: Password,
    /// That of the browser, to know when it is night.
    #[validate(required, timezone, max_length(100))]
    time_zone: String,
    #[serde(default)]
    #[validate(accepted)]
    terms: bool,
}

pub async fn store(auth: Auth<User>, Valid(form): Valid<FirstUser>) -> laravel::Result<Redirect> {
    if !is_setup_code(form.code.as_str().trim()).await? {
        invalid!(code => "This is not the code in the log of the server.");
    }
    let user = db::transaction(async |_| {
        laravel::abort_if(User::query().exists().await?, 404)?;
        create!(User {
            name: &form.name,
            password: &form.password,
            is_admin: true,
            time_zone: &form.time_zone,
            terms_accepted_at: laravel::now(),
        })
        .await
    })
    .await?;
    AuditEntry::record(&user, &user.name, "Created the administrator and accepted the terms.").await?;
    auth.login(&user).await?;
    auth.confirm_password(&form.password).await?;
    Ok(redirect!(two_factor::show))
}
