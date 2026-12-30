//! Canonical media root layout, safe path resolution and bounded scanning.

use std::fs;
use std::path::{Path, PathBuf};

use hub_core::{MediaKind, parse_media_rel_path};

use crate::error::MediaError;
use crate::template::collision_candidate;
use crate::util::{ensure_dir, is_temp_name, metadata_epoch_secs};

/// Maximum number of directory entries visited by one bounded scan.
pub(crate) const MAX_SCAN_ENTRIES: usize = 100_000;
const MAX_SCAN_DEPTH: usize = 16;
const MAX_COLLISION_ATTEMPTS: u32 = 10_000;

/// Supported file extensions per media kind (lowercase, without dot).
pub(crate) const PICTURE_EXTENSIONS: &[&str] = &["jpg", "jpeg"];
/// Supported movie container extensions.
pub(crate) const MOVIE_EXTENSIONS: &[&str] = &["mp4", "mkv", "mov", "webm"];

/// One regular media file discovered by a bounded scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScannedFile {
    /// Path relative to `media_root`, using `/` separators.
    pub rel: String,
    /// Absolute path on disk (no symlinks followed).
    pub abs: PathBuf,
    /// File size in bytes.
    pub size_bytes: u64,
    /// Modification time as Unix epoch seconds.
    pub mtime: u64,
}

/// Result of a bounded directory scan.
#[derive(Debug, Clone, Default)]
pub(crate) struct ScanOutcome {
    /// Regular media files found.
    pub files: Vec<ScannedFile>,
    /// True when a safety bound stopped the scan before visiting everything.
    pub truncated: bool,
}

/// Canonical directories owned by a [`crate::MediaManager`].
#[derive(Debug, Clone)]
pub(crate) struct MediaPaths {
    /// Canonical media root directory.
    pub media_root: PathBuf,
    /// Canonical data directory (`cache/` and `logs/` live below it).
    pub data_dir: PathBuf,
    /// Thumbnail, zip and timelapse cache directory.
    pub cache_dir: PathBuf,
    /// ffmpeg log directory.
    pub log_dir: PathBuf,
}

impl MediaPaths {
    /// Creates and canonicalizes the media root and data directory.
    pub(crate) fn new(media_root: &Path, data_dir: &Path) -> Result<Self, MediaError> {
        ensure_dir(media_root)?;
        ensure_dir(data_dir)?;
        let media_root = fs::canonicalize(media_root)?;
        let data_dir = fs::canonicalize(data_dir)?;
        Ok(Self {
            cache_dir: data_dir.join("cache"),
            log_dir: data_dir.join("logs"),
            media_root,
            data_dir,
        })
    }

