#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

mod support;

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hub_core::{CameraConfig, MediaKind, Settings};
use hub_media::{
    MediaError, MediaManager, MovieEventSink, RetentionSource, StreamUrlProvider, TimelapseRequest,
    validate_jpeg,
};
use support::{
    FIXTURE_JPEG, date_in_berlin, epoch_secs, find_file_with_suffix, generate_mp4, set_mtime,
    snapshot_meta, temp_manager, test_config, wait_until,
};

type SavedMovies = Arc<Mutex<Vec<(u64, PathBuf, Option<i64>)>>>;

#[tokio::test]
async fn zip_group_archives_matching_media_and_allows_empty_match() {
    let (_dir, manager) = temp_manager();
    let config = test_config(1);
    let base = epoch_secs(2026, 12, 30, 10, 0, 0);
    let mut day_one = Vec::new();
    for (index, epoch) in [base, base + 60, base + 90_000].into_iter().enumerate() {
        let item = manager
            .save_snapshot(
                1,
                &config,
                FIXTURE_JPEG,
                "motion",
                Some(index as i64),
                &snapshot_meta(epoch),
            )
            .await
            .expect("snapshot");
        set_mtime(
            &manager.resolve_media_path(&item.path).expect("resolve"),
            epoch,
        );
        if index < 2 {
            day_one.push(item.path.clone());
        }
    }
    let date = date_in_berlin(base);
    let result = manager
        .zip_group(1, MediaKind::Pictures, Some(&date), Duration::from_secs(30))
        .await
        .expect("zip");
    assert_eq!(result.filename, format!("camera-1-pictures-{date}.zip"));
    assert_eq!(result.file_count, 2);
    assert_eq!(
        result.size_bytes,
        fs::metadata(&result.path).expect("meta").len()
    );
    let file = fs::File::open(&result.path).expect("open zip");
    let mut archive = zip::ZipArchive::new(file).expect("zip archive");
    assert_eq!(archive.len(), 2);
    let mut names = Vec::new();
    for index in 0..archive.len() {
        let (name, data) = {
            let mut entry = archive.by_index(index).expect("entry");
            let name = entry.name().expect("entry name").into_owned();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).expect("read entry");
            (name, data)
        };
        names.push(name);
        assert_eq!(data, FIXTURE_JPEG);
    }
    names.sort();
    let mut expected = day_one
        .iter()
        .map(|path| path.trim_start_matches("1/pictures/").to_owned())
        .collect::<Vec<_>>();
    expected.sort();
    assert_eq!(names, expected);
    let empty = manager
        .zip_group(
            1,
            MediaKind::Pictures,
            Some("1999-01-01"),
            Duration::from_secs(30),
        )
        .await
        .expect("empty zip");
    assert_eq!(empty.file_count, 0);
    let archive = zip::ZipArchive::new(fs::File::open(&empty.path).expect("open")).expect("zip");
    assert_eq!(archive.len(), 0);
    for timeout in [Duration::from_secs(0), Duration::from_secs(3601)] {
        let result = manager
            .zip_group(1, MediaKind::Pictures, None, timeout)
            .await;
        assert!(matches!(result, Err(MediaError::InvalidArgument(_))));
    }
    let bad_date = manager
        .zip_group(
            1,
            MediaKind::Pictures,
            Some("2026-99-99"),
            Duration::from_secs(30),
        )
        .await;
    assert!(bad_date.is_err());
}

async fn save_picture_at(manager: &MediaManager, epoch: u64) {
    let config = test_config(1);
    let item = manager
        .save_snapshot(
            1,
            &config,
            FIXTURE_JPEG,
            "motion",
            None,
            &snapshot_meta(epoch),
        )
        .await
        .expect("snapshot");
    set_mtime(
        &manager.resolve_media_path(&item.path).expect("resolve"),
        epoch,
    );
}

