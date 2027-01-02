//! Async motion manager: per-camera 1 fps loops, manual events and state publication.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use chrono::Utc;
use chrono_tz::Tz;
use hub_capture::{CaptureManager, MotionStateUpdate};
use hub_core::{CameraConfig, Settings};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;

use crate::diff::{GrayFrame, decode_to_gray};
use crate::engine::{CameraCore, EventEndInfo, FrameOutcome, format_timestamp};
use crate::error::MotionError;
use crate::schedule::resolve_timezone;
use crate::traits::{MotionCapture, MotionEventStore, MotionSink};
use crate::types::{
    MotionEventEnd, MotionEventStart, MotionFrame, MotionMetadata, MotionMetadataFlags,
    MotionRuntimeState, NewMotionEvent, SnapshotReason, SnapshotRequest,
};

/// Runtime timing configuration for the motion manager and camera loops.
#[derive(Debug, Clone)]
pub struct MotionConfig {
    /// Target interval between analysis frames (default 1 second).
    pub tick_interval: Duration,
    /// Timeout for fetching one snapshot frame.
    pub frame_timeout: Duration,
    /// Grace period for stopping a camera loop during shutdown/sync.
    pub shutdown_timeout: Duration,
}

impl Default for MotionConfig {
    fn default() -> Self {
        Self {
            tick_interval: Duration::from_secs(1),
            frame_timeout: Duration::from_secs(5),
            shutdown_timeout: Duration::from_secs(5),
        }
    }
}

impl MotionConfig {
    fn normalized(mut self) -> Self {
        if self.tick_interval.is_zero() {
            self.tick_interval = Duration::from_millis(1);
        }
        if self.frame_timeout.is_zero() {
            self.frame_timeout = Duration::from_millis(1);
        }
        if self.shutdown_timeout.is_zero() {
            self.shutdown_timeout = Duration::from_millis(1);
        }
        self
    }
}

/// Cloneable manager handle for motion detection, event lifecycle and manual actions.
#[derive(Clone)]
pub struct MotionManager {
    inner: Arc<MotionInner>,
}

struct MotionInner {
    source: Arc<dyn MotionCapture>,
    store: Arc<dyn MotionEventStore>,
    sink: Arc<dyn MotionSink>,
    config: MotionConfig,
    cameras: Mutex<HashMap<u64, Arc<CameraRuntime>>>,
    ops: Mutex<()>,
    running: AtomicBool,
}

struct CameraRuntime {
    camera_id: u64,
    config: CameraConfig,
    timezone: Tz,
    core: Mutex<CameraCore>,
    transition: Mutex<()>,
    task: Mutex<Option<CameraTask>>,
}

