//! Integration traits for event storage, sink callbacks and capture access.

use futures_util::future::BoxFuture;

use hub_capture::{CaptureError, CaptureManager, MotionStateUpdate};

use crate::{
    MotionError, MotionEventEnd, MotionEventStart, MotionFrame, NewMotionEvent, SnapshotRequest,
};

/// Persistence boundary for motion event start/end records.
pub trait MotionEventStore: Send + Sync {
    /// Creates an event row and returns its assigned id.
    fn start_event<'a>(&'a self, event: NewMotionEvent) -> BoxFuture<'a, Result<u64, MotionError>>;

    /// Marks an event as ended with the given RFC 3339 UTC timestamp.
    fn end_event<'a>(
        &'a self,
        event_id: u64,
        ended_at: &'a str,
    ) -> BoxFuture<'a, Result<(), MotionError>>;
}

/// Downstream callbacks for event lifecycle and still picture requests.
pub trait MotionSink: Send + Sync {
    /// Called when a motion or manual event starts.
    fn on_event_start<'a>(
        &'a self,
        event: MotionEventStart,
    ) -> BoxFuture<'a, Result<(), MotionError>> {
        let _ = event;
        Box::pin(async { Ok(()) })
    }

    /// Called for each subsequent motion frame of an active event.
    fn on_motion_frame<'a>(&'a self, frame: MotionFrame) -> BoxFuture<'a, Result<(), MotionError>> {
        let _ = frame;
        Box::pin(async { Ok(()) })
    }

    /// Called when an event ends.
    fn on_event_end<'a>(&'a self, event: MotionEventEnd) -> BoxFuture<'a, Result<(), MotionError>> {
        let _ = event;
        Box::pin(async { Ok(()) })
    }

    /// Called when a still picture should be stored (rate-limited per reason).
    fn on_snapshot_request<'a>(
        &'a self,
        request: SnapshotRequest,
    ) -> BoxFuture<'a, Result<(), MotionError>> {
        let _ = request;
        Box::pin(async { Ok(()) })
    }
}

/// Capture abstraction used by the motion loops (implemented by [`CaptureManager`]).
pub trait MotionCapture: Send + Sync {
    /// Fetches the current JPEG snapshot for a camera.
    fn get_snapshot<'a>(&'a self, camera_id: u64) -> BoxFuture<'a, Result<Vec<u8>, CaptureError>>;

    /// Updates the motion overlay fields in the capture state.
    fn set_motion_state<'a>(
        &'a self,
        camera_id: u64,
        update: MotionStateUpdate,
    ) -> BoxFuture<'a, Result<(), CaptureError>>;
}

impl MotionCapture for CaptureManager {
    fn get_snapshot<'a>(&'a self, camera_id: u64) -> BoxFuture<'a, Result<Vec<u8>, CaptureError>> {
        Box::pin(CaptureManager::get_snapshot(self, camera_id))
    }

    fn set_motion_state<'a>(
        &'a self,
        camera_id: u64,
        update: MotionStateUpdate,
    ) -> BoxFuture<'a, Result<(), CaptureError>> {
        Box::pin(CaptureManager::set_motion_state(self, camera_id, update))
    }
}
