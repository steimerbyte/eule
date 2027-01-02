//! Capture manager: camera reconciliation, snapshots, streams, tests and discovery.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use hub_core::{CameraConfig, CameraState, CameraType, DiscoverDevice};
use tokio::process::Command;
use tokio::sync::{Mutex, OnceCell, watch};
use tokio::task::JoinHandle;

use crate::CaptureError;
use crate::MjpegStream;
use crate::ffmpeg::{DisplayRequest, probe_drawtext, render_display_snapshot, resolve_font_file};
use crate::framing::{Redactor, resolve_timezone};
use crate::network::{
    fetch_jpeg_url, network_snapshot, open_mjpeg_url_stream, open_network_stream,
};
use crate::ptz::PtzStore;
use crate::resources::CaptureLimits;
use crate::state::CameraShared;
use crate::types::{CaptureConfig, MotionStateUpdate, TestResult};
use crate::ustreamer::{
    discover_devices as discover_v4l2, local_port, parse_v4l2_formats, run_local_supervisor,
};
use crate::voice::VoiceStore;

const STDERR_LIMIT: usize = 300;

/// Cloneable handle to the camera capture subsystem.
#[derive(Clone)]
pub struct CaptureManager {
    pub(crate) inner: Arc<CaptureManagerInner>,
}

pub(crate) struct CaptureManagerInner {
    pub(crate) config: CaptureConfig,
    pub(crate) client: reqwest::Client,
    cameras: Mutex<HashMap<u64, Arc<CameraEntry>>>,
    ops: Mutex<()>,
    drawtext: OnceCell<bool>,
    limits: CaptureLimits,
    pub(crate) ptz: PtzStore,
    pub(crate) voice: Arc<VoiceStore>,
}

struct CameraEntry {
    config: CameraConfig,
    shared: Arc<CameraShared>,
    supervisor: Mutex<Option<LocalSupervisor>>,
}

