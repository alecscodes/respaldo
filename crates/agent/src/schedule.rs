//! Runs the backups that are due. The crontab of the user starts `respaldo tick` every 5 minutes, so no
//! program has to run all the time, and no root is needed.

use crate::{
    backup::local_time,
    config::{App, Config},
    link::Link,
};
use anyhow::{Context, Result, bail};
use respaldo_protocol::{Clock, now_ms, sha256_hex, warn};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{File, OpenOptions, TryLockError},
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, SystemTime},
};
use tokio::process::Command;

const MINUTE: u64 = 60;
/// How long to wait after the first, the second and every other failure.
const RETRY: [u64; 3] = [15 * MINUTE, 60 * MINUTE, 180 * MINUTE];
/// Not all apps and machines should start in the same second.
const SPREAD: u64 = 10 * MINUTE;
const MAX_LOG: u64 = 1 << 20;

/// What happened to the backups of an app on this machine, in seconds since 1970.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    /// The last good backup, also when it was made by hand.
    done: u64,
    /// When the last one after that started.
    tried: u64,
    /// Since the last good one. A backup counts from its start, so that one that takes the machine down does too.
    failures: usize,
    /// True until the last one ends.
    running: bool,
}

impl State {
    pub fn load(config: &Config, app: &str) -> Self {
        read(&Self::path(config, app)).unwrap_or_default()
    }

    fn path(config: &Config, app: &str) -> PathBuf {
        config.state.join(format!("{app}.schedule"))
    }

    /// `running` says that cron makes backups now.
    pub fn failures(&self, running: bool) -> usize {
        self.failures.saturating_sub(usize::from(running && self.running))
    }

    pub fn done(config: &Config, app: &str) {
        write(&Self::path(config, app), &Self { done: now(), ..Self::default() });
    }
}

/// Nothing when it is missing or damaged. What is kept this way only makes the work easier.
pub fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// A problem here is no reason to fail a backup.
pub fn write(path: &Path, value: &impl Serialize) {
    let temporary = path.with_added_extension("new");
    let text = serde_json::to_vec(value).expect("plain data");
    let written = File::create(&temporary).and_then(|mut file| {
        file.write_all(&text)?;
        file.sync_all()?; // after a power cut an old number would look like a copied key
        std::fs::rename(&temporary, path)
    });
    if let Err(e) = written {
        warn(format!("respaldo: cannot write {}: {e}", path.display()));
    }
}

pub fn now() -> u64 {
    now_ms() / 1000
}

/// The moments from yesterday to tomorrow. The system knows about summer time.
fn moments(at: &[Clock], delay: u64, now: u64) -> impl Iterator<Item = u64> {
    (-1..=1).flat_map(move |day| {
        at.iter().map(move |clock| {
            // SAFETY: `tm` is plain numbers, and all pointers are valid for the whole call.
            let seconds = unsafe {
                let mut time = std::mem::zeroed();
                libc::localtime_r(&(now as _), &mut time);
                time.tm_mday += day;
                (time.tm_hour, time.tm_min, time.tm_sec, time.tm_isdst) = (clock.hour, clock.minute, 0, -1);
                libc::mktime(&mut time)
            };
            seconds as u64 + delay
        })
    })
}

fn previous(at: &[Clock], delay: u64, now: u64) -> Option<u64> {
    moments(at, delay, now).filter(|moment| *moment <= now).max()
}

/// `asked` says that the owner wants a backup now.
fn due(at: &[Clock], asked: bool, delay: u64, state: &State, now: u64) -> bool {
    let waited = || now.abs_diff(state.tried) >= RETRY[state.failures.saturating_sub(1).min(RETRY.len() - 1)];
    if asked && (state.failures == 0 || waited()) {
        return true;
    }
    let Some(previous) = previous(at, delay, now) else { return false };
    // A time that has not come yet was written while the clock was wrong.
    let since = |time: u64| (previous..=now).contains(&time);
    if since(state.tried) {
        return waited();
    }
    !since(state.done)
}

/// Always the same for an app on a machine.
fn delay(config: &Config, app: &str) -> u64 {
    let hash = sha256_hex(format!("{}/{app}", config.machine).as_bytes());
    u64::from_str_radix(&hash[..8], 16).expect("a hash is hexadecimal") % SPREAD
}

/// When the next backup starts by itself.
pub fn next(config: &Config, name: &str, app: &App) -> Option<u64> {
    moments(&app.at, delay(config, name), now()).filter(|moment| *moment > now()).min()
}

/// True while cron makes backups. One that has not ended after a day hangs, and then nothing is an excuse.
pub fn is_running(config: &Config) -> bool {
    let recent = |app| State::load(config, app).tried + 24 * 60 * MINUTE > now();
    File::open(tick_path(config)).is_ok_and(|lock| matches!(lock.try_lock(), Err(TryLockError::WouldBlock)))
        && config.apps.keys().any(|app| recent(app))
}

