//! The signed connection to the server, and the private socket restic uses to reach it.

use crate::config::Config;
use anyhow::{Context, Result, bail};
use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use ed25519_dalek::SigningKey;
use rand_core::{OsRng, RngCore};
use respaldo_protocol::{H_BODY, H_MACHINE, H_NONCE, H_SIGNATURE, H_TIME, MAX_BODY, Signed, now_ms, sha256_hex};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

pub struct Link {
    server: String,
    machine: String,
    key: SigningKey,
    http: reqwest::Client,
    /// How long to keep trying when the server or the network is down.
    patience: Duration,
}

type Answer = (StatusCode, HeaderMap, Bytes);

impl Link {
    pub fn new(config: &Config) -> Result<Arc<Self>> {
        let mut http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none());
        if config.server.starts_with("http://") {
            http = http.no_proxy(); // the server is this machine
        }
        let minutes = std::env::var("RESPALDO_RETRY_MINUTES").ok().and_then(|m| m.parse().ok()).unwrap_or(30);
        Ok(Arc::new(Self {
            server: config.server.clone(),
            machine: config.machine.clone(),
            key: config.key.clone(),
            http: http.build()?,
            patience: Duration::from_secs(minutes * 60),
        }))
    }

    async fn once(&self, method: &Method, target: &str, headers: &HeaderMap, body: &Bytes) -> reqwest::Result<Answer> {
        let mut random = [0; 16];
        OsRng.fill_bytes(&mut random);
        let (nonce, hash) = (hex::encode(random), sha256_hex(body));
        // Every attempt is signed again, after the hash, which takes a moment for large files.
        let time_ms = now_ms();
        let signed =
            Signed { method: method.as_str(), target, machine: &self.machine, time_ms, nonce: &nonce, body: &hash };
        let mut request = self
            .http
            .request(method.clone(), format!("{}{target}", self.server))
            .header(H_SIGNATURE, signed.sign(&self.key))
            .header(H_MACHINE, &self.machine)
            .header(H_TIME, time_ms)
            .header(H_NONCE, &nonce)
            .header(H_BODY, &hash);
        for name in [header::RANGE, header::ACCEPT] {
            if let Some(value) = headers.get(&name) {
                request = request.header(name, value);
            }
        }
        let answer = request.body(body.clone()).send().await?;
        let (status, headers) = (answer.status(), answer.headers().clone());
        Ok((status, headers, answer.bytes().await?))
    }

    /// Tries until the server gives a real answer. A dropped connection or a restart is not one.
    async fn send(&self, method: Method, target: &str, headers: &HeaderMap, body: Bytes) -> Result<Answer> {
        let (start, mut wait) = (Instant::now(), Duration::from_millis(200));
        loop {
            let problem = match self.once(&method, target, headers, &body).await {
                Ok(answer) if !answer.0.is_server_error() && answer.0 != StatusCode::TOO_EARLY => return Ok(answer),
                Ok((status, _, text)) => format!("the server answered {status}: {}", String::from_utf8_lossy(&text)),
                Err(e) => format!("{:#}", anyhow::Error::from(e)),
            };
            if start.elapsed() + wait > self.patience {
                bail!("gave up after {} minutes: {problem}", self.patience.as_secs() / 60);
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_secs(15));
        }
    }

    async fn post(&self, target: &str) -> Result<(StatusCode, Bytes)> {
        let (status, _, body) = self.send(Method::POST, target, &HeaderMap::new(), Bytes::new()).await?;
        if !status.is_success() {
            bail!("the server refused: {}", String::from_utf8_lossy(&body));
        }
        Ok((status, body))
    }

    pub async fn create(&self, app: &str) -> Result<()> {
        self.post(&format!("/{app}/")).await.map(drop)
    }

    /// Opens a run. The server may first have to clean up after one that was cut short.
    pub async fn begin(&self, app: &str) -> Result<()> {
        let start = Instant::now();
        while self.post(&format!("/{app}/run/begin")).await?.0 == StatusCode::ACCEPTED {
            if start.elapsed() > Duration::from_secs(2 * 3600) {
                bail!("the server is still cleaning up after the last backup. Try again later");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        Ok(())
    }

    pub async fn finish(&self, app: &str, snapshot: &str) -> Result<()> {
        self.post(&format!("/{app}/run/finish/{snapshot}")).await.map(drop)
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
    match link.send(parts.method, &parts.uri.to_string(), &parts.headers, body).await {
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
            eprintln!("respaldo: {e:#}");
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}
