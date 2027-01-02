use laravel::context;
use laravel::model::{create, model};
use laravel::time::Timestamp;

use crate::models::User;

/// The actor of the commands on the server. No user can have this name, and read what was done to others.
pub const CONSOLE: &str = "the server";
/// Where a request came from, in its context.
pub const IP_ADDRESS: &str = "ip-address";

/// Who changed what, when and from where. Nothing changes or removes an entry.
#[model]
pub struct AuditEntry {
    pub id: u64,
    pub account: String,
    pub actor: String,
    pub text: String,
    pub ip_address: Option<String>,
    pub created_at: Timestamp,
}

impl AuditEntry {
    /// `account` is the one that was changed, for most actions that of the actor.
    pub async fn record(actor: &User, account: &str, text: impl Into<String>) -> laravel::Result<()> {
        create!(AuditEntry {
            account,
            actor: &actor.name,
            text: text.into(),
            ip_address: context::get_hidden::<String>(IP_ADDRESS),
            created_at: laravel::now(),
        })
        .await?;
        Ok(())
    }
}
