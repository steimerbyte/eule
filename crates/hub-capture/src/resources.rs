//! Concurrency limits for display snapshots and live MJPEG streams.

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};

use crate::CaptureError;

/// Maximum concurrent display snapshot captures across all cameras.
pub const MAX_CONCURRENT_SNAPSHOTS: usize = 2;
/// Maximum concurrent live MJPEG streams across all cameras.
pub const MAX_CONCURRENT_STREAMS: usize = 8;
/// Maximum concurrent live MJPEG streams per camera.
pub const MAX_STREAMS_PER_CAMERA: usize = 2;

/// Global and per-camera stream permits held for the lifetime of one stream.
pub(crate) struct StreamPermits {
    _global: OwnedSemaphorePermit,
    _camera: OwnedSemaphorePermit,
}

/// Capture work semaphores shared by every caller of a manager.
pub(crate) struct CaptureLimits {
    snapshots: Arc<Semaphore>,
    streams: Arc<Semaphore>,
    camera_streams: Mutex<HashMap<u64, Arc<Semaphore>>>,
}

impl CaptureLimits {
    pub(crate) fn new() -> Self {
        Self {
            snapshots: Arc::new(Semaphore::new(MAX_CONCURRENT_SNAPSHOTS)),
            streams: Arc::new(Semaphore::new(MAX_CONCURRENT_STREAMS)),
            camera_streams: Mutex::new(HashMap::new()),
        }
    }

    /// Acquires one snapshot permit immediately or fails with [`CaptureError::Busy`].
    pub(crate) fn try_snapshot(&self) -> Result<OwnedSemaphorePermit, CaptureError> {
        self.snapshots
            .clone()
            .try_acquire_owned()
            .map_err(|_| CaptureError::Busy)
    }

    /// Acquires per-camera and global stream permits immediately or fails with Busy.
    pub(crate) async fn try_stream(&self, camera_id: u64) -> Result<StreamPermits, CaptureError> {
        let camera_semaphore = {
            let mut map = self.camera_streams.lock().await;
            Arc::clone(
                map.entry(camera_id)
                    .or_insert_with(|| Arc::new(Semaphore::new(MAX_STREAMS_PER_CAMERA))),
            )
        };
        let camera_permit = camera_semaphore
            .try_acquire_owned()
            .map_err(|_| CaptureError::Busy)?;
        let global_permit = self
            .streams
            .clone()
            .try_acquire_owned()
            .map_err(|_| CaptureError::Busy)?;
        Ok(StreamPermits {
            _global: global_permit,
            _camera: camera_permit,
        })
    }
}
