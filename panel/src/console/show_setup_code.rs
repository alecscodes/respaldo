use laravel::console::{Console, command};

use crate::actions::setup_code;

/// Print the code that makes the first administrator, or nothing when there is one.
#[command("setup:code")]
async fn show_setup_code(console: &mut Console) -> laravel::Result<()> {
    if let Some(code) = setup_code().await? {
        console.line(code);
    }
    Ok(())
}
