use laravel::db::Condition;
use laravel::model::model;
use laravel::time::Timestamp;

/// Its link is signed, so nothing secret is stored.
#[model]
pub struct Invitation {
    pub id: u64,
    pub limit_gb: Option<u64>,
    pub expires_at: Timestamp,
    pub used_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Invitation {
    pub fn open() -> Condition {
        Self::used_at.is_null() & Self::expires_at.is_future()
    }
}
