use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};

use crate::models::{AuditEntry, User};

pub async fn index(user: Authenticated<User>) -> laravel::Result<Page> {
    let entries = AuditEntry::query()
        .filter(AuditEntry::account.eq(&user.name) | AuditEntry::actor.eq(&user.name))
        .order_by(AuditEntry::id.desc())
        .simple_paginate(50)
        .await?;
    Ok(inertia::render("Activity", props! { entries }))
}
