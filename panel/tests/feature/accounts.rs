//! Making users, signing in, and what a session may do.

use app::actions::{is_setup_code, setup_code};
use app::models::{AuditEntry, CONSOLE, Invitation, User};
use laravel::auth::TwoFactorCredentials;
use laravel::crypt::Encrypted;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::url;

use crate::fake_vault::{FakeVault, admin, alex, maria};

const PASSWORD: &str = "correct horse battery";

fn sign_up(name: &str) -> Vec<(&str, &str)> {
    let password = "a long enough password";
    let mut form = vec![
        ("name", name),
        ("password", password),
        ("password_confirmation", password),
    ];
    form.extend([("time_zone", "Europe/Bucharest"), ("terms", "1")]);
    form
}

fn with<'a>(mut form: Vec<(&'a str, &'a str)>, field: &'a str, value: &'a str) -> Vec<(&'a str, &'a str)> {
    form.retain(|(name, _)| *name != field);
    form.push((field, value));
    form
}

/// A browser of its own.
async fn sign_in(app: &Application, user: &User) -> laravel::Result<TestResponse> {
    let asked = app
        .post("/sign-in")
        .form([("name", user.name.as_str()), ("password", PASSWORD)])
        .await;
    let code = [("code", user.two_factor.as_ref().unwrap().current_code())];
    let signed_in = app
        .post("/two-factor-challenge")
        .with_cookies_from(&asked)
        .form(code)
        .await;
    signed_in.assert_authenticated_as(user);
    Ok(signed_in)
}

#[laravel::test]
async fn the_first_visit_makes_the_administrator_once(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let code = setup_code().await?.unwrap();
    app.travel(400.days());
    app.command("setup:code")
        .await
        .assert_successful()
        .assert_output_contains(&code);
    app.get("/setup")
        .await
        .assert_inertia()
        .component("Auth/SignUp")
        .equals("needsCode", true);

    let wrong = with(sign_up("alex"), "code", "wrong");
    app.post("/setup")
        .from("/setup")
        .form(wrong)
        .await
        .assert_redirect_back_with_errors(&["code"]);
    let form = with(sign_up("alex"), "code", &code);
    for (field, value) in [
        ("terms", "0"),
        ("name", "Alex"),
        ("password", "short"),
        ("time_zone", "Mars/Base"),
    ] {
        let request = app.post("/setup").from("/setup").with_ip([10, 0, 0, field.len() as u8]);
        request
            .form(with(form.clone(), field, value))
            .await
            .assert_invalid(&[field]);
    }
    assert!(!User::query().exists().await?);

    let request = app.post("/setup").with_ip([10, 0, 1, 1]).form(form.clone());
    request.await.assert_redirect_to("/two-factor").assert_authenticated();
    let alex = User::first_where(User::name.eq("alex")).await?.unwrap();
    assert!(alex.is_admin && !alex.has_two_factor());
    assert_eq!(alex.time_zone, "Europe/Bucharest");

    app.get("/setup").await.assert_not_found();
    app.post("/setup")
        .with_ip([10, 0, 1, 2])
        .form(with(form, "name", "eve"))
        .await
        .assert_not_found();
    assert!(
        is_setup_code(&code).await?,
        "the code alone is worth nothing once there is a user"
    );
    app.command("setup:code").await.assert_successful().assert_no_output();
    Ok(())
}

