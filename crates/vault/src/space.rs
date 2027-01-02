//! How much space an app uses, and when that needs the attention of the owner.

use crate::{Res, Vault, io, registry::Held, runs::restic, store};
use anyhow::{Context, anyhow};
use axum::http::StatusCode;
use respaldo_protocol::{Disk, MAX_BODY, account, size};
use serde::{Deserialize, Serialize};

const MB: u64 = 1 << 20;

#[derive(Clone, Serialize)]
pub struct Space {
    pub used: u64,
    limit: Option<u64>,
    #[serde(skip)]
    disk: Disk,
    #[serde(skip)]
    reserve: u64,
}

/// Something that the owner should know.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Notice {
    /// Stays the same while the text may change.
    pub kind: &'static str,
    pub text: String,
}

/// What deleting one backup would free.
#[derive(Serialize)]
pub struct Gain {
    backup: u64,
    keep: bool,
    trashed: bool,
    frees: u64,
}

impl Space {
    /// True when the vault has to make room, and when it cannot, the owner has to decide.
    pub fn over(&self) -> bool {
        self.limit.is_some_and(|limit| self.used > limit) || self.disk.free < self.reserve
    }

    /// What the owner should know, if anything.
    pub fn notice(&self) -> Option<Notice> {
        let notice = |kind, text| Some(Notice { kind, text });
        let Self { used, limit, disk, reserve } = self;
        let percent = |part: u64, whole: u64| (part as f64 / whole.max(1) as f64 * 100.0) as u64;
        // The same words from 80 to 89 and from 90 to 100, so that each of them is logged once.
        let step = |percent: u64| if percent >= 90 { 90 } else { 80 };
        let of_disk = percent(disk.total.saturating_sub(disk.free), disk.total);
        if disk.free < *reserve {
            let text = format!(
                "the disk of the server is full: it keeps its last {} for itself and takes no new backups. Delete \
                 backups or add space",
                size(*reserve)
            );
            return notice("disk-full", text);
        }
        if let Some(limit) = limit {
            let of_limit = percent(*used, *limit);
            if used > limit {
                let text = format!(
                    "the backups use more than their limit of {}. The server deletes what it can. If this message stays, \
                     raise the limit or choose what to delete",
                    size(*limit)
                );
                return notice("over-limit", text);
            }
            if of_limit >= 80 {
                let text = format!("the backups use over {}% of their limit of {}", step(of_limit), size(*limit));
                return notice("near-limit", text);
            }
        }
        if of_disk >= 80 {
            return notice("disk-low", format!("the disk of the server is over {}% full", step(of_disk)));
        }
        None
    }
}

pub async fn measure(vault: &Vault, app: &str) -> std::io::Result<Space> {
    let (repo, data) = (vault.repo(app), vault.data.clone());
    let (used, disk) = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
        let files = if repo.exists() { store::walk(repo)? } else { vec![] };
        Ok((files.iter().map(|(_, size)| size).sum(), Disk::of(&data)?))
    })
    .await??;
    let config = vault.settings.now();
    let own = vault.registry.read(app, |book| book.choice.limit_mb).await.ok().flatten();
    let limit = own.or(config.limit_mb).map(|limit| limit.saturating_mul(MB));
    let space = Space { used, limit, disk, reserve: reserve(vault, &disk) };
    vault.spaces.lock().expect("spaces").insert(app.into(), space.clone());
    Ok(space)
}

/// What the vault keeps for itself. A small disk should not be all reserve.
pub fn reserve(vault: &Vault, disk: &Disk) -> u64 {
    vault.settings.now().reserve_mb.map_or_else(|| (disk.total / 20).min(5 << 30), |reserve| reserve.saturating_mul(MB))
}

/// Refuses data while there is still room for what the vault itself has to write, such as while deleting.
pub fn require_reserve(vault: &Vault) -> Res<()> {
    let disk = Disk::of(&vault.data).map_err(io)?;
    if disk.free < reserve(vault, &disk) {
        return Err((StatusCode::INSUFFICIENT_STORAGE, "the server has almost no space left and takes no new backups"));
    }
    Ok(())
}

