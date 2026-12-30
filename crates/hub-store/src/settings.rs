//! Key/value settings storage with typed hub settings access.

use hub_core::Settings;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::Store;
use crate::codec::{decode_json, encode_json};
use crate::error::StoreError;

const SETTINGS_KEY: &str = "settings";

impl Store {
    /// Loads hub settings, filling missing fields from `Settings::default()`.
    pub fn get_settings(&self) -> Result<Settings, StoreError> {
        match self.get_setting_json(SETTINGS_KEY)? {
            Some(settings) => Ok(settings),
            None => Ok(Settings::default()),
        }
    }

    /// Replaces the stored hub settings document after validating it.
    pub fn update_settings(&self, settings: &Settings) -> Result<(), StoreError> {
        settings.validate()?;
        self.set_setting_json(SETTINGS_KEY, settings)
    }

    /// Reads a typed JSON value from the key/value `settings` table.
    pub fn get_setting_json<T: DeserializeOwned>(
        &self,
        key: &str,
    ) -> Result<Option<T>, StoreError> {
        let value = {
            let connection = self.lock();
            connection
                .query_row(
                    "SELECT value FROM settings WHERE key = ?1",
                    params![key],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
        };
        match value {
            Some(json) => Ok(Some(decode_json(key, &json)?)),
            None => Ok(None),
        }
    }

    /// Writes a typed JSON value into the key/value `settings` table.
    pub fn set_setting_json<T: Serialize>(&self, key: &str, value: &T) -> Result<(), StoreError> {
        let json = encode_json(key, value)?;
        let connection = self.lock();
        connection.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, json],
        )?;
        Ok(())
    }

    /// Deletes a key from the key/value `settings` table.
    pub fn delete_setting(&self, key: &str) -> Result<bool, StoreError> {
        let connection = self.lock();
        let affected = connection.execute("DELETE FROM settings WHERE key = ?1", params![key])?;
        Ok(affected > 0)
    }
}
