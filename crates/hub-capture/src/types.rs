//! Public capture configuration, results and stream types.

use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::Stream;
use serde::{Deserialize, Serialize};

use crate::CaptureError;
use crate::resources::StreamPermits;

/// Content type of the reframed MJPEG stream returned by [`crate::MjpegStream`].
pub const CAPTURE_CONTENT_TYPE: &str = "multipart/x-mixed-replace; boundary=frame";

/// Runtime configuration for [`crate::CaptureManager`].
#[derive(Debug, Clone)]
pub struct CaptureConfig {
    /// Runtime data directory; ustreamer logs go to `<data_dir>/logs/`.
    pub data_dir: PathBuf,
    /// ustreamer binary. Empty means auto-detect (`$CAMERA_HUB_USTREAMER`,
    /// `~/.local/bin/ustreamer`, then `ustreamer` on `PATH`).
    pub ustreamer_bin: PathBuf,
    /// ffmpeg binary used for network snapshots, display transforms and netcam streams.
    pub ffmpeg_bin: PathBuf,
    /// v4l2-ctl binary used for device discovery and local source tests.
    pub v4l2_ctl_bin: PathBuf,
    /// pactl binary used for system speaker detection and sink discovery.
    pub pactl_bin: PathBuf,
    /// Port base; camera `id` listens on `127.0.0.1:(port_base + id)`.
    pub port_base: u16,
    /// Maximum wait for ustreamer `/state` readiness after spawn.
    pub readiness_timeout: Duration,
    /// Timeout for one snapshot request.
    pub snapshot_timeout: Duration,
    /// Timeout for establishing a stream / first frame.
    pub stream_connect_timeout: Duration,
    /// Timeout for ffmpeg display transforms and drawtext probes.
    pub filter_timeout: Duration,
    /// Timeout for `test_camera` probes.
    pub test_timeout: Duration,
    /// Grace period between SIGTERM and SIGKILL for child processes.
    pub stop_grace: Duration,
    /// IANA timezone used for overlay timestamps.
    pub timezone: String,
    /// Optional explicit font file for drawtext; `None` auto-detects.
    pub font_file: Option<PathBuf>,
    /// Optional drawtext availability override (tests); `None` probes ffmpeg.
    pub drawtext_available: Option<bool>,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("data"),
            ustreamer_bin: PathBuf::new(),
            ffmpeg_bin: PathBuf::from("ffmpeg"),
            v4l2_ctl_bin: PathBuf::from("v4l2-ctl"),
            pactl_bin: PathBuf::from("/usr/bin/pactl"),
            port_base: 19_000,
            readiness_timeout: Duration::from_secs(10),
            snapshot_timeout: Duration::from_secs(10),
            stream_connect_timeout: Duration::from_secs(5),
            filter_timeout: Duration::from_secs(10),
            test_timeout: Duration::from_secs(8),
            stop_grace: Duration::from_secs(2),
            timezone: hub_core::DEFAULT_TIMEZONE.to_owned(),
            font_file: None,
            drawtext_available: None,
        }
    }
}

/// Result of a camera source test (`POST /cameras/test`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    /// Whether the source probe succeeded.
    pub ok: bool,
    /// Human-readable result or error message.
    pub message: String,
}

impl TestResult {
    /// Builds a successful test result.
    pub fn success(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: message.into(),
        }
    }

    /// Builds a failed test result.
    pub fn failure(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: message.into(),
        }
    }
}

/// Motion-engine overlay applied to the capture view of [`hub_core::CameraState`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MotionStateUpdate {
    /// Whether a motion event is currently active.
    pub motion: bool,
    /// Whether motion detection is currently paused.
    pub paused: bool,
    /// RFC 3339 UTC timestamp of the last motion event start.
    pub last_motion_at: Option<String>,
    /// Last motion error message.
    pub last_error: Option<String>,
}

/// Stream of reframed MJPEG parts (`--frame\r\n...`) ready for an HTTP proxy.
pub struct MjpegStream {
    /// HTTP `Content-Type` suitable for the proxied response.
    pub content_type: String,
    /// Stream of complete `--frame` multipart chunks.
    pub stream: Pin<Box<dyn Stream<Item = Result<Bytes, CaptureError>> + Send + 'static>>,
}

impl std::fmt::Debug for MjpegStream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MjpegStream")
            .field("content_type", &self.content_type)
            .finish_non_exhaustive()
    }
}

impl MjpegStream {
    /// Wraps the frame stream so the stream permits drop with the response body.
    pub(crate) fn with_permits(self, permits: StreamPermits) -> Self {
        let MjpegStream {
            content_type,
            stream,
        } = self;
        MjpegStream {
            content_type,
            stream: Box::pin(PermitStream {
                inner: stream,
                _permits: permits,
            }),
        }
    }
}

struct PermitStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, CaptureError>> + Send + 'static>>,
    _permits: StreamPermits,
}

impl Stream for PermitStream {
    type Item = Result<Bytes, CaptureError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}
