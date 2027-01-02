use laravel::inertia::{self, Props, RootPage, props};
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::view::Html;
use serde::Serialize;
use serde_json::json;

use crate::http::handlers::confirmations::confirmed_until;
use crate::models::{CriticalApp, User};
use crate::problems::{self, AppState};
use crate::services::vault::{App, Machine, Overview, Retention, Vault, short_name};

/// What the vault knows of a user. The menu shows it on every page.
#[derive(Serialize)]
struct Shelf {
    apps: Vec<ShelfApp>,
    machines: Vec<Machine>,
    limit_mb: Option<u64>,
    /// What an app keeps when nobody chose.
    default_retention: Retention,
}

#[derive(Serialize)]
struct ShelfApp {
    name: String,
    state: AppState,
    is_critical: bool,
    #[serde(flatten)]
    app: App,
}

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    fn root_view(&self, page: &RootPage<'_>) -> laravel::Result<Html> {
        page.view("panel::app").render()
    }

    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let Some(user) = request.user::<User>().await? else {
            return Ok(props! { user => None::<User>, shelf => None::<Shelf>, confirmedUntil => None::<Timestamp> });
        };
        let session = request.session()?.clone();
        let shared = json!({ "name": &user.name, "is_admin": user.is_admin, "time_zone": &user.time_zone });
        Ok(props! {
            user => shared,
            confirmedUntil => inertia::lazy(async move || confirmed_until(&session)),
            shelf => inertia::lazy(async move || shelf(&user).await),
        })
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}

/// Nothing when the vault does not answer. The pages say so.
async fn shelf(user: &User) -> laravel::Result<Option<Shelf>> {
    let vault = laravel::resolve::<Vault>().await?;
    let Ok(overview) = vault.account(user).overview().await else {
        return Ok(None);
    };
    let findings = problems::find(&overview, user, laravel::now().timestamp());
    let critical_apps = CriticalApp::names_of(user).await?;
    let Overview {
        apps,
        machines,
        accounts,
        retention,
        ..
    } = overview;
    let shelf_app = |app: App| ShelfApp {
        name: short_name(&app.id).to_owned(),
        state: problems::state(&app, &findings),
        is_critical: critical_apps.iter().any(|name| name == short_name(&app.id)),
        app,
    };
    Ok(Some(Shelf {
        apps: apps.into_iter().map(shelf_app).collect(),
        machines: machines.into_iter().filter(|machine| !machine.revoked).collect(),
        limit_mb: accounts.get(&user.name).copied(),
        default_retention: retention,
    }))
}
