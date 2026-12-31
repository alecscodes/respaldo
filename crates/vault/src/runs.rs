//! One backup at a time per app, and a tidy vault before each of them.
//!
//! A marker file says that a run is open, so that a restart of the vault does not forget it. If a
//! run is still open when the next one may begin, it was cut short: its lock is stale and its data
//! is not in the index yet. The vault then runs `restic unlock` and `restic repair index`, so that
//! nothing is sent twice.

use crate::{Fail, Res, Vault, auth::Caller, deny, io, store};
use anyhow::Context;
use axum::http::StatusCode;
use respaldo_protocol::warn;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{fs, process::Command, time::Instant};

/// How long a silent machine keeps other machines out. Restic renews its lock every 5 minutes, so
/// a machine that is only reading files is not silent.
const LEASE: Duration = Duration::from_secs(15 * 60);
const BUSY: Fail = (StatusCode::CONFLICT, "another machine is using this app");

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    /// The vault is writing the marker and, after a run that was cut short, cleaning up.
    Preparing,
    /// Clean. Waiting for the machine to ask again.
    Ready,
    Open,
    /// Remembered so that a machine can ask again when the answer got lost.
    Done {
        snapshot: String,
    },
}

#[derive(Clone)]
struct Run {
    machine: String,
    last_seen: Instant,
    phase: Phase,
}

impl Run {
    /// True while another machine has to wait.
    fn keeps_out(&self, other: &str) -> bool {
        self.machine != other
            && match self.phase {
                Phase::Preparing => true,
                Phase::Ready | Phase::Open => self.last_seen.elapsed() < LEASE,
                Phase::Done { .. } => false,
            }
    }
}

/// What a machine has to do next.
#[derive(Debug, PartialEq)]
enum Next {
    /// Nothing was left behind. The run is open once its marker is on disk.
    Start,
    /// The vault was tidied for this machine, and the run is open.
    Continue,
    /// The last run was cut short.
    Tidy,
    Wait,
}

#[derive(Default)]
pub struct Runs {
    open: Mutex<HashMap<String, Run>>,
    /// When each machine signed its newest request to begin or create an app.
    newest: Mutex<HashMap<(String, String), u64>>,
}

#[derive(Serialize, Deserialize)]
struct Marker {
    machine: String,
    /// The backups that were already here, so that none of them can be passed off as this one.
    before: Vec<String>,
}

fn marker_path(data: &Path, app: &str) -> PathBuf {
    data.join("state").join(format!("{app}.run"))
}

