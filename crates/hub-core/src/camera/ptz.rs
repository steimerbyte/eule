//! PTZ configuration and runtime capability DTOs.

use serde::{Deserialize, Serialize};

use crate::{CoreError, validate};

/// PTZ settings for a camera.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PtzSettings {
    /// Whether automatic PTZ detection and control is enabled.
    pub enabled: bool,
    /// Optional explicit ONVIF device service URL override.
    pub device_url: String,
    /// Optional ONVIF media profile token override.
    pub profile_token: String,
    /// Optional ONVIF username override (falls back to `source_username`).
    pub username: String,
    /// Optional ONVIF password override (never returned by the API).
    pub password: String,
}

impl Default for PtzSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            device_url: String::new(),
            profile_token: String::new(),
            username: String::new(),
            password: String::new(),
        }
    }
}

impl PtzSettings {
    /// Validates all PTZ settings.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate::validate_optional_text("ptz.device_url", &self.device_url, 512)?;
        if !self.device_url.is_empty() {
            validate::validate_http_url("ptz.device_url", &self.device_url)?;
        }
        validate::validate_optional_text("ptz.profile_token", &self.profile_token, 256)?;
        validate::validate_optional_text("ptz.username", &self.username, 128)?;
        validate::validate_optional_text("ptz.password", &self.password, 512)?;
        Ok(())
    }
}

/// Transport protocol used for PTZ control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PtzProtocol {
    /// ONVIF PTZ service over HTTP(S).
    Onvif,
    /// Local V4L2 camera controls via `v4l2-ctl`.
    V4l2,
}

/// Runtime PTZ capability and detection result for a camera.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PtzCapability {
    /// Whether PTZ control is usable.
    pub available: bool,
    /// Detected PTZ protocol, or `null` when unavailable.
    pub protocol: Option<PtzProtocol>,
    /// Whether a detection attempt has finished.
    pub detected: bool,
    /// Short non-secret explanation when unavailable.
    pub reason: Option<String>,
    /// RFC 3339 UTC timestamp of the last detection or control update.
    pub detected_at: Option<String>,
}
