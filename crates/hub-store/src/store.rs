//! Store handle: connection setup, migrations and default seeding.

use std::fs;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use hub_core::{CameraConfig, Settings};
use rusqlite::Connection;

use crate::codec::encode_json;
use crate::error::StoreError;
use crate::migrations::{migrate, schema_version};
use crate::time::format_rfc3339_utc;

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const SETTINGS_KEY: &str = "settings";

/// SQLite-backed persistence handle.
pub struct Store {
    connection: Mutex<Connection>,
}

impl Store {
    /// Opens (or creates) the SQLite database at `path`.
    ///
    /// `:memory:` creates an ephemeral test database. Fresh databases get the
    /// schema, default settings and the default local camera seed.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref();
        let on_disk = path != Path::new(":memory:");
        if on_disk {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            create_owner_only_db_file(path)?;
            restrict_owner_only(path)?;
        }
        let connection = Connection::open(path)?;
        connection.busy_timeout(BUSY_TIMEOUT)?;
        connection.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
        if on_disk {
            secure_database_files(path)?;
        }
        let fresh = migrate(&connection)?;
        let store = Self {
            connection: Mutex::new(connection),
        };
        if fresh {
            store.seed_defaults()?;
        }
        if on_disk {
            secure_database_files(path)?;
        }
        Ok(store)
    }

    /// Opens a fresh in-memory store (primarily for tests).
    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::open(":memory:")
    }

    /// Returns the applied schema version.
    pub fn schema_version(&self) -> Result<u32, StoreError> {
        let connection = self.lock();
        schema_version(&connection)
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Connection> {
        // The mutex only guards the SQLite connection; recovering a poisoned
        // guard keeps the store usable after an unrelated panic (owner rule:
        // err-lock-poison), and SQLite rolls back any unfinished transaction.
        self.connection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn seed_defaults(&self) -> Result<(), StoreError> {
        let settings_json = encode_json("settings", &Settings::default())?;
        {
            let connection = self.lock();
            connection.execute(
                "INSERT OR IGNORE INTO settings (key, value) VALUES (?1, ?2)",
                rusqlite::params![SETTINGS_KEY, settings_json],
            )?;
        }
        if self.list_cameras()?.is_empty() {
            let camera = CameraConfig {
                name: "Kamera".to_owned(),
                ..CameraConfig::default()
            };
            let now = format_rfc3339_utc(SystemTime::now());
            let camera_json = encode_json("camera", &camera)?;
            let connection = self.lock();
            connection.execute(
                "INSERT INTO cameras (config_json, created_at, updated_at) VALUES (?1, ?2, ?2)",
                rusqlite::params![camera_json, now],
            )?;
            let id = connection.last_insert_rowid();
            drop(connection);
            // Re-encode with the assigned id and timestamps on the row.
            self.rewrite_seed_camera(id, &camera, &now)?;
        }
        Ok(())
    }

    fn rewrite_seed_camera(
        &self,
        row_id: i64,
        camera: &CameraConfig,
        now: &str,
    ) -> Result<(), StoreError> {
        let id =
            u64::try_from(row_id).map_err(|_| StoreError::CorruptData("negative id".into()))?;
        let mut stored = camera.clone();
        stored.id = id;
        stored.created_at = now.to_owned();
        stored.updated_at = now.to_owned();
        let json = encode_json("camera", &stored)?;
        let connection = self.lock();
        connection.execute(
            "UPDATE cameras SET config_json = ?1, created_at = ?2, updated_at = ?2 WHERE id = ?3",
            rusqlite::params![json, now, row_id],
        )?;
        Ok(())
    }
}

#[cfg(unix)]
fn create_owner_only_db_file(path: &Path) -> Result<(), StoreError> {
    use std::os::unix::fs::OpenOptionsExt;
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(not(unix))]
fn create_owner_only_db_file(_path: &Path) -> Result<(), StoreError> {
    Ok(())
}

#[cfg(unix)]
fn restrict_owner_only(path: &Path) -> Result<(), StoreError> {
    use std::os::unix::fs::PermissionsExt;
    match fs::metadata(path) {
        Ok(metadata) => {
            let mut permissions = metadata.permissions();
            permissions.set_mode(0o600);
            fs::set_permissions(path, permissions)?;
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(not(unix))]
fn restrict_owner_only(_path: &Path) -> Result<(), StoreError> {
    Ok(())
}

fn secure_database_files(path: &Path) -> Result<(), StoreError> {
    restrict_owner_only(path)?;
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        restrict_owner_only(Path::new(sidecar.as_os_str()))?;
    }
    Ok(())
}
