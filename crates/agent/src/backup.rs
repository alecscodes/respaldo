//! The commands that work with backups.

use crate::{
    config::{Config, Identity, private_dir, write_private},
    link::{Confirmed, Link, Socket},
    restic::{Space, Stop, command, space, spawn, wait},
    schedule,
};
use anyhow::{Context, Result, bail, ensure};
use respaldo_protocol::{Access, Backup, Clock, FILES, Finish, is_files, say, size, valid_id, valid_label, warn};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs::{File, TryLockError},
    path::{Path, PathBuf},
    process::{ExitCode, Stdio},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};

/// Restic made the backup, but could not read some of the files.
const INCOMPLETE: i32 = 3;

#[derive(Default, Deserialize)]
struct Summary {
    snapshot_id: String,
    files_new: u64,
    files_changed: u64,
    data_added_packed: u64,
    total_bytes_processed: u64,
    total_duration: f64,
}

impl Summary {
    /// Adds another part of the same backup and returns its snapshot.
    fn add(&mut self, part: Option<Self>) -> Result<String> {
        let part = part.context("restic did not say which backup it made")?;
        self.files_new += part.files_new;
        self.files_changed += part.files_changed;
        self.data_added_packed += part.data_added_packed;
        self.total_bytes_processed += part.total_bytes_processed;
        self.total_duration += part.total_duration;
        Ok(part.snapshot_id)
    }
}

/// Runs a restic backup. Returns its exit code and what it did.
async fn run(command: &mut Command, stop: &mut Stop) -> Result<(Option<i32>, Option<Summary>)> {
    let mut child = spawn(command.stdout(Stdio::piped()))?;
    let output = child.stdout.take().context("no output from restic")?;
    let reader = tokio::spawn(async move {
        let (mut lines, mut summary) = (BufReader::new(output).lines(), None);
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
            if message["message_type"] == "summary" {
                summary = serde_json::from_value(message).ok();
            }
        }
        summary
    });
    Ok((wait(&mut child, stop).await?.code(), reader.await?))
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

/// Adds an app to the server, or gets the password of one that is already there. Doing it again changes nothing.
pub async fn init(config: &Config, name: &str) -> Result<ExitCode> {
    let app = config.known(name)?;
    let _lock = lock(config, name)?;
    let (link, id) = (Link::new(config)?, config.id(name));
    let new = link.create(&id).await?;
    let Access { password, trust } = link.access(&id).await?;
    write_private(&app.password_file, &password)?;
    let mut identity = Identity::load(&config.path)?.context("this machine is not linked any more")?;
    trust.iter().for_each(|(machine, keys)| keys.iter().for_each(|key| identity.trust(machine, key)));
    identity.save(&config.path)?;
    if new {
        let app = config.app(name)?;
        let (socket, mut stop) = (Socket::open(link, &config.state)?, Stop::listen()?);
        let mut child = spawn(command(config, app, &socket, &id)?.args(["init", "--quiet"]))?;
        ensure!(wait(&mut child, &mut stop).await?.success(), "the app was not prepared");
    }
    say(format!("{name} is ready. Run: respaldo now {name}"));
    Ok(ExitCode::SUCCESS)
}

