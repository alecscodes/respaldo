//! Runs restic, and keeps its appetite for disk space in check.

use crate::{
    config::{App, Config, private_dir},
    link::Socket,
};
use anyhow::{Context, Result, ensure};
use std::{
    ffi::CString,
    os::unix::ffi::OsStrExt,
    path::Path,
    process::{ExitStatus, Stdio},
};
use tokio::{
    process::{Child, Command},
    signal::unix::{Signal, SignalKind, signal},
};

const MB: u64 = 1 << 20;

/// Measured: restic needs about 120 MB of temporary space with its defaults, and 52 MB when frugal.
#[derive(Debug, PartialEq)]
pub enum Space {
    Plenty,
    Tight,
}

impl Space {
    fn from_free(bytes: u64) -> Option<Self> {
        match bytes / MB {
            512.. => Some(Self::Plenty),
            70.. => Some(Self::Tight),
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

fn free_bytes(path: &Path) -> Result<u64> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    ensure!(unsafe { libc::statvfs(path.as_ptr(), &mut stat) } == 0, std::io::Error::last_os_error());
    #[allow(clippy::unnecessary_cast)] // the types differ between systems
    Ok(stat.f_bavail as u64 * stat.f_frsize as u64)
}

pub fn space(config: &Config) -> Result<Space> {
    let free = free_bytes(&config.state)?;
    Space::from_free(free).with_context(|| {
        let folder = config.state.display();
        format!(
            "only {} MB are free where {folder} is, and a backup needs at least 70 MB of temporary space",
            free / MB
        )
    })
}

pub fn command(config: &Config, app: &App, socket: &Socket, name: &str) -> Result<Command> {
    let temporary = config.state.join("tmp");
    private_dir(&temporary)?;
    let mut command = Command::new(&config.restic);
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
    command.spawn().with_context(|| format!("cannot run {}", program.display()))
}

/// The user pressed Ctrl+C, or the system asks this program to end.
pub struct Stop(Signal, Signal);

impl Stop {
    pub fn listen() -> Result<Self> {
        Ok(Self(signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?))
    }

    pub async fn requested(&mut self) {
        tokio::select! { _ = self.0.recv() => {}, _ = self.1.recv() => {} }
    }
}

/// Waits for restic. A request to stop is passed on, so that restic can leave things tidy.
pub async fn wait(child: &mut Child, stop: &mut Stop) -> Result<ExitStatus> {
    loop {
        tokio::select! {
            status = child.wait() => return Ok(status?),
            () = stop.requested() => {
                if let Some(id) = child.id() {
                    unsafe { libc::kill(id as libc::pid_t, libc::SIGINT) };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_disk_changes_how_restic_runs() {
        assert_eq!(Space::from_free(512 * MB), Some(Space::Plenty));
        assert_eq!(Space::from_free(512 * MB - 1), Some(Space::Tight));
        assert_eq!(Space::from_free(70 * MB), Some(Space::Tight));
        assert_eq!(Space::from_free(70 * MB - 1), None);
    }
}
