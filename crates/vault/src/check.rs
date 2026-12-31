//! Reads the backups again, a thirtieth of them every day, because a disk can lose data without saying so. What is
//! damaged comes back from the off-site copy, if there is one. If not, it is taken out, so that the next backup sends
//! it again. Until everything is right the owner hears about it, and nothing is deleted.

use crate::{
    Fail, Vault,
    maintenance::{self, HOUR},
    offsite,
    registry::{Book, Damage, Held, sure},
    runs::{self, AFTER_START},
    store,
};
use anyhow::{Context, anyhow, ensure};
use respaldo_protocol::{now_ms, sha256_hex, valid_hash, warn};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::symlink,
    path::Path,
    process::Stdio,
    sync::Arc,
};
use tokio::{
    fs,
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const PARTS: u64 = 30;

/// What is wrong with a repository.
#[derive(Default)]
struct Wrong {
    /// In the words of restic, mostly.
    texts: Vec<String>,
    /// The files that are damaged or missing, as paths in the repository.
    files: BTreeSet<String>,
}

fn refused((_, why): Fail) -> anyhow::Error {
    anyhow!(why)
}

pub async fn every_day(vault: Arc<Vault>) {
    tokio::time::sleep(AFTER_START).await;
    loop {
        for app in vault.settings.now().apps.keys() {
            let look = |book: &Book| (book.checked_ms, book.checks);
            let Ok((last, checks)) = vault.registry.read(app, look).await else { continue };
            // Not too often, and also when the clock was wrong for a while.
            let recent = last.is_some_and(|last| last.abs_diff(now_ms()) < DAY_MS);
            if recent || !vault.is_set_up(app).await {
                continue;
            }
            let part = format!("--read-data-subset={}/{PARTS}", checks % PARTS + 1);
            let done = |book: &mut Book| (book.checks, book.checked_ms) = (checks + 1, Some(now_ms()));
            let result = match mend(&vault, app, Some(&part)).await {
                Ok(()) => vault.registry.change(&vault, app, sure(done)).await.map_err(refused),
                error => error,
            };
            if let Err(e) = result {
                warn(format!("{app}: the check of the backups did not end, trying again in an hour: {e:#}"));
            }
            maintenance::clean_now(&vault, app); // nothing could be deleted meanwhile
        }
        tokio::time::sleep(HOUR).await;
    }
}

/// Checks the structure of a repository and a part of its data, and repairs it. What cannot be repaired is in the
/// book when this returns, also when it returns an error.
pub async fn mend(vault: &Arc<Vault>, app: &str, part: Option<&str>) -> anyhow::Result<()> {
    vault.require_same_folder();
    let reading = vault.read_soon(app, HOUR).await.map_err(refused)?;
    let mut wrong = look(vault, app, part).await?;
    let mut asked = BTreeSet::new();
    // Restic only finds the rest once it can open the repository.
    for _ in 0..3 {
        if wrong.files.is_subset(&asked) {
            break;
        }
        if let Err(e) = offsite::fetch(vault, app, &wrong.files).await {
            // It can still come back, so nothing is taken out.
            note(vault, app, &wrong, BTreeMap::new()).await?;
            return Err(e.context("something is damaged, and the off-site copy could not be asked"));
        }
        asked.append(&mut wrong.files);
        wrong = look(vault, app, part).await?;
    }
    let needs = who_needs(vault, app, &wrong.files).await.unwrap_or_else(|e| {
        warn(format!("{app}: cannot find out which backups are damaged: {e:#}"));
        BTreeMap::new()
    });
    note(vault, app, &wrong, needs).await?;
    drop(reading);
    if wrong.texts.is_empty() {
        return Ok(());
    }
    maintenance::remove_damaged(vault, app, &wrong.files).await?;
    let _reading = vault.read_soon(app, HOUR).await.map_err(refused)?;
    let left = look(vault, app, None).await?;
    if left.texts.is_empty() { note(vault, app, &left, BTreeMap::new()).await } else { Ok(()) }
}

/// One that names a file, if there is one, and not too long.
pub fn clearest(errors: &[String]) -> Option<String> {
    // Some only announce the next one, such as "error for tree 1234:".
    let says_something = |text: &&String| !text.ends_with(':');
    let error = errors.iter().find(|text| text.contains("pack "));
    let error = error.or(errors.iter().find(says_something)).or(errors.first())?;
    Some(error.lines().next().unwrap_or_default().chars().take(200).collect())
}

/// Tells the owner what is wrong now, or that nothing is.
async fn note(vault: &Vault, app: &str, wrong: &Wrong, needs: BTreeMap<u64, String>) -> anyhow::Result<()> {
    let text = clearest(&wrong.texts);
    let note = |book: &mut Book| {
        let last = book.damage.take();
        book.damage = text.map(|text| {
            let Damage { mut files, mut backups, accepted, .. } = last.unwrap_or_default();
            let accepted = accepted && wrong.files.is_subset(&files);
            backups.extend(needs);
            files.extend(wrong.files.iter().cloned());
            Damage { text, files, backups, accepted }
        });
    };
    vault.registry.change(vault, app, sure(note)).await.map_err(refused)
}

/// Finds what is damaged. Changes nothing.
async fn look(vault: &Vault, app: &str, part: Option<&str>) -> anyhow::Result<Wrong> {
    let mut wrong = small_files(vault, app).await?;
    let snapshots = async || {
        let mut names = store::names(&vault.repo(app).join("snapshots")).await?;
        names.sort_unstable();
        std::io::Result::Ok(names)
    };
    let mut errors = vec![];
    for attempt in 1.. {
        let before = snapshots().await?;
        let mut command = Command::from(runs::command(vault, app)?);
        command.args(["check", "--json", "--no-lock"]).args(part);
        errors = errors_of(&mut command).await?;
        // Restic reads the index first. It does not find the data of a backup that arrived after that.
        if errors.is_empty() || snapshots().await? == before {
            break;
        }
        // That is no reason for errors that name a file.
        if attempt == 3 {
            errors.retain(|error| packs_in(error).next().is_some());
            ensure!(!errors.is_empty(), "new backups arrive all the time");
            break;
        }
    }
    if !errors.is_empty() && !opens(vault, app).await? {
        wrong.files.insert("config".into());
    }
    for error in errors {
        wrong.files.extend(packs_in(&error).map(|pack| format!("data/{}/{pack}", &pack[..2])));
        wrong.texts.push(error);
    }
    Ok(wrong)
}

/// Whether the config is right. The name of any other file says that, because it is the hash of its content.
pub async fn opens(vault: &Vault, app: &str) -> anyhow::Result<bool> {
    let mut command = Command::from(runs::command(vault, app)?);
    Ok(command.args(["cat", "config", "--no-lock"]).output().await?.status.success())
}

/// Restic stops at some of these, and does not always say which one it is.
async fn small_files(vault: &Vault, app: &str) -> anyhow::Result<Wrong> {
    let (repo, mut wrong) = (vault.repo(app), Wrong::default());
    for kind in ["keys", "index", "snapshots"] {
        let names = store::names(&repo.join(kind)).await?;
        for name in &names {
            let file = format!("{kind}/{name}");
            // A disk can also refuse to read it.
            if fs::read(repo.join(&file)).await.map_or(true, |content| sha256_hex(&content) != *name) {
                wrong.texts.push(format!("{file} is damaged"));
                wrong.files.insert(file);
            }
        }
        let needed = match kind {
            "snapshots" => vault.registry.read(app, Book::used).await.map_err(refused)?,
            "keys" if names.is_empty() => ["*".into()].into(),
            _ => continue,
        };
        for name in needed.iter().filter(|name| !names.contains(name)) {
            wrong.texts.push(format!("{kind}/{name} is missing"));
            wrong.files.insert(format!("{kind}/{name}"));
        }
    }
    Ok(wrong)
}

/// What `restic check --json` finds. The last error only says that it failed.
pub async fn errors_of(check: &mut Command) -> anyhow::Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Line {
        message_type: String,
        message: String,
    }
    let output = check.kill_on_drop(true).output().await?;
    if output.status.success() {
        return Ok(vec![]);
    }
    let lines = output.stderr.split(|byte| *byte == b'\n');
    let lines: Vec<Line> = lines.filter_map(|line| serde_json::from_slice(line).ok()).collect();
    let of = |kind| lines.iter().filter(move |line| line.message_type == kind).map(|line| line.message.trim().into());
    let errors: Vec<String> = of("error").chain(of("exit_error")).collect();
    // A machine can send a file that makes restic crash.
    let crash = || vec![String::from_utf8_lossy(&output.stderr).trim().to_string()];
    ensure!(output.status.code().is_some(), "restic was stopped");
    Ok(if errors.is_empty() { crash() } else { errors })
}

