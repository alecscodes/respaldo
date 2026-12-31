//! The configuration of a machine, and the files that hold its secrets.

use crate::{database::Database, ignore, schedule};
use anyhow::{Context, Result, ensure};
use ed25519_dalek::SigningKey;
use rand_core::OsRng;
use reqwest::Url;
use respaldo_protocol::{Clock, Plan, Schedule, account, public, valid_id, valid_name};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// The name of the part of a backup that holds the `paths`. The other parts are databases.
pub const FILES: &str = "files";

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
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

/// Who this machine is, in a file of its own that only `respaldo` writes.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub server: String,
    /// The public key of the server.
    pub server_key: String,
    /// With its account, such as `alex.web-1`.
    pub machine: String,
    /// The public keys of the machines that use the same apps, now and earlier.
    #[serde(default)]
    pub trust: BTreeMap<String, Vec<String>>,
}

impl Identity {
    fn path(config: &Path) -> PathBuf {
        config.with_file_name("link.toml")
    }

    /// Nothing when this machine was never linked.
    pub fn load(config: &Path) -> Result<Option<Self>> {
        let path = Self::path(config);
        match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).map(Some).with_context(|| format!("cannot parse {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    pub fn save(&self, config: &Path) -> Result<()> {
        write_private(&Self::path(config), &toml::to_string(self)?)
    }

    pub fn trust(&mut self, machine: &str, key: &str) {
        let keys = self.trust.entry(machine.into()).or_default();
        if !keys.iter().any(|known| known == key) {
            keys.push(key.into());
        }
    }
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
    /// When `respaldo tick` makes a backup by itself. Without it, the panel decides.
    #[serde(default)]
    pub at: Vec<Clock>,
    /// Opens the backups. `respaldo init` gets it from the server.
    #[serde(skip)]
    pub password_file: PathBuf,
    /// The times are in the configuration and not in the panel.
    #[serde(skip)]
    pub local: bool,
    /// The owner asked in the panel for a backup now.
    #[serde(skip)]
    pub now: bool,
}

pub struct Config {
    pub server: String,
    pub server_key: String,
    pub machine: String,
    pub key: SigningKey,
    pub restic: PathBuf,
    pub state: PathBuf,
    pub apps: BTreeMap<String, App>,
    /// Where it was read from.
    pub path: PathBuf,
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
    pub fn known(&self, name: &str) -> Result<&App> {
        self.apps.get(name).with_context(|| {
            let known: Vec<&str> = self.apps.keys().map(String::as_str).collect();
            format!("there is no app {name:?} in {} (known: {})", self.path.display(), known.join(", "))
        })
    }

    /// Also checks its secrets. Not earlier, so that a mistake in one app does not stop the others.
    pub fn app(&self, name: &str) -> Result<&App> {
        let app = self.known(name)?;
        ensure!(app.password_file.exists(), "{name} is not set up yet. Run: respaldo init {name}");
        check_private(&app.password_file)?;
        app.databases.values().filter_map(Database::secret).try_for_each(|file| check_private(file))?;
        Ok(app)
    }

    /// The name of an app on the server, where other accounts may have one with the same name.
    pub fn id(&self, app: &str) -> String {
        account(&self.machine).map_or_else(|| app.into(), |account| format!("{account}.{app}"))
    }

    /// Takes over what the panel says, where this configuration says nothing.
    pub fn follow(&mut self, plan: &Plan) {
        let ids: Vec<String> = self.apps.keys().map(|app| self.id(app)).collect();
        for (app, id) in self.apps.values_mut().zip(ids) {
            let Schedule { at, now } = plan.apps.get(&id).cloned().unwrap_or_default();
            app.now = now;
            if !app.local {
                app.at = at;
            }
        }
    }

