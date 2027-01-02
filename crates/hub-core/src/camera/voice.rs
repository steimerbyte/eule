//! Voice output configuration and runtime capability DTOs.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::CoreError;

/// Playback target for live voice output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VoiceOutput {
    /// Server-side system speaker (PulseAudio/PipeWire default sink).
    #[default]
    System,
    /// Network camera speaker (detection only in v1).
    Camera,
}

impl fmt::Display for VoiceOutput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::System => formatter.write_str("system"),
            Self::Camera => formatter.write_str("camera"),
        }
    }
}

/// Voice output settings for a camera.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceSettings {
    /// Output target for live voice playback.
    pub output: VoiceOutput,
}

impl VoiceSettings {
    /// Returns whether the settings equal their default (system output).
    pub fn is_default(&self) -> bool {
        self.output == VoiceOutput::System
    }

    /// Validates voice output settings.
    ///
    /// Camera speaker playback is detection-only in v1 and rejected here.
    pub fn validate(&self) -> Result<(), CoreError> {
        match self.output {
            VoiceOutput::System => Ok(()),
            VoiceOutput::Camera => Err(CoreError::validation(
                "voice.output",
                "camera speaker output is not supported in v1",
            )),
        }
    }
}

/// Protocol used for a detected voice output endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceProtocol {
    /// Server-side system speaker (PulseAudio/PipeWire).
    System,
    /// ONVIF audio output / backchannel on a network camera.
    Onvif,
}

/// Runtime voice capability and detection result for one output target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct VoiceCapability {
    /// Whether voice playback on this output target is usable.
    pub available: bool,
    /// Detected output protocol, or `null` when unavailable.
    pub protocol: Option<VoiceProtocol>,
    /// Whether a detection attempt has finished.
    pub detected: bool,
    /// Short non-secret explanation when unavailable.
    pub reason: Option<String>,
    /// RFC 3339 UTC timestamp of the last detection attempt.
    pub detected_at: Option<String>,
}

/// Runtime voice capability and active-talker state for a camera.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct VoiceState {
    /// Whether a voice talker is currently active for this camera.
    pub active: bool,
    /// Active output target, or `null` while idle.
    pub active_output: Option<VoiceOutput>,
    /// Server-side system speaker capability.
    pub system_speaker: VoiceCapability,
    /// Camera speaker capability (detection only in v1).
    pub camera_speaker: VoiceCapability,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_settings_validate_rejects_camera_output() {
        assert!(VoiceSettings::default().validate().is_ok());
        assert!(VoiceSettings::default().is_default());
        let camera = VoiceSettings {
            output: VoiceOutput::Camera,
        };
        assert!(!camera.is_default());
        let error = camera.validate().expect_err("camera output denied");
        assert!(matches!(
            error,
            CoreError::Validation { ref field, .. } if field == "voice.output"
        ));
    }
}
