use laravel::auth::Authenticated;
use laravel::model::create;
use laravel::prelude::*;
use laravel::validation::invalid;

use crate::http::handlers::back_with;
use crate::models::{AuditEntry, Channel, ChannelKind, ChannelPolicy, User};

#[laravel::input]
#[validate(authenticated, form = "channel")]
pub struct NewChannel {
    #[validate(required)]
    kind: ChannelKind,
    #[validate(required, max_length(500))]
    address: String,
    #[validate(max_length(500), regex(r"\A[!-~]+\z"))]
    token: Option<String>,
}

pub async fn store(user: Authenticated<User>, Valid(form): Valid<NewChannel>) -> laravel::Result<Redirect> {
    if form.kind == ChannelKind::Telegram {
        let is_token = |token: &String| {
            token
                .bytes()
                .all(|letter| letter.is_ascii_alphanumeric() || b":_-".contains(&letter))
        };
        if !form.token.as_ref().is_some_and(is_token) {
            invalid!(token => "Telegram needs the token of your bot, such as 123456:ABC-def.");
        }
    } else if !is_web_address(&form.address) {
        invalid!(address => "This is not a full address, such as https://ntfy.sh/my-secret-name.");
    }
    if Channel::query().filter(Channel::user_id.eq(user.id)).count().await? >= 10 {
        invalid!(kind => "10 channels are the most.");
    }
    create!(Channel {
        user_id: user.id,
        kind: form.kind,
        address: form.address,
        token: form.token
    })
    .await?;
    AuditEntry::record(&user, &user.name, format!("Added a channel: {:?}.", form.kind)).await?;
    back_with("Saved. Send a test to see that it works.")
}

pub async fn destroy(user: Authenticated<User>, channel: Channel) -> laravel::Result<Redirect> {
    user.authorize(ChannelPolicy::change, &channel).await?;
    let kind = channel.kind;
    channel.delete().await?;
    AuditEntry::record(&user, &user.name, format!("Removed a channel: {kind:?}.")).await?;
    back_with("The channel is removed.")
}

fn is_web_address(text: &str) -> bool {
    laravel::http::client::reqwest::Url::parse(text)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
}
