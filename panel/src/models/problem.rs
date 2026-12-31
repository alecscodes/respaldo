use laravel::Enum;
use laravel::model::model;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Enum, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    Missed,
    Failed,
    Incomplete,
    Silent,
    OverLimit,
    NearLimit,
    DiskFull,
    DiskLow,
    CopiedKey,
    Damaged,
    ManyChanges,
    OffsiteFailed,
    OffsiteOld,
    VaultUnreachable,
    NewMachine,
    AppRemoved,
}

/// What was said about a problem, and when. The problem itself is found again every time.
#[model]
pub struct Problem {
    pub id: u64,
    pub user_id: u64,
    pub kind: ProblemKind,
    /// The id of the app or machine, or `server`.
    pub about: String,
    pub told_at: Option<Timestamp>,
    pub snoozed_until: Option<Timestamp>,
    /// Over, but nobody was told yet.
    pub solved_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
