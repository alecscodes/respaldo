use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::invite;
use crate::http::handlers::back_with;
use crate::models::{AuditEntry, Invitation, User, UserPolicy};

#[laravel::input]
#[validate(authorize(UserPolicy::administer))]
pub struct NewInvitation {
    #[validate(between(1, 1_000_000))]
    limit_gb: Option<u64>,
}

pub async fn store(user: Authenticated<User>, Valid(form): Valid<NewInvitation>) -> laravel::Result<Redirect> {
    invite(form.limit_gb).await?;
    AuditEntry::record(&user, &user.name, "Made an invitation.").await?;
    back_with("Copy the link and give it to one person.")
}

pub async fn destroy(user: Authenticated<User>, invitation: Invitation) -> laravel::Result<Redirect> {
    user.authorize(UserPolicy::administer, ()).await?;
    invitation.delete().await?;
    AuditEntry::record(&user, &user.name, "Took an invitation back.").await?;
    back_with("The link does not work any more.")
}
