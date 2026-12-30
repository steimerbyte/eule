//! Motion/action event records.

use serde::{Deserialize, Serialize};

/// Kind of stored camera event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventType {
    /// Motion event.
    Motion,
    /// Manual or triggered snapshot event.
    Snapshot,
    /// Movie recording event.
    Movie,
    /// Custom action execution.
    Action,
}

/// Stored event record returned by `GET /api/v1/cameras/{id}/events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRecord {
    /// Event id.
    pub id: u64,
    /// Owning camera id.
    pub camera_id: u64,
    /// Event kind (JSON field `type`).
    #[serde(rename = "type")]
    pub event_type: EventType,
    /// RFC 3339 UTC start timestamp.
    pub started_at: String,
    /// RFC 3339 UTC end timestamp, or `null` while ongoing.
    #[serde(default)]
    pub ended_at: Option<String>,
    /// Free-form event details (message or compact JSON text).
    #[serde(default)]
    pub details: String,
    /// Picture path relative to `media_root`, or `null`.
    #[serde(default)]
    pub picture_path: Option<String>,
    /// Movie path relative to `media_root`, or `null`.
    #[serde(default)]
    pub movie_path: Option<String>,
}
