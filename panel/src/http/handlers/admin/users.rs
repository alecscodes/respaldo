use laravel::auth::Authenticated;
use laravel::cache;
use laravel::inertia::{self, Page, props};
use laravel::model::update;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::Serialize;

use crate::actions::{LAST_COPY, address_of};
use crate::http::handlers::admin::offsite_kits;
use crate::http::handlers::back_with;
use crate::models::{AuditEntry, Invitation, User, UserPolicy};
use crate::services::vault::{Disk, Offsite, Overview, Vault};

/// What an administrator sees of an account: how much, and never what.
#[derive(Serialize)]
struct Account {
    name: String,
    is_admin: bool,
    is_closed: bool,
    used: u64,
    limit_mb: Option<u64>,
    apps: usize,
    machines: usize,
}

#[derive(Serialize)]
struct Server {
    version: String,
    started_ms: i64,
    disk: Disk,
    offsite: Option<Offsite>,
    /// Somebody said that the recovery kit of the copy is in a safe place.
    is_kit_kept: bool,
    /// When this panel was last copied for the vault to take along.
    panel_copied_at: Option<Timestamp>,
}

#[derive(Serialize)]
struct Link {
    id: u64,
    limit_gb: Option<u64>,
    expires_at: Timestamp,
    address: String,
}

pub async fn index(user: Authenticated<User>, vault: Inject<Vault>) -> laravel::Result<Page> {
    user.authorize(UserPolicy::administer, ()).await?;
    let overview = vault.overview().await.ok();
    let users = User::query().order_by(User::name).get().await?;
    let accounts: Vec<Account> = users.into_iter().map(|user| account(user, overview.as_ref())).collect();
    let invitations = Invitation::query()
        .filter(Invitation::open())
        .order_by(Invitation::id)
        .get()
        .await?;
    let links = invitations.iter().map(link).collect::<laravel::Result<Vec<Link>>>()?;
    let is_kit_kept = match &overview {
        Some(overview) => offsite_kits::is_kept(overview).await?,
        None => false,
    };
    let panel_copied_at = cache::get(LAST_COPY).await?;
    let server = overview.map(|overview| Server {
        version: overview.version,
        started_ms: overview.started_ms,
        disk: overview.disk,
        offsite: overview.offsite,
        is_kit_kept,
        panel_copied_at,
    });
    Ok(inertia::render("Admin/Index", props! { accounts, links, server }))
}

/// The backups stay, and the machines go on. Only the person cannot get in any more.
pub async fn destroy(user: Authenticated<User>, mut other: User) -> laravel::Result<Redirect> {
    user.authorize(UserPolicy::close, &other).await?;
    update!(other {
        closed_at: laravel::now()
    })
    .await?;
    AuditEntry::record(&user, &other.name, format!("Closed the user {}.", other.name)).await?;
    back_with(format!("{} cannot sign in any more. The backups stay.", other.name))
}

fn account(user: User, overview: Option<&Overview>) -> Account {
    let is_own = |id: &str| id.split_once('.').is_some_and(|(account, _)| account == user.name);
    let apps = || {
        overview
            .into_iter()
            .flat_map(|overview| &overview.apps)
            .filter(|app| is_own(&app.id))
    };
    let machines = overview.into_iter().flat_map(|overview| &overview.machines);
    Account {
        is_admin: user.is_admin,
        is_closed: user.closed_at.is_some(),
        used: apps().filter_map(|app| app.space).map(|space| space.used).sum(),
        limit_mb: overview.and_then(|overview| overview.accounts.get(&user.name).copied()),
        apps: apps().count(),
        machines: machines
            .filter(|machine| is_own(&machine.id) && !machine.revoked)
            .count(),
        name: user.name.clone(),
    }
}

fn link(invitation: &Invitation) -> laravel::Result<Link> {
    Ok(Link {
        id: invitation.id,
        limit_gb: invitation.limit_gb,
        expires_at: invitation.expires_at,
        address: address_of(invitation)?,
    })
}
