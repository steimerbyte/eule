//! Per-camera movie recording for motion-triggered and continuous modes.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use hub_core::{
    CameraConfig, MediaItem, MediaKind, MovieCodec, MovieMode, MoviesSettings, OverlaySettings,
};
use tokio::process::Child;
use tokio::sync::{OwnedSemaphorePermit, watch};
use tokio::task::JoinHandle;

use crate::error::MediaError;
use crate::ffmpeg::{JobLimiter, spawn_movie_child, terminate_child};
use crate::ffmpeg_args::{FilterInputs, MovieJobSpec, build_movie_args, build_video_filters};
use crate::manager::MediaManager;
use crate::media_item::{build_media_item, mp4_duration_seconds};
use crate::paths::MediaPaths;
use crate::template::{RenderContext, render_media_rel_path};
use crate::util::{finalize_temp, lock_mutex, metadata_epoch_secs, temp_sibling};

const STOP_GRACE: Duration = Duration::from_secs(5);
const START_PERMIT_WAIT: Duration = Duration::from_secs(5);
const SEGMENT_PERMIT_WAIT: Duration = Duration::from_secs(10);
const STOP_JOIN_TIMEOUT: Duration = Duration::from_secs(20);
const RECENT_MOVIES_CAP: usize = 64;

/// Supplies the input stream URL for a camera (loopback stream or network URL).
pub trait StreamUrlProvider: Send + Sync {
    /// Returns the ffmpeg input URL for `camera_id`, or `None` when unavailable.
    fn stream_url(&self, camera_id: u64) -> Option<String>;
}

impl<F> StreamUrlProvider for F
where
    F: Fn(u64) -> Option<String> + Send + Sync,
{
    fn stream_url(&self, camera_id: u64) -> Option<String> {
        self(camera_id)
    }
}

/// Receives a callback after a movie has been finalized under `media_root`.
pub trait MovieEventSink: Send + Sync {
    /// Called with the camera id, absolute media file path and related event id.
    fn on_movie_saved(&self, camera_id: u64, path: &Path, event_id: Option<i64>);
}

impl<F> MovieEventSink for F
where
    F: Fn(u64, &Path, Option<i64>) + Send + Sync,
{
    fn on_movie_saved(&self, camera_id: u64, path: &Path, event_id: Option<i64>) {
        self(camera_id, path, event_id);
    }
}

/// Snapshot of an active recording for status queries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieStatus {
    /// Recording camera id.
    pub camera_id: u64,
    /// Recording mode.
    pub mode: MovieMode,
    /// Related motion event id, if any.
    pub event_id: Option<i64>,
}

#[derive(Debug, Clone)]
struct RecordingSpec {
    camera_id: u64,
    camera_name: String,
    rotation: u32,
    overlay: OverlaySettings,
    movies: MoviesSettings,
    post_capture_frames: u32,
    framerate: u32,
    source_url: String,
}

impl RecordingSpec {
    fn from_camera(config: &CameraConfig, source_url: String) -> Self {
        Self {
            camera_id: config.id,
            camera_name: config.name.clone(),
            rotation: config.rotation,
            overlay: config.overlay.clone(),
            movies: config.movies.clone(),
            post_capture_frames: config.pictures.post_capture_frames,
            framerate: config.framerate.max(1),
            source_url,
        }
    }

    fn post_capture_duration(&self) -> Duration {
        let seconds = f64::from(self.post_capture_frames) / f64::from(self.framerate.max(1));
        Duration::from_secs_f64(seconds.max(0.0))
    }

    fn fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.camera_id.hash(&mut hasher);
        self.camera_name.hash(&mut hasher);
        self.rotation.hash(&mut hasher);
        self.overlay.left.hash(&mut hasher);
        self.overlay.right.hash(&mut hasher);
        self.overlay.scale.hash(&mut hasher);
        self.movies.quality.hash(&mut hasher);
        self.movies.max_length_seconds.hash(&mut hasher);
        self.movies.filename_template.hash(&mut hasher);
        self.movies.passthrough.hash(&mut hasher);
        self.movies.preserve_days.hash(&mut hasher);
        codec_tag(self.movies.codec).hash(&mut hasher);
        mode_tag(self.movies.mode).hash(&mut hasher);
        self.source_url.hash(&mut hasher);
        hasher.finish()
    }
}