/// True when a backup should have been made more than an hour ago, and it is not being made now.
pub fn is_late(config: &Config, name: &str, app: &App) -> bool {
    let (delay, state) = (delay(config, name), State::load(config, name));
    previous(&app.at, delay, now()).is_some_and(|moment| {
        moment + 60 * MINUTE < now() && !(moment..=now()).contains(&state.done) && !is_running(config)
    })
}

pub fn log_path(config: &Config) -> PathBuf {
    config.state.join("respaldo.log")
}

fn tick_path(config: &Config) -> PathBuf {
    config.state.join("respaldo.tick") // no app can have this name
}

/// How long ago cron started `respaldo tick`.
fn last_tick(config: &Config) -> Option<Duration> {
    let time = std::fs::metadata(tick_path(config)).ok()?.modified().ok()?;
    Some(time.elapsed().unwrap_or_default())
}

/// Says what to do when cron does not start `respaldo tick`. The times of the panel only arrive with it.
pub fn check_cron(config: &Config) -> Result<()> {
    if last_tick(config).is_none_or(|passed| passed > Duration::from_secs(15 * 60)) {
        bail!("it did not in the last 15 minutes. Run `crontab -e` and add this line:\n{}", cron_line(config)?);
    }
    Ok(())
}

/// The line for `crontab -e`. Cron itself only knows the programs in `/usr/bin` and `/bin`, and the dump program
/// of a database may be somewhere else.
fn cron_line(config: &Config) -> Result<String> {
    // In a crontab a percent sign ends the command.
    let quoted = |text: &str| format!("'{}'", text.replace('\'', r"'\''").replace('%', r"\%"));
    let [program, config, problem] = [&std::env::current_exe()?, &config.path, &config.state.join("cron.log")]
        .map(|path| quoted(&path.to_string_lossy()));
    let programs = quoted(&std::env::var("PATH").unwrap_or_default());
    Ok(format!("*/5 * * * * PATH={programs} {program} --config {config} tick >/dev/null 2>{problem}"))
}

/// What the panel decided when it was asked last. For the times when the server does not answer.
pub fn plan_path(config: &Config) -> PathBuf {
    config.state.join("respaldo.plan")
}

/// What the panel shows about this machine. Paths and databases can only be changed here, not in the panel, so
/// that somebody who gets into the panel cannot ask for other files.
fn report(config: &Config) -> serde_json::Value {
    let running = is_running(config);
    let apps = config.apps.iter().map(|(name, app)| {
        let app = serde_json::json!({
            "paths": app.paths,
            "exclude": app.exclude,
            "databases": app.databases.keys().collect::<Vec<_>>(),
            "at": app.at,
            "local": app.local,
            "next": next(config, name, app),
            "late": is_late(config, name, app),
            "failures": State::load(config, name).failures(running),
        });
        (config.id(name), app)
    });
    serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "system": system(),
        "apps": apps.collect::<serde_json::Map<_, _>>(),
    })
}

/// Such as "linux x86_64".
pub fn system() -> String {
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

pub async fn tick(mut config: Config) -> Result<ExitCode> {
    let lock = File::create(tick_path(&config))?;
    lock.set_modified(SystemTime::now())?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(ExitCode::SUCCESS), // the last one is still working
        Err(TryLockError::Error(e)) => return Err(e.into()),
    }
    match Link::new(&config)?.report(&report(&config)).await {
        Ok(mut plan) => {
            config.follow(&plan);
            // Only the server knows when a backup that the owner asked for is done.
            plan.apps.values_mut().for_each(|schedule| schedule.now = false);
            write(&plan_path(&config), &plan);
        }
        // A backup that is due fails with the same reason, and that one counts.
        Err(e) => warn(format!("respaldo: using the last known schedule, because {e:#}")),
    }
    let config = &config;
    let mut failed = vec![];
    // One after the other, because this may be a small machine that others share.
    for (name, app) in &config.apps {
        let state = State::load(config, name);
        if !due(&app.at, app.now, delay(config, name), &state, now()) {
            continue;
        }
        // Before the backup, so that one that takes the machine down is not tried again at once.
        let state = State { tried: now(), failures: state.failures + 1, running: true, ..state };
        write(&State::path(config, name), &state);
        let mut log = open_log(&log_path(config))?;
        writeln!(log, "{} {name}", local_time(now_ms()))?;
        let mut backup = Command::new(std::env::current_exe()?);
        backup.arg("--config").arg(&config.path).args(["now", name]).stdin(std::process::Stdio::null());
        let status = backup.stdout(log.try_clone()?).stderr(log).status().await?;
        if !matches!(status.code(), Some(0 | 3)) {
            write(&State::path(config, name), &State { running: false, ..state });
            failed.push(name.as_str());
        }
    }
    if !failed.is_empty() {
        bail!("the backup of {} failed. See {}", failed.join(", "), log_path(config).display());
    }
    Ok(ExitCode::SUCCESS)
}

