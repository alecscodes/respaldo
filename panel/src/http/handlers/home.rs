use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::Serialize;

use crate::actions::find_problems;
use crate::models::{Problem, User};
use crate::problems::Finding;
use crate::services::vault::Vault;

#[derive(Serialize)]
struct Notice {
    #[serde(flatten)]
    finding: Finding,
    snoozed_until: Option<Timestamp>,
}

#[laravel::auth::page(home)]
pub async fn index(user: Authenticated<User>, vault: Inject<Vault>) -> laravel::Result<Page> {
    let now = laravel::now().timestamp();
    let findings = match vault.overview_for(&user).await {
        Ok(overview) => find_problems(&overview, &user, now).await?,
        Err(_) => vec![],
    };
    let snoozed = Problem::query()
        .filter(Problem::user_id.eq(user.id) & Problem::snoozed_until.is_future())
        .get()
        .await?;
    let notices: Vec<Notice> = findings
        .into_iter()
        .filter(|finding| !finding.kind.is_event())
        .map(|finding| {
            let is_same = |problem: &&Problem| problem.kind == finding.kind && problem.about == finding.about;
            Notice {
                snoozed_until: snoozed.iter().find(is_same).and_then(|problem| problem.snoozed_until),
                finding,
            }
        })
        .collect();
    Ok(inertia::render("Home", props! { notices }))
}
