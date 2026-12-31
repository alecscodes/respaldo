//! What a machine signs on every request, and what counts as a backup. Shared by the agent and the vault.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::CString,
    fmt::Display,
    io::Write,
    os::unix::ffi::OsStrExt,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

/// How far apart the clocks of a machine and the vault may be.
pub const WINDOW_MS: u64 = 300_000;
/// How far the time that a machine signed for a backup may be from the time that the vault gives it.
pub const PROOF_WINDOW_MS: u64 = 2 * WINDOW_MS;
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

/// What a machine sends when it wants to back up.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Begin {
    /// The number of its last backup. More than one when it did not hear whether a backup was confirmed.
    pub last: Vec<u64>,
}

/// What a machine sends when a backup is complete: every part of it at once, so that it counts as a whole or not at all.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finish {
    /// Given by the vault at the beginning, so that the machine signs it too.
    pub number: u64,
    /// The restic snapshot of each part, such as `files`.
    pub parts: BTreeMap<String, String>,
    pub label: Option<String>,
    /// Some files could not be read.
    pub warnings: bool,
}

impl Finish {
    /// Both sides use this, because neither of them trusts the other.
    pub fn parse(body: &str) -> Option<Self> {
        let finish: Self = serde_json::from_str(body).ok()?;
        let parts =
            !finish.parts.is_empty() && finish.parts.iter().all(|(name, id)| valid_name(name) && valid_hash(id));
        (parts && finish.label.as_deref().is_none_or(valid_label)).then_some(finish)
    }
}

/// The request that completed a backup, as its machine signed it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proof {
    pub time_ms: u64,
    pub nonce: String,
    pub signature: String,
    /// A [`Finish`], byte for byte as it was sent.
    pub body: String,
}

/// A backup that the vault has confirmed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Backup {
    pub number: u64,
    /// When the vault confirmed it. The clock of a machine can be wrong.
    pub time_ms: u64,
    pub machine: String,
    /// Never removed automatically.
    #[serde(default)]
    pub keep: bool,
    #[serde(default)]
    pub trashed: Option<Trashed>,
    pub proof: Proof,
}

/// A backup in the trash can still be brought back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Trashed {
    /// Counted while the vault runs, so that a wrong clock cannot empty the trash.
    pub age_ms: u64,
    pub by: TrashedBy,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrashedBy {
    Retention,
    Owner,
}

/// Where a machine sends a [`Finish`]. Part of what it signs.
pub fn finish_path(app: &str) -> String {
    format!("/{app}/run/finish")
}

impl Backup {
    /// True when the owner of this key really made this backup, for this app and at this time. The
    /// name of a snapshot is the hash of its content, so the signature covers every file in it.
    pub fn is_signed_by(&self, public: &str, app: &str) -> bool {
        let Proof { time_ms, nonce, signature, body } = &self.proof;
        let (target, body_hash) = (&finish_path(app), &sha256_hex(body.as_bytes()));
        let signed = Signed { method: "POST", target, machine: &self.machine, time_ms: *time_ms, nonce, body_hash };
        // Otherwise a server could offer an old backup as the latest one.
        self.time_ms.abs_diff(*time_ms) <= PROOF_WINDOW_MS && signed.verify(public, signature)
    }
}

/// The disk that holds a folder, in bytes.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Disk {
    /// What this user may still use.
    pub free: u64,
    /// All that this user could use, so without what the system keeps for itself. `df` counts the same way.
    pub total: u64,
}

impl Disk {
    pub fn of(path: &Path) -> std::io::Result<Self> {
        let path = CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: `statvfs` is plain numbers, and both pointers are valid for the whole call.
        let (result, stat) = unsafe {
            let mut stat: libc::statvfs = std::mem::zeroed();
            (libc::statvfs(path.as_ptr(), &mut stat), stat)
        };
        if result != 0 {
            return Err(std::io::Error::last_os_error());
        }
        #[allow(clippy::unnecessary_cast)] // the types differ between systems
        let [free, used, block] = [stat.f_bavail as u64, (stat.f_blocks - stat.f_bfree) as u64, stat.f_frsize as u64];
        Ok(Self { free: free * block, total: (used + free) * block })
    }
}

/// For people, such as "1.5 GB".
pub fn size(bytes: u64) -> String {
    let (mut value, mut unit) = (bytes as f64, 0);
    while value >= 1024.0 && unit < 4 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.*} {}", usize::from(unit > 0 && value < 100.0), ["B", "KB", "MB", "GB", "TB"][unit])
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

/// SHA-256 in lowercase hex.
pub fn valid_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Restic separates labels with commas, and a label is printed in terminals.
pub fn valid_label(label: &str) -> bool {
    (1..=100).contains(&label.chars().count()) && !label.contains(|c: char| c == ',' || c.is_control())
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

    #[test]
    fn a_backup_belongs_to_its_machine_app_and_time() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let public = hex::encode(key.verifying_key().to_bytes());
        let (body, nonce) = ("{}".to_string(), "n".to_string());
        let body_hash = &sha256_hex(b"{}");
        let signature = Signed { target: "/site/run/finish", body_hash, ..request() }.sign(&key);
        let proof = Proof { time_ms: 1, nonce, signature, body };
        let good = Backup { number: 1, time_ms: 600_001, machine: "m1".into(), keep: false, trashed: None, proof };
        assert!(good.is_signed_by(&public, "site"));
        assert!(!good.is_signed_by(&public, "other"));
        assert!(!good.is_signed_by(&hex::encode([8; 32]), "site"));
        assert!(!Backup { time_ms: 600_002, ..good.clone() }.is_signed_by(&public, "site"));
        assert!(!Backup { machine: "m2".into(), ..good.clone() }.is_signed_by(&public, "site"));
        let proof = Proof { body: "{ }".into(), ..good.proof.clone() };
        assert!(!Backup { proof, ..good }.is_signed_by(&public, "site"));
    }

    #[test]
    fn a_backup_is_only_accepted_when_it_is_complete_and_harmless() {
        let id = "ab".repeat(32);
        let parse = |parts: &str, rest: &str| {
            Finish::parse(&format!(r#"{{"number":1,"parts":{{{parts}}},"warnings":false{rest}}}"#))
        };
        let good = parse(&format!(r#""files":"{id}""#), r#","label":"before deploy""#).unwrap();
        assert_eq!((good.parts["files"].as_str(), good.label.as_deref()), (id.as_str(), Some("before deploy")));
        for (parts, rest) in [
            ("", ""),
            (r#""files":"abc""#, ""),
            (&format!(r#""../x":"{id}""#), ""),
            (&format!(r#""files":"{id}""#), r#","label":"""#),
            (&format!(r#""files":"{id}""#), r#","label":"a,b""#),
            (&format!(r#""files":"{id}""#), r#","label":"\u001b[2J""#),
            (&format!(r#""files":"{id}""#), r#","keep":true"#),
        ] {
            assert_eq!(parse(parts, rest), None, "{parts} {rest}");
        }
    }

    #[test]
    fn sizes_are_readable() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(1536), "1.5 KB");
        assert_eq!(size(214 << 20), "214 MB");
        assert_eq!(size(3 << 30), "3.0 GB");
    }
}
