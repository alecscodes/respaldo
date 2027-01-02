//! The commands that work with backups.

use crate::{
    Output,
    config::{ARCHIVES, App, Config, Identity, full_path, write_private},
    link::{Confirmed, Link, Socket},
    restic::{Space, Stop, command, space, spawn, until_stopped, wait},
    schedule, update,
};
use anyhow::{Context, Result, bail, ensure};
use respaldo_protocol::{
    Access, BEFORE_RESTORE, Backup, Clock, FILES, Finish, Trashed, size, valid_id, valid_label, warn,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{IsTerminal, Write, stderr},
    path::PathBuf,
    process::Stdio,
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
    let terminal = stderr().is_terminal();
    if terminal {
        command.env("RESTIC_PROGRESS_FPS", "2");
    }
    let mut child = spawn(command.stdout(Stdio::piped()))?;
    let output = child.stdout.take().context("no output from restic")?;
    let reader = tokio::spawn(async move {
        let (mut lines, mut summary) = (BufReader::new(output).lines(), None);
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
            if message["message_type"] == "summary" {
                summary = serde_json::from_value(message).ok();
            } else if let (true, Some(done)) = (terminal, message["percent_done"].as_f64()) {
                let [done_bytes, total] = ["bytes_done", "total_bytes"].map(|key| message[key].as_u64().unwrap_or(0));
                let _ = write!(stderr(), "\r{:.0}%, {} of {}\x1b[K", done * 100.0, size(done_bytes), size(total));
            }
        }
        if terminal {
            let _ = write!(stderr(), "\r\x1b[K");
        }
        summary
    });
    Ok((wait(&mut child, stop).await?.code(), reader.await?))
}

/// One command at a time per app.
pub fn lock(config: &Config, name: &str) -> Result<File> {
    let lock = schedule::try_lock(&config.state.join(format!("{name}.lock")))?;
    lock.with_context(|| format!("a backup or a restore of {name} is already running"))
}

/// Adds an app to the server, or gets the password of one that is already there. Doing it again changes nothing.
pub async fn init(config: &Config, name: &str) -> Result<()> {
    prepare(config, name, true).await
}

/// With `trusts`, this machine also accepts backups of the others that the server knows now.
async fn prepare(config: &Config, name: &str, trusts: bool) -> Result<()> {
    let app = config.known_or_archives(name)?;
    let _lock = lock(config, name)?;
    let (link, id) = (Link::new(config)?, config.id(name));
    let new = link.create(&id).await?;
    let Access { password, trust } = link.access(&id).await?;
    if trusts {
        let mut identity = Identity::load(&config.path)?.context("this machine is not linked any more")?;
        trust.iter().for_each(|(machine, keys)| keys.iter().for_each(|key| identity.trust(machine, key)));
        identity.save(&config.path)?;
    }
    write_private(&app.password_file, &password)?;
    if new {
        let app = config.app(name)?;
        let (socket, mut stop) = (Socket::open(link, &config.state)?, Stop::listen()?);
        let mut child = spawn(command(config, app, &socket, &id)?.args(["init", "--quiet"]))?;
        ensure!(wait(&mut child, &mut stop).await?.success(), "the app was not prepared");
    }
    Ok(())
}

pub async fn now(config: &Config, name: &str, label: Option<&str>) -> Result<Output> {
    ensure!(label != Some(BEFORE_RESTORE), "only a restore makes backups with this label");
    config.known(name)?; // without paths in the configuration there is nothing to do
    let app = config.app(name)?;
    let _lock = lock(config, name)?;
    let result = make(config, name, app, label).await;
    if let Some(bytes) = result.as_ref().ok().and_then(|made| made.json["bytes_total"].as_u64()) {
        schedule::State::done(config, name, bytes);
    }
    update::judge(config, name, &result);
    result
}

/// Saves files and folders once, without an app of their own.
pub async fn upload(config: &Config, paths: &[PathBuf], label: Option<&str>) -> Result<Output> {
    let paths = paths.iter().map(|path| full_path(path)).collect::<Result<_>>()?;
    let app = App { paths, ..config.archives.clone() };
    let name = app.paths[0].file_name().unwrap_or_default().to_string_lossy();
    let name: String = name.replace(|c: char| c == ',' || c.is_control(), " ").chars().take(100).collect();
    let label = label.or(Some(name.as_str()).filter(|name| !name.is_empty()));
    // The keys of other machines only the first time. The rest always, because that one may have been cut short.
    prepare(config, ARCHIVES, !app.password_file.exists()).await?;
    let _lock = lock(config, ARCHIVES)?;
    let mut output = make(config, ARCHIVES, &app, label).await?;
    let number = output.json["backup"].as_u64().context("the backup has no number")?;
    // Nothing makes it again, so it must not go when newer ones come.
    let kept = until_stopped(keep(config, ARCHIVES, number)).await;
    kept.with_context(|| format!("backup {number} is made, but not kept. Run: respaldo keep {ARCHIVES} {number}"))?;
    output.json["keep"] = true.into();
    output.text += &format!("\nIt stays. To get it back: respaldo restore {ARCHIVES} {number}");
    Ok(output)
}

