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
    signal::unix::{SignalKind, signal},
};

const MB: u64 = 1 << 20;

/// Measured: restic needs about 120 MB of temporary space with its defaults, and 52 MB when frugal.
#[derive(Debug, PartialEq)]
pub enum Space {
    Plenty,
    Tight,
    TooLittle,
}

impl Space {
    fn from_free(bytes: u64) -> Self {
        match bytes {
            b if b >= 512 * MB => Self::Plenty,
            b if b >= 70 * MB => Self::Tight,
            _ => Self::TooLittle,
        }
    }

    /// Options for a disk that is almost full: one file at a time, and no cache.
    pub fn options(&self) -> &'static [&'static str] {
        match self {
            Self::Plenty => &[],
            _ => &["--no-cache", "--option", "rest.connections=1"],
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
    let space = Space::from_free(free);
    ensure!(
        space != Space::TooLittle,
        "only {} MB are free where {} is, and a backup needs at least 70 MB of temporary space",
        free / MB,
        config.state.display()
    );
    Ok(space)
}

pub fn command(config: &Config, app: &App, socket: &Socket, name: &str) -> Result<Command> {
    let temporary = config.state.join("tmp");
    private_dir(&temporary)?;
    let mut command = Command::new(&config.restic);
    command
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

/// Waits for restic and passes on a request to stop, so that it can leave things tidy.
pub async fn wait(child: &mut Child) -> Result<ExitStatus> {
    let (mut term, mut int) = (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?);
    loop {
        tokio::select! {
            status = child.wait() => return Ok(status?),
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
        if let Some(id) = child.id() {
            unsafe { libc::kill(id as libc::pid_t, libc::SIGINT) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_disk_changes_how_restic_runs() {
        assert_eq!(Space::from_free(512 * MB), Space::Plenty);
        assert_eq!(Space::from_free(512 * MB - 1), Space::Tight);
        assert_eq!(Space::from_free(70 * MB), Space::Tight);
        assert_eq!(Space::from_free(70 * MB - 1), Space::TooLittle);
    }
}
