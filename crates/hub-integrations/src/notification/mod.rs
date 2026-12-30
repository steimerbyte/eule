//! Event-driven notifications: webhook, shell hooks, email and Telegram.
//!
//! [`NotificationService`] owns a bounded job queue (`queue_capacity`) and a
//! semaphore-bounded dispatcher (`max_concurrency`), so motion/capture callers
//! can enqueue notifications without blocking. Network deliveries retry with
//! capped backoff and share one request timeout. Secrets (SMTP/upload
//! passwords, Telegram bot tokens, source passwords) are redacted from every
//! error message and log line.
//!
//! Event mapping:
//! - `event_start`: webhook, shell `event_start`, email (optional picture),
//!   Telegram text + photo (ordered by `text_first`).
//! - `event_end`: webhook, shell `event_end`.
//! - `picture_save`: shell `picture_save`, upload.
//! - `movie_end`: shell `movie_end`, upload, Telegram text + video when
//!   `send_movies` is enabled.
//!
//! Braced placeholders (`{camera}`, `{event}`, `{event_type}`,
//! `{event_phase}`, `{time}`, `{timestamp}`, `{picture}`, `{movie}`) are
//! expanded for webhook URLs/bodies, email subjects and Telegram text;
//! shell hooks accept `%Y %m %d %H %M %S %q %v %f %c` plus the braced forms.

mod dispatch;
mod email;
mod shell;
mod telegram;
mod webhook;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use chrono::{DateTime, Utc};
use hub_core::{CameraConfig, DEFAULT_TIMEZONE, ShellSettings};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, watch};

use crate::http::{RetryPolicy, build_http_client};
use crate::redact::{sanitize_secrets, truncate_chars};
use crate::template::{TemplateEvent, TemplateValues};
use crate::upload::UploadService;

const DEFAULT_TELEGRAM_API_BASE: &str = "https://api.telegram.org";
const MAX_PICTURE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_MESSAGE_CHARS: usize = 300;
const THROTTLE_INTERVAL: Duration = Duration::from_secs(30);
const MAX_THROTTLE_KEYS: usize = 256;

/// Motion bounding box in capture pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundingBox {
    /// Left edge in pixels.
    pub x: u32,
    /// Top edge in pixels.
    pub y: u32,
    /// Box width in pixels.
    pub width: u32,
    /// Box height in pixels.
    pub height: u32,
}

/// Per-event payload accepted by the `notify_*` entry points.
#[derive(Debug, Clone, Default)]
pub struct NotificationContext {
    /// Event timestamp; defaults to the current time when `None`.
    pub timestamp: Option<DateTime<Utc>>,
    /// Camera event kind such as `motion` or `snapshot`.
    pub event_type: Option<String>,
    /// Optional motion bounding box.
    pub bbox: Option<BoundingBox>,
    /// In-memory picture bytes (e.g. event-start frame).
    pub picture: Option<Bytes>,
    /// Local picture file path (used for uploads and placeholders).
    pub picture_path: Option<PathBuf>,
    /// Local movie file path (used for uploads, Telegram videos and placeholders).
    pub movie_path: Option<PathBuf>,
    /// In-memory movie bytes (alternative to `movie_path` for Telegram).
    pub movie: Option<Bytes>,
}

/// Service targets supported by [`NotificationService::test_notification`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestService {
    /// Webhook delivery.
    Webhook,
    /// Shell hook command.
    Shell,
    /// SMTP email.
    Email,
    /// Telegram message.
    Telegram,
    /// Upload target (temporary test file).
    Upload,
}

/// Result of a synchronous notification test delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    /// Whether the test delivery succeeded.
    pub ok: bool,
    /// Safe message with secrets removed.
    pub message: String,
}

/// Tunable bounds for [`NotificationService`]. Values are clamped in
/// [`NotificationService::with_options`].
#[derive(Debug, Clone)]
pub struct NotificationOptions {
    /// IANA timezone used for `{time}` and percent timestamp placeholders.
    pub timezone: String,
    /// Maximum queued notification jobs.
    pub queue_capacity: usize,
    /// Maximum concurrent notification jobs.
    pub max_concurrency: usize,
    /// Delivery attempts per network call (1 = no retry).
    pub retry_attempts: u32,
    /// Base retry backoff (capped linear backoff).
    pub retry_backoff: Duration,
    /// Timeout per HTTP request / SMTP conversation.
    pub request_timeout: Duration,
    /// Timeout per shell hook command.
    pub shell_timeout: Duration,
    /// Telegram Bot API base URL (overridable for local tests).
    pub telegram_api_base: String,
}