struct LocalSupervisor {
    shutdown: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl CaptureManager {
    /// Creates a capture manager with resolved binaries and an HTTP client.
    pub fn new(mut config: CaptureConfig) -> Result<Self, CaptureError> {
        install_rustls_provider();
        config.ustreamer_bin = resolve_ustreamer_bin(&config.ustreamer_bin);
        if config.ffmpeg_bin.as_os_str().is_empty() {
            config.ffmpeg_bin = PathBuf::from("ffmpeg");
        }
        if config.v4l2_ctl_bin.as_os_str().is_empty() {
            config.v4l2_ctl_bin = PathBuf::from("v4l2-ctl");
        }
        if config.pactl_bin.as_os_str().is_empty() {
            config.pactl_bin = PathBuf::from("/usr/bin/pactl");
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .user_agent(concat!("camera-hub/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(config.stream_connect_timeout)
            .build()
            .map_err(|error| {
                CaptureError::InvalidConfig(format!("failed to build HTTP client: {error}"))
            })?;
        Ok(Self {
            inner: Arc::new(CaptureManagerInner {
                config,
                client,
                cameras: Mutex::new(HashMap::new()),
                ops: Mutex::new(()),
                drawtext: OnceCell::new(),
                limits: CaptureLimits::new(),
                ptz: PtzStore::new(),
                voice: Arc::new(VoiceStore::new()),
            }),
        })
    }

    /// Reconciles running camera runtimes against the enabled configuration list.
    pub async fn sync_cameras(&self, configs: &[CameraConfig]) -> Result<(), CaptureError> {
        let _ops = self.inner.ops.lock().await;
        validate_configs(configs, self.inner.config.port_base)?;
        let desired: HashMap<u64, CameraConfig> = configs
            .iter()
            .cloned()
            .map(|config| (config.id, config))
            .collect();
        let mut stopped = Vec::new();
        let mut keep_ids = HashSet::new();
        let mut removed_ids = Vec::new();
        {
            let mut map = self.inner.cameras.lock().await;
            let ids: Vec<u64> = map.keys().copied().collect();
            for id in ids {
                let keep = match (map.get(&id), desired.get(&id)) {
                    (Some(entry), Some(config)) => entry.config == *config,
                    _ => false,
                };
                if keep {
                    keep_ids.insert(id);
                } else if let Some(entry) = map.remove(&id) {
                    removed_ids.push(id);
                    stopped.push(entry);
                }
            }
        }
        self.stop_entries(stopped).await;
        self.refresh_removed_ptz(&removed_ids, &desired).await;
        self.refresh_removed_voice(&removed_ids, &desired).await;
        let mut new_entries = Vec::new();
        for config in desired.values() {
            if keep_ids.contains(&config.id) {
                continue;
            }
            match self.build_entry(config.clone()).await {
                Ok(entry) => new_entries.push(entry),
                Err(error) => {
                    tracing::error!(camera_id = config.id, "failed to build camera runtime");
                    self.stop_entries(new_entries).await;
                    return Err(error);
                }
            }
        }
        let mut map = self.inner.cameras.lock().await;
        for entry in new_entries {
            map.insert(entry.config.id, entry);
        }
        drop(map);
        for config in desired.values() {
            if !keep_ids.contains(&config.id) {
                self.apply_ptz_config(config).await;
                self.apply_voice_config(config).await;
            }
        }
        Ok(())
    }

    async fn refresh_removed_ptz(&self, removed_ids: &[u64], desired: &HashMap<u64, CameraConfig>) {
        for id in removed_ids {
            if desired.contains_key(id) {
                self.invalidate_ptz(*id).await;
            } else {
                self.remove_ptz_camera(*id).await;
            }
        }
    }

    /// Starts (or restarts) a single camera runtime from `config`.
    pub async fn start(&self, config: CameraConfig) -> Result<(), CaptureError> {
        let _ops = self.inner.ops.lock().await;
        validate_configs(std::slice::from_ref(&config), self.inner.config.port_base)?;
        let removed = {
            let mut map = self.inner.cameras.lock().await;
            if config.enabled && config.camera_type == CameraType::Local {
                self.check_device_claim_in_map(&map, &config)?;
            }
            map.remove(&config.id)
        };
        if let Some(entry) = removed {
            self.stop_entries(vec![entry]).await;
        }
        self.invalidate_ptz(config.id).await;
        self.apply_voice_config(&config).await;
        if !config.enabled {
            self.apply_ptz_config(&config).await;
            return Ok(());
        }
        let entry = self.build_entry(config.clone()).await?;
        self.inner
            .cameras
            .lock()
            .await
            .insert(entry.config.id, entry);
        self.apply_ptz_config(&config).await;
        Ok(())
    }

    /// Stops and removes one camera runtime.
    pub async fn stop(&self, camera_id: u64) -> Result<(), CaptureError> {
        let _ops = self.inner.ops.lock().await;
        let removed = self.inner.cameras.lock().await.remove(&camera_id);
        if let Some(entry) = removed {
            self.stop_entries(vec![entry]).await;
        }
        self.remove_ptz_camera(camera_id).await;
        self.remove_voice_camera(camera_id).await;
        Ok(())
    }

    /// Gracefully stops every camera runtime.
    pub async fn stop_all(&self) {
        let _ops = self.inner.ops.lock().await;
        let entries: Vec<Arc<CameraEntry>> = self
            .inner
            .cameras
            .lock()
            .await
            .drain()
            .map(|(_, entry)| entry)
            .collect();
        self.stop_entries(entries).await;
        self.clear_ptz().await;
        self.clear_voice().await;
    }

    pub(crate) async fn camera_known(&self, camera_id: u64) -> bool {
        self.inner.cameras.lock().await.contains_key(&camera_id)
    }

    /// Returns the merged capture/motion state for a camera (offline default if unknown).
    pub async fn state(&self, camera_id: u64) -> CameraState {
        let entry = self.inner.cameras.lock().await.get(&camera_id).cloned();
        let mut state = match entry {
            Some(entry) => entry.shared.public_state().await,
            None => CameraState::default(),
        };
        state.ptz = self.ptz_state(camera_id).await;
        state.voice = self.voice_state(camera_id).await;
        state
    }

    /// Applies the motion engine's runtime fields to a camera's state view.
    pub async fn set_motion_state(
        &self,
        camera_id: u64,
        update: MotionStateUpdate,
    ) -> Result<(), CaptureError> {
        let entry = self.entry(camera_id).await?;
        entry.shared.set_motion(update).await;
        Ok(())
    }

    /// Updates the movie-recording flag reported by [`CaptureManager::state`].
    pub async fn set_recording(&self, camera_id: u64, recording: bool) -> Result<(), CaptureError> {
        let entry = self.entry(camera_id).await?;
        entry.shared.set_recording(recording).await;
        Ok(())
    }

    /// Returns the raw current JPEG snapshot for a camera.
    pub async fn get_snapshot(&self, camera_id: u64) -> Result<Vec<u8>, CaptureError> {
        let entry = self.entry(camera_id).await?;
        if !entry.config.enabled {
            return Err(CaptureError::CameraDisabled(camera_id));
        }
        let result = self.capture_snapshot(&entry).await;
        let redactor = Redactor::from_config(&entry.config);
        match result {
            Ok(bytes) => {
                if entry.config.camera_type == CameraType::Local {
                    entry.shared.set_capture_error(None).await;
                } else {
                    entry.shared.set_online(true, None).await;
                }
                Ok(bytes)
            }
            Err(error) => {
                let message = redactor.clean(&error.to_string(), STDERR_LIMIT);
                let offline = CaptureError::Offline(camera_id, message.clone());
                if entry.config.camera_type == CameraType::Local {
                    entry.shared.set_capture_error(Some(message.clone())).await;
                } else {
                    entry.shared.set_online(false, Some(message.clone())).await;
                }
                tracing::warn!(camera_id, error = %message, "snapshot failed");
                Err(offline)
            }
        }
    }

    /// Returns a snapshot with rotation, optional resize and text overlays applied.
    pub async fn get_display_snapshot(
        &self,
        camera_id: u64,
        width: Option<u32>,
        height: Option<u32>,
    ) -> Result<Vec<u8>, CaptureError> {
        validate_display_size(width, height)?;
        let entry = self.entry(camera_id).await?;
        let _snapshot_permit = self.inner.limits.try_snapshot()?;
        let raw = self.get_snapshot(camera_id).await?;
        let drawtext = self.supports_drawtext().await;
        let has_overlay = drawtext
            && (!entry.config.overlay.left.is_empty() || !entry.config.overlay.right.is_empty());
        let needs_geometry = entry.config.rotation != 0 || width.is_some() || height.is_some();
        if !needs_geometry && !has_overlay {
            return Ok(raw);
        }
        let timezone = resolve_timezone(&self.inner.config.timezone);
        let now = chrono::Utc::now().with_timezone(&timezone);
        let font = resolve_font_file(self.inner.config.font_file.as_deref());
        let request = DisplayRequest {
            config: &entry.config,
            width,
            height,
            now,
            drawtext,
            ffmpeg_bin: &self.inner.config.ffmpeg_bin,
            font_file: font.as_deref(),
            timeout: self.inner.config.filter_timeout,
        };
        render_display_snapshot(&raw, &request).await
    }

    /// Opens a reframed MJPEG live stream for a camera.
    pub async fn open_stream(&self, camera_id: u64) -> Result<MjpegStream, CaptureError> {
        let entry = self.entry(camera_id).await?;
        if !entry.config.enabled {
            return Err(CaptureError::CameraDisabled(camera_id));
        }
        if !entry.config.streaming.enabled {
            return Err(CaptureError::Offline(
                camera_id,
                "live streaming is disabled for this camera".to_owned(),
            ));
        }
        let permits = self.inner.limits.try_stream(camera_id).await?;
        let timeout = self.inner.config.stream_connect_timeout;
        let result = match entry.config.camera_type {
            CameraType::Local => {
                let port = local_port(self.inner.config.port_base, camera_id)?;
                let url = format!("http://127.0.0.1:{port}/stream");
                open_mjpeg_url_stream(&self.inner.client, &url, Redactor::default(), timeout).await
            }
            CameraType::Netcam | CameraType::Mjpeg => {
                open_network_stream(
                    &self.inner.client,
                    &entry.config,
                    &self.inner.config.ffmpeg_bin,
                    timeout,
                )
                .await
            }
        };
        let stream = result.map_err(|error| {
            let redactor = Redactor::from_config(&entry.config);
            let message = redactor.clean(&error.to_string(), STDERR_LIMIT);
            tracing::warn!(camera_id, error = %message, "failed to open stream");
            CaptureError::Offline(camera_id, message)
        })?;
        Ok(stream.with_permits(permits))
    }

    /// Returns the loopback ustreamer stream URL for a local camera id.
    pub fn local_stream_url(&self, camera_id: u64) -> Result<String, CaptureError> {
        let port = local_port(self.inner.config.port_base, camera_id)?;
        Ok(format!("http://127.0.0.1:{port}/stream"))
    }

    /// Returns the configured local loopback port base.
    pub fn port_base(&self) -> u16 {
        self.inner.config.port_base
    }

    /// Probes a camera configuration without saving or mutating runtime state.
    pub async fn test_camera(&self, config: &CameraConfig) -> TestResult {
        if let Err(error) = config.validate() {
            return TestResult::failure(error.to_string());
        }
        match config.camera_type {
            CameraType::Local => self.test_local_camera(config).await,
            CameraType::Netcam | CameraType::Mjpeg => self.test_network_camera(config).await,
        }
    }

    /// Enumerates local V4L2 capture devices and their formats.
    pub async fn discover_devices(&self) -> Vec<DiscoverDevice> {
        discover_v4l2(&self.inner.config.v4l2_ctl_bin).await
    }

    /// Returns whether ffmpeg `drawtext` is available for display overlays.
    pub async fn supports_drawtext(&self) -> bool {
        if let Some(override_value) = self.inner.config.drawtext_available {
            return override_value;
        }
        *self
            .inner
            .drawtext
            .get_or_init(|| async {
                let available = probe_drawtext(
                    &self.inner.config.ffmpeg_bin,
                    self.inner.config.filter_timeout,
                )
                .await;
                if !available {
                    tracing::warn!(
                        ffmpeg = %self.inner.config.ffmpeg_bin.display(),
                        "ffmpeg drawtext filter unavailable; display overlays are skipped"
                    );
                }
                available
            })
            .await
    }

    async fn entry(&self, camera_id: u64) -> Result<Arc<CameraEntry>, CaptureError> {
        self.inner
            .cameras
            .lock()
            .await
            .get(&camera_id)
            .cloned()
            .ok_or(CaptureError::CameraNotFound(camera_id))
    }

    async fn capture_snapshot(&self, entry: &Arc<CameraEntry>) -> Result<Vec<u8>, CaptureError> {
        let timeout = self.inner.config.snapshot_timeout;
        match entry.config.camera_type {
            CameraType::Local => {
                let port = local_port(self.inner.config.port_base, entry.config.id)?;
                let url = format!("http://127.0.0.1:{port}/snapshot");
                fetch_jpeg_url(&self.inner.client, &url, &Redactor::default(), timeout).await
            }
            CameraType::Netcam | CameraType::Mjpeg => {
                network_snapshot(
                    &self.inner.client,
                    &entry.config,
                    &self.inner.config.ffmpeg_bin,
                    timeout,
                )
                .await
            }
        }
    }

    async fn build_entry(&self, config: CameraConfig) -> Result<Arc<CameraEntry>, CaptureError> {
        let shared = Arc::new(CameraShared::new());
        let supervisor = if config.enabled && config.camera_type == CameraType::Local {
            let port = local_port(self.inner.config.port_base, config.id)?;
            let (shutdown, receiver) = watch::channel(false);
            let task = tokio::spawn(run_local_supervisor(
                self.inner.client.clone(),
                self.inner.config.clone(),
                config.clone(),
                port,
                shared.clone(),
                receiver,
            ));
            Some(LocalSupervisor { shutdown, task })
        } else {
            if config.enabled {
                shared.set_online(true, None).await;
            }
            None
        };
        Ok(Arc::new(CameraEntry {
            config,
            shared,
            supervisor: Mutex::new(supervisor),
        }))
    }

    async fn stop_entries(&self, entries: Vec<Arc<CameraEntry>>) {
        let stop_timeout = self
            .inner
            .config
            .stop_grace
            .saturating_add(Duration::from_secs(2));
        let tasks = entries.iter().map(|entry| stop_entry(entry, stop_timeout));
        let _ = join_all(tasks).await;
    }

    fn check_device_claim_in_map(
        &self,
        map: &HashMap<u64, Arc<CameraEntry>>,
        config: &CameraConfig,
    ) -> Result<(), CaptureError> {
        let mut camera_ids: Vec<u64> = map
            .values()
            .filter(|entry| {
                entry.config.id != config.id
                    && entry.config.enabled
                    && entry.config.camera_type == CameraType::Local
                    && entry.config.device == config.device
            })
            .map(|entry| entry.config.id)
            .collect();
        if camera_ids.is_empty() {
            return Ok(());
        }
        camera_ids.push(config.id);
        camera_ids.sort_unstable();
        Err(CaptureError::DuplicateDevice {
            device: config.device.clone(),
            camera_ids,
        })
    }

    async fn test_local_camera(&self, config: &CameraConfig) -> TestResult {
        if let Err(error) = std::fs::metadata(&config.device) {
            return TestResult::failure(format!(
                "device {} is not accessible: {error}",
                config.device
            ));
        }
        let output = match probe_v4l2_formats(
            &self.inner.config.v4l2_ctl_bin,
            &config.device,
            self.inner.config.test_timeout,
        )
        .await
        {
            V4l2Probe::TimedOut => return TestResult::failure("v4l2-ctl probe timed out"),
            V4l2Probe::Unavailable(error) => {
                return TestResult::success(format!(
                    "device {} exists (v4l2-ctl unavailable: {error})",
                    config.device
                ));
            }
            V4l2Probe::Output(output) => output,
        };
        if output.status.success() {
            let formats = parse_v4l2_formats(&String::from_utf8_lossy(&output.stdout));
            let message = if formats.is_empty() {
                format!("V4L2 device {} reachable", config.device)
            } else {
                format!(
                    "V4L2 device {} exposes {} format(s)",
                    config.device,
                    formats.len()
                )
            };
            return TestResult::success(message);
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let lowered = stderr.to_ascii_lowercase();
        if lowered.contains("busy")
            || lowered.contains("temporarily unavailable")
            || lowered.contains("in use")
        {
            return TestResult::success(format!(
                "V4L2 device {} exists (currently in use)",
                config.device
            ));
        }
        let message = stderr
            .trim()
            .chars()
            .take(STDERR_LIMIT - 32)
            .collect::<String>();
        if message.is_empty() {
            TestResult::failure(format!("v4l2-ctl exited with {}", output.status))
        } else {
            TestResult::failure(format!("v4l2-ctl failed: {message}"))
        }
    }

    async fn test_network_camera(&self, config: &CameraConfig) -> TestResult {
        if config.source_url.is_empty() {
            return TestResult::failure("source_url is required for a network camera");
        }
        let timeout = self.inner.config.test_timeout;
        let redactor = Redactor::from_config(config);
        match config.camera_type {
            CameraType::Mjpeg => {
                match crate::network::fetch_http_snapshot(&self.inner.client, config, timeout).await
                {
                    Ok(_) => TestResult::success("MJPEG source reachable (JPEG frame received)"),
                    Err(http_error) => {
                        let url = crate::framing::build_source_url(config);
                        match crate::ffmpeg::run_ffmpeg_snapshot(
                            &self.inner.config.ffmpeg_bin,
                            config,
                            &url,
                            timeout,
                        )
                        .await
                        {
                            Ok(_) => TestResult::success("MJPEG source reachable via ffmpeg"),
                            Err(ffmpeg_error) => {
                                let combined = format!("{http_error}; ffmpeg: {ffmpeg_error}");
                                TestResult::failure(redactor.clean(&combined, STDERR_LIMIT))
                            }
                        }
                    }
                }
            }
            CameraType::Netcam => {
                let url = crate::framing::build_source_url(config);
                match crate::ffmpeg::run_ffmpeg_snapshot(
                    &self.inner.config.ffmpeg_bin,
                    config,
                    &url,
                    timeout,
                )
                .await
                {
                    Ok(_) => TestResult::success("network camera source reachable via ffmpeg"),
                    Err(error) => {
                        TestResult::failure(redactor.clean(&error.to_string(), STDERR_LIMIT))
                    }
                }
            }
            CameraType::Local => TestResult::failure("local camera is not a network source"),
        }
    }
}

async fn stop_entry(entry: &Arc<CameraEntry>, timeout: Duration) {
    let supervisor = entry.supervisor.lock().await.take();
    if let Some(LocalSupervisor { shutdown, mut task }) = supervisor {
        let _ = shutdown.send(true);
        if tokio::time::timeout(timeout, &mut task).await.is_err() {
            task.abort();
            let _ = task.await;
        }
    }
    entry.shared.set_online(false, None).await;
}

enum V4l2Probe {
    Output(std::process::Output),
    TimedOut,
    Unavailable(std::io::Error),
}

async fn probe_v4l2_formats(bin: &Path, device: &str, timeout: Duration) -> V4l2Probe {
    let mut command = Command::new(bin);
    command
        .args(["--device", device, "--list-formats-ext"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    match tokio::time::timeout(timeout, command.output()).await {
        Err(_) => V4l2Probe::TimedOut,
        Ok(Err(error)) => V4l2Probe::Unavailable(error),
        Ok(Ok(output)) => V4l2Probe::Output(output),
    }
}

fn validate_configs(configs: &[CameraConfig], port_base: u16) -> Result<(), CaptureError> {
    let mut ids = HashSet::new();
    let mut devices: HashMap<&str, Vec<u64>> = HashMap::new();
    for config in configs {
        if config.id == 0 {
            return Err(CaptureError::InvalidConfig(
                "camera id must be positive".to_owned(),
            ));
        }
        if !ids.insert(config.id) {
            return Err(CaptureError::InvalidConfig(format!(
                "duplicate camera id {}",
                config.id
            )));
        }
        config
            .validate()
            .map_err(|error| CaptureError::InvalidConfig(error.to_string()))?;
        if config.enabled && config.camera_type == CameraType::Local {
            local_port(port_base, config.id)?;
            devices
                .entry(config.device.as_str())
                .or_default()
                .push(config.id);
        }
    }
    let mut duplicates: Vec<(&str, Vec<u64>)> = devices
        .into_iter()
        .filter(|(_, camera_ids)| camera_ids.len() > 1)
        .collect();
    duplicates.sort_by_key(|(device, _)| *device);
    if let Some((device, mut camera_ids)) = duplicates.into_iter().next() {
        camera_ids.sort_unstable();
        return Err(CaptureError::DuplicateDevice {
            device: device.to_owned(),
            camera_ids,
        });
    }
    Ok(())
}

fn validate_display_size(width: Option<u32>, height: Option<u32>) -> Result<(), CaptureError> {
    if let Some(width) = width
        && !(16..=4096).contains(&width)
    {
        return Err(CaptureError::InvalidArgument(format!(
            "width must be between 16 and 4096 (got {width})"
        )));
    }
    if let Some(height) = height
        && !(16..=4096).contains(&height)
    {
        return Err(CaptureError::InvalidArgument(format!(
            "height must be between 16 and 4096 (got {height})"
        )));
    }
    Ok(())
}

#[allow(
    deprecated,
    reason = "ring provider avoids aws-lc-sys build dependency; camera TLS does not require post-quantum"
)]
fn install_rustls_provider() {
    if rustls::crypto::ring::default_provider()
        .install_default()
        .is_err()
    {
        tracing::debug!("rustls crypto provider was already installed");
    }
}

fn resolve_ustreamer_bin(configured: &Path) -> PathBuf {
    if !configured.as_os_str().is_empty() {
        return configured.to_path_buf();
    }
    if let Ok(from_env) = std::env::var("CAMERA_HUB_USTREAMER")
        && !from_env.is_empty()
    {
        return PathBuf::from(from_env);
    }
    if let Ok(home) = std::env::var("HOME") {
        let candidate = PathBuf::from(home).join(".local/bin/ustreamer");
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from("ustreamer")
}
