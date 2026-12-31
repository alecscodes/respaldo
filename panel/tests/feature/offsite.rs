//! The copy on another server, which only an administrator can choose.

use app::models::AuditEntry;
use laravel::testing::prelude::*;
use serde_json::Value;

use crate::fake_vault::{FakeVault, admin, alex, overview};

fn copy_in(repository: &str) -> Value {
    let mut overview = overview();
    overview["offsite"] = json!({
        "repository": repository, "last_ms": null, "problem": null, "running": true,
    });
    overview
}

#[laravel::test]
async fn each_kind_of_place_reaches_the_vault(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let admin = admin().await?;
    let choose = |form: Value| {
        app.put("/admin/offsite")
            .from("/admin")
            .acting_as(&admin)
            .password_confirmed()
            .json(form)
    };
    for form in [
        json!({ "kind": "s3", "address": "https://s3.example.com/a", "key_id": "id", "key": " 5ec4e7\n", "region": "eu" }),
        json!({ "kind": "s3", "address": "https://s3.example.com/a", "key_id": "id", "key": "5ec4e7" }),
        json!({ "kind": "b2", "address": "bucket:folder", "key_id": "id", "key": "5ec4e7", "region": "eu" }),
        json!({ "kind": "sftp", "address": "me@nas:/copy", "key_id": "id" }),
        json!({ "kind": "folder", "address": "/mnt/copy" }),
    ] {
        choose(form).await.assert_redirect_to("/admin");
    }
    for (form, field) in [
        (json!({ "kind": "s3", "address": "a", "key_id": "id" }), "key"),
        (json!({ "kind": "b2", "address": "a", "key": "x" }), "key_id"),
        (json!({ "kind": "ftp", "address": "a" }), "kind"),
        (json!({ "kind": "folder" }), "address"),
    ] {
        choose(form).await.assert_invalid(&[field]);
    }
    let sent = |place: &str| format!("PUT /offsite {place}");
    assert_eq!(
        vault.changes(),
        [
            r#"{"repository":"s3:https://s3.example.com/a","environment":{"AWS_ACCESS_KEY_ID":"id","AWS_DEFAULT_REGION":"eu","AWS_SECRET_ACCESS_KEY":"5ec4e7"}}"#,
            r#"{"repository":"s3:https://s3.example.com/a","environment":{"AWS_ACCESS_KEY_ID":"id","AWS_SECRET_ACCESS_KEY":"5ec4e7"}}"#,
            r#"{"repository":"b2:bucket:folder","environment":{"B2_ACCOUNT_ID":"id","B2_ACCOUNT_KEY":"5ec4e7"}}"#,
            r#"{"repository":"sftp:me@nas:/copy","environment":{}}"#,
            r#"{"repository":"/mnt/copy","environment":{}}"#,
        ]
        .map(sent)
    );
    let entries = AuditEntry::query()
        .order_by(AuditEntry::id)
        .pluck(AuditEntry::text)
        .await?;
    assert_eq!(entries[0], "Chose s3:https://s3.example.com/a for the off-site copy.");
    assert!(entries.iter().all(|entry| !entry.contains("5ec4e7")));
    Ok(())
}

/// The words of restic are beside the form, and the form stays open.
#[laravel::test]
async fn a_place_that_does_not_work_is_refused(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    vault.answer_with("PUT /offsite", 502, "the other place does not answer");
    let form = json!({ "kind": "s3", "address": "https://s3.example.com/a", "key_id": "id", "key": "5ec4e7" });
    let answer = app
        .put("/admin/offsite")
        .from("/admin")
        .acting_as(&admin().await?)
        .password_confirmed()
        .json(form)
        .await;
    answer.assert_unprocessable();
    assert_eq!(
        answer.json()["errors"]["address"],
        json!(["The other place does not answer."])
    );
    assert_eq!(AuditEntry::query().count().await?, 0);
    Ok(())
}

#[laravel::test]
async fn the_page_asks_until_the_kit_of_this_place_is_kept(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let admin = admin().await?;
    let keep = || app.post("/admin/offsite/kit").from("/admin").acting_as(&admin);
    let is_kept = async || {
        let page = app.get("/admin").acting_as(&admin).await;
        assert!(!page.text().contains("5ec4e7"));
        page.assert_inertia().prop("server.is_kit_kept") == Some(&json!(true))
    };
    keep().await.assert_not_found();
    vault.answer("GET /overview", copy_in("/mnt/copy"));
    vault.answer(
        "GET /offsite/kit",
        json!({ "repository": "s3:s3.eu/copy", "password": "5ec4e7", "region": "eu" }),
    );
    assert!(!is_kept().await);
    let kit = app
        .get("/admin/offsite/kit")
        .acting_as(&admin)
        .password_confirmed()
        .await;
    kit.assert_ok().assert_header("cache-control", "no-store");
    assert!(kit.text().contains("Recovery password:     5ec4e7"));
    assert!(
        kit.text()
            .contains("export AWS_DEFAULT_REGION=eu\n    ./setup.sh http://localhost --recover s3:s3.eu/copy")
    );
    assert!(!is_kept().await, "somebody has to say so");
    keep().await.assert_redirect_to("/admin");
    assert!(is_kept().await);
    let page = app.get("/admin").acting_as(&admin).await.assert_inertia();
    assert_eq!(page.prop("server.panel_copied_at"), Some(&Value::Null));
    vault.answer("GET /overview", copy_in("/mnt/other"));
    assert!(!is_kept().await);
    let entries = AuditEntry::query()
        .order_by(AuditEntry::id)
        .pluck(AuditEntry::text)
        .await?;
    assert_eq!(
        entries,
        [
            "Downloaded the recovery kit of the off-site copy.",
            "Confirmed that the recovery kit is kept.",
        ]
    );
    Ok(())
}

#[laravel::test]
async fn the_copy_stops_and_the_key_can_be_read(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    vault.answer("GET /offsite/key", json!({ "key": "ssh-ed25519 AAAA respaldo" }));
    let (admin, alex) = (admin().await?, alex().await?);
    let key = app.get("/admin/offsite/key").acting_as(&admin).await;
    assert_eq!(key.json()["key"], "ssh-ed25519 AAAA respaldo");
    let refused = app.get("/admin/offsite/key").acting_as(&alex).await;
    refused.assert_not_found();
    let stop = |user| {
        app.delete("/admin/offsite")
            .from("/admin")
            .acting_as(user)
            .password_confirmed()
    };
    stop(&alex).await.assert_not_found();
    stop(&admin).await.assert_redirect_to("/admin");
    assert_eq!(vault.changes(), ["DELETE /offsite"]);
    Ok(())
}