fn read_marker(data: &Path, app: &str) -> std::io::Result<Option<Marker>> {
    match std::fs::read(marker_path(data, app)) {
        Ok(text) => Ok(Some(serde_json::from_slice(&text)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

async fn write_marker(vault: &Vault, app: &str, machine: &str) -> Res<()> {
    let before = store::names(&vault.repo(app).join("snapshots")).await.map_err(io)?;
    let text = serde_json::to_vec(&Marker { machine: machine.into(), before }).expect("plain data");
    store::replace(&marker_path(&vault.data, app), &text).await.map_err(io)
}

impl Runs {
    /// The runs that were open when the vault stopped. Their machines may continue.
    pub fn load<'a>(data: &Path, apps: impl Iterator<Item = &'a String>) -> anyhow::Result<Self> {
        let runs = Self::default();
        for app in apps {
            let marker = read_marker(data, app);
            if let Some(Marker { machine, .. }) =
                marker.with_context(|| format!("cannot read {}", marker_path(data, app).display()))?
            {
                runs.set(app, &machine, Phase::Open);
            }
        }
        Ok(runs)
    }

    fn set(&self, app: &str, machine: &str, phase: Phase) {
        let run = Run { machine: machine.into(), last_seen: Instant::now(), phase };
        self.open.lock().expect("runs").insert(app.into(), run);
    }

    pub fn clear(&self, app: &str) {
        self.open.lock().expect("runs").remove(app);
    }

    /// Lets one machine at a time create an app. Two would leave the key of one and the config of the
    /// other. The run needs no marker: after a restart of the vault the machine creates it again.
    pub fn open_new(&self, app: &str, Caller { machine, time_ms, .. }: &Caller) -> Res<()> {
        self.in_order(app, machine, *time_ms)?;
        let mut runs = self.open.lock().expect("runs");
        if runs.get(app).is_some_and(|run| run.keeps_out(machine)) {
            return Err(BUSY);
        }
        runs.insert(app.into(), Run { machine: machine.into(), last_seen: Instant::now(), phase: Phase::Open });
        Ok(())
    }

    /// Lets data in only from the machine whose run is open.
    pub fn require_open(&self, app: &str, machine: &str) -> Res<()> {
        match self.open.lock().expect("runs").get_mut(app) {
            Some(run) if run.machine == machine && run.phase == Phase::Open => {
                run.last_seen = Instant::now();
                Ok(())
            }
            Some(run) if run.keeps_out(machine) => Err(BUSY),
            _ => Err((StatusCode::CONFLICT, "no backup is open for this app")),
        }
    }

    /// Refuses a request that was held up on the way and arrives after a later one. It would open a run that
    /// nobody uses, or clean up in the middle of a backup. After a clock that was set back, the machine
    /// asks again until its time has passed.
    fn in_order(&self, app: &str, machine: &str, time_ms: u64) -> Res<()> {
        let mut newest = self.newest.lock().expect("newest");
        let last = newest.entry((app.into(), machine.into())).or_default();
        if time_ms <= *last {
            return Err((StatusCode::TOO_EARLY, "a later request has already arrived"));
        }
        *last = time_ms;
        Ok(())
    }

    /// Decides and claims in one step, so that two machines cannot begin at the same moment. Also
    /// returns what was there before, in case the claim has to be undone.
    fn next(&self, app: &str, machine: &str) -> Res<(Next, Option<Run>)> {
        let mut runs = self.open.lock().expect("runs");
        let before = runs.get(app).cloned();
        let next = match &before {
            Some(run) if run.keeps_out(machine) => return Err(BUSY),
            Some(run) => match run.phase {
                Phase::Preparing => return Ok((Next::Wait, before)),
                Phase::Ready if run.machine == machine => Next::Continue,
                Phase::Ready | Phase::Open => Next::Tidy,
                Phase::Done { .. } => Next::Start,
            },
            None => Next::Start,
        };
        let phase = if next == Next::Continue { Phase::Open } else { Phase::Preparing };
        runs.insert(app.into(), Run { machine: machine.into(), last_seen: Instant::now(), phase });
        Ok((next, before))
    }

    fn undo(&self, app: &str, before: Option<Run>) {
        let mut runs = self.open.lock().expect("runs");
        match before {
            Some(run) => runs.insert(app.into(), run),
            None => runs.remove(app),
        };
    }
}

/// 200 when the machine may start, 202 while the vault is still tidying up.
pub async fn begin(vault: &Arc<Vault>, app: &str, Caller { machine, time_ms, .. }: &Caller) -> Res<StatusCode> {
    if !fs::try_exists(vault.repo(app).join("config")).await.map_err(io)? {
        return Err((StatusCode::NOT_FOUND, "this app is not set up yet"));
    }
    vault.runs.in_order(app, machine, *time_ms)?;
    let (next, before) = vault.runs.next(app, machine)?;
    match next {
        Next::Wait => return Ok(StatusCode::ACCEPTED),
        Next::Continue => return Ok(StatusCode::OK),
        Next::Start | Next::Tidy => {}
    }
    if let Err(e) = write_marker(vault, app, machine).await {
        vault.runs.undo(app, before);
        return Err(e);
    }
    if next == Next::Start {
        vault.runs.set(app, machine, Phase::Open);
        return Ok(StatusCode::OK);
    }
    let (vault, app, machine) = (vault.clone(), app.to_string(), machine.to_string());
    tokio::spawn(async move {
        if let Err(e) = tidy(&vault, &app).await {
            // The backup still goes ahead. It is safe, it only sends more than it has to.
            warn(format!("{app}: cannot tidy up: {e:#}"));
        }
        vault.runs.set(&app, &machine, Phase::Ready);
    });
    Ok(StatusCode::ACCEPTED)
}

async fn tidy(vault: &Vault, app: &str) -> anyhow::Result<()> {
    restic(vault, app, &["unlock", "--remove-all"]).await?;
    restic(vault, app, &["repair", "index"]).await
}

async fn restic(vault: &Vault, app: &str, args: &[&str]) -> anyhow::Result<()> {
    let output = Command::new(&vault.restic)
        .arg("--repo")
        .arg(vault.repo(app))
        .arg("--password-file")
        .arg(&vault.config.apps[app].password_file)
        .arg("--no-cache")
        .args(args)
        .stdin(vault.lock.try_clone()?) // empty, and passes the lock on
        .kill_on_drop(true)
        .output()
        .await
        .context("cannot run restic")?;
    let error = String::from_utf8_lossy(&output.stderr);
    anyhow::ensure!(output.status.success(), "restic {} failed: {}", args.join(" "), error.trim());
    Ok(())
}

/// The vault decides that a backup exists, not the machine: the snapshot has to be here, and new.
pub async fn finish(vault: &Vault, app: &str, machine: &str, snapshot: &str) -> Res<StatusCode> {
    let done = Phase::Done { snapshot: snapshot.into() };
    let last = vault.runs.open.lock().expect("runs").get(app).cloned();
    if last.is_some_and(|run| run.machine == machine && run.phase == done) {
        return Ok(StatusCode::OK);
    }
    vault.runs.require_open(app, machine)?;
    let marker = read_marker(&vault.data, app).map_err(io)?;
    if marker.is_none_or(|marker| marker.before.iter().any(|old| old == snapshot)) {
        return Err(deny("that backup is older than this run"));
    }
    if !fs::try_exists(vault.repo(app).join("snapshots").join(snapshot)).await.map_err(io)? {
        return Err((StatusCode::NOT_FOUND, "that backup is not here"));
    }
    fs::remove_file(marker_path(&vault.data, app)).await.map_err(io)?;
    vault.runs.set(app, machine, done);
    Ok(StatusCode::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller(machine: &str, time_ms: u64) -> Caller {
        Caller { machine: machine.into(), time_ms, body_hash: String::new() }
    }

    fn next(runs: &Runs, app: &str, machine: &str) -> Res<Next> {
        runs.next(app, machine).map(|(next, _)| next)
    }

    #[test]
    fn a_new_run_claims_the_app_at_once() {
        let runs = Runs::default();
        assert_eq!(next(&runs, "site", "m1"), Ok(Next::Start));
        assert_eq!(next(&runs, "site", "m2"), Err(BUSY));
        assert_eq!(next(&runs, "site", "m1"), Ok(Next::Wait));
        assert_eq!(next(&runs, "other", "m2"), Ok(Next::Start));
    }

    #[test]
    fn the_same_machine_continues_after_the_vault_has_tidied_up() {
        let runs = Runs::default();
        runs.set("site", "m1", Phase::Open);
        assert_eq!(next(&runs, "site", "m1"), Ok(Next::Tidy));
        runs.set("site", "m1", Phase::Ready);
        assert_eq!(next(&runs, "site", "m2"), Err(BUSY));
        assert_eq!(next(&runs, "site", "m1"), Ok(Next::Continue));
        assert_eq!(runs.require_open("site", "m1"), Ok(()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_machine_that_renews_its_lock_is_never_pushed_aside() {
        let runs = Runs::default();
        runs.set("site", "m1", Phase::Open);
        for _ in 0..10 {
            tokio::time::advance(Duration::from_secs(5 * 60)).await;
            assert_eq!(runs.require_open("site", "m1"), Ok(()));
            assert_eq!(next(&runs, "site", "m2"), Err(BUSY));
        }
        tokio::time::advance(Duration::from_secs(15 * 60)).await;
        assert_eq!(next(&runs, "site", "m2"), Ok(Next::Tidy));
        assert_eq!(runs.require_open("site", "m1"), Err(BUSY));
    }

    #[tokio::test(start_paused = true)]
    async fn only_one_machine_creates_an_app() {
        let runs = Runs::default();
        assert_eq!(runs.open_new("site", &caller("m1", 1)), Ok(()));
        assert_eq!(runs.open_new("site", &caller("m2", 2)), Err(BUSY));
        assert_eq!(runs.open_new("site", &caller("m1", 3)), Ok(()));
        assert_eq!(runs.require_open("site", "m1"), Ok(()));
        assert_eq!(runs.require_open("site", "m2"), Err(BUSY));
        tokio::time::advance(Duration::from_secs(15 * 60)).await;
        assert_eq!(runs.open_new("site", &caller("m2", 4)), Ok(()));
        assert_eq!(runs.require_open("site", "m1"), Err(BUSY));
    }

    #[test]
    fn a_claim_that_failed_leaves_everything_as_it_was() {
        let runs = Runs::default();
        let (_, before) = runs.next("site", "m1").unwrap();
        runs.undo("site", before);
        assert_eq!(next(&runs, "site", "m2"), Ok(Next::Start));
        runs.set("site", "m1", Phase::Open);
        let (_, before) = runs.next("site", "m1").unwrap();
        runs.undo("site", before);
        assert_eq!(runs.require_open("site", "m1"), Ok(()));
    }

    #[test]
    fn a_request_that_was_held_up_changes_nothing() {
        let runs = Runs::default();
        assert_eq!(runs.in_order("site", "m1", 2), Ok(()));
        assert_eq!(runs.in_order("site", "m1", 1).unwrap_err().0, StatusCode::TOO_EARLY);
        assert_eq!(runs.in_order("other", "m1", 1), Ok(()));
        assert_eq!(runs.in_order("site", "m2", 1), Ok(()));
        assert_eq!(runs.in_order("site", "m1", 3), Ok(()));
    }

    #[test]
    fn data_needs_an_open_run() {
        let runs = Runs::default();
        assert_eq!(runs.require_open("site", "m1"), Err((StatusCode::CONFLICT, "no backup is open for this app")));
        runs.set("site", "m1", Phase::Open);
        assert_eq!(runs.require_open("site", "m2"), Err(BUSY));
    }
}