fn codec_tag(codec: MovieCodec) -> u8 {
    match codec {
        MovieCodec::Libx264 => 0,
        MovieCodec::Libx265 => 1,
        MovieCodec::H264Vaapi => 2,
        MovieCodec::H264V4l2m2m => 3,
        MovieCodec::Copy => 4,
    }
}

fn mode_tag(mode: MovieMode) -> u8 {
    match mode {
        MovieMode::MotionTriggered => 0,
        MovieMode::Continuous => 1,
    }
}

#[derive(Debug, Default)]
struct SessionControl {
    stop: bool,
    deadline: Option<Instant>,
    event_id: Option<i64>,
}

#[derive(Debug, Clone, Copy)]
struct ControlSnapshot {
    stop: bool,
    deadline: Option<Instant>,
    event_id: Option<i64>,
}

struct SessionEntry {
    session_id: u64,
    mode: MovieMode,
    fingerprint: u64,
    control: Arc<Mutex<SessionControl>>,
    wake: watch::Sender<u64>,
    join: Option<JoinHandle<()>>,
}

/// Shared recording session registry and recent-movie cache.
#[derive(Default)]
pub(crate) struct MovieRecorder {
    sessions: Mutex<HashMap<u64, SessionEntry>>,
    recent: Mutex<VecDeque<MediaItem>>,
    next_session_id: AtomicU64,
}

impl MovieRecorder {
    pub(crate) fn new() -> Self {
        Self::default()
    }
}

struct RecordingEnv {
    paths: MediaPaths,
    ffmpeg: PathBuf,
    limiter: JobLimiter,
    timezone: Tz,
    recorder: Arc<MovieRecorder>,
    sink: Option<Arc<dyn MovieEventSink>>,
    drawtext_available: bool,
    font_file: Option<PathBuf>,
}

struct SegmentOutput {
    rel_template: String,
    temp_path: PathBuf,
}

enum SegmentOutcome {
    ExitedSuccess,
    ExitedFailure,
    Stopped,
}

impl MediaManager {
    /// Starts a movie for the configured mode (`MotionTriggered` or `Continuous`).
    pub async fn start_movie(
        &self,
        config: &CameraConfig,
        event_id: Option<i64>,
    ) -> Result<bool, MediaError> {
        if !config.enabled || !config.movies.enabled {
            return Ok(false);
        }
        self.start_session(config, config.movies.mode, event_id)
            .await
    }

    /// Notifies the recorder that a motion event started for a motion-triggered camera.
    ///
    /// Extends an active recording instead of starting a second concurrent movie.
    pub async fn motion_event_started(
        &self,
        config: &CameraConfig,
        event_id: i64,
    ) -> Result<bool, MediaError> {
        if config.id == 0 {
            return Err(MediaError::invalid("camera_id must be positive"));
        }
        if !config.enabled
            || !config.movies.enabled
            || config.movies.mode != MovieMode::MotionTriggered
        {
            return Ok(false);
        }
        if self.extend_motion_session(config.id, event_id)? {
            return Ok(true);
        }
        self.start_session(config, MovieMode::MotionTriggered, Some(event_id))
            .await
    }

    /// Notifies the recorder that a motion event ended; stops after post-capture delay.
    pub async fn motion_event_ended(
        &self,
        config: &CameraConfig,
        event_id: i64,
    ) -> Result<bool, MediaError> {
        let entry = {
            let sessions = lock_mutex(&self.recorder.sessions)?;
            sessions
                .get(&config.id)
                .map(|entry| (entry.control.clone(), entry.wake.clone(), entry.mode))
        };
        let Some((control, wake, mode)) = entry else {
            return Ok(false);
        };
        if mode != MovieMode::MotionTriggered {
            return Ok(false);
        }
        let post_capture =
            RecordingSpec::from_camera(config, String::new()).post_capture_duration();
        let deadline = Instant::now()
            .checked_add(post_capture)
            .unwrap_or_else(Instant::now);
        let matches_event = {
            let mut guard = lock_mutex(&control)?;
            let matches = guard.event_id.is_none_or(|current| current == event_id);
            if matches && !guard.stop {
                guard.deadline = Some(deadline);
            }
            matches
        };
        if matches_event {
            bump_wake(&wake);
        }
        Ok(matches_event)
    }

