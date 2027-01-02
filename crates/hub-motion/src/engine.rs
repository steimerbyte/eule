//! Per-camera motion state machine: event lifecycle, pictures modes and buffers.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use bytes::Bytes;
use chrono::{DateTime, SecondsFormat, Utc};
use chrono_tz::Tz;
use hub_core::{CameraConfig, PictureMode};

use crate::diff::{GrayFrame, MotionDetector};
use crate::rate_limit::MotionRateLimiter;
use crate::schedule::schedule_active;
use crate::types::{MotionMetadata, MotionMetadataFlags, MotionRuntimeState, SnapshotReason};

/// Maximum bytes retained in the pre-capture or post-capture frame buffer.
const MAX_CAPTURE_BUFFER_BYTES: usize = 8 * 1024 * 1024;

/// A JPEG frame buffered for pre/post capture delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BufferedFrame {
    pub timestamp: String,
    pub jpeg: Bytes,
}

/// End-of-event info handed from the engine to the async store/sink executor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EventEndInfo {
    pub event_id: Option<u64>,
    pub manual: bool,
    pub ended_at: String,
    pub post_capture: Vec<BufferedFrame>,
}

/// Result of processing one decoded analysis frame.
#[derive(Debug, Clone)]
pub(crate) struct FrameOutcome {
    pub timestamp: String,
    pub metadata: MotionMetadata,
    pub start_event: bool,
    pub motion_frame_event_id: Option<u64>,
    pub snapshots: Vec<SnapshotReason>,
    pub pre_capture: Vec<BufferedFrame>,
    pub event_end: Option<EventEndInfo>,
}

struct ActiveEvent {
    event_id: Option<u64>,
    manual: bool,
    started_at: String,
    last_motion_at_instant: Instant,
    saved_one: bool,
    post_buffer: VecDeque<BufferedFrame>,
}

/// Synchronous per-camera motion core owned behind a mutex by the manager.
pub(crate) struct CameraCore {
    config: CameraConfig,
    timezone: Tz,
    detector: MotionDetector,
    rate_limiter: MotionRateLimiter,
    paused: bool,
    active_event: Option<ActiveEvent>,
    last_motion_at: Option<String>,
    last_error: Option<String>,
    frames_processed: u64,
    pre_buffer: VecDeque<BufferedFrame>,
    last_interval_at: Option<Instant>,
}

impl CameraCore {
    pub(crate) fn new(config: CameraConfig, timezone: Tz) -> Self {
        let detector = MotionDetector::new(&config.motion);
        let rate_limiter = MotionRateLimiter::new(
            config.motion.min_interval_seconds,
            config.motion.max_per_minute,
        );
        Self {
            config,
            timezone,
            detector,
            rate_limiter,
            paused: false,
            active_event: None,
            last_motion_at: None,
            last_error: None,
            frames_processed: 0,
            pre_buffer: VecDeque::new(),
            last_interval_at: None,
        }
    }

