//! The commands that work with backups.

use crate::{
    config::{Config, private_dir},
    link::{Link, Socket},
    restic::{Space, Stop, command, space, spawn, wait},
};
use anyhow::{Context, Result, bail, ensure};
use respaldo_protocol::{say, warn};
use serde::Deserialize;
use std::{
    fs::{File, TryLockError},
    path::Path,
    process::{ExitCode, Stdio},
};
use tokio::io::{AsyncBufReadExt, BufReader};

/// Restic made the backup, but could not read some of the files.
const INCOMPLETE: i32 = 3;

#[derive(Deserialize)]
struct Summary {
    snapshot_id: String,
    files_new: u64,
    files_changed: u64,
    data_added_packed: u64,
    total_bytes_processed: u64,
    total_duration: f64,
}

/// One command at a time per app. The system drops this lock when the process ends, whatever the reason.
fn lock(config: &Config, name: &str) -> Result<File> {
    let file = File::create(config.state.join(format!("{name}.lock")))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => bail!("a backup of {name} is already running"),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

pub async fn init(config: &Config, name: &str) -> Result<ExitCode> {
    let app = config.app(name)?;
    let _lock = lock(config, name)?;
    let link = Link::new(config)?;
    link.create(name).await?;
    let (socket, mut stop) = (Socket::open(link.clone(), &config.state)?, Stop::listen()?);
    let mut child = spawn(command(config, app, &socket, name)?.args(["init", "--quiet"]))?;
    ensure!(wait(&mut child, &mut stop).await?.success(), "the app was not prepared");
    say(format!("{name} is ready. Run: respaldo now {name}"));
    Ok(ExitCode::SUCCESS)
}

pub async fn now(config: &Config, name: &str, label: Option<&str>, json: bool) -> Result<ExitCode> {
    let app = config.app(name)?;
    ensure!(
        !label.is_some_and(|l| l.is_empty() || l.contains([',', '\n'])),
        "a label cannot be empty or contain commas"
    );
    let _lock = lock(config, name)?;
    let space = space(config)?;
    let link = Link::new(config)?;
    link.begin(name).await?;

    let (socket, mut stop) = (Socket::open(link.clone(), &config.state)?, Stop::listen()?);
    let mut command = command(config, app, &socket, name)?;
    command.args(["backup", "--json", "--host", &config.machine]).args(space.options());
    if space == Space::Tight {
        warn("respaldo: the disk is almost full, so this backup uses less temporary space and takes longer");
        command.args(["--read-concurrency", "1"]);
    }
    if let Some(label) = label {
        command.args(["--tag", label]);
    }
    command.args(app.exclude.iter().map(|e| format!("--exclude={e}"))).arg("--").args(&app.paths);

    let mut child = spawn(command.stdout(Stdio::piped()))?;
    let output = child.stdout.take().context("no output from restic")?;
    let reader = tokio::spawn(async move {
        let (mut lines, mut summary) = (BufReader::new(output).lines(), None);
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
            if message["message_type"] == "summary" {
                summary = serde_json::from_value::<Summary>(message).ok();
            }
        }
        summary
    });
    let status = wait(&mut child, &mut stop).await?;
    let summary = reader.await?;
    let code = status.code();
    ensure!(matches!(code, Some(0 | INCOMPLETE)), "the backup of {name} failed ({status})");
    let summary = summary.context("restic did not say which backup it made")?;
    // Until the server confirms that the backup is there, it does not count.
    tokio::select! {
        confirmed = link.finish(name, &summary.snapshot_id) => confirmed?,
        () = stop.requested() => bail!("stopped before the server confirmed the backup"),
    }

    let warnings = code == Some(INCOMPLETE);
    if json {
        let result = serde_json::json!({
            "app": name,
            "backup": summary.snapshot_id,
            "warnings": warnings,
            "files_new": summary.files_new,
            "files_changed": summary.files_changed,
            "bytes_sent": summary.data_added_packed,
            "bytes_total": summary.total_bytes_processed,
            "seconds": summary.total_duration,
        });
        say(result);
    } else {
        say(format!(
            "{name}: {} in {:.0} s. {} new, {} changed, {} sent of {}. Backup {}",
            if warnings { "done, but some files could not be read," } else { "done" },
            summary.total_duration,
            summary.files_new,
            summary.files_changed,
            size(summary.data_added_packed),
            size(summary.total_bytes_processed),
            &summary.snapshot_id[..8.min(summary.snapshot_id.len())],
        ));
    }
    Ok(if warnings { ExitCode::from(INCOMPLETE as u8) } else { ExitCode::SUCCESS })
}

#[derive(Deserialize)]
struct Snapshot {
    short_id: String,
    time: String,
    #[serde(default)]
    tags: Vec<String>,
}

pub async fn list(config: &Config, name: &str, json: bool) -> Result<ExitCode> {
    let app = config.app(name)?;
    let socket = Socket::open(Link::new(config)?, &config.state)?;
    let output = command(config, app, &socket, name)?
        .args(["snapshots", "--json", "--no-lock"])
        .args(space(config)?.options())
        .stderr(Stdio::inherit())
        .output()
        .await
        .context("cannot run restic")?;
    ensure!(output.status.success(), "cannot list the backups of {name}");
    if json {
        println!("{}", String::from_utf8_lossy(&output.stdout).trim());
        return Ok(ExitCode::SUCCESS);
    }
    let snapshots: Vec<Snapshot> = serde_json::from_slice(&output.stdout)?;
    if snapshots.is_empty() {
        println!("{name} has no backups yet");
    }
    for s in snapshots {
        println!("{}  {}  {}", s.short_id, s.time.get(..16).unwrap_or(&s.time).replace('T', " "), s.tags.join(", "));
    }
    Ok(ExitCode::SUCCESS)
}

pub async fn restore(config: &Config, name: &str, backup: &str, target: &Path, only: &[String]) -> Result<ExitCode> {
    let app = config.app(name)?;
    ensure!(
        backup == "latest" || (8..=64).contains(&backup.len()) && backup.bytes().all(|b| b.is_ascii_hexdigit()),
        "{backup:?} is not a backup ID"
    );
    let target = std::path::absolute(target)?;
    if target.exists() {
        let mut entries = target.read_dir().with_context(|| format!("cannot open {}", target.display()))?;
        ensure!(entries.next().is_none(), "{} is not empty. Choose a new folder", target.display());
    } else {
        private_dir(&target)?; // a backup can hold passwords
    }
    let link = Link::new(config)?;
    let (socket, mut stop) = (Socket::open(link.clone(), &config.state)?, Stop::listen()?);
    let mut command = command(config, app, &socket, name)?;
    command.args(["restore", "--no-lock"]).args(space(config)?.options()).arg("--target").arg(&target);
    command.args(only.iter().map(|o| format!("--include={o}"))).arg("--").arg(backup);
    ensure!(wait(&mut spawn(&mut command)?, &mut stop).await?.success(), "the restore did not finish");
    say(format!("Restored into {}", target.display()));
    Ok(ExitCode::SUCCESS)
}

fn size(bytes: u64) -> String {
    let (mut value, mut unit) = (bytes as f64, 0);
    while value >= 1024.0 && unit < 4 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.*} {}", usize::from(unit > 0 && value < 100.0), ["B", "KB", "MB", "GB", "TB"][unit])
}

#[cfg(test)]
mod tests {
    use super::size;

    #[test]
    fn sizes_are_readable() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(1536), "1.5 KB");
        assert_eq!(size(214 << 20), "214 MB");
        assert_eq!(size(3 << 30), "3.0 GB");
    }
}
