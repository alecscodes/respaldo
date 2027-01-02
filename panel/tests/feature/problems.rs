//! What the job that runs every 5 minutes finds, and who hears about it.

use app::actions::{LAST_COPY, check_problems};
use app::models::{Channel, ChannelKind, CriticalApp, Problem, User};
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use laravel::{cache, db, task};
use serde_json::Value;

use crate::fake_vault::{FakeVault, HOUR_MS, NOW_MS, admin, alex, backup, fake_services, maria, overview};

async fn give_channel(user: &User) -> laravel::Result<()> {
    create!(Channel {
        user_id: user.id,
        kind: ChannelKind::Webhook,
        address: "https://a.example".to_owned()
    })
    .await?;
    Ok(())
}

/// Alex with a channel, at noon in UTC, after the first message about the machine that is already there.
async fn alex_with_channel() -> laravel::Result<User> {
    let alex = alex().await?;
    give_channel(&alex).await?;
    assert_eq!(
        messages().await?,
        [
            "Respaldo: 1 thing to look at\nweb-1 50d1-8a3e: A new machine was linked. If you do not know this fingerprint, revoke the machine now."
        ]
    );
    Ok(alex)
}

/// Runs the job, and returns what was sent.
async fn messages() -> laravel::Result<Vec<String>> {
    let http = fake_services(200);
    check_problems().await?;
    let text = |sent: &Value| {
        format!(
            "{}\n{}",
            sent["title"].as_str().unwrap(),
            sent["text"].as_str().unwrap()
        )
    };
    Ok(http
        .recorded()
        .iter()
        .filter_map(|(request, _)| request.json::<Value>().ok())
        .map(|sent| text(&sent))
        .collect())
}

/// A machine on which cron ran a minute ago, whatever the time is, with one number changed.
fn overview_now(change: impl FnOnce(&mut Value)) -> Value {
    let mut overview = overview();
    overview["machines"][0]["reported_ms"] = json!(laravel::now().timestamp().as_millisecond() - 60_000);
    change(&mut overview);
    overview
}

#[laravel::test]
async fn a_missed_backup_is_said_once_a_day_until_it_is_there(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    alex_with_channel().await?;
    assert!(messages().await?.is_empty(), "all is well");

    // The backup should have been made at 03:00, and nobody is told before 08:00.
    app.travel(961.minutes());
    vault.answer("GET /overview", overview_now(|_| ()));
    assert!(messages().await?.is_empty(), "it is night");
    app.travel(239.minutes());
    vault.answer("GET /overview", overview_now(|_| ()));
    let missed = "Respaldo: 1 thing to look at\nsite: web-1 did not make its backup in time. The last one is from 31 December, 03:00.";
    assert_eq!(messages().await?, [missed]);
    app.travel(5.minutes());
    assert!(messages().await?.is_empty(), "it was just said");
    app.travel(1435.minutes());
    vault.answer("GET /overview", overview_now(|_| ()));
    assert_eq!(messages().await?, [missed]);

    app.travel(5.minutes());
    vault.answer(
        "GET /overview",
        overview_now(|overview| overview["apps"][0]["running"] = json!("alex.web-1")),
    );
    assert!(messages().await?.is_empty(), "it only began, and can still fail");
    app.travel(5.minutes());
    vault.answer(
        "GET /overview",
        overview_now(|overview| {
            overview["apps"][0]["backups"]["last"] = backup(3, -44);
            overview["machines"][0]["report"]["apps"]["alex.site"]["next"] = json!((NOW_MS + 63 * HOUR_MS) / 1000);
        }),
    );
    assert_eq!(messages().await?, ["Respaldo: solved\nsite: Backups are made again."]);
    assert!(messages().await?.is_empty());
    Ok(())
}

