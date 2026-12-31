//! The pages for the whole server.

use app::models::{AuditEntry, Invitation};
use laravel::model::create;
use laravel::testing::prelude::*;

use crate::fake_vault::{FakeVault, admin, alex};

#[laravel::test]
async fn an_administrator_sees_how_much_and_never_what(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let (admin, _) = (admin().await?, alex().await?);
    let page = app.get("/admin").acting_as(&admin).await;
    let inertia = page.assert_inertia();
    inertia.component("Admin/Index").has_count("accounts", 2).equals(
        "accounts.1",
        json!({
            "name": "alex", "is_admin": false, "is_closed": false, "used": 1_073_741_824, "limit_mb": 2048,
            "apps": 1, "machines": 1,
        }),
    );
    inertia
        .equals("accounts.0.apps", 0)
        .equals("accounts.0.machines", 0)
        .has_count("shelf.apps", 0)
        .has_count("shelf.machines", 0);
    for secret in ["alex.site", "web-1", "50d1-8a3e", "/home/me", "somebody-else"] {
        assert!(!page.text().contains(secret), "{secret}");
    }
    app.get("/apps/site").acting_as(&admin).await.assert_not_found();
    Ok(())
}

#[laravel::test]
async fn an_administrator_sets_the_limit_of_an_account(app: Application) -> laravel::Result<()> {
    let vault = FakeVault::start(&app);
    let (admin, _) = (admin().await?, alex().await?);
    let save = |name: &str, limit: &'static str| {
        let request = app
            .put(format!("/admin/users/{name}/limit"))
            .from("/admin")
            .acting_as(&admin);
        request.form([("limit_gb", limit)])
    };
    save("alex", "100").await.assert_redirect_to("/admin");
    save("alex", "").await.assert_redirect_to("/admin");
    save("alex", "0").await.assert_invalid(&["limit_gb"]);
    save("somebody-else", "1").await.assert_not_found();
    assert_eq!(
        vault.changes(),
        ["PUT /accounts/alex 102400", "PUT /accounts/alex null"]
    );
    app.assert_database_has("audit_entries", json!({ "account": "alex", "actor": "admin" }))
        .await;
    Ok(())
}

#[laravel::test]
async fn an_administrator_makes_a_link_and_takes_it_back(app: Application) -> laravel::Result<()> {
    FakeVault::start(&app);
    let admin = admin().await?;
    create!(Invitation {
        expires_at: laravel::now(),
        used_at: laravel::now()
    })
    .await?;
    let make = |limit: &'static str| {
        app.post("/admin/invitations")
            .from("/admin")
            .acting_as(&admin)
            .form([("limit_gb", limit)])
    };
    make("-5").await.assert_invalid(&["limit_gb"]);
    make("5").await.assert_redirect_to("/admin");
    let page = app.get("/admin").acting_as(&admin).await;
    page.assert_inertia()
        .has_count("links", 1)
        .equals("links.0.limit_gb", 5);
    let address = page
        .assert_inertia()
        .prop("links.0.address")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    app.get(&address).await.assert_ok();
    let invitation = Invitation::query().filter(Invitation::open()).first_or_fail().await?;
    let take_back = || {
        app.delete(format!("/admin/invitations/{}", invitation.id))
            .acting_as(&admin)
    };
    take_back().await.assert_redirect();
    take_back().await.assert_not_found();
    app.get(&address).await.assert_not_found();
    let entries = AuditEntry::query()
        .order_by(AuditEntry::id)
        .pluck(AuditEntry::text)
        .await?;
    assert_eq!(entries, ["Made an invitation.", "Took an invitation back."]);
    Ok(())
}
