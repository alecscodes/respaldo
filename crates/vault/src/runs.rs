//! One backup at a time per app, and a tidy vault before each of them.
//!
//! A marker file says that a run is open. If it is still there when the next run begins, the last
//! one was cut short: its lock is stale and its data is not in the index yet. The vault then runs
//! `restic unlock` and `restic repair index`, so that nothing is sent twice.

use crate::{Fail, Res, Vault, deny, io};
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use respaldo_protocol::now_ms;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
};
use tokio::{fs, io::AsyncWriteExt, process::Command};

/// How long a silent machine keeps other machines out.
const LEASE_MS: u64 = 15 * 60_000;
const BUSY: Fail = (StatusCode::CONFLICT, "another machine is backing up this app");

enum Phase {
    /// The vault is cleaning up after a run that was cut short.
    Tidying {
        machine: String,
    },
    /// Clean. Waiting for the machine to ask again.
    Ready {
        machine: String,
        tidied: bool,
        since: u64,
    },
    Open {
        machine: String,
        last_seen: u64,
    },
    /// Remembered so that a machine can ask again when the answer got lost.
    Done {
        machine: String,
        snapshot: String,
    },
}

#[derive(Default)]
pub struct Runs(Mutex<HashMap<String, Phase>>);

#[derive(Serialize, Deserialize)]
struct Marker {
    machine: String,
    /// The backups that were already here, so that none of them can be passed off as this one.
    before: HashSet<String>,
}

fn marker_path(vault: &Vault, app: &str) -> PathBuf {
    vault.data.join("state").join(format!("{app}.run"))
}

async fn marker(vault: &Vault, app: &str) -> Res<Option<Marker>> {
    match fs::read(marker_path(vault, app)).await {
        // A marker cut short by a crash still means that a run was open.
        Ok(text) => {
            Ok(Some(serde_json::from_slice(&text).unwrap_or(Marker { machine: String::new(), before: HashSet::new() })))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(e)),
    }
}

async fn write_marker(vault: &Vault, app: &str, machine: &str) -> Res<()> {
    let (mut before, mut folder) = (HashSet::new(), fs::read_dir(vault.repo(app).join("snapshots")).await.map_err(io)?);
    while let Some(entry) = folder.next_entry().await.map_err(io)? {
        before.insert(entry.file_name().to_string_lossy().into_owned());
    }
    let text = serde_json::to_vec(&Marker { machine: machine.into(), before }).expect("plain data");
    let mut file = fs::File::create(marker_path(vault, app)).await.map_err(io)?;
    file.write_all(&text).await.map_err(io)?;
    file.sync_all().await.map_err(io)?;
    fs::File::open(vault.data.join("state")).await.map_err(io)?.sync_all().await.map_err(io)
}

impl Runs {
    fn set(&self, app: &str, phase: Phase) {
        self.0.lock().expect("runs").insert(app.into(), phase);
    }

    /// Lets data in only from the machine whose run is open.
    pub async fn require(&self, vault: &Vault, app: &str, machine: &str) -> Res<()> {
        {
            let mut runs = self.0.lock().expect("runs");
            match runs.get_mut(app) {
                Some(Phase::Open { machine: owner, last_seen }) if owner == machine => {
                    *last_seen = now_ms();
                    return Ok(());
                }
                None | Some(Phase::Done { .. }) => {}
                Some(_) => return Err(BUSY),
            }
        }
        // The vault restarted in the middle of a run. The marker says whose it was.
        if marker(vault, app).await?.is_some_and(|m| m.machine == machine) {
            self.set(app, Phase::Open { machine: machine.into(), last_seen: now_ms() });
            return Ok(());
        }
        Err((StatusCode::CONFLICT, "no backup is open for this app"))
    }
}