/// The last backup was made 33 hours before.
#[laravel::test]
async fn an_app_that_no_machine_reports_any_more_is_missed(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    alex_with_channel().await?;
    app.travel(24.hours());
    let next = json!((NOW_MS + 99 * HOUR_MS) / 1000);
    let gone = |overview: &mut Value| overview["machines"][0]["report"]["apps"] = json!({});
    type Change = Box<dyn Fn(&mut Value)>;
    let mut changes: Vec<(&str, Change, bool)> = vec![
        ("the report is as always", Box::new(|_| ()), false),
        ("the report has no app", Box::new(gone), true),
        (
            "the report cannot be read",
            Box::new(|o| o["machines"][0]["report"] = json!("x")),
            true,
        ),
        (
            "the machine was revoked",
            Box::new(|o| o["machines"][0]["revoked"] = json!(true)),
            true,
        ),
        (
            "the app is not of this machine",
            Box::new(|o| o["machines"][0]["apps"] = json!([])),
            true,
        ),
    ];
    changes.push((
        "it is made by hand",
        Box::new(move |overview| {
            gone(overview);
            overview["apps"][0]["backups"]["choice"]["at"] = json!([]);
        }),
        false,
    ));
    let recovered = |started_ms: i64| {
        move |overview: &mut Value| {
            overview["machines"][0]["report"] = Value::Null;
            overview["machines"][0]["reported_ms"] = Value::Null;
            overview["started_ms"] = json!(started_ms);
        }
    };
    let start = NOW_MS + 23 * HOUR_MS;
    changes.push(("the vault was just put back", Box::new(recovered(start + 1)), false));
    changes.push(("the vault was put back an hour ago", Box::new(recovered(start)), true));
    changes.push((
        "the vault only started again, and the machine has said that it does nothing",
        Box::new(move |overview| {
            recovered(start + 1)(overview);
            overview["machines"][0]["reported_ms"] = json!(NOW_MS);
        }),
        true,
    ));
    let alex = User::query().first_or_fail().await?;
    for (case, change, is_missed) in changes {
        let answer = overview_now(|overview| {
            overview["machines"][0]["report"]["apps"]["alex.site"]["next"] = next.clone();
            change(overview);
        });
        vault.answer("GET /overview", answer);
        let page = app.get("/shelf").acting_as(&alex).await.assert_inertia();
        let state = page.prop("shelf.apps.0.state").and_then(Value::as_str);
        assert_eq!(state, Some(if is_missed { "missing" } else { "done" }), "{case}");
    }
    let expected = "site: No machine says that it still backs up this app. The last backup is from 31 December, 03:00. If that is right, take away its times.";
    let mut answer = overview_now(gone);
    answer["apps"][0]["running"] = json!("alex.web-1");
    vault.answer("GET /overview", answer.clone());
    assert!(messages().await?.is_empty(), "a backup arrives now");
    answer["apps"][0]["running"] = Value::Null;
    vault.answer("GET /overview", answer);
    assert!(messages().await?[0].contains(expected));
    Ok(())
}

/// Somebody who broke into a machine could frighten another user.
#[laravel::test]
async fn a_machine_says_nothing_about_an_app_that_is_not_its_own(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let alex = alex().await?;
    let mut answer = overview_now(|_| ());
    let mut other = answer["machines"][0].clone();
    (other["id"], other["apps"]) = (json!("maria.laptop"), json!([]));
    other["report"]["apps"]["alex.site"]["failures"] = json!(7);
    answer["machines"].as_array_mut().unwrap().push(other);
    vault.answer("GET /overview", answer);
    let page = app.get("/shelf").acting_as(&alex).await.assert_inertia();
    page.has_count("notices", 0);
    Ok(())
}

