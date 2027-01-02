use laravel::cache;
use laravel::prelude::*;

use crate::models::User;

const KEY: &str = "setup-code";

/// Whoever can read the log or the disk of the server may make the first administrator. The code stays the same until
/// then, so that it does not matter which process made it. With a user there is none.
pub async fn setup_code() -> laravel::Result<Option<String>> {
    if User::query().exists().await? {
        return Ok(None);
    }
    // When two processes start at once, both must end up with the code of the first.
    cache::add(KEY, laravel::str::random(20), 3650.days()).await?;
    cache::get(KEY).await
}

/// The one who asks also has to see that there is no user yet, because the code stays.
pub async fn is_setup_code(code: &str) -> laravel::Result<bool> {
    Ok(cache::get::<String>(KEY)
        .await?
        .is_some_and(|expected| expected == code))
}
