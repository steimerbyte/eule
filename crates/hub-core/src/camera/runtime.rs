//! Runtime camera state and URL DTOs.

use serde::{Deserialize, Serialize};

use crate::API_PREFIX;
use crate::camera::{PtzCapability, VoiceState};

/// Runtime state of a camera.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CameraState {
    /// Whether the capture pipeline is running.
    pub online: bool,
    /// Whether motion is currently detected.
    pub motion: bool,
    /// Whether motion detection is paused.
    pub paused: bool,
    /// Whether a movie is currently being recorded.
    pub recording: bool,
    /// RFC 3339 UTC timestamp of the last motion event start, or `null`.
    pub last_motion_at: Option<String>,
    /// Last capture/motion error message, or `null`.
    pub last_error: Option<String>,
    /// Runtime PTZ capability and detection result.
    pub ptz: PtzCapability,
    /// Runtime voice capability and talker state (redacted for guests).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<VoiceState>,
}

/// Relative API URLs for a camera.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraUrls {
    /// URL of the JPEG snapshot endpoint.
    pub snapshot_url: String,
    /// URL of the MJPEG stream endpoint.
    pub stream_url: String,
    /// URL of the camera state endpoint.
    pub state_url: String,
}

impl CameraUrls {
    /// Builds the canonical v1 API URLs for `camera_id`.
    pub fn for_camera(camera_id: u64) -> Self {
        Self {
            snapshot_url: format!("{API_PREFIX}/cameras/{camera_id}/snapshot.jpg"),
            stream_url: format!("{API_PREFIX}/cameras/{camera_id}/stream.mjpg"),
            state_url: format!("{API_PREFIX}/cameras/{camera_id}/state"),
        }
    }
}
