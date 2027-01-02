use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User};
use crate::names::{IsName, Name};
use crate::services::vault::Vault;

pub async fn index(_user: Authenticated<User>) -> Page {
    inertia::render("Machines/Index", props! {})
}

#[laravel::input]
#[validate(authenticated)]
pub struct NewMachine {
    #[transform(uppercase)]
    #[validate(required, regex(r"\A[B-DF-HJ-NP-TV-XZ2-9]{8}\z"))]
    code: String,
    #[validate(required, IsName)]
    name: String,
    #[serde(default)]
    #[validate(max_items(1000), each(IsName))]
    apps: Vec<String>,
}

pub async fn store(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Valid(form): Valid<NewMachine>,
) -> laravel::Result<Redirect> {
    vault.account(&user).link(&form.code, &form.name, &form.apps).await?;
    AuditEntry::record(&user, &user.name, format!("Linked the machine {}.", form.name)).await?;
    inertia::flash("toast", format!("{} is linked.", form.name))?;
    Ok(redirect!(index))
}

#[laravel::input]
#[validate(authenticated)]
pub struct Apps {
    #[serde(default)]
    #[validate(max_items(1000), each(IsName))]
    apps: Vec<String>,
}

pub async fn update(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(machine)): Params<Name>,
    Valid(form): Valid<Apps>,
) -> laravel::Result<Redirect> {
    vault.account(&user).set_machine_apps(&machine, &form.apps).await?;
    let apps = if form.apps.is_empty() {
        "none".to_owned()
    } else {
        form.apps.join(", ")
    };
    AuditEntry::record(&user, &user.name, format!("Changed the apps of {machine}: {apps}.")).await?;
    back_with("Saved.")
}

pub async fn destroy(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params(Name(machine)): Params<Name>,
) -> laravel::Result<Redirect> {
    vault.account(&user).revoke_machine(&machine).await?;
    AuditEntry::record(&user, &user.name, format!("Revoked the machine {machine}.")).await?;
    back_with(format!("{machine} can do nothing any more. Its backups stay."))
}