/// Needs the lock. The app can have other paths than in the configuration.
pub async fn make(config: &Config, name: &str, app: &App, label: Option<&str>) -> Result<Output> {
    ensure!(label.is_none_or(valid_label), "a label has 1 to 100 characters, without commas and line breaks");
    let (space, (paths, excludes)) = (space(config)?, app.sources()?);
    let (link, id) = (Link::new(config)?, config.id(name));
    let last = Last::load(config, name);
    let number = until_stopped(link.begin(&id, last.numbers.clone())).await?;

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
    if !paths.is_empty() {
        let mut command = start()?;
        if space == Space::Tight {
            command.args(["--read-concurrency", "1"]);
        }
        command.args(excludes.iter().map(|e| format!("--exclude={e}"))).arg("--").args(paths);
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
    let text = format!(
        "{name}: {} in {:.0} s. {} new, {} changed, {} sent of {}. Backup {number}",
        if warnings { "done, but some files could not be read," } else { "done" },
        total.total_duration,
        total.files_new,
        total.files_changed,
        size(total.data_added_packed),
        size(total.total_bytes_processed),
    );
    if let Some(notice) = notice {
        warn(format!("respaldo: {notice}"));
    }
    Ok(Output { code: if warnings { INCOMPLETE as u8 } else { 0 }, ..Output::new(text, result) })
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

/// It was not made by a machine, but in the browser. The vault gives this name to no machine.
pub fn is_upload(config: &Config, backup: &Backup) -> bool {
    backup.machine == config.id("upload")
}

/// Nobody but the machine that made the backup could have written this list entry.
pub fn verify(config: &Config, app: &str, backup: &Backup) -> Result<()> {
    let (number, machine) = (backup.number, &backup.machine);
    ensure!(!is_upload(config, backup), "backup {number} was uploaded in the browser, so no machine has signed it");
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

/// A backup in the list of an app.
#[derive(Serialize)]
pub struct Entry {
    #[serde(rename = "backup")]
    pub number: u64,
    /// In seconds since 1970.
    pub time: u64,
    pub machine: String,
    pub label: Option<String>,
    pub warnings: bool,
    pub verified: bool,
    pub keep: bool,
    pub trashed: Option<Trashed>,
}

impl Entry {
    pub fn remarks(&self) -> String {
        let remarks = [
            (self.warnings, "  (some files could not be read)"),
            (!self.verified, "  (signature not verified)"),
            (self.keep, "  (keep)"),
            (self.trashed.is_some(), "  (in the trash)"),
        ];
        remarks.iter().filter(|(applies, _)| *applies).map(|(_, text)| *text).collect()
    }
}

/// Oldest first.
pub async fn history(config: &Config, name: &str) -> Result<Vec<Entry>> {
    config.app(name)?;
    let backups = Link::new(config)?.backups(&config.id(name)).await?;
    let entry = |backup: &Backup| {
        let Finish { label, warnings, .. } = details(backup)?;
        Ok(Entry {
            number: backup.number,
            time: backup.time_ms / 1000,
            machine: backup.machine.clone(),
            label,
            warnings,
            verified: verify(config, name, backup).is_ok(),
            keep: backup.keep,
            trashed: backup.trashed.clone(),
        })
    };
    backups.iter().map(entry).collect()
}

pub async fn list(config: &Config, name: &str) -> Result<Output> {
    let entries = history(config, name).await?;
    let row = |entry: &Entry| {
        let (time, label) = (local_time(entry.time * 1000), entry.label.as_deref().unwrap_or_default());
        format!("{:>5}  {time}  {}  {label}{}", entry.number, entry.machine, entry.remarks())
    };
    let rows: Vec<String> = entries.iter().map(row).collect();
    let text = if rows.is_empty() { format!("{name} has no backups yet") } else { rows.join("\n") };
    Ok(Output::new(text, serde_json::json!(entries)))
}

/// How the backups of an app are going.
#[derive(Serialize)]
pub struct Health {
    pub app: String,
    pub error: Option<String>,
    /// The last one that is not in the trash.
    pub backup: Option<u64>,
    /// In seconds since 1970, like `next`.
    pub time: Option<u64>,
    pub next: Option<u64>,
    pub late: bool,
    pub running: bool,
    pub warnings: bool,
    pub failures: usize,
    /// How much was in the last backup that this machine made.
    pub bytes: Option<u64>,
}

impl Health {
    pub fn is_good(&self) -> bool {
        self.backup.is_some() && !self.late && self.failures == 0 && !self.warnings
    }
}

pub async fn health(config: &Config) -> Result<Vec<Health>> {
    let (link, mut apps) = (Link::new(config)?, vec![]);
    let running = schedule::is_running(config);
    for (name, app) in &config.apps {
        let backups = link.backups_soon(&config.id(name)).await;
        let last = backups.as_ref().ok().and_then(|backups| backups.iter().rfind(|b| b.trashed.is_none()));
        let state = schedule::State::load(config, name);
        apps.push(Health {
            app: name.clone(),
            error: backups.as_ref().err().map(|e| format!("{e:#}")),
            backup: last.map(|b| b.number),
            time: last.map(|b| b.time_ms / 1000),
            next: schedule::next(config, name, app),
            late: schedule::is_late(config, name, app),
            running,
            warnings: last.is_some_and(|b| details(b).is_ok_and(|finish| finish.warnings)),
            failures: state.failures(running),
            bytes: state.bytes,
        });
    }
    Ok(apps)
}

/// For people, and with its exit code for scripts: 1 when an app needs attention.
pub async fn status(config: &Config) -> Result<Output> {
    let apps = health(config).await?;
    let row = |app: &Health| {
        let last = match (&app.error, app.backup.zip(app.time)) {
            (Some(error), _) => error.clone(),
            (_, None) => "no backups yet".into(),
            (_, Some((number, time))) => format!("backup {number} of {}", local_time(time * 1000)),
        };
        let next = app.next.map_or("no schedule".into(), |next| format!("next {}", local_time(next * 1000)));
        let late = if app.late { "  (late)" } else { "" };
        let warnings = if app.warnings { "  (some files could not be read)" } else { "" };
        let failures = match app.failures {
            0 => String::new(),
            n => format!("  (failed {n} times, see {})", schedule::log_path(config).display()),
        };
        format!("{}: {last}{warnings}, {next}{late}{failures}", app.app)
    };
    let mut rows: Vec<String> = apps.iter().map(row).collect();
    if schedule::is_running(config) {
        rows.push("Backups are being made now".into());
    }
    let code = u8::from(!apps.iter().all(Health::is_good));
    Ok(Output { code, ..Output::new(rows.join("\n"), serde_json::json!(apps)) })
}

/// The panel shows and changes the same times.
pub async fn schedule(config: &Config, name: &str, at: &[Clock]) -> Result<Output> {
    let app = config.known(name)?;
    ensure!(!app.local, "the times of {name} are in its configuration. Change them there");
    Link::new(config)?.schedule(&config.id(name), at).await?;
    let times: Vec<String> = at.iter().map(|time| String::from(*time)).collect();
    let text = match &times[..] {
        [] => format!("{name} is only backed up by hand"),
        _ => format!("{name} is backed up at {}. New times apply within 5 minutes", times.join(" and ")),
    };
    Ok(Output::new(text, serde_json::json!({"app": name, "at": at})))
}

pub async fn keep(config: &Config, name: &str, number: u64) -> Result<Output> {
    config.app(name)?;
    Link::new(config)?.keep(&config.id(name), number).await?;
    let text = format!("Backup {number} of {name} stays until the owner of the server decides otherwise");
    Ok(Output::new(text, serde_json::json!({"app": name, "backup": number, "keep": true})))
}

/// One backup, or the latest one, but not one of how things were before a restore: a restore that is done again must
/// not bring that back. Nobody has checked its signature yet.
pub async fn pick(config: &Config, link: &Link, name: &str, number: Option<u64>) -> Result<(Backup, Finish)> {
    let mut backups = link.backups(&config.id(name)).await?.into_iter();
    // One with damaged details is not skipped, because an older one would come back without a word.
    let is_safety = |b: &Backup| details(b).is_ok_and(|finish| finish.is_before_restore());
    let backup = match number {
        None => backups
            .rfind(|b| b.trashed.is_none() && !is_safety(b))
            .with_context(|| format!("{name} has no backups yet, or only some that `respaldo list {name}` shows"))?,
        Some(n) => backups.find(|b| b.number == n).with_context(|| format!("{name} has no backup {n}"))?,
    };
    let finish = details(&backup)?;
    Ok((backup, finish))
}

/// The same, if its machine really made it.
pub async fn pick_verified(config: &Config, link: &Link, name: &str, number: Option<u64>) -> Result<(Backup, Finish)> {
    let (backup, finish) = pick(config, link, name, number).await?;
    verify(config, name, &backup)?;
    Ok((backup, finish))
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