fn open_log(path: &Path) -> Result<File> {
    if std::fs::metadata(path).is_ok_and(|log| log.len() > MAX_LOG) {
        std::fs::rename(path, path.with_added_extension("old"))?;
    }
    let log = OpenOptions::new().create(true).append(true).open(path);
    log.with_context(|| format!("cannot open {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: u64 = 60 * MINUTE;

    fn at(times: &[&str]) -> Vec<Clock> {
        times.iter().map(|time| Clock::try_from(time.to_string()).unwrap()).collect()
    }

    #[test]
    fn a_time_of_the_day_is_checked() {
        for bad in ["", "3:00", "24:00", "03:60", "03", "03:0", "+3:00", "-1:00", "03:00:00", "aa:bb"] {
            assert!(Clock::try_from(bad.to_string()).is_err(), "{bad:?}");
        }
        assert_eq!(at(&["23:59"])[0].minute, 59);
    }

    /// Runs itself again in the time zone of Rome, because the zone belongs to a whole process.
    #[test]
    fn it_runs_once_for_each_time_also_when_the_clock_changes() {
        const ROME: &str = "CET-1CEST,M3.5.0,M10.5.0/3";
        if std::env::var("TZ").as_deref() != Ok(ROME) {
            let name = "schedule::tests::it_runs_once_for_each_time_also_when_the_clock_changes";
            let mut again = std::process::Command::new(std::env::current_exe().unwrap());
            let output = again.args([name, "--exact"]).env("TZ", ROME).output().unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && text.contains("1 passed"), "{text}");
            return;
        }
        let (at, midnight) = (at(&["02:30", "14:00"]), 1_774_652_400); // 2026-03-28 00:00 in Rome
        let mut runs = vec![];
        for (first, days) in [(midnight, 3), (midnight + 210 * 24 * HOUR - HOUR, 3)] {
            let mut state = State { done: first, ..State::default() };
            for now in (first..first + days * 24 * HOUR).step_by(300) {
                if due(&at, false, 0, &state, now) {
                    runs.push(local_time(now * 1000));
                    state.done = now;
                }
            }
        }
        // On 29 March there is no 02:30, and on 25 October there are two.
        assert_eq!(
            runs,
            [
                "2026-03-28 02:30",
                "2026-03-28 14:00",
                "2026-03-29 03:30",
                "2026-03-29 14:00",
                "2026-03-30 02:30",
                "2026-03-30 14:00",
                "2026-10-24 02:30",
                "2026-10-24 14:00",
                "2026-10-25 02:30",
                "2026-10-25 14:00",
                "2026-10-26 02:30",
                "2026-10-26 14:00",
            ]
        );
    }

    #[test]
    fn a_missed_backup_is_made_later_and_a_failed_one_is_tried_again() {
        let at = at(&["12:00"]);
        let noon = previous(&at, 0, 1_800_000_000).unwrap();
        let state = |done, tried, failures| State { done, tried, failures, running: false };
        let day = 24 * HOUR;
        assert!(due(&at, false, 0, &State::default(), noon + 5 * HOUR), "the first one starts at once");
        assert!(due(&at, false, 0, &state(noon - 3 * day, 0, 0), noon + 5 * HOUR), "the machine was off");
        assert!(!due(&at, false, 0, &state(noon + 1, 0, 0), noon + 5 * HOUR));
        assert!(!due(&at, false, 600, &state(noon - day + 600, 0, 0), noon + 599), "it waits for its turn");
        for (failures, wait) in [(1, 15 * MINUTE), (2, HOUR), (3, 3 * HOUR), (9, 3 * HOUR)] {
            let failed = state(noon - day, noon, failures);
            assert!(!due(&at, false, 0, &failed, noon + wait - 1), "{failures}");
            assert!(due(&at, false, 0, &failed, noon + wait), "{failures}");
        }
        let done = state(noon + 1, 0, 0);
        assert!(due(&at, true, 0, &done, noon + 2) && due(&[], true, 0, &done, noon + 2), "the owner asked for one");
        assert!(!due(&at, true, 0, &state(noon - day, noon, 1), noon + 60), "but not again and again if it fails");
        assert!(due(&at, false, 0, &state(noon - 2 * day, noon - HOUR, 9), noon), "a new day, a new try");
        assert!(due(&at, false, 0, &state(noon + 900 * day, noon + 900 * day, 1), noon), "the clock was wrong");
    }
}
