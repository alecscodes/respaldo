use laravel::auth::Auth;
use laravel::http::{Next, middleware};
use laravel::prelude::*;

use crate::http::handlers::{sessions, two_factor};
use crate::models::User;

/// Until two-factor is set up, nothing else can be opened. After a user is closed, nothing at all.
#[middleware]
pub async fn require_access(auth: Auth<User>, request: Request, next: Next) -> laravel::Result<Response> {
    match auth.user().await? {
        Some(user) if user.closed_at.is_some() => {
            auth.logout().await?;
            Ok(redirect!(sessions::create).into_response())
        }
        Some(user) if !user.has_two_factor() => Ok(redirect!(two_factor::show).into_response()),
        _ => Ok(next.run(request).await),
    }
}