struct CameraTask {
    shutdown: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl MotionManager {
    /// Creates a manager bound to a capture manager for snapshot reads and state updates.
    pub fn new(
        capture: Arc<CaptureManager>,
        store: Arc<dyn MotionEventStore>,
        sink: Arc<dyn MotionSink>,
        config: MotionConfig,
    ) -> Self {
        let source: Arc<dyn MotionCapture> = capture;
        Self::with_source(source, store, sink, config)
    }

    /// Creates a manager with an explicit [`MotionCapture`] implementation.
    pub fn with_source(
        source: Arc<dyn MotionCapture>,
        store: Arc<dyn MotionEventStore>,
        sink: Arc<dyn MotionSink>,
        config: MotionConfig,
    ) -> Self {
        Self {
            inner: Arc::new(MotionInner {
                source,
                store,
                sink,
                config: config.normalized(),
                cameras: Mutex::new(HashMap::new()),
                ops: Mutex::new(()),
                running: AtomicBool::new(false),
            }),
        }
    }

    /// Synchronizes configured cameras and settings; starts/stops loops according to `running`.
    pub async fn sync_cameras(
        &self,
        configs: &[CameraConfig],
        settings: &Settings,
    ) -> Result<(), MotionError> {
        let _ops = self.inner.ops.lock().await;
        validate_cameras(configs)?;
        let timezone = resolve_timezone(&settings.general.timezone);
        let desired: HashMap<u64, CameraConfig> = configs
            .iter()
            .map(|config| (config.id, config.clone()))
            .collect();
        let stale = self.take_stale_runtimes(&desired, timezone).await;
        let mut paused_by_id = HashMap::new();
        for runtime in stale {
            let paused = runtime.core.lock().await.explicit_paused();
            paused_by_id.insert(runtime.camera_id, paused);
            stop_runtime_task(&runtime, self.inner.config.shutdown_timeout).await;
        }
        let running = self.inner.running.load(Ordering::Acquire);
        let mut added = Vec::new();
        for (id, config) in &desired {
            let known = self.inner.cameras.lock().await.contains_key(id);
            if known {
                continue;
            }
            let mut core = CameraCore::new(config.clone(), timezone);
            if let Some(paused) = paused_by_id.get(id) {
                core.set_paused(*paused);
            }
            let runtime = Arc::new(CameraRuntime {
                camera_id: *id,
                config: config.clone(),
                timezone,
                core: Mutex::new(core),
                transition: Mutex::new(()),
                task: Mutex::new(None),
            });
            if running && config.enabled && config.motion.enabled {
                let task = self.spawn_loop(&runtime);
                *runtime.task.lock().await = Some(task);
            }
            added.push((*id, runtime));
        }
        if !added.is_empty() {
            let mut cameras = self.inner.cameras.lock().await;
            for (id, runtime) in added {
                cameras.insert(id, runtime);
            }
        }
        Ok(())
    }

    /// Enables loops for all synced enabled cameras with motion detection enabled.
    pub async fn start(&self) -> Result<(), MotionError> {
        let _ops = self.inner.ops.lock().await;
        self.inner.running.store(true, Ordering::Release);
        let runtimes: Vec<Arc<CameraRuntime>> =
            self.inner.cameras.lock().await.values().cloned().collect();
        for runtime in runtimes {
            if !runtime.config.enabled || !runtime.config.motion.enabled {
                continue;
            }
            let mut slot = runtime.task.lock().await;
            if slot.is_none() {
                *slot = Some(self.spawn_loop(&runtime));
            }
        }
        Ok(())
    }

    /// Stops all camera loops while retaining synced camera configuration and state.
    pub async fn shutdown(&self) {
        let _ops = self.inner.ops.lock().await;
        self.inner.running.store(false, Ordering::Release);
        let runtimes: Vec<Arc<CameraRuntime>> =
            self.inner.cameras.lock().await.values().cloned().collect();
        let timeout = self.inner.config.shutdown_timeout;
        futures_util::future::join_all(
            runtimes
                .iter()
                .map(|runtime| stop_runtime_task(runtime, timeout)),
        )
        .await;
    }

    /// Returns the current motion runtime state for a camera (default when unknown).
    pub async fn state(&self, camera_id: u64) -> MotionRuntimeState {
        let Some(runtime) = self.runtime_opt(camera_id).await else {
            return MotionRuntimeState::default();
        };
        let core = runtime.core.lock().await;
        core.runtime_state(Utc::now())
    }

    /// Sets or clears the explicit detection pause flag for a camera.
    pub async fn set_detection_paused(
        &self,
        camera_id: u64,
        paused: bool,
    ) -> Result<(), MotionError> {
        let runtime = self.runtime(camera_id).await?;
        let state = {
            let mut core = runtime.core.lock().await;
            core.set_paused(paused);
            core.runtime_state(Utc::now())
        };
        self.publish_state(&runtime, &state).await;
        Ok(())
    }

    /// Starts a manual event, or returns the active event id when one is already active.
    pub async fn trigger_manual_event(&self, camera_id: u64) -> Result<u64, MotionError> {
        let runtime = self.runtime(camera_id).await?;
        let snapshot = tokio::time::timeout(
            self.inner.config.frame_timeout,
            self.inner.source.get_snapshot(camera_id),
        )
        .await
        .map_err(|_| {
            MotionError::Timeout(format!("camera {camera_id} manual snapshot timed out"))
        })??;
        let jpeg = Bytes::from(snapshot);
        let _transition = runtime.transition.lock().await;
        if let Some(existing) = self.existing_event_id(&runtime).await? {
            return Ok(existing);
        }
        let result = self.start_manual_locked(&runtime, jpeg).await;
        self.publish_state_now(&runtime).await;
        result
    }

    /// Ends a manual event for a camera; a no-op when no manual event is active.
    pub async fn end_manual_event(&self, camera_id: u64) -> Result<(), MotionError> {
        let runtime = self.runtime(camera_id).await?;
        let transition = runtime.transition.lock().await;
        let ended_at = format_timestamp(Utc::now());
        let end = {
            let mut core = runtime.core.lock().await;
            core.finish_manual_event(ended_at)
        };
        let result = match end {
            Some(end) => self.finish_event_callbacks(&runtime, end).await,
            None => Ok(()),
        };
        drop(transition);
        self.publish_state_now(&runtime).await;
        result
    }

    async fn start_manual_locked(
        &self,
        runtime: &Arc<CameraRuntime>,
        jpeg: Bytes,
    ) -> Result<u64, MotionError> {
        let timestamp = format_timestamp(Utc::now());
        let metadata = MotionMetadata::auxiliary(true, &flags_for(runtime));
        {
            let mut core = runtime.core.lock().await;
            core.start_manual_event(timestamp.clone(), Instant::now());
        }
        let new_event = NewMotionEvent {
            camera_id: runtime.camera_id,
            started_at: timestamp.clone(),
            metadata: metadata.clone(),
        };
        let event_id = match self.inner.store.start_event(new_event).await {
            Ok(event_id) => event_id,
            Err(error) => {
                {
                    let mut core = runtime.core.lock().await;
                    core.cancel_active_event();
                }
                self.record_error(runtime, format!("store error: {error}"))
                    .await;
                return Err(error);
            }
        };
        {
            let mut core = runtime.core.lock().await;
            core.assign_event_id(event_id);
        }
        self.notify_manual_started(runtime, event_id, timestamp, jpeg, metadata)
            .await;
        Ok(event_id)
    }

    async fn notify_manual_started(
        &self,
        runtime: &Arc<CameraRuntime>,
        event_id: u64,
        timestamp: String,
        jpeg: Bytes,
        metadata: MotionMetadata,
    ) {
        let start = MotionEventStart {
            event_id,
            camera_id: runtime.camera_id,
            timestamp: timestamp.clone(),
            jpeg: jpeg.clone(),
            metadata: metadata.clone(),
        };
        if let Err(error) = self.inner.sink.on_event_start(start).await {
            self.record_error(runtime, format!("sink error: {error}"))
                .await;
        }
        let manual_pictures_enabled = runtime.core.lock().await.manual_picture_enabled();
        if !manual_pictures_enabled {
            return;
        }
        let request = SnapshotRequest {
            camera_id: runtime.camera_id,
            event_id: Some(event_id),
            timestamp,
            jpeg,
            reason: SnapshotReason::Manual,
            metadata,
        };
        if let Err(error) = self.inner.sink.on_snapshot_request(request).await {
            self.record_error(runtime, format!("sink error: {error}"))
                .await;
        }
    }

    async fn existing_event_id(
        &self,
        runtime: &Arc<CameraRuntime>,
    ) -> Result<Option<u64>, MotionError> {
        let core = runtime.core.lock().await;
        if !core.has_active_event() {
            return Ok(None);
        }
        core.active_event_id()
            .map(Some)
            .ok_or(MotionError::EventAlreadyActive(runtime.camera_id))
    }

    async fn finish_event_callbacks(
        &self,
        runtime: &Arc<CameraRuntime>,
        end: EventEndInfo,
    ) -> Result<(), MotionError> {
        let flags = flags_for(runtime);
        for frame in end.post_capture {
            let request = SnapshotRequest {
                camera_id: runtime.camera_id,
                event_id: end.event_id,
                timestamp: frame.timestamp,
                jpeg: frame.jpeg,
                reason: SnapshotReason::PostCapture,
                metadata: MotionMetadata::auxiliary(false, &flags),
            };
            if let Err(error) = self.inner.sink.on_snapshot_request(request).await {
                self.record_error(runtime, format!("sink error: {error}"))
                    .await;
            }
        }
        let Some(event_id) = end.event_id else {
            return Ok(());
        };
        let mut first_error = None;
        if let Err(error) = self.inner.store.end_event(event_id, &end.ended_at).await {
            self.record_error(runtime, format!("store error: {error}"))
                .await;
            first_error = Some(error);
        }
        let sink_end = MotionEventEnd {
            event_id,
            camera_id: runtime.camera_id,
            ended_at: end.ended_at,
            manual: end.manual,
        };
        if let Err(error) = self.inner.sink.on_event_end(sink_end).await {
            self.record_error(runtime, format!("sink error: {error}"))
                .await;
            if first_error.is_none() {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    async fn take_stale_runtimes(
        &self,
        desired: &HashMap<u64, CameraConfig>,
        timezone: Tz,
    ) -> Vec<Arc<CameraRuntime>> {
        let mut cameras = self.inner.cameras.lock().await;
        let stale_ids: Vec<u64> = cameras
            .iter()
            .filter_map(|(id, runtime)| match desired.get(id) {
                Some(config) if runtime.config == *config && runtime.timezone == timezone => None,
                _ => Some(*id),
            })
            .collect();
        stale_ids
            .into_iter()
            .filter_map(|id| cameras.remove(&id))
            .collect()
    }

    async fn runtime(&self, camera_id: u64) -> Result<Arc<CameraRuntime>, MotionError> {
        self.runtime_opt(camera_id)
            .await
            .ok_or(MotionError::CameraNotConfigured(camera_id))
    }

    async fn runtime_opt(&self, camera_id: u64) -> Option<Arc<CameraRuntime>> {
        self.inner.cameras.lock().await.get(&camera_id).cloned()
    }

    fn spawn_loop(&self, runtime: &Arc<CameraRuntime>) -> CameraTask {
        let (shutdown, shutdown_rx) = watch::channel(false);
        let manager = self.clone();
        let runtime = Arc::clone(runtime);
        let task = tokio::spawn(run_camera_loop(manager, runtime, shutdown_rx));
        CameraTask { shutdown, task }
    }

    async fn tick_camera(&self, runtime: &Arc<CameraRuntime>) {
        let now_utc = Utc::now();
        let now_instant = Instant::now();
        let paused = runtime.core.lock().await.is_effectively_paused(now_utc);
        if paused {
            self.tick_paused(runtime, now_utc, now_instant).await;
            return;
        }
        let fetched = tokio::time::timeout(
            self.inner.config.frame_timeout,
            self.inner.source.get_snapshot(runtime.camera_id),
        )
        .await;
        let bytes = match fetched {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(error)) => {
                self.record_error_and_publish(runtime, format!("capture failed: {error}"))
                    .await;
                return;
            }
            Err(_) => {
                self.record_error_and_publish(
                    runtime,
                    format!("camera {} snapshot timed out", runtime.camera_id),
                )
                .await;
                return;
            }
        };
        let gray = match decode_to_gray(&bytes) {
            Ok(gray) => gray,
            Err(error) => {
                self.record_error_and_publish(runtime, error.to_string())
                    .await;
                return;
            }
        };
        let jpeg = Bytes::from(bytes);
        let _transition = runtime.transition.lock().await;
        self.process_decoded(runtime, jpeg, &gray, now_utc, now_instant)
            .await;
    }

    async fn tick_paused(
        &self,
        runtime: &Arc<CameraRuntime>,
        now_utc: chrono::DateTime<Utc>,
        now_instant: Instant,
    ) {
        let _transition = runtime.transition.lock().await;
        let end = {
            let mut core = runtime.core.lock().await;
            core.housekeeping(now_utc, now_instant)
        };
        if let Some(end) = end {
            self.apply_event_end(runtime, end).await;
        }
        self.publish_state_now(runtime).await;
    }

    async fn process_decoded(
        &self,
        runtime: &Arc<CameraRuntime>,
        jpeg: Bytes,
        gray: &GrayFrame,
        now_utc: chrono::DateTime<Utc>,
        now_instant: Instant,
    ) {
        let outcome = {
            let mut core = runtime.core.lock().await;
            if core.is_effectively_paused(now_utc) {
                let end = core.housekeeping(now_utc, now_instant);
                drop(core);
                if let Some(end) = end {
                    self.apply_event_end(runtime, end).await;
                }
                self.publish_state_now(runtime).await;
                return;
            }
            core.process_frame(&jpeg, gray, now_utc, now_instant)
        };
        self.execute_outcome(runtime, &jpeg, outcome).await;
        self.publish_state_now(runtime).await;
    }

    async fn execute_outcome(
        &self,
        runtime: &Arc<CameraRuntime>,
        jpeg: &Bytes,
        outcome: FrameOutcome,
    ) {
        let mut event_id = outcome.motion_frame_event_id;
        let mut emit_snapshots = true;
        if outcome.start_event {
            match self.start_motion_event(runtime, jpeg, &outcome).await {
                Some(started) => {
                    event_id = Some(started);
                    self.emit_pre_capture(runtime, started, &outcome).await;
                }
                None => emit_snapshots = false,
            }
        }
        if let Some(frame_event_id) = outcome.motion_frame_event_id {
            let frame = MotionFrame {
                event_id: frame_event_id,
                camera_id: runtime.camera_id,
                timestamp: outcome.timestamp.clone(),
                jpeg: jpeg.clone(),
                metadata: outcome.metadata.clone(),
            };
            if let Err(error) = self.inner.sink.on_motion_frame(frame).await {
                self.record_error(runtime, format!("sink error: {error}"))
                    .await;
            }
        }
        if emit_snapshots {
            for reason in outcome.snapshots {
                let request = SnapshotRequest {
                    camera_id: runtime.camera_id,
                    event_id,
                    timestamp: outcome.timestamp.clone(),
                    jpeg: jpeg.clone(),
                    reason,
                    metadata: outcome.metadata.clone(),
                };
                if let Err(error) = self.inner.sink.on_snapshot_request(request).await {
                    self.record_error(runtime, format!("sink error: {error}"))
                        .await;
                }
            }
        }
        if let Some(end) = outcome.event_end {
            self.apply_event_end(runtime, end).await;
        }
    }

    async fn start_motion_event(
        &self,
        runtime: &Arc<CameraRuntime>,
        jpeg: &Bytes,
        outcome: &FrameOutcome,
    ) -> Option<u64> {
        let event = NewMotionEvent {
            camera_id: runtime.camera_id,
            started_at: outcome.timestamp.clone(),
            metadata: outcome.metadata.clone(),
        };
        match self.inner.store.start_event(event).await {
            Ok(event_id) => {
                {
                    let mut core = runtime.core.lock().await;
                    core.assign_event_id(event_id);
                }
                let start = MotionEventStart {
                    event_id,
                    camera_id: runtime.camera_id,
                    timestamp: outcome.timestamp.clone(),
                    jpeg: jpeg.clone(),
                    metadata: outcome.metadata.clone(),
                };
                if let Err(error) = self.inner.sink.on_event_start(start).await {
                    self.record_error(runtime, format!("sink error: {error}"))
                        .await;
                }
                Some(event_id)
            }
            Err(error) => {
                {
                    let mut core = runtime.core.lock().await;
                    core.cancel_active_event();
                    core.set_error(Some(error.to_string()));
                }
                tracing::warn!(
                    camera_id = runtime.camera_id,
                    error = %error,
                    "failed to start motion event"
                );
                None
            }
        }
    }

    async fn emit_pre_capture(
        &self,
        runtime: &Arc<CameraRuntime>,
        event_id: u64,
        outcome: &FrameOutcome,
    ) {
        let flags = flags_for(runtime);
        for frame in &outcome.pre_capture {
            let request = SnapshotRequest {
                camera_id: runtime.camera_id,
                event_id: Some(event_id),
                timestamp: frame.timestamp.clone(),
                jpeg: frame.jpeg.clone(),
                reason: SnapshotReason::PreCapture,
                metadata: MotionMetadata::auxiliary(false, &flags),
            };
            if let Err(error) = self.inner.sink.on_snapshot_request(request).await {
                self.record_error(runtime, format!("sink error: {error}"))
                    .await;
            }
        }
    }

    async fn apply_event_end(&self, runtime: &Arc<CameraRuntime>, end: EventEndInfo) {
        if let Err(error) = self.finish_event_callbacks(runtime, end).await {
            tracing::debug!(
                camera_id = runtime.camera_id,
                error = %error,
                "event end callback failed"
            );
        }
    }

    async fn record_error(&self, runtime: &Arc<CameraRuntime>, message: String) {
        tracing::warn!(camera_id = runtime.camera_id, error = %message, "motion error");
        let mut core = runtime.core.lock().await;
        core.set_error(Some(message));
    }

    async fn record_error_and_publish(&self, runtime: &Arc<CameraRuntime>, message: String) {
        {
            tracing::warn!(camera_id = runtime.camera_id, error = %message, "motion error");
            let mut core = runtime.core.lock().await;
            core.set_error(Some(message));
        }
        self.publish_state_now(runtime).await;
    }

    async fn publish_state_now(&self, runtime: &Arc<CameraRuntime>) {
        let state = {
            let core = runtime.core.lock().await;
            core.runtime_state(Utc::now())
        };
        self.publish_state(runtime, &state).await;
    }

    async fn publish_state(&self, runtime: &Arc<CameraRuntime>, state: &MotionRuntimeState) {
        let update = MotionStateUpdate {
            motion: state.motion_active,
            paused: state.paused,
            last_motion_at: state.last_motion_at.clone(),
            last_error: state.last_error.clone(),
        };
        if let Err(error) = self
            .inner
            .source
            .set_motion_state(runtime.camera_id, update)
            .await
        {
            tracing::debug!(
                camera_id = runtime.camera_id,
                error = %error,
                "failed to publish motion state to capture"
            );
        }
    }
}

async fn stop_runtime_task(runtime: &Arc<CameraRuntime>, timeout: Duration) {
    let task = runtime.task.lock().await.take();
    let Some(CameraTask { shutdown, mut task }) = task else {
        return;
    };
    let _ = shutdown.send(true);
    if tokio::time::timeout(timeout, &mut task).await.is_err() {
        task.abort();
        let _ = task.await;
    }
}

async fn run_camera_loop(
    manager: MotionManager,
    runtime: Arc<CameraRuntime>,
    mut shutdown: watch::Receiver<bool>,
) {
    let interval_duration = manager.inner.config.tick_interval;
    let mut interval = tokio::time::interval(interval_duration);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        if *shutdown.borrow() {
            break;
        }
        tokio::select! {
            biased;
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            _ = interval.tick() => {
                tokio::select! {
                    biased;
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            break;
                        }
                    }
                    _ = manager.tick_camera(&runtime) => {}
                }
            }
        }
    }
}

