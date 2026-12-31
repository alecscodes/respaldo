use laravel::model::create;
use laravel::prelude::*;
use laravel::url;

use crate::http::handlers::sign_ups;
use crate::models::Invitation;

/// Lets one person make an account in the next 7 days.
pub async fn invite(limit_gb: Option<u64>) -> laravel::Result<Invitation> {
    create!(Invitation {
        limit_gb,
        expires_at: laravel::now() + 7.days()
    })
    .await
}

/// The link of an invitation.
pub fn address_of(invitation: &Invitation) -> laravel::Result<String> {
    url::temporary_signed_route(sign_ups::create, invitation.expires_at, invitation)
}
