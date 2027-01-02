//! Application state wiring and lifecycle for hub-api.

use std::collections::HashMap;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use hub_auth::AuthService;
use hub_capture::{CaptureConfig, CaptureManager};
use hub_core::{CameraConfig, CameraPublic, CameraState, CameraUrls, Settings};
use hub_integrations::{
    LogService, NotificationError, NotificationService, SystemMonitor, SystemMonitorError,
    UploadService,
};
use hub_media::{MediaError, MediaManager, StreamUrlProvider};
use hub_motion::{MotionConfig, MotionManager};
use hub_store::{Store, StoreError};
use thiserror::Error;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinHandle;

use crate::adapters::{HubMotionSink, MovieEventSinkImpl, StoreEventAdapter};
use crate::error::ApiError;
use crate::trusted_proxy::TrustedProxy;

const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(30);
const BACKGROUND_STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum concurrent voice WebSocket sessions (including pending upgrades).
pub const MAX_VOICE_SESSIONS: usize = 4;

/// Shared, swappable media manager handle.
pub type SharedMedia = Arc<RwLock<Arc<MediaManager>>>;

/// Runtime configuration passed from the binary (or tests) to [`AppState`].
#[derive(Debug, Clone)]
pub struct HubConfig {
    /// Persistent data directory (SQLite, logs, caches).
    pub data_dir: PathBuf,
    /// Static SPA root directory.
    pub web_dir: PathBuf,
    /// Path of the one-time setup token file.
    pub setup_token_path: PathBuf,
    /// ustreamer binary path.
    pub ustreamer_bin: PathBuf,
    /// ffmpeg binary path.
    pub ffmpeg_bin: PathBuf,
    /// v4l2-ctl binary path (discovery and local source probes).
    pub v4l2_ctl_bin: PathBuf,
    /// pactl binary path (system speaker detection/discovery).
    pub pactl_bin: PathBuf,
    /// Base loopback port for per-camera ustreamer children.
    pub port_base: u16,
    /// Stale reconciliation retry interval.
    pub retry_interval: Duration,
    /// Reverse-proxy peers whose forwarded headers are honored.
    pub trusted_proxies: Vec<TrustedProxy>,
    /// Whether the built-in TLS listener terminates HTTPS (Secure cookies, HSTS).
    pub tls_enabled: bool,
}

impl HubConfig {
    /// Default v4l2-ctl binary path.
    pub const DEFAULT_V4L2_CTL: &'static str = "v4l2-ctl";
    /// Default pactl binary path.
    pub const DEFAULT_PACTL_BIN: &'static str = "/usr/bin/pactl";
    /// Default loopback port base for ustreamer children.
    pub const DEFAULT_PORT_BASE: u16 = 19_000;
}

