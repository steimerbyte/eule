//! In-process JPEG decoding, 64x36 grayscale downscale and simple frame-diff detection.

use std::collections::HashSet;
use std::io::Cursor;

use hub_core::MotionSettings;
use jpeg_decoder::{Decoder, PixelFormat};

use crate::types::{ANALYSIS_HEIGHT, ANALYSIS_PIXELS, ANALYSIS_WIDTH};
use crate::{MotionBbox, MotionError};

/// Fraction of the motion threshold below which adjacent-frame changes count as stable.
const STABLE_FRACTION: f64 = 0.05;
/// Consecutive stable motion frames before the baseline adopts the current scene.
const STABLE_FRAMES_TO_REBASELINE: u32 = 2;
/// Maximum gain compensated by the illumination-normalized frame diff.
const MAX_ILLUMINATION_GAIN: f64 = 8.0;
/// Below this luminance variance the frame is treated as flat (offset-only fit).
const MIN_ILLUMINATION_VARIANCE: f64 = 16.0;
/// Automatic noise tuning never raises the noise floor by more than this offset.
const MAX_TUNED_NOISE_OFFSET: u32 = 64;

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
    previous: Option<GrayFrame>,
    stable_frames: u32,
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
            previous: None,
            stable_frames: 0,
            tuned_threshold,
            tuned_noise: settings.noise_level,
            consecutive_motion_frames: 0,
        }
    }

    /// Evaluates `frame` against the baseline, updating baseline and adaptive tuning.
    pub(crate) fn evaluate(&mut self, frame: &GrayFrame) -> DiffResult {
        let Some(baseline) = self.baseline.as_ref() else {
            self.adopt_baseline(frame);
            return DiffResult::empty(false, false);
        };
        let mean_baseline = mean_luma(&baseline.pixels, &self.masked);
        let mean_current = mean_luma(&frame.pixels, &self.masked);
        if self.light_switch_triggered(mean_baseline, mean_current) {
            self.adopt_baseline(frame);
            self.consecutive_motion_frames = 0;
            return DiffResult::empty(true, true);
        }
        let effective_noise = self.effective_noise();
        let changed = self.changed_mask(frame, baseline, effective_noise);
        let changed_count = changed.iter().filter(|&&value| value).count() as u32;
        let changed_percent = self.changed_percent(changed_count);
        let bbox = bbox_from_changed(&changed, frame.width, frame.height);
        if changed_percent > f64::from(self.settings.threshold_maximum) {
            self.adopt_baseline(frame);
            self.consecutive_motion_frames = 0;
            let mut result = DiffResult::empty(false, true);
            result.changed_percent = changed_percent;
            result.bbox = bbox;
            return result;
        }
        let motion = changed_percent > self.effective_threshold();
        if motion && self.persistent_change_settled(frame, effective_noise) {
            self.adopt_baseline(frame);
            self.consecutive_motion_frames = 0;
            return DiffResult {
                motion: false,
                motion_frames: 0,
                changed_percent,
                bbox,
                light_switch: false,
                suppressed: false,
            };
        }
        if motion {
            self.consecutive_motion_frames = self.consecutive_motion_frames.saturating_add(1);
            self.previous = Some(frame.clone());
        } else {
            self.consecutive_motion_frames = 0;
            self.adopt_baseline(frame);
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

    fn adopt_baseline(&mut self, frame: &GrayFrame) {
        self.baseline = Some(frame.clone());
        self.previous = Some(frame.clone());
        self.stable_frames = 0;
    }

    fn persistent_change_settled(&mut self, frame: &GrayFrame, noise: u32) -> bool {
        let stable = match self.previous.as_ref() {
            Some(previous) => {
                let changed = self.changed_mask(frame, previous, noise);
                let count = changed.iter().filter(|&&value| value).count() as u32;
                self.changed_percent(count) <= self.effective_threshold() * STABLE_FRACTION
            }
            None => false,
        };
        if stable {
            self.stable_frames = self.stable_frames.saturating_add(1);
        } else {
            self.stable_frames = 0;
        }
        stable && self.stable_frames >= STABLE_FRAMES_TO_REBASELINE
    }

    fn changed_mask(&self, frame: &GrayFrame, baseline: &GrayFrame, noise: u32) -> Vec<bool> {
        let pixel_threshold = self
            .settings
            .pixel_diff_threshold
            .saturating_add(noise)
            .min(255);
        let threshold = f64::from(pixel_threshold);
        let (gain, offset) = fit_illumination(baseline, frame, &self.masked);
        let mut changed = vec![false; ANALYSIS_PIXELS];
        for index in 0..ANALYSIS_PIXELS {
            if self.masked[index] {
                continue;
            }
            let predicted = gain * f64::from(baseline.pixels[index]) + offset;
            if (f64::from(frame.pixels[index]) - predicted).abs() > threshold {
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

    fn effective_noise(&self) -> u32 {
        if self.settings.noise_tune {
            self.tuned_noise
        } else {
            self.settings.noise_level
        }
    }

    fn update_tuning(&mut self, motion: bool, changed_count: u32) {
        let maximum = f64::from(self.settings.threshold_maximum);
        if self.settings.threshold_tune {
            let target = self.settings.threshold_percent.min(maximum);
            if motion {
                self.tuned_threshold *= 0.95;
            } else {
                self.tuned_threshold += (target - self.tuned_threshold) * 0.01;
            }
            self.tuned_threshold = self.tuned_threshold.clamp(target * 0.5, maximum);
        }
        if self.settings.noise_tune {
            let ceiling = self
                .settings
                .noise_level
                .saturating_add(MAX_TUNED_NOISE_OFFSET)
                .min(255);
            if motion || changed_count == 0 {
                self.tuned_noise = self
                    .tuned_noise
                    .saturating_sub(1)
                    .max(self.settings.noise_level);
            } else {
                self.tuned_noise = self.tuned_noise.saturating_add(1).min(ceiling);
            }
        }
    }
}

/// Fits a robust global affine luma mapping from baseline to current frame.
fn fit_illumination(baseline: &GrayFrame, frame: &GrayFrame, masked: &[bool]) -> (f64, f64) {
    let mut count = 0.0_f64;
    let mut sum_baseline = 0.0_f64;
    let mut sum_frame = 0.0_f64;
    let mut sum_baseline_sq = 0.0_f64;
    let mut sum_cross = 0.0_f64;
    for (index, &is_masked) in masked.iter().enumerate() {
        if is_masked {
            continue;
        }
        let baseline_luma = f64::from(baseline.pixels[index]);
        let frame_luma = f64::from(frame.pixels[index]);
        count += 1.0;
        sum_baseline += baseline_luma;
        sum_frame += frame_luma;
        sum_baseline_sq += baseline_luma * baseline_luma;
        sum_cross += baseline_luma * frame_luma;
    }
    if count < 2.0 {
        return (1.0, 0.0);
    }
    let mean_baseline = sum_baseline / count;
    let mean_frame = sum_frame / count;
    let variance = sum_baseline_sq / count - mean_baseline * mean_baseline;
    if variance <= MIN_ILLUMINATION_VARIANCE {
        return (1.0, mean_frame - mean_baseline);
    }
    let covariance = sum_cross / count - mean_baseline * mean_frame;
    let gain = (covariance / variance).clamp(0.0, MAX_ILLUMINATION_GAIN);
    (gain, mean_frame - gain * mean_baseline)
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

    fn checker_frame(width: u32, height: u32, low: u8, high: u8) -> GrayFrame {
        let mut frame = GrayFrame::solid(width, height, low);
        for y in 0..ANALYSIS_HEIGHT {
            for x in 0..ANALYSIS_WIDTH {
                if (x + y) % 2 == 0 {
                    frame.pixels[y * ANALYSIS_WIDTH + x] = high;
                }
            }
        }
        frame
    }

    fn textured_frame(width: u32, height: u32) -> GrayFrame {
        let mut frame = GrayFrame::solid(width, height, 0);
        for y in 0..ANALYSIS_HEIGHT {
            for x in 0..ANALYSIS_WIDTH {
                let mut value = 80 + ((x * 7 + y * 11) % 90) as u8;
                if x >= 44 && y < 14 {
                    value = 170;
                }
                if x < 16 && y >= 22 {
                    value = 40;
                }
                frame.pixels[y * ANALYSIS_WIDTH + x] = value;
            }
        }
        frame
    }

    fn scaled_frame(base: &GrayFrame, gain: f64, offset: f64) -> GrayFrame {
        let mut frame = base.clone();
        for pixel in &mut frame.pixels {
            *pixel = (f64::from(*pixel) * gain + offset).clamp(0.0, 255.0) as u8;
        }
        frame
    }

    fn moving_frame(x0: usize, y0: usize) -> GrayFrame {
        let mut frame = GrayFrame::solid(64, 36, 0);
        fill_region(&mut frame, x0, y0, x0 + 10, y0 + 8, 200);
        frame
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
    fn uniform_global_brightness_change_is_ignored() {
        let mut detector = MotionDetector::new(&settings());
        detector.evaluate(&GrayFrame::solid(64, 36, 50));
        let result = detector.evaluate(&GrayFrame::solid(64, 36, 150));
        assert!(!result.motion);
        assert_eq!(result.changed_percent, 0.0);
        assert!(result.bbox.is_none());
    }

    #[test]
    fn whole_frame_pattern_change_triggers_motion_with_full_bbox() {
        let mut detector = MotionDetector::new(&settings());
        detector.evaluate(&GrayFrame::solid(64, 36, 50));
        let result = detector.evaluate(&checker_frame(64, 36, 50, 200));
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
    fn auto_gain_exposure_ramps_and_flicker_are_normalized() {
        let mut detector = MotionDetector::new(&settings());
        let base = textured_frame(64, 36);
        detector.evaluate(&base);
        for (gain, offset) in [
            (1.2, 0.0),
            (1.0, 20.0),
            (1.2, 15.0),
            (0.8, 0.0),
            (0.65, 0.0),
        ] {
            let frame = scaled_frame(&base, gain, offset);
            let result = detector.evaluate(&frame);
            assert!(!result.motion, "gain {gain} offset {offset} triggered");
            assert_eq!(result.changed_percent, 0.0);
        }
        let bright = scaled_frame(&base, 1.25, 10.0);
        let dark = scaled_frame(&base, 0.8, -5.0);
        let mut flicker = MotionDetector::new(&settings());
        flicker.evaluate(&base);
        for frame in [&bright, &dark, &bright, &dark] {
            let result = flicker.evaluate(frame);
            assert!(!result.motion);
            assert_eq!(result.changed_percent, 0.0);
        }
    }

    #[test]
    fn compression_noise_below_pixel_threshold_is_ignored() {
        let mut detector = MotionDetector::new(&settings());
        let base = textured_frame(64, 36);
        detector.evaluate(&base);
        let mut noisy = base.clone();
        for (index, pixel) in noisy.pixels.iter_mut().enumerate() {
            let delta = (index % 9) as i32 - 4;
            *pixel = (i32::from(*pixel) + delta).clamp(0, 255) as u8;
        }
        let result = detector.evaluate(&noisy);
        assert!(!result.motion);
        assert_eq!(result.changed_percent, 0.0);
    }

    #[test]
    fn genuine_small_object_motion_triggers_with_bbox() {
        let mut config = settings();
        config.threshold_percent = 0.5;
        let mut detector = MotionDetector::new(&config);
        let base = textured_frame(64, 36);
        detector.evaluate(&base);
        let mut frame = base.clone();
        fill_region(&mut frame, 30, 12, 36, 18, 255);
        let result = detector.evaluate(&frame);
        assert!(result.motion);
        assert_eq!(result.motion_frames, 1);
        assert!((result.changed_percent - (36.0 / ANALYSIS_PIXELS as f64 * 100.0)).abs() < 0.01);
        assert_eq!(
            result.bbox,
            Some(MotionBbox {
                x: 30,
                y: 12,
                width: 6,
                height: 6
            })
        );
    }

    #[test]
    fn persistent_scene_change_rebaselines_after_stable_frames() {
        let mut config = settings();
        config.threshold_percent = 1.0;
        let mut detector = MotionDetector::new(&config);
        let base = textured_frame(64, 36);
        detector.evaluate(&base);
        let mut shifted = base.clone();
        fill_region(&mut shifted, 10, 8, 26, 20, 250);
        let first = detector.evaluate(&shifted);
        assert!(first.motion);
        assert_eq!(first.motion_frames, 1);
        let second = detector.evaluate(&shifted);
        assert!(second.motion);
        assert_eq!(second.motion_frames, 2);
        let third = detector.evaluate(&shifted);
        assert!(!third.motion);
        assert_eq!(third.motion_frames, 0);
        assert!(third.changed_percent > 1.0);
        let settled = detector.evaluate(&shifted);
        assert!(!settled.motion);
        assert_eq!(settled.changed_percent, 0.0);
    }

    #[test]
    fn moving_scene_is_not_rebaselined() {
        let mut config = settings();
        config.threshold_percent = 1.0;
        let mut detector = MotionDetector::new(&config);
        let base = textured_frame(64, 36);
        detector.evaluate(&base);
        let mut first = base.clone();
        fill_region(&mut first, 10, 8, 26, 20, 250);
        let mut second = base.clone();
        fill_region(&mut second, 12, 8, 28, 20, 250);
        assert!(detector.evaluate(&first).motion);
        let result = detector.evaluate(&second);
        assert!(result.motion);
        assert_eq!(result.motion_frames, 2);
        let result = detector.evaluate(&first);
        assert!(result.motion);
        assert_eq!(result.motion_frames, 3);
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
        let flash = checker_frame(64, 36, 0, 255);
        let suppressed = detector.evaluate(&flash);
        assert!(!suppressed.motion);
        assert!(suppressed.suppressed);
        assert!((suppressed.changed_percent - 100.0).abs() < 1e-9);
        let after_reset = detector.evaluate(&flash);
        assert!(!after_reset.motion);
        assert!(!after_reset.suppressed);
        assert_eq!(after_reset.changed_percent, 0.0);
    }

    #[test]
    fn motion_frames_counter_tracks_consecutive_frames() {
        let mut detector = MotionDetector::new(&settings());
        detector.evaluate(&GrayFrame::solid(64, 36, 0));
        assert_eq!(detector.evaluate(&moving_frame(10, 10)).motion_frames, 1);
        assert_eq!(detector.evaluate(&moving_frame(12, 10)).motion_frames, 2);
        assert_eq!(detector.evaluate(&moving_frame(14, 10)).motion_frames, 3);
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
        let mut frame = GrayFrame::solid(64, 36, 0);
        fill_region(&mut frame, 10, 10, 30, 24, 200);
        assert!(detector.evaluate(&frame).motion);
        assert!(detector.tuned_threshold < 10.0);
        assert!((detector.tuned_threshold - 9.5).abs() < 1e-9);
        for _ in 0..200 {
            detector.evaluate(&GrayFrame::solid(64, 36, 0));
        }
        assert!(detector.tuned_threshold > 9.5);
        assert!(detector.tuned_threshold <= 10.0);
    }

    #[test]
    fn threshold_tune_does_not_collapse_below_half_configured_threshold() {
        let mut config = settings();
        config.threshold_tune = true;
        config.threshold_percent = 10.0;
        config.threshold_maximum = 100;
        let mut detector = MotionDetector::new(&config);
        for _ in 0..500 {
            detector.update_tuning(true, 100);
        }
        assert!((detector.tuned_threshold - 5.0).abs() < 1e-9);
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
        assert_eq!(detector.tuned_noise, 0);
    }

    #[test]
    fn noise_tune_recovers_and_respects_ceiling() {
        let mut config = settings();
        config.noise_tune = true;
        config.noise_level = 5;
        config.pixel_diff_threshold = 25;
        config.threshold_percent = 100.0;
        let mut detector = MotionDetector::new(&config);
        for _ in 0..200 {
            detector.update_tuning(false, 10);
        }
        assert_eq!(detector.tuned_noise, 5 + MAX_TUNED_NOISE_OFFSET);
        for _ in 0..200 {
            detector.update_tuning(false, 0);
        }
        assert_eq!(detector.tuned_noise, 5);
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
