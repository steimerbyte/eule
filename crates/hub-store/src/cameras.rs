//! Camera configuration CRUD.

use std::time::SystemTime;

use hub_core::CameraConfig;
use rusqlite::{OptionalExtension, params};

use crate::Store;
use crate::codec::{decode_json, encode_json};
use crate::error::StoreError;
use crate::time::format_rfc3339_utc;

impl Store {
    /// Lists all cameras ordered by id ascending.
    pub fn list_cameras(&self) -> Result<Vec<CameraConfig>, StoreError> {
        let rows = {
            let connection = self.lock();
            let mut statement = connection.prepare(
                "SELECT id, config_json, created_at, updated_at FROM cameras ORDER BY id ASC",
            )?;
            let mapped = statement.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?;
            let mut rows = Vec::new();
            for row in mapped {
                rows.push(row?);
            }
            rows
        };
        rows.into_iter()
            .map(|(id, json, created_at, updated_at)| {
                decode_camera(id, &json, &created_at, &updated_at)
            })
            .collect()
    }

    /// Returns the camera with `id`, or `None`.
    pub fn get_camera(&self, id: u64) -> Result<Option<CameraConfig>, StoreError> {
        let Some(row_id) = id_to_i64(id) else {
            return Ok(None);
        };
        let row = {
            let connection = self.lock();
            connection
                .query_row(
                    "SELECT id, config_json, created_at, updated_at FROM cameras WHERE id = ?1",
                    params![row_id],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                        ))
                    },
                )
                .optional()?
        };
        match row {
            Some((row_id, json, created_at, updated_at)) => Ok(Some(decode_camera(
                row_id,
                &json,
                &created_at,
                &updated_at,
            )?)),
            None => Ok(None),
        }
    }

    /// Creates a camera; incoming `id`/timestamps are ignored and assigned.
    pub fn create_camera(&self, config: &CameraConfig) -> Result<CameraConfig, StoreError> {
        config.validate()?;
        let now = format_rfc3339_utc(SystemTime::now());
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute(
            "INSERT INTO cameras (config_json, created_at, updated_at) VALUES ('', ?1, ?1)",
            params![now],
        )?;
        let row_id = transaction.last_insert_rowid();
        let id =
            u64::try_from(row_id).map_err(|_| StoreError::CorruptData("negative id".into()))?;
        let mut stored = config.clone();
        stored.id = id;
        stored.created_at = now.clone();
        stored.updated_at = now;
        let json = encode_json("camera", &stored)?;
        transaction.execute(
            "UPDATE cameras SET config_json = ?1 WHERE id = ?2",
            params![json, row_id],
        )?;
        transaction.commit()?;
        Ok(stored)
    }

    /// Replaces an existing camera configuration; returns `None` if unknown.
    pub fn update_camera(
        &self,
        id: u64,
        config: &CameraConfig,
    ) -> Result<Option<CameraConfig>, StoreError> {
        config.validate()?;
        let Some(row_id) = id_to_i64(id) else {
            return Ok(None);
        };
        let now = format_rfc3339_utc(SystemTime::now());
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let created_at = transaction
            .query_row(
                "SELECT created_at FROM cameras WHERE id = ?1",
                params![row_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        let Some(created_at) = created_at else {
            return Ok(None);
        };
        let mut stored = config.clone();
        stored.id = id;
        stored.created_at = created_at;
        stored.updated_at = now;
        let json = encode_json("camera", &stored)?;
        transaction.execute(
            "UPDATE cameras SET config_json = ?1, updated_at = ?2 WHERE id = ?3",
            params![json, stored.updated_at, row_id],
        )?;
        transaction.commit()?;
        Ok(Some(stored))
    }

    /// Deletes a camera configuration; returns `true` when a row was removed.
    pub fn delete_camera(&self, id: u64) -> Result<bool, StoreError> {
        let Some(row_id) = id_to_i64(id) else {
            return Ok(false);
        };
        let connection = self.lock();
        let affected = connection.execute("DELETE FROM cameras WHERE id = ?1", params![row_id])?;
        Ok(affected > 0)
    }
}

pub(crate) fn decode_camera(
    row_id: i64,
    json: &str,
    created_at: &str,
    updated_at: &str,
) -> Result<CameraConfig, StoreError> {
    let id = u64::try_from(row_id).map_err(|_| StoreError::CorruptData("negative id".into()))?;
    let mut camera: CameraConfig = decode_json("camera", json)?;
    camera.id = id;
    camera.created_at = created_at.to_owned();
    camera.updated_at = updated_at.to_owned();
    Ok(camera)
}

pub(crate) fn id_to_i64(id: u64) -> Option<i64> {
    i64::try_from(id).ok()
}