impl Default for NotificationOptions {
    fn default() -> Self {
        Self {
            timezone: DEFAULT_TIMEZONE.to_owned(),
            queue_capacity: 256,
            max_concurrency: 8,
            retry_attempts: 2,
            retry_backoff: Duration::from_millis(250),
            request_timeout: Duration::from_secs(10),
            shell_timeout: Duration::from_secs(10),
            telegram_api_base: DEFAULT_TELEGRAM_API_BASE.to_owned(),
        }
    }
}

impl NotificationOptions {
    fn normalized(&self) -> Self {
        let mut options = self.clone();
        options.timezone = if self.timezone.trim().is_empty() {
            DEFAULT_TIMEZONE.to_owned()
        } else {
            self.timezone.clone()
        };
        options.queue_capacity = self.queue_capacity.clamp(1, 1024);
        options.max_concurrency = self.max_concurrency.clamp(1, 32);
        options.retry_attempts = self.retry_attempts.clamp(1, 3);
        options.retry_backoff = self.retry_backoff.min(Duration::from_secs(5));
        options.request_timeout = self
            .request_timeout
            .clamp(Duration::from_secs(1), Duration::from_secs(30));
        options.shell_timeout = self
            .shell_timeout
            .clamp(Duration::from_millis(100), Duration::from_secs(60));
        let base = self.telegram_api_base.trim();
        options.telegram_api_base = if base.is_empty() {
            DEFAULT_TELEGRAM_API_BASE.to_owned()
        } else {
            base.trim_end_matches('/').to_owned()
        };
        options
    }
}

/// Errors from constructing a [`NotificationService`].
#[derive(Debug, Error)]
pub enum NotificationError {
    /// [`NotificationService::new`]/`with_options` needs a Tokio runtime.
    #[error("notification service requires an active tokio runtime")]
    NoRuntime,
    /// reqwest client initialization failed.
    #[error("failed to initialize HTTP client: {0}")]
    HttpClient(String),
}

struct HttpClients {
    verified: reqwest::Client,
    insecure: reqwest::Client,
}

impl HttpClients {
    fn new(timeout: Duration) -> Result<Self, NotificationError> {
        let verified = build_http_client(true, timeout).map_err(NotificationError::HttpClient)?;
        let insecure = build_http_client(false, timeout).map_err(NotificationError::HttpClient)?;
        Ok(Self { verified, insecure })
    }

    fn for_verify(&self, verify_tls: bool) -> &reqwest::Client {
        if verify_tls {
            &self.verified
        } else {
            &self.insecure
        }
    }
}

struct LogThrottle {
    last: Mutex<HashMap<String, Instant>>,
    interval: Duration,
}

impl LogThrottle {
    fn new() -> Self {
        Self {
            last: Mutex::new(HashMap::new()),
            interval: THROTTLE_INTERVAL,
        }
    }

    // The map only stores last-log timestamps; recovering after a panic is
    // safe and keeps error logging throttled instead of panicking the worker.
    fn should_log(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut map = match self.last.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(previous) = map.get(key).copied()
            && now
                .checked_duration_since(previous)
                .is_some_and(|elapsed| elapsed < self.interval)
        {
            return false;
        }
        if map.len() >= MAX_THROTTLE_KEYS {
            map.clear();
        }
        map.insert(key.to_owned(), now);
        true
    }
}

struct Shared {
    options: NotificationOptions,
    timezone: RwLock<String>,
    clients: HttpClients,
    throttle: LogThrottle,
    upload: UploadService,
}

