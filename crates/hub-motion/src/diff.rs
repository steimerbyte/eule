//! In-process JPEG decoding, 64x36 grayscale downscale and simple frame-diff detection.

use std::collections::HashSet;
use std::io::Cursor;

use hub_core::MotionSettings;
use jpeg_decoder::{Decoder, PixelFormat};

use crate::types::{ANALYSIS_HEIGHT, ANALYSIS_PIXELS, ANALYSIS_WIDTH};
use crate::{MotionBbox, MotionError};

/// Downscaled 64x36 grayscale analysis frame plus original frame dimensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GrayFrame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[cfg(test)]
impl GrayFrame {
    pub(crate) fn solid(width: u32, height: u32, value: u8) -> Self {
        Self {
            width,
            height,
            pixels: vec![value; ANALYSIS_PIXELS],
        }
    }
}

/// Decodes a JPEG and downscales it to the fixed 64x36 grayscale analysis grid.
pub(crate) fn decode_to_gray(jpeg: &[u8]) -> Result<GrayFrame, MotionError> {
    let mut decoder = Decoder::new(Cursor::new(jpeg));
    let pixels = decoder
        .decode()
        .map_err(|error| MotionError::Decode(error.to_string()))?;
    let info = decoder
        .info()
        .ok_or_else(|| MotionError::Decode("JPEG metadata missing".to_owned()))?;
    let width = usize::from(info.width);
    let height = usize::from(info.height);
    if width == 0 || height == 0 {
        return Err(MotionError::Decode("JPEG has zero dimensions".to_owned()));
    }
    let luma = convert_to_luma(&pixels, info.pixel_format, width, height)?;
    Ok(downscale_luma(&luma, width, height))
}

fn convert_to_luma(
    pixels: &[u8],
    format: PixelFormat,
    width: usize,
    height: usize,
) -> Result<Vec<u8>, MotionError> {
    let count = width
        .checked_mul(height)
        .ok_or_else(|| MotionError::Decode("image dimensions overflow".to_owned()))?;
    let needed = count
        .checked_mul(format.pixel_bytes())
        .ok_or_else(|| MotionError::Decode("image buffer size overflow".to_owned()))?;
    if pixels.len() < needed {
        return Err(MotionError::Decode(format!(
            "decoded buffer too small: {} < {needed}",
            pixels.len()
        )));
    }
    let mut luma = Vec::with_capacity(count);
    match format {
        PixelFormat::L8 => luma.extend_from_slice(&pixels[..count]),
        PixelFormat::L16 => {
            for chunk in pixels[..needed].as_chunks::<2>().0 {
                let value = u16::from_ne_bytes([chunk[0], chunk[1]]);
                luma.push((value >> 8) as u8);
            }
        }
        PixelFormat::RGB24 => {
            for chunk in pixels[..needed].as_chunks::<3>().0 {
                luma.push(rgb_to_luma(chunk[0], chunk[1], chunk[2]));
            }
        }
        PixelFormat::CMYK32 => {
            for chunk in pixels[..needed].as_chunks::<4>().0 {
                luma.push(cmyk_to_luma(chunk[0], chunk[1], chunk[2], chunk[3]));
            }
        }
    }
    Ok(luma)
}

fn rgb_to_luma(red: u8, green: u8, blue: u8) -> u8 {
    let value = 77 * u32::from(red) + 150 * u32::from(green) + 29 * u32::from(blue);
    (value >> 8) as u8
}

fn cmyk_to_luma(cyan: u8, magenta: u8, yellow: u8, black: u8) -> u8 {
    let invert_black = u16::from(255 - black);
    let channel = |ink: u8| u32::from((u16::from(255 - ink) * invert_black) / 255);
    let red = channel(cyan);
    let green = channel(magenta);
    let blue = channel(yellow);
    ((77 * red + 150 * green + 29 * blue) >> 8) as u8
}

