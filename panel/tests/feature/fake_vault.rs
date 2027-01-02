//! A vault that answers on a Unix socket and remembers what it was asked.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::{env, fs, thread};

use app::models::User;
use app::services::vault::Vault;
use laravel::http::client::{self, HttpFake};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::Value;

/// 2026-12-31 12:00 UTC, a Thursday. The machine and the app of alex are fine then.
const NOW: &str = "2026-12-31T12:00:00Z";
pub const NOW_MS: i64 = 1_798_718_400_000;
pub const HOUR_MS: i64 = 3_600_000;

#[derive(Default)]
struct State {
    answers: HashMap<String, (u16, String)>,
    requests: Vec<String>,
}

#[derive(Clone)]
pub struct FakeVault(Arc<Mutex<State>>);

impl FakeVault {
    /// Takes the place of the real one, with the app `site` and the machine `web-1` of alex. It is `NOW` from then on.
    pub fn start(app: &Application) -> Self {
        app.travel_to(NOW.parse::<Timestamp>().unwrap());
        let socket = Self::socket();
        let listener = UnixListener::bind(&socket).unwrap();
        app.swap(Vault::at(socket));
        let vault = Self(Arc::default());
        vault.answer("GET /overview", overview());
        vault.answer("GET /alex.site", backups());
        vault.answer("GET /alex.site/preview", json!([1]));
        let answering = vault.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                answering.serve(stream.unwrap());
            }
        });
        vault
    }

    /// A vault that is not running.
    pub fn is_down(app: &Application) {
        app.swap(Vault::at(Self::socket()));
    }

    fn socket() -> PathBuf {
        let folder = env::temp_dir().join("respaldo-panel-tests");
        fs::create_dir_all(&folder).unwrap();
        folder.join(laravel::str::random(16))
    }

    pub fn answer(&self, request: &str, body: Value) {
        self.answer_with(request, 200, &body.to_string());
    }

    pub fn answer_with(&self, request: &str, status: u16, body: &str) {
        let answer = (status, body.to_owned());
        self.0.lock().unwrap().answers.insert(request.to_owned(), answer);
    }

    pub fn requests(&self) -> Vec<String> {
        self.0.lock().unwrap().requests.clone()
    }

    /// Everything that was not only read, such as `POST /alex.site/now`, with the body after it.
    pub fn changes(&self) -> Vec<String> {
        let mut requests = self.requests();
        requests.retain(|request| !request.starts_with("GET "));
        requests
    }

    fn serve(&self, mut stream: UnixStream) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut head = vec![];
        while head.last().is_none_or(|line: &String| line != "\r\n") {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            head.push(line);
        }
        let length = head
            .iter()
            .find_map(|line| line.to_lowercase().strip_prefix("content-length:")?.trim().parse().ok());
        let mut body = vec![0; length.unwrap_or(0)];
        reader.read_exact(&mut body).unwrap();
        let address = head[0].rsplit_once(' ').unwrap().0;
        let (request, query) = address.split_once('?').unwrap_or((address, ""));
        let account = query.strip_prefix("account=").unwrap_or_default();
        let mut state = self.0.lock().unwrap();
        // The real one answers every change with `null`, and knows no other account.
        let missing = if request.starts_with("GET ") || request.contains("/maria.") {
            (404, "there is no such app".to_owned())
        } else {
            (200, "null".to_owned())
        };
        let answer = state.answers.get(address).or(state.answers.get(request));
        let (status, mut text) = answer.cloned().unwrap_or(missing);
        if !account.is_empty() && account != "alex" {
            let mut others: Value = serde_json::from_str(&text).unwrap();
            (others["apps"], others["machines"]) = (json!([]), json!([]));
            text = others.to_string();
        }
        state.requests.push(
            format!("{request} {}", String::from_utf8_lossy(&body))
                .trim_end()
                .to_owned(),
        );
        let head = format!(
            "HTTP/1.1 {status} OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            text.len()
        );
        stream.write_all((head + &text).as_bytes()).unwrap();
    }
}

pub fn overview() -> Value {
    json!({
        "version": "0.1.0",
        "server": "vault",
        "started_ms": NOW_MS - 48 * HOUR_MS,
        "offsite": null,
        "disk": { "free": 500_000_000_000_i64, "total": 1_000_000_000_000_i64, "reserve": 1_000_000_000 },
        "retention": { "daily": 7, "weekly": 4, "monthly": 6 },
        "accounts": { "alex": 2048, "somebody-else": 4096 },
        "apps": [{
            "id": "alex.site",
            "space": { "used": 1_073_741_824, "limit": null },
            "backups": {
                "count": 2,
                "last": backup(2, 9),
                "choice": { "retention": null, "limit_mb": 1024, "at": ["03:00"] },
                "removed_ms": null,
                "asked": [],
                "suspects": {},
            },
            "notices": [],
            "running": null,
        }],
        "machines": [{
            "id": "alex.web-1",
            "apps": ["alex.site"],
            "revoked": false,
            "public": "00",
            "fingerprint": "50d1-8a3e",
            "seen_ms": NOW_MS - 60_000,
            "reported_ms": NOW_MS - 60_000,
            "report": {
                "version": "0.1.0",
                "system": "linux x86_64",
                "apps": { "alex.site": {
                    "paths": ["/home/me/site"],
                    "exclude": [],
                    "databases": [],
                    "at": ["03:00"],
                    "local": false,
                    "next": (NOW_MS + 15 * HOUR_MS) / 1000,
                    "late": false,
                    "failures": 0,
                } },
            },
        }],
    })
}

fn backups() -> Value {
    json!([backup(1, 33), backup(2, 9)])
}

pub fn backup(number: u64, hours_ago: i64) -> Value {
    json!({
        "number": number,
        "time_ms": NOW_MS - hours_ago * HOUR_MS,
        "machine": "alex.web-1",
        "keep": false,
        "trashed": null,
        "label": null,
        "warnings": false,
    })
}

pub async fn alex() -> laravel::Result<User> {
    create!(User::factory() { name: "alex" }).await
}

pub async fn maria() -> laravel::Result<User> {
    create!(User::factory() { name: "maria" }).await
}

pub async fn admin() -> laravel::Result<User> {
    create!(User::factory() { name: "admin", is_admin: true }).await
}

/// Answers for the services of all channels. The requests to the vault still go to its socket.
pub fn fake_services(status: u16) -> HttpFake {
    client::fake()
        .with("https://*", status)
        .allow_stray_requests(["http://vault/*"])
}
