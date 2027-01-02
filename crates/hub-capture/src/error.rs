//! Error type for camera capture.

use thiserror::Error;

/// Errors produced by the capture manager and capture backends.
#[derive(Debug, Error)]
pub enum CaptureError {
    /// The camera id is not configured.
    #[error("camera {0} not found")]
    CameraNotFound(u64),
    /// The camera exists but is disabled.
    #[error("camera {0} is not enabled")]
    CameraDisabled(u64),
    /// The camera backend is currently offline.
    #[error("camera {0} offline: {1}")]
    Offline(u64, String),
    /// Invalid camera configuration.
    #[error("invalid camera configuration: {0}")]
    InvalidConfig(String),
    /// Two enabled local cameras claim the same V4L2 device.
    #[error("duplicate local device claim for {device}: cameras {camera_ids:?}")]
    DuplicateDevice {
        /// The contested device path.
        device: String,
        /// Cameras claiming the device.
        camera_ids: Vec<u64>,
    },
    /// Invalid caller argument.
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    /// Snapshot retrieval failed.
    #[error("snapshot failed: {0}")]
    Snapshot(String),
    /// Upstream network request failed.
    #[error("upstream request failed: {0}")]
    Upstream(String),
    /// An operation exceeded its timeout.
    #[error("operation timed out: {0}")]
    Timeout(String),
    /// A JPEG payload failed SOI/EOI validation.
    #[error("invalid JPEG data: {0}")]
    InvalidJpeg(String),
    /// Spawning a child process failed.
    #[error("failed to spawn process: {0}")]
    Spawn(String),
    /// Too many capture operations are already in flight.
    #[error("capture pipeline is busy")]
    Busy,
    /// PTZ is disabled or unavailable for the camera.
    #[error("PTZ unavailable: {0}")]
    PtzUnavailable(String),
    /// A PTZ upstream request or control failed.
    #[error("PTZ request failed: {0}")]
    PtzFailed(String),
    /// The requested voice output is not available.
    #[error("voice unavailable: {0}")]
    VoiceUnavailable(String),
    /// The requested voice output is not supported in v1.
    #[error("voice unsupported: {0}")]
    VoiceUnsupported(String),
    /// Another voice talker is already active.
    #[error("voice busy: {0}")]
    VoiceBusy(String),
    /// Voice playback failed.
    #[error("voice failed: {0}")]
    VoiceFailed(String),
    /// Filesystem or process I/O failed.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Internal state lock was poisoned.
    #[error("capture state lock poisoned")]
    StatePoisoned,
}

impl CaptureError {
    /// Returns whether the error represents an offline/unavailable camera.
    pub fn is_offline(&self) -> bool {
        matches!(self, Self::Offline(..) | Self::CameraDisabled(_))
    }
}
