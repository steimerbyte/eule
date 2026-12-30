//! Session persistence.

use hub_core::Role;
use rusqlite::{OptionalExtension, params};

use crate::Store;
use crate::error::StoreError;
use crate::time::{format_rfc3339_utc, parse_rfc3339_utc};

/// Stored session row; `token_hash` is the SHA-256 hex of the cookie token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    /// SHA-256 hex of the opaque session token.
    pub token_hash: String,
    /// Owning username.
    pub username: String,
    /// Role at session creation.
    pub role: Role,
    /// Per-session CSRF token.
    pub csrf_token: String,
    /// RFC 3339 UTC creation timestamp.
    pub created_at: String,
    /// RFC 3339 UTC expiry timestamp.
    pub expires_at: String,
}

impl Store {
    /// Inserts a new session row.
    pub fn create_session(&self, session: &SessionRecord) -> Result<(), StoreError> {
        let connection = self.lock();
        connection.execute(
            "INSERT INTO sessions (token_hash, username, role, csrf_token, created_at, expires_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                session.token_hash,
                session.username,
                session.role.as_str(),
                session.csrf_token,
                session.created_at,
                session.expires_at
            ],
        )?;
        Ok(())
    }

    /// Returns a session by token hash.
    pub fn get_session(&self, token_hash: &str) -> Result<Option<SessionRecord>, StoreError> {
        let row = {
            let connection = self.lock();
            connection
                .query_row(
                    "SELECT token_hash, username, role, csrf_token, created_at, expires_at \
                     FROM sessions WHERE token_hash = ?1",
                    params![token_hash],
                    session_row_to_record,
                )
                .optional()?
        };
        row.transpose()
    }

    /// Updates the sliding expiry timestamp of a session.
    pub fn touch_session(&self, token_hash: &str, expires_at: &str) -> Result<bool, StoreError> {
        let expires_at = normalize_timestamp(expires_at)?;
        let connection = self.lock();
        let affected = connection.execute(
            "UPDATE sessions SET expires_at = ?1 WHERE token_hash = ?2",
            params![expires_at, token_hash],
        )?;
        Ok(affected > 0)
    }

    /// Deletes a session by token hash; returns `true` when it existed.
    pub fn delete_session(&self, token_hash: &str) -> Result<bool, StoreError> {
        let connection = self.lock();
        let affected = connection.execute(
            "DELETE FROM sessions WHERE token_hash = ?1",
            params![token_hash],
        )?;
        Ok(affected > 0)
    }

    /// Deletes sessions with `expires_at <= now`; returns the number removed.
    pub fn delete_expired_sessions(&self, now: &str) -> Result<u64, StoreError> {
        let now = normalize_timestamp(now)?;
        let connection = self.lock();
        let affected =
            connection.execute("DELETE FROM sessions WHERE expires_at <= ?1", params![now])?;
        Ok(affected as u64)
    }

    /// Deletes all sessions of `username`; returns the number removed.
    pub fn delete_sessions_for_user(&self, username: &str) -> Result<u64, StoreError> {
        let connection = self.lock();
        let affected = connection.execute(
            "DELETE FROM sessions WHERE username = ?1",
            params![username],
        )?;
        Ok(affected as u64)
    }

    /// Deletes all sessions of `username` except `keep_token_hash`.
    pub fn delete_sessions_for_user_except(
        &self,
        username: &str,
        keep_token_hash: &str,
    ) -> Result<u64, StoreError> {
        let connection = self.lock();
        let affected = connection.execute(
            "DELETE FROM sessions WHERE username = ?1 AND token_hash <> ?2",
            params![username, keep_token_hash],
        )?;
        Ok(affected as u64)
    }

    /// Deletes all sessions; returns the number removed.
    pub fn delete_all_sessions(&self) -> Result<u64, StoreError> {
        let connection = self.lock();
        let affected = connection.execute("DELETE FROM sessions", [])?;
        Ok(affected as u64)
    }
}

fn session_row_to_record(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<SessionRecord, StoreError>> {
    let token_hash: String = row.get(0)?;
    let username: String = row.get(1)?;
    let role: String = row.get(2)?;
    let csrf_token: String = row.get(3)?;
    let created_at: String = row.get(4)?;
    let expires_at: String = row.get(5)?;
    Ok(match role_from_str(&role) {
        Some(role) => Ok(SessionRecord {
            token_hash,
            username,
            role,
            csrf_token,
            created_at,
            expires_at,
        }),
        None => Err(StoreError::CorruptData(format!("unknown role: {role}"))),
    })
}

fn role_from_str(value: &str) -> Option<Role> {
    match value {
        "admin" => Some(Role::Admin),
        "guest" => Some(Role::Guest),
        _ => None,
    }
}

fn normalize_timestamp(value: &str) -> Result<String, StoreError> {
    let parsed = parse_rfc3339_utc(value)?;
    Ok(format_rfc3339_utc(parsed))
}
