//! Tar.gz backup creation and hardened backup restore parsing.

use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use hub_core::{CameraConfig, Settings};
use tar::{Archive, Builder, Header};

use crate::error::ApiError;

const MAX_ARCHIVE_MEMBERS: usize = 2;
const MAX_ARCHIVE_UNCOMPRESSED_BYTES: u64 = 4 * 1024 * 1024;

/// Parsed contents of a restore archive; absent members keep current state.
#[derive(Debug)]
pub struct RestorePayload {
    /// Restored settings when `settings.json` was present.
    pub settings: Option<Settings>,
    /// Restored camera configs when `cameras.json` was present.
    pub cameras: Option<Vec<CameraConfig>>,
}

/// Builds a gzip-compressed tar archive containing `settings.json` and
/// `cameras.json` as regular files at the archive root.
pub fn create_backup(settings: &Settings, cameras: &[CameraConfig]) -> Result<Vec<u8>, ApiError> {
    let settings_json = serde_json::to_vec_pretty(settings)
        .map_err(|error| ApiError::internal(format!("settings encoding failed: {error}")))?;
    let cameras_json = serde_json::to_vec_pretty(cameras)
        .map_err(|error| ApiError::internal(format!("camera encoding failed: {error}")))?;
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = Builder::new(encoder);
    append_member(&mut builder, "settings.json", &settings_json)?;
    append_member(&mut builder, "cameras.json", &cameras_json)?;
    let encoder = builder
        .into_inner()
        .map_err(|error| ApiError::internal(format!("backup finalization failed: {error}")))?;
    encoder
        .finish()
        .map_err(|error| ApiError::internal(format!("backup compression failed: {error}")))
}

fn append_member<W: Write>(
    builder: &mut Builder<W>,
    name: &str,
    data: &[u8],
) -> Result<(), ApiError> {
    let mut header = Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(data.len() as u64);
    header.set_mode(0o600);
    header.set_mtime(0);
    header
        .set_path(name)
        .map_err(|error| ApiError::internal(format!("backup header failed: {error}")))?;
    header.set_cksum();
    builder
        .append_data(&mut header, name, data)
        .map_err(|error| ApiError::internal(format!("backup append failed: {error}")))
}

/// Parses and validates the archive structure (allowlisted members only,
/// regular files, no traversal, bounded uncompressed size) and decodes JSON.
pub fn parse_restore(bytes: &[u8]) -> Result<RestorePayload, ApiError> {
    if bytes.is_empty() {
        return Err(ApiError::bad_request("empty restore body"));
    }
    let decoder = GzDecoder::new(bytes);
    let mut archive = Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|error| ApiError::bad_request(format!("invalid restore archive: {error}")))?;
    let mut payload = RestorePayload {
        settings: None,
        cameras: None,
    };
    let mut total_bytes = 0u64;
    let mut members = 0usize;
    for entry in entries {
        let mut entry = entry
            .map_err(|error| ApiError::bad_request(format!("invalid restore archive: {error}")))?;
        members += 1;
        if members > MAX_ARCHIVE_MEMBERS {
            return Err(ApiError::bad_request("archive contains too many members"));
        }
        let name = entry_name(&mut entry)?;
        let data = read_limited(&mut entry, &mut total_bytes)?;
        match name.as_str() {
            "settings.json" => {
                if payload.settings.is_some() {
                    return Err(ApiError::bad_request("duplicate settings.json member"));
                }
                payload.settings = Some(serde_json::from_slice(&data).map_err(|error| {
                    ApiError::bad_request(format!("invalid settings.json: {error}"))
                })?);
            }
            "cameras.json" => {
                if payload.cameras.is_some() {
                    return Err(ApiError::bad_request("duplicate cameras.json member"));
                }
                payload.cameras = Some(serde_json::from_slice(&data).map_err(|error| {
                    ApiError::bad_request(format!("invalid cameras.json: {error}"))
                })?);
            }
            other => {
                return Err(ApiError::bad_request(format!(
                    "unexpected archive member: {other}"
                )));
            }
        }
    }
    if payload.settings.is_none() && payload.cameras.is_none() {
        return Err(ApiError::bad_request(
            "archive must contain settings.json or cameras.json",
        ));
    }
    Ok(payload)
}

fn entry_name<R: Read>(entry: &mut tar::Entry<'_, R>) -> Result<String, ApiError> {
    if !entry.header().entry_type().is_file() {
        return Err(ApiError::bad_request(
            "archive members must be regular files",
        ));
    }
    let path = entry
        .path()
        .map_err(|error| ApiError::bad_request(format!("invalid archive path: {error}")))?;
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| ApiError::bad_request("archive path must be UTF-8"))
}

fn read_limited<R: Read>(reader: &mut R, total_bytes: &mut u64) -> Result<Vec<u8>, ApiError> {
    let remaining = MAX_ARCHIVE_UNCOMPRESSED_BYTES.saturating_sub(*total_bytes);
    let mut data = Vec::new();
    reader
        .take(remaining.saturating_add(1))
        .read_to_end(&mut data)
        .map_err(|error| ApiError::bad_request(format!("invalid restore archive: {error}")))?;
    if data.len() as u64 > remaining {
        return Err(ApiError::bad_request(
            "restore archive contents exceed the limit",
        ));
    }
    *total_bytes += data.len() as u64;
    Ok(data)
}
