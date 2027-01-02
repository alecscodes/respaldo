//! What is true for every address: who gets in, and that no input breaks it.

use app::models::User;
use laravel::auth::TwoFactorCredentials;
use laravel::crypt::Encrypted;
use laravel::http::Method;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::Value;

use crate::fake_vault::{FakeVault, admin, alex, maria};

/// Every address for somebody who is signed in.
const SIGNED_IN: [(&str, &str); 59] = [
    ("GET", "/shelf"),
    ("POST", "/snoozes"),
    ("GET", "/confirm"),
    ("POST", "/confirm"),
    ("GET", "/apps/site"),
    ("PUT", "/apps/site/schedule"),
    ("PUT", "/apps/site/retention"),
    ("PUT", "/apps/site/limit"),
    ("POST", "/apps/site/critical"),
    ("DELETE", "/apps/site/critical"),
    ("POST", "/apps/site/backup-requests"),
    ("POST", "/apps/site/backups/1/keep"),
    ("POST", "/apps/site/backups/1/trash"),
    ("DELETE", "/apps/site/backups/1/trash"),
    ("DELETE", "/apps/site/removal"),
    ("GET", "/apps/site/files"),
    ("GET", "/apps/site/found-files?text=in"),
    ("GET", "/apps/site/versions?machine=web-1&part=files&path=/"),
    ("GET", "/apps/site/backups/1/files?path=/"),
    ("GET", "/apps/site/backups/1/comparisons/2"),
    ("POST", "/apps/site/backups/1/tickets"),
    ("GET", "/archives"),
    ("POST", "/archives/uploads"),
    (
        "GET",
        "/archives/uploads/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    ),
    (
        "DELETE",
        "/archives/uploads/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    ),
    (
        "POST",
        "/archives/uploads/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/tickets",
    ),
    ("GET", "/admin/offsite/key"),
    ("POST", "/admin/offsite/kit"),
    ("GET", "/machines"),
    ("GET", "/machines/link"),
    ("GET", "/activity"),
    ("GET", "/settings"),
    ("PUT", "/settings/preferences"),
    ("PUT", "/settings/password"),
    ("DELETE", "/settings/sessions/1"),
    ("POST", "/settings/channels"),
    ("DELETE", "/settings/channels/1"),
    ("POST", "/settings/channels/1/test"),
    ("GET", "/admin"),
    ("PUT", "/admin/users/alex/limit"),
    ("DELETE", "/admin/users/alex/closing"),
    ("POST", "/admin/invitations"),
    ("DELETE", "/admin/invitations/1"),
    ("DELETE", "/apps/site"),
    ("DELETE", "/apps/site/backups/1/keep"),
    ("POST", "/apps/site/trusted-machines/web-1"),
    ("POST", "/machines"),
    ("PUT", "/machines/web-1"),
    ("DELETE", "/machines/web-1"),
    ("POST", "/tokens"),
    ("GET", "/settings/recovery-codes"),
    ("POST", "/settings/recovery-codes"),
    ("DELETE", "/settings/two-factor"),
    ("DELETE", "/admin/users/alex"),
    ("GET", "/apps/site/kit"),
    ("POST", "/apps/site/acceptance"),
    ("PUT", "/admin/offsite"),
    ("DELETE", "/admin/offsite"),
    ("GET", "/admin/offsite/kit"),
];

/// Those that ask for the password and a code again.
const DANGEROUS: [(&str, &str); 17] = [
    ("DELETE", "/apps/site"),
    ("DELETE", "/apps/site/backups/1/keep"),
    ("POST", "/apps/site/backups/1/trash"),
    ("POST", "/apps/site/trusted-machines/web-1"),
    ("POST", "/machines"),
    ("PUT", "/machines/web-1"),
    ("DELETE", "/machines/web-1"),
    ("POST", "/tokens"),
    ("GET", "/settings/recovery-codes"),
    ("POST", "/settings/recovery-codes"),
    ("DELETE", "/settings/two-factor"),
    ("DELETE", "/admin/users/alex"),
    ("GET", "/apps/site/kit"),
    ("POST", "/apps/site/acceptance"),
    ("PUT", "/admin/offsite"),
    ("DELETE", "/admin/offsite"),
    ("GET", "/admin/offsite/kit"),
];

fn method(name: &str) -> Method {
    name.parse().unwrap()
}

#[laravel::test]
async fn a_guest_gets_nowhere(app: Application) {
    let vault = FakeVault::start(&app);
    for (name, address) in SIGNED_IN {
        app.request(method(name), address)
            .await
            .assert_redirect_to("/sign-in")
            .assert_guest();
    }
    assert!(vault.changes().is_empty());
}

#[laravel::test]
async fn a_user_without_two_factor_gets_nowhere_either(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let user = create!(User::factory() { two_factor: None::<Encrypted<TwoFactorCredentials>> }).await?;
    for (name, address) in SIGNED_IN {
        let request = app.request(method(name), address).acting_as(&user).password_confirmed();
        request.await.assert_redirect_to("/two-factor");
    }
    assert!(vault.changes().is_empty());
    Ok(())
}

#[laravel::test]
async fn dangerous_actions_need_the_password_again(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let admin = admin().await?;
    for (name, address) in DANGEROUS {
        app.request(method(name), address)
            .acting_as(&admin)
            .await
            .assert_redirect_to("/confirm");
    }
    assert!(vault.changes().is_empty());
    Ok(())
}

#[laravel::test]
async fn ten_minutes_later_the_password_is_needed_again(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let alex = alex().await?;
    let confirmed = app.get("/machines").acting_as(&alex).password_confirmed().await;
    app.travel(9.minutes());
    app.delete("/machines/web-1")
        .acting_as(&alex)
        .with_cookies_from(&confirmed)
        .await
        .assert_redirect_to("/machines");
    app.travel(2.minutes());
    app.delete("/machines/web-1")
        .acting_as(&alex)
        .with_cookies_from(&confirmed)
        .await
        .assert_redirect_to("/confirm");
    assert_eq!(vault.changes(), ["DELETE /machines/alex.web-1"]);
    Ok(())
}

#[laravel::test]
async fn only_an_administrator_finds_the_pages_for_the_server(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let (alex, maria) = (alex().await?, maria().await?);
    for (name, address) in SIGNED_IN
        .into_iter()
        .filter(|(_, address)| address.starts_with("/admin"))
    {
        let request = app
            .request(method(name), address)
            .acting_as(&maria)
            .password_confirmed();
        request.await.assert_not_found();
    }
    assert!(alex.fresh().await?.unwrap().closed_at.is_none());
    assert!(vault.changes().is_empty());
    Ok(())
}

/// The name in the address belongs to alex. For maria it is an app of her own, which does not exist.
#[laravel::test]
async fn the_apps_of_another_account_do_not_exist(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let maria = maria().await?;
    app.get("/apps/site").acting_as(&maria).await.assert_not_found();
    for address in [
        "/apps/alex.site",
        "/apps/maria.site",
        "/apps/..",
        "/apps/Site",
        "/apps/site%2Fspace",
    ] {
        app.get(address).acting_as(&maria).await.assert_not_found();
    }
    for (name, address) in SIGNED_IN {
        app.request(method(name), address)
            .acting_as(&maria)
            .password_confirmed()
            .await;
    }
    let changes = vault.changes();
    assert!(!changes.is_empty());
    assert!(changes.iter().all(|change| !change.contains("alex.")), "{changes:?}");
    Ok(())
}

#[laravel::test]
async fn no_input_breaks_a_page(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let admin = admin().await?;
    let long = "x".repeat(5000);
    let texts = [
        "",
        " ",
        "\0",
        "é漢🦀",
        "-1",
        "99999999999999999999",
        "null",
        "[]",
        "2026-13-45",
        "../../etc/passwd",
        &long,
    ];
    let fields = [
        "about",
        "address",
        "apps",
        "at",
        "code",
        "current_password",
        "daily",
        "days",
        "files",
        "format",
        "key",
        "key_id",
        "kind",
        "label",
        "limit_gb",
        "monthly",
        "name",
        "part",
        "password",
        "password_confirmation",
        "path",
        "places",
        "quiet_from",
        "quiet_until",
        "region",
        "skip",
        "terms",
        "text",
        "time_zone",
        "token",
        "weekly",
    ];
    let mut bodies: Vec<Value> = texts
        .iter()
        .map(|text| fields.iter().map(|field| (*field, json!(text))).collect())
        .collect();
    for value in [
        json!(null),
        json!([[], {}]),
        json!({ "0": { "a": 1 } }),
        json!(-1.5e300),
        json!(true),
        json!(["é"]),
        json!([{ "part": "files", "path": "/", "size": 1, "time_ms": 1e300 }]),
    ] {
        bodies.push(fields.iter().map(|field| (*field, value.clone())).collect());
    }
    bodies.push(json!([]));
    let guest_addresses = [
        ("POST", "/setup"),
        ("POST", "/sign-in"),
        ("POST", "/two-factor-challenge"),
        ("GET", "/invitations/x?expires=y&signature=z"),
    ];
    for (name, address) in SIGNED_IN
        .into_iter()
        .filter(|(_, address)| *address != "/settings/two-factor")
    {
        for body in &bodies {
            let request = app
                .request(method(name), address)
                .acting_as(&admin)
                .password_confirmed();
            let status = request.json(body).await.status().as_u16();
            assert!(status < 500, "{name} {address} answers {status} to {body}");
        }
    }
    for (name, address) in guest_addresses {
        for body in &bodies {
            let status = app.request(method(name), address).json(body).await.status().as_u16();
            assert!(status < 500, "{name} {address} answers {status} to {body}");
        }
    }
    for text in [
        "%00",
        "%ff",
        "a%0d%0ab",
        "-1",
        "99999999999999999999999",
        "%F0%9F%A6%80",
    ] {
        for address in [
            "/apps/X",
            "/apps/site?daily=X",
            "/apps/site/backups/X/keep",
            "/apps/site/backups/X/files?path=X&skip=X",
            "/apps/site/backups/1/comparisons/X?skip=X",
            "/apps/site/found-files?text=X&skip=X",
            "/apps/site/versions?machine=X&part=X&path=X",
            "/archives/uploads/X",
            "/machines/link?code=X",
            "/activity?page=X",
            "/settings/sessions/X",
            "/settings/channels/X",
            "/admin/users/X",
            "/invitations/X",
            "/X",
        ] {
            for name in ["GET", "POST", "PUT", "DELETE"] {
                let address = address.replace('X', text);
                let status = app
                    .request(method(name), &address)
                    .acting_as(&admin)
                    .password_confirmed()
                    .await
                    .status()
                    .as_u16();
                assert!(status < 500, "{name} {address} answers {status}");
            }
        }
    }
    Ok(())
}

#[laravel::test]
async fn pages_say_that_the_vault_does_not_answer(app: Application) -> laravel::Result<()> {
    FakeVault::is_down(&app);
    let admin = admin().await?;
    for address in ["/shelf", "/archives", "/machines", "/activity", "/settings", "/admin"] {
        let response = app.get(address).acting_as(&admin).await;
        response
            .assert_ok()
            .assert_inertia()
            .has("shelf")
            .equals("shelf", Value::Null);
    }
    app.get("/apps/site")
        .acting_as(&admin)
        .await
        .assert_status(503)
        .assert_inertia()
        .component("Error");
    app.post("/apps/site/backup-requests")
        .from("/apps/site")
        .acting_as(&admin)
        .follow_redirects()
        .await;
    let answer = app
        .post("/apps/site/backup-requests")
        .from("/shelf")
        .acting_as(&admin)
        .follow_redirects()
        .await;
    answer.assert_inertia().flash(
        "toast",
        "The vault does not answer. Your backups are not touched by this.",
    );
    Ok(())
}
