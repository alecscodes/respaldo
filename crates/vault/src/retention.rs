//! Which backups the policy no longer needs. It only looks at when the others were made, never at the
//! current time, so a wrong clock cannot make good backups look old.

use crate::archives;
use respaldo_protocol::{Backup, Finish, Trashed, TrashedBy};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// These stay whatever the policy says.
const LAST_GOOD: usize = 3;

/// How many days, weeks and months keep a backup. Only those that have one count.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    daily: usize,
    weekly: usize,
    monthly: usize,
}

impl Policy {
    /// True when this one may need a backup that `other` does not.
    pub fn keeps_more_than(&self, other: &Self) -> bool {
        self.daily > other.daily || self.weekly > other.weekly || self.monthly > other.monthly
    }
}

impl Default for Policy {
    fn default() -> Self {
        Self { daily: 7, weekly: 4, monthly: 6 }
    }
}

/// The numbers of the backups that belong in the trash, also of those that the policy put there before. Each
/// machine has its own history, because the backup of one machine does not replace that of another. Neither does one
/// of what a restore has overwritten replace a backup that somebody wanted.
pub fn surplus(backups: &[Backup], policy: Policy) -> Vec<u64> {
    let mut machines: BTreeMap<_, Vec<&Backup>> = BTreeMap::new();
    let mine = |b: &&Backup| !matches!(b.trashed, Some(Trashed { by: TrashedBy::Owner, .. }));
    // What somebody uploads is not replaced by the next upload.
    for backup in backups.iter().filter(mine).filter(|b| !archives::is_uploader(&b.machine)) {
        let is_before_restore = Finish::parse(&backup.proof.body).is_some_and(|finish| finish.is_before_restore());
        machines.entry((&backup.machine, is_before_restore)).or_default().push(backup);
    }
    machines.into_values().flat_map(|live| surplus_of(&live, policy)).collect()
}

fn surplus_of(live: &[&Backup], policy: Policy) -> Vec<u64> {
    let good = |b: &&&Backup| Finish::parse(&b.proof.body).is_some_and(|f| !f.warnings);
    let mut needed: HashSet<u64> = live.iter().filter(|b| b.keep).map(|b| b.number).collect();
    needed.extend(live.last().map(|b| b.number));
    needed.extend(live.iter().rev().filter(good).take(LAST_GOOD).map(|b| b.number));
    let mut keep_newest = |count: usize, period: fn(u64) -> u64| {
        let mut newest: Vec<(u64, u64)> = live.iter().rev().map(|b| (period(b.time_ms / DAY_MS), b.number)).collect();
        newest.dedup_by_key(|(period, _)| *period);
        needed.extend(newest.into_iter().take(count).map(|(_, number)| number));
    };
    keep_newest(policy.daily, |day| day);
    keep_newest(policy.weekly, week);
    keep_newest(policy.monthly, month);
    live.iter().map(|b| b.number).filter(|n| !needed.contains(n)).collect()
}

/// Weeks start on Monday. Day 0, 1 January 1970, was a Thursday.
fn week(day: u64) -> u64 {
    (day + 3) / 7
}

/// Months since March of year 0, so that the day a leap year adds comes last. The calendar repeats every 400 years.
fn month(day: u64) -> u64 {
    let days = day + 719_468; // since 1 March of year 0
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    (era * 400 + year) * 12 + (5 * day + 2) / 153
}

#[cfg(test)]
mod tests {
    use super::*;
    use respaldo_protocol::Proof;

    const HOUR_MS: u64 = 60 * 60 * 1000;
    /// Wednesday, 1 January 2025.
    const START_MS: u64 = 20_089 * DAY_MS;

