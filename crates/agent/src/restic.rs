//! Runs restic, and keeps its appetite for disk space in check.

use crate::{
    config::{App, Config, PROGRAM, private_dir, write},
    link::Socket,
};
use anyhow::{Context, Result, bail, ensure};
use respaldo_protocol::{Disk, warn};
use std::{
    path::{Path, PathBuf},
    pin::pin,
    process::{ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    signal::unix::{Signal, SignalKind, signal},
    time::timeout,
};

const MB: u64 = 1 << 20;
/// What a backup needs on a disk that is almost full.
pub const LEAST_SPACE: u64 = 70 * MB;
const PLENTY: u64 = 512 * MB;

/// The restic program that is part of this one. Only releases have it, so that other builds are quick.
#[cfg(feature = "embedded-restic")]
static EMBEDDED: Option<&[u8]> = Some(include_bytes!(env!("RESPALDO_RESTIC")));
#[cfg(not(feature = "embedded-restic"))]
static EMBEDDED: Option<&[u8]> = None;

/// Measured: restic needs about 120 MB of temporary space with its defaults, and 52 MB when frugal.
#[derive(Debug, PartialEq)]
pub enum Space {
    Plenty,
    Tight,
}

impl Space {
    fn from_free(bytes: u64) -> Option<Self> {
        match bytes {
            PLENTY.. => Some(Self::Plenty),
            LEAST_SPACE.. => Some(Self::Tight),
            _ => None,
        }
    }

    /// Options for a disk that is almost full: one file at a time, and no cache.
    pub fn options(&self) -> &'static [&'static str] {
        match self {
            Self::Plenty => &[],
            Self::Tight => &["--no-cache", "--option", "rest.connections=1"],
        }
    }
}

pub fn space(config: &Config) -> Result<Space> {
    let free = Disk::of(&config.state)?.free;
    Space::from_free(free).with_context(|| {
        let folder = config.state.display();
        format!(
            "only {} MB are free where {folder} is, and a backup needs at least 70 MB of temporary space",
            free / MB
        )
    })
}

/// The restic program to run.
pub fn program(config: &Config) -> Result<PathBuf> {
    if let Some(given) = &config.restic {
        return Ok(given.clone());
    }
    let folder = PROGRAM.parent().context("a program has a folder")?;
    let Some(content) = EMBEDDED else {
        let beside = folder.join("restic");
        return Ok(if beside.is_file() { beside } else { "restic".into() });
    };
    unpack(content, &config.state).or_else(|problem| {
        warn(format!("respaldo: {problem:#}. Trying {} instead", folder.display()));
        unpack(content, folder)
    })
}

/// Writes the program, unless it is already there, and sees whether it may run: some folders do not allow it.
fn unpack(content: &[u8], folder: &Path) -> Result<PathBuf> {
    let path = folder.join("respaldo-restic");
    if std::fs::read(&path).ok().as_deref() != Some(content) {
        write(&path, content, 0o700)?;
    }
    let started = std::process::Command::new(&path).arg("version").stdin(Stdio::null()).output();
    let output = started.with_context(|| format!("no program can run in {}", folder.display()))?;
    ensure!(output.status.success(), "{} does not work: {}", path.display(), output.status);
    Ok(path)
}

pub fn command(config: &Config, app: &App, socket: &Socket, name: &str) -> Result<Command> {
    let temporary = config.state.join("tmp");
    private_dir(&temporary)?;
    let mut command = Command::new(program(config)?);
    command
        // The agent watches the connection itself, and for longer than the 5 minutes restic allows.
        .args(["--stuck-request-timeout", "1h"])
        .env("RESTIC_REPOSITORY", socket.repository(name))
        // A file, because other users can see the command line of a process.
        .env("RESTIC_PASSWORD_FILE", &app.password_file)
        .env("RESTIC_CACHE_DIR", config.state.join("cache"))
        .env("RESTIC_PROGRESS_FPS", "0.2")
        .env("TMPDIR", temporary)
        .env_remove("RESTIC_PASSWORD")
        .env_remove("RESTIC_PASSWORD_COMMAND")
        .env_remove("RESTIC_REPOSITORY_FILE")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    // If this program is killed, restic must not go on alone.
    #[cfg(target_os = "linux")]
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            Ok(())
        });
    }
    Ok(command)
}

