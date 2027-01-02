//! Lets a new machine in. It shows a short code, and its owner types that code in the panel. For machines that
//! set themselves up, the owner makes a token first, which works once.

use crate::{
    Fail, Res, Vault,
    archives::UPLOADER,
    io,
    registry::sure,
    settings::{Machine, NO_APP, random},
};
use axum::http::StatusCode;
use rand_core::{OsRng, RngCore};
use respaldo_protocol::{Access, Greeting, Hello, Linked, account, fingerprint, public, sha256_hex, valid_id};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, net::IpAddr, sync::Mutex, time::Duration};
use tokio::time::Instant;

/// How long a code works.
const PATIENCE: Duration = Duration::from_secs(10 * 60);
const TOKEN_PATIENCE: Duration = Duration::from_secs(60 * 60);
/// Codes that wait at the same time, in all and from one address.
const MOST: usize = 200;
const MOST_FROM_ONE: usize = 5;
/// Without letters and digits that look alike, and without vowels, so that no code is a word.
const ALPHABET: &[u8; 28] = b"BCDFGHJKLMNPQRSTVWXZ23456789";
const NO_CODE: Fail = (StatusCode::NOT_FOUND, "this code does not exist, or it is too old");

/// A machine that waits for its owner.
#[derive(Clone)]
struct Guest {
    code: String,
    hello: Hello,
    address: String,
    since: Instant,
}

/// What the owner sees before letting it in.
#[derive(Serialize)]
pub struct Visit {
    name: String,
    system: String,
    address: String,
    fingerprint: String,
}

/// Who the machine becomes.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Welcome {
    pub machine: String,
    /// The apps that are already there and that it may use, besides those that it had under this name.
    #[serde(default)]
    pub apps: Vec<String>,
}

#[derive(Default)]
pub struct Links {
    /// After the public key of the machine.
    guests: Mutex<HashMap<String, Guest>>,
    /// After the hash of the token.
    tokens: Mutex<HashMap<String, (Welcome, Instant)>>,
}

impl Links {
    /// The machine asks again and again. It gets the same code until that is too old, or until it was let in.
    fn greet(&self, public: &str, hello: Hello, address: &str) -> Res<Greeting> {
        let mut guests = self.guests.lock().expect("guests");
        guests.retain(|_, guest| guest.since.elapsed() < PATIENCE);
        if let Some(guest) = guests.get(public) {
            return Ok(Greeting::Code(guest.code.clone()));
        }
        if guests.len() >= MOST
            || guests.values().filter(|guest| network(&guest.address) == network(address)).count() >= MOST_FROM_ONE
        {
            return Err((StatusCode::SERVICE_UNAVAILABLE, "too many machines are waiting, try again in 10 minutes"));
        }
        let code = new_code();
        let guest = Guest { code: code.clone(), hello, address: address.into(), since: Instant::now() };
        guests.insert(public.into(), guest);
        Ok(Greeting::Code(code))
    }

    /// Finds the public key of the machine that shows this code.
    fn find(&self, code: &str) -> Res<(String, Guest)> {
        let guests = self.guests.lock().expect("guests");
        let waits = |guest: &Guest| guest.code == code && guest.since.elapsed() < PATIENCE;
        guests.iter().find(|(_, guest)| waits(guest)).map(|(key, guest)| (key.clone(), guest.clone())).ok_or(NO_CODE)
    }

    pub fn visit(&self, code: &str) -> Res<Visit> {
        let (public, Guest { hello, address, .. }) = self.find(code)?;
        Ok(Visit { name: hello.name, system: hello.system, address, fingerprint: fingerprint(&public) })
    }

    pub fn new_token(&self, welcome: Welcome) -> String {
        let token = random();
        let mut tokens = self.tokens.lock().expect("tokens");
        tokens.retain(|_, (_, since)| since.elapsed() < TOKEN_PATIENCE);
        tokens.insert(sha256_hex(token.as_bytes()), (welcome, Instant::now()));
        token
    }

    fn use_token(&self, token: &str) -> Res<(Welcome, Instant)> {
        const BAD: Fail = (StatusCode::FORBIDDEN, "this token does not exist, was already used, or is too old");
        let token = self.tokens.lock().expect("tokens").remove(&sha256_hex(token.as_bytes())).ok_or(BAD)?;
        (token.1.elapsed() < TOKEN_PATIENCE).then_some(token).ok_or(BAD)
    }
}

/// One home or server has a whole /64 of IPv6 addresses.
fn network(address: &str) -> String {
    match address.parse() {
        Ok(IpAddr::V6(address)) => format!("{:x?}", &address.segments()[..4]),
        _ => address.into(),
    }
}

fn new_code() -> String {
    // 252 is the largest multiple of 28 in a byte. Without this some letters would come more often.
    let letter = || loop {
        let mut byte = [0];
        OsRng.fill_bytes(&mut byte);
        if byte[0] < 252 {
            return ALPHABET[usize::from(byte[0]) % ALPHABET.len()] as char;
        }
    };
    (0..8).map(|_| letter()).collect()
}

/// A machine without an account says hello. It proves that it has the key, because it signs with it.
pub async fn hello(vault: &Vault, public: &str, hello: Hello, address: &str) -> Res<Greeting> {
    if let Some(linked) = linked(vault, public) {
        return Ok(Greeting::Linked(linked));
    }
    match &hello.token {
        None => vault.links.greet(public, hello, address),
        Some(token) => {
            let (welcome, since) = vault.links.use_token(token)?;
            let greeting = let_in(vault, public, welcome.clone()).await.map(Greeting::Linked);
            if greeting.is_err() && linked(vault, public).is_none() {
                // It was not used after all, so the machine can try again.
                vault.links.tokens.lock().expect("tokens").insert(sha256_hex(token.as_bytes()), (welcome, since));
            }
            greeting
        }
    }
}