#[tokio::test]
async fn timelapse_selects_interval_frames_and_registers_token() {
    let (_dir, manager) = temp_manager();
    let base = epoch_secs(2026, 1, 15, 12, 0, 0);
    for offset in [0_u64, 5, 20, 40] {
        save_picture_at(&manager, base + offset).await;
    }
    let date = date_in_berlin(base);
    let request = TimelapseRequest {
        camera_id: 1,
        date: Some(date.clone()),
        start_mtime: None,
        end_mtime: None,
        interval_seconds: 15,
        fps: 5,
        timeout: Duration::from_secs(60),
    };
    let result = manager.build_timelapse(&request).await.expect("timelapse");
    assert_eq!(result.name, format!("timelapse-{date}.mp4"));
    assert!(result.token.len() >= 16);
    assert!(result.path.is_file());
    assert_eq!(
        result.size_bytes,
        fs::metadata(&result.path).expect("meta").len()
    );
    let entry = manager.resolve_timelapse(&result.token).expect("resolve");
    assert_eq!(entry.camera_id, 1);
    assert_eq!(entry.name, result.name);
    assert_eq!(entry.path, result.path);
    let manifest = manager
        .data_dir()
        .join("cache")
        .join("timelapse")
        .join("manifest.json");
    let manifest_text = fs::read_to_string(&manifest).expect("manifest");
    assert!(manifest_text.contains(&result.token));
    assert!(matches!(
        manager.resolve_timelapse("nonexistent-token"),
        Err(MediaError::NotFound(_))
    ));
    assert!(matches!(
        manager.resolve_timelapse("bad!"),
        Err(MediaError::NotFound(_))
    ));
    let movie_rel = format!("1/movies/{date}/timelapse.mp4");
    let movie_path = manager.media_root().join(&movie_rel);
    fs::create_dir_all(movie_path.parent().expect("parent")).expect("mkdir");
    fs::copy(&result.path, &movie_path).expect("copy movie");
    let page = manager
        .list_media(&hub_media::ListMediaQuery::new(1, MediaKind::Movies))
        .expect("list movies");
    assert_eq!(page.items.len(), 1);
    let duration = page.items[0].duration_seconds.expect("duration");
    assert!(
        (0.45..=0.75).contains(&duration),
        "expected 3 frames at 5 fps (0.6s), got {duration}"
    );
    let thumbnail = manager
        .thumbnail(&movie_rel)
        .await
        .expect("movie thumbnail");
    validate_jpeg(&thumbnail).expect("thumbnail valid");
    let no_match = manager
        .build_timelapse(&TimelapseRequest {
            date: Some("1999-01-01".to_owned()),
            ..request.clone()
        })
        .await;
    assert!(no_match.is_err());
    let bad_fps = manager
        .build_timelapse(&TimelapseRequest {
            fps: 0,
            ..request.clone()
        })
        .await;
    assert!(bad_fps.is_err());
    let bad_timeout = manager
        .build_timelapse(&TimelapseRequest {
            timeout: Duration::from_secs(0),
            ..request
        })
        .await;
    assert!(bad_timeout.is_err());
}

fn write_dated_file(manager: &MediaManager, relative: &str, epoch: u64) -> PathBuf {
    let path = manager.media_root().join(relative);
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(&path, FIXTURE_JPEG).expect("write");
    set_mtime(&path, epoch);
    path
}

#[tokio::test]
async fn retention_deletes_old_media_and_cleans_empty_dirs() {
    let (_dir, manager) = temp_manager();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("epoch")
        .as_secs();
    let old = now.saturating_sub(10 * 86_400);
    let old_picture = write_dated_file(&manager, "1/pictures/2020-01-01/old.jpg", old);
    let new_picture = write_dated_file(&manager, "1/pictures/2020-01-02/new.jpg", now);
    let old_movie = write_dated_file(&manager, "1/movies/2020-01-01/old.mp4", old);
    let new_movie = write_dated_file(&manager, "1/movies/2020-01-02/new.mp4", now);
    let mut config = test_config(1);
    config.pictures.preserve_days = 5;
    config.movies.preserve_days = 5;
    let settings = Settings::default();
    let report = manager
        .run_retention(&[config.clone()], &settings)
        .expect("retention");
    assert_eq!(report.deleted_pictures, 1);
    assert_eq!(report.deleted_movies, 1);
    assert!(!old_picture.exists());
    assert!(!old_movie.exists());
    assert!(new_picture.exists());
    assert!(new_movie.exists());
    assert!(!old_picture.parent().expect("parent").exists());
    assert!(report.removed_dirs >= 1);
    config.pictures.preserve_days = 0;
    config.movies.preserve_days = 0;
    let old_kept = write_dated_file(&manager, "1/pictures/2020-01-03/keep.jpg", old);
    let report = manager
        .run_retention(&[config.clone()], &settings)
        .expect("retention disabled");
    assert_eq!(report.deleted_pictures, 0);
    assert!(old_kept.exists());
}

struct StaticSource {
    config: CameraConfig,
    settings: Settings,
}

impl RetentionSource for StaticSource {
    fn cameras(&self) -> Vec<CameraConfig> {
        vec![self.config.clone()]
    }

    fn settings(&self) -> Settings {
        self.settings.clone()
    }
}

#[tokio::test]
async fn retention_janitor_runs_on_startup_and_stops() {
    let (_dir, manager) = temp_manager();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("epoch")
        .as_secs();
    let old = now.saturating_sub(10 * 86_400);
    let old_picture = write_dated_file(&manager, "1/pictures/2020-01-01/old.jpg", old);
    let mut config = test_config(1);
    config.pictures.preserve_days = 5;
    let mut settings = Settings::default();
    settings.storage.cleanup_interval_hours = 24;
    let source: Arc<dyn RetentionSource> = Arc::new(StaticSource { config, settings });
    let janitor = Arc::new(manager).spawn_retention_janitor(source);
    janitor.stop().await;
    assert!(
        !old_picture.exists(),
        "startup retention pass should delete"
    );
}

fn build_recording_manager(
    base: &Path,
    sink: Arc<dyn MovieEventSink>,
    provider: Option<Arc<dyn StreamUrlProvider>>,
) -> MediaManager {
    let media_root = base.join("media");
    let data_dir = base.join("data");
    let mut manager = MediaManager::new(&media_root, &data_dir)
        .expect("manager")
        .with_movie_sink(sink);
    if let Some(provider) = provider {
        manager = manager.with_stream_url_provider(provider);
    }
    manager
}

