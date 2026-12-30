//! Retention cleanup, disk usage reporting and the periodic janitor task.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hub_core::{CameraConfig, MediaKind, Settings};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::error::MediaError;
use crate::manager::MediaManager;
use crate::paths::{MOVIE_EXTENSIONS, PICTURE_EXTENSIONS};
use crate::util::{now_epoch_secs, remove_empty_ancestors, remove_empty_dirs_under};

/// Summary of one retention cleanup pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetentionReport {
    /// Number of picture files deleted.
    pub deleted_pictures: u64,
    /// Number of movie files deleted.
    pub deleted_movies: u64,
    /// Number of empty directories removed.
    pub removed_dirs: u64,
}

/// Disk usage of the filesystem hosting the media root.
#[derive(Debug, Clone, PartialEq)]
pub struct StorageUsage {
    /// Bytes used on the filesystem.
    pub used_bytes: u64,
    /// Total capacity in bytes.
    pub total_bytes: u64,
    /// Bytes available to unprivileged users.
    pub free_bytes: u64,
    /// Used percentage (0.0..=100.0, rounded to two decimals).
    pub usage_percent: f64,
}

/// Supplies current cameras/settings to the periodic retention janitor.
pub trait RetentionSource: Send + Sync {
    /// Returns the current camera configurations.
    fn cameras(&self) -> Vec<CameraConfig>;
    /// Returns the current hub settings.
    fn settings(&self) -> Settings;
}

/// Handle for the background retention janitor task.
pub struct RetentionJanitor {
    shutdown: watch::Sender<bool>,
    handle: JoinHandle<()>,
}

impl RetentionJanitor {
    /// Signals shutdown and waits for the janitor task to finish.
    pub async fn stop(self) {
        let _ = self.shutdown.send(true);
        let _ = self.handle.await;
    }

    /// Aborts the janitor task immediately.
    pub fn abort(&self) {
        self.handle.abort();
    }
}

impl MediaManager {
    /// Deletes pictures and movies older than each camera's `preserve_days`.
    pub fn run_retention(
        &self,
        cameras: &[CameraConfig],
        _settings: &Settings,
    ) -> Result<RetentionReport, MediaError> {
        let now = now_epoch_secs();
        let mut report = RetentionReport::default();
        for camera in cameras {
            if camera.id == 0 {
                continue;
            }
            let (pictures, dirs_pictures) = self.retain_kind(
                camera.id,
                MediaKind::Pictures,
                camera.pictures.preserve_days,
                now,
            )?;
            let (movies, dirs_movies) = self.retain_kind(
                camera.id,
                MediaKind::Movies,
                camera.movies.preserve_days,
                now,
            )?;
            report.deleted_pictures = report.deleted_pictures.saturating_add(pictures);
            report.deleted_movies = report.deleted_movies.saturating_add(movies);
            report.removed_dirs = report
                .removed_dirs
                .saturating_add(dirs_pictures)
                .saturating_add(dirs_movies);
        }
        tracing::info!(
            deleted_pictures = report.deleted_pictures,
            deleted_movies = report.deleted_movies,
            removed_dirs = report.removed_dirs,
            "retention cleanup finished"
        );
        Ok(report)
    }

    /// Returns disk usage for the filesystem hosting the media root.
    pub fn storage_usage(&self) -> Result<StorageUsage, MediaError> {
        storage_usage_for_root(&self.paths.media_root)
    }

