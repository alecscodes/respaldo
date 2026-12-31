use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::models::User;
use crate::services::vault::{ARCHIVES, Vault, VaultError};

/// What somebody uploaded by hand, and what is still on its way.
pub async fn index(user: Authenticated<User>, vault: Inject<Vault>) -> laravel::Result<Page> {
    let account = vault.account(&user);
    let uploads = if_there(account.uploads().await)?;
    let backups = if_there(account.backups(ARCHIVES).await)?;
    Ok(inertia::render("Archives/Index", props! { uploads, backups }))
}

/// The vault makes the app with the first upload. When it does not answer, every page says so.
fn if_there<T>(list: Result<Vec<T>, VaultError>) -> Result<Vec<T>, VaultError> {
    match list {
        Err(VaultError::NotFound(_) | VaultError::Unreachable) => Ok(vec![]),
        list => list,
    }
}