#[laravel::test]
async fn an_invitation_makes_one_user_with_a_limit(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let invitation = create!(Invitation {
        limit_gb: 5,
        expires_at: laravel::now() + 7.days()
    })
    .await?;
    let link = url::temporary_signed_route(app::http::handlers::sign_ups::create, 7.days(), &invitation)?;
    app.get(&link)
        .await
        .assert_inertia()
        .equals("needsCode", false)
        .equals("limitGb", 5);
    app.get(format!("{link}0")).await.assert_forbidden();
    app.get(format!("/invitations/{}", invitation.id))
        .await
        .assert_forbidden();
    app.post(format!("/invitations/{}", invitation.id))
        .form(sign_up("maria"))
        .await
        .assert_forbidden();

    app.post(&link)
        .form(with(sign_up("maria"), "terms", ""))
        .await
        .assert_invalid(&["terms"]);
    app.post(&link).form(sign_up(CONSOLE)).await.assert_invalid(&["name"]);
    // The vault has an app of alex, whom the panel does not know. A guest must not become alex.
    app.post(&link).form(sign_up("alex")).await.assert_invalid(&["name"]);
    app.post(&link)
        .form(sign_up("maria"))
        .await
        .assert_redirect_to("/two-factor");
    let maria = User::first_where(User::name.eq("maria")).await?.unwrap();
    assert!(!maria.is_admin);
    assert_eq!(vault.changes(), ["PUT /accounts/maria 5120"]);

    app.get(&link).await.assert_not_found();
    app.post(&link)
        .with_ip([10, 0, 0, 9])
        .form(sign_up("eve"))
        .await
        .assert_not_found();
    assert_eq!(User::query().count().await?, 1);
    Ok(())
}

#[laravel::test]
async fn two_people_with_one_link_at_the_same_time_make_one_user(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let invitation = create!(Invitation {
        expires_at: laravel::now() + 7.days()
    })
    .await?;
    let link = url::temporary_signed_route(app::http::handlers::sign_ups::create, 7.days(), &invitation)?;
    laravel::task::join!(
        app.post(&link).form(sign_up("maria")),
        app.post(&link).form(sign_up("eve"))
    );
    assert_eq!(User::query().count().await?, 1);
    Ok(())
}

#[laravel::test]
async fn of_two_people_who_choose_one_name_at_the_same_time_one_gets_it(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let mut links = vec![];
    for limit_gb in [5, 9] {
        let invitation = create!(Invitation {
            limit_gb,
            expires_at: laravel::now() + 7.days()
        })
        .await?;
        let link = url::temporary_signed_route(app::http::handlers::sign_ups::create, 7.days(), &invitation)?;
        links.push(link);
    }
    let (first, second) = laravel::task::join!(
        app.post(&links[0]).form(sign_up("maria")),
        app.post(&links[1]).form(sign_up("maria"))
    );
    let (winner, loser) = if first.status() == 302 && first.header("location").unwrap().ends_with("/two-factor") {
        (first, second)
    } else {
        (second, first)
    };
    winner.assert_redirect_to("/two-factor");
    loser.assert_invalid(&["name"]);
    assert_eq!(User::query().count().await?, 1);
    assert_eq!(vault.changes().len(), 1, "the limit of the winner stays");
    assert_eq!(
        Invitation::query()
            .filter(Invitation::used_at.is_null())
            .count()
            .await?,
        1
    );
    Ok(())
}

#[laravel::test]
async fn an_invitation_ends_after_seven_days(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    app.freeze_time();
    let invitation = create!(Invitation {
        expires_at: laravel::now() + 7.days()
    })
    .await?;
    let link = url::temporary_signed_route(app::http::handlers::sign_ups::create, 7.days(), &invitation)?;
    app.travel(167.hours());
    app.get(&link).await.assert_ok();
    app.travel(2.hours());
    app.get(&link).await.assert_forbidden();
    app.post(&link).form(sign_up("maria")).await.assert_forbidden();
    assert!(!User::query().exists().await?);
    Ok(())
}

#[laravel::test]
async fn a_new_user_sets_up_two_factor_and_gets_recovery_codes(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let user = create!(User::factory() { name: "alex", two_factor: None::<Encrypted<TwoFactorCredentials>> }).await?;
    let form = [("name", "alex"), ("password", PASSWORD)];
    let signed_in = app.post("/sign-in").form(form).await;
    signed_in.assert_authenticated_as(&user);
    let setup = app.get("/two-factor").with_cookies_from(&signed_in).await;
    setup
        .assert_inertia()
        .component("Auth/TwoFactor")
        .has("qrCode")
        .has("secret");

    let wrong = app
        .post("/two-factor")
        .with_cookies_from(&setup)
        .form([("code", "000000")])
        .await;
    wrong.assert_invalid(&["code"]);
    app.get("/shelf")
        .with_cookies_from(&setup)
        .await
        .assert_redirect_to("/two-factor");
    let code = setup.two_factor_code();
    let confirmed = app
        .post("/two-factor")
        .with_cookies_from(&setup)
        .form([("code", code)])
        .await;
    confirmed.assert_redirect_to("/settings/recovery-codes");
    app.get("/settings/recovery-codes")
        .with_cookies_from(&confirmed)
        .await
        .assert_inertia()
        .has_count("codes", 8);
    app.get("/two-factor")
        .with_cookies_from(&confirmed)
        .await
        .assert_not_found();
    Ok(())
}