fn downscale_luma(luma: &[u8], width: usize, height: usize) -> GrayFrame {
    let x_bounds = axis_bounds(width, ANALYSIS_WIDTH);
    let y_bounds = axis_bounds(height, ANALYSIS_HEIGHT);
    let mut pixels = vec![0_u8; ANALYSIS_PIXELS];
    for (target_y, &(y_start, y_end)) in y_bounds.iter().enumerate() {
        for (target_x, &(x_start, x_end)) in x_bounds.iter().enumerate() {
            let mut sum = 0_u32;
            let mut count = 0_u32;
            for y in y_start..y_end {
                let row = y * width;
                for x in x_start..x_end {
                    sum += u32::from(luma[row + x]);
                    count += 1;
                }
            }
            let value = sum.checked_div(count).unwrap_or(0) as u8;
            pixels[target_y * ANALYSIS_WIDTH + target_x] = value;
        }
    }
    GrayFrame {
        width: width as u32,
        height: height as u32,
        pixels,
    }
}

fn axis_bounds(source: usize, target: usize) -> Vec<(usize, usize)> {
    (0..target)
        .map(|index| {
            let start = (index * source) / target;
            let end = (((index + 1) * source) / target).max(start + 1).min(source);
            (start, end)
        })
        .collect()
}

/// Result of evaluating one analysis frame against the current baseline.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DiffResult {
    /// Whether this frame shows motion after all filters.
    pub motion: bool,
    /// Consecutive motion-frame counter after this frame.
    pub motion_frames: u32,
    /// Percentage of unmasked analysis pixels that changed.
    pub changed_percent: f64,
    /// Bounding box of changed pixels in source frame coordinates.
    pub bbox: Option<MotionBbox>,
    /// Whether a global luminance jump reset the baseline.
    pub light_switch: bool,
    /// Whether `threshold_maximum` suppressed a large frame change.
    pub suppressed: bool,
}

impl DiffResult {
    fn empty(light_switch: bool, suppressed: bool) -> Self {
        Self {
            motion: false,
            motion_frames: 0,
            changed_percent: 0.0,
            bbox: None,
            light_switch,
            suppressed,
        }
    }
}

/// Stateful simple-diff detector for one camera.
pub(crate) struct MotionDetector {
    settings: MotionSettings,
    masked: Vec<bool>,
    active_pixels: u32,
    baseline: Option<GrayFrame>,
    tuned_threshold: f64,
    tuned_noise: u32,
    consecutive_motion_frames: u32,
}

impl MotionDetector {
    pub(crate) fn new(settings: &MotionSettings) -> Self {
        let masked = build_mask_map(settings);
        let active_pixels = masked.iter().filter(|&&value| !value).count() as u32;
        let maximum = f64::from(settings.threshold_maximum);
        let tuned_threshold = settings.threshold_percent.clamp(0.0, maximum);
        Self {
            settings: settings.clone(),
            masked,
            active_pixels,
            baseline: None,
            tuned_threshold,
            tuned_noise: settings.noise_level,
            consecutive_motion_frames: 0,
        }
    }

    /// Evaluates `frame` against the baseline, updating baseline and adaptive tuning.
    pub(crate) fn evaluate(&mut self, frame: &GrayFrame) -> DiffResult {
        let Some(baseline) = self.baseline.as_ref() else {
            self.baseline = Some(frame.clone());
            return DiffResult::empty(false, false);
        };
        let mean_baseline = mean_luma(&baseline.pixels, &self.masked);
        let mean_current = mean_luma(&frame.pixels, &self.masked);
        if self.light_switch_triggered(mean_baseline, mean_current) {
            self.baseline = Some(frame.clone());
            self.consecutive_motion_frames = 0;
            return DiffResult::empty(true, true);
        }
        let effective_noise = if self.settings.noise_tune {
            self.tuned_noise
        } else {
            self.settings.noise_level
        };
        let changed = self.changed_mask(frame, baseline, effective_noise);
        let changed_count = changed.iter().filter(|&&value| value).count() as u32;
        let changed_percent = self.changed_percent(changed_count);
        let bbox = bbox_from_changed(&changed, frame.width, frame.height);
        let maximum = f64::from(self.settings.threshold_maximum);
        if changed_percent > maximum {
            self.baseline = Some(frame.clone());
            self.consecutive_motion_frames = 0;
            let mut result = DiffResult::empty(false, true);
            result.changed_percent = changed_percent;
            result.bbox = bbox;
            return result;
        }
        let motion = changed_percent > self.effective_threshold();
        if motion {
            self.consecutive_motion_frames = self.consecutive_motion_frames.saturating_add(1);
        } else {
            self.consecutive_motion_frames = 0;
            self.baseline = Some(frame.clone());
        }
        self.update_tuning(motion, changed_count);
        DiffResult {
            motion,
            motion_frames: self.consecutive_motion_frames,
            changed_percent,
            bbox,
            light_switch: false,
            suppressed: false,
        }
    }