fn recording_config(mode: hub_core::MovieMode) -> CameraConfig {
    let mut config = test_config(1);
    config.movies.enabled = true;
    config.movies.mode = mode;
    config.movies.quality = 75;
    config.movies.max_length_seconds = 300;
    config.movies.filename_template = "%Y-%m-%d/%H-%M-%S".to_owned();
    config.pictures.post_capture_frames = 0;
    config
}

#[tokio::test]
async fn movie_recorder_handles_motion_triggered_lifecycle() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("source.mp4");
    generate_mp4(&source, "2");
    let saved: SavedMovies = Arc::new(Mutex::new(Vec::new()));
    let saved_sink = saved.clone();
    let sink: Arc<dyn MovieEventSink> =
        Arc::new(move |camera_id: u64, path: &Path, event_id: Option<i64>| {
            saved_sink
                .lock()
                .expect("lock")
                .push((camera_id, path.to_path_buf(), event_id));
        });
    let provider_path = source.to_string_lossy().into_owned();
    let provider: Arc<dyn StreamUrlProvider> =
        Arc::new(move |_camera_id: u64| Some(provider_path.clone()));
    let manager = build_recording_manager(dir.path(), sink, Some(provider));
    let config = recording_config(hub_core::MovieMode::MotionTriggered);
    assert!(
        manager
            .motion_event_started(&config, 7)
            .await
            .expect("start motion")
    );
    assert!(
        manager
            .motion_event_started(&config, 7)
            .await
            .expect("extend motion")
    );
    let movies_dir = manager.media_root().join("1").join("movies");
    let temp_seen = wait_until(Duration::from_secs(10), || {
        find_file_with_suffix(&movies_dir, ".mp4").is_some()
    })
    .await;
    assert!(temp_seen, "ffmpeg temp movie should appear");
    assert!(
        manager
            .motion_event_ended(&config, 7)
            .await
            .expect("end motion")
    );
    let stopped = wait_until(Duration::from_secs(10), || !manager.is_recording(1)).await;
    assert!(stopped, "motion recording should stop after post-capture");
    let page = manager
        .list_media(&hub_media::ListMediaQuery::new(1, MediaKind::Movies))
        .expect("list movies");
    assert!(!page.items.is_empty(), "finalized movie should be listed");
    let recent = manager.recent_movies();
    assert!(!recent.is_empty());
    assert_eq!(recent[0].kind, MediaKind::Movies);
    let logged = saved.lock().expect("lock").clone();
    assert!(
        logged
            .iter()
            .any(|(camera_id, path, event_id)| *camera_id == 1
                && path.is_file()
                && *event_id == Some(7)),
        "callback should receive finalized movie path and event id"
    );
}

#[tokio::test]
async fn movie_recorder_sync_manages_continuous_recordings() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("source.mp4");
    generate_mp4(&source, "2");
    let saved: SavedMovies = Arc::new(Mutex::new(Vec::new()));
    let saved_sink = saved.clone();
    let sink: Arc<dyn MovieEventSink> =
        Arc::new(move |camera_id: u64, path: &Path, event_id: Option<i64>| {
            saved_sink
                .lock()
                .expect("lock")
                .push((camera_id, path.to_path_buf(), event_id));
        });
    let manager = build_recording_manager(dir.path(), sink, None);
    let mut config = recording_config(hub_core::MovieMode::Continuous);
    config.source_url = source.to_string_lossy().into_owned();
    manager
        .sync_cameras(std::slice::from_ref(&config))
        .await
        .expect("sync start");
    assert!(manager.is_recording(1));
    assert!(manager.movie_status(1).is_some());
    let movies_dir = manager.media_root().join("1").join("movies");
    let temp_seen = wait_until(Duration::from_secs(10), || {
        find_file_with_suffix(&movies_dir, ".mp4").is_some()
    })
    .await;
    assert!(temp_seen, "continuous ffmpeg temp movie should appear");
    let mut disabled = config.clone();
    disabled.enabled = false;
    manager
        .sync_cameras(&[disabled])
        .await
        .expect("sync stop disabled");
    assert!(!manager.is_recording(1));
    assert!(
        !saved.lock().expect("lock").is_empty(),
        "stopped continuous movie should trigger callback"
    );
    let page = manager
        .list_media(&hub_media::ListMediaQuery::new(1, MediaKind::Movies))
        .expect("list movies");
    assert!(!page.items.is_empty());
}

#[tokio::test]
async fn movie_start_requires_stream_url() {
    let dir = tempfile::tempdir().expect("tempdir");
    let manager =
        MediaManager::new(dir.path().join("media"), dir.path().join("data")).expect("manager");
    let config = recording_config(hub_core::MovieMode::MotionTriggered);
    let result = manager.motion_event_started(&config, 3).await;
    assert!(matches!(result, Err(MediaError::InvalidArgument(_))));
    let disabled = manager.start_movie(&config, None).await;
    assert!(matches!(disabled, Err(MediaError::InvalidArgument(_))));
}
