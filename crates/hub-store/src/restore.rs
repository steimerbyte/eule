//! Atomic settings + cameras replacement for backup restore.

use std::time::SystemTime;

use hub_core::{CameraConfig, Settings};

use crate::Store;
use crate::codec::encode_json;
use crate::error::StoreError;
use crate::time::format_rfc3339_utc;

impl Store {
    /// Atomically replaces settings and all camera configurations.
    ///
    /// Validation of the complete input happens before any write. Cameras with
    /// a positive `id` keep that id; `id == 0` gets the next autoincrement id.
    /// Existing timestamps are kept when non-empty, otherwise set to now.
    pub fn replace_settings_and_cameras(
        &self,
        settings: &Settings,
        cameras: &[CameraConfig],
    ) -> Result<Vec<CameraConfig>, StoreError> {
        settings.validate()?;
        for camera in cameras {
            camera.validate()?;
        }
        let settings_json = encode_json("settings", settings)?;
        let now = format_rfc3339_utc(SystemTime::now());
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute("DELETE FROM cameras", [])?;
        let mut restored = Vec::with_capacity(cameras.len());
        for camera in cameras {
            let stored = insert_restored_camera(&transaction, camera, &now)?;
            restored.push(stored);
        }
        transaction.execute(
            "INSERT INTO settings (key, value) VALUES ('settings', ?1) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![settings_json],
        )?;
        transaction.commit()?;
        Ok(restored)
    }
}

fn insert_restored_camera(
    transaction: &rusqlite::Transaction<'_>,
    camera: &CameraConfig,
    now: &str,
) -> Result<CameraConfig, StoreError> {
    let mut stored = camera.clone();
    if let Some(row_id) = (stored.id > 0)
        .then(|| i64::try_from(stored.id).ok())
        .flatten()
    {
        stored.created_at = timestamp_or_now(&stored.created_at, now);
        stored.updated_at = timestamp_or_now(&stored.updated_at, now);
        let json = encode_json("camera", &stored)?;
        transaction.execute(
            "INSERT INTO cameras (id, config_json, created_at, updated_at) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![row_id, json, stored.created_at, stored.updated_at],
        )?;
        return Ok(stored);
    }
    let placeholder = encode_json("camera", &stored)?;
    transaction.execute(
        "INSERT INTO cameras (config_json, created_at, updated_at) VALUES (?1, ?2, ?2)",
        rusqlite::params![placeholder, now],
    )?;
    let row_id = transaction.last_insert_rowid();
    let id = u64::try_from(row_id).map_err(|_| StoreError::CorruptData("negative id".into()))?;
    stored.id = id;
    stored.created_at = now.to_owned();
    stored.updated_at = now.to_owned();
    let json = encode_json("camera", &stored)?;
    transaction.execute(
        "UPDATE cameras SET config_json = ?1 WHERE id = ?2",
        rusqlite::params![json, row_id],
    )?;
    Ok(stored)
}

fn timestamp_or_now(value: &str, now: &str) -> String {
    if value.is_empty() {
        now.to_owned()
    } else {
        value.to_owned()
    }
}
