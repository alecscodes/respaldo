//! What the vault knows about its machines and apps. The file belongs to the vault: it is changed through the
//! sockets of the server, while everything goes on.

use crate::{Fail, Res, Vault, io, retention::Policy, store};
use anyhow::{Context, bail, ensure};
use axum::http::StatusCode;
use ed25519_dalek::SigningKey;
use rand_core::{OsRng, RngCore};
use respaldo_protocol::{account, valid_id, valid_name};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

pub const NO_APP: Fail = (StatusCode::NOT_FOUND, "there is no such app");
pub const NO_MACHINE: Fail = (StatusCode::NOT_FOUND, "there is no such machine");

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub machines: BTreeMap<String, Machine>,
    pub apps: BTreeMap<String, App>,
    /// How much the apps of an account may use together. New backups are refused above it.
    pub accounts: BTreeMap<String, u64>,
    /// For the apps that do not have their own.
    pub retention: Policy,
    /// How much the backups of an app may use, for the apps that do not have their own limit.
    pub limit_mb: Option<u64>,
    /// Space on the disk that new backups may not use. The vault needs some to delete old ones.
    pub reserve_mb: Option<u64>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    pub public: String,
    pub apps: Vec<String>,
    /// It may do nothing any more. Its key stays, to check who made its backups.
    #[serde(default)]
    pub revoked: bool,
    /// The keys that it had before, for the same reason.
    #[serde(default)]
    pub earlier: Vec<String>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    /// Opens the repository. Relative to the folder of this file.
    pub password_file: PathBuf,
}

impl Config {
    pub fn may_use(&self, machine: &str, app: &str) -> bool {
        self.machines.get(machine).is_some_and(|machine| machine.apps.iter().any(|id| id == app))
    }

    /// Only in its own account, so that the names in one account never depend on another one.
    pub fn may_create(&self, machine: &str, app: &str) -> bool {
        account(machine).is_some() && account(machine) == account(app) && !self.apps.contains_key(app)
    }

    pub fn forget(&mut self, app: &str) {
        self.apps.remove(app);
        self.machines.values_mut().for_each(|machine| machine.apps.retain(|id| id != app));
    }

    fn check(&self) -> anyhow::Result<()> {
        for id in self.apps.keys().chain(self.machines.keys()) {
            ensure!(valid_id(id), "{id:?} is not a valid name: use a-z, 0-9 and dashes");
        }
        ensure!(self.accounts.keys().all(|name| valid_name(name)), "an account has a name that is not valid");
        for (id, machine) in &self.machines {
            for app in &machine.apps {
                ensure!(self.apps.contains_key(app), "machine {id} refers to the unknown app {app}");
            }
        }
        Ok(())
    }
}

pub struct Settings {
    path: PathBuf,
    /// Held while the file changes, so that two changes never write it at once.
    turn: tokio::sync::Mutex<()>,
    now: RwLock<Arc<Config>>,
    /// The server signs its answers with it.
    pub key: SigningKey,
}

impl Settings {
    /// Makes the file and the key of the server at the first start.
    pub fn load(path: &Path, data: &Path) -> anyhow::Result<Self> {
        let path = std::path::absolute(path)?;
        let folder = path.parent().context("the settings need a folder")?;
        fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
        let config: Config = match fs::read(&path) {
            Ok(text) => serde_json::from_slice(&text).with_context(|| format!("cannot parse {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        config.check().with_context(|| path.display().to_string())?;
        for app in config.apps.values() {
            let password = path.with_file_name(&app.password_file);
            ensure!(password.is_file(), "{} is missing. Without it the backups cannot be opened", password.display());
        }
        for folder in fs::read_dir(data.join("apps"))? {
            let app = folder?.file_name().to_string_lossy().into_owned();
            ensure!(
                config.apps.contains_key(&app),
                "{} does not know the app {app}, which has backups",
                path.display()
            );
        }
        let key = folder.join("server.key");
        ensure!(
            key.exists() || config.machines.is_empty(),
            "{} is missing. The machines only trust a server that has it",
            key.display()
        );
        let key = server_key(&key)?;
        Ok(Self { path, turn: Default::default(), now: RwLock::new(Arc::new(config)), key })
    }

    pub fn now(&self) -> Arc<Config> {
        self.now.read().expect("settings").clone()
    }

    /// A file beside the settings.
    pub fn path(&self, file: &Path) -> PathBuf {
        self.path.with_file_name(file)
    }

    /// Changes the settings, on disk first. If `change` fails, nothing changes.
    pub async fn change<T>(&self, vault: &Vault, change: impl FnOnce(&mut Config) -> Res<T>) -> Res<T> {
        let _turn = self.turn.lock().await;
        let mut changed = Config::clone(&self.now());
        let result = change(&mut changed)?;
        if changed != *self.now() {
            changed.check().map_err(|_| (StatusCode::BAD_REQUEST, "these settings are not valid"))?;
            vault.require_same_folder();
            let text = serde_json::to_vec_pretty(&changed).expect("plain data");
            store::replace(&self.path, &text).await.map_err(io)?;
            *self.now.write().expect("settings") = Arc::new(changed);
            vault.offsite.ask();
        }
        Ok(result)
    }

    /// Makes the password of a new app. One that is already there stays, because it may open a repository.
    pub fn new_password(&self, app: &str) -> std::io::Result<PathBuf> {
        let file = PathBuf::from("passwords").join(app);
        let path = self.path(&file);
        fs::DirBuilder::new().recursive(true).mode(0o700).create(path.parent().expect("a folder"))?;
        if !path.exists() {
            write_secret(&path, &random())?;
        }
        Ok(file)
    }
}

/// 32 random bytes in hex.
pub fn random() -> String {
    let mut bytes = [0; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn server_key(path: &Path) -> anyhow::Result<SigningKey> {
    if !path.exists() {
        write_secret(path, &random()).with_context(|| format!("cannot create {}", path.display()))?;
    }
    let text = fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let bytes: Option<[u8; 32]> = hex::decode(text.trim()).ok().and_then(|bytes| bytes.try_into().ok());
    let Some(bytes) = bytes else { bail!("{} is damaged", path.display()) };
    Ok(SigningKey::from_bytes(&bytes))
}

/// Complete or not at all, also after a power cut. An empty password would open nothing.
fn write_secret(path: &Path, secret: &str) -> std::io::Result<()> {
    let temporary = path.with_added_extension("new");
    let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&temporary)?;
    file.write_all(secret.as_bytes())?;
    file.sync_all()?;
    fs::rename(&temporary, path)?;
    fs::File::open(path.parent().expect("a file has a folder"))?.sync_all()
}
