use std::collections::BTreeMap;

use laravel::auth::Authenticated;
use laravel::hash::Password;
use laravel::prelude::*;
use laravel::validation::invalid;
use serde::{Deserialize, Serialize};

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, User, UserPolicy};
use crate::services::vault::{Vault, VaultError};

#[derive(Clone, Copy, Debug, Deserialize, Enum, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaceKind {
    S3,
    B2,
    Sftp,
    Folder,
}

#[laravel::input]
#[validate(authorize(UserPolicy::administer))]
pub struct Place {
    #[validate(required)]
    kind: PlaceKind,
    #[validate(required, max_length(1000))]
    address: String,
    #[validate(required_if(kind, [PlaceKind::S3, PlaceKind::B2]), max_length(500))]
    key_id: Option<Password>,
    #[validate(required_if(kind, [PlaceKind::S3, PlaceKind::B2]), max_length(500))]
    key: Option<Password>,
    /// Some providers of S3 ask for it.
    #[validate(max_length(100))]
    region: Option<Password>,
}

/// The vault tries the place at once, and keeps the keys. They never come back to the browser.
pub async fn update(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Valid(form): Valid<Place>,
) -> laravel::Result<Redirect> {
    let names: &[&str] = match form.kind {
        PlaceKind::S3 => &["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "AWS_DEFAULT_REGION"],
        PlaceKind::B2 => &["B2_ACCOUNT_ID", "B2_ACCOUNT_KEY"],
        PlaceKind::Sftp | PlaceKind::Folder => &[],
    };
    let values = [form.key_id, form.key, form.region];
    let environment: BTreeMap<&str, String> = names
        .iter()
        .zip(values)
        .filter_map(|(name, value)| Some((*name, value?.as_str().trim().to_owned())))
        .collect();
    let address = &form.address;
    let repository = match form.kind {
        PlaceKind::S3 => format!("s3:{address}"),
        PlaceKind::B2 => format!("b2:{address}"),
        PlaceKind::Sftp => format!("sftp:{address}"),
        PlaceKind::Folder => address.clone(),
    };
    match vault.choose_offsite(&repository, &environment).await {
        // Beside the form, so that nobody has to type it again.
        Err(error @ VaultError::Refused(_)) => invalid!(address => error.to_string()),
        done => done?,
    }
    AuditEntry::record(&user, &user.name, format!("Chose {repository} for the off-site copy.")).await?;
    back_with("The first copy has begun. Now keep the recovery kit.")
}

pub async fn destroy(user: Authenticated<User>, vault: Inject<Vault>) -> laravel::Result<Redirect> {
    user.authorize(UserPolicy::administer, ()).await?;
    vault.stop_offsite().await?;
    AuditEntry::record(&user, &user.name, "Stopped the off-site copy.").await?;
    back_with("Nothing is copied any more. What is there stays.")
}
