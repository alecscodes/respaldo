use laravel::auth::Authenticated;
use laravel::db;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::json;

use crate::models::{Channel, User};

#[derive(Serialize, db::FromRow)]
struct OpenSession {
    number: i64,
    ip_address: Option<String>,
    user_agent: Option<String>,
    last_activity: Timestamp,
    is_current: bool,
}

pub async fn index(user: Authenticated<User>, session: Session) -> laravel::Result<Page> {
    let (user_id, current) = (user.id, session.id());
    // The id of a session is as good as a password, so the page gets the number of the row.
    let sessions = db::query!(
        "SELECT rowid AS number, ip_address, user_agent, last_activity, id = {current} AS is_current
        FROM sessions WHERE user_id = {user_id} ORDER BY last_activity DESC LIMIT 50"
    )
    .select_as::<OpenSession>()
    .await?;
    let channels = Channel::query()
        .filter(Channel::user_id.eq(user.id))
        .order_by(Channel::id)
        .get()
        .await?;
    Ok(inertia::render(
        "Settings/Index",
        props! {
            preferences => json!({
                "time_zone": &user.time_zone,
                "quiet_from": &user.quiet_from,
                "quiet_until": &user.quiet_until,
            }),
            sessions,
            channels,
        },
    ))
}
