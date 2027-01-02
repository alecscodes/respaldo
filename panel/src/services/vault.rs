//! The client for the vault. Everything that can be asked is in docs/panel-socket.md.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use laravel::cache;
use laravel::config::Section;
use laravel::container::singleton;
use laravel::errors::Status;
use laravel::http::client::{self, Error, PendingRequest, Response};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::Panel;
use crate::models::User;
use crate::problems::sentence;

pub const MB_PER_GB: u64 = 1024;
/// The app of an account that has its uploads.
pub const ARCHIVES: &str = "archives";

#[derive(Debug, Status)]
pub enum VaultError {
    #[status(503)]
    Unreachable,
    /// A sentence that can be shown as it is.
    #[status(422)]
    Refused(String),
    #[status(404)]
    NotFound(String),
}

impl fmt::Display for VaultError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable => {
                formatter.write_str("The vault does not answer. Your backups are not touched by this.")
            }
            Self::Refused(text) | Self::NotFound(text) => formatter.write_str(&sentence(text)),
        }
    }
}

impl std::error::Error for VaultError {}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Retention {
    pub daily: usize,
    pub weekly: usize,
    pub monthly: usize,
}

impl Retention {
    pub fn keeps_more_than(&self, other: &Self) -> bool {
        self.daily > other.daily || self.weekly > other.weekly || self.monthly > other.monthly
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Overview {
    pub version: String,
    /// The public key of the vault.
    pub server: String,
    pub started_ms: i64,
    pub disk: Disk,
    pub offsite: Option<Offsite>,
    pub retention: Retention,
    /// The limits in MB of the accounts that have one.
    pub accounts: BTreeMap<String, u64>,
    pub apps: Vec<App>,
    pub machines: Vec<Machine>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Disk {
    pub free: u64,
    pub total: u64,
    pub reserve: u64,
}

/// How the copy on another server is.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Offsite {
    pub repository: String,
    /// When everything was copied last.
    pub last_ms: Option<i64>,
    pub problem: Option<String>,
    pub running: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct App {
    pub id: String,
    /// Not known until the vault has measured it.
    pub space: Option<Space>,
    pub backups: Backups,
    pub notices: Vec<Notice>,
    pub running: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Space {
    pub used: u64,
    pub limit: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Backups {
    pub count: usize,
    pub last: Option<Backup>,
    pub choice: Choice,
    pub removed_ms: Option<u64>,
    /// The machines that were asked for a backup and have not started it yet.
    pub asked: Vec<String>,
    /// The machines whose key may have been copied, each with the last backup of its own.
    pub suspects: BTreeMap<String, u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Choice {
    pub retention: Option<Retention>,
    pub limit_mb: Option<u64>,
    pub at: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Notice {
    pub kind: String,
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Backup {
    pub number: u64,
    pub time_ms: i64,
    pub machine: String,
    pub keep: bool,
    pub trashed: Option<Trashed>,
    pub label: Option<String>,
    pub warnings: bool,
    /// Only known on the page of an app, and only after the vault has listed the files.
    pub size: Option<u64>,
    /// How much of that was new.
    pub added: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Trashed {
    pub age_ms: u64,
    pub by: TrashedBy,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TrashedBy {
    Owner,
    Retention,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Machine {
    pub id: String,
    pub apps: Vec<String>,
    pub revoked: bool,
    pub fingerprint: String,
    /// Not known after a start of the vault, until the machine asks for something.
    pub seen_ms: Option<i64>,
    /// When cron ran there last. Not known before the first time.
    pub reported_ms: Option<i64>,
    #[serde(deserialize_with = "readable_report")]
    pub report: Option<Report>,
}

/// What a machine says about itself.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Report {
    pub version: String,
    pub system: String,
    pub apps: BTreeMap<String, AppReport>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AppReport {
    pub paths: Vec<String>,
    pub exclude: Vec<String>,
    pub databases: Vec<String>,
    pub at: Vec<String>,
    /// True when the times are those of the machine's own config file, which win over the panel.
    pub local: bool,
    /// Seconds since 1970.
    #[serde(deserialize_with = "real_moment")]
    pub next: Option<i64>,
    pub late: bool,
    pub failures: u32,
}

/// A machine that somebody broke into can say anything, and must not hide the others.
fn readable_report<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Report>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// The browser cannot show a moment that no calendar has.
fn real_moment<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    let seconds = Option::<i64>::deserialize(deserializer)?;
    if seconds.is_some_and(|seconds| Timestamp::from_second(seconds).is_err()) {
        return Err(serde::de::Error::custom("there is no such moment"));
    }
    Ok(seconds)
}

/// A machine that waits to be let in.
#[derive(Debug, Deserialize, Serialize)]
pub struct Visit {
    pub name: String,
    pub system: String,
    pub address: String,
    pub fingerprint: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Measured {
    pub backups: Vec<Gain>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Gain {
    pub backup: u64,
    pub frees: u64,
}

/// What opens the backups of an app without the vault.
#[derive(Deserialize)]
pub struct AppKit {
    pub password: String,
    /// The public keys of the machines that made them.
    pub trust: BTreeMap<String, Vec<String>>,
}

/// What opens the off-site copy.
#[derive(Deserialize)]
pub struct OffsiteKit {
    pub repository: String,
    pub password: String,
    /// Only for S3, when one was given.
    pub region: Option<String>,
}

/// An upload that is not complete yet.
#[derive(Deserialize, Serialize)]
pub struct Upload {
    pub id: String,
    pub label: String,
    /// The pages only get how many, because there can be 10000.
    #[serde(serialize_with = "count")]
    pub files: Vec<Value>,
    pub size: u64,
    pub pieces: u64,
    pub arrived: u64,
    pub problem: Option<String>,
}

fn count<S: serde::Serializer>(items: &[Value], serializer: S) -> Result<S::Ok, S::Error> {
    items.len().serialize(serializer)
}

#[derive(Clone, Copy, Debug)]
pub enum BackupAction {
    Keep,
    Unkeep,
    Trash,
    Untrash,
}

impl BackupAction {
    fn path(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Unkeep => "unkeep",
            Self::Trash => "trash",
            Self::Untrash => "untrash",
        }
    }
}

pub struct Vault {
    client: PendingRequest,
}

#[singleton]
async fn vault(config: Section<Panel>) -> laravel::Result<Vault> {
    Ok(Vault::at(config.vault_socket.clone().into()))
}

impl Vault {
    pub fn at(socket: PathBuf) -> Self {
        let client = client::base_url("http://vault");
        Self {
            client: client.configure_transport(move |transport| transport.unix_socket(socket.clone())),
        }
    }

    /// The whole server, for the administrator and for the search for problems.
    pub async fn overview(&self) -> Result<Overview, VaultError> {
        read(self.client.get("/overview")).await
    }

    /// An administrator can do something about the problems of the whole server, also without an app.
    pub async fn overview_for(&self, user: &User) -> Result<Overview, VaultError> {
        if user.is_admin {
            self.overview().await
        } else {
            self.account(user).overview().await
        }
    }

    pub async fn set_account_limit(&self, account: &str, limit_mb: Option<u64>) -> Result<(), VaultError> {
        // A sign-up waits for this in the middle of a transaction, and nobody else can save anything until then.
        let request = self.client.put(format!("/accounts/{account}")).json(limit_mb);
        send(request.timeout(3.seconds())).await?;
        Ok(())
    }

    /// True when the vault already has something under this name, whoever made it.
    pub async fn has_account(&self, name: &str) -> Result<bool, VaultError> {
        let overview = Account {
            client: &self.client,
            name,
        }
        .overview()
        .await?;
        Ok(!overview.apps.is_empty() || !overview.machines.is_empty())
    }

    /// Tries the place, so this can take a while. The error says what is wrong with it.
    pub async fn choose_offsite(
        &self,
        repository: &str,
        environment: &BTreeMap<&str, String>,
    ) -> Result<(), VaultError> {
        let place = json!({ "repository": repository, "environment": environment });
        send(self.client.put("/offsite").json(place).timeout(2.minutes())).await?;
        Ok(())
    }

    pub async fn stop_offsite(&self) -> Result<(), VaultError> {
        send(self.client.delete("/offsite").timeout(2.minutes())).await?;
        Ok(())
    }

    pub async fn offsite_kit(&self) -> Result<OffsiteKit, VaultError> {
        read(self.client.get("/offsite/kit")).await
    }

    /// The public key that an SFTP server has to allow.
    pub async fn offsite_key(&self) -> Result<String, VaultError> {
        #[derive(Deserialize)]
        struct Answer {
            key: String,
        }
        let answer: Answer = read(self.client.get("/offsite/key")).await?;
        Ok(answer.key)
    }

    pub async fn visit(&self, code: &str) -> Result<Visit, VaultError> {
        read(self.client.get(format!("/links/{code}"))).await
    }

    /// The part of the vault that belongs to a user. Every id is made here, from the name of the account.
    pub fn account<'a>(&'a self, user: &'a User) -> Account<'a> {
        Account {
            client: &self.client,
            name: &user.name,
        }
    }
}

pub struct Account<'a> {
    client: &'a PendingRequest,
    name: &'a str,
}

impl Account<'_> {
    fn id(&self, name: &str) -> String {
        format!("{}.{name}", self.name)
    }

    fn ids(&self, names: &[String]) -> Vec<String> {
        names.iter().map(|name| self.id(name)).collect()
    }

    pub async fn overview(&self) -> Result<Overview, VaultError> {
        read(self.client.get("/overview").query([("account", self.name)])).await
    }

    /// One app out of the overview.
    pub async fn app(&self, app: &str) -> Result<App, VaultError> {
        let id = self.id(app);
        let found = self.overview().await?.apps.into_iter().find(|app| app.id == id);
        found.ok_or_else(no_such_app)
    }

    /// What counts for the app now: its own numbers, or those of the server.
    pub async fn retention(&self, app: &str) -> Result<Retention, VaultError> {
        let (id, overview) = (self.id(app), self.overview().await?);
        let found = overview
            .apps
            .into_iter()
            .find(|app| app.id == id)
            .ok_or_else(no_such_app)?;
        Ok(found.backups.choice.retention.unwrap_or(overview.retention))
    }

    pub async fn backups(&self, app: &str) -> Result<Vec<Backup>, VaultError> {
        read(self.client.get(format!("/{}", self.id(app)))).await
    }

    /// The backups that would be in the trash with this retention.
    pub async fn preview(&self, app: &str, retention: Retention) -> Result<Vec<u64>, VaultError> {
        let request = self.client.get(format!("/{}/preview", self.id(app)));
        read(request.query(retention)).await
    }

    pub async fn kit(&self, app: &str) -> Result<AppKit, VaultError> {
        read(self.client.get(format!("/{}/kit", self.id(app)))).await
    }

    /// What is in a folder of a backup, up to 1000 files after the first `skip`.
    pub async fn folder(&self, app: &str, number: u64, path: &str, skip: u64) -> Result<Value, VaultError> {
        let request = self.client.get(format!("/{}/{number}/files", self.id(app)));
        read(request.query([("path", path), ("skip", &skip.to_string())])).await
    }

    /// Files with this text in their name, in all backups of the app.
    pub async fn find(&self, app: &str, text: &str, skip: u64) -> Result<Value, VaultError> {
        let request = self.client.get(format!("/{}/find", self.id(app)));
        read(request.query([("text", text), ("skip", &skip.to_string())])).await
    }

    pub async fn versions(&self, app: &str, machine: &str, part: &str, path: &str) -> Result<Value, VaultError> {
        let request = self.client.get(format!("/{}/versions", self.id(app)));
        read(request.query([("machine", self.id(machine).as_str()), ("part", part), ("path", path)])).await
    }

    pub async fn compare(&self, app: &str, before: u64, after: u64, skip: u64) -> Result<Value, VaultError> {
        let request = self.client.get(format!("/{}/{before}/compare/{after}", self.id(app)));
        read(request.query([("skip", skip)])).await
    }

    /// Lets the browser get files from the vault itself, at `/-/files/<ticket>/<any name>`.
    pub async fn ticket(&self, app: &str, number: u64, order: &impl Serialize) -> Result<Value, VaultError> {
        let request = self.client.post(format!("/{}/{number}/ticket", self.id(app)));
        read(request.json(order)).await
    }

    /// The uploads that are not complete.
    pub async fn uploads(&self) -> Result<Vec<Upload>, VaultError> {
        read(self.client.get(format!("/{}/uploads", self.id(ARCHIVES)))).await
    }

    pub async fn start_upload(&self, order: &impl Serialize) -> Result<Value, VaultError> {
        read(self.client.post(format!("/{}/uploads", self.id(ARCHIVES))).json(order)).await
    }

    /// Lets the browser send pieces to the vault itself, at `/-/uploads/<ticket>/<number>`.
    pub async fn upload_ticket(&self, upload: &str) -> Result<Value, VaultError> {
        read(
            self.client
                .post(format!("/{}/uploads/{upload}/ticket", self.id(ARCHIVES))),
        )
        .await
    }

    pub async fn remove_upload(&self, upload: &str) -> Result<(), VaultError> {
        self.delete(&format!("{}/uploads/{upload}", self.id(ARCHIVES))).await
    }

    /// Restic counts, so this can take a while.
    pub async fn space(&self, app: &str) -> Result<Measured, VaultError> {
        read(self.client.get(format!("/{}/space", self.id(app))).timeout(2.minutes())).await
    }

    /// The vault only takes all of it, so two changes at the same time wait for each other. Otherwise one is lost.
    pub async fn choose(&self, app: &str, change: impl FnOnce(Choice) -> Choice + Send) -> laravel::Result<()> {
        let id = self.id(app);
        let turn = cache::lock(&format!("choice-{id}"), 1.minute())?;
        turn.block(20.seconds())
            .get(async || {
                let choice = change(self.app(app).await?.backups.choice);
                Ok(self.put(&id, &choice).await?)
            })
            .await
    }

    pub async fn remove_app(&self, app: &str) -> Result<(), VaultError> {
        self.delete(&self.id(app)).await
    }

    pub async fn bring_app_back(&self, app: &str) -> Result<(), VaultError> {
        self.post(&format!("{}/back", self.id(app))).await
    }

    pub async fn back_up_now(&self, app: &str) -> Result<(), VaultError> {
        self.post(&format!("{}/now", self.id(app))).await
    }

    pub async fn change_backup(&self, app: &str, number: u64, action: BackupAction) -> Result<(), VaultError> {
        self.post(&format!("{}/{number}/{}", self.id(app), action.path())).await
    }

    /// The user has seen why nothing is deleted.
    pub async fn accept(&self, app: &str) -> Result<(), VaultError> {
        self.post(&format!("{}/accept", self.id(app))).await
    }

    pub async fn trust(&self, app: &str, machine: &str) -> Result<(), VaultError> {
        self.post(&format!("{}/trust/{}", self.id(app), self.id(machine))).await
    }

    pub async fn link(&self, code: &str, machine: &str, apps: &[String]) -> Result<(), VaultError> {
        let welcome = json!({ "machine": self.id(machine), "apps": self.ids(apps) });
        send(self.client.post(format!("/links/{code}")).json(welcome)).await?;
        Ok(())
    }

    pub async fn new_token(&self, machine: &str, apps: &[String]) -> Result<String, VaultError> {
        #[derive(Deserialize)]
        struct Answer {
            token: String,
        }
        let welcome = json!({ "machine": self.id(machine), "apps": self.ids(apps) });
        let answer: Answer = read(self.client.post("/tokens").json(welcome)).await?;
        Ok(answer.token)
    }

    pub async fn set_machine_apps(&self, machine: &str, apps: &[String]) -> Result<(), VaultError> {
        self.put(&format!("machines/{}", self.id(machine)), &self.ids(apps))
            .await
    }

    pub async fn revoke_machine(&self, machine: &str) -> Result<(), VaultError> {
        self.delete(&format!("machines/{}", self.id(machine))).await
    }

    async fn post(&self, path: &str) -> Result<(), VaultError> {
        send(self.client.post(format!("/{path}"))).await?;
        Ok(())
    }

    async fn put(&self, path: &str, body: &impl Serialize) -> Result<(), VaultError> {
        send(self.client.put(format!("/{path}")).json(body)).await?;
        Ok(())
    }

    async fn delete(&self, path: &str) -> Result<(), VaultError> {
        send(self.client.delete(format!("/{path}"))).await?;
        Ok(())
    }
}

async fn read<T: DeserializeOwned>(request: PendingRequest) -> Result<T, VaultError> {
    send(request).await?.json().map_err(unreachable)
}

async fn send(request: PendingRequest) -> Result<Response, VaultError> {
    let response = request.await.map_err(unreachable)?;
    match response.status().as_u16() {
        200 => Ok(response),
        404 => Err(VaultError::NotFound(response.text().into_owned())),
        _ => Err(VaultError::Refused(response.text().into_owned())),
    }
}

fn no_such_app() -> VaultError {
    VaultError::NotFound("this app does not exist".to_owned())
}

fn unreachable(error: Error) -> VaultError {
    laravel::report(error);
    VaultError::Unreachable
}

/// The name without the account, such as `site` for `alex.site`.
pub fn short_name(id: &str) -> &str {
    id.split_once('.').map_or(id, |(_, name)| name)
}

pub fn moment(time_ms: i64) -> Timestamp {
    Timestamp::from_millisecond(time_ms).unwrap_or(Timestamp::UNIX_EPOCH)
}