    fn changed_mask(&self, frame: &GrayFrame, baseline: &GrayFrame, noise: u32) -> Vec<bool> {
        let pixel_threshold = self
            .settings
            .pixel_diff_threshold
            .saturating_add(noise)
            .min(255);
        let mut changed = vec![false; ANALYSIS_PIXELS];
        for index in 0..ANALYSIS_PIXELS {
            if self.masked[index] {
                continue;
            }
            let difference = frame.pixels[index].abs_diff(baseline.pixels[index]);
            if u32::from(difference) > pixel_threshold {
                changed[index] = true;
            }
        }
        if self.settings.despeckle {
            despeckle(&mut changed);
        }
        changed
    }

    fn changed_percent(&self, changed_count: u32) -> f64 {
        if self.active_pixels == 0 {
            0.0
        } else {
            f64::from(changed_count) / f64::from(self.active_pixels) * 100.0
        }
    }

    fn light_switch_triggered(&self, mean_baseline: f64, mean_current: f64) -> bool {
        if self.settings.light_switch_percent == 0 {
            return false;
        }
        let delta_percent = (mean_current - mean_baseline).abs() / 255.0 * 100.0;
        delta_percent > f64::from(self.settings.light_switch_percent)
    }

    fn effective_threshold(&self) -> f64 {
        if self.settings.threshold_tune {
            self.tuned_threshold
        } else {
            self.settings.threshold_percent
        }
    }

    fn update_tuning(&mut self, motion: bool, changed_count: u32) {
        let maximum = f64::from(self.settings.threshold_maximum);
        if self.settings.threshold_tune {
            if motion {
                self.tuned_threshold *= 0.95;
            } else {
                let target = self.settings.threshold_percent.min(maximum);
                self.tuned_threshold += (target - self.tuned_threshold) * 0.01;
            }
            self.tuned_threshold = self.tuned_threshold.clamp(0.0, maximum);
        }
        if self.settings.noise_tune {
            if motion {
                self.tuned_noise = self
                    .tuned_noise
                    .saturating_sub(1)
                    .max(self.settings.noise_level);
            } else if changed_count > 0 {
                self.tuned_noise = self.tuned_noise.saturating_add(1);
            }
        }
    }
}

fn build_mask_map(settings: &MotionSettings) -> Vec<bool> {
    let mut masked = vec![false; ANALYSIS_PIXELS];
    if !settings.mask_enabled || settings.mask_cols == 0 || settings.mask_rows == 0 {
        return masked;
    }
    let cells: HashSet<u32> = settings.mask_cells.iter().copied().collect();
    for y in 0..ANALYSIS_HEIGHT {
        let row = (y as u32 * settings.mask_rows) / ANALYSIS_HEIGHT as u32;
        for x in 0..ANALYSIS_WIDTH {
            let column = (x as u32 * settings.mask_cols) / ANALYSIS_WIDTH as u32;
            let cell = row * settings.mask_cols + column;
            masked[y * ANALYSIS_WIDTH + x] = cells.contains(&cell);
        }
    }
    masked
}

fn mean_luma(pixels: &[u8], masked: &[bool]) -> f64 {
    let mut sum = 0_u64;
    let mut count = 0_u64;
    for (index, &value) in pixels.iter().enumerate() {
        if !masked[index] {
            sum += u64::from(value);
            count += 1;
        }
    }
    if count == 0 {
        0.0
    } else {
        sum as f64 / count as f64
    }
}

fn despeckle(changed: &mut [bool]) {
    let original = changed.to_vec();
    for y in 0..ANALYSIS_HEIGHT {
        for x in 0..ANALYSIS_WIDTH {
            let index = y * ANALYSIS_WIDTH + x;
            if !original[index] {
                continue;
            }
            let has_neighbor = neighbors(x, y).any(|(nx, ny)| original[ny * ANALYSIS_WIDTH + nx]);
            if !has_neighbor {
                changed[index] = false;
            }
        }
    }
}

