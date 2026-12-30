//! Error types for media storage and bounded processing jobs.

use hub_core::CoreError;
use thiserror::Error;

/// Errors returned by [`crate::MediaManager`] and its helpers.
#[derive(Debug, Error)]
pub enum MediaError {
    /// An argument or configuration value is invalid.
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    /// A `hub-core` media path or validation error.
    #[error(transparent)]
    Core(#[from] CoreError),
    /// A media file or timelapse token was not found.
    #[error("media not found: {0}")]
    NotFound(String),
    /// The media kind or extension cannot be processed.
    #[error("unsupported media: {0}")]
    UnsupportedMedia(String),
    /// A path attempted to escape the media root.
    #[error("path escapes the media root")]
    PathEscape,
    /// A symlink was encountered where a regular file or directory is required.
    #[error("symlink rejected: {0}")]
    SymlinkRejected(String),
    /// Filesystem or process I/O failure.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// An ffmpeg command failed or could not be started.
    #[error("ffmpeg failed (exit code {code:?}): {message}")]
    Ffmpeg {
        /// Process exit code when available.
        code: Option<i32>,
        /// Bounded stderr tail or spawn error message.
        message: String,
    },
    /// A bounded job exceeded its wall-clock timeout.
    #[error("{job} timed out")]
    Timeout {
        /// Job name such as `zip`, `timelapse`, `thumbnail` or `ffmpeg`.
        job: &'static str,
    },
    /// The bounded job queue did not become available in time.
    #[error("job queue is busy")]
    Busy,
    /// Zip archive creation or reading failed.
    #[error("zip error: {0}")]
    Zip(String),
    /// The configured timezone name is not a known IANA timezone.
    #[error("invalid timezone: {0}")]
    InvalidTimezone(String),
    /// A media byte range could not be satisfied.
    #[error("media range not satisfiable (size {size})")]
    RangeNotSatisfiable {
        /// Total resource size in bytes for `Content-Range: bytes */<size>`.
        size: u64,
    },
    /// A pagination cursor was malformed.
    #[error("invalid cursor")]
    InvalidCursor,
    /// An internal lock was poisoned by a panicking holder.
    #[error("internal lock poisoned")]
    LockPoisoned,
    /// Disk usage could not be determined.
    #[error("storage usage unavailable: {0}")]
    Storage(String),
    /// JSON manifest serialization or parsing failed.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

impl MediaError {
    /// Creates an invalid-argument error.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::InvalidArgument(message.into())
    }

    /// Creates an ffmpeg error.
    pub fn ffmpeg(code: Option<i32>, message: impl Into<String>) -> Self {
        Self::Ffmpeg {
            code,
            message: message.into(),
        }
    }
}

impl From<zip::result::ZipError> for MediaError {
    fn from(value: zip::result::ZipError) -> Self {
        Self::Zip(value.to_string())
    }
}

/// Error returned by [`crate::range_info`] when a `Range` header is unsatisfiable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RangeError {
    /// The requested range is invalid, multi-range or outside the resource.
    #[error("unsatisfiable byte range for resource of {size} bytes")]
    Unsatisfiable {
        /// Total resource size in bytes.
        size: u64,
    },
}
