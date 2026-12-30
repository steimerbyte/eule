//! Media library listing with newest-first ordering and cursor pagination.

use chrono_tz::Tz;
use hub_core::{MediaItem, MediaKind, MediaPage};

use crate::error::MediaError;
use crate::manager::MediaManager;
use crate::media_item::{build_media_item, mp4_duration_seconds};
use crate::paths::{MOVIE_EXTENSIONS, PICTURE_EXTENSIONS};
use crate::util::parse_date;

/// Default page size for media listings.
pub const DEFAULT_MEDIA_LIMIT: usize = 60;
/// Maximum page size for media listings.
pub const MAX_MEDIA_LIMIT: usize = 200;
const CURSOR_PREFIX: &str = "offset:";

/// Query parameters for [`MediaManager::list_media`].
#[derive(Debug, Clone)]
pub struct ListMediaQuery {
    /// Owning camera id.
    pub camera_id: u64,
    /// Media kind filter.
    pub kind: MediaKind,
    /// Maximum items per page (clamped to `1..=200`).
    pub limit: usize,
    /// Opaque cursor returned by the previous page.
    pub cursor: Option<String>,
    /// Optional `YYYY-MM-DD` media date filter (hub timezone).
    pub date: Option<String>,
    /// Optional inclusive lower mtime bound (Unix epoch seconds).
    pub start_mtime: Option<u64>,
    /// Optional inclusive upper mtime bound (Unix epoch seconds).
    pub end_mtime: Option<u64>,
}

impl ListMediaQuery {
    /// Creates a query with the default limit and no filters.
    pub fn new(camera_id: u64, kind: MediaKind) -> Self {
        Self {
            camera_id,
            kind,
            limit: DEFAULT_MEDIA_LIMIT,
            cursor: None,
            date: None,
            start_mtime: None,
            end_mtime: None,
        }
    }
}

impl MediaManager {
    /// Lists media for one camera/kind, newest first, with validated cursor paging.
    pub fn list_media(&self, query: &ListMediaQuery) -> Result<MediaPage, MediaError> {
        if query.camera_id == 0 {
            return Err(MediaError::invalid("camera_id must be positive"));
        }
        if let (Some(start), Some(end)) = (query.start_mtime, query.end_mtime)
            && start > end
        {
            return Err(MediaError::invalid(
                "start filter must not be after end filter",
            ));
        }
        let limit = query.limit.clamp(1, MAX_MEDIA_LIMIT);
        if let Some(date) = &query.date {
            parse_date(date)?;
        }
        let offset = parse_cursor(query.cursor.as_deref())?;
        let timezone = self.timezone()?;
        let items = self.collect_list_items(query, timezone)?;
        let total = items.len();
        if offset >= total {
            return Ok(MediaPage {
                items: Vec::new(),
                next_cursor: None,
            });
        }
        let end = offset.saturating_add(limit).min(total);
        let next_cursor = (end < total).then(|| format!("{CURSOR_PREFIX}{}", end));
        let page_items = items.into_iter().skip(offset).take(end - offset).collect();
        Ok(MediaPage {
            items: page_items,
            next_cursor,
        })
    }

    fn collect_list_items(
        &self,
        query: &ListMediaQuery,
        timezone: Tz,
    ) -> Result<Vec<MediaItem>, MediaError> {
        let scan =
            self.paths
                .scan_camera_kind(query.camera_id, query.kind, extensions_for(query.kind))?;
        let mut items = scan
            .files
            .into_iter()
            .filter(|file| {
                query.start_mtime.is_none_or(|start| file.mtime >= start)
                    && query.end_mtime.is_none_or(|end| file.mtime <= end)
            })
            .map(|file| {
                let duration = match query.kind {
                    MediaKind::Pictures => None,
                    MediaKind::Movies => mp4_duration_seconds(&file.abs),
                };
                build_media_item(
                    timezone,
                    &file.rel,
                    query.kind,
                    file.size_bytes,
                    file.mtime,
                    duration,
                )
            })
            .filter(|item| query.date.as_ref().is_none_or(|date| item.date == *date))
            .collect::<Vec<_>>();
        items.sort_by(|left, right| {
            right
                .mtime
                .cmp(&left.mtime)
                .then_with(|| right.path.cmp(&left.path))
        });
        Ok(items)
    }
}

fn extensions_for(kind: MediaKind) -> &'static [&'static str] {
    match kind {
        MediaKind::Pictures => PICTURE_EXTENSIONS,
        MediaKind::Movies => MOVIE_EXTENSIONS,
    }
}

fn parse_cursor(cursor: Option<&str>) -> Result<usize, MediaError> {
    let Some(text) = cursor else {
        return Ok(0);
    };
    if text.is_empty() {
        return Ok(0);
    }
    let Some(digits) = text.strip_prefix(CURSOR_PREFIX) else {
        return Err(MediaError::InvalidCursor);
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(MediaError::InvalidCursor);
    }
    let parsed = digits
        .parse::<u64>()
        .map_err(|_| MediaError::InvalidCursor)?;
    usize::try_from(parsed).map_err(|_| MediaError::InvalidCursor)
}
