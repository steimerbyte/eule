//! Live streaming, overlay and timelapse settings.

use serde::{Deserialize, Serialize};

use crate::{CoreError, validate};

/// Live stream settings for the hub-proxied MJPEG stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StreamingSettings {
    /// Whether the live stream is enabled.
    pub enabled: bool,
    /// Stream framerate (1..=60).
    pub framerate: u32,
    /// JPEG quality (1..=100).
    pub quality: u32,
    /// Output resize percentage (10..=100, 100 keeps the capture size).
    pub resize_percent: u32,
    /// Optimize stream for motion (drop unchanged frames).
    pub motion_optimized: bool,
}

impl Default for StreamingSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            framerate: 15,
            quality: 75,
            resize_percent: 100,
            motion_optimized: true,
        }
    }
}

impl StreamingSettings {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        validate::validate_u32_range("streaming.framerate", self.framerate, 1, 60)?;
        validate::validate_u32_range("streaming.quality", self.quality, 1, 100)?;
        validate::validate_u32_range("streaming.resize_percent", self.resize_percent, 10, 100)?;
        Ok(())
    }
}

/// Stream/media text overlay settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OverlaySettings {
    /// Left overlay template (empty disables it).
    pub left: String,
    /// Right overlay template (strftime-style placeholders).
    pub right: String,
    /// Overlay font scale (1..=10).
    pub scale: u32,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            left: String::new(),
            right: "%Y-%m-%d %H:%M:%S".to_owned(),
            scale: 1,
        }
    }
}

impl OverlaySettings {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        validate::validate_optional_text("overlay.left", &self.left, 200)?;
        validate::validate_optional_text("overlay.right", &self.right, 200)?;
        validate::validate_u32_range("overlay.scale", self.scale, 1, 10)?;
        Ok(())
    }
}

/// Timelapse creation settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TimelapseSettings {
    /// Whether scheduled timelapse creation is enabled.
    pub enabled: bool,
    /// Interval between timelapse frames in seconds.
    pub interval_seconds: u32,
    /// Output frames per second (1..=60).
    pub fps: u32,
    /// Days to keep timelapse files (0 keeps forever).
    pub preserve_days: u32,
}

impl Default for TimelapseSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_seconds: 60,
            fps: 15,
            preserve_days: 0,
        }
    }
}

impl TimelapseSettings {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        validate::validate_u32_range(
            "timelapse.interval_seconds",
            self.interval_seconds,
            1,
            86_400,
        )?;
        validate::validate_u32_range("timelapse.fps", self.fps, 1, 60)?;
        validate::validate_u32_range("timelapse.preserve_days", self.preserve_days, 0, 3650)?;
        Ok(())
    }
}
