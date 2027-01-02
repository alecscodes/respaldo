//! What the vault does by itself, every hour and after every backup: move to the trash what the
//! policy no longer needs, empty the trash after 7 days or earlier when the space runs out, and tell
//! the owner when that is not enough.

use crate::{
    Vault, archives, catalogue,
    registry::{Book, sure},
    runs::{self, AFTER_START, restic},
    settings::Config,
    space::{self, Notice, Space},
    store,
};
use anyhow::{Context, anyhow, ensure};
use respaldo_protocol::warn;
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use tokio::{fs, time::Instant};

pub const HOUR: Duration = Duration::from_secs(60 * 60);
const SMALL_PRUNE: &[&str] = &["prune", "--max-repack-size", "0"];

pub async fn every_hour(vault: Arc<Vault>) {
    let mut last = Instant::now();
    tokio::time::sleep(AFTER_START).await;
    loop {
        let passed = last.elapsed();
        last = Instant::now();
        for app in vault.settings.now().apps.keys() {
            if vault.registry.read(app, |book| book.removed).await == Ok(true) {
                bury(&vault, app, passed).await;
            } else {
                tend(&vault, app, passed).await;
            }
        }
        if let Err(e) = archives::tidy(&vault).await {
            warn(format!("cannot remove what is left of old uploads: {e}"));
        }
        tokio::time::sleep(HOUR).await;
    }
}

/// Without making anybody wait.
pub fn clean_now(vault: &Arc<Vault>, app: &str) {
    let (vault, app) = (vault.clone(), app.to_string());
    tokio::spawn(async move { tend(&vault, &app, Duration::ZERO).await });
}

async fn tend(vault: &Arc<Vault>, app: &str, passed: Duration) {
    // One at a time. While the list of files is made nothing can be deleted, and the next cleaning would leave its
    // work for an hour later.
    let _turn = vault.cleaning.lock().await;
    clean(vault, app, passed).await;
    catalogue::update(vault, app).await;
    vault.offsite.ask();
}

/// What the owner should know now.
pub async fn notices(vault: &Vault, app: &str, space: Option<Space>) -> Vec<Notice> {
    let from_book = vault.registry.read(app, Book::notices).await.unwrap_or_default();
    from_book.into_iter().chain(space.and_then(|space| space.notice())).collect()
}

/// Deletes an app that was removed 7 days ago. Until then the owner can bring it back.
async fn bury(vault: &Vault, app: &str, passed: Duration) {
    let _turn = vault.cleaning.lock().await;
    let over = vault.registry.change(vault, app, |book| Ok(book.bury(passed))).await == Ok(true);
    if !over || !vault.runs.close(app, true) {
        return;
    }
    match delete(vault, app).await {
        Ok(()) => warn(format!("{app}: was removed 7 days ago, and is now deleted")),
        Err(e) => warn(format!("{app}: cannot delete it, trying again in an hour: {e:#}")),
    }
    vault.runs.clear(app);
}

/// Until the settings forget the app, all of this can be done again. What may stay behind after that is an empty
/// book and a password, and a new app with this name takes them over.
async fn delete(vault: &Vault, app: &str) -> anyhow::Result<()> {
    runs::forget(vault, app).await?;
    match fs::remove_dir_all(vault.repo(app)).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    catalogue::remove(&catalogue::path(vault, app))?;
    let password = vault.settings.now().apps.get(app).map(|app| app.password_file.clone());
    let forget = |config: &mut Config| {
        config.forget(app);
        Ok(())
    };
    vault.settings.change(vault, forget).await.map_err(|(_, why)| anyhow!(why))?;
    vault.registry.remove(&vault.data, app).await?;
    vault.spaces.lock().expect("spaces").remove(app);
    if let Some(password) = password.filter(|file| file.is_relative()) {
        store::remove(&vault.settings.path(&password)).await?;
    }
    Ok(())
}

async fn clean(vault: &Vault, app: &str, passed: Duration) {
    if let Err(e) = make_room(vault, app, passed).await {
        warn(format!("{app}: cannot clean up, trying again in an hour: {e:#}"));
    }
    for notice in vault.registry.read(app, Book::notices).await.unwrap_or_default() {
        warn(format!("{app}: {}", notice.text));
    }
    let space = match space::measure(vault, app).await {
        Ok(space) => space,
        Err(e) => return warn(format!("{app}: cannot measure the space: {e}")),
    };
    let notice = space.notice();
    // When the owner has to decide, it is said again every time.
    let last = vault.notices.lock().expect("notices").insert(app.into(), notice.clone()).flatten();
    if last != notice || space.over() {
        warn(format!("{app}: {}", notice.as_ref().map_or("there is enough space again", |notice| &notice.text)));
    }
}