/// The backups that need these files, each with one of the files in it.
async fn who_needs(vault: &Vault, app: &str, files: &BTreeSet<String>) -> anyhow::Result<BTreeMap<u64, String>> {
    let mut lost: BTreeMap<String, String> = BTreeMap::new();
    lost.extend(files.iter().filter_map(|file| Some((file.strip_prefix("snapshots/")?.into(), "all of it".into()))));
    let packs: Vec<&str> = files.iter().filter_map(|file| file.strip_prefix("data/")).collect();
    if !packs.is_empty() {
        // Restic cannot say what was in a file that is too short. When the file is not there, it looks into the index.
        let view = vault.data.join("view");
        remove_all(&view).await?;
        let found = match without(&vault.repo(app), &packs, &view) {
            Ok(()) => find(vault, app, &packs, &view).await,
            Err(e) => Err(e.into()),
        };
        remove_all(&view).await?;
        lost.extend(found?);
    }
    let file = |backup: &Held| {
        // Restic shortens most of the names.
        let of = |snapshot: &String| lost.iter().find(|(start, _)| snapshot.starts_with(*start));
        backup.parts.values().find_map(of).map(|(_, file)| file.clone())
    };
    let held = vault.registry.held(app).await.map_err(refused)?;
    Ok(held.iter().filter_map(|backup| Some((backup.number, file(backup)?))).collect())
}

