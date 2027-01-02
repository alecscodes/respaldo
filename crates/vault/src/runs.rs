//! One backup at a time per app, and a tidy vault before each of them.
//!
//! A marker file says that a run is open, so that a restart of the vault does not forget it. If a
//! run is still open when the next one may begin, it was cut short: its lock is stale and its data
//! is not in the index yet. The vault then runs `restic unlock` and `restic repair index`, so that
//! nothing is sent twice.

use crate::{BAD_REQUEST, Fail, Res, Vault, auth::Caller, deny, io, registry::Book, space, store};
use anyhow::Context;
use axum::http::StatusCode;
use respaldo_protocol::{Backup, Begin, Finish, PROOF_WINDOW_MS, Proof, now_ms, sha256_hex, warn};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::Instant};

/// How long a silent machine keeps other machines out. Restic renews its lock every 5 minutes, so
/// a machine that is only reading files is not silent.
const LEASE: Duration = Duration::from_secs(15 * 60);
/// How long the vault leaves alone what a machine that never came back has sent, because the next backup can use it.
const ABANDONED: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// A restore that was going on when the vault stopped tries again at least every 15 seconds.
pub const AFTER_START: Duration = Duration::from_secs(20);
const DELETING: Fail = (StatusCode::SERVICE_UNAVAILABLE, "the server is deleting old backups of this app");
const BUSY: Fail = (StatusCode::CONFLICT, "another machine is using this app");

#[derive(Clone, PartialEq)]
enum Phase {
    /// The vault is writing the marker and, after a run that was cut short, cleaning up.
    Preparing,
    /// Clean. Waiting for the machine to ask again.
    Ready,
    Open,
    /// The vault is deleting data. Nobody may add or read.
    Closed,
}

#[derive(Clone)]
struct Run {
    machine: String,
    last_seen: Instant,
    phase: Phase,
    /// How many snapshots it has sent.
    snapshots: usize,
}

impl Run {
    fn new(machine: &str, phase: Phase) -> Self {
        Self { machine: machine.into(), last_seen: Instant::now(), phase, snapshots: 0 }
    }

