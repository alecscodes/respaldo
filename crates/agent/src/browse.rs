//! Looks into backups without restoring them.

use crate::{
    Output,
    backup::{is_upload, pick, pick_verified, verify},
    config::Config,
    link::{Link, Socket, readable},
    restic::{command, read, space},
};
use anyhow::{Context, Result, ensure};
use respaldo_protocol::{Backup, Finish, is_files, size};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

/// Where the databases are in a restored backup.
pub const DATABASES: &str = "respaldo-databases";

/// A file or a folder in a backup.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Node {
    pub path: PathBuf,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub size: u64,
    mtime: String,
}

impl Node {
    pub fn is_folder(&self) -> bool {
        self.kind == "dir"
    }

    /// Such as `2026-12-30 03:00   1.5 MB  /home/me/site/index.php`.
    fn line(&self) -> String {
        let (time, path) = (self.mtime.get(..16).unwrap_or_default().replace('T', " "), printable(&self.path));
        if self.is_folder() {
            format!("{time}  {:>8}  {path}/", "")
        } else {
            format!("{time}  {:>8}  {path}", size(self.size))
        }
    }
}

/// A name can have anything in it, also what controls a terminal.
pub fn printable(path: &Path) -> String {
    readable(path.to_string_lossy().as_bytes())
}

/// Runs restic for a command that only reads. Without a lock, so that it never stands in the way of a backup.
pub async fn restic(config: &Config, link: &Arc<Link>, name: &str, action: &str, args: &[String]) -> Result<String> {
    let socket = Socket::open(link.clone(), &config.state)?;
    let mut command = command(config, config.app(name)?, &socket, &config.id(name))?;
    read(command.args([action, "--json", "--no-lock"]).args(space(config)?.options()).args(args)).await
}

/// The paths that the app had when the backup was made.
pub async fn roots(
    config: &Config,
    link: &Arc<Link>,
    name: &str,
    backup: &Backup,
    snapshot: &str,
) -> Result<Vec<PathBuf>> {
    #[derive(Deserialize)]
    struct Snapshot {
        paths: Vec<PathBuf>,
    }
    if is_upload(config, backup) {
        return Ok(vec!["/".into()]); // restic only knows where they were on the server
    }
    let answer = restic(config, link, name, "snapshots", &[snapshot.into()]).await?;
    let [Snapshot { paths }] = serde_json::from_str(&answer).context("restic does not know this backup")?;
    without_detours(paths)
}

/// Restic writes whole paths. One with `..` would only seem to be in a folder of this app.
fn without_detours(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    let has_detour = |path: &PathBuf| path.components().any(|part| part == Component::ParentDir);
    ensure!(!paths.iter().any(has_detour), "a path of this backup has `..` in it, so somebody has made it by hand");
    Ok(paths)
}

/// What is in a folder of a backup. Without one: its paths, and its databases.
pub async fn look(
    config: &Config,
    name: &str,
    (backup, finish): &(Backup, Finish),
    folder: Option<&Path>,
) -> Result<Vec<Node>> {
    // More than one part can have files of the same folder.
    let (link, mut nodes) = (Link::new(config)?, BTreeMap::new());
    for (part, snapshot) in &finish.parts {
        let mut folders = vec![];
        if is_files(part) {
            let roots = roots(config, &link, name, backup, snapshot).await?;
            // A path that does not start at the top is one below the paths of the app.
            folders =
                folder.map_or_else(|| roots.clone(), |folder| roots.iter().map(|root| root.join(folder)).collect());
        } else if folder.is_some() {
            continue;
        }
        let args = [snapshot.clone()].into_iter().chain(folders.iter().map(|path| path.to_string_lossy().into()));
        for line in restic(config, &link, name, "ls", &args.collect::<Vec<_>>()).await?.lines() {
            // The first line is about the snapshot.
            let Ok(mut node) = serde_json::from_str::<Node>(line) else { continue };
            if node.is_folder() && folders.contains(&node.path) {
                continue;
            }
            if !is_files(part) {
                node.path = Path::new(DATABASES).join(node.path.strip_prefix("/")?);
            }
            nodes.insert(node.path.clone(), node);
        }
    }
    Ok(nodes.into_values().collect())
}

