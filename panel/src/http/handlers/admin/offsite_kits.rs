use laravel::auth::Authenticated;
use laravel::cache;
use laravel::prelude::*;

use crate::http::handlers::{back_with, landing, save_text};
use crate::kits;
use crate::models::{AuditEntry, User, UserPolicy};
use crate::services::vault::{Overview, Vault};

/// The cache has the place of the copy whose kit somebody has kept.
const KEPT: &str = "kept-kit";

/// The recovery kit of the off-site copy. It is not kept anywhere here.
pub async fn show(user: Authenticated<User>, vault: Inject<Vault>) -> laravel::Result<Response> {
    user.authorize(UserPolicy::administer, ()).await?;
    let kit = vault.offsite_kit().await?;
    let text = "Downloaded the recovery kit of the off-site copy.";
    AuditEntry::record(&user, &user.name, text).await?;
    let text = kits::of_offsite(&kit, &route!(landing::show)?);
    Ok(save_text("respaldo-recovery.txt", text))
}

/// Somebody says that the kit is in a safe place. For another place the page asks again.
pub async fn store(user: Authenticated<User>, vault: Inject<Vault>) -> laravel::Result<Redirect> {
    user.authorize(UserPolicy::administer, ()).await?;
    let place = vault.overview().await?.offsite.map(|copy| copy.repository);
    laravel::abort_if(place.is_none(), 404)?;
    cache::put(KEPT, place, 36_500.days()).await?;
    AuditEntry::record(&user, &user.name, "Confirmed that the recovery kit is kept.").await?;
    back_with("Good. Without that kit nobody can read the copy.")
}

pub async fn is_kept(overview: &Overview) -> laravel::Result<bool> {
    let kept: Option<String> = cache::get(KEPT).await?;
    Ok(overview
        .offsite
        .as_ref()
        .is_some_and(|copy| Some(&copy.repository) == kept.as_ref()))
}
