//! What needs the attention of a user, and when to say so. Only rules: nothing here asks the vault or the database.

use std::fmt::Write;

use laravel::time::civil::Time;
use laravel::time::tz::TimeZone;
use laravel::time::{Timestamp, Weekday, ZonedDateTime};
use serde::Serialize;

use crate::models::{Problem, ProblemKind, User};
use crate::services::messenger::Message;
use crate::services::vault::{ARCHIVES, App, Backup, Offsite, Overview, moment, short_name};

const MINUTE_MS: i64 = 60 * 1000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;
/// The part of the server that all accounts share.
const SERVER: &str = "server";

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Finding {
    pub kind: ProblemKind,
    pub about: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AppState {
    Done,
    Warnings,
    Failed,
    Missing,
    Recording,
}

impl AppState {
    fn word(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Warnings => "done with warnings",
            Self::Failed => "failed",
            Self::Missing => "missing",
            Self::Recording => "recording now",
        }
    }
}

impl ProblemKind {
    /// Something that happened, and not something that lasts. It is said once.
    pub fn is_event(self) -> bool {
        matches!(self, Self::NewMachine | Self::AppRemoved)
    }

    fn is_urgent(self) -> bool {
        let kinds = [Self::CopiedKey, Self::Damaged, Self::ManyChanges, Self::DiskFull];
        self.is_event() || kinds.contains(&self)
    }

    /// For the message that a problem is over.
    pub fn over(self) -> &'static str {
        match self {
            Self::Missed => "Backups are made again.",
            Self::Failed => "The backup worked again.",
            Self::Incomplete => "The last backup is complete.",
            Self::Silent => "The machine is back.",
            Self::OverLimit | Self::NearLimit | Self::DiskFull | Self::DiskLow => "There is enough space again.",
            Self::CopiedKey => "The alarm about a copied key is over.",
            Self::Damaged | Self::ManyChanges => "The alarm is over, and old backups are deleted again.",
            Self::OffsiteFailed | Self::OffsiteOld => "The off-site copy works again.",
            Self::VaultUnreachable => "The vault answers again.",
            Self::NewMachine | Self::AppRemoved => "",
        }
    }

    /// The names that the vault gives to its notices. One that a later vault adds is shown on the pages only.
    fn of_notice(kind: &str) -> Option<Self> {
        match kind {
            "disk-full" => Some(Self::DiskFull),
            "disk-low" => Some(Self::DiskLow),
            "over-limit" => Some(Self::OverLimit),
            "near-limit" => Some(Self::NearLimit),
            "copied-key" => Some(Self::CopiedKey),
            "damaged" => Some(Self::Damaged),
            "many-changes" => Some(Self::ManyChanges),
            _ => None,
        }
    }
}

/// Everything that is wrong now with the apps and machines of a user.
pub fn find(overview: &Overview, user: &User, now: Timestamp) -> Vec<Finding> {
    let mut findings = vec![];
    // The disk is the same for all apps. An administrator can have none, and is the one who can do something about it.
    let all = overview
        .apps
        .iter()
        .filter(|app| user.is_admin || is_own(&app.id, user));
    for notice in all.flat_map(|app| &app.notices) {
        if let Some(kind) = ProblemKind::of_notice(&notice.kind).filter(|kind| is_shared(*kind)) {
            add(&mut findings, kind, SERVER, sentence(&notice.text));
        }
    }
    for app in own_apps(overview, user) {
        find_in_app(app, overview, user, now, &mut findings);
    }
    for machine in overview
        .machines
        .iter()
        .filter(|machine| is_own(&machine.id, user) && !machine.revoked)
    {
        findings.push(Finding {
            kind: ProblemKind::NewMachine,
            about: format!("{} {}", machine.id, machine.fingerprint),
            text: "A new machine was linked. If you do not know this fingerprint, revoke the machine now.".to_owned(),
        });
        // The vault does not know this for one on which cron never ran, or after it was put back from the off-site copy.
        let heard_ms = machine.reported_ms.or(machine.seen_ms).unwrap_or(overview.started_ms);
        if now.as_millisecond() - heard_ms > DAY_MS {
            findings.push(Finding {
                kind: ProblemKind::Silent,
                about: machine.id.clone(),
                text: format!(
                    "Nothing was heard from this machine since {}. Is it on, and is cron running?",
                    at(heard_ms, user)
                ),
            });
        }
    }
    if let Some(copy) = overview.offsite.as_ref().filter(|_| user.is_admin) {
        findings.extend(find_in_offsite(copy, user, now));
    }
    findings
}

