//! The configuration of a machine, and the files that hold its secrets.

use crate::{database::Database, ignore, schedule::Clock};
use anyhow::{Context, Result, ensure};
use ed25519_dalek::SigningKey;
use rand_core::OsRng;
use reqwest::Url;
use respaldo_protocol::valid_name;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// The name of the part of a backup that holds the `paths`. The other parts are databases.
pub const FILES: &str = "files";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    server: String,
    machine: String,
    /// The restic program. By default the one next to `respaldo`, or else the one in PATH.
    restic: Option<PathBuf>,
    /// Locks, sockets, cache and temporary files.
    state_dir: Option<PathBuf>,
    #[serde(default)]
    apps: BTreeMap<String, App>,
    /// The public keys of other machines, and the earlier ones of this machine, to restore what they backed up.
    #[serde(default)]
    trust: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    #[serde(default)]
    pub paths: Vec<PathBuf>,
    #[serde(default)]
    pub databases: BTreeMap<String, Database>,
    #[serde(default)]
    pub exclude: Vec<String>,
    /// When `respaldo tick` makes a backup by itself.
    #[serde(default)]
    pub at: Vec<Clock>,
    /// Encrypts the backups. Without it they cannot be read, so keep a copy somewhere else.
    pub password_file: PathBuf,
}

pub struct Config {
    pub server: String,
    pub machine: String,
    pub key: SigningKey,
    pub restic: PathBuf,
    pub state: PathBuf,
    pub apps: BTreeMap<String, App>,
    trust: BTreeMap<String, Vec<String>>,
}

impl App {
    /// Patterns for everything that is left out.
    pub fn excludes(&self) -> Result<Vec<String>> {
        let mut excludes = self.exclude.clone();
        for path in &self.paths {
            excludes.extend(ignore::patterns(path)?);
        }
        // Last, because the last pattern wins.
        excludes.extend(self.databases.values().flat_map(Database::excludes));
        Ok(excludes)
    }
}

impl Config {
    /// Also checks its secrets. Not earlier, so that a mistake in one app does not stop the others.
    pub fn app(&self, name: &str) -> Result<&App> {
        let app = self.apps.get(name).with_context(|| {
            let known: Vec<&str> = self.apps.keys().map(String::as_str).collect();
            format!("there is no app {name:?} in the configuration (known: {})", known.join(", "))
        })?;
        check_private(&app.password_file)?;
        app.databases.values().filter_map(Database::secret).try_for_each(|file| check_private(file))?;
        Ok(app)
    }

    /// The public keys of a machine, now and earlier. They come from here and never from the server, which
    /// could give any key.
    pub fn public(&self, machine: &str) -> Vec<String> {
        let own = (machine == self.machine).then(|| hex::encode(self.key.verifying_key().to_bytes()));
        own.into_iter().chain(self.trust.get(machine).into_iter().flatten().cloned()).collect()
    }
}

fn home() -> Result<PathBuf> {
    std::env::home_dir().filter(|h| h.is_absolute()).context("the home folder is unknown")
}

pub fn path(given: Option<PathBuf>) -> Result<PathBuf> {
    given.map_or_else(|| Ok(home()?.join(".config/respaldo/config.toml")), |p| Ok(std::path::absolute(p)?))
}

pub fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .with_context(|| format!("cannot create {}", path.display()))
}

/// On shared hosting other people have accounts on the same machine.
fn check_private(path: &Path) -> Result<()> {
    let meta = fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    let me = unsafe { libc::geteuid() };
    ensure!(meta.uid() == me, "{} belongs to another user", path.display());
    ensure!(
        meta.mode() & 0o077 == 0,
        "{} can be read by other users. Fix it with: chmod 600 '{}'",
        path.display(),
        path.display()
    );
    Ok(())
}

fn key_path(config: &Path) -> PathBuf {
    config.with_file_name("machine.key")
}

