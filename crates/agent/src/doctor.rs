//! `respaldo doctor` tries everything that a backup needs, and says how to repair what does not work.

use crate::{
    config::{Config, private_dir},
    link::Link,
    restic,
    schedule::{cron_line, last_tick},
};
use anyhow::{Context, Result, bail, ensure};
use respaldo_protocol::{Disk, size};
use std::{fs, path::Path, process::ExitCode, time::Duration};
use tokio::process::Command;

pub async fn run(config: &Config, path: &Path) -> Result<ExitCode> {
    let mut healthy = true;
    let mut check = |what: &str, result: Result<String>| {
        healthy &= result.is_ok();
        match result {
            Ok(details) => println!("ok    {what}{details}"),
            Err(e) => println!("FAIL  {what}: {e:#}"),
        }
    };
    check("the configuration can be read, and the key of this machine is private", Ok(String::new()));
    let free = restic::space(config).and_then(|_| Ok(Disk::of(&config.state)?.free));
    check("free space for temporary files", free.map(|free| format!(": {}", size(free))));
    check("restic makes a backup on this machine", try_restic(config).await.map(|()| String::new()));
    for name in config.apps.keys() {
        check(&format!("{name}: its files and databases can be read"), sources(config, name).await);
        check(&format!("{name}: the server knows it"), server(config, name).await);
    }
    if config.apps.values().any(|app| !app.at.is_empty()) {
        let recent = last_tick(config).is_some_and(|passed| passed < Duration::from_secs(15 * 60));
        let cron = if recent {
            Ok(String::new())
        } else {
            cron_line(config, path).and_then(|line| {
                bail!("it did not in the last 15 minutes. Run `crontab -e` and add this line:\n{line}")
            })
        };
        check("cron starts the backups", cron);
    }
    Ok(if healthy { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// A real backup into a temporary folder. It finds what a version number does not show: a folder where no
/// program may run, or a limit for memory.
async fn try_restic(config: &Config) -> Result<()> {
    let folder = config.state.join("tmp").join(format!("doctor-{}", std::process::id()));
    private_dir(&folder)?;
    let result = async {
        for args in [&["init"][..], &["backup", "."]] {
            let mut command = Command::new(&config.restic);
            command.args(["--no-cache", "--quiet", "--insecure-no-password", "--repo"]).arg(folder.join("repository"));
            command.args(args).current_dir(&folder).env("TMPDIR", &folder).env_remove("RESTIC_PASSWORD");
            command.env_remove("RESTIC_PASSWORD_FILE").env_remove("RESTIC_PASSWORD_COMMAND");
            let output = command.output().await;
            let output = output.with_context(|| format!("cannot run {}", config.restic.display()))?;
            ensure!(output.status.success(), "{} {}", output.status, String::from_utf8_lossy(&output.stderr).trim());
        }
        Ok(())
    };
    let result = result.await;
    let _ = fs::remove_dir_all(&folder);
    result
}

async fn sources(config: &Config, name: &str) -> Result<String> {
    let app = config.app(name)?;
    for path in &app.paths {
        let readable = if path.is_dir() { fs::read_dir(path).map(drop) } else { fs::File::open(path).map(drop) };
        readable.with_context(|| format!("cannot read {}", path.display()))?;
    }
    for (name, database) in &app.databases {
        database.check().await.with_context(|| format!("the database {name}"))?;
    }
    app.excludes()?;
    Ok(String::new())
}

async fn server(config: &Config, name: &str) -> Result<String> {
    let backups = Link::new(config)?.backups_soon(name).await?;
    Ok(format!(", with {} backups", backups.len()))
}
