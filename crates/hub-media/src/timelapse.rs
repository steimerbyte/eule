//! Timelapse construction and token-addressed cache with a persisted manifest.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hub_core::MediaKind;
use serde::{Deserialize, Serialize};

use crate::error::MediaError;
use crate::ffmpeg::run_ffmpeg;
use crate::ffmpeg_args::build_timelapse_args;
use crate::manager::MediaManager;
use crate::paths::PICTURE_EXTENSIONS;
use crate::snapshot::validate_jpeg;
use crate::util::{
    date_in_timezone, ensure_dir, finalize_temp, is_temp_name, lock_mutex, metadata_epoch_secs,
    now_epoch_secs, parse_date, random_token_hex, validate_job_timeout, write_atomic,
};

/// Validity window of a timelapse download token in seconds.
pub const TIMELAPSE_TOKEN_TTL_SECS: u64 = 3600;
const MAX_TIMELAPSE_FRAMES: usize = 20_000;
const MAX_TIMELAPSE_INPUT_BYTES: u64 = 1024 * 1024 * 1024;
const ORPHAN_CACHE_AGE_SECS: u64 = 7200;
const TEMP_FILE_AGE_SECS: u64 = 3600;
const TOKEN_MIN_LEN: usize = 8;
const TOKEN_MAX_LEN: usize = 64;

/// Request parameters for [`MediaManager::build_timelapse`].
#[derive(Debug, Clone)]
pub struct TimelapseRequest {
    /// Owning camera id.
    pub camera_id: u64,
    /// Optional `YYYY-MM-DD` media date filter (hub timezone).
    pub date: Option<String>,
    /// Optional inclusive lower mtime bound (Unix epoch seconds).
    pub start_mtime: Option<u64>,
    /// Optional inclusive upper mtime bound (Unix epoch seconds).
    pub end_mtime: Option<u64>,
    /// Minimum spacing between selected frames in seconds.
    pub interval_seconds: u32,
    /// Output frames per second (1..=60).
    pub fps: u32,
    /// Job wall-clock timeout (1..=3600 seconds).
    pub timeout: Duration,
}

/// Result of a successful timelapse build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelapseResult {
    /// Opaque URL-safe download token.
    pub token: String,
    /// Download filename (`timelapse-<date>.mp4`).
    pub name: String,
    /// Path of the generated MP4 under the cache directory.
    pub path: PathBuf,
    /// File size in bytes.
    pub size_bytes: u64,
}

/// In-memory timelapse token entry returned by [`MediaManager::resolve_timelapse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelapseEntry {
    /// Opaque token.
    pub token: String,
    /// Owning camera id (for admin-only authorization checks).
    pub camera_id: u64,
    /// Download filename.
    pub name: String,
    /// Generated MP4 file path.
    pub path: PathBuf,
    /// File size in bytes.
    pub size_bytes: u64,
    /// Creation time (Unix epoch seconds).
    pub created_at: u64,
    /// Expiry time (Unix epoch seconds).
    pub expires_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ManifestEntry {
    token: String,
    camera_id: u64,
    name: String,
    file_name: String,
    size_bytes: u64,
    created_at: u64,
    expires_at: u64,
}

/// Shared in-memory token map and manifest writer for timelapse cache files.
#[derive(Debug)]
pub(crate) struct TimelapseStore {
    entries: Mutex<HashMap<String, TimelapseEntry>>,
    cache_dir: PathBuf,
    manifest_path: PathBuf,
}

impl TimelapseStore {
    pub(crate) fn new(cache_dir: &Path) -> Self {
        let timelapse_dir = cache_dir.join("timelapse");
        let manifest_path = timelapse_dir.join("manifest.json");
        Self {
            entries: Mutex::new(HashMap::new()),
            cache_dir: timelapse_dir,
            manifest_path,
        }
    }

    fn persist(&self) -> Result<(), MediaError> {
        let manifest: HashMap<String, ManifestEntry> = {
            let entries = lock_mutex(&self.entries)?;
            entries
                .iter()
                .map(|(token, entry)| {
                    let file_name = entry
                        .path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("")
                        .to_owned();
                    (
                        token.clone(),
                        ManifestEntry {
                            token: entry.token.clone(),
                            camera_id: entry.camera_id,
                            name: entry.name.clone(),
                            file_name,
                            size_bytes: entry.size_bytes,
                            created_at: entry.created_at,
                            expires_at: entry.expires_at,
                        },
                    )
                })
                .collect()
        };
        ensure_dir(&self.cache_dir)?;
        let payload = serde_json::to_vec_pretty(&manifest)?;
        write_atomic(&self.manifest_path, &payload)
    }

