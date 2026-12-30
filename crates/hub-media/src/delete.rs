//! Single-file and grouped media deletion with empty-directory cleanup.

use std::fs;
use std::path::Path;

use hub_core::{MediaKind, parse_media_rel_path};

use crate::error::MediaError;
use crate::manager::MediaManager;
use crate::paths::{MOVIE_EXTENSIONS, PICTURE_EXTENSIONS};
use crate::util::{date_in_timezone, parse_date, remove_empty_ancestors};

/// Maximum number of explicit paths accepted in one delete request.
pub const MAX_DELETE_PATHS: usize = 1000;

impl MediaManager {
    /// Deletes a single canonical media file; returns `false` when it does not exist.
    pub fn delete_file(&self, relative: &str) -> Result<bool, MediaError> {
        let normalized = parse_media_rel_path(relative)?.normalized;
        let path = match self.paths.resolve_existing(&normalized) {
            Ok(path) => path,
            Err(MediaError::NotFound(_)) => return Ok(false),
            Err(error) => return Err(error),
        };
        fs::remove_file(&path)?;
        if let Some(parent) = path.parent() {
            remove_empty_ancestors(&self.paths.media_root, parent)?;
        }
        Ok(true)
    }

    /// Deletes a group of media for a camera.
    ///
    /// When `paths` is `Some`, every path must parse as canonical media for
    /// `camera_id` (validated before any deletion); missing files are ignored.
    /// Otherwise all files of `kind` (optionally filtered by `date`) are deleted.
    pub fn delete_group(
        &self,
        camera_id: u64,
        kind: MediaKind,
        date: Option<&str>,
        paths: Option<&[String]>,
    ) -> Result<u64, MediaError> {
        if camera_id == 0 {
            return Err(MediaError::invalid("camera_id must be positive"));
        }
        match paths {
            Some(paths) => self.delete_paths(camera_id, paths),
            None => {
                if let Some(date) = date {
                    parse_date(date)?;
                }
                self.delete_scanned_group(camera_id, kind, date)
            }
        }
    }

    fn delete_paths(&self, camera_id: u64, paths: &[String]) -> Result<u64, MediaError> {
        if paths.is_empty() || paths.len() > MAX_DELETE_PATHS {
            return Err(MediaError::invalid(format!(
                "paths must contain between 1 and {MAX_DELETE_PATHS} entries"
            )));
        }
        let mut resolved = Vec::with_capacity(paths.len());
        for raw in paths {
            let parts = parse_media_rel_path(raw)?;
            if parts.camera_id != camera_id {
                return Err(MediaError::invalid(format!(
                    "path '{}' does not belong to camera {camera_id}",
                    parts.normalized
                )));
            }
            match self.paths.resolve_existing(&parts.normalized) {
                Ok(path) => resolved.push(path),
                Err(MediaError::NotFound(_)) => {}
                Err(error) => return Err(error),
            }
        }
        let mut deleted = 0_u64;
        for path in resolved {
            if remove_regular_file(&path)? {
                deleted = deleted.saturating_add(1);
                if let Some(parent) = path.parent() {
                    remove_empty_ancestors(&self.paths.media_root, parent)?;
                }
            }
        }
        Ok(deleted)
    }

    fn delete_scanned_group(
        &self,
        camera_id: u64,
        kind: MediaKind,
        date: Option<&str>,
    ) -> Result<u64, MediaError> {
        let timezone = self.timezone()?;
        let extensions = match kind {
            MediaKind::Pictures => PICTURE_EXTENSIONS,
            MediaKind::Movies => MOVIE_EXTENSIONS,
        };
        let scan = self.paths.scan_camera_kind(camera_id, kind, extensions)?;
        let mut deleted = 0_u64;
        for file in scan.files {
            if let Some(date) = date
                && date_in_timezone(timezone, file.mtime) != date
            {
                continue;
            }
            match self.paths.resolve_existing(&file.rel) {
                Ok(path) => {
                    if remove_regular_file(&path)? {
                        deleted = deleted.saturating_add(1);
                        if let Some(parent) = path.parent() {
                            remove_empty_ancestors(&self.paths.media_root, parent)?;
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
            let _ = remove_empty_ancestors(&self.paths.media_root, &kind_dir);
        }
        Ok(deleted)
    }
}

fn remove_regular_file(path: &Path) -> Result<bool, MediaError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => {
            fs::remove_file(path)?;
            Ok(true)
        }
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(MediaError::SymlinkRejected(path.display().to_string()))
        }
        Ok(_) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}
