//! [`MediaItem`] construction, API URLs and lightweight MP4 duration parsing.

use std::fs::{File, metadata};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use chrono_tz::Tz;
use hub_core::{API_PREFIX, MediaItem, MediaKind};

use crate::error::MediaError;
use crate::manager::MediaManager;
use crate::util::{date_in_timezone, encode_query_value, metadata_epoch_secs};

const MAX_MOOV_BYTES: u64 = 16 * 1024 * 1024;

/// Builds the relative API URL of the media file endpoint for `relative`.
pub fn media_file_url(relative: &str) -> String {
    format!(
        "{API_PREFIX}/media/file?path={}",
        encode_query_value(relative)
    )
}

/// Builds the relative API URL of the thumbnail endpoint for `relative`.
pub fn media_thumbnail_url(relative: &str) -> String {
    format!(
        "{API_PREFIX}/media/thumbnail?path={}",
        encode_query_value(relative)
    )
}

/// Constructs a [`MediaItem`] from scanned or persisted metadata.
pub(crate) fn build_media_item(
    timezone: Tz,
    relative: &str,
    kind: MediaKind,
    size_bytes: u64,
    mtime: u64,
    duration_seconds: Option<f64>,
) -> MediaItem {
    let name = relative.rsplit('/').next().unwrap_or(relative).to_owned();
    MediaItem {
        path: relative.to_owned(),
        name,
        kind,
        size_bytes,
        mtime,
        date: date_in_timezone(timezone, mtime),
        duration_seconds: match kind {
            MediaKind::Pictures => None,
            MediaKind::Movies => duration_seconds,
        },
        thumbnail_url: media_thumbnail_url(relative),
        url: media_file_url(relative),
    }
}

impl MediaManager {
    /// Builds a [`MediaItem`] for an existing file under `media_root`.
    pub(crate) fn media_item_for(
        &self,
        relative: &str,
        kind: MediaKind,
        absolute_path: &Path,
    ) -> Result<MediaItem, MediaError> {
        let metadata = metadata(absolute_path)?;
        let mtime = metadata.modified().map(metadata_epoch_secs).unwrap_or(0);
        let duration = match kind {
            MediaKind::Pictures => None,
            MediaKind::Movies => mp4_duration_seconds(absolute_path),
        };
        Ok(build_media_item(
            self.timezone()?,
            relative,
            kind,
            metadata.len(),
            mtime,
            duration,
        ))
    }
}

/// Reads the duration in seconds from an MP4 `moov/mvhd` box without spawning ffprobe.
pub(crate) fn mp4_duration_seconds(path: &Path) -> Option<f64> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let mut offset = 0_u64;
    for _ in 0..64 {
        file.seek(SeekFrom::Start(offset)).ok()?;
        let (box_size, header_len, box_type) = read_box_header(&mut file, offset, file_len)?;
        if box_type == *b"moov" {
            let content_len = (box_size - header_len).min(MAX_MOOV_BYTES);
            let mut moov = vec![0_u8; usize::try_from(content_len).ok()?];
            file.read_exact(&mut moov).ok()?;
            return duration_from_moov(&moov);
        }
        offset = offset.checked_add(box_size)?;
    }
    None
}

fn read_box_header(file: &mut File, offset: u64, file_len: u64) -> Option<(u64, u64, [u8; 4])> {
    if offset.checked_add(8)? > file_len {
        return None;
    }
    let mut header = [0_u8; 8];
    file.read_exact(&mut header).ok()?;
    let size32 = u32::from_be_bytes(header[0..4].try_into().ok()?);
    let mut box_type = [0_u8; 4];
    box_type.copy_from_slice(&header[4..8]);
    let (box_size, header_len) = match size32 {
        0 => (file_len - offset, 8_u64),
        1 => {
            let mut large = [0_u8; 8];
            file.read_exact(&mut large).ok()?;
            (u64::from_be_bytes(large), 16_u64)
        }
        other => (u64::from(other), 8_u64),
    };
    if box_size < header_len || offset.checked_add(box_size)? > file_len {
        return None;
    }
    Some((box_size, header_len, box_type))
}

fn duration_from_moov(moov: &[u8]) -> Option<f64> {
    let mut offset = 0_usize;
    for _ in 0..64 {
        if offset + 8 > moov.len() {
            return None;
        }
        let size = u32::from_be_bytes(moov[offset..offset + 4].try_into().ok()?) as usize;
        let kind = &moov[offset + 4..offset + 8];
        if size < 8 || offset.checked_add(size)? > moov.len() {
            return None;
        }
        if kind == b"mvhd" {
            return parse_mvhd(&moov[offset + 8..offset + size]);
        }
        offset += size;
    }
    None
}

fn parse_mvhd(body: &[u8]) -> Option<f64> {
    let version = *body.first()?;
    let (timescale, duration) = match version {
        0 if body.len() >= 20 => {
            let timescale = u32::from_be_bytes(body[12..16].try_into().ok()?);
            let duration = u32::from_be_bytes(body[16..20].try_into().ok()?);
            (timescale, u64::from(duration))
        }
        1 if body.len() >= 32 => {
            let timescale = u32::from_be_bytes(body[20..24].try_into().ok()?);
            let duration = u64::from_be_bytes(body[24..32].try_into().ok()?);
            (timescale, duration)
        }
        _ => return None,
    };
    if timescale == 0 || duration == 0 {
        return None;
    }
    Some(duration as f64 / f64::from(timescale))
}
