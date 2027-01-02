//! Shared per-camera capture state and motion overlay.

use hub_core::{CameraState, PtzCapability};
use tokio::sync::Mutex;

use crate::MotionStateUpdate;

/// Internal state shared between the manager and the local camera supervisor.
#[derive(Debug, Default)]
pub(crate) struct CaptureInternalState {
    pub online: bool,
    pub recording: bool,
    pub capture_error: Option<String>,
    pub motion: MotionStateUpdate,
}

/// Shared state handle for one camera runtime.
#[derive(Debug)]
pub(crate) struct CameraShared {
    state: Mutex<CaptureInternalState>,
}

impl CameraShared {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(CaptureInternalState::default()),
        }
    }

    pub(crate) async fn set_online(&self, online: bool, error: Option<String>) {
        let mut state = self.state.lock().await;
        state.online = online;
        state.capture_error = error;
    }

    pub(crate) async fn set_capture_error(&self, error: Option<String>) {
        self.state.lock().await.capture_error = error;
    }

    pub(crate) async fn set_recording(&self, recording: bool) {
        self.state.lock().await.recording = recording;
    }

    pub(crate) async fn set_motion(&self, update: MotionStateUpdate) {
        self.state.lock().await.motion = update;
    }

    pub(crate) async fn current(&self) -> CaptureInternalState {
        let state = self.state.lock().await;
        CaptureInternalState {
            online: state.online,
            recording: state.recording,
            capture_error: state.capture_error.clone(),
            motion: state.motion.clone(),
        }
    }

    pub(crate) async fn public_state(&self) -> CameraState {
        let state = self.current().await;
        CameraState {
            online: state.online,
            motion: state.motion.motion,
            paused: state.motion.paused,
            recording: state.recording,
            last_motion_at: state.motion.last_motion_at,
            last_error: state.capture_error.or(state.motion.last_error),
            ptz: PtzCapability::default(),
            voice: None,
        }
    }
}