/// Startup failure that prevents the hub from serving requests.
#[derive(Debug, Error)]
pub enum StartupError {
    /// Filesystem error creating directories.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Store open/migration error.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Auth service initialization error.
    #[error(transparent)]
    Auth(#[from] hub_auth::AuthError),
    /// Capture manager creation error.
    #[error(transparent)]
    Capture(#[from] hub_capture::CaptureError),
    /// Media manager creation error.
    #[error(transparent)]
    Media(#[from] MediaError),
    /// Notification service initialization error.
    #[error(transparent)]
    Notification(#[from] NotificationError),
    /// System monitor start error.
    #[error(transparent)]
    Monitor(#[from] SystemMonitorError),
}

/// Shared application state handed to every axum handler.
#[derive(Clone)]
pub struct AppState {
    inner: Arc<AppStateInner>,
}

impl Deref for AppState {
    type Target = AppStateInner;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

/// Inner state fields (all cheaply cloneable or shared).
pub struct AppStateInner {
    /// Hub runtime configuration.
    pub config: HubConfig,
    /// Shared SQLite store.
    pub store: Arc<Store>,
    /// Authentication/session/API-key service.
    pub auth: Arc<AuthService>,
    /// Camera capture manager (ustreamer/ffmpeg children).
    pub capture: Arc<CaptureManager>,
    /// Motion detection manager.
    pub motion: Arc<MotionManager>,
    /// Current media manager (replaced when media_root changes).
    pub media: SharedMedia,
    /// Notification dispatcher.
    pub notifications: NotificationService,
    /// Stateless upload service (also used internally by notifications).
    pub uploads: UploadService,
    /// Background system metrics monitor.
    pub system_monitor: Arc<SystemMonitor>,
    /// Log file listing/tailing service.
    pub logs: LogService,
    /// Snapshot of current camera configs for the stream URL provider.
    pub camera_snapshot: Arc<RwLock<HashMap<u64, CameraConfig>>>,
    /// Last reconcile error (config-level failures such as duplicate devices).
    pub sync_error: RwLock<Option<String>>,
    /// Whether reconciliation needs to be retried.
    pub sync_dirty: AtomicBool,
    /// Shutdown broadcaster for background tasks.
    pub shutdown_tx: watch::Sender<bool>,
    /// Background task handles awaited during shutdown.
    pub background: Mutex<Vec<JoinHandle<()>>>,
    /// Process start instant for uptime reporting.
    pub hub_started: Instant,
    /// ffmpeg binary path.
    pub ffmpeg_bin: PathBuf,
    /// Bounded voice WebSocket sessions (pending upgrades and active talkers).
    pub voice_sessions: Arc<Semaphore>,
}

impl AppState {
    /// Opens the store, wires all backend services, starts background tasks
    /// and performs the initial camera reconciliation.
    pub async fn initialize(config: HubConfig) -> Result<Self, StartupError> {
        let store = Arc::new(open_store(&config)?);
        let auth = Arc::new(AuthService::new(store.clone(), &config.setup_token_path)?);
        log_setup_token_path(&auth, &config);
        let settings = store.get_settings()?;
        let capture = Arc::new(CaptureManager::new(capture_config(&config, &settings))?);
        let notifications = NotificationService::new(settings.general.timezone.clone())?;
        let camera_snapshot = Arc::new(RwLock::new(HashMap::new()));
        let media = Arc::new(RwLock::new(create_media(
            &config,
            &settings,
            capture.clone(),
            camera_snapshot.clone(),
            store.clone(),
            notifications.clone(),
        )?));
        let motion = create_motion(&store, &media, &capture, &notifications);
        let system_monitor = Arc::new(SystemMonitor::new());
        system_monitor.start()?;
        let (shutdown_tx, _) = watch::channel(false);
        let state = Self {
            inner: Arc::new(AppStateInner {
                config: config.clone(),
                store,
                auth,
                capture,
                motion,
                media,
                notifications,
                uploads: UploadService::new(),
                system_monitor,
                logs: LogService::from_data_dir(&config.data_dir),
                camera_snapshot,
                sync_error: RwLock::new(None),
                sync_dirty: AtomicBool::new(false),
                shutdown_tx,
                background: Mutex::new(Vec::new()),
                hub_started: Instant::now(),
                ffmpeg_bin: config.ffmpeg_bin,
                voice_sessions: Arc::new(Semaphore::new(MAX_VOICE_SESSIONS)),
            }),
        };
        state.initial_sync().await;
        state.start_background();
        Ok(state)
    }

    /// Returns the current media manager handle.
    pub fn current_media(&self) -> Arc<MediaManager> {
        current_media(&self.media)
    }

    /// Builds the public camera view with merged runtime state.
    pub async fn camera_public(&self, config: &CameraConfig) -> CameraPublic {
        let state = self.camera_state(config.id).await;
        CameraPublic::from_config(config, state, CameraUrls::for_camera(config.id))
    }

    /// Builds the public camera view, redacting guest-unsafe fields for non-admins.
    pub async fn camera_public_for(&self, config: &CameraConfig, is_admin: bool) -> CameraPublic {
        let mut public = self.camera_public(config).await;
        if !is_admin {
            public.redact_for_guest();
        }
        public
    }

    /// Returns merged capture/motion/media state for a camera.
    pub async fn camera_state(&self, camera_id: u64) -> CameraState {
        let mut state = self.capture.state(camera_id).await;
        if self.current_media().is_recording(camera_id) {
            state.recording = true;
        }
        if state.last_error.is_none()
            && let Some(error) = read_lock(&self.sync_error).clone()
        {
            state.last_error = Some(error);
        }
        state
    }

    /// Synchronizes capture, motion and media runtimes with the stored cameras.
    pub async fn reconcile_cameras(&self) -> Result<(), String> {
        let cameras = self
            .store
            .list_cameras()
            .map_err(|error| error.to_string())?;
        replace_camera_snapshot(&self.camera_snapshot, &cameras);
        if let Err(error) = self.capture.sync_cameras(&cameras).await {
            let message = error.to_string();
            tracing::warn!(error = %message, "camera capture sync failed");
            self.record_sync_error(message.clone());
            return Err(message);
        }
        let settings = self
            .store
            .get_settings()
            .map_err(|error| error.to_string())?;
        if let Err(error) = self.motion.sync_cameras(&cameras, &settings).await {
            let message = error.to_string();
            tracing::warn!(error = %message, "camera motion sync failed");
            self.record_sync_error(message.clone());
            return Err(message);
        }
        if let Err(error) = self.motion.start().await {
            let message = error.to_string();
            tracing::warn!(error = %message, "motion start failed");
            self.record_sync_error(message.clone());
            return Err(message);
        }
        if let Err(error) = self.current_media().sync_cameras(&cameras).await {
            tracing::warn!(error = %error, "media recording sync failed");
        }
        clear_sync_error(&self.sync_error);
        self.sync_dirty.store(false, Ordering::Release);
        Ok(())
    }

    /// Applies a validated settings change to running subsystems.
    pub async fn apply_settings_change(
        &self,
        previous: &Settings,
        next: &Settings,
    ) -> Result<(), ApiError> {
        self.notifications.set_timezone(&next.general.timezone);
        let current = self.current_media();
        let root_changed = media_root_expanded(previous) != media_root_expanded(next);
        let timezone_changed = previous.general.timezone != next.general.timezone;
        if root_changed {
            if let Err(error) = current.stop_all_movies().await {
                tracing::warn!(error = %error, "stopping movies before media root change failed");
            }
            let replacement = create_media(
                &self.config,
                next,
                self.capture.clone(),
                self.camera_snapshot.clone(),
                self.store.clone(),
                self.notifications.clone(),
            )
            .map_err(|error| ApiError::internal(error.to_string()))?;
            *write_lock(&self.media) = replacement;
        } else if timezone_changed {
            current.set_timezone(&next.general.timezone)?;
        }
        if let Err(error) = self.reconcile_cameras().await {
            tracing::warn!(error = %error, "reconcile after settings change failed");
        }
        Ok(())
    }

    /// Stops background tasks, movies, motion loops and capture children.
    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        let handles: Vec<JoinHandle<()>> = {
            let mut guard = lock_mutex(&self.background);
            std::mem::take(&mut *guard)
        };
        for handle in handles {
            if tokio::time::timeout(BACKGROUND_STOP_TIMEOUT, handle)
                .await
                .is_err()
            {
                tracing::warn!("background task did not stop in time");
            }
        }
        self.notifications.shutdown();
        self.motion.shutdown().await;
        if let Err(error) = self.current_media().stop_all_movies().await {
            tracing::warn!(error = %error, "stopping movies during shutdown failed");
        }
        self.capture.stop_all().await;
        self.system_monitor.stop();
    }

    fn record_sync_error(&self, message: String) {
        *write_lock(&self.sync_error) = Some(message);
        self.sync_dirty.store(true, Ordering::Release);
    }

    async fn initial_sync(&self) {
        if let Err(error) = self.reconcile_cameras().await {
            self.record_sync_error(error);
        }
    }

    fn start_background(&self) {
        let mut receiver = self.shutdown_tx.subscribe();
        let state = self.clone();
        let handle = tokio::spawn(async move {
            run_maintenance(state, &mut receiver).await;
        });
        lock_mutex(&self.background).push(handle);
    }
}

fn open_store(config: &HubConfig) -> Result<Store, StartupError> {
    std::fs::create_dir_all(&config.data_dir)?;
    std::fs::create_dir_all(config.data_dir.join("logs"))?;
    Ok(Store::open(config.data_dir.join("hub.sqlite3"))?)
}

fn log_setup_token_path(auth: &AuthService, config: &HubConfig) {
    match auth.setup_status() {
        Ok(status) if status.setup_required => {
            tracing::info!(
                path = %config.setup_token_path.display(),
                "first-run setup token file ready (mode 0600)"
            );
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(error = %error, "failed to inspect setup status"),
    }
}

fn capture_config(config: &HubConfig, settings: &Settings) -> CaptureConfig {
    CaptureConfig {
        data_dir: config.data_dir.clone(),
        ustreamer_bin: config.ustreamer_bin.clone(),
        ffmpeg_bin: config.ffmpeg_bin.clone(),
        v4l2_ctl_bin: config.v4l2_ctl_bin.clone(),
        pactl_bin: config.pactl_bin.clone(),
        port_base: config.port_base,
        timezone: settings.general.timezone.clone(),
        ..CaptureConfig::default()
    }
}

fn create_media(
    config: &HubConfig,
    settings: &Settings,
    capture: Arc<CaptureManager>,
    camera_snapshot: Arc<RwLock<HashMap<u64, CameraConfig>>>,
    store: Arc<Store>,
    notifications: NotificationService,
) -> Result<Arc<MediaManager>, StartupError> {
    let provider = Arc::new(CaptureStreamProvider {
        capture,
        cameras: camera_snapshot,
    });
    let sink = Arc::new(MovieEventSinkImpl::new(
        store,
        notifications,
        media_root_expanded(settings),
    ));
    let manager = MediaManager::from_settings(settings, &config.data_dir)?
        .with_ffmpeg(&config.ffmpeg_bin)
        .with_stream_url_provider(provider)
        .with_movie_sink(sink);
    Ok(Arc::new(manager))
}

fn create_motion(
    store: &Arc<Store>,
    media: &SharedMedia,
    capture: &Arc<CaptureManager>,
    notifications: &NotificationService,
) -> Arc<MotionManager> {
    let event_store = Arc::new(StoreEventAdapter {
        store: store.clone(),
    });
    let sink = Arc::new(HubMotionSink {
        store: store.clone(),
        media: media.clone(),
        capture: capture.clone(),
        notifications: notifications.clone(),
    });
    Arc::new(MotionManager::new(
        capture.clone(),
        event_store,
        sink,
        MotionConfig::default(),
    ))
}

async fn run_maintenance(state: AppState, receiver: &mut watch::Receiver<bool>) {
    let mut next_retention = Instant::now();
    loop {
        if *receiver.borrow() {
            break;
        }
        if state.sync_dirty.swap(false, Ordering::AcqRel)
            && let Err(error) = state.reconcile_cameras().await
        {
            tracing::warn!(error = %error, "camera reconcile retry failed");
        }
        if let Err(error) = state.auth.purge_expired_sessions() {
            tracing::warn!(error = %error, "purging expired sessions failed");
        }
        if Instant::now() >= next_retention {
            run_retention_once(&state).await;
            let hours = state
                .store
                .get_settings()
                .map(|settings| settings.storage.cleanup_interval_hours.clamp(1, 168))
                .unwrap_or(12);
            next_retention = Instant::now()
                .checked_add(Duration::from_secs(u64::from(hours) * 3600))
                .unwrap_or_else(Instant::now);
        }
        let wait = state.config.retry_interval.min(MAINTENANCE_INTERVAL);
        tokio::select! {
            changed = receiver.changed() => {
                if changed.is_err() || *receiver.borrow() {
                    break;
                }
            }
            () = tokio::time::sleep(wait) => {}
        }
    }
}

async fn run_retention_once(state: &AppState) {
    let Ok(cameras) = state.store.list_cameras() else {
        return;
    };
    let Ok(settings) = state.store.get_settings() else {
        return;
    };
    let media = state.current_media();
    let result =
        tokio::task::spawn_blocking(move || media.run_retention(&cameras, &settings)).await;
    if let Ok(Err(error)) = result {
        tracing::warn!(error = %error, "retention cleanup failed");
    }
}

struct CaptureStreamProvider {
    capture: Arc<CaptureManager>,
    cameras: Arc<RwLock<HashMap<u64, CameraConfig>>>,
}

impl StreamUrlProvider for CaptureStreamProvider {
    fn stream_url(&self, camera_id: u64) -> Option<String> {
        let config = read_lock(&self.cameras).get(&camera_id).cloned()?;
        if !config.enabled || !config.streaming.enabled {
            return None;
        }
        match config.camera_type {
            hub_core::CameraType::Local => self.capture.local_stream_url(camera_id).ok(),
            hub_core::CameraType::Netcam | hub_core::CameraType::Mjpeg => {
                (!config.source_url.trim().is_empty()).then_some(config.source_url.clone())
            }
        }
    }
}

/// Returns the current media manager from the shared holder.
pub fn current_media(holder: &SharedMedia) -> Arc<MediaManager> {
    read_lock(holder).clone()
}

/// Expands a leading `~` in the configured media root using `$HOME`.
pub fn media_root_expanded(settings: &Settings) -> PathBuf {
    let raw = settings.storage.media_root.trim();
    if raw == "~" || raw.starts_with("~/") {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if let Some(home) = home {
            let suffix = raw.strip_prefix('~').unwrap_or("");
            let suffix = suffix.strip_prefix('/').unwrap_or(suffix);
            return if suffix.is_empty() {
                home
            } else {
                home.join(suffix)
            };
        }
    }
    PathBuf::from(raw)
}

/// Replaces the camera snapshot map under a write lock.
pub fn replace_camera_snapshot(
    slot: &Arc<RwLock<HashMap<u64, CameraConfig>>>,
    cameras: &[CameraConfig],
) {
    let map: HashMap<u64, CameraConfig> = cameras
        .iter()
        .cloned()
        .map(|camera| (camera.id, camera))
        .collect();
    *write_lock(slot) = map;
}

fn clear_sync_error(slot: &RwLock<Option<String>>) {
    *write_lock(slot) = None;
}

/// Reads a lock, recovering the guard if a previous holder panicked.
pub fn read_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Writes a lock, recovering the guard if a previous holder panicked.
pub fn write_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Locks a mutex, recovering the guard if a previous holder panicked.
pub fn lock_mutex<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
