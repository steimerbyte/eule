//! Motion detection settings for the simple frame-diff engine.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{CoreError, validate};

/// Motion detection settings.
///
/// This is the adapted simple frame-diff engine configuration, not the Motion
/// daemon's option set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MotionSettings {
    /// Whether motion detection is enabled.
    pub enabled: bool,
    /// Percentage of changed pixels that triggers motion (0.0..=100.0).
    pub threshold_percent: f64,
    /// Per-pixel luminance difference threshold (0..=255).
    pub pixel_diff_threshold: u32,
    /// Noise floor level (0..=255).
    pub noise_level: u32,
    /// Light-switch compensation percentage (0..=100).
    pub light_switch_percent: u32,
    /// Enable despeckle filtering.
    pub despeckle: bool,
    /// Automatically tune the threshold.
    pub threshold_tune: bool,
    /// Automatically tune the noise level.
    pub noise_tune: bool,
    /// Upper bound for automatic threshold tuning (0..=100).
    pub threshold_maximum: u32,
    /// Minimum consecutive motion frames before an event starts (1..=100).
    pub minimum_motion_frames: u32,
    /// Gap in seconds that ends the current event (0..=3600).
    pub event_gap_seconds: u32,
    /// Minimum interval between motion events in seconds (0..=86400).
    pub min_interval_seconds: u32,
    /// Maximum events per rolling minute (1..=1000).
    pub max_per_minute: u32,
    /// Whether the mask grid is active.
    pub mask_enabled: bool,
    /// Mask grid columns (1..=128).
    pub mask_cols: u32,
    /// Mask grid rows (1..=128).
    pub mask_rows: u32,
    /// Masked cells as unique row-major indices (`row * mask_cols + col`).
    pub mask_cells: Vec<u32>,
    /// Render changed cells in the stream.
    pub show_changes: bool,
    /// Draw a box around the motion location.
    pub locate_motion: bool,
    /// Persist debug pictures/movies for motion events.
    pub create_debug_media: bool,
}

impl Default for MotionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_percent: 2.0,
            pixel_diff_threshold: 25,
            noise_level: 0,
            light_switch_percent: 0,
            despeckle: true,
            threshold_tune: false,
            noise_tune: false,
            threshold_maximum: 100,
            minimum_motion_frames: 1,
            event_gap_seconds: 10,
            min_interval_seconds: 5,
            max_per_minute: 30,
            mask_enabled: false,
            mask_cols: 32,
            mask_rows: 18,
            mask_cells: Vec::new(),
            show_changes: false,
            locate_motion: true,
            create_debug_media: false,
        }
    }
}

impl MotionSettings {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        validate::validate_f64_range(
            "motion.threshold_percent",
            self.threshold_percent,
            0.0,
            100.0,
        )?;
        validate::validate_u32_range(
            "motion.pixel_diff_threshold",
            self.pixel_diff_threshold,
            0,
            255,
        )?;
        validate::validate_u32_range("motion.noise_level", self.noise_level, 0, 255)?;
        validate::validate_u32_range(
            "motion.light_switch_percent",
            self.light_switch_percent,
            0,
            100,
        )?;
        validate::validate_u32_range("motion.threshold_maximum", self.threshold_maximum, 0, 100)?;
        validate::validate_u32_range(
            "motion.minimum_motion_frames",
            self.minimum_motion_frames,
            1,
            100,
        )?;
        validate::validate_u32_range("motion.event_gap_seconds", self.event_gap_seconds, 0, 3600)?;
        validate::validate_u32_range(
            "motion.min_interval_seconds",
            self.min_interval_seconds,
            0,
            86_400,
        )?;
        validate::validate_u32_range("motion.max_per_minute", self.max_per_minute, 1, 1000)?;
        validate::validate_u32_range("motion.mask_cols", self.mask_cols, 1, 128)?;
        validate::validate_u32_range("motion.mask_rows", self.mask_rows, 1, 128)?;
        self.validate_mask_cells()
    }

    fn validate_mask_cells(&self) -> Result<(), CoreError> {
        let cell_count = self
            .mask_cols
            .checked_mul(self.mask_rows)
            .ok_or_else(|| CoreError::validation("motion.mask_cells", "mask grid is too large"))?;
        if self.mask_cells.len() > cell_count as usize {
            return Err(CoreError::validation(
                "motion.mask_cells",
                format!("at most {cell_count} mask cells are allowed"),
            ));
        }
        let mut seen = HashSet::with_capacity(self.mask_cells.len());
        for (index, &cell) in self.mask_cells.iter().enumerate() {
            let field = format!("motion.mask_cells[{index}]");
            if cell >= cell_count {
                return Err(CoreError::validation(
                    field,
                    format!("cell index {cell} is outside the {cell_count}-cell grid"),
                ));
            }
            if !seen.insert(cell) {
                return Err(CoreError::validation(
                    field,
                    format!("duplicate mask cell index {cell}"),
                ));
            }
        }
        Ok(())
    }
}
