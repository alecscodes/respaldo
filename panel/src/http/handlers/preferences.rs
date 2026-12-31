use laravel::auth::Authenticated;
use laravel::model::update;
use laravel::prelude::*;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User};

#[laravel::input(fills = User)]
#[validate(authenticated)]
pub struct Preferences {
    #[validate(required, timezone, max_length(100))]
    time_zone: String,
    #[validate(required, date_format("%H:%M"))]
    quiet_from: String,
    #[validate(required, date_format("%H:%M"))]
    quiet_until: String,
}

pub async fn update(
    Authenticated(mut user): Authenticated<User>,
    Valid(form): Valid<Preferences>,
) -> laravel::Result<Redirect> {
    update!(user { ..form }).await?;
    AuditEntry::record(&user, &user.name, "Changed the time zone or the quiet hours.").await?;
    back_with("Saved.")
}
