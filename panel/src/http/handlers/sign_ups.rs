use laravel::auth::Auth;
use laravel::db;
use laravel::hash::Password;
use laravel::inertia::{self, Page, props};
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::validation::invalid;

use crate::http::handlers::two_factor;
use crate::models::{AuditEntry, Invitation, User};
use crate::names::IsName;
use crate::services::vault::{MB_PER_GB, Vault};

const TAKEN: &str = "This name is already taken.";

/// Only with a signed link.
pub async fn create(invitation: Invitation) -> laravel::Result<Page> {
    laravel::abort_if(invitation.used_at.is_some(), 404)?;
    Ok(inertia::render(
        "Auth/SignUp",
        props! { needsCode => false, limitGb => invitation.limit_gb },
    ))
}

#[laravel::input]
#[validate(anyone)]
pub struct InvitedUser {
    #[validate(required, IsName, unique(User::name))]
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

pub async fn store(
    auth: Auth<User>,
    vault: Inject<Vault>,
    invitation: Invitation,
    Valid(form): Valid<InvitedUser>,
) -> laravel::Result<Redirect> {
    laravel::abort_if(invitation.used_at.is_some(), 404)?;
    // Somebody on the server can have made apps for a name that is not a user yet. A guest must not get those.
    if vault.has_account(&form.name).await? {
        invalid!(name => TAKEN);
    }
    let created = db::transaction(async |_| {
        let unused = Invitation::query().filter(Invitation::id.eq(invitation.id) & Invitation::open());
        laravel::abort_if(
            update!(unused {
                used_at: laravel::now()
            })
            .await?
                == 0,
            404,
        )?;
        let user = create!(User {
            name: &form.name,
            password: &form.password,
            is_admin: false,
            time_zone: &form.time_zone,
            terms_accepted_at: laravel::now(),
        })
        .await?;
        if let Some(limit_gb) = invitation.limit_gb {
            vault.set_account_limit(&user.name, Some(limit_gb * MB_PER_GB)).await?;
        }
        Ok(user)
    })
    .await;
    let user = match created {
        // Somebody else took it a moment ago.
        Err(error) if db::is_unique_violation(&error) => invalid!(name => TAKEN),
        created => created?,
    };
    AuditEntry::record(
        &user,
        &user.name,
        "Signed up with an invitation and accepted the terms.",
    )
    .await?;
    auth.login(&user).await?;
    auth.confirm_password(&form.password).await?;
    Ok(redirect!(two_factor::show))
}
