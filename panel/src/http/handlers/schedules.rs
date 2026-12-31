use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User};
use crate::names::Name;
use crate::services::vault::{Choice, Vault};

#[laravel::input]
#[validate(authenticated)]
pub struct Schedule {
    /// None at all means only by hand.
    #[serde(default)]
    #[validate(max_items(24), distinct, each(date_format("%H:%M")))]
    at: Vec<String>,
}

pub async fn update(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(app)): Params<Name>,
    Valid(form): Valid<Schedule>,
) -> laravel::Result<Redirect> {
    let text = if form.at.is_empty() {
        "only by hand".to_owned()
    } else {
        format!("at {}", form.at.join(", "))
    };
    let change = |choice| Choice { at: form.at, ..choice };
    vault.account(&user).choose(&app, change).await?;
    AuditEntry::record(&user, &user.name, format!("Changed the schedule of {app}: {text}.")).await?;
    back_with("Saved. The machines ask for it within 5 minutes.")
}
