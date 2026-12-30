#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

mod support;

use std::fs;

use hub_core::MediaKind;
use hub_media::{
    ListMediaQuery, MediaError, MediaManager, MotionBbox, SnapshotMeta, media_file_url,
    media_thumbnail_url, validate_jpeg,
};
use support::{
    FIXTURE_JPEG, date_in_berlin, epoch_secs, generate_mp4, set_mtime, snapshot_meta, temp_manager,
    test_config,
};

#[tokio::test]
async fn snapshot_fast_path_writes_raw_bytes_and_collision_suffix() {
    let (_dir, manager) = temp_manager();
    let config = test_config(1);
    let captured = epoch_secs(2026, 12, 30, 11, 0, 0);
    let meta = snapshot_meta(captured);
    let item = manager
        .save_snapshot(1, &config, FIXTURE_JPEG, "motion", Some(5), &meta)
        .await
        .expect("save snapshot");
    let expected_date = date_in_berlin(captured);
    assert_eq!(
        item.path,
        format!("1/pictures/{expected_date}/12-00-00.jpg")
    );
    assert_eq!(item.name, "12-00-00.jpg");
    assert_eq!(item.kind, MediaKind::Pictures);
    assert_eq!(item.size_bytes, FIXTURE_JPEG.len() as u64);
    assert_eq!(item.date, date_in_berlin(item.mtime));
    assert!(item.duration_seconds.is_none());
    assert_eq!(item.url, media_file_url(&item.path));
    assert_eq!(item.thumbnail_url, media_thumbnail_url(&item.path));
    assert!(item.url.contains("%2Fpictures%2F"));
    let absolute = manager.resolve_media_path(&item.path).expect("resolve");
    assert_eq!(fs::read(&absolute).expect("read"), FIXTURE_JPEG);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&absolute)
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o640);
    }
    let second = manager
        .save_snapshot(1, &config, FIXTURE_JPEG, "motion", Some(6), &meta)
        .await
        .expect("second snapshot");
    assert_eq!(
        second.path,
        format!("1/pictures/{expected_date}/12-00-00-2.jpg")
    );
    let invalid = manager
        .save_snapshot(1, &config, b"not-a-jpeg", "motion", None, &meta)
        .await;
    assert!(invalid.is_err());
}

#[tokio::test]
async fn snapshot_transform_applies_quality_rotation_overlay_and_bbox() {
    let (_dir, manager) = temp_manager();
    let mut config = test_config(1);
    config.pictures.quality = 60;
    config.rotation = 90;
    config.overlay.left = "Left %Y".to_owned();
    config.overlay.right = "%T".to_owned();
    config.overlay.scale = 2;
    config.motion.locate_motion = true;
    let meta = SnapshotMeta {
        captured_at: Some(support::fixed_time(epoch_secs(2026, 12, 30, 11, 0, 0))),
        frame_number: Some(1),
        bbox: Some(MotionBbox {
            x: 2,
            y: 3,
            width: 10,
            height: 12,
        }),
    };
    let item = manager
        .save_snapshot(1, &config, FIXTURE_JPEG, "motion", Some(9), &meta)
        .await
        .expect("transformed snapshot");
    let absolute = manager.resolve_media_path(&item.path).expect("resolve");
    let bytes = fs::read(&absolute).expect("read output");
    validate_jpeg(&bytes).expect("output jpeg valid");
    assert_eq!(
        item.path,
        format!(
            "1/pictures/{}/12-00-00.jpg",
            date_in_berlin(epoch_secs(2026, 12, 30, 11, 0, 0))
        )
    );
    let thumbnail = manager.thumbnail(&item.path).await.expect("decode output");
    validate_jpeg(&thumbnail).expect("thumbnail valid");
    assert!(!bytes.is_empty());
}

#[tokio::test]
async fn snapshot_overlay_only_uses_transform_when_drawtext_available() {
    let (_dir, manager) = temp_manager();
    let mut config = test_config(1);
    config.overlay.left = "Overlay".to_owned();
    let meta = snapshot_meta(epoch_secs(2026, 12, 30, 11, 0, 0));
    let item = manager
        .save_snapshot(1, &config, FIXTURE_JPEG, "manual", None, &meta)
        .await
        .expect("overlay snapshot");
    let bytes = fs::read(manager.resolve_media_path(&item.path).expect("resolve")).expect("read");
    validate_jpeg(&bytes).expect("valid jpeg");
    if manager.drawtext_available() {
        assert_ne!(bytes, FIXTURE_JPEG, "drawtext should change pixels");
    } else {
        assert_eq!(bytes, FIXTURE_JPEG, "graceful fallback keeps raw bytes");
    }
}

#[tokio::test]
async fn manual_snapshot_respects_flag_and_bypasses_picture_mode() {
    let (_dir, manager) = temp_manager();
    let mut config = test_config(1);
    config.pictures.enabled = false;
    config.pictures.manual_snapshot = false;
    let meta = snapshot_meta(epoch_secs(2026, 12, 30, 11, 30, 0));
    let denied = manager
        .save_manual_snapshot(&config, FIXTURE_JPEG, None, &meta)
        .await;
    assert!(matches!(denied, Err(MediaError::InvalidArgument(_))));
    config.pictures.manual_snapshot = true;
    let item = manager
        .save_manual_snapshot(&config, FIXTURE_JPEG, None, &meta)
        .await
        .expect("manual snapshot");
    assert!(item.path.ends_with("12-30-00.jpg"));
    assert!(manager.resolve_media_path(&item.path).is_ok());
}