    /// Starts a continuous recording when the camera is enabled and configured so.
    pub async fn start_continuous_recording(
        &self,
        config: &CameraConfig,
    ) -> Result<bool, MediaError> {
        if !config.enabled || !config.movies.enabled || config.movies.mode != MovieMode::Continuous
        {
            return Ok(false);
        }
        self.start_session(config, MovieMode::Continuous, None)
            .await
    }

    /// Stops the active movie for `camera_id` (if any) and waits for finalization.
    pub async fn stop_movie(&self, camera_id: u64) -> Result<(), MediaError> {
        let entry = {
            let mut sessions = lock_mutex(&self.recorder.sessions)?;
            sessions.remove(&camera_id)
        };
        let Some(mut entry) = entry else {
            return Ok(());
        };
        {
            let mut guard = lock_mutex(&entry.control)?;
            guard.stop = true;
        }
        bump_wake(&entry.wake);
        if let Some(join) = entry.join.take() {
            let abort = join.abort_handle();
            if tokio::time::timeout(STOP_JOIN_TIMEOUT, join).await.is_err() {
                abort.abort();
            }
        }
        Ok(())
    }

    /// Stops every active movie recording.
    pub async fn stop_all_movies(&self) -> Result<(), MediaError> {
        let camera_ids = self.recording_cameras();
        for camera_id in camera_ids {
            self.stop_movie(camera_id).await?;
        }
        Ok(())
    }

    /// Synchronizes recordings with camera configs (continuous start/stop/restart,
    /// stopping recordings of deleted, disabled or reconfigured cameras).
    pub async fn sync_cameras(&self, cameras: &[CameraConfig]) -> Result<(), MediaError> {
        let active = self.session_snapshot()?;
        let by_id: HashMap<u64, &CameraConfig> =
            cameras.iter().map(|camera| (camera.id, camera)).collect();
        let mut to_stop = Vec::new();
        for (camera_id, mode, fingerprint) in &active {
            match by_id.get(camera_id) {
                None => to_stop.push(*camera_id),
                Some(config) => {
                    if !config.enabled || !config.movies.enabled || config.movies.mode != *mode {
                        to_stop.push(*camera_id);
                    } else if *mode == MovieMode::Continuous
                        && let Ok(url) = self.resolve_stream_url(config)
                    {
                        let spec = RecordingSpec::from_camera(config, url);
                        if spec.fingerprint() != *fingerprint {
                            to_stop.push(*camera_id);
                        }
                    }
                }
            }
        }
        for camera_id in to_stop {
            self.stop_movie(camera_id).await?;
        }
        for config in cameras {
            if config.id == 0
                || !config.enabled
                || !config.movies.enabled
                || config.movies.mode != MovieMode::Continuous
            {
                continue;
            }
            if let Err(error) = self
                .start_session(config, MovieMode::Continuous, None)
                .await
            {
                tracing::warn!(
                    camera_id = config.id,
                    error = %error,
                    "failed to start continuous recording"
                );
            }
        }
        Ok(())
    }

    /// Returns true when a movie is currently being recorded for `camera_id`.
    pub fn is_recording(&self, camera_id: u64) -> bool {
        self.recorder
            .sessions
            .lock()
            .map(|sessions| sessions.contains_key(&camera_id))
            .unwrap_or(false)
    }

    /// Returns sorted camera ids with active recordings.
    pub fn recording_cameras(&self) -> Vec<u64> {
        let mut ids = self
            .recorder
            .sessions
            .lock()
            .map(|sessions| sessions.keys().copied().collect::<Vec<_>>())
            .unwrap_or_default();
        ids.sort_unstable();
        ids
    }

    /// Returns status information for an active recording.
    pub fn movie_status(&self, camera_id: u64) -> Option<MovieStatus> {
        let (mode, control) = {
            let sessions = self.recorder.sessions.lock().ok()?;
            let entry = sessions.get(&camera_id)?;
            (entry.mode, entry.control.clone())
        };
        let event_id = control.lock().ok().and_then(|guard| guard.event_id);
        Some(MovieStatus {
            camera_id,
            mode,
            event_id,
        })
    }