/// Only the administrator can do something about these.
fn find_in_offsite(copy: &Offsite, user: &User, now: Timestamp) -> Option<Finding> {
    let (kind, text) = if let Some(problem) = &copy.problem {
        let text = format!(
            "The off-site copy failed, and is tried again every hour: {}",
            sentence(problem)
        );
        (ProblemKind::OffsiteFailed, text)
    } else {
        // Before the first full copy is done there is no time, and a problem as soon as something goes wrong.
        let last_ms = copy
            .last_ms
            .filter(|last_ms| now.as_millisecond() - last_ms > 2 * DAY_MS)?;
        let text = format!(
            "The last full off-site copy is from {}. It should be made every day.",
            at(last_ms, user)
        );
        (ProblemKind::OffsiteOld, text)
    };
    Some(Finding {
        kind,
        about: SERVER.to_owned(),
        text,
    })
}

/// The copy of the panel itself goes with the off-site copy. It is made every hour.
pub fn find_in_panel_copy(
    overview: &Overview,
    copied_at: Option<Timestamp>,
    user: &User,
    now: Timestamp,
) -> Option<Finding> {
    let copied_ms = copied_at.map_or(overview.started_ms, Timestamp::as_millisecond);
    let is_old = now.as_millisecond() - copied_ms > DAY_MS;
    (user.is_admin && overview.offsite.is_some() && is_old).then(|| Finding {
        kind: ProblemKind::OffsiteOld,
        about: "panel".to_owned(),
        text:
            "The panel has not been copied for more than a day. Run respaldo-panel panel:copy on the server to see why."
                .to_owned(),
    })
}

pub fn is_running(overview: &Overview, app: &str) -> bool {
    overview
        .apps
        .iter()
        .any(|known| known.id == app && known.running.is_some())
}

fn is_own(id: &str, user: &User) -> bool {
    id.split_once('.').is_some_and(|(account, _)| account == user.name)
}

fn own_apps<'a>(overview: &'a Overview, user: &User) -> impl Iterator<Item = &'a App> {
    overview.apps.iter().filter(|app| is_own(&app.id, user))
}

fn is_shared(kind: ProblemKind) -> bool {
    matches!(kind, ProblemKind::DiskFull | ProblemKind::DiskLow)
}

/// Two machines can have the same problem with one app, and it is said only once.
fn add(findings: &mut Vec<Finding>, kind: ProblemKind, about: &str, text: String) {
    if !findings
        .iter()
        .any(|finding| finding.kind == kind && finding.about == about)
    {
        findings.push(Finding {
            kind,
            about: about.to_owned(),
            text,
        });
    }
}

fn find_in_app(app: &App, overview: &Overview, user: &User, now: Timestamp, findings: &mut Vec<Finding>) {
    let mut add = |kind, text| add(findings, kind, &app.id, text);
    if app.backups.removed_ms.is_some() {
        let text = "The app was removed. Its backups are deleted 7 days later. Until then you can bring it back.";
        return add(ProblemKind::AppRemoved, text.to_owned());
    }
    for notice in &app.notices {
        if let Some(kind) = ProblemKind::of_notice(&notice.kind).filter(|kind| !is_shared(*kind)) {
            add(kind, sentence(&notice.text));
        }
    }
    let last = app.backups.last.as_ref();
    // A machine that somebody broke into can also say something about an app that is not its own.
    let machines = || {
        let all = overview.machines.iter();
        all.filter(|machine| !machine.revoked && machine.apps.contains(&app.id))
    };
    for machine in machines() {
        let Some(report) = machine.report.as_ref().and_then(|report| report.apps.get(&app.id)) else {
            continue;
        };
        let name = short_name(&machine.id);
        if report.failures > 0 {
            let times = if report.failures == 1 {
                "The last try"
            } else {
                "Several tries in a row"
            };
            let text = format!("{times} on {name} failed. Run respaldo status on that machine to see why.");
            add(ProblemKind::Failed, text);
        } else if app.running.as_ref() != Some(&machine.id)
            && is_missed(report.next, report.late, &machine.id, last, now)
        {
            let last = last.map_or("There is none yet.".to_owned(), |last| {
                format!("The last one is from {}.", at(last.time_ms, user))
            });
            let mut text = format!("{name} did not make its backup in time. {last}");
            if let Some(reported_ms) = machine.reported_ms.filter(|time| is_cron_late(*time, now)) {
                let _ = write!(text, " Cron has not run there since {}.", at(reported_ms, user));
            }
            add(ProblemKind::Missed, text);
        }
    }
    let is_reported = machines().any(|machine| match &machine.report {
        Some(report) => report.apps.contains_key(&app.id),
        // The vault forgets the reports when it is put back from the off-site copy, and cron runs every 5 minutes.
        None => machine.reported_ms.is_none() && now.as_millisecond() - overview.started_ms < HOUR_MS,
    });
    if let Some(last) = last.filter(|last| now.as_millisecond() - last.time_ms > DAY_MS + HOUR_MS)
        && !app.backups.choice.at.is_empty()
        && app.running.is_none()
        && !is_reported
    {
        let text = format!(
            "No machine says that it still backs up this app. The last backup is from {}. If that is right, take away \
             its times.",
            at(last.time_ms, user)
        );
        add(ProblemKind::Missed, text);
    }
    if last.is_some_and(|last| last.warnings) {
        let text = "The last backup is there, but some files could not be read. Run respaldo status on the machine to see which.";
        add(ProblemKind::Incomplete, text.to_owned());
    }
}

