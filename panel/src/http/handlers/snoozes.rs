use laravel::auth::Authenticated;
use laravel::model::update;
use laravel::prelude::*;

use crate::actions::{find_problems, open_problem};
use crate::http::handlers::back_with;
use crate::models::{AuditEntry, ProblemKind, User};
use crate::problems::Finding;
use crate::services::vault::{Vault, short_name};

#[laravel::input]
#[validate(authenticated)]
pub struct Snooze {
    #[validate(required)]
    kind: ProblemKind,
    #[validate(required, max_length(200))]
    about: String,
    #[validate(required, between(1, 30))]
    days: i64,
}

pub async fn store(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Valid(form): Valid<Snooze>,
) -> laravel::Result<Redirect> {
    let now = laravel::now();
    let findings = find_problems(&vault.overview_for(&user).await?, &user, now.timestamp()).await?;
    let is_same = |finding: &Finding| finding.kind == form.kind && finding.about == form.about;
    laravel::abort_unless(findings.iter().any(is_same), 404)?;
    let mut problem = open_problem(&user, form.kind, &form.about).await?;
    update!(problem {
        snoozed_until: now + form.days.days()
    })
    .await?;
    let about = short_name(&form.about);
    AuditEntry::record(
        &user,
        &user.name,
        format!("Snoozed a problem of {about} for {} days.", form.days),
    )
    .await?;
    back_with("You will not be reminded of this for a while.")
}
