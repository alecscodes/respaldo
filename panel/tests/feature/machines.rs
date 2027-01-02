//! Letting machines in, and out.

use app::models::AuditEntry;
use laravel::testing::prelude::*;
use serde_json::Value;

use crate::fake_vault::{FakeVault, alex, maria};

#[laravel::test]
async fn a_machine_is_linked_with_its_code(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let alex = alex().await?;
    let visit =
        json!({ "name": "web-2", "system": "linux x86_64", "address": "192.0.2.1", "fingerprint": "1d4c-90b2" });
    vault.answer("GET /links/BCDFGHJ2", visit);
    let open = |address: &'static str| app.get(address).acting_as(&alex);
    open("/machines/link")
        .await
        .assert_inertia()
        .equals("visit", Value::Null);
    open("/machines/link?code=BBBBBBBB")
        .await
        .assert_inertia()
        .equals("visit", Value::Null);
    let page = open("/machines/link?code=bcdfghj2").await.assert_inertia();
    page.component("Machines/Link")
        .equals("code", "BCDFGHJ2")
        .equals("visit.fingerprint", "1d4c-90b2");

    let link = |code: &str, name: &str, apps: Value| {
        let request = app.post("/machines").acting_as(&alex).password_confirmed();
        request.json(json!({ "code": code, "name": name, "apps": apps }))
    };
    link("bcdfghj2", "web-2", json!(["site", "blog"]))
        .await
        .assert_redirect_to("/machines");
    for (code, name, apps) in [
        ("BCDFGHJ", "web-2", json!([])),
        ("BCDF/HJ2", "web-2", json!([])),
        ("BCDFGHJ2", "maria.web", json!([])),
        ("BCDFGHJ2", "", json!([])),
        ("BCDFGHJ2", "web-2", json!(["maria.site"])),
        ("BCDFGHJ2", "web-2", json!(["../x"])),
        ("BCDFGHJ2", "web-2", json!([1])),
    ] {
        link(code, name, apps).await.assert_unprocessable();
    }
    let sent = r#"POST /links/BCDFGHJ2 {"machine":"alex.web-2","apps":["alex.site","alex.blog"]}"#;
    assert_eq!(vault.changes(), [sent]);
    assert_eq!(
        AuditEntry::query().pluck(AuditEntry::text).await?,
        ["Linked the machine web-2."]
    );
    Ok(())
}

#[laravel::test]
async fn a_token_is_shown_once_and_written_down_nowhere(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    vault.answer("POST /tokens", json!({ "token": "secret-token" }));
    let form = [("name", "ci")];
    let request = app
        .post("/tokens")
        .from("/machines")
        .acting_as(&alex().await?)
        .password_confirmed()
        .form(form);
    let page = request.follow_redirects().await;
    page.assert_inertia()
        .component("Machines/Index")
        .flash("token", "secret-token");
    assert_eq!(vault.changes(), [r#"POST /tokens {"machine":"alex.ci","apps":[]}"#]);
    assert_eq!(
        AuditEntry::query().pluck(AuditEntry::text).await?,
        ["Made a token for the machine ci."]
    );
    Ok(())
}

#[laravel::test]
async fn a_machine_gets_other_apps_and_can_be_revoked(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let alex = alex().await?;
    let change = |apps: Value| {
        let request = app
            .put("/machines/web-1")
            .from("/machines")
            .acting_as(&alex)
            .password_confirmed();
        request.json(json!({ "apps": apps }))
    };
    change(json!(["blog"])).await.assert_redirect_to("/machines");
    change(json!([])).await.assert_redirect_to("/machines");
    change(json!(["maria.blog"])).await.assert_unprocessable();
    let revoke = app
        .delete("/machines/web-1")
        .from("/machines")
        .acting_as(&alex)
        .password_confirmed();
    revoke.await.assert_redirect_to("/machines");
    let sent = [
        r#"PUT /machines/alex.web-1 ["alex.blog"]"#,
        "PUT /machines/alex.web-1 []",
        "DELETE /machines/alex.web-1",
    ];
    assert_eq!(vault.changes(), sent);
    Ok(())
}

#[laravel::test]
async fn the_activity_is_that_of_the_own_account(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let (alex, maria) = (alex().await?, maria().await?);
    for _ in 0..51 {
        app.post("/apps/site/backup-requests")
            .acting_as(&alex)
            .await
            .assert_redirect();
    }
    let page = app.get("/activity").acting_as(&alex).await.assert_inertia();
    page.component("Activity")
        .has_count("entries.data", 50)
        .equals("entries.data.0.actor", "alex");
    app.get("/activity?page=2")
        .acting_as(&alex)
        .await
        .assert_inertia()
        .has_count("entries.data", 1);
    app.get("/activity")
        .acting_as(&maria)
        .await
        .assert_inertia()
        .has_count("entries.data", 0);
    Ok(())
}