    fn cleanup(&self, now: u64) -> Result<(), MediaError> {
        let mut referenced = HashSet::new();
        {
            let mut entries = lock_mutex(&self.entries)?;
            let expired: Vec<String> = entries
                .iter()
                .filter(|(_, entry)| now >= entry.expires_at)
                .map(|(token, _)| token.clone())
                .collect();
            for token in expired {
                if let Some(entry) = entries.remove(&token) {
                    let _ = fs::remove_file(&entry.path);
                }
            }
            for entry in entries.values() {
                referenced.insert(entry.path.clone());
            }
        }
        if let Ok(dir_entries) = fs::read_dir(&self.cache_dir) {
            for dir_entry in dir_entries.flatten() {
                let name = dir_entry.file_name().to_string_lossy().into_owned();
                if name == "manifest.json" {
                    continue;
                }
                let path = dir_entry.path();
                let Ok(metadata) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if !metadata.file_type().is_file() {
                    continue;
                }
                let mtime = metadata.modified().map(metadata_epoch_secs).unwrap_or(0);
                let expired_temp =
                    is_temp_name(&name) && mtime.saturating_add(TEMP_FILE_AGE_SECS) < now;
                let orphan = !referenced.contains(&path)
                    && mtime.saturating_add(ORPHAN_CACHE_AGE_SECS) < now;
                if expired_temp || orphan {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        self.persist()
    }
}

impl MediaManager {
    /// Builds an H.264 MP4 timelapse from selected pictures and registers a token.
    pub async fn build_timelapse(
        &self,
        request: &TimelapseRequest,
    ) -> Result<TimelapseResult, MediaError> {
        validate_timelapse_request(request)?;
        let deadline = Instant::now()
            .checked_add(request.timeout)
            .ok_or_else(|| MediaError::invalid("timeout is out of range"))?;
        let _ = self.timelapse.cleanup(now_epoch_secs());
        let frames = self.collect_timelapse_frames(request, deadline)?;
        let output = self.render_timelapse(&frames, request, deadline).await?;
        let name = timelapse_filename(request);
        let token = random_token_hex(16);
        let final_dir = self.paths.cache_dir.join("timelapse");
        let final_path = final_dir.join(format!("{token}.mp4"));
        finalize_temp(&output, &final_path)?;
        let size_bytes = fs::metadata(&final_path)?.len();
        let now = now_epoch_secs();
        let entry = TimelapseEntry {
            token: token.clone(),
            camera_id: request.camera_id,
            name: name.clone(),
            path: final_path.clone(),
            size_bytes,
            created_at: now,
            expires_at: now.saturating_add(TIMELAPSE_TOKEN_TTL_SECS),
        };
        if let Ok(mut entries) = lock_mutex(&self.timelapse.entries) {
            entries.insert(token.clone(), entry);
        }
        if let Err(error) = self.timelapse.persist() {
            tracing::warn!(error = %error, "failed to persist timelapse manifest");
        }
        Ok(TimelapseResult {
            token,
            name,
            path: final_path,
            size_bytes,
        })
    }

    /// Resolves a timelapse token to its generated file, expiring tokens after one hour.
    pub fn resolve_timelapse(&self, token: &str) -> Result<TimelapseEntry, MediaError> {
        if !valid_token_shape(token) {
            return Err(MediaError::NotFound("timelapse token".to_owned()));
        }
        let mut entries = lock_mutex(&self.timelapse.entries)?;
        let Some(entry) = entries.get(token).cloned() else {
            return Err(MediaError::NotFound("timelapse token".to_owned()));
        };
        let now = now_epoch_secs();
        if now >= entry.expires_at || !entry.path.is_file() {
            entries.remove(token);
            let _ = fs::remove_file(&entry.path);
            drop(entries);
            let _ = self.timelapse.persist();
            return Err(MediaError::NotFound("timelapse token".to_owned()));
        }
        Ok(entry)
    }

    fn collect_timelapse_frames(
        &self,
        request: &TimelapseRequest,
        deadline: Instant,
    ) -> Result<Vec<u8>, MediaError> {
        let timezone = self.timezone()?;
        if let Some(date) = &request.date {
            parse_date(date)?;
        }
        let scan = self.paths.scan_camera_kind(
            request.camera_id,
            MediaKind::Pictures,
            PICTURE_EXTENSIONS,
        )?;
        let selected = select_interval_files(scan.files, request, timezone);
        load_timelapse_frames(&selected, deadline)
    }

    async fn render_timelapse(
        &self,
        frames: &[u8],
        request: &TimelapseRequest,
        deadline: Instant,
    ) -> Result<PathBuf, MediaError> {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|duration| !duration.is_zero())
            .ok_or(MediaError::Timeout { job: "timelapse" })?;
        let _permit = self
            .limiter
            .acquire(remaining)
            .await
            .map_err(|_| MediaError::Timeout { job: "timelapse" })?;
        let timelapse_dir = self.paths.cache_dir.join("timelapse");
        ensure_dir(&timelapse_dir)?;
        let output_path = timelapse_dir.join(format!(".tmp-{}.mp4", random_token_hex(8)));
        let args = build_timelapse_args(request.fps, &output_path);
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|duration| !duration.is_zero())
            .ok_or(MediaError::Timeout { job: "timelapse" })?;
        let result = run_ffmpeg(
            &self.ffmpeg,
            &args,
            remaining,
            "timelapse",
            Some(frames.to_vec()),
        )
        .await;
        if let Err(error) = result {
            let _ = fs::remove_file(&output_path);
            return Err(error);
        }
        match fs::metadata(&output_path) {
            Ok(metadata) if metadata.len() > 0 => Ok(output_path),
            _ => {
                let _ = fs::remove_file(&output_path);
                Err(MediaError::ffmpeg(
                    None,
                    "ffmpeg produced an empty timelapse",
                ))
            }
        }
    }
}

fn select_interval_files(
    files: Vec<crate::paths::ScannedFile>,
    request: &TimelapseRequest,
    timezone: chrono_tz::Tz,
) -> Vec<crate::paths::ScannedFile> {
    let mut matching: Vec<_> = files
        .into_iter()
        .filter(|file| {
            request.start_mtime.is_none_or(|start| file.mtime >= start)
                && request.end_mtime.is_none_or(|end| file.mtime <= end)
                && request
                    .date
                    .as_ref()
                    .is_none_or(|date| date_in_timezone(timezone, file.mtime) == *date)
        })
        .collect();
    matching.sort_by(|left, right| {
        left.mtime
            .cmp(&right.mtime)
            .then_with(|| left.rel.cmp(&right.rel))
    });
    let interval = u64::from(request.interval_seconds);
    let mut selected = Vec::new();
    let mut last_mtime: Option<u64> = None;
    for file in matching {
        if last_mtime.is_some_and(|last| file.mtime < last.saturating_add(interval)) {
            continue;
        }
        last_mtime = Some(file.mtime);
        selected.push(file);
    }
    selected
}

fn load_timelapse_frames(
    files: &[crate::paths::ScannedFile],
    deadline: Instant,
) -> Result<Vec<u8>, MediaError> {
    if files.len() > MAX_TIMELAPSE_FRAMES {
        return Err(MediaError::invalid(format!(
            "timelapse selection exceeds {MAX_TIMELAPSE_FRAMES} frames"
        )));
    }
    let mut concat = Vec::new();
    let mut total_bytes = 0_u64;
    for file in files {
        if Instant::now() >= deadline {
            return Err(MediaError::Timeout { job: "timelapse" });
        }
        let bytes = fs::read(&file.abs)?;
        validate_jpeg(&bytes)?;
        total_bytes = total_bytes
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| MediaError::invalid("timelapse input is too large"))?;
        if total_bytes > MAX_TIMELAPSE_INPUT_BYTES {
            return Err(MediaError::invalid(
                "timelapse input exceeds the maximum size",
            ));
        }
        concat.extend_from_slice(&bytes);
    }
    if files.is_empty() {
        return Err(MediaError::invalid("no pictures match the timelapse range"));
    }
    Ok(concat)
}

