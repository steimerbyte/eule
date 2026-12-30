//! Public motion DTOs, callbacks and runtime state.

use bytes::Bytes;
use serde::{Deserialize, Serialize};

/// Motion analysis frame width in pixels.
pub const ANALYSIS_WIDTH: usize = 64;
/// Motion analysis frame height in pixels.
pub const ANALYSIS_HEIGHT: usize = 36;
/// Number of pixels in the downscaled analysis frame.
pub const ANALYSIS_PIXELS: usize = ANALYSIS_WIDTH * ANALYSIS_HEIGHT;

/// Bounding box of changed pixels in source frame coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MotionBbox {
    /// Left edge in pixels.
    pub x: u32,
    /// Top edge in pixels.
    pub y: u32,
    /// Box width in pixels (at least 1).
    pub width: u32,
    /// Box height in pixels (at least 1).
    pub height: u32,
}

/// Metadata attached to motion callbacks and snapshot requests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MotionMetadata {
    /// Percentage of unmasked analysis pixels that changed.
    pub changed_percent: f64,
    /// Bounding box of changed analysis pixels, or `None` when nothing changed.
    pub bbox: Option<MotionBbox>,
    /// Whether this frame/event was triggered manually.
    pub manual: bool,
    /// Whether debug media creation is enabled for this camera.
    pub debug: bool,
    /// Whether the show-changes overlay is enabled.
    pub show_changes: bool,
    /// Whether the locate-motion box is enabled.
    pub locate_motion: bool,
}

impl MotionMetadata {
    /// Builds metadata for auxiliary frames without a diff result.
    pub(crate) fn auxiliary(manual: bool, config: &MotionMetadataFlags) -> Self {
        Self {
            changed_percent: 0.0,
            bbox: None,
            manual,
            debug: config.debug,
            show_changes: config.show_changes,
            locate_motion: config.locate_motion,
        }
    }
}

/// Camera-level flags copied into metadata.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MotionMetadataFlags {
    pub debug: bool,
    pub show_changes: bool,
    pub locate_motion: bool,
}

/// Runtime motion state for one camera.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MotionRuntimeState {
    /// Whether a motion or manual event is currently active.
    pub motion_active: bool,
    /// Whether detection is currently paused (explicit pause or schedule).
    pub paused: bool,
    /// RFC 3339 UTC start timestamp of the last motion/manual event.
    pub last_motion_at: Option<String>,
    /// Last motion/capture/store error message.
    pub last_error: Option<String>,
    /// Number of analysis frames processed since the camera loop started.
    pub frames_processed: u64,
}

/// New event passed to [`crate::MotionEventStore::start_event`].
#[derive(Debug, Clone, PartialEq)]
pub struct NewMotionEvent {
    /// Owning camera id.
    pub camera_id: u64,
    /// RFC 3339 UTC start timestamp.
    pub started_at: String,
    /// Initial frame metadata.
    pub metadata: MotionMetadata,
}

/// Callback payload for a new event start.
#[derive(Debug, Clone, PartialEq)]
pub struct MotionEventStart {
    /// Persisted event id.
    pub event_id: u64,
    /// Owning camera id.
    pub camera_id: u64,
    /// RFC 3339 UTC start timestamp.
    pub timestamp: String,
    /// Triggering JPEG frame.
    pub jpeg: Bytes,
    /// Trigger metadata.
    pub metadata: MotionMetadata,
}

/// Callback payload for a motion frame belonging to an active event.
#[derive(Debug, Clone, PartialEq)]
pub struct MotionFrame {
    /// Persisted event id.
    pub event_id: u64,
    /// Owning camera id.
    pub camera_id: u64,
    /// RFC 3339 UTC frame timestamp.
    pub timestamp: String,
    /// JPEG frame.
    pub jpeg: Bytes,
    /// Frame metadata.
    pub metadata: MotionMetadata,
}

/// Callback payload for an event end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MotionEventEnd {
    /// Persisted event id.
    pub event_id: u64,
    /// Owning camera id.
    pub camera_id: u64,
    /// RFC 3339 UTC end timestamp.
    pub ended_at: String,
    /// Whether the ended event was manual.
    pub manual: bool,
}

/// Why a still image was requested from the motion pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotReason {
    /// Frame buffered before a motion event started.
    PreCapture,
    /// Frame recorded after motion stopped (event gap / post capture).
    PostCapture,
    /// Motion-triggered still picture.
    MotionTriggered,
    /// First/only picture of a motion event (`motion-triggered-one`).
    MotionTriggeredOne,
    /// Periodic interval snapshot.
    Interval,
    /// Every-frame snapshot mode.
    AllFrames,
    /// Manual snapshot triggered by API/recorder.
    Manual,
}

/// Snapshot request emitted to [`crate::MotionSink::on_snapshot_request`].
#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotRequest {
    /// Owning camera id.
    pub camera_id: u64,
    /// Associated event id when the snapshot belongs to an event.
    pub event_id: Option<u64>,
    /// RFC 3339 UTC capture timestamp.
    pub timestamp: String,
    /// JPEG frame to store.
    pub jpeg: Bytes,
    /// Reason this snapshot was requested.
    pub reason: SnapshotReason,
    /// Frame metadata.
    pub metadata: MotionMetadata,
}
