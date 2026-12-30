//! Snapshots, movies, media library serving helpers and bounded ffmpeg jobs.
//!
//! [`MediaManager`] owns the canonical on-disk layout
//! `<media_root>/<camera_id>/<kind>/<rendered-template>` for `pictures` and
//! `movies`, processes images/videos through a globally bounded ffmpeg job
//! semaphore (default 2 concurrent jobs, wall-clock timeouts with process kill)
//! and provides library listing, range serving, thumbnails, deletion, zip,
//! timelapse and retention helpers for `hub-api` and the capture workers.

#![forbid(unsafe_code)]

mod delete;
mod error;
mod ffmpeg;
mod ffmpeg_args;
mod library;
mod manager;
mod media_item;
mod movie;
mod paths;
mod range;
mod retention;
mod snapshot;
mod template;
mod thumbnails;
mod timelapse;
mod util;
mod zip;

pub use delete::MAX_DELETE_PATHS;
pub use error::{MediaError, RangeError};
pub use ffmpeg::DEFAULT_MAX_CONCURRENT_JOBS;
pub use library::{DEFAULT_MEDIA_LIMIT, ListMediaQuery, MAX_MEDIA_LIMIT};
pub use manager::MediaManager;
pub use media_item::{media_file_url, media_thumbnail_url};
pub use movie::{MovieEventSink, MovieStatus, StreamUrlProvider};
pub use range::{ByteRange, content_type_for_path, range_info, read_range};
pub use retention::{
    RetentionJanitor, RetentionReport, RetentionSource, StorageUsage, storage_usage_for_root,
};
pub use snapshot::{MotionBbox, SnapshotMeta, validate_jpeg};
pub use template::{
    RenderContext, kind_extension, render_filename_template, render_media_rel_path,
    render_overlay_template,
};
pub use timelapse::{TIMELAPSE_TOKEN_TTL_SECS, TimelapseEntry, TimelapseRequest, TimelapseResult};
pub use zip::{MAX_ZIP_BYTES, MAX_ZIP_FILES, ZipDownload, ZipResult};
