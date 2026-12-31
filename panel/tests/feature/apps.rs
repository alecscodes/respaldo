//! What a user can do with an app and its backups.

use app::models::{AuditEntry, CriticalApp};
use laravel::testing::prelude::*;
use serde_json::Value;

use crate::fake_vault::{FakeVault, NOW, alex, backup, maria, overview};

/// The choice in the overview, as the vault gets it back after a change.
const CHOICE: &str = r#"{"retention":null,"limit_mb":1024,"at":["03:00"]}"#;

async fn entries() -> laravel::Result<Vec<String>> {
    AuditEntry::query()
        .order_by(AuditEntry::id)
        .pluck(AuditEntry::text)
        .await
}

#[laravel::test]
async fn the_page_of_an_app_shows_its_backups(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let (mut listed, new) = (backup(1, 33), backup(2, 9));
    (listed["size"], listed["added"]) = (json!(5000), json!(70));
    vault.answer("GET /alex.site", json!([listed, new]));
    vault.answer("GET /alex.site/preview?daily=30&weekly=12&monthly=24", json!([]));
    vault.answer(
        "GET /alex.site/space",
        json!({ "backups": [{ "backup": 1, "frees": 7 }] }),
    );
    let page = app.get("/apps/site").acting_as(&alex().await?).await.assert_inertia();
    page.component("Apps/Show")
        .equals("name", "site")
        .has_count("backups", 2)
        .has_count("previews", 4)
        .equals("previews.0.trash", json!([1]))
        .equals("previews.2.trash", json!([]))
        .equals("backups.0.size", 5000)
        .equals("backups.1.size", Value::Null);
    page.has_count("shelf.apps", 1).missing("space");
    page.reload_only(&["space"])
        .await
        .equals("space", json!([{ "backup": 1, "frees": 7 }]));
    Ok(())
}

#[laravel::test]
async fn the_shelf_has_only_the_problems_that_are_there(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let alex = alex().await?;
    app.travel_to(NOW.parse::<laravel::time::Timestamp>()?);
    app.get("/shelf")
        .acting_as(&alex)
        .await
        .assert_inertia()
        .component("Home")
        .has_count("notices", 0);
    app.travel(17.hours());
    let page = app.get("/shelf").acting_as(&alex).await.assert_inertia();
    page.has_count("notices", 1)
        .equals("notices.0.kind", "missed")
        .equals("shelf.apps.0.state", "missing");
    Ok(())
}

#[laravel::test]
async fn every_change_reaches_the_vault_and_the_log(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let alex = alex().await?;
    let changes = [
        (
            "POST",
            "/apps/site/backup-requests",
            "POST /alex.site/now",
            "Asked for a backup of site.",
        ),
        (
            "POST",
            "/apps/site/backups/1/keep",
            "POST /alex.site/1/keep",
            "Marked backup 1 of site as Keep.",
        ),
        (
            "DELETE",
            "/apps/site/backups/1/keep",
            "POST /alex.site/1/unkeep",
            "Removed Keep from backup 1 of site.",
        ),
        (
            "POST",
            "/apps/site/backups/1/trash",
            "POST /alex.site/1/trash",
            "Moved backup 1 of site to the trash.",
        ),
        (
            "DELETE",
            "/apps/site/backups/1/trash",
            "POST /alex.site/1/untrash",
            "Took backup 1 of site out of the trash.",
        ),
        ("DELETE", "/apps/site", "DELETE /alex.site", "Removed the app site."),
        (
            "DELETE",
            "/apps/site/removal",
            "POST /alex.site/back",
            "Brought the app site back.",
        ),
        (
            "POST",
            "/apps/site/trusted-machines/web-1",
            "POST /alex.site/trust/alex.web-1",
            "Ended the alarm about the key of web-1 in site.",
        ),
        (
            "POST",
            "/apps/site/acceptance",
            "POST /alex.site/accept",
            "Accepted what happened to site. Old backups are deleted again.",
        ),
    ];
    for (method, address, _, _) in changes {
        let request = app
            .request(method.parse().unwrap(), address)
            .from("/apps/site")
            .with_ip([192, 0, 2, 7]);
        request
            .acting_as(&alex)
            .password_confirmed()
            .await
            .assert_redirect_to("/apps/site");
    }
    assert_eq!(vault.changes(), changes.map(|(_, _, request, _)| request));
    assert_eq!(entries().await?, changes.map(|(_, _, _, entry)| entry));
    app.assert_database_has(
        "audit_entries",
        json!({ "account": "alex", "actor": "alex", "ip_address": "192.0.2.7" }),
    )
    .await;
    Ok(())
}

