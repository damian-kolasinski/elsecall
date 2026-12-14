//! Aggregates only. Paths and file names never cross the member boundary.
use crate::scheduling_model::timestamp::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub hour: u8,
    pub every_hours: u8,
    pub running: bool,
    pub failed: bool,
    pub scanned_at: Option<Timestamp>,
    pub categories: Vec<Estimate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Estimate {
    pub category: Category,
    pub bytes: u64,
    pub partial: bool,
    pub delta_7d_bytes: Option<i64>,
    pub days_growing: u8,
    pub days_compared: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Worktrees,
    Developer,
    ToolCaches,
    AppCaches,
    Simulators,
    Xcode,
    WorkspaceCopies,
    Applications,
    #[serde(other)]
    Other,
}
