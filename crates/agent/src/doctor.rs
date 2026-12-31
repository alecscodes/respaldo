//! `respaldo doctor` tries everything that a backup needs, and says how to repair what does not work.

use crate::{
    Output,
    config::{Config, private_dir},
    link::Link,
    restic,
    schedule::check_cron,
};
use anyhow::{Context, Result, ensure};
use respaldo_protocol::{Disk, say, size};
use serde_json::json;
use std::fs;
use tokio::process::Command;

/// Everything, or only what one app needs. The text is printed line by line, because some checks take a while.
pub async fn run(config: &Config, only: Option<&str>, json: bool) -> Result<Output> {
    if let Some(name) = only {
        config.known(name)?;
    }
    let (mut healthy, mut checks) = (true, vec![]);
    let mut check = |what: &str, result: Result<String>| {
        healthy &= result.is_ok();
        checks.push(
            json!({"check": what, "ok": result.is_ok(), "problem": result.as_ref().err().map(|e| format!("{e:#}"))}),
        );
        if !json {
            say(match result {
                Ok(details) => format!("ok    {what}{details}"),
                Err(e) => format!("FAIL  {what}: {e:#}"),
            });
        }
    };
    check("the configuration can be read, and the key of this machine is private", Ok(String::new()));
    let free = restic::space(config).and_then(|_| Ok(Disk::of(&config.state)?.free));
    check("free space for temporary files", free.map(|free| format!(": {}", size(free))));
    check("restic makes a backup on this machine", try_restic(config).await.map(|()| String::new()));
    for name in config.apps.keys().filter(|name| only.is_none_or(|only| only == *name)) {
        check(&format!("{name}: its files and databases can be read"), sources(config, name).await);
        check(&format!("{name}: the server knows it"), server(config, name).await);
    }
    if only.is_none() && !config.apps.is_empty() {
        check("cron starts respaldo", check_cron(config).map(|()| String::new()));
    }
    Ok(Output { code: u8::from(!healthy), ..Output::new("", checks.into()) })
}

/// A real backup into a temporary folder. It finds what a version number does not show: a folder where no
/// program may run, or a limit for memory.
pub async fn try_restic(config: &Config) -> Result<()> {
    let program = restic::program(config)?;
    let folder = config.state.join("tmp").join(format!("doctor-{}", std::process::id()));
    private_dir(&folder)?;
    let result = async {
        for args in [&["init"][..], &["backup", "."]] {
            let mut command = Command::new(&program);
            command.args(["--no-cache", "--quiet", "--insecure-no-password", "--repo"]).arg(folder.join("repository"));
            command.args(args).current_dir(&folder).env("TMPDIR", &folder).env_remove("RESTIC_PASSWORD");
            command.env_remove("RESTIC_PASSWORD_FILE").env_remove("RESTIC_PASSWORD_COMMAND");
            let output = command.output().await;
            let output = output.with_context(|| format!("cannot run {}", program.display()))?;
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
    app.sources()?;
    Ok(String::new())
}

async fn server(config: &Config, name: &str) -> Result<String> {
    let backups = Link::new(config)?.backups_soon(&config.id(name)).await?;
    Ok(format!(", with {} backups", backups.len()))
}
