//! Looking into backups. The bytes themselves go from the vault to the browser, and not through here.

use app::models::AuditEntry;
use laravel::testing::prelude::*;
use serde_json::Value;

use crate::fake_vault::{FakeVault, alex, maria};

#[laravel::test]
async fn the_lists_of_the_vault_reach_the_browser(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let (alex, maria) = (alex().await?, maria().await?);
    // What the browser asks for, and what the vault gets. Spaces, letters and `&` arrive as they were.
    let lists = [
        (
            "/apps/site/backups/1/files?path=%2Fa%20%26%20b%2F%C4%83%20",
            "/alex.site/1/files?path=%2Fa+%26+b%2F%C4%83+&skip=0",
        ),
        (
            "/apps/site/backups/1/files?path=%2F&skip=1000",
            "/alex.site/1/files?path=%2F&skip=1000",
        ),
        (
            "/apps/site/found-files?text=in%25&skip=5",
            "/alex.site/find?text=in%25&skip=5",
        ),
        (
            "/apps/site/versions?machine=web-1&part=files&path=%2Fa",
            "/alex.site/versions?machine=alex.web-1&part=files&path=%2Fa",
        ),
        ("/apps/site/backups/1/comparisons/2", "/alex.site/1/compare/2?skip=0"),
    ];
    for (address, question) in lists {
        vault.answer(&format!("GET {question}"), json!([{ "name": question }]));
        let get = |user| app.get(address).header("accept", "application/json").acting_as(user);
        let answer = get(&alex).await;
        answer.assert_ok();
        assert_eq!(answer.json(), json!([{ "name": question }]), "{address}");
        get(&maria).await.assert_not_found();
    }
    Ok(())
}

/// The vault lists the files a few minutes after a backup.
#[laravel::test]
async fn a_list_that_is_not_ready_says_so(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let alex = alex().await?;
    app.get("/apps/site/files")
        .acting_as(&alex)
        .await
        .assert_inertia()
        .component("Files/Index")
        .has_count("backups", 2);
    vault.answer_with("GET /alex.site/1/files", 404, "the list needs a few minutes");
    let answer = app
        .get("/apps/site/backups/1/files?path=/")
        .header("accept", "application/json")
        .acting_as(&alex)
        .await;
    answer.assert_not_found();
    assert_eq!(answer.json()["message"], "The list needs a few minutes.");
    Ok(())
}

#[laravel::test]
async fn a_ticket_is_only_for_the_own_backups_and_is_written_down(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let (alex, maria) = (alex().await?, maria().await?);
    vault.answer("POST /alex.site/2/ticket", json!({ "ticket": "abc" }));
    vault.answer_with("POST /maria.site/2/ticket", 404, "there is no such app");
    let order = |format: &str, paths: &[&str]| {
        let places: Vec<Value> = paths
            .iter()
            .map(|path| json!({ "part": "files", "path": path }))
            .collect();
        app.post("/apps/site/backups/2/tickets")
            .json(json!({ "format": format, "places": places }))
    };
    let ticket = order("zip", &["/a", "/b "]).acting_as(&alex).await;
    ticket.assert_ok();
    assert_eq!(ticket.json(), json!({ "ticket": "abc" }));
    order("view", &["/a"]).acting_as(&alex).await.assert_ok();
    order("zip", &["/a"]).acting_as(&maria).await.assert_not_found();
    order("exe", &["/a"]).acting_as(&alex).await.assert_invalid(&["format"]);
    order("zip", &[]).acting_as(&alex).await.assert_invalid(&["places"]);
    order("zip", &["/x"; 10_001])
        .acting_as(&alex)
        .await
        .assert_invalid(&["places"]);
    assert_eq!(
        vault.changes(),
        [
            r#"POST /alex.site/2/ticket {"format":"zip","places":[{"part":"files","path":"/a"},{"part":"files","path":"/b "}]}"#,
            r#"POST /alex.site/2/ticket {"format":"view","places":[{"part":"files","path":"/a"}]}"#,
            r#"POST /maria.site/2/ticket {"format":"zip","places":[{"part":"files","path":"/a"}]}"#,
        ]
    );
    let entries = AuditEntry::query()
        .order_by(AuditEntry::id)
        .pluck(AuditEntry::text)
        .await?;
    assert_eq!(
        entries,
        [
            "Downloaded 2 files or folders of backup 2 of site.",
            "Looked at 1 file or folder of backup 2 of site.",
        ]
    );
    Ok(())
}
