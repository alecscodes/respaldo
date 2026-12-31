//! The signed connection to the server, and the private socket restic uses to reach it.

use crate::config::Config;
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use ed25519_dalek::SigningKey;
use rand_core::{OsRng, RngCore};
use respaldo_protocol::{
    Access, Answer, Backup, Begin, Clock, Finish, Greeting, H_BODY, H_MACHINE, H_NONCE, H_SERVER, H_SIGNATURE, H_TIME,
    Hello, MAX_BODY, Plan, Signed, finish_path, now_ms, public, sha256_hex, warn,
};
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Once,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::{Instant, timeout};

/// How long to keep trying when the server or the network is down. Restic gives up on its own when
/// it cannot renew its lock for 22 minutes.
const PATIENCE: Duration = Duration::from_secs(20 * 60);
/// How long the server may be silent.
const SILENCE: Duration = Duration::from_secs(60);
/// The slowest connection that still works, in bytes per second. The pieces that restic sends at the same
/// time share it. A connection that is dead ends much sooner, because its data is not acknowledged.
const SLOWEST: u64 = 32 << 10;
const AT_ONCE: u64 = 5;

pub struct Link {
    server: String,
    /// Not known while the machine is being linked.
    server_key: Option<String>,
    machine: String,
    key: SigningKey,
    http: reqwest::Client,
    /// Set after the first request that ran out of patience, so that the others do not wait as long.
    gave_up: AtomicBool,
    /// Why the last attempt failed.
    problem: Mutex<Option<String>>,
    /// Only the first problem is worth telling. The others follow from it.
    told: Once,
}

type Reply = (StatusCode, HeaderMap, Bytes);

#[derive(Deserialize)]
pub struct Confirmed {
    /// What the owner should know about the space on the server.
    #[serde(deserialize_with = "harmless")]
    pub notice: Option<String>,
}

fn harmless<'de, D: serde::Deserializer<'de>>(notice: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(notice)?.map(|text| readable(text.as_bytes())))
}

/// Text of the server, without anything that could control the terminal.
pub fn readable(text: &[u8]) -> String {
    String::from_utf8_lossy(text).replace(char::is_control, " ")
}

impl Link {
    pub fn new(config: &Config) -> Result<Arc<Self>> {
        Self::to(config.server.clone(), Some(config.server_key.clone()), config.machine.clone(), config.key.clone())
    }

    /// For a machine that has no name yet.
    pub fn guest(server: String, key: SigningKey) -> Result<Arc<Self>> {
        Self::to(server, None, public(&key), key)
    }