#[laravel::test]
async fn signing_in_needs_the_password_and_a_code(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let credentials = TwoFactorCredentials::generate()?;
    let user = create!(User::factory() { name: "alex", two_factor: &credentials }).await?;
    let wrong = [("name", "alex"), ("password", "wrong")];
    app.post("/sign-in")
        .form(wrong)
        .await
        .assert_invalid(&["name"])
        .assert_guest();

    let form = [("name", "Alex"), ("password", PASSWORD)];
    let asked = app.post("/sign-in").form(form).await;
    asked.assert_redirect_to("/two-factor-challenge").assert_guest();
    app.get("/shelf")
        .with_cookies_from(&asked)
        .await
        .assert_redirect_to("/sign-in");
    let challenge = || app.post("/two-factor-challenge").with_cookies_from(&asked);
    challenge()
        .form([("code", "000000")])
        .await
        .assert_invalid(&["code"])
        .assert_guest();
    let signed_in = challenge().form([("code", credentials.current_code())]).await;
    signed_in.assert_redirect_to("/shelf").assert_authenticated_as(&user);
    assert_eq!(AuditEntry::query().pluck(AuditEntry::text).await?, ["Signed in."]);
    app.get("/apps/site").with_cookies_from(&signed_in).await.assert_ok();
    // Signing in does not count as the confirmation of a dangerous action.
    app.delete("/apps/site")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/confirm");

    app.post("/sign-out")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/")
        .assert_guest();
    Ok(())
}

#[laravel::test]
async fn guessing_is_stopped(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let user = alex().await?;
    let sign_in = |password: &'static str| app.post("/sign-in").form([("name", "alex"), ("password", password)]);
    for _ in 0..5 {
        sign_in("wrong").await.assert_guest();
    }
    let refused = sign_in(PASSWORD).await;
    refused.assert_guest();
    assert_ne!(
        refused.header("location"),
        Some("/two-factor-challenge"),
        "the right password is refused too"
    );

    let another = |n: usize| {
        app.post("/sign-in")
            .form([("name", format!("user-{n}")), ("password", "wrong".into())])
    };
    for n in 6..20 {
        another(n).await.assert_redirect();
    }
    another(20).await.assert_too_many_requests();

    let confirm = || {
        app.post("/confirm")
            .acting_as(&user)
            .json(json!({ "password": "wrong", "code": "000000" }))
    };
    for _ in 0..5 {
        confirm().await.assert_unprocessable();
    }
    confirm().await.assert_too_many_requests();
    Ok(())
}

#[laravel::test]
async fn a_dangerous_action_is_confirmed_with_password_and_code(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let credentials = TwoFactorCredentials::generate()?;
    let user = create!(User::factory() { name: "alex", two_factor: &credentials }).await?;
    let confirm = |password: &'static str, code: String| {
        app.post("/confirm")
            .acting_as(&user)
            .json(json!({ "password": password, "code": code }))
    };
    let only_password = confirm(PASSWORD, "000000".to_owned()).await;
    only_password.assert_unprocessable();
    app.delete("/apps/site")
        .acting_as(&user)
        .with_cookies_from(&only_password)
        .await
        .assert_redirect_to("/confirm");
    let only_code = confirm("wrong", credentials.current_code()).await;
    only_code.assert_unprocessable();
    app.delete("/apps/site")
        .acting_as(&user)
        .with_cookies_from(&only_code)
        .await
        .assert_redirect_to("/confirm");
    assert!(vault.changes().is_empty());

    let both = confirm(PASSWORD, credentials.current_code()).await;
    both.assert_no_content();
    app.get("/shelf")
        .acting_as(&user)
        .with_cookies_from(&both)
        .await
        .assert_inertia()
        .equals("confirmedUntil", "2026-12-31T12:10:00Z");
    app.delete("/apps/site")
        .acting_as(&user)
        .with_cookies_from(&both)
        .await
        .assert_redirect();
    assert_eq!(vault.changes(), ["DELETE /alex.site"]);

    let page = app.get("/settings/recovery-codes").acting_as(&user).await;
    page.assert_redirect_to("/confirm");
    Ok(())
}

