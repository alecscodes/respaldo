use laravel::foundation::ApplicationBuilder;
use laravel::head::{Head, Icon, ImageType};
use laravel::http::layer;
use laravel::http::middleware::TrimStrings;
use laravel::prelude::*;
use laravel::{Application, inertia, model};

use crate::actions::setup_code;
use crate::config::Panel;
use crate::http::csp::CspLayer;
use crate::http::middleware::{HandleInertiaRequests, keep_ip_address};
use crate::models::User;
use crate::routes;
use crate::services::vault::VaultError;

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_migrations(migrations())
        .with_auth(|auth, _| {
            auth.session::<model::Users<User>>();
        })
        .with_routing(|routing, _| {
            routing.web(routes::web::routes);
        })
        .with_views(|views, _| {
            // Part of the program, so that a server needs nothing but `public/` beside it.
            views.namespace("panel", laravel::embed!("resources/views"));
        })
        .with_head(|head, _| {
            let icon = Icon::new("/favicon.svg").mime(ImageType::Svg);
            head.defaults(
                Head::new()
                    .description("Backups for sites, servers and folders, on your own server.")
                    .icon(icon),
            );
        })
        .with_middleware(|middleware, config| {
            middleware.trust_proxies(&config.section::<Panel>().trusted_proxies);
            middleware.trust_forwarded_headers(["X-Forwarded-For", "X-Forwarded-Proto"]);
            // The name of a file can begin or end with a space.
            middleware.replace(TrimStrings::except(["path", "*.path"]));
            middleware.append(layer(CspLayer));
            middleware.web(|web| {
                web.append(keep_ip_address);
                web.append(inertia::middleware(HandleInertiaRequests));
            });
        })
        .with_errors(|errors, _| {
            // The address and the token of a channel are as good as a password.
            errors.dont_flash(["address", "token"]);
            // Somebody who pressed a button stays on the page and reads there why it did not work.
            errors.render(|error: &VaultError, request, _| {
                if request.method() == "GET" || request.expects_json() {
                    return None;
                }
                inertia::flash("toast", error.to_string()).ok()?;
                Some(Redirect::back().into_response())
            });
        })
        .booted(async |_| {
            let is_server = std::env::args().nth(1).is_some_and(|command| command == "serve");
            if is_server && let Some(code) = setup_code().await? {
                eprintln!("Open /setup and use this code to create the administrator: {code}");
            }
            Ok(())
        })
}

pub fn create() -> Application {
    configure().create()
}