    /// Returns the most recently finalized movies (bounded to 64 entries).
    pub fn recent_movies(&self) -> Vec<MediaItem> {
        self.recorder
            .recent
            .lock()
            .map(|recent| recent.iter().cloned().collect())
            .unwrap_or_default()
    }

    async fn start_session(
        &self,
        config: &CameraConfig,
        mode: MovieMode,
        event_id: Option<i64>,
    ) -> Result<bool, MediaError> {
        if config.id == 0 {
            return Err(MediaError::invalid("camera_id must be positive"));
        }
        if !config.enabled || !config.movies.enabled {
            return Ok(false);
        }
        let url = self.resolve_stream_url(config)?;
        let spec = RecordingSpec::from_camera(config, url);
        let fingerprint = spec.fingerprint();
        let permit = self.limiter.acquire(START_PERMIT_WAIT).await?;
        let mut sessions = lock_mutex(&self.recorder.sessions)?;
        if sessions.contains_key(&config.id) {
            return Ok(false);
        }
        let session_id = self
            .recorder
            .next_session_id
            .fetch_add(1, Ordering::Relaxed);
        let control = Arc::new(Mutex::new(SessionControl {
            stop: false,
            deadline: None,
            event_id,
        }));
        let (wake, wake_rx) = watch::channel(0_u64);
        let font_file = crate::ffmpeg::find_font_file();
        let env = RecordingEnv {
            paths: self.paths.clone(),
            ffmpeg: self.ffmpeg.clone(),
            limiter: self.limiter.clone(),
            timezone: self.timezone()?,
            recorder: self.recorder.clone(),
            sink: self.movie_sink.clone(),
            drawtext_available: self.drawtext_available() && font_file.is_some(),
            font_file,
        };
        let task_control = control.clone();
        let join = tokio::spawn(async move {
            record_session_loop(env, spec, task_control, wake_rx, session_id, permit).await;
        });
        sessions.insert(
            config.id,
            SessionEntry {
                session_id,
                mode,
                fingerprint,
                control,
                wake,
                join: Some(join),
            },
        );
        Ok(true)
    }

    fn extend_motion_session(&self, camera_id: u64, event_id: i64) -> Result<bool, MediaError> {
        let target = {
            let sessions = lock_mutex(&self.recorder.sessions)?;
            sessions
                .get(&camera_id)
                .filter(|entry| entry.mode == MovieMode::MotionTriggered)
                .map(|entry| (entry.control.clone(), entry.wake.clone()))
        };
        let Some((control, wake)) = target else {
            return Ok(false);
        };
        {
            let mut guard = lock_mutex(&control)?;
            if guard.stop {
                return Ok(false);
            }
            guard.event_id = Some(event_id);
            guard.deadline = None;
        }
        bump_wake(&wake);
        Ok(true)
    }

    fn session_snapshot(&self) -> Result<Vec<(u64, MovieMode, u64)>, MediaError> {
        let sessions = lock_mutex(&self.recorder.sessions)?;
        Ok(sessions
            .iter()
            .map(|(camera_id, entry)| (*camera_id, entry.mode, entry.fingerprint))
            .collect())
    }

    fn resolve_stream_url(&self, config: &CameraConfig) -> Result<String, MediaError> {
        if let Some(provider) = &self.stream_provider
            && let Some(url) = provider.stream_url(config.id)
            && !url.trim().is_empty()
        {
            return Ok(url);
        }
        if !config.source_url.trim().is_empty() {
            return Ok(config.source_url.clone());
        }
        Err(MediaError::invalid(format!(
            "no stream URL available for camera {}",
            config.id
        )))
    }
}

