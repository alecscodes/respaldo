pub mod acceptances;
pub mod activity;
pub mod admin;
pub mod apps;
pub mod archives;
pub mod backup_requests;
pub mod channel_tests;
pub mod channels;
pub mod comparisons;
pub mod confirmations;
pub mod critical_apps;
pub mod files;
pub mod found_files;
pub mod health;
pub mod home;
pub mod kept_backups;
pub mod kits;
pub mod landing;
pub mod limits;
pub mod links;
pub mod machines;
pub mod passwords;
pub mod preferences;
pub mod recovery_codes;
pub mod removed_apps;
pub mod retentions;
pub mod schedules;
pub mod sessions;
pub mod settings;
pub mod setup;
pub mod sign_ups;
pub mod snoozes;
pub mod tickets;
pub mod tokens;
pub mod trashed_backups;
pub mod trusted_machines;
pub mod two_factor;
pub mod two_factor_challenge;
pub mod upload_tickets;
pub mod uploads;
pub mod versions;

use laravel::http::Download;
use laravel::inertia;
use laravel::prelude::*;

/// Back to the page with the form, which says what was done.
fn back_with(toast: impl Into<String>) -> laravel::Result<Redirect> {
    inertia::flash("toast", toast.into())?;
    Ok(Redirect::back())
}

/// A secret that the browser saves as a file, and keeps nowhere else.
fn save_text(name: impl Into<String>, text: String) -> Response {
    Download::new(name, text)
        .with_header("cache-control", "no-store")
        .into_response()
}