/// Cron runs every 5 minutes, so it left out at least two times.
fn is_cron_late(reported_ms: i64, now: Timestamp) -> bool {
    now.as_millisecond() - reported_ms > 15 * MINUTE_MS
}

/// True more than an hour after a backup should have been made. A machine that is off cannot say that it is late, so
/// the time it gave in its last report counts too.
fn is_missed(next: Option<i64>, late: bool, machine: &str, last: Option<&Backup>, now: Timestamp) -> bool {
    let made_since = |moment_ms| last.is_some_and(|last| last.machine == machine && last.time_ms >= moment_ms);
    let next_ms = next.map(|seconds| seconds.saturating_mul(1000));
    late || next_ms.is_some_and(|next_ms| now.as_millisecond() - HOUR_MS > next_ms && !made_since(next_ms))
}

pub fn state(app: &App, findings: &[Finding]) -> AppState {
    let has = |kind| {
        findings
            .iter()
            .any(|finding| finding.kind == kind && finding.about == app.id)
    };
    match &app.backups.last {
        _ if app.running.is_some() => AppState::Recording,
        _ if has(ProblemKind::Failed) => AppState::Failed,
        _ if has(ProblemKind::Missed) => AppState::Missing,
        None => AppState::Missing,
        Some(last) if last.warnings => AppState::Warnings,
        Some(_) => AppState::Done,
    }
}

/// True when a user should hear about a problem now.
pub fn is_due(problem: &Problem, critical_apps: &[String], is_quiet: bool, now: Timestamp) -> bool {
    let is_urgent = match problem.kind {
        ProblemKind::Failed | ProblemKind::Missed => {
            critical_apps.iter().any(|name| name == short_name(&problem.about))
        }
        ProblemKind::VaultUnreachable => !critical_apps.is_empty(),
        kind => kind.is_urgent(),
    };
    // The job runs every 5 minutes, so a full day would move the reminder a little later every day.
    let is_reminder_due = |told_at: Timestamp| (now - told_at).as_hours() >= 23;
    match problem.told_at {
        _ if problem.solved_at.is_some() => !is_quiet,
        _ if problem.snoozed_until.is_some_and(|until| until > now) => false,
        None => is_urgent || !is_quiet,
        Some(told_at) => !problem.kind.is_event() && !is_quiet && is_reminder_due(told_at),
    }
}

pub fn vault_unreachable() -> Finding {
    let text = "The vault does not answer. No backup can be made until it does.";
    Finding {
        kind: ProblemKind::VaultUnreachable,
        about: SERVER.to_owned(),
        text: text.to_owned(),
    }
}

/// What a user is told about problems that are due.
pub fn message(due: &[Problem], findings: &[Finding]) -> Message {
    let line = |problem: &Problem| {
        let finding = findings
            .iter()
            .find(|finding| finding.kind == problem.kind && finding.about == problem.about);
        let text = finding.map_or(problem.kind.over(), |finding| &finding.text);
        format!("{}: {text}", short_name(&problem.about))
    };
    let open = due.iter().filter(|problem| problem.solved_at.is_none()).count();
    let title = match open {
        0 => "Respaldo: solved".to_owned(),
        1 => "Respaldo: 1 thing to look at".to_owned(),
        _ => format!("Respaldo: {open} things to look at"),
    };
    Message {
        title,
        text: due.iter().map(line).collect::<Vec<_>>().join("\n"),
    }
}

/// Every Monday from 08:00, after the quiet hours, also when all is well: then somebody who hears nothing knows that
/// something is wrong.
pub fn is_summary_due(user: &User, now: Timestamp) -> bool {
    let time = local(now, user);
    let was_sent_today = user
        .summary_sent_at
        .is_some_and(|sent_at| local(sent_at, user).date() == time.date());
    time.weekday() == Weekday::Monday && time.hour() >= 8 && !is_quiet_now(user, now) && !was_sent_today
}