/// 200 when the machine may start, 202 while the vault is still tidying up.
pub async fn begin(vault: &Arc<Vault>, app: &str, machine: &str) -> Res<Response> {
    if !fs::try_exists(vault.repo(app).join("config")).await.map_err(io)? {
        return Err((StatusCode::NOT_FOUND, "this app is not set up yet"));
    }
    let started = |tidied: bool| axum::Json(serde_json::json!({ "tidied": tidied })).into_response();
    {
        let mut runs = vault.runs.0.lock().expect("runs");
        match runs.get(app) {
            Some(Phase::Tidying { machine: m }) if m != machine => return Err(BUSY),
            Some(Phase::Open { machine: m, last_seen: t } | Phase::Ready { machine: m, since: t, .. })
                if m != machine && now_ms() < t + LEASE_MS =>
            {
                return Err(BUSY);
            }
            Some(Phase::Tidying { .. }) => return Ok(StatusCode::ACCEPTED.into_response()),
            Some(&Phase::Ready { machine: ref m, tidied, .. }) if m == machine => {
                runs.insert(app.into(), Phase::Open { machine: machine.into(), last_seen: now_ms() });
                return Ok(started(tidied));
            }
            // Also claims the app, so that two machines cannot begin at the same moment.
            _ => runs.insert(app.into(), Phase::Tidying { machine: machine.into() }),
        };
    }
    let result = async {
        let cut_short = marker(vault, app).await?.is_some();
        write_marker(vault, app, machine).await?;
        Ok(cut_short)
    }
    .await;
    match result {
        Err(e) => {
            vault.runs.0.lock().expect("runs").remove(app);
            Err(e)
        }
        Ok(false) => {
            vault.runs.set(app, Phase::Open { machine: machine.into(), last_seen: now_ms() });
            Ok(started(false))
        }
        Ok(true) => {
            let (vault, app, machine) = (vault.clone(), app.to_string(), machine.to_string());
            tokio::spawn(async move {
                let tidied = tidy(&vault, &app).await;
                vault.runs.set(&app, Phase::Ready { machine, tidied, since: now_ms() });
            });
            Ok(StatusCode::ACCEPTED.into_response())
        }
    }
}

/// If this fails the backup still goes ahead. It is safe, it only sends more than it has to.
async fn tidy(vault: &Vault, app: &str) -> bool {
    let Some(config) = vault.config.apps.get(app) else { return false };
    for args in [&["unlock", "--remove-all"], &["repair", "index"]] {
        let output = Command::new(&vault.restic)
            .arg("--repo")
            .arg(vault.repo(app))
            .arg("--password-file")
            .arg(&config.password_file)
            .arg("--no-cache")
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await;
        match output {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                eprintln!("{app}: restic {} failed: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim());
                return false;
            }
            Err(e) => {
                eprintln!("{app}: cannot run restic: {e}");
                return false;
            }
        }
    }
    true
}

/// The vault decides that a backup exists, not the machine: the snapshot has to be here, and new.
pub async fn finish(vault: &Vault, app: &str, machine: &str, snapshot: &str) -> Res<Response> {
    if let Some(Phase::Done { machine: m, snapshot: s }) = vault.runs.0.lock().expect("runs").get(app)
        && (m.as_str(), s.as_str()) == (machine, snapshot)
    {
        return Ok(StatusCode::OK.into_response());
    }
    vault.runs.require(vault, app, machine).await?;
    let old = marker(vault, app).await?.is_none_or(|m| m.before.contains(snapshot));
    if old {
        return Err(deny("that backup is older than this run"));
    }
    if !fs::try_exists(vault.repo(app).join("snapshots").join(snapshot)).await.map_err(io)? {
        return Err((StatusCode::NOT_FOUND, "that backup is not here"));
    }
    fs::remove_file(marker_path(vault, app)).await.map_err(io)?;
    vault.runs.set(app, Phase::Done { machine: machine.into(), snapshot: snapshot.into() });
    Ok(StatusCode::OK.into_response())
}