async fn record_session_loop(
    env: RecordingEnv,
    spec: RecordingSpec,
    control: Arc<Mutex<SessionControl>>,
    mut wake: watch::Receiver<u64>,
    session_id: u64,
    first_permit: OwnedSemaphorePermit,
) {
    let mut pending_permit = Some(first_permit);
    loop {
        let snapshot = match read_control(&control) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                tracing::warn!(camera_id = spec.camera_id, error = %error, "recording control lock failed");
                break;
            }
        };
        if session_should_stop(&snapshot) {
            break;
        }
        let segment = match prepare_segment(&env, &spec, snapshot.event_id) {
            Ok(segment) => segment,
            Err(error) => {
                tracing::warn!(camera_id = spec.camera_id, error = %error, "failed to prepare movie segment");
                break;
            }
        };
        let permit = match take_or_acquire_permit(&env, &mut pending_permit).await {
            Ok(permit) => permit,
            Err(error) => {
                tracing::warn!(camera_id = spec.camera_id, error = %error, "movie segment could not acquire a job slot");
                break;
            }
        };
        let outcome = run_segment(&env, &spec, &segment, &control, &mut wake, permit).await;
        match outcome {
            Ok(SegmentOutcome::ExitedSuccess) => {
                finalize_segment(&env, &spec, &segment, &control);
            }
            Ok(SegmentOutcome::Stopped) => {
                finalize_segment(&env, &spec, &segment, &control);
                break;
            }
            Ok(SegmentOutcome::ExitedFailure) => {
                let _ = fs::remove_file(&segment.temp_path);
                tracing::warn!(camera_id = spec.camera_id, "ffmpeg movie segment failed");
                break;
            }
            Err(error) => {
                let _ = fs::remove_file(&segment.temp_path);
                tracing::warn!(camera_id = spec.camera_id, error = %error, "movie segment failed");
                break;
            }
        }
    }
    unregister_session(&env.recorder, spec.camera_id, session_id);
}

async fn take_or_acquire_permit(
    env: &RecordingEnv,
    pending: &mut Option<OwnedSemaphorePermit>,
) -> Result<OwnedSemaphorePermit, MediaError> {
    if let Some(permit) = pending.take() {
        return Ok(permit);
    }
    env.limiter.acquire(SEGMENT_PERMIT_WAIT).await
}

fn prepare_segment(
    env: &RecordingEnv,
    spec: &RecordingSpec,
    event_id: Option<i64>,
) -> Result<SegmentOutput, MediaError> {
    let timestamp = DateTime::<Utc>::from(SystemTime::now()).with_timezone(&env.timezone);
    let context = RenderContext {
        timestamp,
        camera_name: &spec.camera_name,
        camera_id: spec.camera_id,
        event_number: event_id,
        frame_number: None,
    };
    let rel_template = render_media_rel_path(
        spec.camera_id,
        MediaKind::Movies,
        &spec.movies.filename_template,
        &context,
    )?;
    let target_path = env.paths.resolve_writable(&rel_template)?;
    let temp_path = temp_sibling(&target_path);
    Ok(SegmentOutput {
        rel_template,
        temp_path,
    })
}

async fn run_segment(
    env: &RecordingEnv,
    spec: &RecordingSpec,
    segment: &SegmentOutput,
    control: &Arc<Mutex<SessionControl>>,
    wake: &mut watch::Receiver<u64>,
    permit: OwnedSemaphorePermit,
) -> Result<SegmentOutcome, MediaError> {
    let snapshot = read_control(control)?;
    let timestamp = DateTime::<Utc>::from(SystemTime::now()).with_timezone(&env.timezone);
    let context = RenderContext {
        timestamp,
        camera_name: &spec.camera_name,
        camera_id: spec.camera_id,
        event_number: snapshot.event_id,
        frame_number: None,
    };
    let filter = build_video_filters(&FilterInputs {
        rotation: spec.rotation,
        overlay: &spec.overlay,
        context: &context,
        drawtext_available: env.drawtext_available,
        font_file: env.font_file.as_deref(),
        bbox: None,
        draw_bbox: false,
    });
    let args = build_movie_args(&MovieJobSpec {
        input_url: &spec.source_url,
        output_path: &segment.temp_path,
        settings: &spec.movies,
        video_filter: filter.as_deref(),
    });
    let mut child = spawn_movie_child(&env.ffmpeg, &args, &env.paths.log_dir, spec.camera_id)?;
    let outcome = wait_segment(&mut child, control, wake).await;
    drop(permit);
    outcome
}