    fn backup(number: u64, time_ms: u64, warnings: bool) -> Backup {
        let body = format!(r#"{{"number":1,"parts":{{"files":"{}"}},"warnings":{warnings}}}"#, "ab".repeat(32));
        let proof = Proof { time_ms, nonce: String::new(), signature: String::new(), body };
        Backup { number, time_ms, machine: "m1".into(), keep: false, trashed: None, proof }
    }

    #[test]
    fn uploads_stay_beside_the_backups_of_a_machine() {
        let mut all: Vec<Backup> = (0..7).map(|n| backup(n, START_MS + n * HOUR_MS, false)).collect();
        for upload in [0, 1, 4, 5] {
            all[upload].machine = "me.upload".into();
        }
        let policy = Policy { daily: 0, weekly: 0, monthly: 0 };
        assert!(surplus(&all, policy).is_empty(), "the last 3 good backups");
        all.push(backup(7, START_MS + 7 * HOUR_MS, false));
        assert_eq!(surplus(&all, policy), [2]);
    }

    #[test]
    fn what_a_restore_overwrote_replaces_no_other_backup() {
        let mut all: Vec<Backup> = (0..8).map(|n| backup(n, START_MS + n * HOUR_MS, false)).collect();
        for before_restore in &mut all[3..] {
            let body = &mut before_restore.proof.body;
            *body = body.replacen('{', r#"{"label":"before a restore","#, 1);
        }
        let policy = Policy { daily: 1, weekly: 0, monthly: 0 };
        assert_eq!(surplus(&all, policy), [3, 4], "the last 3 of each kind stay");
    }

    fn kept(backups: &[Backup], policy: Policy) -> Vec<u64> {
        let surplus = surplus(backups, policy);
        backups.iter().map(|b| b.number).filter(|n| !surplus.contains(n)).collect()
    }

    /// One backup a day at noon, number 0 on 1 January 2025.
    fn daily(days: u64) -> Vec<Backup> {
        (0..days).map(|n| backup(n, START_MS + n * DAY_MS + 12 * HOUR_MS, false)).collect()
    }

    #[test]
    fn a_year_of_daily_backups_becomes_7_days_4_weeks_and_6_months() {
        // 31 December 2025 is day 364, a Wednesday. The Sundays before it are 361, 354 and 347. The
        // months end on 333 (30 November), 303, 272, 242 and 211 (31 July).
        assert_eq!(
            kept(&daily(365), Policy::default()),
            [211, 242, 272, 303, 333, 347, 354, 358, 359, 360, 361, 362, 363, 364]
        );
    }

    #[test]
    fn cleaning_every_day_gives_the_same_as_cleaning_once() {
        let mut backups: Vec<Backup> = vec![];
        for next in daily(800) {
            backups.push(next);
            let surplus = surplus(&backups, Policy::default());
            backups.retain(|b| !surplus.contains(&b.number));
        }
        let numbers: Vec<u64> = backups.iter().map(|b| b.number).collect();
        assert_eq!(numbers, kept(&daily(800), Policy::default()));
    }

    #[test]
    fn each_machine_has_its_own_history() {
        let mut both = daily(30);
        for (n, first) in daily(30).into_iter().enumerate() {
            let time_ms = first.time_ms + HOUR_MS; // always the last one of the day
            both.push(Backup { number: 100 + n as u64, time_ms, machine: "m2".into(), ..first });
        }
        both.sort_by_key(|b| b.time_ms);
        let mut alone = kept(&daily(30), Policy::default());
        alone.extend(alone.clone().iter().map(|n| n + 100));
        let mut kept = kept(&both, Policy::default());
        kept.sort();
        assert_eq!(kept, alone);
    }

    #[test]
    fn the_last_backup_of_a_day_stays() {
        let backups: Vec<Backup> = (0..48).map(|n| backup(n, START_MS + n * HOUR_MS, false)).collect();
        assert_eq!(kept(&backups, Policy::default()), [23, 45, 46, 47]);
    }

    #[test]
    fn the_last_3_good_ones_and_keep_stay_whatever_the_policy_says() {
        let none = Policy { daily: 0, weekly: 0, monthly: 0 };
        let mut backups = daily(20);
        backups[2].keep = true;
        for b in &mut backups[10..] {
            *b = backup(b.number, b.time_ms, true); // since then some files cannot be read
        }
        assert_eq!(kept(&backups, none), [2, 7, 8, 9, 19]);
    }

    #[test]
    fn a_wrong_clock_removes_nothing_that_a_right_one_would_keep() {
        let mut backups = daily(5);
        backups.push(backup(5, START_MS + 9_000 * DAY_MS, false)); // years ahead
        backups.push(backup(6, START_MS + 6 * DAY_MS, false)); // and right again
        assert_eq!(kept(&backups, Policy::default()), [0, 1, 2, 3, 4, 5, 6]);
        backups.extend((7..16).map(|n| backup(n, START_MS + n * DAY_MS, false)));
        assert!(kept(&backups, Policy::default()).ends_with(&[9, 10, 11, 12, 13, 14, 15]));
    }

    #[test]
    fn what_is_in_the_trash_does_not_take_the_place_of_a_good_one() {
        let mut backups = daily(10);
        for b in &mut backups[5..] {
            b.trashed = Some(Trashed { age_ms: 0, by: TrashedBy::Owner });
        }
        assert_eq!(kept(&backups[..5], Policy::default()), [0, 1, 2, 3, 4]);
        assert_eq!(surplus(&backups, Policy::default()), Vec::<u64>::new());
    }

    #[test]
    fn months_follow_the_calendar() {
        // 29 February and 1 March 2024, 31 December 2025 and 1 January 2026, 28 February and 1 March 2100.
        for (last, first) in [(19_782, 19_783), (20_453, 20_454), (47_540, 47_541)] {
            assert_eq!(month(last) + 1, month(first));
            assert_eq!(month(first), month(first + 27));
        }
        assert_eq!(month(20_089 + 365) - month(20_089), 12);
    }
}
