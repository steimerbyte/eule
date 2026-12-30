//! Store error type.

use hub_core::CoreError;
use thiserror::Error;

/// Errors returned by [`crate::Store`] operations.
#[derive(Debug, Error)]
pub enum StoreError {
    /// Underlying SQLite failure (including constraint violations).
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// Filesystem failure while opening or persisting the database.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON encoding or decoding failure for a stored column.
    #[error("invalid {context} JSON: {source}")]
    InvalidJson {
        /// Logical column or document name.
        context: String,
        /// Serde failure.
        #[source]
        source: serde_json::Error,
    },
    /// Domain validation failure from `hub-core`.
    #[error(transparent)]
    Validation(#[from] CoreError),
    /// Timestamp was not valid RFC 3339 or could not be represented.
    #[error("invalid timestamp: {0}")]
    InvalidTimestamp(String),
    /// Stored row contains a value that cannot be decoded.
    #[error("corrupt stored data: {0}")]
    CorruptData(String),
    /// Database schema is newer than this build supports.
    #[error("unsupported schema version {found} (supported up to {supported})")]
    UnsupportedSchema {
        /// Version found in `PRAGMA user_version`.
        found: u32,
        /// Highest migration known to this build.
        supported: u32,
    },
}
