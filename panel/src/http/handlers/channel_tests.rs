use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::back_with;
use crate::models::{Channel, ChannelPolicy, User};
use crate::services::messenger::{self, Message};

pub async fn store(user: Authenticated<User>, mut channel: Channel) -> laravel::Result<Redirect> {
    user.authorize(ChannelPolicy::change, &channel).await?;
    let message = Message {
        title: "Respaldo: a test".to_owned(),
        text: "You get the messages about your backups here.".to_owned(),
    };
    if messenger::send(&mut channel, &message).await? {
        return back_with("The test was sent.");
    }
    back_with(format!(
        "The test did not arrive. {}",
        channel.last_error.unwrap_or_default()
    ))
}
