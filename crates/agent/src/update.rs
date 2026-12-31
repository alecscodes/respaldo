//! Replaces this program with the one that the server offers, if the release key signed it. A new version is on
//! trial until its first backup is good. If that one fails, the old version comes back and makes it.
//! Nothing that goes wrong here may stop a backup.

use crate::{
    Output,
    backup::lock,
    config::{Config, PROGRAM},
    link::Link,
    restic::{LEAST_SPACE, was_stopped},
    schedule::{self, log, now, read, write},
};
use anyhow::{Context, Result, bail, ensure};
use ed25519_dalek::{Signature, VerifyingKey};
use respaldo_protocol::{Disk, sha256_hex, warn};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    cmp::Ordering,
    collections::BTreeMap,
    fs::{self, OpenOptions},
    os::unix::{fs::OpenOptionsExt, process::CommandExt},
    path::PathBuf,
    time::Duration,
};
use tokio::{process::Command, time::timeout};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The public half of the key that signs releases, in hex.
const RELEASE_KEY: Option<&str> = option_env!("RESPALDO_RELEASE_KEY");
const DAY: u64 = 24 * 60 * 60;
/// For the whole download: a backup may be waiting.
const PATIENCE: Duration = Duration::from_secs(30 * 60);
/// Set for the program that an update starts, so that it does not look for updates again.
const UPDATED: &str = "RESPALDO_UPDATED";

#[derive(Deserialize)]
struct Manifest {
    version: String,
    /// Such as `linux-x86_64`.
    files: BTreeMap<String, Offer>,
}

#[derive(Deserialize)]
struct Offer {
    sha256: String,
    size: u64,
}

/// Every version reads what another one wrote, so fields may only be added.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// When `tick` last asked the server, in seconds since 1970.
    checked: u64,
    /// The version that has not made a good backup yet.
    trial: Option<String>,
    /// `tick` started with that version, and has not come to its end.
    ticking: bool,
    /// Versions that did not work, once for each time. The first time it can also have been the machine.
    refused: Vec<String>,
}

impl State {
    fn path(config: &Config) -> PathBuf {
        config.state.join("respaldo.update")
    }

    fn load(config: &Config) -> Self {
        read(&Self::path(config)).unwrap_or_default()
    }

    fn save(&self, config: &Config) {
        write(&Self::path(config), self);
    }

    fn is_on_trial(&self) -> bool {
        self.trial.as_ref().is_some_and(|trial| compare(trial, VERSION).is_ok_and(Ordering::is_eq))
    }
}

/// `respaldo update`
pub async fn run(config: &Config) -> Result<Output> {
    let _lock = schedule::lock(config)?.context("backups are being made now. Try again later")?;
    let version = install(config, &[]).await?;
    let text = match &version {
        None => format!("{VERSION} is the newest version"),
        Some(version) => format!("Updated from {VERSION} to {version}"),
    };
    Ok(Output::new(text, json!({"version": version.as_deref().unwrap_or(VERSION), "updated": version.is_some()})))
}

/// Cron holds the lock. Once a day, before any backup starts.
pub async fn begin_tick(config: &Config) {
    let mut state = State::load(config);
    if state.is_on_trial() {
        if state.ticking {
            return go_back(config, "it stopped in the middle of its work");
        }
        state.ticking = true;
        return state.save(config);
    }
    if RELEASE_KEY.is_none() || std::env::var_os(UPDATED).is_some() || now().abs_diff(state.checked) < DAY {
        return;
    }
    state.checked = now();
    state.save(config);
    match install(config, &state.refused).await {
        Ok(None) => {}
        Ok(Some(version)) => {
            note(config, &format!("updated from {VERSION} to {version}"));
            restart(config);
        }
        Err(e) => note(config, &format!("no update: {e:#}")),
    }
}

/// Only when no backup crashed. One that failed in an orderly way has gone through `judge`.
pub fn end_tick(config: &Config) {
    let state = State::load(config);
    if state.is_on_trial() {
        State { ticking: false, ..state }.save(config);
    }
}

/// The result of a backup of an app. After a bad one the old version does it again, with the same arguments.
pub fn judge(config: &Config, app: &str, result: &Result<Output>) {
    let state = State::load(config);
    // One that also failed before the update, or that somebody stopped, says nothing about this version.
    if !state.is_on_trial() || was_stopped() || schedule::State::load(config, app).failures(true) > 0 {
        return;
    }
    match result {
        Ok(_) => State { trial: None, ticking: false, ..state }.save(config),
        Err(e) => go_back(config, &format!("its first backup failed: {e:#}")),
    }
}

/// Returns only if that is not possible.
fn go_back(config: &Config, why: &str) {
    let mut state = State::load(config);
    state.refused.extend(state.trial.take());
    state.ticking = false;
    state.save(config);
    match fs::rename(old_program(), &*PROGRAM) {
        Ok(()) => {
            note(config, &format!("back from {VERSION} to the version before: {why}"));
            restart(config);
        }
        Err(e) => note(config, &format!("cannot go back from {VERSION} to the version before: {e}")),
    }
}

/// Runs the program that is there now, with the same arguments, in the place of this one.
fn restart(config: &Config) {
    let mut program = std::process::Command::new(&*PROGRAM);
    let problem = program.args(std::env::args_os().skip(1)).env(UPDATED, VERSION).exec();
    note(config, &format!("cannot start {}: {problem}", PROGRAM.display()));
}

fn note(config: &Config, text: &str) {
    if let Err(e) = log(config, text) {
        warn(format!("respaldo: {text}, and {e:#}"));
    }
}

