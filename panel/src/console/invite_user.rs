use laravel::console::{Console, command};
use laravel::model::create;

use crate::actions::{address_of, invite};
use crate::models::{AuditEntry, CONSOLE, User};

/// Print a link with which one person can make an account.
#[command("user:invite")]
async fn invite_user(
    /// Who gets it, for the list of activity. The person can still choose another name.
    name: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    if User::query().filter(User::name.eq(&name)).exists().await? {
        console.error(format!("There is already a user {name}."));
        return Ok(1);
    }
    let invitation = invite(None).await?;
    create!(AuditEntry {
        account: &name,
        actor: CONSOLE,
        text: format!("Made an invitation for {name} on the server."),
        created_at: laravel::now(),
    })
    .await?;
    console.line(address_of(&invitation)?);
    Ok(0)
}