    fn to(server: String, server_key: Option<String>, machine: String, key: SigningKey) -> Result<Arc<Self>> {
        let mut http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none());
        if server.starts_with("http://") {
            http = http.no_proxy(); // the server is this machine
        }
        Ok(Arc::new(Self {
            server,
            server_key,
            machine,
            key,
            http: http.build()?,
            gave_up: AtomicBool::new(false),
            problem: Mutex::new(None),
            told: Once::new(),
        }))
    }

    async fn once(
        &self,
        method: &Method,
        target: &str,
        headers: &HeaderMap,
        body: &Bytes,
        body_hash: &str,
        must_sign: bool,
    ) -> Result<Reply> {
        let mut random = [0; 16];
        OsRng.fill_bytes(&mut random);
        let (nonce, time_ms) = (hex::encode(random), now_ms());
        let signed =
            Signed { method: method.as_str(), target, machine: &self.machine, time_ms, nonce: &nonce, body_hash };
        let mut request = self
            .http
            .request(method.clone(), format!("{}{target}", self.server))
            .header(H_SIGNATURE, signed.sign(&self.key))
            .header(H_MACHINE, &self.machine)
            .header(H_TIME, time_ms)
            .header(H_NONCE, &nonce)
            .header(H_BODY, body_hash);
        for name in [header::RANGE, header::ACCEPT] {
            if let Some(value) = headers.get(&name) {
                request = request.header(name, value);
            }
        }
        let sending = SILENCE + Duration::from_secs(AT_ONCE * body.len() as u64 / SLOWEST);
        let mut answer = timeout(sending, request.body(body.clone()).send()).await.context("no answer in time")??;
        let (status, headers, mut content) = (answer.status(), answer.headers().clone(), Vec::new());
        while let Some(chunk) = timeout(SILENCE, answer.chunk()).await.context("the answer stopped halfway")?? {
            ensure!(content.len() + chunk.len() <= MAX_BODY, "the answer is too large");
            content.extend_from_slice(&chunk);
        }
        if let Some(server) = self.server_key.as_ref().filter(|_| must_sign && status.is_success()) {
            let signature = headers.get(H_SERVER).and_then(|value| value.to_str().ok()).unwrap_or_default();
            let body_hash = &sha256_hex(&content);
            ensure!(
                Answer { nonce: &nonce, body_hash }.verify(server, signature),
                "the answer does not come from the server that this machine is linked to"
            );
        }
        Ok((status, headers, content.into()))
    }

    /// Tries until the server gives a real answer. A dropped connection or a restart is not one, and neither is a
    /// good answer without its signature if there `must` be one.
    async fn send(
        &self,
        method: Method,
        target: &str,
        headers: &HeaderMap,
        body: Bytes,
        must_sign: bool,
    ) -> Result<Reply> {
        let (start, mut wait, body_hash) = (Instant::now(), Duration::from_millis(200), sha256_hex(&body));
        loop {
            // Every attempt is signed again, because the vault accepts a signature only once.
            let problem = match self.once(&method, target, headers, &body, &body_hash, must_sign).await {
                Ok(answer) if answer.0 == StatusCode::INSUFFICIENT_STORAGE => return Ok(answer),
                Ok(answer) if !answer.0.is_server_error() && answer.0 != StatusCode::TOO_EARLY => return Ok(answer),
                Ok((status, _, text)) => format!("the server answered {status}: {}", readable(&text)),
                Err(e) => format!("{e:#}"),
            };
            if self.gave_up.load(Ordering::Relaxed) || start.elapsed() + wait > PATIENCE {
                self.gave_up.store(true, Ordering::Relaxed);
                bail!("gave up after {} minutes: {problem}", PATIENCE.as_secs() / 60);
            }
            *self.problem.lock().expect("problem") = Some(problem);
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_secs(15));
        }
    }

    async fn ask(&self, method: Method, target: &str, body: String) -> Result<(StatusCode, Bytes)> {
        let (status, _, body) = self.send(method, target, &HeaderMap::new(), body.into(), true).await?;
        if !status.is_success() {
            bail!("the server refused: {}", readable(&body));
        }
        Ok((status, body))
    }

    /// Returns false when the app is already there.
    pub async fn create(&self, app: &str) -> Result<bool> {
        let created = self.ask(Method::POST, &format!("/{app}/"), String::new()).await;
        match created {
            Ok(_) => Ok(true),
            Err(e) => self.backups(app).await.map(|_| false).map_err(|_| e),
        }
    }

    pub async fn access(&self, app: &str) -> Result<Access> {
        let (_, answer) = self.ask(Method::GET, &format!("/{app}/access"), String::new()).await?;
        serde_json::from_slice(&answer).context("the server sent a damaged password")
    }

    pub async fn hello(&self, hello: &Hello) -> Result<Greeting> {
        let (_, answer) = self.ask(Method::POST, "/-/link", serde_json::to_string(hello)?).await?;
        serde_json::from_slice(&answer)
            .context("the server did not understand. Is this the address of a Respaldo server?")
    }

    pub async fn hello_soon(&self, hello: &Hello) -> Result<Greeting> {
        self.soon(self.hello(hello)).await
    }

    /// Tells the panel how this machine is, and hears what the owner has decided there.
    pub async fn report(&self, report: &impl Serialize) -> Result<Plan> {
        let (_, answer) = self.soon(self.ask(Method::POST, "/-/report", serde_json::to_string(report)?)).await?;
        serde_json::from_slice(&answer).context("the server sent a damaged plan")
    }

    pub async fn schedule(&self, app: &str, at: &[Clock]) -> Result<()> {
        self.ask(Method::POST, &format!("/{app}/schedule"), serde_json::to_string(at)?).await.map(drop)
    }

    /// Opens a run and returns the number that its backup gets. The server may first have to clean up after
    /// one that was cut short.
    pub async fn begin(&self, app: &str, last: Vec<u64>) -> Result<u64> {
        let (start, body) = (Instant::now(), serde_json::to_string(&Begin { last })?);
        loop {
            let (status, answer) = self.ask(Method::POST, &format!("/{app}/run/begin"), body.clone()).await?;
            if status != StatusCode::ACCEPTED {
                return serde_json::from_slice(&answer).context("the server did not give the backup a number");
            }
            if start.elapsed() > Duration::from_secs(2 * 3600) {
                bail!("the server is still cleaning up after the last backup. Try again later");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    /// Until the server has confirmed it, a backup does not count.
    pub async fn finish(&self, app: &str, finish: &Finish) -> Result<Confirmed> {
        let body = serde_json::to_string(finish)?;
        let (_, answer) = self.ask(Method::POST, &finish_path(app), body).await?;
        Ok(serde_json::from_slice(&answer)?)
    }

    pub async fn keep(&self, app: &str, number: u64) -> Result<()> {
        self.ask(Method::POST, &format!("/{app}/backups/{number}/keep"), String::new()).await.map(drop)
    }

    /// The confirmed backups, oldest first.
    pub async fn backups(&self, app: &str) -> Result<Vec<Backup>> {
        let (_, answer) = self.ask(Method::GET, &format!("/{app}/backups"), String::new()).await?;
        serde_json::from_slice(&answer).context("the server sent a damaged list")
    }

    /// The same, for commands that should not wait 20 minutes for a server that is down.
    pub async fn backups_soon(&self, app: &str) -> Result<Vec<Backup>> {
        self.soon(self.backups(app)).await
    }

    /// A public file. Nobody signs it here, because a release has a signature of its own.
    pub async fn download(&self, path: &str, limit: u64, mut to: impl Write) -> Result<()> {
        let request = self.http.get(format!("{}/download/{path}", self.server));
        let answer = timeout(SILENCE, request.send()).await.context("no answer in time")??;
        let (mut answer, mut size) = (answer.error_for_status()?, 0);
        while let Some(chunk) = timeout(SILENCE, answer.chunk()).await.context("the answer stopped halfway")?? {
            size += chunk.len() as u64;
            ensure!(size <= limit, "{path} is larger than it should be");
            to.write_all(&chunk)?;
        }
        Ok(())
    }

    /// Waits 20 seconds instead of 20 minutes.
    async fn soon<T>(&self, answer: impl Future<Output = Result<T>>) -> Result<T> {
        timeout(Duration::from_secs(20), answer).await.unwrap_or_else(|_| {
            let problem = self.problem.lock().expect("problem");
            bail!("the server does not answer{}", problem.as_ref().map(|why| format!(": {why}")).unwrap_or_default())
        })
    }
}

/// Restic talks to this socket. It never sees the key or the address of the server.
pub struct Socket(PathBuf);

impl Socket {
    pub fn open(link: Arc<Link>, folder: &Path) -> Result<Self> {
        let path = folder.join(format!("{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path); // left by an earlier process with the same number
        let listener = tokio::net::UnixListener::bind(&path)
            .with_context(|| format!("cannot open {}. If the path is too long, set `state_dir`", path.display()))?;
        tokio::spawn(async move { axum::serve(listener, Router::new().fallback(forward).with_state(link)).await });
        Ok(Self(path))
    }

    pub fn repository(&self, app: &str) -> String {
        format!("rest:http+unix://{}:/{app}/", self.0.display())
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn forward(State(link): State<Arc<Link>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    // Held in memory, about 16 MB at a time, so that it can be sent again.
    let Ok(body) = to_bytes(body, MAX_BODY).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    // Restic checks by itself that a piece of data is the right one, but not that what it sent has arrived, and
    // not that a list is true. It would skip data that an old list still has.
    let is_piece = |path: &str| path.trim_matches('/').split('/').count() > 2 || path.ends_with("/config");
    let must_sign = parts.method == Method::POST || parts.method == Method::GET && !is_piece(parts.uri.path());
    match link.send(parts.method, &parts.uri.to_string(), &parts.headers, body, must_sign).await {
        // Restic would go on trying for 15 minutes, unless it gets a code that it takes as final.
        Ok((status @ (StatusCode::CONFLICT | StatusCode::INSUFFICIENT_STORAGE), _, text)) => {
            link.told.call_once(|| warn(format!("respaldo: the server refused: {}", readable(&text))));
            if status == StatusCode::CONFLICT { StatusCode::FORBIDDEN } else { status }.into_response()
        }
        Ok((status, headers, body)) => {
            let mut response = Response::builder().status(status);
            for name in [header::CONTENT_TYPE, header::CONTENT_LENGTH] {
                if let Some(value) = headers.get(&name) {
                    response = response.header(name, value);
                }
            }
            response.body(Body::from(body)).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
        }
        Err(e) => {
            link.told.call_once(|| warn(format!("respaldo: {e:#}")));
            StatusCode::FORBIDDEN.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn it_keeps_trying_for_20_minutes_and_then_gives_up() {
        let link = Link {
            server: "http://127.0.0.1:1".into(), // nothing listens there
            server_key: None,
            machine: "m1".into(),
            key: SigningKey::from_bytes(&[7; 32]),
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            gave_up: AtomicBool::new(false),
            problem: Mutex::new(None),
            told: Once::new(),
        };
        let start = Instant::now();
        let error = link.begin("site", vec![]).await.unwrap_err().to_string();
        assert!(error.starts_with("gave up after 20 minutes"), "{error}");
        assert!((1180..=1200).contains(&start.elapsed().as_secs()), "{:?}", start.elapsed());
    }
}
