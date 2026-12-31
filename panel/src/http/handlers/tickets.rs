use laravel::auth::Authenticated;
use laravel::http::Json;
use laravel::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::models::{AuditEntry, User};
use crate::names::Name;
use crate::services::vault::Vault;

#[derive(Clone, Copy, Debug, Deserialize, Enum, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Zip,
    Tar,
    File,
    View,
}

#[laravel::input]
#[validate(authenticated)]
#[derive(Serialize)]
pub struct Order {
    #[validate(required)]
    format: Format,
    #[validate(required, max_items(10_000))]
    places: Vec<Place>,
}

#[laravel::input]
#[derive(Serialize)]
pub struct Place {
    /// Without it, from every part. A folder of an upload can be in several.
    #[validate(max_length(200))]
    #[serde(skip_serializing_if = "Option::is_none")]
    part: Option<String>,
    #[validate(required, max_length(5000))]
    path: String,
}

/// The browser then gets the files from the vault itself.
pub async fn store(
    user: Authenticated<User>,
    vault: Inject<Vault>,
    Params((Name(app), number)): Params<(Name, u64)>,
    Valid(order): Valid<Order>,
) -> laravel::Result<Json<Value>> {
    let ticket = vault.account(&user).ticket(&app, number, &order).await?;
    let action = if order.format == Format::View {
        "Looked at"
    } else {
        "Downloaded"
    };
    let count = order.places.len();
    let what = if count == 1 {
        "file or folder"
    } else {
        "files or folders"
    };
    let text = format!("{action} {count} {what} of backup {number} of {app}.");
    AuditEntry::record(&user, &user.name, text).await?;
    Ok(Json(ticket))
}
