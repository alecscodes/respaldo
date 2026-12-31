//! The commands that work with backups.

use crate::{
    config::{Config, private_dir},
    link::{Link, Socket},
    restic::{Space, Stop, command, space, spawn, wait},
};
use anyhow::{Context, Result, bail, ensure};
use respaldo_protocol::{Backup, Finish, say, valid_label, valid_name, warn};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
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
        Err(TryLockError::WouldBlock) => bail!("a backup or a restore of {name} is already running"),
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
    ensure!(label.is_none_or(valid_label), "a label has 1 to 100 characters, without commas and line breaks");
    let _lock = lock(config, name)?;
    let space = space(config)?;
    let link = Link::new(config)?;
    let number = link.begin(name).await?;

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
    let warnings = code == Some(INCOMPLETE);
    let finish = Finish {
        number,
        parts: BTreeMap::from([("files".into(), summary.snapshot_id)]),
        label: label.map(String::from),
        warnings,
    };
    tokio::select! {
        confirmed = link.finish(name, &finish) => confirmed?,
        () = stop.requested() => bail!("stopped before the server confirmed the backup"),
    }
    if json {
        let result = serde_json::json!({
            "app": name,
            "backup": number,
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
            "{name}: {} in {:.0} s. {} new, {} changed, {} sent of {}. Backup {number}",
            if warnings { "done, but some files could not be read," } else { "done" },
            summary.total_duration,
            summary.files_new,
            summary.files_changed,
            size(summary.data_added_packed),
            size(summary.total_bytes_processed),
        ));
    }
    Ok(if warnings { ExitCode::from(INCOMPLETE as u8) } else { ExitCode::SUCCESS })
}

/// What the machine said about a backup when it was complete.
fn details(backup: &Backup) -> Result<Finish> {
    // The name of the machine is checked because it is printed, and the number because only this one is signed.
    Finish::parse(&backup.proof.body)
        .filter(|finish| finish.number == backup.number && valid_name(&backup.machine))
        .with_context(|| format!("the server sent damaged details of backup {}", backup.number))
}

/// Nobody but the machine that made the backup could have written this list entry.
fn verify(config: &Config, app: &str, backup: &Backup) -> Result<()> {
    let (number, machine) = (backup.number, &backup.machine);
    let keys = config.public(machine);
    ensure!(
        !keys.is_empty(),
        "backup {number} is from {machine}, a machine without a key in the [trust] part of the configuration"
    );
    ensure!(
        keys.iter().any(|key| backup.is_signed_by(key, app)),
        "backup {number} does not have the signature of {machine}. If {machine} had another key then, add that public \
         key to [trust]. If not, someone may have changed the backup on the server"
    );
    Ok(())
}

pub async fn list(config: &Config, name: &str, json: bool) -> Result<ExitCode> {
    config.app(name)?;
    let backups = Link::new(config)?.backups(name).await?;
    let mut rows = vec![];
    for backup in &backups {
        let Finish { label, warnings, .. } = details(backup)?;
        let verified = verify(config, name, backup).is_ok();
        if json {
            rows.push(serde_json::json!({
                "backup": backup.number,
                "time": backup.time_ms / 1000,
                "machine": backup.machine,
                "label": label,
                "warnings": warnings,
                "verified": verified,
                "keep": backup.keep,
                "trashed": backup.trashed,
            }));
        } else {
            let warnings = if warnings { "  (some files could not be read)" } else { "" };
            let verified = if verified { "" } else { "  (signature not verified)" };
            let keep = if backup.keep { "  (keep)" } else { "" };
            let trashed = if backup.trashed.is_some() { "  (in the trash)" } else { "" };
            let (number, time) = (backup.number, local_time(backup.time_ms));
            println!(
                "{number:>5}  {time}  {}  {}{warnings}{verified}{keep}{trashed}",
                backup.machine,
                label.unwrap_or_default()
            );
        }
    }
    if json {
        println!("{}", serde_json::Value::Array(rows));
    } else if backups.is_empty() {
        println!("{name} has no backups yet");
    }
    Ok(ExitCode::SUCCESS)
}

pub async fn keep(config: &Config, name: &str, number: u64) -> Result<ExitCode> {
    config.app(name)?;
    Link::new(config)?.keep(name, number).await?;
    say(format!("Backup {number} of {name} stays until the owner of the server decides otherwise"));
    Ok(ExitCode::SUCCESS)
}

pub async fn restore(
    config: &Config,
    name: &str,
    number: Option<u64>,
    target: &Path,
    only: &[String],
    unverified: bool,
) -> Result<ExitCode> {
    let app = config.app(name)?;
    // Not next to a backup: for the server the reads of the restore would be those of the backup, and it could
    // delete old data as soon as the backup is done.
    let _lock = lock(config, name)?;
    let link = Link::new(config)?;
    let backups = link.backups(name).await?;
    let backup = match number {
        None => backups.iter().rfind(|b| b.trashed.is_none()).with_context(|| format!("{name} has no backups yet"))?,
        Some(n) => backups.iter().find(|b| b.number == n).with_context(|| format!("{name} has no backup {n}"))?,
    };
    if !unverified {
        verify(config, name, backup).context("nothing was restored. To restore it anyway, add --unverified")?;
    }
    let snapshot = details(backup)?.parts.remove("files").context("this backup has no files")?;
    let target = std::path::absolute(target)?;
    if target.exists() {
        let mut entries = target.read_dir().with_context(|| format!("cannot open {}", target.display()))?;
        ensure!(entries.next().is_none(), "{} is not empty. Choose a new folder", target.display());
    } else {
        private_dir(&target)?; // a backup can hold passwords
    }
    let (socket, mut stop) = (Socket::open(link, &config.state)?, Stop::listen()?);
    let mut command = command(config, app, &socket, name)?;
    command.args(["restore", "--no-lock"]).args(space(config)?.options()).arg("--target").arg(&target);
    command.args(only.iter().map(|o| format!("--include={o}"))).arg("--").arg(snapshot);
    ensure!(wait(&mut spawn(&mut command)?, &mut stop).await?.success(), "the restore did not finish");
    say(format!("Restored backup {} of {} into {}", backup.number, local_time(backup.time_ms), target.display()));
    Ok(ExitCode::SUCCESS)
}

/// In the time zone of this machine.
fn local_time(time_ms: u64) -> String {
    let seconds = (time_ms / 1000) as _;
    // SAFETY: `tm` is plain numbers, and both pointers are valid for the whole call.
    let time = unsafe {
        let mut time = std::mem::zeroed();
        libc::localtime_r(&seconds, &mut time);
        time
    };
    let libc::tm { tm_year, tm_mon, tm_mday, tm_hour, tm_min, .. } = time;
    format!("{}-{:02}-{tm_mday:02} {tm_hour:02}:{tm_min:02}", tm_year + 1900, tm_mon + 1)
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