#[laravel::test]
async fn a_missed_backup_says_when_cron_stopped(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    alex_with_channel().await?;
    app.travel(1200.minutes());
    let stopped = |minutes: i64| {
        overview_now(|overview| {
            overview["machines"][0]["reported_ms"] = json!(NOW_MS + (1200 - minutes) * 60_000);
        })
    };
    vault.answer("GET /overview", stopped(16));
    let late = "Respaldo: 1 thing to look at\nsite: web-1 did not make its backup in time. The last one is from 31 December, 03:00. Cron has not run there since 1 January, 07:44.";
    assert_eq!(messages().await?, [late]);
    let alex = User::query().first_or_fail().await?;
    vault.answer("GET /overview", stopped(15));
    let page = app.get("/shelf").acting_as(&alex).await.assert_inertia();
    let text = page.prop("notices.0.text").and_then(Value::as_str).unwrap();
    assert!(!text.contains("Cron"), "{text}");
    Ok(())
}

#[laravel::test]
async fn a_critical_app_does_not_wait_for_the_morning(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let alex = alex_with_channel().await?;
    create!(CriticalApp {
        user_id: alex.id,
        name: "site"
    })
    .await?;
    app.travel(961.minutes());
    vault.answer("GET /overview", overview_now(|_| ()));
    assert_eq!(messages().await?.len(), 1);
    Ok(())
}

#[laravel::test]
async fn a_snoozed_problem_is_quiet_until_then(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let alex = alex_with_channel().await?;
    vault.answer(
        "GET /overview",
        overview_now(|overview| {
            overview["machines"][0]["report"]["apps"]["alex.site"]["failures"] = json!(1);
        }),
    );
    let failed = [
        "Respaldo: 1 thing to look at\nsite: The last try on web-1 failed. Run respaldo status on that machine to see why.",
    ];
    app.get("/shelf")
        .acting_as(&alex)
        .await
        .assert_inertia()
        .equals("shelf.apps.0.state", "failed");
    app.post("/snoozes")
        .acting_as(&alex)
        .form([("kind", "failed"), ("about", "alex.site"), ("days", "1")])
        .await
        .assert_redirect();
    assert!(messages().await?.is_empty());
    app.travel(1441.minutes());
    vault.answer(
        "GET /overview",
        overview_now(|overview| {
            overview["machines"][0]["report"]["apps"]["alex.site"]["failures"] = json!(1);
            overview["machines"][0]["report"]["apps"]["alex.site"]["next"] = json!((NOW_MS + 48 * HOUR_MS) / 1000);
        }),
    );
    assert_eq!(messages().await?, failed);
    Ok(())
}

#[laravel::test]
async fn notices_of_the_vault_and_removals_are_told_at_night(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    alex_with_channel().await?;
    app.travel(11.hours());
    vault.answer(
        "GET /overview",
        overview_now(|overview| {
            overview["apps"][0]["notices"] = json!([
                { "kind": "copied-key", "text": "two machines use the key of alex.web-1" },
                { "kind": "disk-full", "text": "the disk of the server is full" },
                { "kind": "near-limit", "text": "almost full" },
                { "kind": "something-new", "text": "from a later vault" },
            ]);
        }),
    );
    let expected = "Respaldo: 2 things to look at\nserver: The disk of the server is full.\nsite: Two machines use the key of alex.web-1.";
    assert_eq!(messages().await?, [expected]);
    vault.answer(
        "GET /overview",
        overview_now(|overview| {
            overview["apps"][0]["notices"] = json!([
                { "kind": "damaged", "text": "backup 2 may miss files" },
                { "kind": "many-changes", "text": "200 of the 210 files of alex.web-1 are gone or different" },
            ]);
        }),
    );
    let expected = "Respaldo: 2 things to look at\nsite: Backup 2 may miss files.\nsite: 200 of the 210 files of alex.web-1 are gone or different.";
    assert_eq!(messages().await?, [expected]);
    vault.answer(
        "GET /overview",
        overview_now(|overview| overview["apps"][0]["backups"]["removed_ms"] = json!(1000)),
    );
    let removed = "Respaldo: 1 thing to look at\nsite: The app was removed. Its backups are deleted 7 days later. Until then you can bring it back.";
    assert_eq!(messages().await?, [removed]);
    Ok(())
}

