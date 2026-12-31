//! Uploads by hand. The pieces go from the browser to the vault, and not through here.

use app::models::AuditEntry;
use laravel::testing::prelude::*;
use serde_json::Value;

use crate::fake_vault::{FakeVault, alex, backup, maria};

#[laravel::test]
async fn the_page_shows_what_is_open_and_what_is_done(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let (alex, id) = (alex().await?, "a".repeat(64));
    let page = app.get("/archives").acting_as(&alex).await.assert_inertia();
    page.component("Archives/Index")
        .has_count("uploads", 0)
        .has_count("backups", 0);
    let files = json!([{ "path": "a", "size": 5, "time_ms": 1 }, { "path": "b/c", "size": 0, "time_ms": 2 }]);
    vault.answer(
        "GET /alex.archives/uploads",
        json!([{
            "id": &id, "label": "photos", "files": &files, "size": 5, "pieces": 1, "arrived": 0, "problem": null,
        }]),
    );
    vault.answer("GET /alex.archives", json!([backup(1, 9)]));
    let page = app.get("/archives").acting_as(&alex).await.assert_inertia();
    page.has_count("backups", 1).equals(
        "uploads",
        json!([{
            "id": &id, "label": "photos", "files": 2, "size": 5, "pieces": 1, "arrived": 0, "problem": null,
        }]),
    );
    let of_upload = app.get(format!("/archives/uploads/{id}")).acting_as(&alex).await;
    assert_eq!(of_upload.json(), files);
    let other = "b".repeat(64);
    app.get(format!("/archives/uploads/{other}"))
        .acting_as(&alex)
        .await
        .assert_not_found();
    app.get(format!("/archives/uploads/{id}"))
        .acting_as(&maria().await?)
        .await
        .assert_not_found();
    Ok(())
}

#[laravel::test]
async fn an_upload_begins_goes_on_and_is_given_up(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let (alex, id) = (alex().await?, "a".repeat(64));
    let upload = format!("/alex.archives/uploads/{id}");
    vault.answer("POST /alex.archives/uploads", json!({ "id": id }));
    vault.answer(&format!("POST {upload}/ticket"), json!({ "ticket": "abc" }));
    let start = |label: &str, files: Value| {
        app.post("/archives/uploads")
            .acting_as(&alex)
            .json(json!({ "label": label, "files": files }))
    };
    let files = json!([{ "path": "a ", "size": 5, "time_ms": 1 }]);
    let started = start("photos", files.clone()).await;
    assert_eq!(started.json(), json!({ "id": id }));
    for (label, files, field) in [
        ("", files.clone(), "label"),
        ("a,b", files.clone(), "label"),
        (&"x".repeat(101), files.clone(), "label"),
        ("photos", json!([]), "files"),
        (
            "photos",
            json!([{ "path": "a", "size": -1, "time_ms": 1 }]),
            "files.0.size",
        ),
    ] {
        start(label, files).await.assert_invalid(&[field]);
    }
    let ticket = app
        .post(format!("/archives/uploads/{id}/tickets"))
        .acting_as(&alex)
        .await;
    assert_eq!(ticket.json(), json!({ "ticket": "abc" }));
    app.delete(format!("/archives/uploads/{id}"))
        .from("/archives")
        .acting_as(&alex)
        .await
        .assert_redirect_to("/archives");
    for address in [
        "/archives/uploads/..",
        "/archives/uploads/a%2Fb",
        "/archives/uploads/12",
    ] {
        app.delete(address).acting_as(&alex).await.assert_not_found();
    }
    assert_eq!(
        vault.changes(),
        [
            r#"POST /alex.archives/uploads {"label":"photos","files":[{"path":"a ","size":5,"time_ms":1}]}"#.to_owned(),
            format!("POST {upload}/ticket"),
            format!("DELETE {upload}"),
        ]
    );
    let entries = AuditEntry::query()
        .order_by(AuditEntry::id)
        .pluck(AuditEntry::text)
        .await?;
    assert_eq!(entries, ["Began the upload photos.", "Gave up an upload."]);
    Ok(())
}

/// The largest upload that the vault takes: 10000 files with paths of 1000 bytes.
#[laravel::test]
async fn an_upload_can_have_ten_thousand_files(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    vault.answer("POST /alex.archives/uploads", json!({ "id": "a" }));
    let alex = alex().await?;
    let start = |count: usize| {
        let file = json!({ "path": "x".repeat(1000), "size": 5, "time_ms": 1 });
        app.post("/archives/uploads")
            .acting_as(&alex)
            .json(json!({ "label": "photos", "files": vec![file; count] }))
    };
    start(10_000).await.assert_ok();
    start(10_001).await.assert_invalid(&["files"]);
    Ok(())
}