async fn make_room(vault: &Vault, app: &str, passed: Duration) -> anyhow::Result<()> {
    if vault.registry.read(app, Book::frozen).await == Ok(true) {
        return Ok(());
    }
    let default = vault.settings.now().retention;
    let space = space::measure(vault, app).await.context("cannot measure the space")?;
    let over = space.over();
    let snapshots = store::names(&vault.repo(app).join("snapshots")).await?;
    let cleaning = |book: &mut Book| {
        let policy = book.choice.retention.unwrap_or(default);
        Ok((book.clean(policy, passed, snapshots, over), book.expired().is_empty()))
    };
    let ((trashed, gone), nothing_expired) =
        vault.registry.change(vault, app, cleaning).await.map_err(|(_, why)| anyhow!(why))?;
    if !trashed.is_empty() {
        warn(format!("{app}: moved to the trash: {trashed:?}"));
    }
    if !gone.is_empty() {
        warn(format!("{app}: deleted from the trash: {gone:?}"));
    }
    // What a backup that was cut short has sent is in no snapshot, so it only shows as space in use.
    let leftovers = over && space.used > vault.pruned.lock().expect("pruned").get(app).copied().unwrap_or(0);
    if nothing_expired && !leftovers || !vault.runs.close(app, over) {
        return Ok(());
    }
    let freed = free(vault, app).await;
    vault.runs.clear(app);
    freed?;
    let used = space::measure(vault, app).await?.used;
    vault.pruned.lock().expect("pruned").insert(app.into(), used);
    Ok(())
}

/// Deletes snapshots and the data that nothing else needs.
async fn free(vault: &Vault, app: &str) -> anyhow::Result<()> {
    runs::forget(vault, app).await?;
    // Not what was read before the app was closed, because a backup may have been confirmed since then.
    let expired = vault.registry.read(app, Book::expired).await.map_err(|(_, why)| anyhow!(why))?;
    if !expired.is_empty() {
        // Those that are already gone are ignored.
        let ids = expired.iter().map(String::as_str);
        restic_alone(vault, app, &["forget"].into_iter().chain(ids).collect::<Vec<_>>()).await?;
    }
    if vault.registry.read(app, Book::is_missing_data).await == Ok(false) {
        prune(vault, app).await?;
    }
    // Only now, so that after a sudden stop all of this happens again.
    vault.registry.change(vault, app, sure(|book| book.deleted(&expired))).await.map_err(|(_, why)| anyhow!(why))
}

async fn prune(vault: &Vault, app: &str) -> anyhow::Result<()> {
    let Err(e) = restic_alone(vault, app, &["prune"]).await else { return Ok(()) };
    // On a full disk there is no room to rewrite files that are only partly needed. Deleting the others needs none.
    warn(format!("{app}: {e:#}. Trying with less space"));
    let Err(e) = restic_alone(vault, app, SMALL_PRUNE).await else { return Ok(()) };
    warn(format!("{app}: {e:#}. Trying without what was never confirmed"));
    prune_after_junk(vault, app).await
}

/// No machine is working, and an earlier restic of this vault has ended: see the lock of the folder. So a lock
/// that is still there belongs to nobody. Restic leaves one behind when it fails.
async fn restic_alone(vault: &Vault, app: &str, args: &[&str]) -> anyhow::Result<()> {
    restic(vault, app, &["unlock", "--remove-all"]).await?;
    restic(vault, app, args).await.map(drop)
}

/// Takes files out of a repository. Without the data in the index, restic on the machines sees that it is missing and
/// sends it again. What was still good in it stays, and the damaged files too, in a folder of their own.
pub async fn remove_damaged(vault: &Vault, app: &str, files: &BTreeSet<String>) -> anyhow::Result<()> {
    let _turn = vault.cleaning.lock().await;
    ensure!(vault.runs.close(app, true), "the app is in use");
    let (repo, folder) = (vault.repo(app), vault.data.join("damaged"));
    let removed = async {
        runs::forget(vault, app).await?;
        fs::create_dir_all(&folder).await?;
        let mut packs = vec![];
        for file in files.iter().filter(|file| repo.join(file).exists()) {
            let name = file.rsplit('/').next().unwrap_or_default();
            if file.starts_with("data/") {
                // Restic copies it to here first, but not over what is left of the last time.
                store::remove(&folder.join(format!("pack-{name}"))).await?;
                packs.push(name);
            } else if file.starts_with("index/") || file.starts_with("snapshots/") {
                fs::rename(repo.join(file), folder.join(name)).await?;
            }
        }
        restic(vault, app, &["unlock", "--remove-all"]).await?;
        if !packs.is_empty() {
            let mut command = tokio::process::Command::from(runs::command(vault, app)?);
            let output = command.args(["repair", "packs"]).args(packs).current_dir(&folder).output().await?;
            ensure!(output.status.success(), "restic repair: {}", String::from_utf8_lossy(&output.stderr).trim());
        }
        // Forgets those that are not there at all.
        if restic(vault, app, &["repair", "index"]).await.is_err() {
            remove_junk(vault, app).await?;
        }
        anyhow::Ok(())
    };
    let removed = removed.await;
    vault.runs.clear(app);
    removed
}

/// A machine can send files that restic cannot read, and then restic deletes nothing. Snapshots that belong to
/// no backup go, and the index is made again from the data.
async fn prune_after_junk(vault: &Vault, app: &str) -> anyhow::Result<()> {
    remove_junk(vault, app).await?;
    restic_alone(vault, app, SMALL_PRUNE).await
}

async fn remove_junk(vault: &Vault, app: &str) -> anyhow::Result<()> {
    remove_unconfirmed(vault, app).await?;
    restic_alone(vault, app, &["repair", "index", "--read-all-packs"]).await
}

/// Deletes the snapshots that belong to nothing.
pub async fn remove_unconfirmed(vault: &Vault, app: &str) -> anyhow::Result<()> {
    let folder = vault.repo(app).join("snapshots");
    let used = vault.registry.read(app, Book::used).await.map_err(|(_, why)| anyhow!(why))?;
    for id in store::names(&folder).await?.iter().filter(|id| !used.contains(*id)) {
        store::remove(&folder.join(id)).await?;
    }
    Ok(())
}