#[laravel::test]
async fn a_closed_user_is_out_at_once_and_can_come_back(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let (admin, alex) = (admin().await?, alex().await?);
    let session = sign_in(&app, &alex).await?;
    let form = [("name", "alex"), ("password", PASSWORD)];
    let close = |name: &str| {
        app.delete(format!("/admin/users/{name}"))
            .acting_as(&admin)
            .password_confirmed()
    };
    close("alex").await.assert_redirect();
    app.get("/shelf")
        .with_cookies_from(&session)
        .await
        .assert_redirect_to("/sign-in");
    app.post("/sign-in")
        .form(form)
        .await
        .assert_invalid(&["name"])
        .assert_guest();
    close("admin").await.assert_not_found();
    close("nobody").await.assert_not_found();
    assert!(vault.changes().is_empty(), "the machines go on");

    app.delete("/admin/users/alex/closing")
        .acting_as(&admin)
        .await
        .assert_redirect();
    app.travel(1.minute());
    sign_in(&app, &alex).await?;
    Ok(())
}

#[laravel::test]
async fn a_command_on_the_server_lets_a_user_in_again(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let alex = alex().await?;
    let output = app.command("user:reset alex").await;
    output
        .assert_successful()
        .assert_output_contains("The new password of alex is ");
    let reset = alex.fresh().await?.unwrap();
    assert!(!reset.has_two_factor());
    assert_ne!(reset.password, alex.password);
    app.command("user:reset nobody").await.assert_failed();
    assert_eq!(AuditEntry::query().pluck(AuditEntry::actor).await?, [CONSOLE]);
    Ok(())
}

#[laravel::test]
async fn a_command_on_the_server_invites_somebody(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    alex().await?;
    app.command("user:invite alex").await.assert_failed();
    let invited = app.command("user:invite maria").await;
    app.get(invited.assert_successful().output().trim())
        .await
        .assert_ok()
        .assert_inertia()
        .component("Auth/SignUp");
    assert_eq!(
        AuditEntry::query().pluck(AuditEntry::text).await?,
        ["Made an invitation for maria on the server."]
    );
    Ok(())
}

#[laravel::test]
async fn sessions_can_be_seen_and_ended_but_not_those_of_others(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let (alex, maria) = (alex().await?, maria().await?);
    let phone = sign_in(&app, &alex).await?;
    app.travel(1.minute());
    let laptop = sign_in(&app, &alex).await?;
    let other = sign_in(&app, &maria).await?;

    let page = app.get("/settings").with_cookies_from(&laptop).await;
    let props = page.assert_inertia().prop("sessions").unwrap().clone();
    let of_phone = props
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["is_current"] == false)
        .unwrap();
    assert!(of_phone.get("id").is_none(), "the id of a session is a secret");
    let address = format!("/settings/sessions/{}", of_phone["number"]);
    app.delete(&address).with_cookies_from(&other).await.assert_not_found();
    app.get("/shelf").with_cookies_from(&phone).await.assert_ok();
    app.delete(&address).with_cookies_from(&laptop).await.assert_redirect();
    app.get("/shelf")
        .with_cookies_from(&phone)
        .await
        .assert_redirect_to("/sign-in");
    app.get("/shelf").with_cookies_from(&laptop).await.assert_ok();
    Ok(())
}
