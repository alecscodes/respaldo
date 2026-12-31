//! The backups the vault has confirmed, one file per app. What is not here does not count as a backup.

use crate::{Res, Vault, io, store};
use anyhow::{Context, ensure};
use axum::http::StatusCode;
use respaldo_protocol::Backup;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use tokio::sync::Mutex;

const VERSION: u32 = 1;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Book {
    version: u32,
    /// The number for the next run. Each one gets its own, also when it is cut short, so that a late machine
    /// cannot finish the run of another one.
    pub next: u64,
    pub backups: Vec<Backup>,
}

impl Default for Book {
    fn default() -> Self {
        Self { version: VERSION, next: 1, backups: vec![] }
    }
}

impl Book {
    pub fn add(&mut self, backup: Backup) {
        self.backups.push(backup);
    }

    async fn save(&self, data: &Path, app: &str) -> std::io::Result<()> {
        store::replace(&path(data, app), &serde_json::to_vec(self)?).await
    }
}

/// Every change goes through this lock, so that two of them never write the same file at once.
pub struct Registry(Mutex<HashMap<String, Book>>);

fn path(data: &Path, app: &str) -> PathBuf {
    data.join("state").join(format!("{app}.json"))
}

impl Registry {
    pub fn load<'a>(data: &Path, apps: impl Iterator<Item = &'a String>) -> anyhow::Result<Self> {
        let mut books = HashMap::new();
        for app in apps {
            let (path, repo) = (path(data, app), data.join("apps").join(app));
            let set_up = repo.join("config").exists();
            let book: Book = match std::fs::read(&path) {
                Ok(text) => serde_json::from_slice(&text).with_context(|| format!("{} is damaged", path.display()))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && !set_up => Book::default(),
                Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
            };
            ensure!(book.version == VERSION, "{} was written by another version of the vault", path.display());
            // Going on with an empty folder, such as a disk that is not mounted, would start all over in it.
            ensure!(set_up || book.backups.is_empty(), "{} is missing, but it had backups", repo.display());
            books.insert(app.clone(), book);
        }
        Ok(Self(Mutex::new(books)))
    }

    /// The backups of an app as JSON, oldest first.
    pub async fn list(&self, app: &str) -> String {
        serde_json::to_string(&self.0.lock().await[app].backups).expect("plain data")
    }

    /// The number that the last run got.
    pub async fn given(&self, app: &str) -> u64 {
        self.0.lock().await[app].next - 1
    }

    /// Writes the empty book of a new app. From then on a missing file means that something is wrong.
    pub async fn create(&self, data: &Path, app: &str) -> Res<()> {
        self.0.lock().await[app].save(data, app).await.map_err(io)
    }

    /// Changes the book of an app, on disk first. If `change` fails, nothing changes.
    pub async fn change<T>(&self, vault: &Vault, app: &str, change: impl FnOnce(&mut Book) -> Res<T>) -> Res<T> {
        let mut books = self.0.lock().await;
        let book = books.get_mut(app).ok_or((StatusCode::NOT_FOUND, "there is no such app"))?;
        let mut changed = book.clone();
        let result = change(&mut changed)?;
        if changed != *book {
            vault.require_same_folder();
            changed.save(&vault.data, app).await.map_err(io)?;
            *book = changed;
        }
        Ok(result)
    }
}