/// The owner has typed the code and lets the machine in.
pub async fn approve(vault: &Vault, code: &str, welcome: Welcome) -> Res<()> {
    let (public, _) = vault.links.find(code)?;
    let_in(vault, &public, welcome).await?;
    vault.links.guests.lock().expect("guests").remove(&public);
    Ok(())
}

fn linked(vault: &Vault, key: &str) -> Option<Linked> {
    let config = vault.settings.now();
    let (id, _) = config.machines.iter().find(|(_, machine)| machine.public == key && !machine.revoked)?;
    Some(Linked { machine: id.clone(), server: public(&vault.settings.key) })
}

/// The password goes to every machine that may use the app, because restic needs it there.
pub async fn access(vault: &Vault, app: &str) -> Res<Access> {
    let file = vault.password_file(app).map_err(|_| NO_APP)?;
    let password = tokio::fs::read_to_string(file).await.map_err(io)?;
    let config = vault.settings.now();
    // Also those that may not use it any more, because their backups are still there.
    let made: Vec<String> =
        vault.registry.read(app, |book| book.backups.iter().map(|b| b.machine.clone()).collect()).await?;
    let users = config.machines.iter().filter(|(id, _)| config.may_use(id, app) || made.contains(id));
    let keys = |machine: &Machine| [std::slice::from_ref(&machine.public), &machine.earlier[..]].concat();
    Ok(Access { password, trust: users.map(|(id, machine)| (id.clone(), keys(machine))).collect() })
}

/// A machine that comes back under its old name gets a new key, and the old one stops working.
async fn let_in(vault: &Vault, key: &str, Welcome { machine: id, apps }: Welcome) -> Res<Linked> {
    let same_account = |app: &String| account(app) == account(&id);
    if id.split_once('.').is_some_and(|(_, name)| name == UPLOADER) {
        return Err((StatusCode::BAD_REQUEST, "this name is for the uploads of the owner"));
    }
    if !valid_id(&id) || !apps.iter().all(same_account) {
        return Err((StatusCode::BAD_REQUEST, "a machine and its apps belong to one account"));
    }
    vault
        .settings
        .change(vault, |config| {
            if !apps.iter().all(|app| config.apps.contains_key(app)) {
                return Err(NO_APP);
            }
            if config.machines.values().any(|machine| machine.public == key || machine.earlier.iter().any(|k| k == key))
            {
                return Err((StatusCode::CONFLICT, "this key was already used. Make a new one"));
            }
            let mut machine = Machine { public: key.into(), apps, ..Machine::default() };
            if let Some(old) = config.machines.remove(&id) {
                machine.earlier = [old.earlier, vec![old.public]].concat();
                // Without its apps it would stop its backups, and nobody would notice.
                machine.apps.extend(old.apps);
                machine.apps.sort();
                machine.apps.dedup();
            }
            config.machines.insert(id.clone(), machine);
            Ok(())
        })
        .await?;
    for app in vault.settings.now().apps.keys().filter(|app| same_account(app)) {
        vault.registry.change(vault, app, sure(|book| book.welcome(&id))).await?;
    }
    linked(vault, key).ok_or(NO_CODE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello() -> Hello {
        Hello { name: "web".into(), system: "linux".into(), token: None }
    }

    #[tokio::test(start_paused = true)]
    async fn a_code_works_for_10_minutes() {
        let links = Links::default();
        let code = || match links.greet("key", hello(), "1.2.3.4") {
            Ok(Greeting::Code(code)) => code,
            _ => panic!("no code"),
        };
        let first = code();
        assert!(first.len() == 8 && first.bytes().all(|letter| ALPHABET.contains(&letter)), "{first}");
        tokio::time::advance(PATIENCE - Duration::from_secs(1)).await;
        assert!(code() == first && links.find(&first).is_ok());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(links.find(&first).is_err());
        assert_ne!(code(), first);
    }

    #[test]
    fn one_address_cannot_take_all_the_places() {
        let links = Links::default();
        let greet = |n: usize, address: &str| links.greet(&format!("key {n}"), hello(), address).is_ok();
        assert!((0..MOST_FROM_ONE).all(|n| greet(n, "1.1.1.1")));
        assert!(!greet(100, "1.1.1.1") && greet(0, "1.1.1.1"), "those that wait already are answered");
        assert!((0..MOST_FROM_ONE).all(|n| greet(50 + n, &format!("2001:db8:0:1::{n}"))));
        assert!(!greet(60, "2001:db8::1:ffff:0:0:1") && greet(61, "2001:db8:0:2::1"), "a /64 is one address");
        assert!((200..200 + MOST - 2 * MOST_FROM_ONE - 1).all(|n| greet(n, &n.to_string())));
        assert!(!greet(999, "2.2.2.2"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_token_works_once_and_for_an_hour() {
        let links = Links::default();
        let new = || links.new_token(Welcome { machine: "alex.web".into(), apps: vec![] });
        let (first, second) = (new(), new());
        assert!(links.use_token("other").is_err());
        assert!(links.use_token(&first).is_ok() && links.use_token(&first).is_err());
        tokio::time::advance(TOKEN_PATIENCE).await;
        assert!(links.use_token(&second).is_err());
    }
}
