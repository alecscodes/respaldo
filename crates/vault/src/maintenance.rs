//! What the vault does by itself, every hour and after every backup: move to the trash what the
//! policy no longer needs, empty the trash after 7 days or earlier when the space runs out, and tell
//! the owner when that is not enough.

use crate::{
    Vault,
    registry::Book,
    runs::{self, AFTER_START, restic},
    space, store,
};
use anyhow::{Context, anyhow};
use respaldo_protocol::warn;
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

const HOUR: Duration = Duration::from_secs(60 * 60);
const SMALL_PRUNE: &[&str] = &["prune", "--max-repack-size", "0"];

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

/// Without making anybody wait.
pub fn clean_now(vault: &Arc<Vault>, app: &str) {
    let (vault, app) = (vault.clone(), app.to_string());
    tokio::spawn(async move { clean(&vault, &app, Duration::ZERO).await });
}

/// What the owner should know now, if anything.
pub async fn notice(vault: &Vault, app: &str) -> Option<String> {
    let space = space::measure(vault, app).await.ok().and_then(|space| space.notice());
    [vault.registry.notice(app).await, space].into_iter().flatten().reduce(|a, b| format!("{a}. {b}"))
}

async fn clean(vault: &Vault, app: &str, passed: Duration) {
    // Another one would find the app closed and leave its work for an hour later.
    let _turn = vault.cleaning.lock().await;
    if let Err(e) = make_room(vault, app, passed).await {
        warn(format!("{app}: cannot clean up, trying again in an hour: {e:#}"));
    }
    if let Some(notice) = vault.registry.notice(app).await {
        warn(format!("{app}: {notice}"));
    }
    let space = match space::measure(vault, app).await {
        Ok(space) => space,
        Err(e) => return warn(format!("{app}: cannot measure the space: {e}")),
    };
    let notice = space.notice();
    // When the owner has to decide, it is said again every time.
    let last = vault.notices.lock().expect("notices").insert(app.into(), notice.clone()).flatten();
    if last != notice || space.over() {
        warn(format!("{app}: {}", notice.as_deref().unwrap_or("there is enough space again")));
    }
}

async fn make_room(vault: &Vault, app: &str, passed: Duration) -> anyhow::Result<()> {
    let policy = vault.config.apps[app].retention.unwrap_or(vault.config.retention);
    let space = space::measure(vault, app).await.context("cannot measure the space")?;
    let over = space.over();
    let snapshots = store::names(&vault.repo(app).join("snapshots")).await?;
    let cleaning = |book: &mut Book| Ok((book.clean(policy, passed, snapshots, over), book.expired()));
    let ((trashed, gone), expired) =
        vault.registry.change(vault, app, cleaning).await.map_err(|(_, why)| anyhow!(why))?;
    if !trashed.is_empty() {
        warn(format!("{app}: moved to the trash: {trashed:?}"));
    }
    if !gone.is_empty() {
        warn(format!("{app}: deleted from the trash: {gone:?}"));
    }
    // What a backup that was cut short has sent is in no snapshot, so it only shows as space in use.
    let leftovers = over && space.used > vault.pruned.lock().expect("pruned").get(app).copied().unwrap_or(0);
    if expired.is_empty() && !leftovers || !vault.runs.close(app, over) {
        return Ok(());
    }
    let freed = free(vault, app, &expired).await;
    vault.runs.clear(app);
    freed?;
    let used = space::measure(vault, app).await?.used;
    vault.pruned.lock().expect("pruned").insert(app.into(), used);
    Ok(())
}

/// Deletes snapshots and the data that nothing else needs.
async fn free(vault: &Vault, app: &str, expired: &[String]) -> anyhow::Result<()> {
    runs::forget(vault, app).await?;
    if !expired.is_empty() {
        // Those that are already gone are ignored.
        let ids = expired.iter().map(String::as_str);
        restic_alone(vault, app, &["forget"].into_iter().chain(ids).collect::<Vec<_>>()).await?;
    }
    if let Err(e) = restic_alone(vault, app, &["prune"]).await {
        // On a full disk there is no room to rewrite files that are only partly needed. Deleting the others needs none.
        warn(format!("{app}: {e:#}. Trying with less space"));
        if let Err(e) = restic_alone(vault, app, SMALL_PRUNE).await {
            warn(format!("{app}: {e:#}. Trying without what was never confirmed"));
            prune_after_junk(vault, app).await?;
        }
    }
    // Only now, so that after a sudden stop all of this happens again.
    let deleted = |book: &mut Book| {
        book.deleted(expired);
        Ok(())
    };
    vault.registry.change(vault, app, deleted).await.map_err(|(_, why)| anyhow!(why))
}

/// No machine is working, and an earlier restic of this vault has ended: see the lock of the folder. So a lock
/// that is still there belongs to nobody. Restic leaves one behind when it fails.
async fn restic_alone(vault: &Vault, app: &str, args: &[&str]) -> anyhow::Result<()> {
    restic(vault, app, &["unlock", "--remove-all"]).await?;
    restic(vault, app, args).await.map(drop)
}

/// A machine can send files that restic cannot read, and then restic deletes nothing. Snapshots that belong to
/// no backup go, and the index is made again from the data.
async fn prune_after_junk(vault: &Vault, app: &str) -> anyhow::Result<()> {
    let folder = vault.repo(app).join("snapshots");
    let confirmed: Vec<String> = vault.registry.held(app).await.into_iter().flat_map(|b| b.snapshots).collect();
    for id in store::names(&folder).await?.iter().filter(|id| !confirmed.contains(id)) {
        store::remove(&folder.join(id)).await?;
    }
    restic_alone(vault, app, &["repair", "index", "--read-all-packs"]).await?;
    restic_alone(vault, app, SMALL_PRUNE).await
}