fn validate_timelapse_request(request: &TimelapseRequest) -> Result<(), MediaError> {
    if request.camera_id == 0 {
        return Err(MediaError::invalid("camera_id must be positive"));
    }
    if !(1..=86_400).contains(&request.interval_seconds) {
        return Err(MediaError::invalid(
            "interval_seconds must be between 1 and 86400",
        ));
    }
    if !(1..=60).contains(&request.fps) {
        return Err(MediaError::invalid("fps must be between 1 and 60"));
    }
    validate_job_timeout(request.timeout)?;
    if let Some(date) = &request.date {
        parse_date(date)?;
    }
    if let (Some(start), Some(end)) = (request.start_mtime, request.end_mtime)
        && start > end
    {
        return Err(MediaError::invalid(
            "start filter must not be after end filter",
        ));
    }
    if request.date.is_none() && request.start_mtime.is_none() && request.end_mtime.is_none() {
        return Err(MediaError::invalid(
            "timelapse requires a date or start/end range",
        ));
    }
    Ok(())
}

fn timelapse_filename(request: &TimelapseRequest) -> String {
    match &request.date {
        Some(date) => format!("timelapse-{date}.mp4"),
        None => format!("timelapse-{}.mp4", request.camera_id),
    }
}

fn valid_token_shape(token: &str) -> bool {
    (TOKEN_MIN_LEN..=TOKEN_MAX_LEN).contains(&token.len())
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}