/// The sentence of the vault is shown, and nothing is written down that did not happen.
#[laravel::test]
async fn a_refusal_of_the_vault_is_shown(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    vault.answer_with("POST /alex.site/1/trash", 409, "remove Keep first");
    let request = app
        .post("/apps/site/backups/1/trash")
        .from("/apps/site")
        .acting_as(&alex().await?);
    request
        .follow_redirects()
        .await
        .assert_ok()
        .assert_inertia()
        .flash("toast", "Remove Keep first.");
    assert!(entries().await?.is_empty());
    Ok(())
}

#[laravel::test]
async fn the_schedule_changes_and_the_rest_of_the_choice_stays(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let alex = alex().await?;
    let save = |at: Value| {
        app.put("/apps/site/schedule")
            .from("/apps/site")
            .acting_as(&alex)
            .json(json!({ "at": at }))
    };
    save(json!(["01:00", "13:30"])).await.assert_redirect_to("/apps/site");
    save(json!([])).await.assert_redirect_to("/apps/site");
    for wrong in [
        json!(["25:00"]),
        json!(["1:00 AM"]),
        json!(["01:00", "01:00"]),
        json!(vec!["01:00"; 25]),
        json!("x"),
    ] {
        save(wrong).await.assert_unprocessable();
    }
    let sent = |at: &str| format!("PUT /alex.site {}", CHOICE.replace(r#""03:00""#, at));
    assert_eq!(vault.changes(), [sent(r#""01:00","13:30""#), sent("")]);
    Ok(())
}

/// The vault takes a whole choice, so the second change has to read what the first one wrote.
#[laravel::test]
async fn two_changes_at_the_same_time_wait_for_each_other(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let alex = alex().await?;
    laravel::task::join!(
        app.put("/apps/site/schedule")
            .acting_as(&alex)
            .json(json!({ "at": [] })),
        app.put("/apps/site/limit").acting_as(&alex).form([("limit_gb", "40")])
    );
    let requests = vault.requests();
    let kinds: Vec<&str> = requests.iter().map(|request| &request[..3]).collect();
    assert_eq!(kinds, ["GET", "PUT", "GET", "PUT"]);
    Ok(())
}

/// The browser would show nothing at all.
#[laravel::test]
async fn a_moment_that_no_calendar_has_makes_the_report_unreadable(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let alex = alex().await?;
    let mut answer = overview();
    for (next, has_report) in [
        (json!(253_402_207_200_i64), true),
        (json!(9_000_000_000_000_000_i64), false),
    ] {
        answer["machines"][0]["report"]["apps"]["alex.site"]["next"] = next;
        vault.answer("GET /overview", answer.clone());
        let page = app.get("/apps/site").acting_as(&alex).await.assert_inertia();
        let report = page.prop("shelf.machines.0.report").unwrap();
        assert_eq!(report.is_object(), has_report);
    }
    Ok(())
}

#[laravel::test]
async fn keeping_less_needs_the_password_and_keeping_more_does_not(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let alex = alex().await?;
    let save = |daily: usize, weekly: usize, monthly: usize| {
        let form = [("daily", daily), ("weekly", weekly), ("monthly", monthly)];
        app.put("/apps/site/retention")
            .from("/apps/site")
            .acting_as(&alex)
            .form(form)
    };
    for (daily, weekly, monthly) in [(6, 4, 6), (7, 3, 6), (30, 12, 5)] {
        save(daily, weekly, monthly).await.assert_redirect_to("/confirm");
    }
    // The numbers of the app count, not those of the server.
    let mut own = overview();
    own["apps"][0]["backups"]["choice"]["retention"] = json!({ "daily": 30, "weekly": 4, "monthly": 6 });
    vault.answer("GET /overview", own);
    save(29, 4, 6).await.assert_redirect_to("/confirm");
    vault.answer("GET /overview", overview());
    save(0, 4, 6).await.assert_invalid(&["daily"]);
    save(367, 4, 6).await.assert_invalid(&["daily"]);
    assert!(vault.changes().is_empty());
    save(30, 12, 24).await.assert_redirect_to("/apps/site");
    save(1, 0, 0)
        .password_confirmed()
        .await
        .assert_redirect_to("/apps/site");
    let sent = |numbers: &str| format!("PUT /alex.site {}", CHOICE.replace("null", numbers));
    let expected = [
        r#"{"daily":30,"weekly":12,"monthly":24}"#,
        r#"{"daily":1,"weekly":0,"monthly":0}"#,
    ]
    .map(sent);
    assert_eq!(vault.changes(), expected);
    Ok(())
}

#[laravel::test]
async fn the_limit_of_an_app_is_in_gb(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let alex = alex().await?;
    let save = |limit: &'static str| {
        let request = app.put("/apps/site/limit").from("/apps/site").acting_as(&alex);
        request.form([("limit_gb", limit)])
    };
    save("40").await.assert_redirect_to("/apps/site");
    save("").await.assert_redirect_to("/apps/site");
    for wrong in ["0", "-1", "1.5", "1000001", "99999999999999999999"] {
        save(wrong).await.assert_invalid(&["limit_gb"]);
    }
    let retention = json!({ "daily": 1, "weekly": 2, "monthly": 3 });
    let mut own = overview();
    own["apps"][0]["backups"]["choice"]["retention"] = retention.clone();
    vault.answer("GET /overview", own);
    save("1").await.assert_redirect_to("/apps/site");
    let sent = |limit: &str| format!("PUT /alex.site {}", CHOICE.replace("1024", limit));
    let with_own = CHOICE.replace("null", &retention.to_string());
    assert_eq!(
        vault.changes(),
        [sent("40960"), sent("null"), format!("PUT /alex.site {with_own}")]
    );
    Ok(())
}

#[laravel::test]
async fn an_app_is_critical_for_its_own_user_only(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let (alex, maria) = (alex().await?, maria().await?);
    let mark = || app.post("/apps/site/critical").from("/apps/site");
    mark().acting_as(&alex).await.assert_redirect_to("/apps/site");
    mark().acting_as(&alex).await.assert_redirect_to("/apps/site");
    assert_eq!(CriticalApp::names_of(&alex).await?, ["site"]);
    mark().acting_as(&maria).await;
    app.delete("/apps/site/critical")
        .acting_as(&maria)
        .await
        .assert_redirect();
    assert_eq!(CriticalApp::query().count().await?, 1);
    app.delete("/apps/site/critical")
        .acting_as(&alex)
        .await
        .assert_redirect();
    assert_eq!(CriticalApp::query().count().await?, 0);
    Ok(())
}

#[laravel::test]
async fn a_problem_can_be_snoozed(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let (alex, maria) = (alex().await?, maria().await?);
    app.travel_to(NOW.parse::<laravel::time::Timestamp>()?);
    app.travel(17.hours());
    let snooze = |days: &'static str| {
        app.post("/snoozes")
            .form([("kind", "missed"), ("about", "alex.site"), ("days", days)])
    };
    snooze("7").acting_as(&maria).await.assert_not_found();
    snooze("31").acting_as(&alex).await.assert_invalid(&["days"]);
    snooze("7").acting_as(&alex).await.assert_redirect();
    let page = app.get("/shelf").acting_as(&alex).await.assert_inertia();
    page.equals("notices.0.snoozed_until", "2027-01-08T05:00:00Z");
    app.travel(8.days());
    app.get("/shelf")
        .acting_as(&alex)
        .await
        .assert_inertia()
        .equals("notices.0.snoozed_until", Value::Null);
    Ok(())
}

#[laravel::test]
async fn the_recovery_kit_of_an_app_is_a_file_that_is_kept_nowhere(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    vault.answer(
        "GET /alex.site/kit",
        json!({ "password": "5ec4e7", "trust": { "alex.web-1": ["aa11", "bb22"] } }),
    );
    let (alex, maria) = (alex().await?, maria().await?);
    let get = |user| app.get("/apps/site/kit").acting_as(user);
    get(&alex).await.assert_redirect_to("/confirm");
    get(&maria).password_confirmed().await.assert_not_found();
    assert!(entries().await?.is_empty());
    let kit = get(&alex).password_confirmed().await;
    kit.assert_ok()
        .assert_header("cache-control", "no-store")
        .assert_header("content-disposition", "attachment; filename=\"respaldo-site.txt\"");
    for fact in [
        "Restic password:      5ec4e7",
        "Key of the server:    vault",
        "    \"alex.web-1\" = [\"aa11\", \"bb22\"]\n",
        "respaldo restore site --target back",
        "restic -r <data of the server>/apps/alex.site snapshots",
    ] {
        assert!(kit.text().contains(fact), "{fact} is not in\n{}", kit.text());
    }
    assert_eq!(entries().await?, ["Downloaded the recovery kit of site."]);
    Ok(())
}
