use laravel::auth::TwoFactorCredentials;
use laravel::console::{Console, command};
use laravel::crypt::Encrypted;
use laravel::model::{create, update};

use crate::models::{AuditEntry, CONSOLE, User};

/// Give a user who is locked out a new password, and let them set up two-factor again.
#[command("user:reset")]
async fn reset_user(
    /// The name of the user.
    name: String,
    console: &mut Console,
) -> laravel::Result<()> {
    let mut user = User::query().filter(User::name.eq(&name)).first_or_fail().await?;
    let password = laravel::str::random(20);
    // The new password also ends every session of the user.
    update!(user {
        password: &password,
        two_factor: None::<Encrypted<TwoFactorCredentials>>
    })
    .await?;
    create!(AuditEntry {
        account: &name,
        actor: CONSOLE,
        text: "Reset the password and two-factor on the server.",
        created_at: laravel::now(),
    })
    .await?;
    console.line(format!("The new password of {name} is {password}"));
    Ok(())
}
