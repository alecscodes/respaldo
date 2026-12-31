use laravel::cache;
use laravel::prelude::*;
use laravel::time::Timestamp;

use crate::actions::LAST_CHECK;
use crate::services::vault::Vault;

/// For a monitor on another machine. It says that something is wrong and not what, because anyone can ask.
pub async fn show(vault: Inject<Vault>) -> laravel::Result<(StatusCode, &'static str)> {
    let last_check: Option<Timestamp> = cache::get(LAST_CHECK).await?;
    let is_checked = last_check.is_some_and(|time| (laravel::now().timestamp() - time).as_mins() < 15);
    if is_checked && vault.overview().await.is_ok() {
        Ok((StatusCode::OK, "ok"))
    } else {
        Ok((StatusCode::SERVICE_UNAVAILABLE, "not ok"))
    }
}
