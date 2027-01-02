use laravel::auth::{Authenticate, RedirectIfAuthenticated, RequirePassword};
use laravel::head::Head;
use laravel::http::middleware::{LimitBody, Throttle, Timeout, ValidateSignature};
use laravel::prelude::*;

use crate::http::handlers::confirmations::MINUTES;
use crate::http::handlers::*;
use crate::http::middleware::require_access;

pub fn routes(route: &mut Router) {
    route.get("/", landing::show);
    route.get("/health", health::show).middleware(Throttle::per_minute(30));

    route.middleware(RedirectIfAuthenticated).group(|route| {
        route.get("/setup", setup::create).with_head(title("Set up"));
        route
            .post("/setup", setup::store)
            .middleware(Throttle::per_minute(5).bucket("setup"));
        route.middleware(ValidateSignature).group(|route| {
            route
                .get("/invitations/{invitation}", sign_ups::create)
                .with_head(title("You are invited"));
            route
                .post("/invitations/{invitation}", sign_ups::store)
                .middleware(Throttle::per_minute(5).bucket("sign-up"));
        });
        route.get("/sign-in", sessions::create).with_head(title("Sign in"));
        // For each name there is a lower limit already, but not for somebody who tries many names.
        route
            .post("/sign-in", sessions::store)
            .middleware(Throttle::per_minute(20).bucket("sign-in"));
        route
            .get("/two-factor-challenge", two_factor_challenge::create)
            .with_head(title("Your code"));
        route.post("/two-factor-challenge", two_factor_challenge::store);
    });

    route.middleware(Authenticate).group(|route| {
        route
            .get("/two-factor", two_factor::show)
            .with_head(title("Two-factor"));
        route.post("/two-factor", two_factor::store);
        route.post("/sign-out", sessions::destroy_current);
        route.middleware(require_access).group(signed_in);
    });

    route.fallback(async || laravel::abort(404));
}

fn signed_in(route: &mut Router) {
    route.get("/shelf", home::index).with_head(title("Shelf"));
    route.post("/snoozes", snoozes::store);
    route
        .get("/confirm", confirmations::create)
        .with_head(title("Is it you?"));
    route
        .post("/confirm", confirmations::store)
        .middleware(Throttle::per_minute(5).bucket("confirm"));

    route
        .get("/apps/{app}", apps::show)
        .middleware(Timeout::after(2.minutes()));
    route.put("/apps/{app}/schedule", schedules::update);
    route.put("/apps/{app}/retention", retentions::update);
    route.put("/apps/{app}/limit", limits::update);
    route.post("/apps/{app}/critical", critical_apps::store);
    route.delete("/apps/{app}/critical", critical_apps::destroy);
    route.post("/apps/{app}/backup-requests", backup_requests::store);
    route.post("/apps/{app}/backups/{number}/keep", kept_backups::store);
    route.delete("/apps/{app}/backups/{number}/trash", trashed_backups::destroy);
    route.delete("/apps/{app}/removal", removed_apps::destroy);

    route.get("/apps/{app}/files", files::index);
    route.get("/apps/{app}/found-files", found_files::index);
    route.get("/apps/{app}/versions", versions::index);
    route.get("/apps/{app}/backups/{number}/files", files::show);
    route.get("/apps/{app}/backups/{number}/comparisons/{other}", comparisons::show);
    route.post("/apps/{app}/backups/{number}/tickets", tickets::store);

    route.get("/archives", archives::index).with_head(title("Archives"));
    // 10000 files with long names.
    route
        .post("/archives/uploads", uploads::store)
        .middleware(LimitBody::megabytes(16));
    route.get("/archives/uploads/{upload}", uploads::show);
    route.delete("/archives/uploads/{upload}", uploads::destroy);
    route.post("/archives/uploads/{upload}/tickets", upload_tickets::store);

    route.get("/machines", machines::index).with_head(title("Machines"));
    route
        .get("/machines/link", links::create)
        .with_head(title("Link a machine"))
        .middleware(Throttle::per_minute(20).bucket("link"));

    route.get("/activity", activity::index).with_head(title("Activity"));

    route.get("/settings", settings::index).with_head(title("Settings"));
    route.put("/settings/preferences", preferences::update);
    route
        .put("/settings/password", passwords::update)
        .middleware(Throttle::per_minute(5).bucket("password"));
    route.delete("/settings/sessions/{number}", sessions::destroy);
    route.post("/settings/channels", channels::store);
    route.delete("/settings/channels/{channel}", channels::destroy);
    route
        .post("/settings/channels/{channel}/test", channel_tests::store)
        .middleware(Throttle::per_minute(5).bucket("test"));

    route.get("/admin", admin::users::index).with_head(title("Server"));
    route.put("/admin/users/{user}/limit", admin::limits::update);
    route.delete("/admin/users/{user}/closing", admin::reopened_users::store);
    route.post("/admin/invitations", admin::invitations::store);
    route.delete("/admin/invitations/{invitation}", admin::invitations::destroy);

    route.get("/admin/offsite/key", admin::offsite_keys::show);
    route.post("/admin/offsite/kit", admin::offsite_kits::store);

    route
        .middleware(RequirePassword::within(MINUTES.minutes()))
        .group(dangerous);
}

/// These ask for the password and a code again. So does keeping less, in `retentions::update`.
fn dangerous(route: &mut Router) {
    route.delete("/apps/{app}", apps::destroy);
    route.delete("/apps/{app}/backups/{number}/keep", kept_backups::destroy);
    route.post("/apps/{app}/backups/{number}/trash", trashed_backups::store);
    route.get("/apps/{app}/kit", kits::show);
    route.post("/apps/{app}/acceptance", acceptances::store);
    route.post("/apps/{app}/trusted-machines/{machine}", trusted_machines::store);
    route.post("/machines", machines::store);
    route.put("/machines/{machine}", machines::update);
    route.delete("/machines/{machine}", machines::destroy);
    route.post("/tokens", tokens::store);
    route
        .get("/settings/recovery-codes", recovery_codes::index)
        .with_head(title("Recovery codes"));
    route.post("/settings/recovery-codes", recovery_codes::store);
    route.delete("/settings/two-factor", two_factor::destroy);
    route.delete("/admin/users/{user}", admin::users::destroy);
    route
        .put("/admin/offsite", admin::offsite::update)
        .middleware(Timeout::after(2.minutes()));
    route
        .delete("/admin/offsite", admin::offsite::destroy)
        .middleware(Timeout::after(2.minutes()));
    route.get("/admin/offsite/kit", admin::offsite_kits::show);
}

fn title(text: &str) -> Head {
    Head::new().title(text)
}