impl Shared {
    fn current_timezone(&self) -> String {
        match self.timezone.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn retry_policy(&self) -> RetryPolicy {
        RetryPolicy {
            attempts: self.options.retry_attempts,
            backoff: self.options.retry_backoff,
        }
    }

    fn log_throttled(&self, key: &str, message: &str) {
        if self.throttle.should_log(key) {
            tracing::warn!("{message}");
        }
    }

    fn sanitize_for_camera(&self, camera: &CameraConfig, message: &str) -> String {
        let secrets = [
            camera.source_password.as_str(),
            camera.notifications.email.password.as_str(),
            camera.notifications.telegram.bot_token.as_str(),
            camera.upload.password.as_str(),
        ];
        truncate_chars(&sanitize_secrets(message, &secrets), MAX_MESSAGE_CHARS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotificationEventKind {
    EventStart,
    EventEnd,
    PictureSaved,
    MovieSaved,
}

impl NotificationEventKind {
    fn phase(self) -> &'static str {
        match self {
            Self::EventStart => "event_start",
            Self::EventEnd => "event_end",
            Self::PictureSaved => "picture_save",
            Self::MovieSaved => "movie_end",
        }
    }

    fn default_event_type(self) -> &'static str {
        match self {
            Self::EventStart | Self::EventEnd => "motion",
            Self::PictureSaved => "snapshot",
            Self::MovieSaved => "movie",
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum ShellHook {
    EventStart,
    EventEnd,
    PictureSave,
    MovieEnd,
}

impl ShellHook {
    fn command(self, settings: &ShellSettings) -> &str {
        match self {
            Self::EventStart => &settings.event_start,
            Self::EventEnd => &settings.event_end,
            Self::PictureSave => &settings.picture_save,
            Self::MovieEnd => &settings.movie_end,
        }
    }

    fn phase(self) -> &'static str {
        match self {
            Self::EventStart => "event_start",
            Self::EventEnd => "event_end",
            Self::PictureSave => "picture_save",
            Self::MovieEnd => "movie_end",
        }
    }
}

struct NotificationJob {
    camera: CameraConfig,
    event_id: u64,
    kind: NotificationEventKind,
    context: NotificationContext,
}

/// Bounded asynchronous notification dispatcher.
#[derive(Clone)]
pub struct NotificationService {
    sender: mpsc::Sender<NotificationJob>,
    shared: Arc<Shared>,
    stop: Arc<watch::Sender<bool>>,
}

impl NotificationService {
    /// Creates a service using default options and the given hub timezone.
    pub fn new(timezone: impl Into<String>) -> Result<Self, NotificationError> {
        Self::with_options(NotificationOptions {
            timezone: timezone.into(),
            ..NotificationOptions::default()
        })
    }

    /// Creates a service with explicit (clamped) options. Must be called
    /// inside a Tokio runtime.
    pub fn with_options(options: NotificationOptions) -> Result<Self, NotificationError> {
        let handle =
            tokio::runtime::Handle::try_current().map_err(|_| NotificationError::NoRuntime)?;
        let options = options.normalized();
        let clients = HttpClients::new(options.request_timeout)?;
        let timezone = options.timezone.clone();
        let shared = Arc::new(Shared {
            options,
            timezone: RwLock::new(timezone),
            clients,
            throttle: LogThrottle::new(),
            upload: UploadService::new(),
        });
        let (sender, receiver) = mpsc::channel(shared.options.queue_capacity);
        let (stop, stop_rx) = watch::channel(false);
        handle.spawn(dispatch::run_dispatcher(
            receiver,
            Arc::clone(&shared),
            stop_rx,
        ));
        Ok(Self {
            sender,
            shared,
            stop: Arc::new(stop),
        })
    }

    /// Updates the timezone used for subsequent template expansions.
    pub fn set_timezone(&self, timezone: &str) {
        let value = if timezone.trim().is_empty() {
            DEFAULT_TIMEZONE
        } else {
            timezone
        };
        match self.shared.timezone.write() {
            Ok(mut guard) => *guard = value.to_owned(),
            Err(poisoned) => *poisoned.into_inner() = value.to_owned(),
        }
    }

    /// Returns the current timezone name.
    pub fn timezone(&self) -> String {
        self.shared.current_timezone()
    }

    /// Stops accepting new queued jobs (in-flight jobs finish normally).
    pub fn shutdown(&self) {
        let _ = self.stop.send(true);
    }

    /// Enqueues an `event_start` notification. Returns `false` if the queue
    /// is full or the service is shut down.
    pub fn notify_event_start(
        &self,
        camera: &CameraConfig,
        event_id: u64,
        context: NotificationContext,
    ) -> bool {
        self.enqueue(camera, event_id, NotificationEventKind::EventStart, context)
    }

    /// Enqueues an `event_end` notification.
    pub fn notify_event_end(
        &self,
        camera: &CameraConfig,
        event_id: u64,
        context: NotificationContext,
    ) -> bool {
        self.enqueue(camera, event_id, NotificationEventKind::EventEnd, context)
    }

    /// Enqueues a `picture_save` notification (shell hook + upload).
    pub fn notify_picture_saved(
        &self,
        camera: &CameraConfig,
        event_id: u64,
        context: NotificationContext,
    ) -> bool {
        self.enqueue(
            camera,
            event_id,
            NotificationEventKind::PictureSaved,
            context,
        )
    }

    /// Enqueues a `movie_end` notification (shell hook + upload + Telegram
    /// video when `send_movies` is enabled).
    pub fn notify_movie_saved(
        &self,
        camera: &CameraConfig,
        event_id: u64,
        context: NotificationContext,
    ) -> bool {
        self.enqueue(camera, event_id, NotificationEventKind::MovieSaved, context)
    }

    fn enqueue(
        &self,
        camera: &CameraConfig,
        event_id: u64,
        kind: NotificationEventKind,
        context: NotificationContext,
    ) -> bool {
        let job = NotificationJob {
            camera: camera.clone(),
            event_id,
            kind,
            context,
        };
        match self.sender.try_send(job) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.shared.log_throttled(
                    &format!("queue:{}", camera.id),
                    &format!(
                        "notification queue full; dropping event for camera {}",
                        camera.id
                    ),
                );
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }

    /// Runs a synchronous synthetic test delivery for `service`.
    ///
    /// The `enabled` flag is ignored so an admin can test a configuration
    /// before enabling it; missing required fields are reported as failures.
    /// Returned messages never contain configured secrets.
    pub async fn test_notification(
        &self,
        camera_id: u64,
        camera: &CameraConfig,
        service: TestService,
    ) -> TestResult {
        tracing::debug!(camera_id, ?service, "testing notification configuration");
        let timezone = self.shared.current_timezone();
        let values = TemplateValues::from_event(&TemplateEvent {
            camera: &camera.name,
            timestamp: Utc::now(),
            timezone: &timezone,
            event_id: 0,
            event_type: "test",
            event_phase: "test",
            picture: "",
            movie: "",
        });
        let outcome = match service {
            TestService::Webhook => self.test_webhook(camera, &values).await,
            TestService::Shell => self.test_shell(camera, &values).await,
            TestService::Email => self.test_email(camera, &values).await,
            TestService::Telegram => self.test_telegram(camera).await,
            TestService::Upload => self.test_upload(camera).await,
        };
        match outcome {
            Ok(message) => TestResult {
                ok: true,
                message: truncate_chars(&message, MAX_MESSAGE_CHARS),
            },
            Err(message) => TestResult {
                ok: false,
                message: self.shared.sanitize_for_camera(camera, &message),
            },
        }
    }

    async fn test_webhook(
        &self,
        camera: &CameraConfig,
        values: &TemplateValues,
    ) -> Result<String, String> {
        let settings = &camera.notifications.webhook;
        let client = self.shared.clients.for_verify(settings.verify_tls);
        webhook::send_webhook(client, settings, values, None, self.shared.retry_policy())
            .await
            .map_err(|error| error.message)?;
        Ok("webhook delivered".to_owned())
    }

    async fn test_shell(
        &self,
        camera: &CameraConfig,
        values: &TemplateValues,
    ) -> Result<String, String> {
        let settings = &camera.notifications.shell;
        let command = [
            &settings.event_start,
            &settings.event_end,
            &settings.picture_save,
            &settings.movie_end,
        ]
        .into_iter()
        .find(|command| !command.trim().is_empty())
        .ok_or_else(|| "shell command is not configured".to_owned())?;
        let outcomes = shell::run_shell_hooks(command, values, self.shared.options.shell_timeout)
            .await
            .map_err(|error| error.to_string())?;
        for outcome in outcomes {
            if outcome.exit_code != Some(0) {
                let code = outcome
                    .exit_code
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "signal".to_owned());
                return Err(format!("shell command exited with status {code}"));
            }
        }
        Ok("shell command completed".to_owned())
    }

    async fn test_email(
        &self,
        camera: &CameraConfig,
        values: &TemplateValues,
    ) -> Result<String, String> {
        let settings = &camera.notifications.email;
        if settings.smtp_host.is_empty() {
            return Err("SMTP host is not configured".to_owned());
        }
        let message = email::build_email_message(settings, values, None)?;
        email::send_email(settings, message).await?;
        Ok("email sent".to_owned())
    }

    async fn test_telegram(&self, camera: &CameraConfig) -> Result<String, String> {
        let settings = &camera.notifications.telegram;
        let text = format!(
            "{} test notification: {}",
            hub_core::APP_DISPLAY_NAME,
            camera.name
        );
        telegram::send_message(
            &self.shared.clients.verified,
            &self.shared.options.telegram_api_base,
            settings,
            &text,
            self.shared.retry_policy(),
        )
        .await
        .map_err(|error| error.message)?;
        Ok("telegram message sent".to_owned())
    }

    async fn test_upload(&self, camera: &CameraConfig) -> Result<String, String> {
        let result = self.shared.upload.test_upload(&camera.upload).await;
        if result.ok {
            Ok(result.message)
        } else {
            Err(result.message)
        }
    }
}
