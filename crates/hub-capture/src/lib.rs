//! V4L2 camera discovery, ustreamer supervision, network snapshots and MJPEG proxying.
//!
//! [`CaptureManager`] reconciles one ustreamer child process per enabled local
//! camera on loopback, captures snapshots from network cameras via ffmpeg or
//! HTTP, applies rotation/resize/drawtext overlays for display snapshots and
//! reframes MJPEG streams to a stable `--frame` multipart boundary.

#![forbid(unsafe_code)]

mod error;
mod ffmpeg;
mod framing;
mod manager;
mod network;
mod onvif;
mod ptz;
mod ptz_onvif;
mod ptz_v4l2;
mod resources;
mod state;
mod types;
mod ustreamer;
mod voice;
mod voice_onvif;

pub use error::CaptureError;
pub use hub_core::{
    PtzCapability, PtzProtocol, PtzSettings, PtzSettingsPublic, VoiceCapability, VoiceOutput,
    VoiceProtocol, VoiceSettings, VoiceState,
};
pub use manager::CaptureManager;
pub use resources::{MAX_CONCURRENT_SNAPSHOTS, MAX_CONCURRENT_STREAMS, MAX_STREAMS_PER_CAMERA};
pub use types::{CAPTURE_CONTENT_TYPE, CaptureConfig, MjpegStream, MotionStateUpdate, TestResult};
pub use voice::VoiceTalker;
