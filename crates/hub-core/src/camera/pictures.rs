//! Still image and movie recording settings.

use serde::{Deserialize, Serialize};

use crate::{CoreError, validate};

/// Still image capture mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PictureMode {
    /// Capture pictures while a motion event is active.
    MotionTriggered,
    /// Capture a single best picture per motion event.
    MotionTriggeredOne,
    /// Capture pictures every `interval_seconds`.
    Interval,
    /// Capture every frame (requires motion emulation).
    AllFrames,
    /// Capture only via manual snapshot action.
    Manual,
}

/// Still image settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PicturesSettings {
    /// Whether still image capture is enabled.
    pub enabled: bool,
    /// Capture mode.
    pub mode: PictureMode,
    /// Interval in seconds for [`PictureMode::Interval`].
    pub interval_seconds: u32,
    /// JPEG quality (1..=100).
    pub quality: u32,
    /// Filename template (strftime-style, may contain `/` subpaths).
    pub filename_template: String,
    /// Days to keep pictures (0 keeps forever).
    pub preserve_days: u32,
    /// Whether the manual snapshot action is allowed.
    pub manual_snapshot: bool,
    /// Frames to capture before a motion event starts.
    pub pre_capture_frames: u32,
    /// Frames to capture after a motion event ends.
    pub post_capture_frames: u32,
}

impl Default for PicturesSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: PictureMode::MotionTriggered,
            interval_seconds: 60,
            quality: 85,
            filename_template: "%Y-%m-%d/%H-%M-%S".to_owned(),
            preserve_days: 0,
            manual_snapshot: true,
            pre_capture_frames: 0,
            post_capture_frames: 0,
        }
    }
}

impl PicturesSettings {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        validate::validate_u32_range(
            "pictures.interval_seconds",
            self.interval_seconds,
            1,
            86_400,
        )?;
        validate::validate_u32_range("pictures.quality", self.quality, 1, 100)?;
        validate::validate_filename_template(
            "pictures.filename_template",
            &self.filename_template,
        )?;
        validate::validate_u32_range("pictures.preserve_days", self.preserve_days, 0, 3650)?;
        validate::validate_u32_range(
            "pictures.pre_capture_frames",
            self.pre_capture_frames,
            0,
            300,
        )?;
        validate::validate_u32_range(
            "pictures.post_capture_frames",
            self.post_capture_frames,
            0,
            300,
        )?;
        Ok(())
    }
}

/// Movie recording mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MovieMode {
    /// Record while a motion event is active.
    MotionTriggered,
    /// Record continuously while the camera is enabled.
    Continuous,
}

/// Movie encoder selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MovieCodec {
    /// Software H.264.
    #[serde(rename = "libx264")]
    Libx264,
    /// Software H.265.
    #[serde(rename = "libx265")]
    Libx265,
    /// VAAPI H.264 hardware encoder.
    #[serde(rename = "h264_vaapi")]
    H264Vaapi,
    /// V4L2 M2M H.264 hardware encoder.
    #[serde(rename = "h264_v4l2m2m")]
    H264V4l2m2m,
    /// Stream copy without re-encoding.
    #[serde(rename = "copy")]
    Copy,
}

/// Movie recording settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MoviesSettings {
    /// Whether movie recording is enabled.
    pub enabled: bool,
    /// Recording mode.
    pub mode: MovieMode,
    /// Encoder quality (1..=100).
    pub quality: u32,
    /// Video codec.
    pub codec: MovieCodec,
    /// Maximum length of a single movie in seconds (1..=3600).
    pub max_length_seconds: u32,
    /// Filename template (strftime-style, may contain `/` subpaths).
    pub filename_template: String,
    /// Days to keep movies (0 keeps forever).
    pub preserve_days: u32,
    /// Passthrough mode (`-c copy`, ignores transcoding settings).
    pub passthrough: bool,
}

impl Default for MoviesSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: MovieMode::MotionTriggered,
            quality: 75,
            codec: MovieCodec::Libx264,
            max_length_seconds: 60,
            filename_template: "%Y-%m-%d/%H-%M-%S".to_owned(),
            preserve_days: 0,
            passthrough: false,
        }
    }
}

impl MoviesSettings {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        validate::validate_u32_range("movies.quality", self.quality, 1, 100)?;
        validate::validate_u32_range(
            "movies.max_length_seconds",
            self.max_length_seconds,
            1,
            3600,
        )?;
        validate::validate_filename_template("movies.filename_template", &self.filename_template)?;
        validate::validate_u32_range("movies.preserve_days", self.preserve_days, 0, 3650)?;
        Ok(())
    }
}