pub fn keygen(config: &Path) -> Result<String> {
    let path = key_path(config);
    private_dir(path.parent().context("bad configuration path")?)?;
    let key = SigningKey::generate(&mut OsRng);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .with_context(|| format!("cannot create {}", path.display()))?
        .write_all(hex::encode(key.to_bytes()).as_bytes())?;
    Ok(hex::encode(key.verifying_key().to_bytes()))
}

/// Plain HTTP is only fine when the traffic never leaves the machine.
fn server_address(text: &str) -> Result<String> {
    let url = Url::parse(text).with_context(|| format!("{text:?} is not an address"))?;
    let here = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
    ensure!(url.scheme() == "https" || url.scheme() == "http" && here, "the server address has to start with https://");
    let origin = url.origin().ascii_serialization();
    ensure!(
        url.as_str() == format!("{origin}/"),
        "the server address is only a host, such as https://backup.example.com"
    );
    Ok(origin)
}

pub fn load(path: &Path) -> Result<Config> {
    let text = fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let file: File = toml::from_str(&text).with_context(|| format!("cannot parse {}", path.display()))?;
    let server = server_address(&file.server)?;
    ensure!(valid_name(&file.machine), "{:?} is not a valid machine name: use a-z, 0-9 and dashes", file.machine);
    let folder = path.parent().context("bad configuration path")?;
    let mut apps = file.apps;
    for (name, app) in &mut apps {
        ensure!(valid_name(name), "{name:?} is not a valid app name: use a-z, 0-9 and dashes");
        ensure!(!app.paths.is_empty() || !app.databases.is_empty(), "{name}: there are no `paths` and no databases");
        for path in &app.paths {
            ensure!(path.is_absolute(), "{name}: {} has to be a full path", path.display());
        }
        for (database, settings) in &mut app.databases {
            let free = database != FILES && valid_name(database);
            ensure!(free, "{name}: {database:?} is not a valid name for a database: use a-z, 0-9 and dashes");
            if let Some(file) = settings.secret_mut() {
                *file = folder.join(&*file);
            }
            if let Database::Sqlite { path } = settings {
                ensure!(path.is_absolute(), "{name}: {} has to be a full path", path.display());
            }
        }
        app.password_file = folder.join(&app.password_file);
    }
    let key = key_path(path);
    check_private(&key)?;
    let bytes: Option<[u8; 32]> = hex::decode(fs::read_to_string(&key)?.trim()).ok().and_then(|b| b.try_into().ok());
    let state = match file.state_dir {
        Some(dir) => folder.join(dir),
        None => home()?.join(".local/state/respaldo"),
    };
    private_dir(&state)?;
    check_private(&state)?;
    Ok(Config {
        server,
        machine: file.machine,
        key: SigningKey::from_bytes(&bytes.with_context(|| format!("{} is damaged", key.display()))?),
        restic: file.restic.map_or_else(find_restic, |r| folder.join(r)),
        state,
        apps,
        trust: file.trust,
    })
}

fn find_restic() -> PathBuf {
    let beside = std::env::current_exe().ok().map(|me| me.with_file_name("restic"));
    beside.filter(|p| p.is_file()).unwrap_or_else(|| "restic".into())
}

#[cfg(test)]
mod tests {
    use super::server_address;

    #[test]
    fn only_https_leaves_the_machine() {
        for (given, used) in [
            ("https://backup.example.com", "https://backup.example.com"),
            ("https://backup.example.com/", "https://backup.example.com"),
            ("https://1.2.3.4:8443", "https://1.2.3.4:8443"),
            ("http://127.0.0.1:8900", "http://127.0.0.1:8900"),
            ("http://localhost", "http://localhost"),
            ("http://[::1]", "http://[::1]"),
            ("http://[::1]:80", "http://[::1]"),
        ] {
            assert_eq!(server_address(given).unwrap(), used);
        }
        for bad in [
            "http://backup.example.com",
            "http://127.0.0.1.evil.com",
            "http://localhost@evil.com",
            "http://evil.com/:127.0.0.1",
            "ftp://x",
            "x",
            "https://",
            "https://a/b",
            "https://user@a",
            "https://a?b",
            "https://a#b",
        ] {
            assert!(server_address(bad).is_err(), "{bad}");
        }
    }
}
