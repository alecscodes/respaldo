use laravel::auth::Authenticated;
use laravel::model::update;
use laravel::prelude::*;
use laravel::time::Timestamp;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User, UserPolicy};

pub async fn store(user: Authenticated<User>, mut other: User) -> laravel::Result<Redirect> {
    user.authorize(UserPolicy::administer, ()).await?;
    update!(other {
        closed_at: None::<Timestamp>
    })
    .await?;
    AuditEntry::record(&user, &other.name, format!("Opened the user {} again.", other.name)).await?;
    back_with(format!("{} can sign in again.", other.name))
}
