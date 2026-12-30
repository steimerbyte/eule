#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

mod support;

use std::fs;
use std::time::Duration;

use hub_core::MediaKind;
use hub_media::MediaError;
use support::temp_manager;

fn zip_cache_entries(manager: &hub_media::MediaManager) -> Vec<String> {
    let zip_dir = manager.cache_dir().join("zip");
    let Ok(entries) = fs::read_dir(&zip_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn zip_jobs_are_bounded_until_download_guard_drops() {
    let (_dir, manager) = temp_manager();
    let first = manager
        .zip_group(1, MediaKind::Pictures, None, Duration::from_secs(30))
        .await
        .expect("first zip");
    let second = manager
        .zip_group(1, MediaKind::Pictures, None, Duration::from_secs(30))
        .await
        .expect("second zip");
    let before = zip_cache_entries(&manager);
    assert_eq!(before.len(), 2);
    assert_ne!(first.path, second.path);

    let busy = manager
        .zip_group(1, MediaKind::Pictures, None, Duration::from_secs(30))
        .await;
    assert!(
        matches!(&busy, Err(MediaError::Busy)),
        "expected Busy, got {busy:?}"
    );
    assert_eq!(
        zip_cache_entries(&manager),
        before,
        "busy zip must not create archive files"
    );

    drop(first);
    let third = manager
        .zip_group(1, MediaKind::Pictures, None, Duration::from_secs(30))
        .await
        .expect("permit released after dropping completed download");
    assert_ne!(third.path, second.path);
    assert_eq!(zip_cache_entries(&manager).len(), 3);

    drop((second, third));
    assert!(
        manager
            .zip_group(1, MediaKind::Pictures, None, Duration::from_secs(30))
            .await
            .is_ok()
    );
}
