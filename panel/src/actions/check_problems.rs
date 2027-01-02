use laravel::cache;
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::task;
use laravel::time::Timestamp;

use crate::actions::LAST_COPY;
use crate::config::Panel;
use crate::models::{Channel, CriticalApp, Problem, ProblemKind, User};
use crate::problems::{self, Finding};
use crate::services::messenger::{self, Message};
use crate::services::vault::{Overview, Vault};

/// The cache has the time of the last check, for `/health`.
pub const LAST_CHECK: &str = "last-check";
/// Users that are told at the same time. One of them can have a service that does not answer.
const AT_ONCE: usize = 20;

/// Compares what the vault knows with what the users were told, and tells them the rest.
pub async fn check_problems() -> laravel::Result<()> {
    let vault = laravel::resolve::<Vault>().await?;
    let overview = ask(&vault).await;
    let users = User::query().filter(User::closed_at.is_null()).get().await?;
    let check = async |user| -> laravel::Result<()> {
        // The others must still hear about their problems.
        if let Err(error) = check_user(user, overview.as_ref()).await {
            laravel::report(error);
        }
        Ok(())
    };
    task::map(users, AT_ONCE, check).await?;
    cache::put(LAST_CHECK, laravel::now().timestamp(), 1.hour()).await
}

/// Nothing if it does not answer for a minute. A vault that only starts again is no reason to wake anybody.
async fn ask(vault: &Vault) -> Option<Overview> {
    for _ in 0..6 {
        if let Ok(overview) = vault.overview().await {
            return Some(overview);
        }
        task::sleep(10.seconds()).await;
    }
    vault.overview().await.ok()
}

async fn check_user(mut user: User, overview: Option<&Overview>) -> laravel::Result<()> {
    let now = laravel::now().timestamp();
    let findings = match overview {
        Some(overview) => find_problems(overview, &user, now).await?,
        None => vec![problems::vault_unreachable()],
    };
    let known = remember(&user, &findings, overview, now).await?;
    let mut channels = Channel::query().filter(Channel::user_id.eq(user.id)).get().await?;
    if channels.is_empty() {
        return Ok(());
    }
    tell(&user, &findings, known, &mut channels, now).await?;
    if let Some(overview) = overview.filter(|_| problems::is_summary_due(&user, now))
        && send_to_all(&mut channels, &problems::summary(overview, &user, &findings)).await?
    {
        update!(user { summary_sent_at: now }).await?;
    }
    Ok(())
}

/// Everything that is wrong now for a user, also with the copy of the panel, which the vault does not know.
pub async fn find_problems(overview: &Overview, user: &User, now: Timestamp) -> laravel::Result<Vec<Finding>> {
    let mut findings = problems::find(overview, user, now);
    if laravel::config().section::<Panel>().copy_folder.is_some() {
        let copied_at = cache::get(LAST_COPY).await?;
        findings.extend(problems::find_in_panel_copy(overview, copied_at, user, now));
    }
    Ok(findings)
}

/// Opens new problems and ends those that are over.
async fn remember(
    user: &User,
    findings: &[Finding],
    overview: Option<&Overview>,
    now: Timestamp,
) -> laravel::Result<Vec<Problem>> {
    let mut problems = vec![];
    for finding in findings {
        problems.push(open_problem(user, finding.kind, &finding.about).await?);
    }
    let found = problems.keys();
    for problem in &mut problems {
        if problem.solved_at.is_some() {
            update!(problem {
                solved_at: None::<Timestamp>
            })
            .await?;
        }
    }
    let others = Problem::query()
        .filter(Problem::user_id.eq(user.id) & Problem::id.is_not_in(found))
        .get()
        .await?;
    for mut problem in others {
        let is_unknown = match overview {
            None => problem.kind != ProblemKind::VaultUnreachable,
            // A backup that has only begun can still fail.
            Some(overview) => problem.kind == ProblemKind::Missed && problems::is_running(overview, &problem.about),
        };
        if is_unknown {
            continue;
        }
        if problem.told_at.is_none() || problem.kind.is_event() {
            problem.delete().await?;
            continue;
        }
        if problem.solved_at.is_none() {
            update!(problem { solved_at: now }).await?;
        }
        problems.push(problem);
    }
    Ok(problems)
}

/// The only way a problem gets into the database.
pub async fn open_problem(user: &User, kind: ProblemKind, about: &str) -> laravel::Result<Problem> {
    let is_same = Problem::user_id.eq(user.id) & Problem::kind.eq(kind) & Problem::about.eq(about);
    Problem::first_or_create(is_same, create!(Problem { .. })).await
}

/// Puts everything that is due into one message. It counts as told once one channel took it, and is tried again in 5
/// minutes otherwise.
async fn tell(
    user: &User,
    findings: &[Finding],
    mut known: Vec<Problem>,
    channels: &mut [Channel],
    now: Timestamp,
) -> laravel::Result<()> {
    let critical_apps = CriticalApp::names_of(user).await?;
    let is_quiet = problems::is_quiet_now(user, now);
    known.retain(|problem| problems::is_due(problem, &critical_apps, is_quiet, now));
    if known.is_empty() || !send_to_all(channels, &problems::message(&known, findings)).await? {
        return Ok(());
    }
    for mut problem in known {
        if problem.solved_at.is_some() {
            problem.delete().await?;
        } else {
            update!(problem { told_at: now }).await?;
        }
    }
    Ok(())
}

/// True when at least one channel took the message.
async fn send_to_all(channels: &mut [Channel], message: &Message) -> laravel::Result<bool> {
    let mut arrived = false;
    for channel in channels {
        arrived |= messenger::send(channel, message).await?;
    }
    Ok(arrived)
}