pub async fn now(config: &Config, name: &str, label: Option<&str>, json: bool) -> Result<ExitCode> {
    let app = config.app(name)?;
    ensure!(label.is_none_or(valid_label), "a label has 1 to 100 characters, without commas and line breaks");
    let _lock = lock(config, name)?;
    let space = space(config)?;
    let (link, id) = (Link::new(config)?, config.id(name));
    let last = Last::load(config, name);
    let number = link.begin(&id, last.numbers.clone()).await?;

    let (socket, mut stop) = (Socket::open(link.clone(), &config.state)?, Stop::listen()?);
    if space == Space::Tight {
        warn("respaldo: the disk is almost full, so this backup uses less temporary space and takes longer");
    }
    let start = || -> Result<Command> {
        let mut command = command(config, app, &socket, &id)?;
        command.args(["backup", "--json", "--host", &config.machine]).args(space.options());
        command.args(label.map(|label| format!("--tag={label}")));
        Ok(command)
    };
    let (mut parts, mut total, mut warnings) = (BTreeMap::new(), Summary::default(), false);
    // Databases first, so that every file they name was already there when the files are read.
    for (part, database) in &app.databases {
        let mut command = start()?;
        command.args(["--stdin-filename", &database.file_name(part), "--stdin-from-command", "--"]);
        database.dump(&mut command, false)?;
        let (code, summary) = run(&mut command, &mut stop).await?;
        ensure!(code == Some(0), "the backup of the database {part} failed");
        parts.insert(part.clone(), total.add(summary)?);
    }
    if !app.paths.is_empty() {
        let mut command = start()?;
        if space == Space::Tight {
            command.args(["--read-concurrency", "1"]);
        }
        command.args(app.excludes()?.iter().map(|e| format!("--exclude={e}"))).arg("--").args(&app.paths);
        let (code, summary) = run(&mut command, &mut stop).await?;
        warnings = code == Some(INCOMPLETE);
        ensure!(code == Some(0) || warnings, "the backup of the files of {name} failed");
        parts.insert(FILES.into(), total.add(summary)?);
    }
    let finish = Finish { number, parts, label: label.map(String::from), warnings };
    // Written down before the server confirms it, so that a lost answer does not look like a copied key.
    last.save([&last.numbers[..], &[number]].concat());
    let Confirmed { notice } = tokio::select! {
        confirmed = link.finish(&id, &finish) => confirmed?,
        () = stop.requested() => bail!("stopped before the server confirmed the backup"),
    };
    last.save(vec![number]);
    schedule::State::done(config, name);
    if json {
        let result = serde_json::json!({
            "app": name,
            "backup": number,
            "warnings": warnings,
            "notice": notice,
            "files_new": total.files_new,
            "files_changed": total.files_changed,
            "bytes_sent": total.data_added_packed,
            "bytes_total": total.total_bytes_processed,
            "seconds": total.total_duration,
        });
        say(result);
    } else {
        say(format!(
            "{name}: {} in {:.0} s. {} new, {} changed, {} sent of {}. Backup {number}",
            if warnings { "done, but some files could not be read," } else { "done" },
            total.total_duration,
            total.files_new,
            total.files_changed,
            size(total.data_added_packed),
            size(total.total_bytes_processed),
        ));
    }
    if let Some(notice) = notice {
        warn(format!("respaldo: {notice}"));
    }
    Ok(if warnings { ExitCode::from(INCOMPLETE as u8) } else { ExitCode::SUCCESS })
}

/// The last backup of this machine. If the server knows a later one, someone else has the key.
struct Last {
    path: PathBuf,
    numbers: Vec<u64>,
}

impl Last {
    /// Empty when it is missing or damaged. That gives a false alarm, but never stops a backup.
    fn load(config: &Config, name: &str) -> Self {
        let path = config.state.join(format!("{name}.last"));
        let numbers = schedule::read(&path).unwrap_or_default();
        Self { path, numbers }
    }

    fn save(&self, mut numbers: Vec<u64>) {
        numbers.dedup();
        schedule::write(&self.path, &numbers);
    }
}

/// What the machine said about a backup when it was complete.
fn details(backup: &Backup) -> Result<Finish> {
    // The name of the machine is checked because it is printed, and the number because only this one is signed.
    Finish::parse(&backup.proof.body)
        .filter(|finish| finish.number == backup.number && valid_id(&backup.machine))
        .with_context(|| format!("the server sent damaged details of backup {}", backup.number))
}

/// Nobody but the machine that made the backup could have written this list entry.
fn verify(config: &Config, app: &str, backup: &Backup) -> Result<()> {
    let (number, machine) = (backup.number, &backup.machine);
    let keys = config.public(machine);
    ensure!(
        !keys.is_empty(),
        "backup {number} is from {machine}, and the key of that machine is not known here. If you know why {machine} \
         uses this app, run: respaldo init {app}"
    );
    ensure!(
        keys.iter().any(|key| backup.is_signed_by(key, &config.id(app))),
        "backup {number} does not have the signature of {machine}. If {machine} got a new key, run: respaldo init \
         {app}. If not, someone may have changed the backup on the server"
    );
    Ok(())
}