/// The services take no long messages, and a new machine is told only once.
#[laravel::test]
async fn many_problems_need_more_messages_and_none_is_lost(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    alex_with_channel().await?;
    let answer = overview_now(|overview| {
        let (site, report) = (
            overview["apps"][0].clone(),
            overview["machines"][0]["report"]["apps"]["alex.site"].clone(),
        );
        for number in 0..30 {
            let id = format!("alex.app-{number}");
            let (mut app, mut report) = (site.clone(), report.clone());
            (app["id"], report["failures"]) = (json!(id), json!(2));
            overview["apps"].as_array_mut().unwrap().push(app);
            overview["machines"][0]["apps"].as_array_mut().unwrap().push(json!(id));
            overview["machines"][0]["report"]["apps"][&id] = report;
        }
        let mut machine = overview["machines"][0].clone();
        (machine["id"], machine["report"]) = (json!("alex.unknown"), Value::Null);
        overview["machines"].as_array_mut().unwrap().push(machine);
    });
    vault.answer("GET /overview", answer);
    let sent = messages().await?;
    assert_eq!(sent.len(), 2);
    let all = sent.join("\n");
    assert!((0..30).all(|number| all.contains(&format!("\napp-{number}: Several tries"))));
    assert!(all.contains("unknown 50d1-8a3e: A new machine was linked."));
    Ok(())
}

/// The disk is full for all, and the administrator is the one who can do something about it.
#[laravel::test]
async fn an_administrator_without_apps_hears_that_the_disk_is_full(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let (admin, maria) = (admin().await?, maria().await?);
    give_channel(&admin).await?;
    vault.answer(
        "GET /overview",
        overview_now(|overview| {
            overview["apps"][0]["notices"] = json!([
                { "kind": "disk-full", "text": "the disk of the server is full" },
                { "kind": "damaged", "text": "only for alex" },
            ]);
        }),
    );
    let expected = "Respaldo: 1 thing to look at\nserver: The disk of the server is full.";
    assert_eq!(messages().await?, [expected]);

    let shelf = app.get("/shelf").acting_as(&admin).await;
    shelf
        .assert_inertia()
        .has_count("notices", 1)
        .equals("notices.0.kind", "disk_full")
        .has_count("shelf.apps", 0);
    let snooze = |user| {
        app.post("/snoozes")
            .acting_as(user)
            .form([("kind", "disk_full"), ("about", "server"), ("days", "2")])
    };
    snooze(&maria).await.assert_not_found();
    snooze(&admin).await.assert_redirect();
    app.travel(1441.minutes());
    assert!(messages().await?.is_empty(), "it was put off for two days");
    Ok(())
}

fn with_a_copy() -> Application {
    app::testing::configure()
        .with_envs([("RESPALDO_COPY_FOLDER", "/somewhere")])
        .create()
}

#[laravel::test(app = with_a_copy)]
async fn an_administrator_hears_that_the_panel_is_not_copied(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let admin = admin().await?;
    give_channel(&admin).await?;
    let old = "Respaldo: 1 thing to look at\npanel: The panel has not been copied for more than a day. Run respaldo-panel panel:copy on the server to see why.";
    assert!(messages().await?.is_empty(), "there is no off-site copy");
    vault.answer(
        "GET /overview",
        overview_now(|overview| {
            overview["offsite"] =
                json!({ "repository": "/mnt/copy", "last_ms": NOW_MS, "problem": null, "running": false });
        }),
    );
    let day_ago = laravel::now().timestamp() - 24.hours();
    cache::put(LAST_COPY, day_ago, 1.day()).await?;
    assert!(messages().await?.is_empty(), "it is one day exactly");
    cache::forget(LAST_COPY).await?;
    give_channel(&alex().await?).await?;
    let sent = messages().await?;
    let about_it: Vec<_> = sent.iter().filter(|text| text.contains("panel:")).collect();
    assert_eq!(about_it, [old], "never since the vault started two days ago");
    assert_eq!(sent.len(), 2, "alex only hears about the new machine");
    app.get("/shelf")
        .acting_as(&admin)
        .await
        .assert_inertia()
        .equals("notices.0.about", "panel");
    Ok(())
}

