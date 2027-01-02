use laravel::config::Section;
use laravel::console::{Console, command};

use crate::actions;
use crate::config::Panel;

/// Copy the panel into RESPALDO_COPY_FOLDER now, and not only at the next hour.
#[command("panel:copy")]
async fn copy_panel(panel: Section<Panel>, console: &mut Console) -> laravel::Result<u8> {
    if panel.copy_folder.is_none() {
        console.error("RESPALDO_COPY_FOLDER is not set.");
        return Ok(1);
    }
    actions::copy_panel().await?;
    Ok(0)
}