pub async fn list(config: &Config, name: &str, json: bool) -> Result<ExitCode> {
    config.app(name)?;
    let backups = Link::new(config)?.backups(&config.id(name)).await?;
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

/// For people, and with its exit code for scripts: 1 when an app needs attention.
pub async fn status(config: &Config, json: bool) -> Result<ExitCode> {
    let (link, mut rows, mut healthy) = (Link::new(config)?, vec![], true);
    let running = schedule::is_running(config);
    for (name, app) in &config.apps {
        let backups = link.backups_soon(&config.id(name)).await;
        let last = backups.as_ref().ok().and_then(|backups| backups.iter().rfind(|b| b.trashed.is_none()));
        let (next, late) = (schedule::next(config, name, app), schedule::is_late(config, name, app));
        let failures = schedule::State::load(config, name).failures(running);
        let warnings = last.is_some_and(|b| details(b).is_ok_and(|finish| finish.warnings));
        healthy &= last.is_some() && !late && failures == 0 && !warnings;
        if json {
            rows.push(serde_json::json!({
                "app": name,
                "error": backups.as_ref().err().map(|e| format!("{e:#}")),
                "backup": last.map(|b| b.number),
                "time": last.map(|b| b.time_ms / 1000),
                "next": next,
                "late": late,
                "running": running,
                "warnings": warnings,
                "failures": failures,
            }));
            continue;
        }
        let last = match (&backups, last) {
            (Err(e), _) => format!("{e:#}"),
            (_, None) => "no backups yet".into(),
            (_, Some(b)) => format!("backup {} of {}", b.number, local_time(b.time_ms)),
        };
        let next = next.map_or("no schedule".into(), |next| format!("next {}", local_time(next * 1000)));
        let late = if late { "  (late)" } else { "" };
        let warnings = if warnings { "  (some files could not be read)" } else { "" };
        let log = schedule::log_path(config);
        let failures = match failures {
            0 => String::new(),
            n => format!("  (failed {n} times, see {})", log.display()),
        };
        println!("{name}: {last}{warnings}, {next}{late}{failures}");
    }
    if json {
        println!("{}", serde_json::Value::Array(rows));
    } else if running {
        println!("Backups are being made now");
    }
    Ok(if healthy { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// The panel shows and changes the same times.
pub async fn schedule(config: &Config, name: &str, at: &[Clock]) -> Result<ExitCode> {
    let app = config.known(name)?;
    ensure!(!app.local, "the times of {name} are in {}. Change them there", config.path.display());
    Link::new(config)?.schedule(&config.id(name), at).await?;
    let times: Vec<String> = at.iter().map(|time| String::from(*time)).collect();
    say(match &times[..] {
        [] => format!("{name} is only backed up by hand"),
        _ => format!("{name} is backed up at {}. New times apply within 5 minutes", times.join(" and ")),
    });
    if let Err(e) = schedule::check_cron(config) {
        warn(format!("respaldo: but cron has to start it, and {e:#}"));
    }
    Ok(ExitCode::SUCCESS)
}

pub async fn keep(config: &Config, name: &str, number: u64) -> Result<ExitCode> {
    config.app(name)?;
    Link::new(config)?.keep(&config.id(name), number).await?;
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
    let backups = link.backups(&config.id(name)).await?;
    let backup = match number {
        None => backups.iter().rfind(|b| b.trashed.is_none()).with_context(|| format!("{name} has no backups yet"))?,
        Some(n) => backups.iter().find(|b| b.number == n).with_context(|| format!("{name} has no backup {n}"))?,
    };
    if !unverified {
        verify(config, name, backup).context("nothing was restored. To restore it anyway, add --unverified")?;
    }
    let parts = details(backup)?.parts;
    let target = std::path::absolute(target)?;
    if target.exists() {
        let mut entries = target.read_dir().with_context(|| format!("cannot open {}", target.display()))?;
        ensure!(entries.next().is_none(), "{} is not empty. Choose a new folder", target.display());
    } else {
        private_dir(&target)?; // a backup can hold passwords
    }
    let (socket, mut stop) = (Socket::open(link, &config.state)?, Stop::listen()?);
    let space = space(config)?;
    for (part, snapshot) in parts {
        // The files get their old paths below the target, and the databases a folder of their own.
        let target = if is_files(&part) { target.clone() } else { target.join("respaldo-databases") };
        let mut command = command(config, app, &socket, &config.id(name))?;
        command.args(["restore", "--no-lock"]).args(space.options()).arg("--target").arg(target);
        command.args(only.iter().map(|o| format!("--include={o}"))).arg("--").arg(snapshot);
        ensure!(wait(&mut spawn(&mut command)?, &mut stop).await?.success(), "the restore did not finish");
    }
    say(format!("Restored backup {} of {} into {}", backup.number, local_time(backup.time_ms), target.display()));
    Ok(ExitCode::SUCCESS)
}

/// In the time zone of this machine.
pub fn local_time(time_ms: u64) -> String {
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