#[tokio::test]
async fn list_media_orders_newest_first_and_paginates_with_cursor() {
    let (_dir, manager) = temp_manager();
    let config = test_config(1);
    let mut paths = Vec::new();
    let base = epoch_secs(2026, 12, 30, 10, 0, 0);
    let mtimes = [base, base + 600, base + 1200, base + 90_000, base + 93_600];
    for (index, &epoch) in mtimes.iter().enumerate() {
        let meta = SnapshotMeta {
            captured_at: Some(support::fixed_time(epoch)),
            frame_number: Some(index as u64),
            bbox: None,
        };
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
        paths.push(item.path);
    }
    let mut query = ListMediaQuery::new(1, MediaKind::Pictures);
    query.limit = 2;
    let page1 = manager.list_media(&query).expect("page 1");
    assert_eq!(page1.items.len(), 2);
    assert!(page1.next_cursor.is_some());
    assert!(page1.items[0].mtime > page1.items[1].mtime);
    let page2 = manager
        .list_media(&ListMediaQuery {
            cursor: page1.next_cursor.clone(),
            ..query.clone()
        })
        .expect("page 2");
    assert_eq!(page2.items.len(), 2);
    let page3 = manager
        .list_media(&ListMediaQuery {
            cursor: page2.next_cursor.clone(),
            ..query.clone()
        })
        .expect("page 3");
    assert_eq!(page3.items.len(), 1);
    assert!(page3.next_cursor.is_none());
    let mut collected: Vec<String> = page1
        .items
        .iter()
        .chain(page2.items.iter())
        .chain(page3.items.iter())
        .map(|item| item.path.clone())
        .collect();
    collected.sort();
    let mut expected = paths.clone();
    expected.sort();
    assert_eq!(collected, expected);
    let day_one = date_in_berlin(base);
    let filtered = manager
        .list_media(&ListMediaQuery {
            limit: 200,
            date: Some(day_one.clone()),
            ..query.clone()
        })
        .expect("date filter");
    assert_eq!(filtered.items.len(), 3);
    assert!(filtered.items.iter().all(|item| item.date == day_one));
    let range = manager
        .list_media(&ListMediaQuery {
            limit: 200,
            start_mtime: Some(base + 600),
            end_mtime: Some(base + 1200),
            ..query.clone()
        })
        .expect("mtime filter");
    assert_eq!(range.items.len(), 2);
    let invalid = manager.list_media(&ListMediaQuery {
        cursor: Some("not-a-cursor".to_owned()),
        ..query.clone()
    });
    assert!(matches!(invalid, Err(MediaError::InvalidCursor)));
    let huge = manager
        .list_media(&ListMediaQuery {
            cursor: Some("offset:999".to_owned()),
            ..query.clone()
        })
        .expect("clamped cursor");
    assert!(huge.items.is_empty());
    assert!(huge.next_cursor.is_none());
    let clamped = manager
        .list_media(&ListMediaQuery {
            limit: 0,
            ..query.clone()
        })
        .expect("limit clamp");
    assert_eq!(clamped.items.len(), 1);
    let bad_date = manager.list_media(&ListMediaQuery {
        date: Some("2026-13-40".to_owned()),
        ..query
    });
    assert!(bad_date.is_err());
}

#[tokio::test]
async fn list_movies_reports_mp4_duration() {
    let (_dir, manager) = temp_manager();
    let movie_rel = "1/movies/2026-12-30/clip.mp4";
    let movie_path = manager.media_root().join(movie_rel);
    generate_mp4(&movie_path, "1");
    let page = manager
        .list_media(&ListMediaQuery::new(1, MediaKind::Movies))
        .expect("list movies");
    assert_eq!(page.items.len(), 1);
    let item = &page.items[0];
    assert_eq!(item.path, movie_rel);
    assert_eq!(item.kind, MediaKind::Movies);
    let duration = item.duration_seconds.expect("duration parsed");
    assert!((0.5..=1.5).contains(&duration), "duration was {duration}");
}

#[tokio::test]
async fn save_snapshot_rejects_invalid_rotation_and_quality() {
    let (_dir, manager) = temp_manager();
    let mut config = test_config(1);
    config.rotation = 45;
    let meta = snapshot_meta(epoch_secs(2026, 12, 30, 11, 0, 0));
    assert!(
        manager
            .save_snapshot(1, &config, FIXTURE_JPEG, "motion", None, &meta)
            .await
            .is_err()
    );
    config.rotation = 0;
    config.pictures.quality = 0;
    assert!(
        manager
            .save_snapshot(1, &config, FIXTURE_JPEG, "motion", None, &meta)
            .await
            .is_err()
    );
    let zero_camera = MediaManager::new(manager.media_root(), manager.data_dir()).expect("new");
    assert!(
        zero_camera
            .save_snapshot(0, &config, FIXTURE_JPEG, "motion", None, &meta)
            .await
            .is_err()
    );
}