    /// True while another machine has to wait.
    fn keeps_out(&self, other: &str) -> bool {
        self.machine != other
            && match self.phase {
                Phase::Preparing | Phase::Closed => true,
                Phase::Ready | Phase::Open => self.last_seen.elapsed() < LEASE,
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
    /// Held while a run begins or finishes, because both change the marker and the table below.
    turn: tokio::sync::Mutex<()>,
    open: Mutex<HashMap<String, Run>>,
    /// When each machine signed its newest request to begin or create an app.
    newest: Mutex<HashMap<(String, String), u64>>,
    /// Until when somebody may be reading. Deleting data would break a restore.
    read_until: Mutex<HashMap<String, Instant>>,
    /// How many times the vault itself is reading an app now.
    readers: Mutex<HashMap<String, usize>>,
}

/// While this exists, no data of the app is deleted. Restic then needs no lock of its own, which would stop a
/// backup or could be removed by the next one.
pub struct Reading(Arc<Vault>, String);

impl Drop for Reading {
    fn drop(&mut self) {
        *self.0.runs.readers.lock().expect("readers").entry(self.1.clone()).or_default() -= 1;
    }
}

/// While this exists, the vault itself adds to an app and no machine can.
pub struct Claim(Arc<Vault>, String, Option<Run>);

impl Drop for Claim {
    fn drop(&mut self) {
        self.0.runs.undo(&self.1, self.2.take());
    }
}

impl Vault {
    /// Nothing when a machine or the vault is working on the app now.
    pub fn claim(self: &Arc<Self>, app: &str, name: &str) -> Option<Claim> {
        let mut open = self.runs.open.lock().expect("runs");
        if open.get(app).is_some_and(|run| run.keeps_out(name)) {
            return None;
        }
        let before = open.insert(app.into(), Run::new(name, Phase::Preparing));
        Some(Claim(self.clone(), app.into(), before))
    }

    /// Before the vault itself reads an app.
    pub fn read(self: &Arc<Self>, app: &str) -> Res<Reading> {
        let open = self.runs.open.lock().expect("runs");
        if open.get(app).is_some_and(|run| run.phase == Phase::Closed) {
            return Err(DELETING);
        }
        *self.runs.readers.lock().expect("readers").entry(app.into()).or_default() += 1;
        Ok(Reading(self.clone(), app.into()))
    }

    /// The same, but it waits while something is being deleted. That is often over in a moment.
    pub async fn read_soon(self: &Arc<Self>, app: &str, patience: Duration) -> Res<Reading> {
        let since = Instant::now();
        loop {
            match self.read(app) {
                Err(_) if since.elapsed() < patience => tokio::time::sleep(Duration::from_millis(200)).await,
                done => return done,
            }
        }
    }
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

/// Ends a run for good before its data is deleted. With the marker, its machine could go on after a restart
/// of the vault and confirm a backup without that data.
pub async fn forget(vault: &Vault, app: &str) -> std::io::Result<()> {
    store::remove(&marker_path(&vault.data, app)).await
}

impl Runs {
    /// The runs that were open when the vault stopped. Their machines may continue.
    pub fn load<'a>(data: &Path, apps: impl Iterator<Item = &'a String>) -> anyhow::Result<Self> {
        let runs = Self::default();
        for app in apps {
            runs.read_until.lock().expect("reads").insert(app.clone(), Instant::now() + AFTER_START);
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
        self.open.lock().expect("runs").insert(app.into(), Run::new(machine, phase));
    }

    /// The machine that makes a backup now.
    pub fn running(&self, app: &str) -> Option<String> {
        let open = self.open.lock().expect("runs");
        let run = open.get(app).filter(|run| run.phase != Phase::Closed && run.last_seen.elapsed() < LEASE)?;
        Some(run.machine.clone())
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
        runs.insert(app.into(), Run::new(machine, Phase::Open));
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

    /// The same for a snapshot. A backup has one for each of its parts, and the vault remembers all that it sees.
    pub fn require_open_for_snapshot(&self, app: &str, machine: &str) -> Res<()> {
        const MOST: usize = 1000;
        self.require_open(app, machine)?;
        let mut open = self.open.lock().expect("runs");
        let sent = open.get_mut(app).map_or(0, |run| {
            run.snapshots += 1;
            run.snapshots
        });
        if sent > MOST {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, "one backup cannot have so many parts"));
        }
        Ok(())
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
            Some(run) if run.phase == Phase::Closed => return Ok((Next::Wait, before)),
            Some(run) if run.keeps_out(machine) => return Err(BUSY),
            Some(run) => match run.phase {
                Phase::Preparing | Phase::Closed => return Ok((Next::Wait, before)),
                Phase::Ready if run.machine == machine => Next::Continue,
                Phase::Ready | Phase::Open => Next::Tidy,
            },
            None => Next::Start,
        };
        let phase = if next == Next::Continue { Phase::Open } else { Phase::Preparing };
        runs.insert(app.into(), Run::new(machine, phase));
        Ok((next, before))
    }

    pub fn require_not_closed(&self, app: &str) -> Res<()> {
        match self.open.lock().expect("runs").get(app) {
            Some(run) if run.phase == Phase::Closed => Err(DELETING),
            _ => Ok(()),
        }
    }

    /// Before every read of repository files.
    pub fn reading(&self, app: &str, machine: &str) -> Res<()> {
        let mut open = self.open.lock().expect("runs");
        match open.get_mut(app) {
            Some(run) if run.phase == Phase::Closed => return Err(DELETING),
            // It reads for its backup, and the open run is enough to keep the data. Otherwise an app with
            // a backup every 10 minutes would never be cleaned. Or it restores after a backup that was cut short.
            Some(run) if run.machine == machine && run.last_seen.elapsed() < LEASE => {
                run.last_seen = Instant::now();
                return Ok(());
            }
            _ => {}
        }
        self.read_until.lock().expect("reads").insert(app.into(), Instant::now() + LEASE);
        Ok(())
    }

    /// Closes an app to all machines, if none of them is using it. [`Self::clear`] opens it again. When
    /// space is needed, what a silent machine has sent does not wait for its next backup.
    pub fn close(&self, app: &str, make_room: bool) -> bool {
        let patience = if make_room { LEASE } else { ABANDONED };
        let mut open = self.open.lock().expect("runs");
        let used = open.get(app).is_some_and(|run| match run.phase {
            Phase::Preparing | Phase::Closed => true,
            Phase::Ready | Phase::Open => run.last_seen.elapsed() < patience,
        });
        let reading = self.readers.lock().expect("readers").get(app).is_some_and(|count| *count > 0);
        if used
            || reading
            || self.read_until.lock().expect("reads").get(app).is_some_and(|until| *until > Instant::now())
        {
            return false;
        }
        open.insert(app.into(), Run::new("", Phase::Closed));
        true
    }

    fn undo(&self, app: &str, before: Option<Run>) {
        let mut runs = self.open.lock().expect("runs");
        match before {
            Some(run) => runs.insert(app.into(), run),
            None => runs.remove(app),
        };
    }
}

pub async fn read_text(body: &mut store::Incoming, caller: &Caller) -> Res<String> {
    let mut text = Vec::new();
    while let Some(chunk) = body.next().await {
        text.extend_from_slice(&chunk?);
        if text.len() > 64 << 10 {
            return Err(BAD_REQUEST);
        }
    }
    if sha256_hex(&text) != caller.body_hash {
        return Err((StatusCode::BAD_REQUEST, "the content was damaged on the way"));
    }
    String::from_utf8(text).map_err(|_| BAD_REQUEST)
}

pub async fn require_app(vault: &Vault, app: &str) -> Res<()> {
    if !vault.is_set_up(app).await {
        return Err((StatusCode::NOT_FOUND, "this app is not set up yet"));
    }
    Ok(())
}

/// Returns the number of the backup when the machine may start, and nothing while the vault is still tidying up.
pub async fn begin(vault: &Arc<Vault>, app: &str, caller: &Caller, body: &mut store::Incoming) -> Res<Option<u64>> {
    let Caller { machine, time_ms, .. } = caller;
    let known: Begin = serde_json::from_str(&read_text(body, caller).await?).map_err(|_| BAD_REQUEST)?;
    require_app(vault, app).await?;
    space::require_reserve(vault)?;
    space::require_account(vault, app)?;
    vault.registry.require_room(app).await?;
    let _turn = vault.runs.turn.lock().await;
    vault.runs.in_order(app, machine, *time_ms)?;
    // When no run is open nobody works here, so a lock is from a cleaning that was cut short.
    let locked = !store::names(&vault.repo(app).join("locks")).await.map_err(io)?.is_empty();
    let (next, before) = vault.runs.next(app, machine)?;
    let given = vault.registry.read(app, |book| book.next - 1);
    match next {
        Next::Wait => return Ok(None),
        Next::Continue => return given.await.map(Some),
        Next::Start | Next::Tidy => {}
    }
    let give_number = |book: &mut Book| {
        // Only an alarm. Refusing the backup would let a thief stop the backups of the owner.
        book.check_last(machine, &known.last);
        book.next += 1;
        Ok(())
    };
    let claimed = match vault.registry.change(vault, app, give_number).await {
        Ok(()) => write_marker(vault, app, machine).await,
        failed => failed,
    };
    if let Err(e) = claimed {
        vault.runs.undo(app, before);
        return Err(e);
    }
    if next == Next::Start && !locked {
        vault.runs.set(app, machine, Phase::Open);
        return given.await.map(Some);
    }
    let (vault, app, machine) = (vault.clone(), app.to_string(), machine.to_string());
    tokio::spawn(async move {
        if let Err(e) = tidy(&vault, &app).await {
            // The backup still goes ahead. It is safe, it only sends more than it has to.
            warn(format!("{app}: cannot tidy up: {e:#}"));
        }
        vault.runs.set(&app, &machine, Phase::Ready);
    });
    Ok(None)
}

async fn tidy(vault: &Vault, app: &str) -> anyhow::Result<()> {
    restic(vault, app, &["unlock", "--remove-all"]).await?;
    restic(vault, app, &["repair", "index"]).await.map(drop)
}

/// Restic on the repository of an app.
pub fn command(vault: &Vault, app: &str) -> anyhow::Result<std::process::Command> {
    let mut command = std::process::Command::new(&vault.restic);
    command.arg("--repo").arg(vault.repo(app)).arg("--password-file").arg(vault.password_file(app)?).arg("--no-cache");
    command.stdin(Stdio::null());
    let lock = vault.lock.as_raw_fd();
    // SAFETY: `fcntl` may be called between fork and exec, and the file is open as long as the vault runs.
    unsafe {
        command.pre_exec(move || match libc::fcntl(lock, libc::F_SETFD, 0) {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()), // now restic holds the lock too
        });
    }
    Ok(command)
}

