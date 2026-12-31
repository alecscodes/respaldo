use std::path::Path;
use std::{fs, io};

use laravel::cache;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, DatabaseManager};
use laravel::prelude::*;

use crate::config::Panel;
use crate::storage::{self, DATABASE, KEY};

/// The cache has the time of the last copy, for the page Server.
pub const LAST_COPY: &str = "last-copy";

/// Leaves a copy of the panel in the folder that becomes a part of the off-site copy: the database, and the key that
/// opens the two-factor secrets in it. Nothing is written when nothing is different.
pub async fn copy_panel() -> laravel::Result<()> {
    let config = laravel::config();
    let Some(folder) = config.section::<Panel>().copy_folder.as_ref().map(Path::new) else {
        return Ok(());
    };
    let copy = folder.join(DATABASE);
    let key = config.app.key.clone().unwrap_or_default();
    if fs::read_to_string(folder.join(KEY)).ok() != Some(key.clone()) {
        // On a new server it may be the only one that is left of the old panel.
        if copy.exists() {
            let problem = format!(
                "The copy in {} is of another panel, so it stays as it is. To use it, start this panel without its own database. To replace it, delete it.",
                folder.display()
            );
            return Err(io::Error::other(problem).into());
        }
        storage::replace(&folder.join(KEY), key.as_bytes())?;
    }

    // SQLite writes into a file that is there and empty. This way nobody else can read it, not for a moment.
    let new = folder.join("panel.sqlite.new");
    storage::replace(&new, b"")?;
    let target = new.display().to_string();
    db::query!("VACUUM INTO {target}").statement().await?;
    forget_sessions(&new).await?;
    if fs::read(&copy).ok() == Some(fs::read(&new)?) {
        fs::remove_file(new)?;
    } else {
        fs::File::open(&new)?.sync_all()?;
        fs::rename(new, copy)?;
    }
    cache::put(LAST_COPY, laravel::now().timestamp(), 36_500.days()).await
}

/// A copy must not sign anybody in. Without these tables the same data also gives the same file every time.
async fn forget_sessions(copy: &Path) -> laravel::Result<()> {
    let database = laravel::resolve::<DatabaseManager>().await?;
    // Without a write-ahead log beside it.
    let address = format!("sqlite://{}?mode=rw&journal_mode=delete", copy.display());
    let copy = database.connect(ConnectionConfig::new(address))?;
    db::query!(
        copy,
        "DELETE FROM sessions; DELETE FROM cache; DELETE FROM cache_locks; VACUUM"
    )
    .unprepared()
    .await?;
    Ok(())
}
