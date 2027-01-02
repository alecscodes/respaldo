use laravel::auth::Authenticated;
use laravel::inertia;
use laravel::prelude::*;

use crate::models::{AuditEntry, User};
use crate::names::IsName;
use crate::services::vault::Vault;

#[laravel::input]
#[validate(authenticated)]
pub struct NewToken {
    #[validate(required, IsName)]
    name: String,
    #[serde(default)]
    #[validate(max_items(1000), each(IsName))]
    apps: Vec<String>,
}

/// The token is on the next page only, and nowhere else.
pub async fn store(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Valid(form): Valid<NewToken>,
) -> laravel::Result<Redirect> {
    let token = vault.account(&user).new_token(&form.name, &form.apps).await?;
    AuditEntry::record(
        &user,
        &user.name,
        format!("Made a token for the machine {}.", form.name),
    )
    .await?;
    inertia::flash("token", token)?;
    Ok(Redirect::back())
}
