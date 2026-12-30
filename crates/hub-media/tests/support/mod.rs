#![allow(
    dead_code,
    reason = "shared helpers used across integration test binaries"
)]

use std::fs::{self, File};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hub_core::CameraConfig;
use hub_media::{MediaManager, SnapshotMeta};

pub const FIXTURE_JPEG: &[u8] = include_bytes!("../fixtures/sample.jpg");

pub fn temp_manager() -> (tempfile::TempDir, MediaManager) {
    let dir = tempfile::tempdir().expect("create tempdir");
    let media_root = dir.path().join("media");
    let data_dir = dir.path().join("data");
    let manager = MediaManager::new(&media_root, &data_dir).expect("create manager");
    (dir, manager)
}

pub fn test_config(id: u64) -> CameraConfig {
    CameraConfig {
        id,
        name: format!("Camera {id}"),
        overlay: hub_core::OverlaySettings {
            left: String::new(),
            right: String::new(),
            ..Default::default()
        },
        pictures: hub_core::PicturesSettings {
            quality: 100,
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn fixed_time(epoch_secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(epoch_secs)
}

pub fn epoch_secs(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> u64 {
    let date = chrono::NaiveDate::from_ymd_opt(year, month, day).expect("date");
    let time = chrono::NaiveTime::from_hms_opt(hour, minute, second).expect("time");
    let utc = chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(
        date.and_time(time),
        chrono::Utc,
    );
    u64::try_from(utc.timestamp()).expect("positive epoch")
}

pub fn set_mtime(path: &Path, epoch: u64) {
    let file = File::options().read(true).open(path).expect("open file");
    file.set_modified(fixed_time(epoch)).expect("set mtime");
}

pub fn date_in_berlin(epoch: u64) -> String {
    let utc = chrono::DateTime::<chrono::Utc>::from_timestamp(epoch as i64, 0).expect("timestamp");
    utc.with_timezone(&chrono_tz::Europe::Berlin)
        .format("%Y-%m-%d")
        .to_string()
}

pub fn snapshot_meta(epoch: u64) -> SnapshotMeta {
    SnapshotMeta {
        captured_at: Some(fixed_time(epoch)),
        frame_number: Some(3),
        bbox: None,
    }
}

pub fn generate_mp4(path: &Path, seconds: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create mp4 dir");
    }
    let status = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=64x48:rate=5",
            "-t",
            seconds,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed to generate test mp4");
}

pub async fn wait_until(timeout: Duration, condition: impl Fn() -> bool) -> bool {
    let started = Instant::now();
    loop {
        if condition() {
            return true;
        }
        if started.elapsed() >= timeout {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

pub fn find_file_with_suffix(dir: &Path, suffix: &str) -> Option<std::path::PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in fs::read_dir(&current).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".tmp-") && name.ends_with(suffix))
                && fs::metadata(&path)
                    .map(|meta| meta.len() > 0)
                    .unwrap_or(false)
            {
                return Some(path);
            }
        }
    }
    None
}
