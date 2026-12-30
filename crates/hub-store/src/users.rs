//! User account persistence.

use hub_core::Role;
use rusqlite::{OptionalExtension, params};

use crate::Store;
use crate::error::StoreError;

/// Stored user account (includes the password hash; never expose via API).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRecord {
    /// Login name.
    pub username: String,
    /// Assigned role.
    pub role: Role,
    /// Argon2 PHC password hash.
    pub password_hash: String,
    /// RFC 3339 UTC creation timestamp.
    pub created_at: String,
    /// RFC 3339 UTC last-update timestamp.
    pub updated_at: String,
}

impl Store {
    /// Returns a user by login name.
    pub fn get_user(&self, username: &str) -> Result<Option<UserRecord>, StoreError> {
        let row = {
            let connection = self.lock();
            connection
                .query_row(
                    "SELECT username, role, password_hash, created_at, updated_at \
                     FROM users WHERE username = ?1",
                    params![username],
                    user_row_to_record,
                )
                .optional()?
        };
        row.transpose()
    }

    /// Inserts or updates a user (keeps the original `created_at`).
    pub fn upsert_user(&self, user: &UserRecord) -> Result<(), StoreError> {
        let connection = self.lock();
        connection.execute(
            "INSERT INTO users (username, role, password_hash, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT(username) DO UPDATE SET \
             role = excluded.role, password_hash = excluded.password_hash, \
             updated_at = excluded.updated_at",
            params![
                user.username,
                user.role.as_str(),
                user.password_hash,
                user.created_at,
                user.updated_at
            ],
        )?;
        Ok(())
    }

    /// Inserts an admin only when no admin exists yet; returns whether it did.
    pub fn insert_first_admin(&self, user: &UserRecord) -> Result<bool, StoreError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let admins: i64 = transaction.query_row(
            "SELECT COUNT(*) FROM users WHERE role = 'admin'",
            [],
            |row| row.get(0),
        )?;
        if admins > 0 {
            return Ok(false);
        }
        transaction.execute(
            "INSERT INTO users (username, role, password_hash, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                user.username,
                user.role.as_str(),
                user.password_hash,
                user.created_at,
                user.updated_at
            ],
        )?;
        transaction.commit()?;
        Ok(true)
    }

    /// Counts admin accounts.
    pub fn count_admins(&self) -> Result<u64, StoreError> {
        let connection = self.lock();
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM users WHERE role = 'admin'",
            [],
            |row| row.get(0),
        )?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// Lists all stored users ordered by username.
    pub fn list_users(&self) -> Result<Vec<UserRecord>, StoreError> {
        let rows = {
            let connection = self.lock();
            let mut statement = connection.prepare(
                "SELECT username, role, password_hash, created_at, updated_at \
                 FROM users ORDER BY username ASC",
            )?;
            let mapped = statement.query_map([], user_row_to_record)?;
            let mut rows = Vec::new();
            for row in mapped {
                rows.push(row?);
            }
            rows
        };
        rows.into_iter().collect()
    }

    /// Removes a user and its sessions; returns `true` when the user existed.
    pub fn remove_user(&self, username: &str) -> Result<bool, StoreError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute(
            "DELETE FROM sessions WHERE username = ?1",
            params![username],
        )?;
        let affected =
            transaction.execute("DELETE FROM users WHERE username = ?1", params![username])?;
        transaction.commit()?;
        Ok(affected > 0)
    }

    /// Removes all users; returns the number removed.
    pub fn remove_all_users(&self) -> Result<u64, StoreError> {
        let connection = self.lock();
        let affected = connection.execute("DELETE FROM users", [])?;
        Ok(affected as u64)
    }
}

fn user_row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<UserRecord, StoreError>> {
    let username: String = row.get(0)?;
    let role: String = row.get(1)?;
    let password_hash: String = row.get(2)?;
    let created_at: String = row.get(3)?;
    let updated_at: String = row.get(4)?;
    Ok(match role_from_str(&role) {
        Some(role) => Ok(UserRecord {
            username,
            role,
            password_hash,
            created_at,
            updated_at,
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