fn validate_cameras(configs: &[CameraConfig]) -> Result<(), MotionError> {
    let mut seen = HashSet::with_capacity(configs.len());
    for config in configs {
        if config.id == 0 {
            return Err(MotionError::InvalidConfig(
                "camera id must be greater than zero".to_owned(),
            ));
        }
        if !seen.insert(config.id) {
            return Err(MotionError::InvalidConfig(format!(
                "duplicate camera id {}",
                config.id
            )));
        }
        config
            .validate()
            .map_err(|error| MotionError::InvalidConfig(error.to_string()))?;
    }
    Ok(())
}

fn flags_for(runtime: &CameraRuntime) -> MotionMetadataFlags {
    MotionMetadataFlags {
        debug: runtime.config.motion.create_debug_media,
        show_changes: runtime.config.motion.show_changes,
        locate_motion: runtime.config.motion.locate_motion,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex as StdMutex;

    use futures_util::future::BoxFuture;
    use hub_capture::CaptureError;
    use hub_core::{MotionSettings, PictureMode, PicturesSettings};

    const JPEG_A: &[u8] = include_bytes!("../tests/fixtures/frame_a.jpg");
    const JPEG_PATTERN: &[u8] = include_bytes!("../tests/fixtures/frame_pattern.jpg");

    #[derive(Default)]
    struct FakeCapture {
        frames: StdMutex<VecDeque<Vec<u8>>>,
        state_updates: StdMutex<Vec<(u64, MotionStateUpdate)>>,
    }

    impl FakeCapture {
        fn new(frames: Vec<Vec<u8>>) -> Self {
            Self {
                frames: StdMutex::new(frames.into()),
                state_updates: StdMutex::new(Vec::new()),
            }
        }
    }

    impl MotionCapture for FakeCapture {
        fn get_snapshot<'a>(
            &'a self,
            _camera_id: u64,
        ) -> BoxFuture<'a, Result<Vec<u8>, CaptureError>> {
            Box::pin(async move {
                let mut frames = self.frames.lock().unwrap_or_else(|e| e.into_inner());
                if frames.len() > 1 {
                    return Ok(frames.pop_front().unwrap_or_default());
                }
                frames
                    .front()
                    .cloned()
                    .ok_or_else(|| CaptureError::Snapshot("no frames left".to_owned()))
            })
        }

        fn set_motion_state<'a>(
            &'a self,
            camera_id: u64,
            update: MotionStateUpdate,
        ) -> BoxFuture<'a, Result<(), CaptureError>> {
            Box::pin(async move {
                self.state_updates
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push((camera_id, update));
                Ok(())
            })
        }
    }

    #[derive(Default)]
    struct FakeStore {
        started: StdMutex<Vec<NewMotionEvent>>,
        ended: StdMutex<Vec<(u64, String)>>,
        next_id: StdMutex<u64>,
    }

    impl MotionEventStore for FakeStore {
        fn start_event<'a>(
            &'a self,
            event: NewMotionEvent,
        ) -> BoxFuture<'a, Result<u64, MotionError>> {
            Box::pin(async move {
                let mut next = self.next_id.lock().unwrap_or_else(|e| e.into_inner());
                *next += 1;
                let assigned = *next;
                drop(next);
                self.started
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(event);
                Ok(assigned)
            })
        }

        fn end_event<'a>(
            &'a self,
            event_id: u64,
            ended_at: &'a str,
        ) -> BoxFuture<'a, Result<(), MotionError>> {
            Box::pin(async move {
                self.ended
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push((event_id, ended_at.to_owned()));
                Ok(())
            })
        }
    }

    #[derive(Default)]
    struct FakeSink {
        starts: StdMutex<Vec<MotionEventStart>>,
        frames: StdMutex<Vec<MotionFrame>>,
        ends: StdMutex<Vec<MotionEventEnd>>,
        snapshots: StdMutex<Vec<SnapshotRequest>>,
    }

    impl MotionSink for FakeSink {
        fn on_event_start<'a>(
            &'a self,
            event: MotionEventStart,
        ) -> BoxFuture<'a, Result<(), MotionError>> {
            Box::pin(async move {
                self.starts
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(event);
                Ok(())
            })
        }

        fn on_motion_frame<'a>(
            &'a self,
            frame: MotionFrame,
        ) -> BoxFuture<'a, Result<(), MotionError>> {
            Box::pin(async move {
                self.frames
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(frame);
                Ok(())
            })
        }

        fn on_event_end<'a>(
            &'a self,
            event: MotionEventEnd,
        ) -> BoxFuture<'a, Result<(), MotionError>> {
            Box::pin(async move {
                self.ends
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(event);
                Ok(())
            })
        }

        fn on_snapshot_request<'a>(
            &'a self,
            request: SnapshotRequest,
        ) -> BoxFuture<'a, Result<(), MotionError>> {
            Box::pin(async move {
                self.snapshots
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(request);
                Ok(())
            })
        }
    }

    fn test_camera(mode: PictureMode) -> CameraConfig {
        let mut camera = CameraConfig {
            id: 1,
            enabled: true,
            ..CameraConfig::default()
        };
        camera.motion = MotionSettings {
            enabled: true,
            threshold_percent: 1.0,
            pixel_diff_threshold: 20,
            despeckle: false,
            minimum_motion_frames: 1,
            event_gap_seconds: 0,
            min_interval_seconds: 0,
            max_per_minute: 100,
            ..MotionSettings::default()
        };
        camera.pictures = PicturesSettings {
            enabled: true,
            mode,
            ..PicturesSettings::default()
        };
        camera
    }

    fn test_config() -> MotionConfig {
        MotionConfig {
            tick_interval: Duration::from_millis(5),
            frame_timeout: Duration::from_secs(1),
            shutdown_timeout: Duration::from_secs(1),
        }
    }

    #[tokio::test]
    async fn loop_records_motion_event_and_publishes_state() {
        let source = Arc::new(FakeCapture::new(vec![
            JPEG_A.to_vec(),
            JPEG_PATTERN.to_vec(),
            JPEG_A.to_vec(),
        ]));
        let store = Arc::new(FakeStore::default());
        let sink = Arc::new(FakeSink::default());
        let manager =
            MotionManager::with_source(source.clone(), store.clone(), sink.clone(), test_config());
        let camera = test_camera(PictureMode::Manual);
        manager
            .sync_cameras(&[camera], &Settings::default())
            .await
            .unwrap();
        manager.start().await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let started = !sink
                .starts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty();
            let ended = !store
                .ended
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty();
            if started && ended {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for motion event"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        manager.shutdown().await;
        let start_timestamp = {
            let starts = sink.starts.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(starts.len(), 1);
            assert_eq!(starts[0].camera_id, 1);
            assert_eq!(starts[0].event_id, 1);
            assert!(starts[0].metadata.changed_percent > 1.0);
            assert!(!starts[0].metadata.manual);
            starts[0].timestamp.clone()
        };
        {
            let ends = sink.ends.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(ends.len(), 1);
            assert_eq!(ends[0].event_id, 1);
            assert!(!ends[0].manual);
        }
        let state = manager.state(1).await;
        assert!(state.frames_processed > 0);
        {
            let updates = source
                .state_updates
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert!(
                updates
                    .iter()
                    .any(|(_, update)| update.last_motion_at == Some(start_timestamp.clone()))
            );
        }
    }

    #[tokio::test]
    async fn manual_event_snapshots_until_ended_and_reuses_active_event() {
        let source = Arc::new(FakeCapture::new(vec![JPEG_A.to_vec()]));
        let store = Arc::new(FakeStore::default());
        let sink = Arc::new(FakeSink::default());
        let manager = MotionManager::with_source(
            source.clone(),
            store.clone(),
            sink.clone(),
            MotionConfig::default(),
        );
        manager
            .sync_cameras(&[test_camera(PictureMode::Manual)], &Settings::default())
            .await
            .unwrap();
        let event_id = manager.trigger_manual_event(1).await.unwrap();
        assert_eq!(event_id, 1);
        assert_eq!(manager.trigger_manual_event(1).await.unwrap(), 1);
        assert!(manager.state(1).await.motion_active);
        {
            let starts = sink.starts.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(starts.len(), 1);
            assert!(starts[0].metadata.manual);
            let snapshots = sink.snapshots.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(snapshots.len(), 1);
            assert_eq!(snapshots[0].reason, SnapshotReason::Manual);
            assert_eq!(snapshots[0].event_id, Some(1));
        }
        manager.end_manual_event(1).await.unwrap();
        manager.end_manual_event(1).await.unwrap();
        assert!(!manager.state(1).await.motion_active);
        let ended = store.ended.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(ended.len(), 1);
        assert_eq!(ended[0].0, 1);
        let ends = sink.ends.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(ends.len(), 1);
        assert!(ends[0].manual);
    }

    #[tokio::test]
    async fn pause_flag_publishes_capture_state_and_survives_config_sync() {
        let source = Arc::new(FakeCapture::new(vec![JPEG_A.to_vec()]));
        let store = Arc::new(FakeStore::default());
        let sink = Arc::new(FakeSink::default());
        let manager = MotionManager::with_source(source.clone(), store, sink, test_config());
        let mut camera = test_camera(PictureMode::Manual);
        manager
            .sync_cameras(std::slice::from_ref(&camera), &Settings::default())
            .await
            .unwrap();
        manager.set_detection_paused(1, true).await.unwrap();
        assert!(manager.state(1).await.paused);
        {
            let updates = source
                .state_updates
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert!(updates.last().is_some_and(|(_, update)| update.paused));
        }
        camera.rotation = 180;
        manager
            .sync_cameras(&[camera], &Settings::default())
            .await
            .unwrap();
        assert!(manager.state(1).await.paused);
        manager.set_detection_paused(1, false).await.unwrap();
        assert!(!manager.state(1).await.paused);
    }

    #[tokio::test]
    async fn invalid_or_duplicate_cameras_are_rejected() {
        let source = Arc::new(FakeCapture::new(vec![JPEG_A.to_vec()]));
        let manager = MotionManager::with_source(
            source,
            Arc::new(FakeStore::default()),
            Arc::new(FakeSink::default()),
            test_config(),
        );
        let camera = test_camera(PictureMode::Manual);
        let result = manager
            .sync_cameras(&[camera.clone(), camera], &Settings::default())
            .await;
        assert!(matches!(result, Err(MotionError::InvalidConfig(_))));
        let mut zero_id = test_camera(PictureMode::Manual);
        zero_id.id = 0;
        assert!(matches!(
            manager.sync_cameras(&[zero_id], &Settings::default()).await,
            Err(MotionError::InvalidConfig(_))
        ));
        assert!(manager.state(99).await == MotionRuntimeState::default());
    }

    #[tokio::test]
    async fn disabled_cameras_do_not_run_loops() {
        let source = Arc::new(FakeCapture::new(vec![JPEG_A.to_vec()]));
        let manager = MotionManager::with_source(
            source.clone(),
            Arc::new(FakeStore::default()),
            Arc::new(FakeSink::default()),
            test_config(),
        );
        let mut disabled = test_camera(PictureMode::Manual);
        disabled.enabled = false;
        let mut motion_off = test_camera(PictureMode::Manual);
        motion_off.id = 2;
        motion_off.motion.enabled = false;
        manager
            .sync_cameras(&[disabled, motion_off], &Settings::default())
            .await
            .unwrap();
        manager.start().await.unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        manager.shutdown().await;
        assert_eq!(manager.state(1).await.frames_processed, 0);
        assert_eq!(manager.state(2).await.frames_processed, 0);
        assert!(
            source
                .state_updates
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
        );
    }
}
