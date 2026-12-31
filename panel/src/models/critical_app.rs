use laravel::model::model;

use crate::models::User;

/// An app whose problems are told at night too.
#[model]
pub struct CriticalApp {
    pub id: u64,
    pub user_id: u64,
    pub name: String,
}

impl CriticalApp {
    pub async fn names_of(user: &User) -> laravel::Result<Vec<String>> {
        Self::query().filter(Self::user_id.eq(user.id)).pluck(Self::name).await
    }
}
