use laravel::Enum;
use laravel::auth::{Access, policy};
use laravel::crypt::Encrypted;
use laravel::model::model;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::User;

#[derive(Clone, Copy, Debug, Deserialize, Enum, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    Telegram,
    Ntfy,
    Webhook,
    Discord,
    Slack,
}

/// Where messages for a user go.
#[model]
pub struct Channel {
    pub id: u64,
    #[serde(skip)]
    pub user_id: u64,
    pub kind: ChannelKind,
    /// The chat for Telegram, and an address for all others. Whoever knows the address may send to it.
    #[serde(skip)]
    pub address: Encrypted<String>,
    #[serde(skip)]
    pub token: Option<Encrypted<String>>,
    /// Why the last message did not arrive.
    pub last_error: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

pub struct ChannelPolicy;

#[policy]
impl ChannelPolicy {
    pub fn change(user: &User, channel: &Channel) -> Access {
        if user.id == channel.user_id {
            Access::allow()
        } else {
            Access::deny_as_not_found()
        }
    }
}
