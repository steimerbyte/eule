//! Motion detection engine for camera-hub: simple frame-diff analysis, event state machine,
//! per-camera async loops, manual events and still picture scheduling.

#![forbid(unsafe_code)]

mod diff;
mod engine;
mod error;
mod manager;
mod rate_limit;
mod schedule;
mod traits;
mod types;

pub use error::MotionError;
pub use manager::{MotionConfig, MotionManager};
pub use traits::{MotionCapture, MotionEventStore, MotionSink};
pub use types::{
    ANALYSIS_HEIGHT, ANALYSIS_PIXELS, ANALYSIS_WIDTH, MotionBbox, MotionEventEnd, MotionEventStart,
    MotionFrame, MotionMetadata, MotionRuntimeState, NewMotionEvent, SnapshotReason,
    SnapshotRequest,
};
