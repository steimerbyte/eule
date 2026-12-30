#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

mod support;

use std::fs;
use std::path::Path;

use hub_core::MediaKind;
use hub_media::{
    ByteRange, MediaError, RangeError, content_type_for_path, range_info, validate_jpeg,
};
use support::{FIXTURE_JPEG, epoch_secs, set_mtime, snapshot_meta, temp_manager, test_config};

#[test]
fn range_info_parses_single_byte_ranges() {
    let range = range_info(100, "bytes=0-9").expect("closed range");
    assert_eq!(
        range,
        ByteRange {
            start: 0,
            end: 9,
            total: 100
        }
    );
    assert_eq!(range.len(), 10);
    assert_eq!(range.content_range(), "bytes 0-9/100");
    assert!(!range.is_empty());
    assert_eq!(
        range_info(100, "bytes=90-").expect("open range"),
        ByteRange {
            start: 90,
            end: 99,
            total: 100
        }
    );
    assert_eq!(
        range_info(100, "bytes=-10").expect("suffix range"),
        ByteRange {
            start: 90,
            end: 99,
            total: 100
        }
    );
    assert_eq!(
        range_info(100, "bytes=-200").expect("large suffix"),
        ByteRange {
            start: 0,
            end: 99,
            total: 100
        }
    );
    assert_eq!(
        range_info(100, "bytes=50-200").expect("clamped end"),
        ByteRange {
            start: 50,
            end: 99,
            total: 100
        }
    );
    assert_eq!(
        range_info(100, "bytes=0-0").expect("single byte"),
        ByteRange {
            start: 0,
            end: 0,
            total: 100
        }
    );
    for invalid in [
        "bytes=100-120",
        "bytes=5-2",
        "bytes=-0",
        "bytes=0-1,4-5",
        "items=0-1",
        "bytes=abc",
        "bytes=-",
        "",
        "bytes=0-",
    ] {
        let size = if invalid == "bytes=0-" { 0 } else { 100 };
        assert_eq!(
            range_info(size, invalid),
            Err(RangeError::Unsatisfiable { size }),
            "header should be unsatisfiable: {invalid}"
        );
    }
}

#[tokio::test]
async fn manager_resolves_and_reads_byte_ranges() {
    let (_dir, manager) = temp_manager();
    let config = test_config(1);
    let meta = snapshot_meta(epoch_secs(2026, 12, 30, 12, 0, 0));
    let item = manager
        .save_snapshot(1, &config, FIXTURE_JPEG, "motion", None, &meta)
        .await
        .expect("snapshot");
    let (path, range) = manager
        .resolve_range(&item.path, "bytes=0-1")
        .expect("range");
    assert!(path.is_file());
    assert_eq!(range.start, 0);
    assert_eq!(range.end, 1);
    let (range, bytes) = manager
        .read_media_range(&item.path, "bytes=-2")
        .expect("suffix read");
    assert_eq!(range.start, FIXTURE_JPEG.len() as u64 - 2);
    assert_eq!(bytes, vec![0xFF, 0xD9]);
    let error = manager.resolve_range(&item.path, "bytes=999999-").err();
    assert!(matches!(
        error,
        Some(MediaError::RangeNotSatisfiable { size }) if size == FIXTURE_JPEG.len() as u64
    ));
}

#[test]
fn content_types_by_extension() {
    assert_eq!(content_type_for_path(Path::new("a/b.jpg")), "image/jpeg");
    assert_eq!(content_type_for_path(Path::new("a/b.mp4")), "video/mp4");
    assert_eq!(
        content_type_for_path(Path::new("a/b.mkv")),
        "video/x-matroska"
    );
    assert_eq!(
        content_type_for_path(Path::new("a/b.bin")),
        "application/octet-stream"
    );
}

#[tokio::test]
async fn resolve_rejects_traversal_and_symlink_escapes() {
    let (dir, manager) = temp_manager();
    let secret = dir.path().join("secret.jpg");
    fs::write(&secret, FIXTURE_JPEG).expect("write secret");
    for bad in [
        "/etc/passwd",
        "../secret.jpg",
        "1/pictures/../x.jpg",
        "1\\pictures\\x.jpg",
        "0/pictures/x.jpg",
        "1/unknown/x.jpg",
        "1/pictures",
    ] {
        assert!(
            manager.resolve_media_path(bad).is_err(),
            "path accepted: {bad}"
        );
    }
    let link_dir = manager.media_root().join("1").join("pictures");
    fs::create_dir_all(&link_dir).expect("mkdir");
    let link = link_dir.join("link.jpg");
    std::os::unix::fs::symlink(&secret, &link).expect("symlink");
    let resolved = manager.resolve_media_path("1/pictures/link.jpg");
    assert!(matches!(resolved, Err(MediaError::SymlinkRejected(_))));
    let page = manager
        .list_media(&hub_media::ListMediaQuery::new(1, MediaKind::Pictures))
        .expect("list");
    assert!(page.items.is_empty());
    assert!(manager.thumbnail("1/pictures/link.jpg").await.is_err());
    assert!(manager.delete_file("1/pictures/link.jpg").is_err());
    let external_dir_link = manager.media_root().join("2");
    std::os::unix::fs::symlink(dir.path(), &external_dir_link).expect("dir symlink");
    assert!(matches!(
        manager.list_media(&hub_media::ListMediaQuery::new(2, MediaKind::Pictures)),
        Err(MediaError::SymlinkRejected(_))
    ));
}

