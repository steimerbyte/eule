//! Media library DTOs and the canonical media path convention.
//!
//! Canonical layout under `media_root`:
//!
//! ```text
//! <media_root>/<camera_id>/<kind>/<rendered filename template>
//! e.g. 1/pictures/2026-12-30/12-00-00.jpg
//! ```
//!
//! `kind` is `pictures` or `movies`; the default filename template
//! `%Y-%m-%d/%H-%M-%S` renders the date directory followed by the file name.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::CoreError;

/// Media kind directory name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    /// Still images.
    Pictures,
    /// Movie recordings.
    Movies,
}

impl MediaKind {
    /// Returns the canonical directory / query value (`"pictures"` or `"movies"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pictures => "pictures",
            Self::Movies => "movies",
        }
    }
}

impl fmt::Display for MediaKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MediaKind {
    type Err = CoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "pictures" => Ok(Self::Pictures),
            "movies" => Ok(Self::Movies),
            _ => Err(CoreError::validation(
                "kind",
                "must be 'pictures' or 'movies'",
            )),
        }
    }
}

/// A single media library item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaItem {
    /// Path relative to `media_root`, e.g. `1/pictures/2026-12-30/12-00-00.jpg`.
    pub path: String,
    /// File name (basename).
    pub name: String,
    /// Media kind.
    pub kind: MediaKind,
    /// File size in bytes.
    pub size_bytes: u64,
    /// File modification time as Unix epoch seconds.
    pub mtime: u64,
    /// Media day (`YYYY-MM-DD`) derived from `mtime` in the configured timezone.
    pub date: String,
    /// Movie duration in seconds; omitted for pictures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<f64>,
    /// Relative URL of the thumbnail endpoint (query-encoded `path`).
    pub thumbnail_url: String,
    /// Relative URL of the file endpoint (query-encoded `path`).
    pub url: String,
}

/// One page of media items.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaPage {
    /// Items sorted newest first.
    pub items: Vec<MediaItem>,
    /// Opaque cursor for the next page, or `null` when this is the last page.
    pub next_cursor: Option<String>,
}

/// Parsed components of a canonical media path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPathParts {
    /// Owning camera id (first path segment).
    pub camera_id: u64,
    /// Media kind (second path segment).
    pub kind: MediaKind,
    /// Validated relative path.
    pub normalized: String,
}

/// Normalizes and validates a media path relative to `media_root`.
///
/// Rejects empty paths, leading `/`, backslashes, control characters, empty
/// segments and `.`/`..` traversal segments.
pub fn normalize_media_rel_path(raw: &str) -> Result<String, CoreError> {
    let length = raw.chars().count();
    if length == 0 || length > 1024 {
        return Err(CoreError::validation(
            "path",
            "must be between 1 and 1024 characters",
        ));
    }
    if raw.starts_with('/') {
        return Err(CoreError::validation(
            "path",
            "must be relative to the media root",
        ));
    }
    if raw.contains('\\') {
        return Err(CoreError::validation("path", "must use '/' as separator"));
    }
    if raw.chars().any(|ch| ch.is_control()) {
        return Err(CoreError::validation(
            "path",
            "must not contain control characters",
        ));
    }
    for component in raw.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(CoreError::validation(
                "path",
                "must not contain empty, '.' or '..' segments",
            ));
        }
    }
    Ok(raw.to_owned())
}

/// Parses a canonical media path `<camera_id>/<kind>/<rest...>`.
pub fn parse_media_rel_path(raw: &str) -> Result<MediaPathParts, CoreError> {
    let normalized = normalize_media_rel_path(raw)?;
    let mut segments = normalized.split('/');
    let Some(camera_text) = segments.next() else {
        return Err(CoreError::validation("path", "missing camera id"));
    };
    let Some(kind_text) = segments.next() else {
        return Err(CoreError::validation(
            "path",
            "must have the form <camera_id>/<kind>/<file>",
        ));
    };
    if segments.next().is_none() {
        return Err(CoreError::validation(
            "path",
            "must have the form <camera_id>/<kind>/<file>",
        ));
    }
    let camera_id = parse_camera_id_segment(camera_text)?;
    let kind = kind_text.parse::<MediaKind>()?;
    Ok(MediaPathParts {
        camera_id,
        kind,
        normalized,
    })
}

fn parse_camera_id_segment(text: &str) -> Result<u64, CoreError> {
    let canonical = !text.is_empty()
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && !text.starts_with('0');
    if !canonical {
        return Err(CoreError::validation(
            "path",
            "first segment must be a positive camera id",
        ));
    }
    text.parse::<u64>()
        .map_err(|_| CoreError::validation("path", "camera id is out of range"))
}

/// Builds a canonical media path from a rendered filename template.
///
/// `rendered_template` must be a safe relative path such as
/// `2026-12-30/12-00-00.jpg` (extension already appended by the caller).
pub fn build_media_rel_path(
    camera_id: u64,
    kind: MediaKind,
    rendered_template: &str,
) -> Result<String, CoreError> {
    if camera_id == 0 {
        return Err(CoreError::validation(
            "camera_id",
            "must be a positive camera id",
        ));
    }
    let rendered = normalize_media_rel_path(rendered_template)?;
    let path = format!("{camera_id}/{}/{rendered}", kind.as_str());
    normalize_media_rel_path(&path)
}
