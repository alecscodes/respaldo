use laravel::auth::{Auth, Authenticated};
use laravel::hash::Password;
use laravel::prelude::*;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User};

#[laravel::input]
#[validate(authenticated, form = "password")]
pub struct NewPassword {
    #[validate(required, current_password)]
    current_password: Password,
    #[validate(required, password(min = 12), confirmed)]
    password: Password,
}

pub async fn update(
    user: Authenticated<User>,
    auth: Auth<User>,
    form: Valid<NewPassword>,
) -> laravel::Result<Redirect> {
    auth.update_password(&form.password).await?;
    AuditEntry::record(&user, &user.name, "Changed the password.").await?;
    back_with("Saved. All your other sessions are over.")
}