async fn remove_all(folder: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(folder).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Makes a folder that looks like a repository without these data files.
fn without(repo: &Path, packs: &[&str], view: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(view.join("data"))?;
    let link = |name: &str| symlink(repo.join(name), view.join(name));
    ["config", "index", "keys", "snapshots"].into_iter().try_for_each(link)?;
    for folder in std::fs::read_dir(repo.join("data"))? {
        let folder = format!("data/{}", folder?.file_name().display());
        if !packs.iter().any(|pack| folder.ends_with(&pack[..2])) {
            link(&folder)?;
            continue;
        }
        std::fs::create_dir(view.join(&folder))?;
        for file in std::fs::read_dir(repo.join(&folder))? {
            let file = format!("{folder}/{}", file?.file_name().display());
            if !packs.iter().any(|pack| file.ends_with(pack)) {
                link(&file)?;
            }
        }
    }
    Ok(())
}

/// For each snapshot that needs one of the packs, the beginning of its name and one of its files. There can be
/// millions of lines.
async fn find(vault: &Vault, app: &str, packs: &[&str], view: &Path) -> anyhow::Result<BTreeMap<String, String>> {
    let mut command = Command::from(runs::command(vault, app)?);
    command.arg("--repo").arg(view).args(["find", "--no-lock", "--pack"]).args(packs.iter().map(|pack| &pack[3..]));
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn()?;
    let mut lines = BufReader::new(child.stdout.take().context("no output from restic")?).split(b'\n');
    let (mut file, mut found) = (String::new(), BTreeMap::new());
    while let Some(line) = lines.next_segment().await? {
        let line = String::from_utf8_lossy(&line);
        if let Some(name) = [" ... in file ", " ... path "].iter().find_map(|start| line.strip_prefix(start)) {
            file = name.into();
        } else if line.starts_with("Unable to load tree") {
            file = "a whole folder".into();
        } else if let Some(name) =
            [" ... in snapshot ", " ... which belongs to snapshot "].iter().find_map(|start| line.strip_prefix(start))
        {
            let name = name.split(' ').next().unwrap_or_default();
            found.entry(name.to_string()).or_insert_with(|| file.clone());
        }
    }
    let status = child.wait().await?;
    ensure!(status.success(), "restic find: {status}");
    Ok(found)
}

/// Restic names the files of the repository in its sentences.
pub fn packs_in(error: &str) -> impl Iterator<Item = String> {
    let after = error.split("pack ").skip(1).filter_map(|rest| rest.get(..64));
    after.filter(|id| valid_hash(id)).map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owner_is_told_the_error_that_says_most() {
        let clearest = |errors: &[&str]| clearest(&errors.iter().map(|error| error.to_string()).collect::<Vec<_>>());
        assert_eq!(clearest(&[]), None);
        assert_eq!(clearest(&["error for tree 12:"]).unwrap(), "error for tree 12:");
        assert_eq!(clearest(&["error for tree 12:", "blob 34 not found\nmore"]).unwrap(), "blob 34 not found");
        assert_eq!(clearest(&["blob 34 not found", "pack 56: does not exist"]).unwrap(), "pack 56: does not exist");
        assert_eq!(clearest(&[&"é".repeat(201)]).unwrap(), "é".repeat(200));
    }

    #[test]
    fn the_damaged_files_are_found_in_what_restic_says() {
        let (a, b) = ("ab".repeat(32), "cd".repeat(32));
        let error = format!("pack {a} contains 2 errors: [blob {b} from pack {a} failed: unexpected pack id {b}]");
        assert_eq!(packs_in(&error).collect::<Vec<_>>(), [a.clone(), a.clone()]);
        assert_eq!(packs_in(&format!("pack {b}: does not exist\n")).collect::<Vec<_>>(), [b]);
        assert_eq!(packs_in("the pack ").count(), 0);
    }
}