/// Returns what restic prints.
pub async fn restic(vault: &Vault, app: &str, args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let output = Command::from(command(vault, app)?)
        .args(args)
        .kill_on_drop(true)
        .output()
        .await
        .context("cannot run restic")?;
    let error = String::from_utf8_lossy(&output.stderr);
    anyhow::ensure!(output.status.success(), "restic {} failed: {}", args.join(" "), error.trim());
    Ok(output.stdout)
}

/// The vault decides that a backup exists, not the machine: every part has to be here, and new.
pub async fn finish(vault: &Vault, app: &str, caller: &Caller, body: &mut store::Incoming) -> Res<()> {
    let body = read_text(body, caller).await?;
    let Finish { number, parts, .. } = Finish::parse(&body).ok_or(BAD_REQUEST)?;
    let _turn = vault.runs.turn.lock().await;
    let marker = read_marker(&vault.data, app).map_err(io)?;
    let new = marker.is_some_and(|marker| !parts.values().any(|id| marker.before.contains(id)));
    let confirm = |book: &mut Book| {
        // The answer got lost, and the machine asks again.
        if book.backups.iter().any(|b| b.machine == caller.machine && b.proof.body == body) {
            return Ok(());
        }
        vault.runs.require_open(app, &caller.machine)?;
        if !new || number + 1 != book.next {
            return Err(deny("that backup is not from this run"));
        }
        let snapshots = vault.repo(app).join("snapshots");
        if !parts.values().all(|id| snapshots.join(id).exists()) {
            return Err((StatusCode::NOT_FOUND, "that backup is not here"));
        }
        let (machine, time_ms) = (caller.machine.clone(), now_ms());
        if time_ms.abs_diff(caller.time_ms) > PROOF_WINDOW_MS {
            return Err((StatusCode::TOO_EARLY, "this took too long, sign again"));
        }
        let (nonce, signature) = (caller.nonce.clone(), caller.signature.clone());
        let proof = Proof { time_ms: caller.time_ms, nonce, signature, body: body.clone() };
        book.asked.remove(&machine);
        book.add(Backup { number, time_ms, machine, keep: false, trashed: None, proof });
        Ok(())
    };
    vault.registry.change(vault, app, confirm).await?;
    // Also when it was confirmed before, because the vault may have stopped just before this.
    if new {
        forget(vault, app).await.map_err(io)?;
        vault.runs.clear(app);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller(machine: &str, time_ms: u64) -> Caller {
        Caller {
            machine: machine.into(),
            time_ms,
            body_hash: String::new(),
            nonce: String::new(),
            signature: String::new(),
        }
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

    #[test]
    fn one_run_cannot_fill_the_memory_with_snapshots() {
        let runs = Runs::default();
        assert!(runs.require_open_for_snapshot("site", "m1").is_err());
        runs.set("site", "m1", Phase::Open);
        for _ in 0..1000 {
            assert_eq!(runs.require_open_for_snapshot("site", "m1"), Ok(()));
        }
        assert_eq!(runs.require_open_for_snapshot("site", "m1").unwrap_err().0, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(runs.require_open("site", "m1"), Ok(()));
    }

    #[tokio::test(start_paused = true)]
    async fn data_is_only_deleted_while_nobody_uses_it() {
        let runs = Runs::default();
        assert!(runs.close("site", false));
        assert!(!runs.close("site", false));
        assert_eq!(next(&runs, "site", "m1"), Ok(Next::Wait));
        assert_eq!(runs.reading("site", "m1").unwrap_err().0, StatusCode::SERVICE_UNAVAILABLE);
        assert!(runs.require_open("site", "m1").is_err());
        runs.clear("site");

        runs.reading("site", "m1").unwrap(); // a restore
        assert!(!runs.close("site", false));
        tokio::time::advance(LEASE).await;
        assert!(runs.close("site", false));
        runs.clear("site");

        runs.set("site", "m1", Phase::Open);
        runs.reading("site", "m1").unwrap(); // part of its backup
        assert!(!runs.close("site", false));
        runs.clear("site");
        assert!(runs.close("site", false));
        runs.clear("site");

        runs.set("site", "m1", Phase::Open); // and it never comes back
        assert!(!runs.close("site", true));
        tokio::time::advance(LEASE).await;
        assert!(!runs.close("site", false));
        assert!(runs.close("site", true));
        runs.set("site", "m1", Phase::Open);
        tokio::time::advance(ABANDONED).await;
        assert!(runs.close("site", false));
    }

    #[tokio::test(start_paused = true)]
    async fn a_restore_keeps_the_data_also_after_a_backup_of_the_same_machine_that_was_cut_short() {
        let runs = Runs::default();
        runs.set("site", "m1", Phase::Open);
        tokio::time::advance(ABANDONED).await;
        runs.reading("site", "m1").unwrap();
        assert!(!runs.close("site", true));
        tokio::time::advance(LEASE).await;
        assert!(runs.close("site", true));

        runs.set("site", "m1", Phase::Open);
        tokio::time::advance(LEASE - Duration::from_secs(1)).await;
        runs.reading("site", "m1").unwrap();
        tokio::time::advance(LEASE - Duration::from_secs(1)).await;
        assert!(!runs.close("site", true), "the backup was cut short only a moment before");
    }
}