    /// Spawns a background janitor that runs once immediately and then at the
    /// configured `storage.cleanup_interval_hours` interval.
    pub fn spawn_retention_janitor(
        self: Arc<Self>,
        source: Arc<dyn RetentionSource>,
    ) -> RetentionJanitor {
        let (shutdown, mut shutdown_rx) = watch::channel(false);
        let handle = tokio::spawn(async move {
            loop {
                let cameras = source.cameras();
                let settings = source.settings();
                if let Err(error) = self.run_retention(&cameras, &settings) {
                    tracing::warn!(error = %error, "retention cleanup failed");
                }
                let hours = u64::from(settings.storage.cleanup_interval_hours.clamp(1, 168));
                let sleep = tokio::time::sleep(Duration::from_secs(hours.saturating_mul(3600)));
                tokio::select! {
                    () = sleep => {}
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        });
        RetentionJanitor { shutdown, handle }
    }

    fn retain_kind(
        &self,
        camera_id: u64,
        kind: MediaKind,
        preserve_days: u32,
        now: u64,
    ) -> Result<(u64, u64), MediaError> {
        if preserve_days == 0 {
            return Ok((0, 0));
        }
        let cutoff = now.saturating_sub(u64::from(preserve_days).saturating_mul(86_400));
        let extensions = match kind {
            MediaKind::Pictures => PICTURE_EXTENSIONS,
            MediaKind::Movies => MOVIE_EXTENSIONS,
        };
        let scan = self.paths.scan_camera_kind(camera_id, kind, extensions)?;
        let mut deleted = 0_u64;
        let mut removed_dirs = 0_u64;
        for file in scan.files {
            if file.mtime >= cutoff {
                continue;
            }
            match self.paths.resolve_existing(&file.rel) {
                Ok(path) => {
                    if fs::remove_file(&path).is_ok() {
                        deleted = deleted.saturating_add(1);
                        if let Some(parent) = path.parent() {
                            removed_dirs = removed_dirs.saturating_add(remove_empty_ancestors(
                                &self.paths.media_root,
                                parent,
                            )?);
                        }
                    }
                }
                Err(MediaError::NotFound(_)) => {}
                Err(error) => return Err(error),
            }
        }
        let kind_dir = self
            .paths
            .media_root
            .join(camera_id.to_string())
            .join(kind.as_str());
        if kind_dir.is_dir() {
            removed_dirs = removed_dirs
                .saturating_add(remove_empty_dirs_under(&self.paths.media_root, &kind_dir)?);
        }
        Ok((deleted, removed_dirs))
    }
}

/// Reports disk usage for the filesystem containing `media_root` using `df -Pk`.
pub fn storage_usage_for_root(media_root: &Path) -> Result<StorageUsage, MediaError> {
    let output = std::process::Command::new("df")
        .args(["-Pk", "--"])
        .arg(media_root)
        .output()
        .map_err(|error| MediaError::Storage(format!("df failed: {error}")))?;
    if !output.status.success() {
        return Err(MediaError::Storage(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_df_output(&stdout)
}

fn parse_df_output(output: &str) -> Result<StorageUsage, MediaError> {
    let line = output
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or_else(|| MediaError::Storage("df produced no output".to_owned()))?;
    let fields: Vec<&str> = line.split_whitespace().collect();
    if fields.len() < 6 {
        return Err(MediaError::Storage(
            "unexpected df output format".to_owned(),
        ));
    }
    let total_kb = fields[1]
        .parse::<u64>()
        .map_err(|_| MediaError::Storage("invalid df total".to_owned()))?;
    let used_kb = fields[2]
        .parse::<u64>()
        .map_err(|_| MediaError::Storage("invalid df used".to_owned()))?;
    let avail_kb = fields[3]
        .parse::<u64>()
        .map_err(|_| MediaError::Storage("invalid df available".to_owned()))?;
    let total_bytes = total_kb.saturating_mul(1024);
    let used_bytes = used_kb.saturating_mul(1024);
    let free_bytes = avail_kb.saturating_mul(1024);
    let usage_percent = if total_bytes == 0 {
        0.0
    } else {
        ((used_bytes as f64 * 10_000.0 / total_bytes as f64).round() / 100.0).clamp(0.0, 100.0)
    };
    Ok(StorageUsage {
        used_bytes,
        total_bytes,
        free_bytes,
        usage_percent,
    })
}
