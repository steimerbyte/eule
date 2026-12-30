//! Single byte range parsing and file reading for media playback/download.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::error::{MediaError, RangeError};
use crate::manager::MediaManager;

/// Inclusive byte range `start..=end` within a resource of `total` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    /// First byte offset (inclusive).
    pub start: u64,
    /// Last byte offset (inclusive).
    pub end: u64,
    /// Total resource size in bytes.
    pub total: u64,
}

impl ByteRange {
    /// Number of bytes covered by the range.
    pub fn len(&self) -> u64 {
        if self.end < self.start {
            0
        } else {
            self.end - self.start + 1
        }
    }

    /// Returns true when the range covers no bytes.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Formats the `Content-Range` header value for a `206 Partial Content` response.
    pub fn content_range(&self) -> String {
        format!("bytes {}-{}/{}", self.start, self.end, self.total)
    }
}

/// Parses a single `Range: bytes=...` header against a resource of `file_size` bytes.
///
/// Supports `bytes=start-end`, `bytes=start-` and `bytes=-suffix`. Multi-range,
/// malformed and out-of-bounds requests return [`RangeError::Unsatisfiable`]
/// so callers can answer with `416` and `Content-Range: bytes */<size>`.
pub fn range_info(file_size: u64, range_header: &str) -> Result<ByteRange, RangeError> {
    let unsatisfiable = RangeError::Unsatisfiable { size: file_size };
    if file_size == 0 {
        return Err(unsatisfiable);
    }
    let trimmed = range_header.trim();
    let Some((unit, spec)) = trimmed.split_once('=') else {
        return Err(unsatisfiable);
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return Err(unsatisfiable);
    }
    let spec = spec.trim();
    if spec.contains(',') {
        return Err(unsatisfiable);
    }
    let Some((start_text, end_text)) = spec.split_once('-') else {
        return Err(unsatisfiable);
    };
    let (start, end) =
        parse_bounds(file_size, start_text.trim(), end_text.trim()).ok_or(unsatisfiable)?;
    if start > end || end >= file_size {
        return Err(unsatisfiable);
    }
    Ok(ByteRange {
        start,
        end,
        total: file_size,
    })
}

fn parse_bounds(file_size: u64, start_text: &str, end_text: &str) -> Option<(u64, u64)> {
    if start_text.is_empty() {
        let suffix = parse_u64(end_text)?;
        if suffix == 0 {
            return None;
        }
        if suffix >= file_size {
            return Some((0, file_size - 1));
        }
        return Some((file_size - suffix, file_size - 1));
    }
    let start = parse_u64(start_text)?;
    if start >= file_size {
        return None;
    }
    if end_text.is_empty() {
        return Some((start, file_size - 1));
    }
    let end = parse_u64(end_text)?;
    if end < start {
        return None;
    }
    Some((start, end.min(file_size - 1)))
}

fn parse_u64(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<u64>().ok()
}

/// Reads exactly the bytes described by `range` from `path`.
pub fn read_range(path: &Path, range: ByteRange) -> Result<Vec<u8>, MediaError> {
    let length = usize::try_from(range.len())
        .map_err(|_| MediaError::invalid("byte range is too large to buffer"))?;
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(range.start))?;
    let mut buffer = vec![0_u8; length];
    file.read_exact(&mut buffer)?;
    Ok(buffer)
}

/// Returns the HTTP content type for a media file extension.
pub fn content_type_for_path(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("mp4") => "video/mp4",
        Some("mkv") => "video/x-matroska",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}

impl MediaManager {
    /// Resolves a media path and parses its `Range` header against the file size.
    pub fn resolve_range(
        &self,
        relative: &str,
        range_header: &str,
    ) -> Result<(std::path::PathBuf, ByteRange), MediaError> {
        let path = self.resolve_media_path(relative)?;
        let file_size = std::fs::metadata(&path)?.len();
        let range = range_info(file_size, range_header).map_err(|error| match error {
            RangeError::Unsatisfiable { size } => MediaError::RangeNotSatisfiable { size },
        })?;
        Ok((path, range))
    }

    /// Resolves, parses and reads a requested byte range into memory.
    pub fn read_media_range(
        &self,
        relative: &str,
        range_header: &str,
    ) -> Result<(ByteRange, Vec<u8>), MediaError> {
        let (path, range) = self.resolve_range(relative, range_header)?;
        let bytes = read_range(&path, range)?;
        Ok((range, bytes))
    }
}