#[laravel::test]
async fn an_error_with_one_user_does_not_stop_the_others(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    give_channel(&maria().await?).await?;
    db::query!("UPDATE channels SET address = 'not encrypted'")
        .statement()
        .await?;
    give_channel(&alex().await?).await?;
    assert_eq!(messages().await?.len(), 1);
    app.get("/health").await.assert_ok();
    Ok(())
}

#[laravel::test]
async fn only_an_administrator_hears_about_the_offsite_copy(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let (alex, admin) = (alex().await?, admin().await?);
    let two_days = NOW_MS - 48 * HOUR_MS;
    let copy = |last_ms: Value, problem: Value| {
        overview_now(|overview| {
            overview["offsite"] = json!({
                "repository": "/mnt/copy", "last_ms": last_ms, "problem": problem, "running": false,
            });
        })
    };
    let expected = [
        (json!(two_days), Value::Null, None),
        (Value::Null, Value::Null, None),
        (
            json!(two_days - 1),
            Value::Null,
            Some((
                "offsite_old",
                "The last full off-site copy is from 29 December, 11:59. It should be made every day.",
            )),
        ),
        (
            json!(NOW_MS),
            json!("no space left on device"),
            Some((
                "offsite_failed",
                "The off-site copy failed, and is tried again every hour: No space left on device.",
            )),
        ),
    ];
    for (last_ms, problem, finding) in expected {
        vault.answer("GET /overview", copy(last_ms, problem));
        let page = app.get("/shelf").acting_as(&admin).await.assert_inertia();
        page.has_count("notices", usize::from(finding.is_some()));
        if let Some((kind, text)) = finding {
            page.equals("notices.0.kind", kind).equals("notices.0.text", text);
        }
        let page = app.get("/shelf").acting_as(&alex).await;
        page.assert_inertia().has_count("notices", 0);
        assert!(!page.text().contains("/mnt/copy"));
    }
    Ok(())
}

/// Otherwise every problem would be solved and opened again.
#[laravel::test]
async fn a_vault_that_does_not_answer_solves_nothing(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    alex_with_channel().await?;
    let failing =
        overview_now(|overview| overview["machines"][0]["report"]["apps"]["alex.site"]["failures"] = json!(2));
    vault.answer("GET /overview", failing.clone());
    assert_eq!(messages().await?.len(), 1);
    app.get("/health").await.assert_ok().assert_see("ok");
    let sleeps = task::fake_sleep();
    vault.answer_with("GET /overview", 500, "broken");
    app.get("/health").await.assert_status(503).assert_dont_see("vault");
    let unreachable =
        "Respaldo: 1 thing to look at\nserver: The vault does not answer. No backup can be made until it does.";
    assert_eq!(messages().await?, [unreachable]);
    assert_eq!(sleeps.slept().len(), 6, "for a minute");
    vault.answer("GET /overview", failing);
    assert_eq!(
        messages().await?,
        ["Respaldo: solved\nserver: The vault answers again."]
    );
    Ok(())
}

#[laravel::test]
async fn at_night_a_silent_vault_wakes_only_who_has_a_critical_app(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let alex = alex_with_channel().await?;
    app.travel(12.hours());
    let _sleeps = task::fake_sleep();
    vault.answer_with("GET /overview", 500, "broken");
    assert!(messages().await?.is_empty());
    create!(CriticalApp {
        user_id: alex.id,
        name: "site"
    })
    .await?;
    assert_eq!(messages().await?.len(), 1);
    Ok(())
}

#[laravel::test]
async fn a_message_that_did_not_arrive_is_sent_again(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let alex = alex().await?;
    give_channel(&alex).await?;
    let http = fake_services(500);
    check_problems().await?;
    assert_eq!(
        Problem::query().filter(Problem::told_at.is_not_null()).count().await?,
        0
    );
    drop(http);
    assert_eq!(messages().await?.len(), 1);
    assert!(messages().await?.is_empty());
    Ok(())
}

