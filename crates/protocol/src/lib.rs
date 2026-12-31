//! What a machine signs on every request. Shared by the agent and the vault.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};
use std::{
    fmt::Display,
    io::Write,
    time::{SystemTime, UNIX_EPOCH},
};

/// How far apart the clocks of a machine and the vault may be.
pub const WINDOW_MS: u64 = 300_000;
/// Restic packs are about 16 MB. Anything near this limit is not a backup.
pub const MAX_BODY: usize = 256 << 20;

/// What everyone has to accept before they use Respaldo.
pub const TERMS: &str = concat!(include_str!("../../../LICENSE"), "\n---\n\n", include_str!("../../../DISCLAIMER.md"));

pub const H_MACHINE: &str = "x-respaldo-machine";
pub const H_TIME: &str = "x-respaldo-time";
pub const H_NONCE: &str = "x-respaldo-nonce";
pub const H_BODY: &str = "x-respaldo-body";
pub const H_SIGNATURE: &str = "x-respaldo-signature";

/// Everything the signature covers.
pub struct Signed<'a> {
    pub method: &'a str,
    /// Path and query, exactly as sent.
    pub target: &'a str,
    pub machine: &'a str,
    pub time_ms: u64,
    pub nonce: &'a str,
    /// SHA-256 in lowercase hex.
    pub body_hash: &'a str,
}

impl Signed<'_> {
    fn message(&self) -> Vec<u8> {
        let time = self.time_ms.to_string();
        let mut out = b"respaldo-req-v1".to_vec();
        // Lengths are included so that two different requests can never produce the same message.
        for part in [self.method, self.target, self.machine, &time, self.nonce, self.body_hash] {
            out.extend((part.len() as u32).to_be_bytes());
            out.extend(part.as_bytes());
        }
        out
    }

    pub fn sign(&self, key: &SigningKey) -> String {
        hex::encode(key.sign(&self.message()).to_bytes())
    }

    /// Checks a hex signature against a hex public key. Malformed input is just a bad signature.
    pub fn verify(&self, public: &str, signature: &str) -> bool {
        let Some(key) = array::<32>(public).and_then(|k| VerifyingKey::from_bytes(&k).ok()) else {
            return false;
        };
        array::<64>(signature).is_some_and(|s| key.verify_strict(&self.message(), &Signature::from_bytes(&s)).is_ok())
    }
}

/// Like `println!`, which panics when the disk is full or the terminal is gone. A backup that is done must
/// not be reported as failed because of that.
pub fn say(text: impl Display) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

/// The same for problems.
pub fn warn(text: impl Display) {
    let _ = writeln!(std::io::stderr(), "{text}");
}

fn array<const N: usize>(text: &str) -> Option<[u8; N]> {
    hex::decode(text).ok()?.try_into().ok()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Names that are safe as a folder and as a URL segment.
pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with('-')
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request<'a>() -> Signed<'a> {
        Signed { method: "POST", target: "/site/data/ab", machine: "m1", time_ms: 1, nonce: "n", body_hash: "b" }
    }

    #[test]
    fn every_field_is_covered_by_the_signature() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let public = hex::encode(key.verifying_key().to_bytes());
        let signature = request().sign(&key);
        assert!(request().verify(&public, &signature));
        for changed in [
            Signed { method: "GET", ..request() },
            Signed { target: "/other/data/ab", ..request() },
            Signed { machine: "m2", ..request() },
            Signed { time_ms: 2, ..request() },
            Signed { nonce: "o", ..request() },
            Signed { body_hash: "c", ..request() },
        ] {
            assert!(!changed.verify(&public, &signature));
        }
    }

    #[test]
    fn moving_bytes_between_fields_changes_the_message() {
        let a = Signed { machine: "ab", nonce: "c", ..request() };
        let b = Signed { machine: "a", nonce: "bc", ..request() };
        assert_ne!(a.message(), b.message());
    }

    #[test]
    fn malformed_keys_and_signatures_are_refused() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let public = hex::encode(key.verifying_key().to_bytes());
        for (public, signature) in [("", ""), (public.as_str(), "zz"), ("00", &request().sign(&key)), (&public, "é")] {
            assert!(!request().verify(public, signature));
        }
    }

    #[test]
    fn names_cannot_leave_their_folder() {
        for good in ["site", "my-site-2", "a"] {
            assert!(valid_name(good), "{good}");
        }
        for bad in ["", ".", "..", "a/b", "A", "-x", "a b", "ă", &"a".repeat(65)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }
}