async fn wait_segment(
    child: &mut Child,
    control: &Arc<Mutex<SessionControl>>,
    wake: &mut watch::Receiver<u64>,
) -> Result<SegmentOutcome, MediaError> {
    loop {
        let snapshot = read_control(control)?;
        if snapshot.stop
            || snapshot
                .deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
        {
            terminate_child(child, STOP_GRACE).await?;
            return Ok(SegmentOutcome::Stopped);
        }
        let exit = match snapshot.deadline {
            Some(deadline) => {
                tokio::select! {
                    result = child.wait() => Some(result),
                    changed = wake.changed() => {
                        if changed.is_err() { None } else { continue; }
                    }
                    () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
                        terminate_child(child, STOP_GRACE).await?;
                        return Ok(SegmentOutcome::Stopped);
                    }
                }
            }
            None => {
                tokio::select! {
                    result = child.wait() => Some(result),
                    changed = wake.changed() => {
                        if changed.is_err() { None } else { continue; }
                    }
                }
            }
        };
        let Some(result) = exit else {
            terminate_child(child, STOP_GRACE).await?;
            return Ok(SegmentOutcome::Stopped);
        };
        let status = result.map_err(|error| {
            MediaError::ffmpeg(None, format!("waiting for movie ffmpeg failed: {error}"))
        })?;
        if status.success() {
            return Ok(SegmentOutcome::ExitedSuccess);
        }
        return Ok(SegmentOutcome::ExitedFailure);
    }
}

fn finalize_segment(
    env: &RecordingEnv,
    spec: &RecordingSpec,
    segment: &SegmentOutput,
    control: &Arc<Mutex<SessionControl>>,
) {
    let metadata = match fs::symlink_metadata(&segment.temp_path) {
        Ok(metadata) if metadata.file_type().is_file() && metadata.len() > 0 => metadata,
        _ => {
            let _ = fs::remove_file(&segment.temp_path);
            return;
        }
    };
    let final_rel = match env.paths.next_unique_rel(&segment.rel_template) {
        Ok(rel) => rel,
        Err(error) => {
            tracing::warn!(camera_id = spec.camera_id, error = %error, "movie path resolution failed");
            let _ = fs::remove_file(&segment.temp_path);
            return;
        }
    };
    let final_path = env.paths.absolute(&final_rel);
    if let Err(error) = finalize_temp(&segment.temp_path, &final_path) {
        tracing::warn!(camera_id = spec.camera_id, error = %error, "movie finalize failed");
        let _ = fs::remove_file(&segment.temp_path);
        return;
    }
    let event_id = read_control(control)
        .ok()
        .and_then(|snapshot| snapshot.event_id);
    let mtime = metadata.modified().map(metadata_epoch_secs).unwrap_or(0);
    let duration = mp4_duration_seconds(&final_path);
    let item = build_media_item(
        env.timezone,
        &final_rel,
        MediaKind::Movies,
        metadata.len(),
        mtime,
        duration,
    );
    push_recent(&env.recorder, item);
    if let Some(sink) = &env.sink {
        sink.on_movie_saved(spec.camera_id, &final_path, event_id);
    }
    tracing::info!(
        camera_id = spec.camera_id,
        path = %final_rel,
        event_id = ?event_id,
        "movie saved"
    );
}

fn push_recent(recorder: &Arc<MovieRecorder>, item: MediaItem) {
    if let Ok(mut recent) = recorder.recent.lock() {
        recent.push_back(item);
        while recent.len() > RECENT_MOVIES_CAP {
            recent.pop_front();
        }
    }
}

fn unregister_session(recorder: &Arc<MovieRecorder>, camera_id: u64, session_id: u64) {
    if let Ok(mut sessions) = recorder.sessions.lock()
        && let Some(entry) = sessions.get(&camera_id)
        && entry.session_id == session_id
    {
        sessions.remove(&camera_id);
    }
}

fn read_control(control: &Arc<Mutex<SessionControl>>) -> Result<ControlSnapshot, MediaError> {
    let guard = lock_mutex(control)?;
    Ok(ControlSnapshot {
        stop: guard.stop,
        deadline: guard.deadline,
        event_id: guard.event_id,
    })
}

fn session_should_stop(snapshot: &ControlSnapshot) -> bool {
    snapshot.stop
        || snapshot
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
}

fn bump_wake(wake: &watch::Sender<u64>) {
    wake.send_modify(|version| *version = version.wrapping_add(1));
}