/// The admin of the server decides how much an account may use. Unlike the limit of an app, which its owner can
/// raise, this one stops new data.
pub fn require_account(vault: &Vault, app: &str) -> Res<()> {
    let config = vault.settings.now();
    let Some(limit) = account(app).and_then(|name| config.accounts.get(name)) else { return Ok(()) };
    let is_theirs = |id: &str| account(id) == account(app);
    let arriving = vault.arriving.lock().expect("arriving");
    let arriving: u64 = arriving.iter().filter(|(id, _)| is_theirs(id)).map(|(_, size)| size).sum();
    let spaces = vault.spaces.lock().expect("spaces");
    let used: u64 = spaces.iter().filter(|(id, _)| is_theirs(id)).map(|(_, space)| space.used).sum();
    if used + arriving > limit.saturating_mul(MB) {
        return Err((StatusCode::INSUFFICIENT_STORAGE, "this account uses more space than the server allows"));
    }
    Ok(())
}

/// Counts new data until the space is measured again.
pub fn grew(vault: &Vault, app: &str, size: u64) {
    if let Some(space) = vault.spaces.lock().expect("spaces").get_mut(app) {
        space.used = space.used.saturating_add(size);
    }
}

/// Data that is on its way. It counts from the start, otherwise many files at once could fill the disk beyond the limit
/// of the account. Not in [`Space`], because that is measured again meanwhile.
pub struct Arriving<'a> {
    vault: &'a Vault,
    app: &'a str,
    size: u64,
}

impl<'a> Arriving<'a> {
    pub fn new(vault: &'a Vault, app: &'a str, size: u64) -> Res<Self> {
        if size > MAX_BODY as u64 {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, "too large"));
        }
        *vault.arriving.lock().expect("arriving").entry(app.into()).or_default() += size;
        Ok(Self { vault, app, size })
    }
}

/// Also when the connection is lost.
impl Drop for Arriving<'_> {
    fn drop(&mut self) {
        if let Some(size) = self.vault.arriving.lock().expect("arriving").get_mut(self.app) {
            *size -= self.size;
        }
    }
}

/// What each backup would free, the most first. Backups share data, so this is less than what a backup holds.
pub async fn gains(vault: &Vault, app: &str) -> anyhow::Result<Vec<Gain>> {
    let backups = vault.registry.held(app).await.map_err(|(_, why)| anyhow!(why))?;
    let raw_size = async |without: Option<u64>| {
        let ids: Vec<&str> = backups
            .iter()
            .filter(|b| Some(b.number) != without)
            .flat_map(|b| b.parts.values())
            .map(String::as_str)
            .collect();
        if ids.is_empty() {
            return Ok(0); // restic would count all snapshots
        }
        #[derive(Deserialize)]
        struct Stats {
            total_size: u64,
        }
        let args = ["stats", "--no-lock", "--json", "--mode", "raw-data"];
        let output = restic(vault, app, &[&args[..], &ids].concat()).await?;
        anyhow::Ok(serde_json::from_slice::<Stats>(&output).context("restic gave no size")?.total_size)
    };
    let all = raw_size(None).await?;
    let mut gains = vec![];
    for &Held { number, keep, trashed, .. } in &backups {
        let frees = all.saturating_sub(raw_size(Some(number)).await?);
        gains.push(Gain { backup: number, keep, trashed, frees });
    }
    gains.sort_by_key(|gain| std::cmp::Reverse(gain.frees));
    Ok(gains)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    fn space(used: u64, limit: Option<u64>, free: u64) -> Space {
        Space {
            used: used * GB,
            limit: limit.map(|gb| gb * GB),
            disk: Disk { free: free * GB, total: 100 * GB },
            reserve: 5 * GB,
        }
    }

    #[test]
    fn it_warns_at_80_and_90_percent_and_then_asks_for_a_decision() {
        let notice =
            |used, limit, free| space(used, limit, free).notice().map(|notice| notice.text).unwrap_or_default();
        assert_eq!(notice(79, Some(100), 50), "");
        assert_eq!(notice(80, Some(100), 50), "the backups use over 80% of their limit of 100 GB");
        assert_eq!(notice(89, Some(100), 50), notice(80, Some(100), 50));
        assert_eq!(notice(100, Some(100), 50), "the backups use over 90% of their limit of 100 GB");
        assert!(notice(101, Some(100), 50).contains("choose what to delete"));
        assert_eq!(notice(101, None, 21), "");
        assert_eq!(notice(1, None, 20), "the disk of the server is over 80% full");
        assert_eq!(notice(1, Some(100), 10), "the disk of the server is over 90% full");
        assert!(notice(1, None, 4).contains("takes no new backups"));
    }

    #[test]
    fn the_vault_makes_room_only_when_it_has_to() {
        assert!(!space(100, Some(100), 5).over());
        assert!(space(101, Some(100), 50).over());
        assert!(space(1, None, 4).over());
    }
}
