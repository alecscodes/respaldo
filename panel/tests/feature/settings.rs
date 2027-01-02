//! What users change about themselves, and their channels.

use std::io::{Read, Write};

use app::models::{Channel, ChannelKind};
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::Value;

use crate::fake_vault::{FakeVault, alex, fake_services, maria};

#[laravel::test]
async fn the_clock_and_the_quiet_hours_are_saved(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let alex = alex().await?;
    assert_eq!(
        (alex.quiet_from.as_str(), alex.quiet_until.as_str()),
        ("22:00", "08:00")
    );
    let save = |time_zone: &'static str, from: &'static str| {
        let form = [("time_zone", time_zone), ("quiet_from", from), ("quiet_until", "07:30")];
        app.put("/settings/preferences")
            .from("/settings")
            .acting_as(&alex)
            .form(form)
    };
    save("Mars/Base", "23:00").await.assert_invalid(&["time_zone"]);
    save("Europe/Bucharest", "24:30").await.assert_invalid(&["quiet_from"]);
    save("Europe/Bucharest", "23:00")
        .await
        .assert_redirect_to("/settings")
        .assert_valid(&["time_zone"]);
    let saved = alex.fresh().await?.unwrap();
    assert_eq!(
        (saved.time_zone.as_str(), saved.quiet_from.as_str()),
        ("Europe/Bucharest", "23:00")
    );
    Ok(())
}

#[laravel::test]
async fn a_new_password_needs_the_old_one(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let alex = alex().await?;
    let save = |current: &'static str, password: &'static str| {
        let form = [
            ("current_password", current),
            ("password", password),
            ("password_confirmation", password),
        ];
        app.put("/settings/password")
            .from("/settings")
            .acting_as(&alex)
            .form(form)
    };
    save("wrong", "a new long password")
        .await
        .assert_invalid_in("password", &["current_password"]);
    save("correct horse battery", "short")
        .await
        .assert_invalid_in("password", &["password"]);
    save("correct horse battery", "a new long password")
        .await
        .assert_redirect_to("/settings");
    let sign_in = app
        .post("/sign-in")
        .form([("name", "alex"), ("password", "a new long password")]);
    sign_in.await.assert_redirect_to("/two-factor-challenge");
    Ok(())
}

#[laravel::test]
async fn new_recovery_codes_replace_the_old_ones(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let alex = alex().await?;
    let codes = async || -> laravel::Result<Vec<String>> {
        let user = alex.fresh().await?.unwrap();
        Ok(user
            .two_factor
            .as_ref()
            .unwrap()
            .recovery_codes()
            .iter()
            .map(ToString::to_string)
            .collect())
    };
    let old = codes().await?;
    let request = app
        .post("/settings/recovery-codes")
        .acting_as(&alex)
        .password_confirmed();
    request.await.assert_redirect_to("/settings/recovery-codes");
    let new = codes().await?;
    assert!(new.len() == old.len() && new.iter().all(|code| !old.contains(code)));
    Ok(())
}

#[laravel::test]
async fn another_phone_starts_two_factor_again(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let alex = alex().await?;
    app.delete("/settings/two-factor")
        .acting_as(&alex)
        .password_confirmed()
        .await
        .assert_redirect_to("/two-factor");
    let alex = alex.fresh().await?.unwrap();
    assert!(!alex.has_two_factor());
    app.get("/shelf")
        .acting_as(&alex)
        .await
        .assert_redirect_to("/two-factor");
    Ok(())
}

#[laravel::test]
async fn a_channel_is_saved_encrypted_and_never_shown(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let alex = alex().await?;
    let add = |kind: &'static str, address: &'static str, token: &'static str| {
        let form = [("kind", kind), ("address", address), ("token", token)];
        app.post("/settings/channels")
            .from("/settings")
            .acting_as(&alex)
            .form(form)
    };
    for (kind, address, token, field) in [
        ("pigeon", "https://example.com", "", "kind"),
        ("ntfy", "ntfy.sh/topic", "", "address"),
        ("webhook", "file:///etc/passwd", "", "address"),
        ("webhook", "", "", "address"),
        ("telegram", "42", "", "token"),
        ("telegram", "42", "1:a/../../x", "token"),
        ("ntfy", "https://ntfy.sh/topic", "a b", "token"),
    ] {
        add(kind, address, token)
            .await
            .assert_invalid_in("channel", &[field])
            .assert_session_missing_input("address")
            .assert_session_missing_input("token");
    }
    add("telegram", "42", "123:secret")
        .await
        .assert_redirect_to("/settings")
        .assert_valid(&["kind"]);
    let row = laravel::db::query!("SELECT address || token FROM channels")
        .scalar::<String>()
        .await?
        .unwrap();
    assert!(!row.contains("123:secret") && !row.contains("42"), "{row}");
    let page = app.get("/settings").acting_as(&alex).await;
    page.assert_inertia()
        .has_count("channels", 1)
        .equals("channels.0.kind", "telegram");
    page.assert_dont_see("123:secret");

    // As long as one of Discord.
    let long = concat!(
        "https://discord.example/api/webhooks/1234567890123456789/",
        "abcdefghijklmnopqrstuvwxyz"
    );
    add("webhook", long, "")
        .await
        .assert_redirect_to("/settings")
        .assert_valid(&["address"]);
    for _ in 0..8 {
        add("ntfy", "https://ntfy.sh/topic", "")
            .await
            .assert_redirect_to("/settings");
    }
    add("ntfy", "https://ntfy.sh/topic", "")
        .await
        .assert_invalid_in("channel", &["kind"]);
    assert_eq!(Channel::query().count().await?, 10);
    Ok(())
}