    pub(crate) fn metadata_flags(&self) -> MotionMetadataFlags {
        MotionMetadataFlags {
            debug: self.config.motion.create_debug_media,
            show_changes: self.config.motion.show_changes,
            locate_motion: self.config.motion.locate_motion,
        }
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub(crate) fn explicit_paused(&self) -> bool {
        self.paused
    }

    pub(crate) fn set_error(&mut self, error: Option<String>) {
        self.last_error = error;
    }

    pub(crate) fn is_effectively_paused(&self, now_utc: DateTime<Utc>) -> bool {
        self.paused || !schedule_active(&self.config.schedule, now_utc, self.timezone)
    }

    pub(crate) fn runtime_state(&self, now_utc: DateTime<Utc>) -> MotionRuntimeState {
        MotionRuntimeState {
            motion_active: self.active_event.is_some(),
            paused: self.is_effectively_paused(now_utc),
            last_motion_at: self.last_motion_at.clone(),
            last_error: self.last_error.clone(),
            frames_processed: self.frames_processed,
        }
    }

    pub(crate) fn has_active_event(&self) -> bool {
        self.active_event.is_some()
    }

    pub(crate) fn active_event_id(&self) -> Option<u64> {
        self.active_event.as_ref().and_then(|event| event.event_id)
    }

    pub(crate) fn active_event_is_manual(&self) -> bool {
        self.active_event.as_ref().is_some_and(|event| event.manual)
    }

    pub(crate) fn assign_event_id(&mut self, event_id: u64) {
        let started_at = match self.active_event.as_mut() {
            Some(event) if event.event_id.is_none() => {
                event.event_id = Some(event_id);
                Some(event.started_at.clone())
            }
            _ => None,
        };
        if let Some(started_at) = started_at {
            self.last_motion_at = Some(started_at);
        }
    }

    pub(crate) fn cancel_active_event(&mut self) {
        self.active_event = None;
    }

    pub(crate) fn start_manual_event(&mut self, started_at: String, now_instant: Instant) {
        self.active_event = Some(ActiveEvent {
            event_id: None,
            manual: true,
            started_at,
            last_motion_at_instant: now_instant,
            saved_one: true,
            post_buffer: VecDeque::new(),
        });
    }

    pub(crate) fn finish_manual_event(&mut self, ended_at: String) -> Option<EventEndInfo> {
        if !self.active_event_is_manual() {
            return None;
        }
        let event = self.active_event.take()?;
        Some(EventEndInfo {
            event_id: event.event_id,
            manual: true,
            ended_at,
            post_capture: Vec::new(),
        })
    }

    pub(crate) fn housekeeping(
        &mut self,
        now_utc: DateTime<Utc>,
        now_instant: Instant,
    ) -> Option<EventEndInfo> {
        let event = self.active_event.as_ref()?;
        if event.manual {
            return None;
        }
        let gap = Duration::from_secs(u64::from(self.config.motion.event_gap_seconds));
        if now_instant.saturating_duration_since(event.last_motion_at_instant) < gap {
            return None;
        }
        let event = self.active_event.take()?;
        Some(EventEndInfo {
            event_id: event.event_id,
            manual: false,
            ended_at: format_timestamp(now_utc),
            post_capture: event.post_buffer.into_iter().collect(),
        })
    }

    pub(crate) fn process_frame(
        &mut self,
        jpeg: &Bytes,
        frame: &GrayFrame,
        now_utc: DateTime<Utc>,
        now_instant: Instant,
    ) -> FrameOutcome {
        let timestamp = format_timestamp(now_utc);
        let diff = self.detector.evaluate(frame);
        let flags = self.metadata_flags();
        let metadata = MotionMetadata {
            changed_percent: diff.changed_percent,
            bbox: diff.bbox,
            manual: false,
            debug: flags.debug,
            show_changes: flags.show_changes,
            locate_motion: flags.locate_motion,
        };
        self.frames_processed = self.frames_processed.saturating_add(1);
        self.last_error = None;
        let mut outcome = FrameOutcome {
            timestamp: timestamp.clone(),
            metadata,
            start_event: false,
            motion_frame_event_id: None,
            snapshots: Vec::new(),
            pre_capture: Vec::new(),
            event_end: None,
        };
        if let Some(reason) = self.periodic_snapshot(now_instant) {
            outcome.snapshots.push(reason);
        }
        let minimum = self.config.motion.minimum_motion_frames.max(1);
        let trigger = diff.motion && diff.motion_frames >= minimum;
        match self.active_event.take() {
            Some(event) => {
                if let Some(kept) = self.process_active_event(
                    event,
                    &mut outcome,
                    jpeg,
                    diff.motion,
                    now_instant,
                    &timestamp,
                ) {
                    self.active_event = Some(kept);
                }
            }
            None => self.process_idle_event(&mut outcome, jpeg, trigger, now_instant, &timestamp),
        }
        outcome
    }

    fn process_active_event(
        &mut self,
        mut event: ActiveEvent,
        outcome: &mut FrameOutcome,
        jpeg: &Bytes,
        motion: bool,
        now_instant: Instant,
        timestamp: &str,
    ) -> Option<ActiveEvent> {
        if motion {
            event.last_motion_at_instant = now_instant;
            event.post_buffer.clear();
            outcome.motion_frame_event_id = event.event_id;
            if event.manual {
                outcome.metadata.manual = true;
            } else if let Some(reason) = self.snapshot_for_motion(event.saved_one, now_instant) {
                if reason == SnapshotReason::MotionTriggeredOne {
                    event.saved_one = true;
                }
                outcome.snapshots.push(reason);
            }
            return Some(event);
        }
        if !event.manual && self.post_capture_enabled() {
            let max_frames = self.config.pictures.post_capture_frames as usize;
            push_bounded(
                &mut event.post_buffer,
                BufferedFrame {
                    timestamp: timestamp.to_owned(),
                    jpeg: jpeg.clone(),
                },
                max_frames,
            );
        }
        let gap = Duration::from_secs(u64::from(self.config.motion.event_gap_seconds));
        let elapsed = now_instant.saturating_duration_since(event.last_motion_at_instant);
        if !event.manual && elapsed >= gap {
            let post_capture: Vec<BufferedFrame> = event.post_buffer.drain(..).collect();
            outcome.event_end = Some(EventEndInfo {
                event_id: event.event_id,
                manual: event.manual,
                ended_at: timestamp.to_owned(),
                post_capture,
            });
            return None;
        }
        Some(event)
    }

    fn process_idle_event(
        &mut self,
        outcome: &mut FrameOutcome,
        jpeg: &Bytes,
        trigger: bool,
        now_instant: Instant,
        timestamp: &str,
    ) {
        if trigger {
            let mut event = ActiveEvent {
                event_id: None,
                manual: false,
                started_at: timestamp.to_owned(),
                last_motion_at_instant: now_instant,
                saved_one: false,
                post_buffer: VecDeque::new(),
            };
            if let Some(reason) = self.snapshot_for_motion(false, now_instant) {
                if reason == SnapshotReason::MotionTriggeredOne {
                    event.saved_one = true;
                }
                outcome.snapshots.push(reason);
            }
            self.active_event = Some(event);
            outcome.start_event = true;
            outcome.pre_capture = self.pre_buffer.drain(..).collect();
        } else if self.pre_capture_enabled() {
            let max_frames = self.config.pictures.pre_capture_frames as usize;
            push_bounded(
                &mut self.pre_buffer,
                BufferedFrame {
                    timestamp: timestamp.to_owned(),
                    jpeg: jpeg.clone(),
                },
                max_frames,
            );
        }
    }

    fn periodic_snapshot(&mut self, now_instant: Instant) -> Option<SnapshotReason> {
        if !self.config.pictures.enabled {
            return None;
        }
        match self.config.pictures.mode {
            PictureMode::AllFrames => Some(SnapshotReason::AllFrames),
            PictureMode::Interval => {
                let interval =
                    Duration::from_secs(u64::from(self.config.pictures.interval_seconds.max(1)));
                let due = self
                    .last_interval_at
                    .is_none_or(|last| now_instant.saturating_duration_since(last) >= interval);
                if due {
                    self.last_interval_at = Some(now_instant);
                    Some(SnapshotReason::Interval)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn snapshot_for_motion(
        &mut self,
        saved_one: bool,
        now_instant: Instant,
    ) -> Option<SnapshotReason> {
        if !self.config.pictures.enabled {
            return None;
        }
        match self.config.pictures.mode {
            PictureMode::MotionTriggered => self
                .rate_limiter
                .try_acquire(now_instant)
                .then_some(SnapshotReason::MotionTriggered),
            PictureMode::MotionTriggeredOne => {
                if saved_one {
                    return None;
                }
                self.rate_limiter
                    .try_acquire(now_instant)
                    .then_some(SnapshotReason::MotionTriggeredOne)
            }
            _ => None,
        }
    }

    pub(crate) fn manual_picture_enabled(&self) -> bool {
        self.config.pictures.enabled && self.config.pictures.manual_snapshot
    }

    fn pre_capture_enabled(&self) -> bool {
        self.config.pictures.enabled
            && matches!(
                self.config.pictures.mode,
                PictureMode::MotionTriggered | PictureMode::MotionTriggeredOne
            )
            && self.config.pictures.pre_capture_frames > 0
    }

    fn post_capture_enabled(&self) -> bool {
        self.config.pictures.enabled
            && matches!(
                self.config.pictures.mode,
                PictureMode::MotionTriggered | PictureMode::MotionTriggeredOne
            )
            && self.config.pictures.post_capture_frames > 0
    }
}

fn push_bounded(buffer: &mut VecDeque<BufferedFrame>, frame: BufferedFrame, max_frames: usize) {
    if max_frames == 0 || frame.jpeg.len() > MAX_CAPTURE_BUFFER_BYTES {
        return;
    }
    let mut bytes: usize = buffer.iter().map(|item| item.jpeg.len()).sum();
    while buffer.len() >= max_frames {
        if let Some(removed) = buffer.pop_front() {
            bytes = bytes.saturating_sub(removed.jpeg.len());
        }
    }
    while bytes.saturating_add(frame.jpeg.len()) > MAX_CAPTURE_BUFFER_BYTES {
        let Some(removed) = buffer.pop_front() else {
            return;
        };
        bytes = bytes.saturating_sub(removed.jpeg.len());
    }
    buffer.push_back(frame);
}

/// Formats a UTC instant as RFC 3339 with second precision.
pub(crate) fn format_timestamp(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ANALYSIS_WIDTH;
    use hub_core::{
        CameraConfig, MotionSettings, PicturesSettings, ScheduleDays, ScheduleSettings,
    };

    fn base_config(mode: PictureMode) -> CameraConfig {
        CameraConfig {
            id: 1,
            motion: MotionSettings {
                threshold_percent: 1.0,
                pixel_diff_threshold: 20,
                despeckle: false,
                minimum_motion_frames: 1,
                event_gap_seconds: 10,
                min_interval_seconds: 0,
                max_per_minute: 1000,
                ..MotionSettings::default()
            },
            pictures: PicturesSettings {
                enabled: true,
                mode,
                pre_capture_frames: 0,
                post_capture_frames: 0,
                ..PicturesSettings::default()
            },
            ..CameraConfig::default()
        }
    }

    fn utc() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-30T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn frame(value: u8) -> GrayFrame {
        GrayFrame::solid(64, 36, value)
    }

    fn moving_frame(x0: usize) -> GrayFrame {
        let mut frame = GrayFrame::solid(64, 36, 0);
        for y in 0..8 {
            for x in x0..x0 + 10 {
                frame.pixels[y * ANALYSIS_WIDTH + x] = 200;
            }
        }
        frame
    }

    #[test]
    fn event_starts_after_minimum_frames_and_gap_ends_it() {
        let mut config = base_config(PictureMode::Manual);
        config.motion.minimum_motion_frames = 3;
        config.motion.event_gap_seconds = 5;
        let mut core = CameraCore::new(config, Tz::UTC);
        let t0 = Instant::now();
        let jpeg = Bytes::from_static(&[0xFF, 0xD8, 0xFF, 0xD9]);
        let first = core.process_frame(&jpeg, &frame(0), utc(), t0);
        assert!(!first.start_event);
        assert_eq!(first.metadata.changed_percent, 0.0);

        let second = core.process_frame(
            &jpeg,
            &moving_frame(4),
            utc(),
            t0 + Duration::from_millis(100),
        );
        assert!(second.metadata.changed_percent > 0.0);
        assert!(!second.start_event);
        let third = core.process_frame(
            &jpeg,
            &moving_frame(6),
            utc(),
            t0 + Duration::from_millis(200),
        );
        assert!(third.metadata.changed_percent > 0.0);
        assert!(!third.start_event);
        let fourth = core.process_frame(
            &jpeg,
            &moving_frame(8),
            utc(),
            t0 + Duration::from_millis(300),
        );
        assert!(fourth.start_event);
        assert!(core.has_active_event());
        core.assign_event_id(7);
        assert_eq!(core.last_motion_at.as_deref(), Some("2026-12-30T12:00:00Z"));

        let still = core.process_frame(&jpeg, &frame(0), utc(), t0 + Duration::from_secs(2));
        assert_eq!(still.metadata.changed_percent, 0.0);
        assert!(still.event_end.is_none());
        let end = core
            .housekeeping(utc(), t0 + Duration::from_secs(6))
            .expect("gap elapsed should end event");
        assert_eq!(end.event_id, Some(7));
        assert!(!core.has_active_event());
    }

    #[test]
    fn light_switch_frames_do_not_start_events() {
        let mut config = base_config(PictureMode::Manual);
        config.motion.light_switch_percent = 50;
        let mut core = CameraCore::new(config, Tz::UTC);
        let jpeg = Bytes::from_static(&[0xFF, 0xD8, 0xFF, 0xD9]);
        let t0 = Instant::now();
        core.process_frame(&jpeg, &frame(10), utc(), t0);
        let outcome = core.process_frame(&jpeg, &frame(220), utc(), t0 + Duration::from_secs(1));
        assert_eq!(outcome.metadata.changed_percent, 0.0);
        assert!(!outcome.start_event);
    }

    #[test]
    fn motion_triggered_rate_limit_and_one_mode() {
        let mut config = base_config(PictureMode::MotionTriggered);
        config.motion.min_interval_seconds = 5;
        let mut core = CameraCore::new(config, Tz::UTC);
        let jpeg = Bytes::from_static(&[0xFF, 0xD8, 0xFF, 0xD9]);
        let t0 = Instant::now();
        core.process_frame(&jpeg, &frame(0), utc(), t0);
        let start = core.process_frame(&jpeg, &moving_frame(4), utc(), t0 + Duration::from_secs(1));
        assert!(start.start_event);
        assert_eq!(start.snapshots, vec![SnapshotReason::MotionTriggered]);
        core.assign_event_id(1);
        let blocked =
            core.process_frame(&jpeg, &moving_frame(6), utc(), t0 + Duration::from_secs(3));
        assert!(blocked.snapshots.is_empty());
        let allowed =
            core.process_frame(&jpeg, &moving_frame(8), utc(), t0 + Duration::from_secs(6));
        assert_eq!(allowed.snapshots, vec![SnapshotReason::MotionTriggered]);

        let mut one_config = base_config(PictureMode::MotionTriggeredOne);
        one_config.motion.min_interval_seconds = 0;
        let mut one = CameraCore::new(one_config, Tz::UTC);
        one.process_frame(&jpeg, &frame(0), utc(), t0);
        let first = one.process_frame(&jpeg, &moving_frame(4), utc(), t0 + Duration::from_secs(1));
        assert_eq!(first.snapshots, vec![SnapshotReason::MotionTriggeredOne]);
        one.assign_event_id(2);
        let second = one.process_frame(&jpeg, &moving_frame(6), utc(), t0 + Duration::from_secs(2));
        assert!(second.snapshots.is_empty());
    }

    #[test]
    fn interval_all_frames_and_manual_picture_modes() {
        let jpeg = Bytes::from_static(&[0xFF, 0xD8, 0xFF, 0xD9]);
        let t0 = Instant::now();

        let mut interval_config = base_config(PictureMode::Interval);
        interval_config.pictures.interval_seconds = 60;
        let mut interval = CameraCore::new(interval_config, Tz::UTC);
        let first = interval.process_frame(&jpeg, &frame(0), utc(), t0);
        assert_eq!(first.snapshots, vec![SnapshotReason::Interval]);
        let early = interval.process_frame(&jpeg, &frame(0), utc(), t0 + Duration::from_secs(30));
        assert!(early.snapshots.is_empty());
        let due = interval.process_frame(&jpeg, &frame(0), utc(), t0 + Duration::from_secs(60));
        assert_eq!(due.snapshots, vec![SnapshotReason::Interval]);

        let mut all_config = base_config(PictureMode::AllFrames);
        let mut all = CameraCore::new(all_config.clone(), Tz::UTC);
        assert_eq!(
            all.process_frame(&jpeg, &frame(0), utc(), t0).snapshots,
            vec![SnapshotReason::AllFrames]
        );
        all_config.pictures.mode = PictureMode::Manual;
        let mut manual = CameraCore::new(all_config, Tz::UTC);
        assert!(
            manual
                .process_frame(&jpeg, &frame(0), utc(), t0)
                .snapshots
                .is_empty()
        );
    }

    #[test]
    fn pre_and_post_capture_frames_are_buffered_and_emitted() {
        let mut config = base_config(PictureMode::MotionTriggered);
        config.pictures.pre_capture_frames = 2;
        config.pictures.post_capture_frames = 2;
        config.motion.min_interval_seconds = 100;
        let mut core = CameraCore::new(config, Tz::UTC);
        let jpeg = Bytes::from_static(&[0xFF, 0xD8, 0xFF, 0xD9]);
        let t0 = Instant::now();
        core.process_frame(&jpeg, &frame(0), utc(), t0);
        core.process_frame(&jpeg, &frame(0), utc(), t0 + Duration::from_secs(1));
        core.process_frame(&jpeg, &frame(0), utc(), t0 + Duration::from_secs(2));
        assert_eq!(core.pre_buffer.len(), 2);
        let start = core.process_frame(&jpeg, &moving_frame(4), utc(), t0 + Duration::from_secs(3));
        assert!(start.start_event);
        assert_eq!(start.pre_capture.len(), 2);
        assert!(core.pre_buffer.is_empty());
        core.assign_event_id(3);
        let gap = core.process_frame(&jpeg, &frame(0), utc(), t0 + Duration::from_secs(4));
        assert!(gap.event_end.is_none());
        assert_eq!(
            core.active_event.as_ref().map(|e| e.post_buffer.len()),
            Some(1)
        );
        core.process_frame(&jpeg, &frame(0), utc(), t0 + Duration::from_secs(5));
        let end = core.housekeeping(utc(), t0 + Duration::from_secs(20));
        let end = end.expect("gap ends event");
        assert_eq!(end.post_capture.len(), 2);
    }

    #[test]
    fn persistent_scene_change_rebaselines_and_event_ends_after_gap() {
        let mut config = base_config(PictureMode::Manual);
        config.motion.event_gap_seconds = 10;
        let mut core = CameraCore::new(config, Tz::UTC);
        let jpeg = Bytes::from_static(&[0xFF, 0xD8, 0xFF, 0xD9]);
        let t0 = Instant::now();
        core.process_frame(&jpeg, &frame(0), utc(), t0);
        let moved = moving_frame(4);
        let start = core.process_frame(&jpeg, &moved, utc(), t0 + Duration::from_secs(1));
        assert!(start.start_event);
        core.assign_event_id(11);
        let quiet_stable = core.process_frame(&jpeg, &moved, utc(), t0 + Duration::from_secs(2));
        assert!(quiet_stable.metadata.changed_percent > 0.0);
        let settled = core.process_frame(&jpeg, &moved, utc(), t0 + Duration::from_secs(3));
        assert_eq!(settled.motion_frame_event_id, None);
        let still = core.process_frame(&jpeg, &moved, utc(), t0 + Duration::from_secs(4));
        assert_eq!(still.metadata.changed_percent, 0.0);
        let end = core
            .housekeeping(utc(), t0 + Duration::from_secs(12))
            .expect("gap elapsed should end event");
        assert_eq!(end.event_id, Some(11));
        assert!(!core.has_active_event());
    }

    #[test]
    fn manual_event_ignores_gap_and_ends_explicitly() {
        let config = base_config(PictureMode::MotionTriggered);
        let mut core = CameraCore::new(config, Tz::UTC);
        let now = utc();
        core.start_manual_event("2026-12-30T12:00:00Z".to_owned(), Instant::now());
        core.assign_event_id(9);
        assert!(core.has_active_event());
        assert!(core.active_event_is_manual());
        assert!(
            core.housekeeping(now, Instant::now() + Duration::from_secs(1000))
                .is_none()
        );
        let end = core
            .finish_manual_event("2026-12-30T12:05:00Z".to_owned())
            .expect("manual event ends");
        assert_eq!(end.event_id, Some(9));
        assert!(end.manual);
        assert!(!core.has_active_event());
        assert!(
            core.finish_manual_event("2026-12-30T12:06:00Z".to_owned())
                .is_none()
        );
    }

    #[test]
    fn schedule_gates_detection_and_state_reports_paused() {
        let mut config = base_config(PictureMode::Manual);
        let mut days = ScheduleDays::default();
        days.mon.push(["09:00".to_owned(), "17:00".to_owned()]);
        config.schedule = ScheduleSettings {
            enabled: true,
            mode: hub_core::ScheduleMode::During,
            days,
        };
        let core = CameraCore::new(config, Tz::UTC);
        // 2026-12-30 is Wednesday, not scheduled.
        assert!(core.is_effectively_paused(utc()));
        // Monday 2026-12-28 10:00 UTC is inside.
        let monday = DateTime::parse_from_rfc3339("2026-12-28T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert!(!core.is_effectively_paused(monday));
        assert!(core.runtime_state(utc()).paused);
    }
}