    /// The public keys of a machine, now and earlier. They were written down when this machine was linked and
    /// when it got the app. A server that somebody breaks into later cannot give another key.
    pub fn public(&self, machine: &str) -> Vec<String> {
        let own = (machine == self.machine).then(|| public(&self.key));
        own.into_iter().chain(self.trust.get(machine).into_iter().flatten().cloned()).collect()
    }
}

fn home() -> Result<PathBuf> {
    std::env::home_dir().filter(|h| h.is_absolute()).context("the home folder is unknown")
}

pub fn find(given: Option<PathBuf>) -> Result<PathBuf> {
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

pub fn key_path(config: &Path) -> PathBuf {
    config.with_file_name("machine.key")
}

/// Writes a file that only this user may read, complete or not at all.
pub fn write_private(path: &Path, text: &str) -> Result<()> {
    private_dir(path.parent().context("a file needs a folder")?)?;
    let temporary = path.with_added_extension("new");
    let written = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&temporary).and_then(
        |mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            fs::rename(&temporary, path)
        },
    );
    written.with_context(|| format!("cannot write {}", path.display()))
}

pub fn read_key(path: &Path) -> Result<SigningKey> {
    check_private(path)?;
    let bytes: Option<[u8; 32]> = hex::decode(fs::read_to_string(path)?.trim()).ok().and_then(|b| b.try_into().ok());
    Ok(SigningKey::from_bytes(&bytes.with_context(|| format!("{} is damaged", path.display()))?))
}

pub fn new_key(path: &Path) -> Result<SigningKey> {
    let key = SigningKey::generate(&mut OsRng);
    write_private(path, &hex::encode(key.to_bytes()))?;
    Ok(key)
}

/// Plain HTTP is only fine when the traffic never leaves the machine.
pub fn server_address(text: &str) -> Result<String> {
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
    let identity = Identity::load(path)?.context("this machine is not linked to a server. Run: respaldo link")?;
    let file = match fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).with_context(|| format!("cannot parse {}", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => File::default(),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    let server = server_address(&identity.server)?;
    ensure!(valid_id(&identity.machine), "{:?} is not a valid name for a machine", identity.machine);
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
        app.password_file = folder.join("passwords").join(name);
        app.local = !app.at.is_empty();
    }
    let key = read_key(&key_path(path))?;
    let state = match file.state_dir {
        Some(dir) => folder.join(dir),
        None => home()?.join(".local/state/respaldo"),
    };
    private_dir(&state)?;
    check_private(&state)?;
    let mut trust = identity.trust;
    for (machine, keys) in file.trust {
        trust.entry(machine).or_default().extend(keys);
    }
    let mut config = Config {
        server,
        server_key: identity.server_key,
        machine: identity.machine,
        key,
        restic: file.restic.map_or_else(find_restic, |r| folder.join(r)),
        state,
        apps,
        path: path.into(),
        trust,
    };
    let plan: Plan = schedule::read(&schedule::plan_path(&config)).unwrap_or_default();
    config.follow(&plan);
    Ok(config)
}

fn find_restic() -> PathBuf {
    let beside = std::env::current_exe().ok().map(|me| me.with_file_name("restic"));
    beside.filter(|p| p.is_file()).unwrap_or_else(|| "restic".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_configuration_wins_over_the_panel() {
        let folder = std::env::temp_dir().join(format!("respaldo-config-{}", std::process::id()));
        let path = folder.join("config.toml");
        let app = |at: &str| format!("paths = [\"/data\"]\n{at}\n");
        let text = format!("state_dir = \"state\"\n[apps.a]\n{}[apps.b]\n{}", app("at = [\"01:00\"]"), app(""));
        write_private(&path, &text).unwrap();
        assert!(load(&path).err().unwrap().to_string().contains("not linked"));
        new_key(&key_path(&path)).unwrap();
        let (server, machine) = ("https://example.com".into(), "alex.web".into());
        Identity { server, machine, ..Identity::default() }.save(&path).unwrap();

        let plan = r#"{"apps":{"alex.a":{"at":["02:00"],"now":true},"alex.b":{"at":["02:00"]},"alex.c":{"at":[]}}}"#;
        schedule::write(&schedule::plan_path(&load(&path).unwrap()), &serde_json::from_str::<Plan>(plan).unwrap());
        let config = load(&path).unwrap();
        let app = |name| (config.apps[name].at[0].hour, config.apps[name].at.len(), config.apps[name].now);
        assert_eq!((app("a"), app("b")), ((1, 1, true), (2, 1, false)));
        fs::remove_dir_all(&folder).unwrap();
    }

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
