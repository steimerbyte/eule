//! Error type for the motion detection pipeline.

use thiserror::Error;

/// Errors produced by the motion manager, event store and sink adapters.
#[derive(Debug, Error)]
pub enum MotionError {
    /// The camera id has no motion runtime.
    #[error("camera {0} is not configured for motion detection")]
    CameraNotConfigured(u64),
    /// Snapshot capture failed.
    #[error("capture failed: {0}")]
    Capture(#[from] hub_capture::CaptureError),
    /// JPEG decoding or grayscale analysis failed.
    #[error("frame decode failed: {0}")]
    Decode(String),
    /// Persisting an event failed.
    #[error("event store failed: {0}")]
    Store(String),
    /// A motion sink callback failed.
    #[error("motion sink failed: {0}")]
    Sink(String),
    /// Invalid camera or motion configuration.
    #[error("invalid motion configuration: {0}")]
    InvalidConfig(String),
    /// A frame fetch exceeded its timeout.
    #[error("frame fetch timed out: {0}")]
    Timeout(String),
    /// A manual event was requested while another event is active.
    #[error("motion event {0} is already active")]
    EventAlreadyActive(u64),
}