pub fn spawn(command: &mut Command) -> Result<Child> {
    let program = command.as_std().get_program().to_owned();
    command.stderr(Stdio::piped()).spawn().with_context(|| format!("cannot run {}", program.display()))
}

/// The user pressed Ctrl+C, or the system asks this program to end.
pub struct Stop(Signal, Signal);

static STOPPED: AtomicBool = AtomicBool::new(false);

/// True when a backup did not fail by itself.
pub fn was_stopped() -> bool {
    STOPPED.load(Ordering::Relaxed)
}

impl Stop {
    pub fn listen() -> Result<Self> {
        Ok(Self(signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?))
    }

    pub async fn requested(&mut self) {
        tokio::select! { _ = self.0.recv() => {}, _ = self.1.recv() => {} }
        STOPPED.store(true, Ordering::Relaxed);
    }
}

/// Gives up what it does as soon as somebody asks for that.
pub async fn until_stopped<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    let mut stop = Stop::listen()?;
    tokio::select! {
        biased; // the next step must not begin after the request
        () = stop.requested() => bail!("stopped"),
        result = work => result,
    }
}

/// Waits for restic, and shows its problems. A request to stop is passed on, so that restic can leave things tidy.
pub async fn wait(child: &mut Child, stop: &mut Stop) -> Result<ExitStatus> {
    let mut problems = BufReader::new(child.stderr.take().context("restic was not started with `spawn`")?).split(b'\n');
    let mut show = pin!(async {
        while let Ok(Some(line)) = problems.next_segment().await {
            warn(String::from_utf8_lossy(&line));
        }
    });
    let mut shown = false;
    loop {
        tokio::select! {
            () = &mut show, if !shown => shown = true,
            status = child.wait() => {
                if !shown {
                    // Not for ever, because a program that restic started can still hold on to it.
                    let _ = timeout(Duration::from_secs(1), show).await;
                }
                return Ok(status?);
            }
            () = stop.requested() => {
                if let Some(id) = child.id() {
                    unsafe { libc::kill(id as libc::pid_t, libc::SIGINT) };
                }
            }
        }
    }
}

/// Runs a command that only reads, and returns what it says.
pub async fn read(command: &mut Command) -> Result<String> {
    let output = until_stopped(async { Ok(command.output().await?) }).await?;
    ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr).trim());
    Ok(String::from_utf8(output.stdout)?)
}

/// A process that a test starts holds on to the files that other tests are writing, and until it runs, the system
/// refuses to start a program that somebody writes.
#[cfg(test)]
pub static STARTING: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_that_was_changed_or_cannot_run_is_not_used() {
        let _alone = STARTING.lock().unwrap();
        let folder = std::env::temp_dir().join(format!("respaldo-unpack-{}", std::process::id()));
        private_dir(&folder).unwrap();
        let path = unpack(b"#!/bin/sh\nexit 0\n", &folder).unwrap();
        std::fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
        unpack(b"#!/bin/sh\nexit 0\n", &folder).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"#!/bin/sh\nexit 0\n");
        assert!(unpack(b"#!/bin/sh\nexit 1\n", &folder).unwrap_err().to_string().contains("does not work"));
        assert!(unpack(b"#!/missing\n", &folder).unwrap_err().to_string().contains("no program can run"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_full_disk_changes_how_restic_runs() {
        assert_eq!(Space::from_free(512 * MB), Some(Space::Plenty));
        assert_eq!(Space::from_free(512 * MB - 1), Some(Space::Tight));
        assert_eq!(Space::from_free(70 * MB), Some(Space::Tight));
        assert_eq!(Space::from_free(70 * MB - 1), None);
    }
}