pub fn summary(overview: &Overview, user: &User, findings: &[Finding]) -> Message {
    // The vault makes the app for uploads with the first one, before there is anything in it.
    let is_unused = |app: &App| short_name(&app.id) == ARCHIVES && app.backups.count == 0;
    let apps: Vec<&App> = own_apps(overview, user)
        .filter(|app| app.backups.removed_ms.is_none() && !is_unused(app))
        .collect();
    let is_good = |app: &&&App| matches!(state(app, findings), AppState::Done | AppState::Recording);
    let good = apps.iter().filter(is_good).count();
    let line = |app: &&App| {
        let last = app
            .backups
            .last
            .as_ref()
            .map_or("none yet".to_owned(), |last| at(last.time_ms, user));
        format!(
            "{}: {}, last backup {last}",
            short_name(&app.id),
            state(app, findings).word()
        )
    };
    let title = if good == apps.len() {
        "all is well"
    } else {
        "not all is well"
    };
    let mut lines = vec![format!("{good} of {} apps have a good backup.", apps.len())];
    lines.extend(apps.iter().map(line));
    Message {
        title: format!("Respaldo this week: {title}"),
        text: lines.join("\n"),
    }
}

pub fn is_quiet_now(user: &User, now: Timestamp) -> bool {
    let time = |text: &str| Time::strptime("%H:%M", text).unwrap_or_default();
    is_quiet(time(&user.quiet_from), time(&user.quiet_until), local(now, user).time())
}

/// `from` can be later than `until`, because a night has two dates.
pub fn is_quiet(from: Time, until: Time, time: Time) -> bool {
    if from <= until {
        (from..until).contains(&time)
    } else {
        time >= from || time < until
    }
}

/// A moment on the clock of the user.
pub fn local(moment: Timestamp, user: &User) -> ZonedDateTime {
    moment
        .in_tz(&user.time_zone)
        .unwrap_or_else(|_| moment.to_zoned_datetime(TimeZone::UTC))
}

pub fn at(time_ms: i64, user: &User) -> String {
    local(moment(time_ms), user).strftime("%-d %B, %H:%M").to_string()
}

pub fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    format!("{}{}.", first.collect::<String>(), letters.as_str())
}

#[cfg(test)]
mod tests {
    use laravel::time::civil::time;

    use super::*;

    /// 2026-12-31 12:00 UTC.
    const NOW_MS: i64 = 1_798_718_400_000;

    fn backup(time_ms: i64) -> Backup {
        Backup {
            number: 1,
            time_ms,
            machine: "alex.one".to_owned(),
            keep: false,
            trashed: None,
            label: None,
            warnings: false,
            size: None,
            added: None,
        }
    }

    #[test]
    fn a_backup_is_missed_more_than_an_hour_after_its_time() {
        let next = Some((NOW_MS - HOUR_MS) / 1000);
        let is_missed_after = |later_ms, last: Option<&Backup>| {
            let now = Timestamp::from_millisecond(NOW_MS + later_ms).unwrap();
            is_missed(next, false, "alex.one", last, now)
        };
        assert!(!is_missed_after(0, None));
        assert!(is_missed_after(1, None));
        assert!(is_missed_after(1, Some(&backup(NOW_MS - HOUR_MS - 1))));
        assert!(!is_missed_after(1, Some(&backup(NOW_MS - HOUR_MS))));
        let of_other_machine = Backup {
            machine: "alex.two".to_owned(),
            ..backup(NOW_MS)
        };
        assert!(is_missed_after(1, Some(&of_other_machine)));
    }

    #[test]
    fn a_machine_that_says_it_is_late_or_makes_none_is_believed() {
        let now = Timestamp::from_millisecond(NOW_MS).unwrap();
        assert!(is_missed(None, true, "alex.one", Some(&backup(NOW_MS)), now));
        assert!(!is_missed(None, false, "alex.one", None, now));
        assert!(!is_missed(Some(i64::MAX), false, "alex.one", None, now));
        assert!(is_missed(Some(i64::MIN), false, "alex.one", None, now));
    }

    #[test]
    fn a_night_goes_over_midnight() {
        let is_night = |hour, minute| is_quiet(time(22, 0, 0, 0), time(8, 0, 0, 0), time(hour, minute, 0, 0));
        assert!(!is_night(21, 59) && is_night(22, 0) && is_night(0, 0) && is_night(7, 59) && !is_night(8, 0));
        let is_siesta = |hour| is_quiet(time(13, 0, 0, 0), time(15, 0, 0, 0), time(hour, 0, 0, 0));
        assert!(!is_siesta(12) && is_siesta(13) && is_siesta(14) && !is_siesta(15));
        assert!(
            !is_quiet(time(8, 0, 0, 0), time(8, 0, 0, 0), time(8, 0, 0, 0)),
            "no quiet hours at all"
        );
    }
}
