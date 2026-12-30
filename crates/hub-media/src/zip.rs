//! Bounded zip archive creation for grouped media downloads.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hub_core::{MediaKind, parse_media_rel_path};
use tokio::sync::OwnedSemaphorePermit;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::error::MediaError;
use crate::manager::MediaManager;
use crate::paths::{MOVIE_EXTENSIONS, PICTURE_EXTENSIONS};
use crate::util::{
    date_in_timezone, ensure_dir, finalize_temp, parse_date, random_token_hex, temp_sibling,
    validate_job_timeout,
};

/// Maximum number of files included in one zip archive.
pub const MAX_ZIP_FILES: usize = 10_000;
/// Maximum total uncompressed input size included in one zip archive.
pub const MAX_ZIP_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const COPY_CHUNK_BYTES: usize = 64 * 1024;

/// Result of creating a grouped zip archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipResult {
    /// Path of the finished zip file under the cache directory.
    pub path: PathBuf,
    /// HTTP download filename (`camera-<id>-<kind>-<date|all>.zip`).
    pub filename: String,
    /// Zip file size in bytes.
    pub size_bytes: u64,
    /// Number of files archived (may be zero).
    pub file_count: usize,
}

/// Finished zip archive plus the media job permit held until the download ends.
#[derive(Debug)]
pub struct ZipDownload {
    result: ZipResult,
    _permit: OwnedSemaphorePermit,
}

impl Deref for ZipDownload {
    type Target = ZipResult;

    fn deref(&self) -> &Self::Target {
        &self.result
    }
}

struct ZipEntry {
    relative: String,
    absolute: PathBuf,
}

impl MediaManager {
    /// Builds a zip archive for one camera/kind (and optional date) under a timeout.
    ///
    /// The returned [`ZipDownload`] holds the media job permit until it is dropped.
    pub async fn zip_group(
        &self,
        camera_id: u64,
        kind: MediaKind,
        date: Option<&str>,
        timeout: Duration,
    ) -> Result<ZipDownload, MediaError> {
        if camera_id == 0 {
            return Err(MediaError::invalid("camera_id must be positive"));
        }
        validate_job_timeout(timeout)?;
        if let Some(date) = date {
            parse_date(date)?;
        }
        let permit = self.limiter.try_acquire_now()?;
        let entries = self.collect_zip_entries(camera_id, kind, date)?;
        let filename = format!("camera-{camera_id}-{kind}-{}.zip", date.unwrap_or("all"));
        let zip_dir = self.paths.cache_dir.join("zip");
        ensure_dir(&zip_dir)?;
        let final_path = zip_dir.join(format!("{}.zip", random_token_hex(12)));
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| MediaError::invalid("timeout is out of range"))?;
        let prefix = format!("{camera_id}/{kind}/");
        let output = final_path.clone();
        let download_name = filename.clone();
        let handle = tokio::task::spawn_blocking(move || {
            write_zip(&entries, &prefix, &output, &download_name, deadline)
        });
        let joined = tokio::time::timeout(timeout, handle)
            .await
            .map_err(|_| MediaError::Timeout { job: "zip" })?;
        let result =
            joined.map_err(|error| MediaError::Zip(format!("zip task failed: {error}")))??;
        Ok(ZipDownload {
            result,
            _permit: permit,
        })
    }

    fn collect_zip_entries(
        &self,
        camera_id: u64,
        kind: MediaKind,
        date: Option<&str>,
    ) -> Result<Vec<ZipEntry>, MediaError> {
        let timezone = self.timezone()?;
        let extensions = match kind {
            MediaKind::Pictures => PICTURE_EXTENSIONS,
            MediaKind::Movies => MOVIE_EXTENSIONS,
        };
        let scan = self.paths.scan_camera_kind(camera_id, kind, extensions)?;
        let mut entries = Vec::new();
        let mut total_bytes = 0_u64;
        for file in scan.files {
            if let Some(date) = date
                && date_in_timezone(timezone, file.mtime) != date
            {
                continue;
            }
            if entries.len() >= MAX_ZIP_FILES {
                return Err(MediaError::invalid(format!(
                    "zip selection exceeds {MAX_ZIP_FILES} files"
                )));
            }
            total_bytes = total_bytes
                .checked_add(file.size_bytes)
                .ok_or_else(|| MediaError::invalid("zip selection is too large"))?;
            if total_bytes > MAX_ZIP_BYTES {
                return Err(MediaError::invalid(
                    "zip selection exceeds the maximum archive input size",
                ));
            }
            let _ = parse_media_rel_path(&file.rel)?;
            entries.push(ZipEntry {
                relative: file.rel,
                absolute: file.abs,
            });
        }
        entries.sort_by(|left, right| left.relative.cmp(&right.relative));
        Ok(entries)
    }
}

fn write_zip(
    entries: &[ZipEntry],
    prefix: &str,
    final_path: &Path,
    filename: &str,
    deadline: Instant,
) -> Result<ZipResult, MediaError> {
    let temp_path = temp_sibling(final_path);
    let result = write_zip_temp(entries, prefix, &temp_path, deadline);
    match result {
        Ok(size_bytes) => {
            let count = entries.len();
            if let Err(error) = finalize_temp(&temp_path, final_path) {
                let _ = std::fs::remove_file(&temp_path);
                return Err(error);
            }
            Ok(ZipResult {
                path: final_path.to_path_buf(),
                filename: filename.to_owned(),
                size_bytes,
                file_count: count,
            })
        }
        Err(error) => {
            let _ = std::fs::remove_file(&temp_path);
            Err(error)
        }
    }
}

fn write_zip_temp(
    entries: &[ZipEntry],
    prefix: &str,
    temp_path: &Path,
    deadline: Instant,
) -> Result<u64, MediaError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o640);
    }
    let file = options.open(temp_path)?;
    let mut writer = ZipWriter::new(file);
    for entry in entries {
        check_deadline(deadline)?;
        let name = entry
            .relative
            .strip_prefix(prefix)
            .ok_or_else(|| MediaError::invalid("zip entry is outside the camera/kind prefix"))?;
        let method = compression_method(name);
        let file_options = SimpleFileOptions::default()
            .compression_method(method)
            .unix_permissions(0o640);
        writer.start_file(name, file_options)?;
        copy_bounded(&entry.absolute, &mut writer, deadline)?;
    }
    check_deadline(deadline)?;
    let file = writer.finish()?;
    file.sync_all()?;
    let size_bytes = file.metadata()?.len();
    drop(file);
    Ok(size_bytes)
}

fn copy_bounded(
    source_path: &Path,
    writer: &mut ZipWriter<File>,
    deadline: Instant,
) -> Result<(), MediaError> {
    let mut source = File::open(source_path)?;
    let mut buffer = vec![0_u8; COPY_CHUNK_BYTES];
    loop {
        let read = source.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        check_deadline(deadline)?;
        writer.write_all(&buffer[..read])?;
    }
}

fn check_deadline(deadline: Instant) -> Result<(), MediaError> {
    if Instant::now() >= deadline {
        return Err(MediaError::Timeout { job: "zip" });
    }
    Ok(())
}

fn compression_method(file_name: &str) -> CompressionMethod {
    let extension = Path::new(file_name)
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("jpg" | "jpeg" | "png" | "mp4" | "mkv" | "mov" | "webm" | "zip") => {
            CompressionMethod::Stored
        }
        _ => CompressionMethod::Deflated,
    }
}
