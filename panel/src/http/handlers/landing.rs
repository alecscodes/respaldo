use laravel::inertia::{self, Page, props};

use crate::models::User;

pub async fn show() -> laravel::Result<Page> {
    Ok(inertia::render(
        "Landing",
        props! { isNew => !User::query().exists().await? },
    ))
}