fn old_program() -> PathBuf {
    PROGRAM.with_added_extension("old")
}

/// Returns the new version, or nothing if there is none.
async fn install(config: &Config, refused: &[String]) -> Result<Option<String>> {
    let key = RELEASE_KEY.context("this build does not update itself, because it was made without a release key")?;
    let new = PROGRAM.with_added_extension("new");
    let installed = timeout(PATIENCE, replace(config, key, refused, &new)).await;
    let _ = fs::remove_file(&new); // only there if something went wrong
    installed.context("the download takes too long")?
}

async fn replace(config: &Config, key: &str, refused: &[String], new: &PathBuf) -> Result<Option<String>> {
    let (link, mut manifest, mut signature) = (Link::new(config)?, vec![], vec![]);
    link.download("manifest.json", 1 << 16, &mut manifest).await?;
    link.download("manifest.sig", 64, &mut signature).await?;
    let Manifest { version, files } = check(key, &manifest, &signature)?;
    match compare(&version, VERSION)? {
        Ordering::Less => bail!("the server offers {version}, which is older than {VERSION}"),
        Ordering::Greater if refused.iter().filter(|refused| **refused == version).count() < 2 => {}
        _ => return Ok(None),
    }
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let offer = files.get(&platform).with_context(|| format!("there is no {version} for {platform}"))?;
    let folder = PROGRAM.parent().context("a program has a folder")?;
    // Also room for the restic in it, and for the next backup.
    ensure!(Disk::of(folder)?.free > 2 * offer.size + LEAST_SPACE, "there is not enough space for {version}");
    let mut options = OpenOptions::new();
    let mut file = options.write(true).create(true).truncate(true).mode(0o755).open(new).with_context(|| {
        format!("cannot write into {}. Whoever installed the program there has to update it", folder.display())
    })?;
    link.download(&format!("{version}/respaldo-{platform}"), offer.size, &mut file).await?;
    file.sync_all()?;
    drop(file); // a program cannot start while it is open for writing
    ensure!(sha256_hex(&fs::read(new)?) == offer.sha256, "the download of {version} is damaged");
    let mut test = Command::new(new);
    let output = test.arg("--config").arg(&config.path).arg("self-test").kill_on_drop(true).output().await;
    let output = output.with_context(|| format!("{version} does not start"))?;
    let problem = String::from_utf8_lossy(&output.stderr);
    ensure!(output.status.success(), "{version} does not work here: {} {}", output.status, problem.trim());

    for app in config.apps.keys() {
        lock(config, app)?; // somebody may be making a backup by hand
    }
    State { trial: Some(version.clone()), ticking: false, ..State::load(config) }.save(config);
    ensure!(State::load(config).trial.as_ref() == Some(&version), "without its state there is no way back");
    let old = old_program();
    let _ = fs::remove_file(&old);
    fs::hard_link(&*PROGRAM, &old).context("cannot keep the old version")?;
    fs::rename(new, &*PROGRAM)?;
    Ok(Some(version))
}

/// The signature covers the file as it is, byte for byte, so that `openssl` can check it too.
fn check(key: &str, manifest: &[u8], signature: &[u8]) -> Result<Manifest> {
    let key: Option<[u8; 32]> = hex::decode(key).ok().and_then(|key| key.try_into().ok());
    let key = VerifyingKey::from_bytes(&key.context("the release key of this build is damaged")?)?;
    let signature = Signature::from_slice(signature).context("the signature of the release is damaged")?;
    key.verify_strict(manifest, &signature).context("the release key did not sign what the server offers")?;
    serde_json::from_slice(manifest).context("the list of releases is damaged")
}

fn compare(version: &str, other: &str) -> Result<Ordering> {
    let numbers = |text: &str| -> Option<[u32; 3]> {
        let numbers: Option<Vec<u32>> = text.split('.').map(|number| number.parse().ok()).collect();
        numbers?.try_into().ok()
    };
    let numbers = |text| numbers(text).with_context(|| format!("{text:?} is not a version"));
    Ok(numbers(version)?.cmp(&numbers(other)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn versions_are_compared_as_numbers() {
        for (one, other, order) in [
            ("0.0.2", "0.0.1", Ordering::Greater),
            ("0.10.0", "0.9.9", Ordering::Greater),
            ("1.2.3", "1.2.3", Ordering::Equal),
            ("1.9.9", "2.0.0", Ordering::Less),
        ] {
            assert_eq!(compare(one, other).unwrap(), order, "{one} {other}");
        }
        for bad in ["", "1.2", "1.2.3.4", "1.2.x", "1.2.3-beta", "v1.2.3", "1.2.-3", "../1.2.3"] {
            assert!(compare(bad, "0.0.1").is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_what_the_release_key_signed_counts() {
        let (release, other) = (SigningKey::from_bytes(&[1; 32]), SigningKey::from_bytes(&[2; 32]));
        let key = respaldo_protocol::public(&release);
        let manifest = br#"{"version":"1.2.3","files":{"linux-x86_64":{"sha256":"ab","size":7}},"later":1}"#;
        let good = release.sign(manifest).to_bytes();
        assert_eq!(check(&key, manifest, &good).unwrap().files["linux-x86_64"].size, 7);
        let mut changed = manifest.to_vec();
        changed[12] = b'9';
        for (manifest, signature) in [
            (&manifest[..], &other.sign(manifest).to_bytes()[..]),
            (&changed, &good),
            (manifest, &good[..63]),
            (manifest, b""),
        ] {
            assert!(check(&key, manifest, signature).is_err());
        }
        assert!(check("00", manifest, &good).is_err());
    }
}