#[laravel::test]
async fn every_kind_of_channel_gets_its_own_format(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let alex = alex().await?;
    let title = "Respaldo: a test";
    let text = "You get the messages about your backups here.";
    let kinds = [
        (
            ChannelKind::Telegram,
            "42",
            "https://api.telegram.org/bot1:a/sendMessage",
            json!({ "chat_id": "42", "text": format!("{title}\n{text}") }),
        ),
        (
            ChannelKind::Webhook,
            "https://a.example/x",
            "https://a.example/x",
            json!({ "title": title, "text": text }),
        ),
        (
            ChannelKind::Discord,
            "https://b.example/x",
            "https://b.example/x",
            json!({ "content": format!("**{title}**\n{text}") }),
        ),
        (
            ChannelKind::Slack,
            "https://c.example/x",
            "https://c.example/x",
            json!({ "text": format!("*{title}*\n{text}") }),
        ),
    ];
    for (kind, address, url, body) in kinds {
        let http = fake_services(200);
        let channel = create!(Channel {
            user_id: alex.id,
            kind,
            address: address.to_owned(),
            token: "1:a".to_owned()
        })
        .await?;
        let request = app
            .post(format!("/settings/channels/{}/test", channel.id))
            .acting_as(&alex)
            .with_ip([10, 0, 0, channel.id as u8]);
        request.await.assert_redirect();
        http.assert_sent(|request| request.url() == url && request.json::<Value>().is_ok_and(|sent| sent == body));
        assert_eq!(channel.fresh().await?.unwrap().last_error, None);
    }
    Ok(())
}

#[laravel::test]
async fn a_test_that_does_not_arrive_says_why(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let alex = alex().await?;
    let _http = fake_services(403);
    let new = create!(Channel {
        user_id: alex.id,
        kind: ChannelKind::Ntfy,
        address: "https://ntfy.sh/topic".to_owned()
    });
    let channel = new.await?;
    let test = format!("/settings/channels/{}/test", channel.id);
    let answer = app
        .post(&test)
        .from("/settings")
        .acting_as(&alex)
        .follow_redirects()
        .await;
    answer.assert_inertia().flash(
        "toast",
        "The test did not arrive. The service answered with 403 Forbidden.",
    );
    assert!(channel.fresh().await?.unwrap().last_error.is_some());
    Ok(())
}

#[laravel::test]
async fn the_channels_of_others_do_not_exist(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let (alex, maria) = (alex().await?, maria().await?);
    let http = fake_services(200);
    let new = create!(Channel {
        user_id: alex.id,
        kind: ChannelKind::Webhook,
        address: "https://a.example".to_owned()
    });
    let address = format!("/settings/channels/{}", new.await?.id);
    app.delete(&address).acting_as(&maria).await.assert_not_found();
    app.post(format!("{address}/test"))
        .acting_as(&maria)
        .await
        .assert_not_found();
    http.assert_not_sent(|request| request.url().contains("a.example"));
    app.delete(&address).acting_as(&alex).await.assert_redirect();
    assert_eq!(Channel::query().count().await?, 0);
    Ok(())
}

/// Without a fake: a server on this machine must not get a request.
async fn internal_address_is_called(app: &Application) -> laravel::Result<bool> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let alex = alex().await?;
    for address in [
        format!("http://127.0.0.1:{port}/"),
        format!("http://localhost:{port}/"),
        format!("http://[::ffff:127.0.0.1]:{port}/"),
    ] {
        let channel = create!(Channel {
            user_id: alex.id,
            kind: ChannelKind::Webhook,
            address
        })
        .await?;
        app.post(format!("/settings/channels/{}/test", channel.id))
            .acting_as(&alex)
            .await
            .assert_redirect();
        assert!(channel.fresh().await?.unwrap().last_error.is_some());
    }
    Ok(listener.accept().is_ok())
}

#[laravel::test]
async fn a_webhook_cannot_reach_internal_addresses(app: Application) -> laravel::Result<()> {
    assert!(!internal_address_is_called(&app).await?);
    Ok(())
}

fn app_with_internal_webhooks() -> Application {
    app::testing::configure()
        .with_env("RESPALDO_ALLOW_INTERNAL_WEBHOOKS", "true")
        .create()
}

#[laravel::test(app = app_with_internal_webhooks)]
async fn the_administrator_can_allow_internal_addresses(app: Application) -> laravel::Result<()> {
    assert!(internal_address_is_called(&app).await?);
    Ok(())
}

/// The service of a user can answer without an end, and the panel has to keep nothing of it.
#[laravel::test(app = app_with_internal_webhooks)]
async fn the_rest_of_an_answer_is_not_waited_for(app: Application) -> laravel::Result<()> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let alex = alex().await?;
    let channel = create!(Channel {
        user_id: alex.id,
        kind: ChannelKind::Webhook,
        address: format!("http://{}/", listener.local_addr()?)
    })
    .await?;
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 4096]).unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 1000000000\r\n\r\nmore follows")
            .unwrap();
        // Until the panel closes the connection.
        while stream.read(&mut [0; 4096]).is_ok_and(|length| length > 0) {}
    });
    app.post(format!("/settings/channels/{}/test", channel.id))
        .acting_as(&alex)
        .await
        .assert_redirect();
    assert_eq!(channel.fresh().await?.unwrap().last_error, None);
    Ok(())
}