#[tokio::test]
async fn thumbnail_generates_caches_and_rejects_unsupported() {
    let (_dir, manager) = temp_manager();
    let config = test_config(1);
    let meta = snapshot_meta(epoch_secs(2026, 12, 30, 12, 0, 0));
    let item = manager
        .save_snapshot(1, &config, FIXTURE_JPEG, "motion", None, &meta)
        .await
        .expect("snapshot");
    let first = manager.thumbnail(&item.path).await.expect("thumbnail");
    validate_jpeg(&first).expect("thumbnail jpeg valid");
    assert_ne!(first, FIXTURE_JPEG);
    let thumbs_dir = manager.cache_dir().join("thumbs");
    let cached: Vec<_> = fs::read_dir(&thumbs_dir)
        .expect("thumbs dir")
        .flatten()
        .collect();
    assert_eq!(cached.len(), 1);
    let cached_mtime = fs::metadata(cached[0].path())
        .expect("cached meta")
        .modified()
        .expect("mtime");
    let second = manager
        .thumbnail(&item.path)
        .await
        .expect("cached thumbnail");
    assert_eq!(first, second);
    let after_mtime = fs::metadata(cached[0].path())
        .expect("cached meta")
        .modified()
        .expect("mtime");
    assert_eq!(cached_mtime, after_mtime, "second call should use cache");
    let missing = manager.thumbnail("1/pictures/2026-12-30/missing.jpg").await;
    assert!(matches!(missing, Err(MediaError::NotFound(_))));
    let unsupported = manager.media_root().join("1/pictures/notes.txt");
    fs::create_dir_all(unsupported.parent().expect("parent")).expect("mkdir");
    fs::write(&unsupported, b"text").expect("write");
    let result = manager.thumbnail("1/pictures/notes.txt").await;
    assert!(matches!(result, Err(MediaError::UnsupportedMedia(_))));
}

#[tokio::test]
async fn delete_group_by_date_paths_and_empty_dir_cleanup() {
    let (_dir, manager) = temp_manager();
    let config = test_config(1);
    let base = epoch_secs(2026, 12, 30, 10, 0, 0);
    let mut items = Vec::new();
    for (index, epoch) in [base, base + 60, base + 90_000].into_iter().enumerate() {
        let meta = snapshot_meta(epoch);
        let item = manager
            .save_snapshot(
                1,
                &config,
                FIXTURE_JPEG,
                "motion",
                Some(index as i64),
                &meta,
            )
            .await
            .expect("snapshot");
        set_mtime(
            &manager.resolve_media_path(&item.path).expect("resolve"),
            epoch,
        );
        items.push(item);
    }
    let day_one = support::date_in_berlin(base);
    let deleted = manager
        .delete_group(1, MediaKind::Pictures, Some(&day_one), None)
        .expect("delete day");
    assert_eq!(deleted, 2);
    assert!(!manager.resolve_media_path(&items[0].path).is_ok());
    assert!(!manager.resolve_media_path(&items[1].path).is_ok());
    assert!(manager.resolve_media_path(&items[2].path).is_ok());
    let day_one_dir = manager.media_root().join("1/pictures").join(&day_one);
    assert!(!day_one_dir.exists(), "empty date dir should be removed");
    let wrong_camera = manager.delete_group(
        2,
        MediaKind::Pictures,
        None,
        Some(std::slice::from_ref(&items[2].path)),
    );
    assert!(wrong_camera.is_err());
    assert!(manager.resolve_media_path(&items[2].path).is_ok());
    let empty_paths = manager.delete_group(1, MediaKind::Pictures, None, Some(&[]));
    assert!(empty_paths.is_err());
    let paths = vec![
        items[2].path.clone(),
        "1/pictures/2026-12-30/missing.jpg".to_owned(),
    ];
    let deleted = manager
        .delete_group(1, MediaKind::Pictures, None, Some(&paths))
        .expect("delete paths");
    assert_eq!(deleted, 1);
    assert!(!manager.resolve_media_path(&items[2].path).is_ok());
    assert!(!manager.delete_file(&items[2].path).expect("missing delete"));
}

#[tokio::test]
async fn storage_usage_reports_filesystem_metrics() {
    let (_dir, manager) = temp_manager();
    let usage = manager.storage_usage().expect("storage usage");
    assert!(usage.total_bytes > 0);
    assert!(usage.free_bytes > 0);
    assert!(usage.used_bytes > 0);
    assert!((0.0..=100.0).contains(&usage.usage_percent));
}