pub async fn files(
    config: &Config,
    name: &str,
    number: Option<u64>,
    folder: Option<&Path>,
    unverified: bool,
) -> Result<Output> {
    let picked = pick(config, &*Link::new(config)?, name, number).await?;
    if !unverified {
        verify(config, name, &picked.0).context("to see it anyway, add --unverified")?;
    }
    let nodes = look(config, name, &picked, folder).await?;
    ensure!(!nodes.is_empty(), "there is nothing like that in backup {}", picked.0.number);
    let lines: Vec<String> = nodes.iter().map(Node::line).collect();
    Ok(Output::new(lines.join("\n"), json!(nodes)))
}

/// Every version of a file, with the backups that have it.
pub async fn find(config: &Config, name: &str, text: &str) -> Result<Output> {
    #[derive(Deserialize)]
    struct Found {
        matches: Vec<Node>,
        snapshot: String,
    }
    let link = Link::new(config)?;
    let mut numbers = BTreeMap::new();
    for backup in link.backups(&config.id(name)).await? {
        let parts = Finish::parse(&backup.proof.body).map(|finish| finish.parts).unwrap_or_default();
        let files = parts.into_iter().filter(|(part, _)| is_files(part));
        numbers.extend(files.map(|(_, snapshot)| (snapshot, backup.number)));
    }
    let pattern = if text.contains(['*', '?', '[', '/']) { text.into() } else { format!("*{text}*") };
    let answer = restic(config, &link, name, "find", &["--ignore-case".into(), "--".into(), pattern]).await?;
    let mut versions = BTreeMap::<Node, BTreeSet<u64>>::new();
    for Found { matches, snapshot } in serde_json::from_str::<Vec<Found>>(&answer)? {
        // A snapshot whose run was cut short is not a backup.
        let Some(number) = numbers.get(&snapshot) else { continue };
        matches.into_iter().for_each(|node| _ = versions.entry(node).or_default().insert(*number));
    }
    let (mut lines, mut rows) = (vec![], vec![]);
    for (node, backups) in versions {
        let list: Vec<String> = backups.iter().map(u64::to_string).collect();
        lines.push(format!("{}  (in {})", node.line(), list.join(", ")));
        rows.push(
            json!({"path": node.path, "type": node.kind, "size": node.size, "mtime": node.mtime, "backups": backups}),
        );
    }
    let text = if lines.is_empty() { "Nothing found".into() } else { lines.join("\n") };
    Ok(Output::new(text, rows.into()))
}

/// What changed from one backup to another.
pub async fn diff(config: &Config, name: &str, old: u64, new: u64) -> Result<Output> {
    let link = Link::new(config)?;
    let (_, old) = pick_verified(config, &link, name, Some(old)).await?;
    let (_, new) = pick_verified(config, &link, name, Some(new)).await?;
    let (mut lines, mut rows) = (vec![], vec![]);
    let mut add = |sign: char, path: PathBuf, change: &str| {
        lines.push(format!("{sign} {}", printable(&path)));
        rows.push(json!({"path": path, "change": change}));
    };
    for part in old.parts.keys().chain(new.parts.keys()).collect::<BTreeSet<_>>() {
        let folder = if is_files(part) { Path::new("/") } else { Path::new(DATABASES) };
        let (from, to) = match (old.parts.get(part), new.parts.get(part)) {
            (Some(from), Some(to)) => (from, to),
            (from, _) => {
                add(
                    if from.is_some() { '-' } else { '+' },
                    folder.join(part),
                    if from.is_some() { "removed" } else { "new" },
                );
                continue;
            }
        };
        for line in restic(config, &link, name, "diff", &[from.clone(), to.clone()]).await?.lines() {
            let line: serde_json::Value = serde_json::from_str(line)?;
            let (Some(path), Some(change)) = (line["path"].as_str(), line["modifier"].as_str()) else { continue };
            let path = folder.join(path.trim_start_matches('/'));
            match change {
                "+" => add('+', path, "new"),
                "-" => add('-', path, "removed"),
                _ => add('M', path, "changed"),
            }
        }
    }
    let text = if lines.is_empty() { "Nothing changed".into() } else { lines.join("\n") };
    Ok(Output::new(text, rows.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backup_cannot_pretend_to_be_in_another_folder() {
        assert!(without_detours(vec!["/home/me/site".into(), "/home/me/a..b".into()]).is_ok());
        assert!(without_detours(vec!["/home/me/site".into(), "/home/me/site/../.ssh".into()]).is_err());
    }
}