#[laravel::test]
async fn a_silent_machine_is_a_problem_after_a_day(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    alex_with_channel().await?;
    app.travel(1439.minutes());
    let mut silent = overview();
    silent["machines"][0]["report"]["apps"]["alex.site"]["next"] = Value::Null;
    vault.answer("GET /overview", silent.clone());
    assert!(messages().await?.is_empty(), "it is one day exactly");
    app.travel(1.minute());
    let expected = "Respaldo: 1 thing to look at\nweb-1: Nothing was heard from this machine since 31 December, 11:59. Is it on, and is cron running?";
    assert_eq!(messages().await?, [expected]);
    silent["machines"][0]["reported_ms"] = Value::Null;
    let now_ms = json!(laravel::now().timestamp().as_millisecond());
    let solved = ["Respaldo: solved\nweb-1: The machine is back."];
    silent["machines"][0]["seen_ms"] = now_ms.clone();
    vault.answer("GET /overview", silent.clone());
    assert_eq!(
        messages().await?,
        solved,
        "cron never ran there, but it was just linked"
    );
    // After the vault was put back from the off-site copy, it knows nothing of its machines.
    silent["machines"][0]["seen_ms"] = Value::Null;
    vault.answer("GET /overview", silent.clone());
    let expected = "Respaldo: 1 thing to look at\nweb-1: Nothing was heard from this machine since 29 December, 12:00. Is it on, and is cron running?";
    assert_eq!(messages().await?, [expected]);
    silent["started_ms"] = now_ms;
    vault.answer("GET /overview", silent);
    assert_eq!(messages().await?, solved);
    Ok(())
}

#[laravel::test]
async fn a_summary_comes_every_monday_also_when_all_is_well(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    alex_with_channel().await?;
    // Monday, 4 January 2027.
    let good = |overview: &mut Value| {
        overview["machines"][0]["report"]["apps"]["alex.site"]["next"] = json!((NOW_MS + 400 * HOUR_MS) / 1000);
    };
    // The app of a first upload that was given up says nothing.
    let good = |overview: &mut Value| {
        good(overview);
        let mut unused = overview["apps"][0].clone();
        unused["id"] = json!("alex.archives");
        unused["backups"]["count"] = json!(0);
        unused["backups"]["last"] = Value::Null;
        overview["apps"].as_array_mut().unwrap().push(unused);
    };
    app.travel_to("2027-01-04T07:59:00Z".parse::<Timestamp>()?);
    vault.answer("GET /overview", overview_now(good));
    assert!(messages().await?.is_empty());
    app.travel(1.minute());
    let expected =
        "Respaldo this week: all is well\n1 of 1 apps have a good backup.\nsite: done, last backup 31 December, 03:00";
    assert_eq!(messages().await?, [expected]);
    app.travel(5.minutes());
    assert!(messages().await?.is_empty());
    let mut alex = User::query().first_or_fail().await?;
    update!(alex {
        quiet_until: "10:00".to_owned()
    })
    .await?;
    for (time, count) in [("2027-01-11T09:59:00Z", 0), ("2027-01-11T10:00:00Z", 1)] {
        app.travel_to(time.parse::<Timestamp>()?);
        vault.answer("GET /overview", overview_now(good));
        assert_eq!(messages().await?.len(), count, "{time}");
    }
    app.travel_to("2027-01-05T09:00:00Z".parse::<Timestamp>()?);
    vault.answer("GET /overview", overview_now(good));
    assert!(messages().await?.is_empty(), "it is Tuesday");
    Ok(())
}

#[laravel::test]
async fn a_closed_user_hears_nothing(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let mut alex = alex().await?;
    give_channel(&alex).await?;
    update!(alex {
        closed_at: laravel::now()
    })
    .await?;
    assert!(messages().await?.is_empty());
    Ok(())
}
