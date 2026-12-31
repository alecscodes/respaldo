//! What the vault does by itself, every hour and after every backup: move to the trash what the
//! policy no longer needs, and empty the trash after 7 days.

use crate::{
    Vault, io,
    registry::Book,
    runs::{self, AFTER_START, restic},
    store,
};
use anyhow::anyhow;
use respaldo_protocol::warn;
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

const HOUR: Duration = Duration::from_secs(60 * 60);

pub async fn every_hour(vault: Arc<Vault>) {
    let mut last = Instant::now();
    tokio::time::sleep(AFTER_START).await;
    loop {
        let passed = last.elapsed();
        last = Instant::now();
        for app in vault.config.apps.keys() {
            clean(&vault, app, passed).await;
        }
        tokio::time::sleep(HOUR).await;
    }
}

pub async fn clean(vault: &Vault, app: &str, passed: Duration) {
    // Another one would find the app closed and leave its work for an hour later.
    let _turn = vault.cleaning.lock().await;
    let policy = vault.config.apps[app].retention.unwrap_or(vault.config.retention);
    let change = async |snapshots| {
        let change = |book: &mut Book| Ok((book.clean(policy, passed, snapshots), book.expired()));
        vault.registry.change(vault, app, change).await
    };
    let cleaned = match store::names(&vault.repo(app).join("snapshots")).await {
        Ok(snapshots) => change(snapshots).await,
        Err(e) => Err(io(e)),
    };
    match cleaned {
        Ok(((trashed, gone), expired)) => {
            if !trashed.is_empty() {
                warn(format!("{app}: moved to the trash: {trashed:?}"));
            }
            if !gone.is_empty() {
                warn(format!("{app}: deleted after 7 days in the trash: {gone:?}"));
            }
            if !expired.is_empty() && vault.runs.close(app) {
                if let Err(e) = free(vault, app, &expired).await {
                    warn(format!("{app}: cannot free the space of deleted backups, trying again in an hour: {e:#}"));
                }
                vault.runs.clear(app);
            }
        }
        Err((_, why)) => warn(format!("{app}: cannot clean up: {why}")),
    }
}

/// Deletes snapshots and the data that nothing else needs.
async fn free(vault: &Vault, app: &str, expired: &[String]) -> anyhow::Result<()> {
    runs::forget(vault, app).await?;
    // No machine is working, and an earlier restic of this vault has ended: see the lock of the folder.
    restic(vault, app, &["unlock", "--remove-all"]).await?;
    // Those that are already gone are ignored.
    let ids = expired.iter().map(String::as_str);
    restic(vault, app, &["forget"].into_iter().chain(ids).collect::<Vec<_>>()).await?;
    restic(vault, app, &["prune"]).await?;
    // Only now, so that after a sudden stop all of this happens again.
    let deleted = |book: &mut Book| {
        book.deleted(expired);
        Ok(())
    };
    vault.registry.change(vault, app, deleted).await.map_err(|(_, why)| anyhow!(why))
}
