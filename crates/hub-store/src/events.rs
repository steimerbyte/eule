//! Camera event persistence.

use hub_core::EventRecord;
use rusqlite::{OptionalExtension, params};

use crate::Store;
use crate::codec::{decode_json, encode_json};
use crate::error::StoreError;
use crate::time::{format_rfc3339_utc, parse_rfc3339_utc};

pub use hub_core::EventType;

/// Input for creating an event row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEvent {
    /// Owning camera id.
    pub camera_id: u64,
    /// Event kind.
    pub event_type: EventType,
    /// RFC 3339 start timestamp; normalized to UTC.
    pub started_at: String,
    /// Optional RFC 3339 end timestamp.
    pub ended_at: Option<String>,
    /// Free-form details text.
    pub details: String,
    /// Picture path relative to `media_root`.
    pub picture_path: Option<String>,
    /// Movie path relative to `media_root`.
    pub movie_path: Option<String>,
}

impl Store {
    /// Inserts an event and returns the stored record.
    pub fn create_event(&self, event: &NewEvent) -> Result<EventRecord, StoreError> {
        let camera_id = i64::try_from(event.camera_id)
            .map_err(|_| StoreError::CorruptData("camera id out of range".into()))?;
        let started_at = normalize_timestamp(&event.started_at)?;
        let ended_at = match &event.ended_at {
            Some(value) => Some(normalize_timestamp(value)?),
            None => None,
        };
        let details_json = encode_json("event details", &event.details)?;
        let connection = self.lock();
        connection.execute(
            "INSERT INTO events \
             (camera_id, type, started_at, ended_at, details_json, picture_path, movie_path, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?3)",
            params![
                camera_id,
                event_type_to_str(event.event_type),
                started_at,
                ended_at,
                details_json,
                event.picture_path,
                event.movie_path
            ],
        )?;
        let row_id = connection.last_insert_rowid();
        drop(connection);
        self.get_event(
            u64::try_from(row_id)
                .map_err(|_| StoreError::CorruptData("negative event id".into()))?,
        )?
        .ok_or_else(|| StoreError::CorruptData("inserted event missing".into()))
    }

    /// Marks an event as ended; returns `true` when the event exists.
    pub fn end_event(&self, id: u64, ended_at: &str) -> Result<bool, StoreError> {
        let Some(row_id) = i64::try_from(id).ok() else {
            return Ok(false);
        };
        let ended_at = normalize_timestamp(ended_at)?;
        let connection = self.lock();
        let affected = connection.execute(
            "UPDATE events SET ended_at = ?1 WHERE id = ?2",
            params![ended_at, row_id],
        )?;
        Ok(affected > 0)
    }

    /// Records the first picture path associated with an event.
    pub fn set_event_picture_path(&self, id: u64, picture_path: &str) -> Result<bool, StoreError> {
        let Some(row_id) = i64::try_from(id).ok() else {
            return Ok(false);
        };
        let connection = self.lock();
        let affected = connection.execute(
            "UPDATE events SET picture_path = COALESCE(picture_path, ?1) WHERE id = ?2",
            params![picture_path, row_id],
        )?;
        Ok(affected > 0)
    }

    /// Records the first movie path associated with an event.
    pub fn set_event_movie_path(&self, id: u64, movie_path: &str) -> Result<bool, StoreError> {
        let Some(row_id) = i64::try_from(id).ok() else {
            return Ok(false);
        };
        let connection = self.lock();
        let affected = connection.execute(
            "UPDATE events SET movie_path = COALESCE(movie_path, ?1) WHERE id = ?2",
            params![movie_path, row_id],
        )?;
        Ok(affected > 0)
    }

    /// Returns an event by id.
    pub fn get_event(&self, id: u64) -> Result<Option<EventRecord>, StoreError> {
        let Some(row_id) = i64::try_from(id).ok() else {
            return Ok(None);
        };
        let row = {
            let connection = self.lock();
            connection
                .query_row(EVENT_SELECT, params![row_id], event_row_to_tuple)
                .optional()?
        };
        row.map(event_from_tuple).transpose()
    }

    /// Lists events newest first, optionally filtered to `started_at >= since`.
    pub fn list_events(
        &self,
        camera_id: u64,
        limit: u32,
        since: Option<&str>,
    ) -> Result<Vec<EventRecord>, StoreError> {
        let Some(camera_id) = i64::try_from(camera_id).ok() else {
            return Ok(Vec::new());
        };
        let limit = i64::from(limit);
        let since = match since {
            Some(value) => Some(normalize_timestamp(value)?),
            None => None,
        };
        let rows = {
            let connection = self.lock();
            match since {
                Some(since) => query_event_rows(
                    &connection,
                    "SELECT id, camera_id, type, started_at, ended_at, details_json, picture_path, movie_path \
                     FROM events WHERE camera_id = ?1 AND started_at >= ?2 \
                     ORDER BY started_at DESC, id DESC LIMIT ?3",
                    params![camera_id, since, limit],
                )?,
                None => query_event_rows(
                    &connection,
                    "SELECT id, camera_id, type, started_at, ended_at, details_json, picture_path, movie_path \
                     FROM events WHERE camera_id = ?1 \
                     ORDER BY started_at DESC, id DESC LIMIT ?2",
                    params![camera_id, limit],
                )?,
            }
        };
        rows.into_iter().map(event_from_tuple).collect()
    }
}

const EVENT_SELECT: &str = "SELECT id, camera_id, type, started_at, ended_at, details_json, picture_path, movie_path \
     FROM events WHERE id = ?1";

type EventRow = (
    i64,
    i64,
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
);

fn event_row_to_tuple(row: &rusqlite::Row<'_>) -> rusqlite::Result<EventRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
    ))
}

fn query_event_rows(
    connection: &rusqlite::Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<EventRow>, StoreError> {
    let mut statement = connection.prepare(sql)?;
    let mapped = statement.query_map(params, event_row_to_tuple)?;
    let mut rows = Vec::new();
    for row in mapped {
        rows.push(row?);
    }
    Ok(rows)
}

fn event_from_tuple(row: EventRow) -> Result<EventRecord, StoreError> {
    let (id, camera_id, event_type, started_at, ended_at, details_json, picture_path, movie_path) =
        row;
    let id = u64::try_from(id).map_err(|_| StoreError::CorruptData("negative event id".into()))?;
    let camera_id = u64::try_from(camera_id)
        .map_err(|_| StoreError::CorruptData("negative camera id".into()))?;
    let details: String = decode_json("event details", &details_json)?;
    Ok(EventRecord {
        id,
        camera_id,
        event_type: event_type_from_str(&event_type)?,
        started_at,
        ended_at,
        details,
        picture_path,
        movie_path,
    })
}

fn normalize_timestamp(value: &str) -> Result<String, StoreError> {
    let parsed = parse_rfc3339_utc(value)?;
    Ok(format_rfc3339_utc(parsed))
}

fn event_type_to_str(event_type: EventType) -> &'static str {
    match event_type {
        EventType::Motion => "motion",
        EventType::Snapshot => "snapshot",
        EventType::Movie => "movie",
        EventType::Action => "action",
    }
}

fn event_type_from_str(value: &str) -> Result<EventType, StoreError> {
    match value {
        "motion" => Ok(EventType::Motion),
        "snapshot" => Ok(EventType::Snapshot),
        "movie" => Ok(EventType::Movie),
        "action" => Ok(EventType::Action),
        other => Err(StoreError::CorruptData(format!(
            "unknown event type: {other}"
        ))),
    }
}