    /// Resolves a canonical relative media path to an existing regular file.
    pub(crate) fn resolve_existing(&self, relative: &str) -> Result<PathBuf, MediaError> {
        parse_media_rel_path(relative)?;
        let mut current = self.media_root.clone();
        let mut missing = false;
        for segment in relative.split('/') {
            current.push(segment);
            match fs::symlink_metadata(&current) {
                Ok(metadata) => {
                    if metadata.file_type().is_symlink() {
                        return Err(MediaError::SymlinkRejected(relative.to_owned()));
                    }
                    if missing {
                        return Err(MediaError::PathEscape);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    missing = true;
                }
                Err(error) => return Err(error.into()),
            }
        }
        if missing {
            return Err(MediaError::NotFound(relative.to_owned()));
        }
        let metadata = fs::symlink_metadata(&current)?;
        if !metadata.file_type().is_file() {
            return Err(MediaError::NotFound(relative.to_owned()));
        }
        let canonical = fs::canonicalize(&current)?;
        if !canonical.starts_with(&self.media_root) {
            return Err(MediaError::PathEscape);
        }
        Ok(canonical)
    }

    /// Resolves a canonical relative path for writing, creating safe parent directories.
    pub(crate) fn resolve_writable(&self, relative: &str) -> Result<PathBuf, MediaError> {
        parse_media_rel_path(relative)?;
        let segments: Vec<&str> = relative.split('/').collect();
        let mut current = self.media_root.clone();
        for (index, segment) in segments.iter().enumerate() {
            current.push(segment);
            let is_last = index + 1 == segments.len();
            match fs::symlink_metadata(&current) {
                Ok(metadata) => {
                    if metadata.file_type().is_symlink() {
                        return Err(MediaError::SymlinkRejected(relative.to_owned()));
                    }
                    if !is_last && !metadata.is_dir() {
                        return Err(MediaError::invalid(format!(
                            "media path component '{segment}' is not a directory"
                        )));
                    }
                    if is_last && metadata.is_dir() {
                        return Err(MediaError::invalid(
                            "media path must refer to a file, not a directory",
                        ));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    if !is_last {
                        ensure_dir(&current)?;
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(current)
    }

    /// Returns the first collision-free relative path (`-2`, `-3`, ... suffixes).
    pub(crate) fn next_unique_rel(&self, relative: &str) -> Result<String, MediaError> {
        for attempt in 1..=MAX_COLLISION_ATTEMPTS {
            let candidate = collision_candidate(relative, attempt);
            match fs::symlink_metadata(self.media_root.join(&candidate)) {
                Ok(metadata) => {
                    if metadata.file_type().is_symlink() {
                        return Err(MediaError::SymlinkRejected(candidate));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(candidate);
                }
                Err(error) => return Err(error.into()),
            }
        }
        Err(MediaError::invalid(format!(
            "too many media files collide with '{relative}'"
        )))
    }

    /// Joins a validated relative path below the media root.
    pub(crate) fn absolute(&self, relative: &str) -> PathBuf {
        self.media_root.join(relative)
    }

    /// Performs a bounded, symlink-safe scan of `<media_root>/<camera_id>/<kind>`.
    pub(crate) fn scan_camera_kind(
        &self,
        camera_id: u64,
        kind: MediaKind,
        extensions: &[&str],
    ) -> Result<ScanOutcome, MediaError> {
        if camera_id == 0 {
            return Err(MediaError::invalid("camera_id must be positive"));
        }
        let Some(base) = self.scan_base_dir(camera_id, kind)? else {
            return Ok(ScanOutcome::default());
        };
        let prefix = format!("{camera_id}/{kind}");
        let mut outcome = ScanOutcome::default();
        let mut visited = 0_usize;
        let mut stack = vec![(base, prefix, 0_usize)];
        while let Some((directory, rel_dir, depth)) = stack.pop() {
            let keep_going = scan_one_dir(
                &directory,
                &rel_dir,
                depth,
                extensions,
                &mut stack,
                &mut outcome,
                &mut visited,
            )?;
            if !keep_going {
                return Ok(outcome);
            }
        }
        Ok(outcome)
    }

    fn scan_base_dir(
        &self,
        camera_id: u64,
        kind: MediaKind,
    ) -> Result<Option<PathBuf>, MediaError> {
        let camera_dir = self.media_root.join(format!("{camera_id}"));
        match fs::symlink_metadata(&camera_dir) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(MediaError::SymlinkRejected(format!("{camera_id}")));
            }
            Ok(metadata) if !metadata.is_dir() => return Ok(None),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let base = camera_dir.join(kind.as_str());
        match fs::symlink_metadata(&base) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                Err(MediaError::SymlinkRejected(format!("{camera_id}/{kind}")))
            }
            Ok(metadata) if metadata.is_dir() => Ok(Some(base)),
            Ok(_) => Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

fn scan_one_dir(
    directory: &Path,
    rel_dir: &str,
    depth: usize,
    extensions: &[&str],
    stack: &mut Vec<(PathBuf, String, usize)>,
    outcome: &mut ScanOutcome,
    visited: &mut usize,
) -> Result<bool, MediaError> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        *visited = visited.saturating_add(1);
        if *visited > MAX_SCAN_ENTRIES {
            outcome.truncated = true;
            tracing::warn!(
                limit = MAX_SCAN_ENTRIES,
                "media scan truncated at entry limit"
            );
            return Ok(false);
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if is_temp_name(&name) {
            continue;
        }
        let path = entry.path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        let child_rel = format!("{rel_dir}/{name}");
        if metadata.is_dir() {
            if depth < MAX_SCAN_DEPTH {
                stack.push((path, child_rel, depth + 1));
            }
            continue;
        }
        if !metadata.file_type().is_file() || !extension_allowed(&name, extensions) {
            continue;
        }
        let mtime = metadata.modified().map(metadata_epoch_secs).unwrap_or(0);
        outcome.files.push(ScannedFile {
            rel: child_rel,
            abs: path,
            size_bytes: metadata.len(),
            mtime,
        });
    }
    Ok(true)
}

pub(crate) fn extension_allowed(file_name: &str, extensions: &[&str]) -> bool {
    let Some(extension) = Path::new(file_name)
        .extension()
        .and_then(|ext| ext.to_str())
    else {
        return false;
    };
    let lower = extension.to_ascii_lowercase();
    extensions.contains(&lower.as_str())
}
