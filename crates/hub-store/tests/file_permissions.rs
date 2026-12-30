#![cfg(unix)]
#![allow(
    clippy::expect_used,
    reason = "integration test helpers use expect for concise fixture setup"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use hub_store::Store;
use tempfile::tempdir;

fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o777
}

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut sidecar = path.as_os_str().to_owned();
    sidecar.push(suffix);
    PathBuf::from(sidecar)
}

#[test]
fn database_wal_and_shm_are_owner_only() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("hub.sqlite3");
    let store = Store::open(&path).expect("open store");
    let mut settings = store.get_settings().expect("settings");
    settings.general.server_name = "private".to_owned();
    store.update_settings(&settings).expect("write settings");
    assert_eq!(mode_of(&path), 0o600, "database file mode");
    for suffix in ["-wal", "-shm"] {
        let sidecar = sidecar_path(&path, suffix);
        assert!(
            sidecar.exists(),
            "{} should exist while the store is open",
            sidecar.display()
        );
        assert_eq!(mode_of(&sidecar), 0o600, "{} mode", sidecar.display());
    }
    drop(store);
}

#[test]
fn reopening_tightens_existing_world_readable_database() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("hub.sqlite3");
    {
        let store = Store::open(&path).expect("open store");
        let settings = store.get_settings().expect("settings");
        store.update_settings(&settings).expect("write settings");
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod 0644");
    assert_eq!(mode_of(&path), 0o644, "precondition");
    let store = Store::open(&path).expect("reopen store");
    assert_eq!(mode_of(&path), 0o600, "reopened database mode");
    drop(store);
}
