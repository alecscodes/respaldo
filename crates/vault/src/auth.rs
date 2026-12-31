//! Who is calling, and may they touch this app?

use crate::{Fail, Res, Vault, deny};
use axum::http::{HeaderMap, Method, StatusCode};
use respaldo_protocol::{H_BODY, H_MACHINE, H_NONCE, H_SIGNATURE, H_TIME, Signed, WINDOW_MS, now_ms};
use std::{collections::HashMap, sync::Mutex};

pub struct Caller {
    pub machine: String,
    /// The hash the machine signed for the body. The store checks it while receiving.
    pub body: String,
}

/// One-time numbers already seen, with the time they were signed.
#[derive(Default)]
pub struct Nonces(Mutex<HashMap<(String, String), u64>>);

impl Nonces {
    /// False if this machine already used this number.
    fn claim(&self, machine: &str, nonce: &str, time: u64, now: u64) -> bool {
        let mut seen = self.0.lock().expect("nonce table");
        if seen.len() >= 50_000 {
            seen.retain(|_, t| t.abs_diff(now) <= WINDOW_MS);
        }
        seen.insert((machine.into(), nonce.into()), time).is_none()
    }
}

pub fn check(vault: &Vault, method: &Method, target: &str, app: &str, headers: &HeaderMap) -> Res<Caller> {
    const UNSIGNED: Fail = deny("not signed");
    let header = |name| headers.get(name).and_then(|v| v.to_str().ok()).ok_or(UNSIGNED);
    let (id, nonce, body) = (header(H_MACHINE)?, header(H_NONCE)?, header(H_BODY)?);
    let time_ms = header(H_TIME)?.parse().map_err(|_| UNSIGNED)?;
    let machine = vault.config.machines.get(id).ok_or(deny("unknown machine"))?;
    let signed = Signed { method: method.as_str(), target, machine: id, time_ms, nonce, body };
    if !signed.verify(&machine.public, header(H_SIGNATURE)?) {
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
    if !vault.nonces.claim(id, nonce, time_ms, now) {
        return Err(deny("already used"));
    }
    Ok(Caller { machine: id.into(), body: body.into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_works_once_per_machine() {
        let nonces = Nonces::default();
        assert!(nonces.claim("m1", "a", 1, 1));
        assert!(!nonces.claim("m1", "a", 1, 1));
        assert!(nonces.claim("m2", "a", 1, 1));
    }
}