fn neighbors(x: usize, y: usize) -> impl Iterator<Item = (usize, usize)> {
    let mut list = [(0_usize, 0_usize); 8];
    let mut count = 0;
    for dy in -1_i32..=1 {
        for dx in -1_i32..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let nx = x as i32 + dx;
            let ny = y as i32 + dy;
            if nx >= 0 && nx < ANALYSIS_WIDTH as i32 && ny >= 0 && ny < ANALYSIS_HEIGHT as i32 {
                list[count] = (nx as usize, ny as usize);
                count += 1;
            }
        }
    }
    list.into_iter().take(count)
}

fn bbox_from_changed(changed: &[bool], frame_width: u32, frame_height: u32) -> Option<MotionBbox> {
    let mut min_x = ANALYSIS_WIDTH;
    let mut max_x = 0_usize;
    let mut min_y = ANALYSIS_HEIGHT;
    let mut max_y = 0_usize;
    let mut any = false;
    for (index, &value) in changed.iter().enumerate() {
        if !value {
            continue;
        }
        any = true;
        let x = index % ANALYSIS_WIDTH;
        let y = index / ANALYSIS_WIDTH;
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    if !any {
        return None;
    }
    let width = frame_width.max(1);
    let height = frame_height.max(1);
    let x0 = ((min_x as u32) * width) / ANALYSIS_WIDTH as u32;
    let x1 = ((((max_x + 1) as u32) * width) / ANALYSIS_WIDTH as u32)
        .max(x0 + 1)
        .min(width);
    let y0 = ((min_y as u32) * height) / ANALYSIS_HEIGHT as u32;
    let y1 = ((((max_y + 1) as u32) * height) / ANALYSIS_HEIGHT as u32)
        .max(y0 + 1)
        .min(height);
    Some(MotionBbox {
        x: x0,
        y: y0,
        width: x1.saturating_sub(x0).max(1),
        height: y1.saturating_sub(y0).max(1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_core::MotionSettings;

    fn settings() -> MotionSettings {
        MotionSettings {
            threshold_percent: 2.0,
            pixel_diff_threshold: 25,
            despeckle: false,
            ..MotionSettings::default()
        }
    }

    fn fill_region(frame: &mut GrayFrame, x0: usize, y0: usize, x1: usize, y1: usize, value: u8) {
        for y in y0..y1 {
            for x in x0..x1 {
                frame.pixels[y * ANALYSIS_WIDTH + x] = value;
            }
        }
    }

    #[test]
    fn first_frame_is_baseline_and_identical_frame_has_no_motion() {
        let mut detector = MotionDetector::new(&settings());
        let frame = GrayFrame::solid(64, 36, 100);
        let first = detector.evaluate(&frame);
        assert!(!first.motion);
        assert_eq!(first.motion_frames, 0);
        let second = detector.evaluate(&frame);
        assert!(!second.motion);
        assert_eq!(second.changed_percent, 0.0);
        assert!(second.bbox.is_none());
    }

    #[test]
    fn whole_frame_change_triggers_motion_with_full_bbox() {
        let mut detector = MotionDetector::new(&settings());
        detector.evaluate(&GrayFrame::solid(64, 36, 50));
        let result = detector.evaluate(&GrayFrame::solid(64, 36, 150));
        assert!(result.motion);
        assert_eq!(result.motion_frames, 1);
        assert!((result.changed_percent - 100.0).abs() < 1e-9);
        assert_eq!(
            result.bbox,
            Some(MotionBbox {
                x: 0,
                y: 0,
                width: 64,
                height: 36
            })
        );
    }

    #[test]
    fn mask_cell_covers_two_by_two_analysis_pixels() {
        let mut config = settings();
        config.threshold_percent = 0.1;
        config.mask_enabled = true;
        config.mask_cols = 32;
        config.mask_rows = 18;
        config.mask_cells = vec![0];
        let mut detector = MotionDetector::new(&config);
        detector.evaluate(&GrayFrame::solid(64, 36, 50));
        let mut frame = GrayFrame::solid(64, 36, 50);
        fill_region(&mut frame, 0, 0, 2, 2, 250);
        let masked_only = detector.evaluate(&frame);
        assert!(!masked_only.motion);
        assert_eq!(masked_only.changed_percent, 0.0);
        let mut frame2 = frame.clone();
        fill_region(&mut frame2, 2, 0, 4, 2, 250);
        let visible = detector.evaluate(&frame2);
        assert!(visible.motion);
        assert_eq!(
            visible.bbox,
            Some(MotionBbox {
                x: 2,
                y: 0,
                width: 2,
                height: 2
            })
        );
    }

    #[test]
    fn noise_level_adds_to_pixel_diff_threshold() {
        let mut config = settings();
        config.pixel_diff_threshold = 20;
        config.noise_level = 10;
        config.threshold_percent = 0.0;
        let mut detector = MotionDetector::new(&config);
        detector.evaluate(&GrayFrame::solid(64, 36, 50));
        let mut at_threshold = GrayFrame::solid(64, 36, 50);
        fill_region(&mut at_threshold, 10, 10, 12, 12, 80); // diff == 30, not > 30
        let result = detector.evaluate(&at_threshold);
        assert!(!result.motion);
        assert_eq!(result.changed_percent, 0.0);
        let mut above = at_threshold.clone();
        fill_region(&mut above, 10, 10, 12, 12, 111); // diff == 31 against updated baseline
        let result = detector.evaluate(&above);
        assert!(result.motion);
        assert!(result.changed_percent > 0.0);
    }

    #[test]
    fn despeckle_drops_isolated_pixels_and_keeps_adjacent_pixels() {
        let mut config = settings();
        config.despeckle = true;
        config.threshold_percent = 0.05;
        let mut detector = MotionDetector::new(&config);
        detector.evaluate(&GrayFrame::solid(64, 36, 0));
        let mut isolated = GrayFrame::solid(64, 36, 0);
        isolated.pixels[10 * ANALYSIS_WIDTH + 10] = 200;
        let result = detector.evaluate(&isolated);
        assert!(!result.motion);
        assert_eq!(result.changed_percent, 0.0);

        let mut adjacent_detector = MotionDetector::new(&config);
        adjacent_detector.evaluate(&GrayFrame::solid(64, 36, 0));
        let mut adjacent = GrayFrame::solid(64, 36, 0);
        adjacent.pixels[10 * ANALYSIS_WIDTH + 10] = 200;
        adjacent.pixels[10 * ANALYSIS_WIDTH + 11] = 200;
        let result = adjacent_detector.evaluate(&adjacent);
        assert!(result.motion);
        assert!((result.changed_percent - (2.0 / ANALYSIS_PIXELS as f64 * 100.0)).abs() < 1e-9);
    }

    #[test]
    fn light_switch_suppresses_and_resets_baseline() {
        let mut config = settings();
        config.light_switch_percent = 50;
        let mut detector = MotionDetector::new(&config);
        detector.evaluate(&GrayFrame::solid(64, 36, 10));
        let jump = detector.evaluate(&GrayFrame::solid(64, 36, 200));
        assert!(!jump.motion);
        assert!(jump.light_switch);
        assert!(jump.suppressed);
        let stable = detector.evaluate(&GrayFrame::solid(64, 36, 200));
        assert!(!stable.motion);
        assert!(!stable.light_switch);
        let mut moved = GrayFrame::solid(64, 36, 200);
        fill_region(&mut moved, 0, 0, 10, 10, 50);
        let result = detector.evaluate(&moved);
        assert!(result.motion);
    }

    #[test]
    fn threshold_maximum_suppresses_large_changes() {
        let mut config = settings();
        config.threshold_percent = 1.0;
        config.threshold_maximum = 20;
        let mut detector = MotionDetector::new(&config);
        detector.evaluate(&GrayFrame::solid(64, 36, 0));
        let suppressed = detector.evaluate(&GrayFrame::solid(64, 36, 255));
        assert!(!suppressed.motion);
        assert!(suppressed.suppressed);
        assert!((suppressed.changed_percent - 100.0).abs() < 1e-9);
        let after_reset = detector.evaluate(&GrayFrame::solid(64, 36, 255));
        assert!(!after_reset.motion);
        assert!(!after_reset.suppressed);
        assert_eq!(after_reset.changed_percent, 0.0);
    }

    #[test]
    fn motion_frames_counter_tracks_consecutive_frames() {
        let mut detector = MotionDetector::new(&settings());
        detector.evaluate(&GrayFrame::solid(64, 36, 0));
        let moving = GrayFrame::solid(64, 36, 200);
        assert_eq!(detector.evaluate(&moving).motion_frames, 1);
        assert_eq!(detector.evaluate(&moving).motion_frames, 2);
        assert_eq!(detector.evaluate(&moving).motion_frames, 3);
        let still = detector.evaluate(&GrayFrame::solid(64, 36, 0));
        assert!(!still.motion);
        assert_eq!(still.motion_frames, 0);
    }

    #[test]
    fn threshold_tune_lowers_threshold_on_motion_and_recovers() {
        let mut config = settings();
        config.threshold_tune = true;
        config.threshold_percent = 10.0;
        config.threshold_maximum = 100;
        let mut detector = MotionDetector::new(&config);
        detector.evaluate(&GrayFrame::solid(64, 36, 0));
        assert!(detector.evaluate(&GrayFrame::solid(64, 36, 200)).motion);
        assert!(detector.tuned_threshold < 10.0);
        assert!((detector.tuned_threshold - 9.5).abs() < 1e-9);
        for _ in 0..200 {
            detector.evaluate(&GrayFrame::solid(64, 36, 0));
        }
        assert!(detector.tuned_threshold > 9.5);
        assert!(detector.tuned_threshold <= 10.0);
    }

    #[test]
    fn noise_tune_raises_noise_floor_on_small_changes() {
        let mut config = settings();
        config.pixel_diff_threshold = 25;
        config.noise_level = 0;
        config.noise_tune = true;
        config.threshold_percent = 50.0;
        let mut detector = MotionDetector::new(&config);
        detector.evaluate(&GrayFrame::solid(64, 36, 0));
        let mut first = GrayFrame::solid(64, 36, 0);
        fill_region(&mut first, 0, 0, 2, 2, 26);
        let result = detector.evaluate(&first);
        assert!(!result.motion);
        assert!(result.changed_percent > 0.0);
        assert_eq!(detector.tuned_noise, 1);
        let baseline = detector
            .baseline
            .clone()
            .unwrap_or_else(|| GrayFrame::solid(64, 36, 0));
        let mut third = baseline.clone();
        fill_region(
            &mut third,
            0,
            0,
            2,
            2,
            baseline.pixels[0].saturating_add(26),
        );
        let result = detector.evaluate(&third);
        assert_eq!(result.changed_percent, 0.0);
    }

    #[test]
    fn decode_to_gray_reads_jpeg_fixtures() {
        let black = decode_to_gray(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/frame_a.jpg"
        )))
        .expect("black fixture decodes");
        let white = decode_to_gray(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/frame_b.jpg"
        )))
        .expect("white fixture decodes");
        assert_eq!((black.width, black.height), (64, 36));
        assert_eq!((white.width, white.height), (64, 36));
        let masks = vec![false; ANALYSIS_PIXELS];
        let black_mean = mean_luma(&black.pixels, &masks);
        let white_mean = mean_luma(&white.pixels, &masks);
        assert!(black_mean < 8.0);
        assert!(white_mean > 247.0);
        assert!(white_mean - black_mean > 200.0);
    }

    #[test]
    fn decode_rejects_invalid_jpeg_bytes() {
        assert!(matches!(
            decode_to_gray(b"not a jpeg"),
            Err(MotionError::Decode(_))
        ));
    }

    #[test]
    fn downscale_averages_source_regions() {
        let width = 128;
        let height = 72;
        let mut luma = vec![0_u8; width * height];
        for y in (height / 2)..height {
            for x in 0..width {
                luma[y * width + x] = 255;
            }
        }
        let frame = downscale_luma(&luma, width, height);
        assert_eq!((frame.width, frame.height), (128, 72));
        for y in 0..ANALYSIS_HEIGHT {
            let expected = if y < ANALYSIS_HEIGHT / 2 { 0 } else { 255 };
            for x in 0..ANALYSIS_WIDTH {
                assert_eq!(frame.pixels[y * ANALYSIS_WIDTH + x], expected);
            }
        }
    }

    #[test]
    fn bbox_scales_to_source_frame_dimensions() {
        let mut config = settings();
        config.threshold_percent = 0.01;
        let mut detector = MotionDetector::new(&config);
        detector.evaluate(&GrayFrame::solid(640, 360, 0));
        let mut frame = GrayFrame::solid(640, 360, 0);
        fill_region(&mut frame, 10, 5, 12, 6, 200);
        let result = detector.evaluate(&frame);
        assert_eq!(
            result.bbox,
            Some(MotionBbox {
                x: 100,
                y: 50,
                width: 20,
                height: 10
            })
        );
    }
}
