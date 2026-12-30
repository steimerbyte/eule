//! SQLite persistence (rusqlite) for camera-hub.
//!
//! Owns the schema and typed CRUD for settings, cameras, users, sessions,
//! API keys and events. All timestamps are RFC 3339 UTC strings.

#![forbid(unsafe_code)]

mod api_keys;
mod cameras;
mod codec;
mod error;
mod events;
mod migrations;
mod restore;
mod sessions;
mod settings;
mod store;
mod time;
mod users;

pub use api_keys::ApiKeyRecord;
pub use error::StoreError;
pub use events::{EventType, NewEvent};
pub use sessions::SessionRecord;
pub use store::Store;
pub use time::{format_rfc3339_utc, parse_rfc3339_utc};
pub use users::UserRecord;
