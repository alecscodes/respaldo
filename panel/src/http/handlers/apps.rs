use laravel::auth::Authenticated;
use laravel::head::{self, Head};
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::task;
use serde::Serialize;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User};
use crate::names::Name;
use crate::services::vault::{Retention, Vault, VaultError};

/// The ready-made choices, from little to a lot.
const PRESETS: [Retention; 3] = [
    Retention {
        daily: 7,
        weekly: 0,
        monthly: 0,
    },
    Retention {
        daily: 7,
        weekly: 4,
        monthly: 6,
    },
    Retention {
        daily: 30,
        weekly: 12,
        monthly: 24,
    },
];

#[laravel::query]
pub struct OwnNumbers {
    #[default = 7]
    #[validate(between(1, 366))]
    daily: usize,
    #[default = 4]
    #[validate(between(0, 366))]
    weekly: usize,
    #[default = 6]
    #[validate(between(0, 366))]
    monthly: usize,
}

/// What would be in the trash with a choice.
#[derive(Serialize)]
struct Preview {
    retention: Retention,
    trash: Vec<u64>,
}

pub async fn show(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(app)): Params<Name>,
    Query(OwnNumbers { daily, weekly, monthly }): Query<OwnNumbers>,
) -> laravel::Result<Page> {
    head::merge(Head::new().title(&app));
    let backups = vault.account(&user).backups(&app).await?;
    let choices = PRESETS.into_iter().chain([Retention { daily, weekly, monthly }]);
    let previews = task::map(choices, 4, async |retention| {
        let trash = vault.account(&user).preview(&app, retention).await?;
        Ok::<_, VaultError>(Preview { retention, trash })
    })
    .await?;
    let (owner, name) = (user.0, app.clone());
    let space = inertia::optional(async move || vault.account(&owner).space(&name).await.map(|space| space.backups));
    Ok(inertia::render(
        "Apps/Show",
        props! { name => app, backups, previews, space => space },
    ))
}

pub async fn destroy(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(app)): Params<Name>,
) -> laravel::Result<Redirect> {
    vault.account(&user).remove_app(&app).await?;
    AuditEntry::record(&user, &user.name, format!("Removed the app {app}.")).await?;
    back_with(format!("{app} is removed. You can bring it back within 7 days."))
}
