//! Who is calling, and may they touch this app?

use crate::{Fail, Res, Vault, deny};
use axum::http::{StatusCode, request::Parts};
use respaldo_protocol::{H_BODY, H_MACHINE, H_NONCE, H_SIGNATURE, H_TIME, Signed, WINDOW_MS, now_ms};
use std::{
    collections::{BTreeSet, HashMap},
    sync::Mutex,
};

pub struct Caller {
    pub machine: String,
    /// What the machine signed for the body. The store checks it while receiving.
    pub body_hash: String,
    pub time_ms: u64,
    pub nonce: String,
    pub signature: String,
}

/// Enough for 160 requests a second from one machine. A machine that sends more only slows itself down.
const MOST_NONCES: usize = 100_000;
const NONCE_LENGTH: usize = 32;

/// One-time numbers each machine already used, after the time they were signed.
#[derive(Default)]
pub struct Nonces(Mutex<HashMap<String, BTreeSet<(u64, String)>>>);

impl Nonces {
    fn claim(&self, machine: &str, nonce: &str, time: u64, now: u64) -> Res<()> {
        let mut machines = self.0.lock().expect("nonce table");
        let seen = machines.entry(machine.into()).or_default();
        while seen.first().is_some_and(|(time, _)| time + WINDOW_MS < now) {
            seen.pop_first(); // too old to be accepted again
        }
        let number = (time, nonce.to_string());
        if seen.contains(&number) {
            return Err(deny("already used"));
        }
        if seen.len() >= MOST_NONCES {
            return Err((StatusCode::SERVICE_UNAVAILABLE, "too many requests, try again later"));
        }
        seen.insert(number);
        Ok(())
    }
}

pub fn check(vault: &Vault, request: &Parts, app: &str) -> Res<Caller> {
    const UNSIGNED: Fail = deny("not signed");
    let header = |name| request.headers.get(name).and_then(|v| v.to_str().ok()).ok_or(UNSIGNED);
    let (id, nonce, body_hash) = (header(H_MACHINE)?, header(H_NONCE)?, header(H_BODY)?);
    if nonce.len() != NONCE_LENGTH {
        return Err(UNSIGNED);
    }
    let time_ms = header(H_TIME)?.parse().map_err(|_| UNSIGNED)?;
    let machine = vault.config.machines.get(id).ok_or(deny("unknown machine"))?;
    let target = &request.uri.to_string();
    let signed = Signed { method: request.method.as_str(), target, machine: id, time_ms, nonce, body_hash };
    let signature = header(H_SIGNATURE)?;
    if !signed.verify(&machine.public, signature) {
        return Err(deny("bad signature"));
    }
    if !machine.apps.iter().any(|a| a == app) {
        return Err(deny("not an app of this machine"));
    }
    let now = now_ms();
    if time_ms.abs_diff(now) > WINDOW_MS {
        return Err(deny("too old, or the clock of the machine is wrong"));
    }
    // One-time numbers live in memory, so nothing signed before the start can be trusted. The real
    // agent signs again when it sees this code. Someone who copied the request cannot.
    if time_ms < vault.started {
        return Err((StatusCode::TOO_EARLY, "sign again"));
    }
    vault.nonces.claim(id, nonce, time_ms, now)?;
    Ok(Caller {
        machine: id.into(),
        body_hash: body_hash.into(),
        time_ms,
        nonce: nonce.into(),
        signature: signature.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_works_once_per_machine() {
        let nonces = Nonces::default();
        assert_eq!(nonces.claim("m1", "a", 1, 1), Ok(()));
        assert_eq!(nonces.claim("m1", "a", 1, 1), Err(deny("already used")));
        assert_eq!(nonces.claim("m2", "a", 1, 1), Ok(()));
    }

    #[test]
    fn a_flood_from_one_machine_does_not_touch_the_others() {
        let nonces = Nonces::default();
        for i in 0..100_000 {
            assert_eq!(nonces.claim("m1", &i.to_string(), 1, 1), Ok(()));
        }
        assert_eq!(nonces.claim("m1", "one more", 1, 1).unwrap_err().0, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(nonces.claim("m1", "0", 1, 1), Err(deny("already used")));
        assert_eq!(nonces.claim("m2", "one more", 1, 1), Ok(()));
        let later = 1 + 300_001;
        assert_eq!(nonces.claim("m1", "one more", later, later), Ok(()));
    }
}
