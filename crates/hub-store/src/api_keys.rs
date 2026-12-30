//! API key persistence (hashes only).

use rusqlite::{OptionalExtension, params};

use crate::Store;
use crate::error::StoreError;
use crate::time::{format_rfc3339_utc, parse_rfc3339_utc};

/// Stored API key row; `key_hash` is the SHA-256 hex of the plaintext key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyRecord {
    /// Opaque key identifier.
    pub id: String,
    /// Human-readable label.
    pub label: String,
    /// SHA-256 hex of the `ch_` key.
    pub key_hash: String,
    /// RFC 3339 UTC creation timestamp.
    pub created_at: String,
    /// RFC 3339 UTC last-use timestamp, or `None`.
    pub last_used_at: Option<String>,
}

impl Store {
    /// Inserts a new API key row.
    pub fn create_api_key(&self, key: &ApiKeyRecord) -> Result<(), StoreError> {
        let connection = self.lock();
        connection.execute(
            "INSERT INTO api_keys (id, label, key_hash, created_at, last_used_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                key.id,
                key.label,
                key.key_hash,
                key.created_at,
                key.last_used_at
            ],
        )?;
        Ok(())
    }

    /// Lists API keys ordered by creation time, then id.
    pub fn list_api_keys(&self) -> Result<Vec<ApiKeyRecord>, StoreError> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT id, label, key_hash, created_at, last_used_at \
             FROM api_keys ORDER BY created_at ASC, id ASC",
        )?;
        let mapped = statement.query_map([], api_key_row_to_record)?;
        let mut rows = Vec::new();
        for row in mapped {
            rows.push(row?);
        }
        Ok(rows)
    }

    /// Looks up an API key by its key hash.
    pub fn get_api_key_by_hash(&self, key_hash: &str) -> Result<Option<ApiKeyRecord>, StoreError> {
        let row = {
            let connection = self.lock();
            connection
                .query_row(
                    "SELECT id, label, key_hash, created_at, last_used_at \
                     FROM api_keys WHERE key_hash = ?1",
                    params![key_hash],
                    api_key_row_to_record,
                )
                .optional()?
        };
        Ok(row)
    }

    /// Updates `last_used_at`; returns `true` when the key exists.
    pub fn touch_api_key(&self, id: &str, last_used_at: &str) -> Result<bool, StoreError> {
        let last_used_at = normalize_timestamp(last_used_at)?;
        let connection = self.lock();
        let affected = connection.execute(
            "UPDATE api_keys SET last_used_at = ?1 WHERE id = ?2",
            params![last_used_at, id],
        )?;
        Ok(affected > 0)
    }

    /// Deletes an API key; returns `true` when it existed.
    pub fn delete_api_key(&self, id: &str) -> Result<bool, StoreError> {
        let connection = self.lock();
        let affected = connection.execute("DELETE FROM api_keys WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }

    /// Deletes all API keys; returns the number removed.
    pub fn delete_all_api_keys(&self) -> Result<u64, StoreError> {
        let connection = self.lock();
        let affected = connection.execute("DELETE FROM api_keys", [])?;
        Ok(affected as u64)
    }
}

fn api_key_row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<ApiKeyRecord> {
    Ok(ApiKeyRecord {
        id: row.get(0)?,
        label: row.get(1)?,
        key_hash: row.get(2)?,
        created_at: row.get(3)?,
        last_used_at: row.get(4)?,
    })
}

fn normalize_timestamp(value: &str) -> Result<String, StoreError> {
    let parsed = parse_rfc3339_utc(value)?;
    Ok(format_rfc3339_utc(parsed))
}
