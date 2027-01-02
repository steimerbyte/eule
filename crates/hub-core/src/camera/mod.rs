//! Camera configuration, validation, public redacted views and runtime DTOs.

mod actions;
mod motion;
mod notifications;
mod pictures;
mod ptz;
mod public;
mod runtime;
mod schedule;
mod streaming;
mod upload;
mod voice;

pub use actions::{ActionButton, ActionsSettings};
pub use motion::MotionSettings;
pub use notifications::{
    EmailSettings, EmailTls, NotificationSettings, ShellSettings, TelegramSettings,
    WebhookBodyType, WebhookSettings,
};
pub use pictures::{MovieCodec, MovieMode, MoviesSettings, PictureMode, PicturesSettings};
pub use ptz::{PtzCapability, PtzProtocol, PtzSettings};
pub use public::{
    CameraPublic, EmailSettingsPublic, NotificationSettingsPublic, PtzSettingsPublic,
    TelegramSettingsPublic, UploadSettingsPublic, VoiceSettingsPublic, WebhookSettingsPublic,
};
pub use runtime::{CameraState, CameraUrls};
pub use schedule::{ScheduleDays, ScheduleMode, ScheduleSettings, TimeRange};
pub use streaming::{OverlaySettings, StreamingSettings, TimelapseSettings};
pub use upload::{UploadService, UploadSettings};
pub use voice::{VoiceCapability, VoiceOutput, VoiceProtocol, VoiceSettings, VoiceState};

use serde::{Deserialize, Serialize};

use crate::{CoreError, validate};

/// Camera source type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraType {
    /// Local V4L2 device managed through a hub-owned ustreamer child process.
    Local,
    /// Network camera (RTSP/RTSP-over-TLS/HTTP/HTTPS) captured via ffmpeg/ustreamer.
    Netcam,
    /// Simple HTTP(S) MJPEG stream.
    Mjpeg,
}

/// Full camera configuration (persisted and accepted by `POST/PUT /cameras`).
///
/// Secret fields (`source_password`, `notifications.email.password`,
/// `notifications.telegram.bot_token`, `upload.password`, `ptz.password`) are plaintext in this
/// internal model and are never serialized by the API; use [`CameraPublic`] for
/// responses and [`CameraConfig::preserve_secrets_from`] on updates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CameraConfig {
    /// Camera id; assigned by the server (`0` means unassigned on create).
    pub id: u64,
    /// Display name (1..=100 characters).
    pub name: String,
    /// Whether capture/motion/recording is active.
    pub enabled: bool,
    /// Whether only admins may view or control this camera.
    pub admin_only: bool,
    /// Camera source type (JSON field `type`).
    #[serde(rename = "type")]
    pub camera_type: CameraType,
    /// V4L2 device path for local cameras.
    pub device: String,
    /// Capture resolution as `WIDTHxHEIGHT`.
    pub resolution: String,
    /// Capture framerate in frames per second.
    pub framerate: u32,
    /// Rotation in degrees (0, 90, 180 or 270).
    pub rotation: u32,
    /// Network stream URL for netcam/mjpeg cameras.
    pub source_url: String,
    /// Network source username.
    pub source_username: String,
    /// Network source password (never returned by the API).
    pub source_password: String,
    /// Extra source/transport options (e.g. ffmpeg input options).
    pub source_extra: String,
    /// Extra motion-engine options (best effort, engine-specific).
    pub extra_motion_options: String,
    /// RFC 3339 UTC creation timestamp.
    pub created_at: String,
    /// RFC 3339 UTC last-update timestamp.
    pub updated_at: String,
    /// Live-stream settings.
    pub streaming: StreamingSettings,
    /// Text overlay settings.
    pub overlay: OverlaySettings,
    /// Still image settings.
    pub pictures: PicturesSettings,
    /// Movie recording settings.
    pub movies: MoviesSettings,
    /// Timelapse settings.
    pub timelapse: TimelapseSettings,
    /// Motion detection settings.
    pub motion: MotionSettings,
    /// Weekly working schedule settings.
    pub schedule: ScheduleSettings,
    /// Notification settings.
    pub notifications: NotificationSettings,
    /// Upload settings.
    pub upload: UploadSettings,
    /// Custom action buttons.
    pub actions: ActionsSettings,
    /// PTZ detection and control settings.
    pub ptz: PtzSettings,
    /// Voice output settings.
    #[serde(default, skip_serializing_if = "VoiceSettings::is_default")]
    pub voice: VoiceSettings,
}

impl Default for CameraConfig {
    fn default() -> Self {
        Self {
            id: 0,
            name: "Camera".to_owned(),
            enabled: true,
            admin_only: false,
            camera_type: CameraType::Local,
            device: "/dev/video0".to_owned(),
            resolution: "1280x720".to_owned(),
            framerate: 15,
            rotation: 0,
            source_url: String::new(),
            source_username: String::new(),
            source_password: String::new(),
            source_extra: String::new(),
            extra_motion_options: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
            streaming: StreamingSettings::default(),
            overlay: OverlaySettings::default(),
            pictures: PicturesSettings::default(),
            movies: MoviesSettings::default(),
            timelapse: TimelapseSettings::default(),
            motion: MotionSettings::default(),
            schedule: ScheduleSettings::default(),
            notifications: NotificationSettings::default(),
            upload: UploadSettings::default(),
            actions: ActionsSettings::default(),
            ptz: PtzSettings::default(),
            voice: VoiceSettings::default(),
        }
    }
}

impl CameraConfig {
    /// Parses and returns `(width, height)` of [`CameraConfig::resolution`].
    pub fn resolution_dimensions(&self) -> Result<(u32, u32), CoreError> {
        validate::parse_resolution("resolution", &self.resolution)
    }

    /// Validates all camera configuration groups.
    pub fn validate(&self) -> Result<(), CoreError> {
        self.validate_base()?;
        self.streaming.validate()?;
        self.overlay.validate()?;
        self.pictures.validate()?;
        self.movies.validate()?;
        self.timelapse.validate()?;
        self.motion.validate()?;
        self.schedule.validate()?;
        self.notifications.validate()?;
        self.upload.validate()?;
        self.actions.validate()?;
        self.ptz.validate()?;
        self.voice.validate()?;
        Ok(())
    }

    /// Keeps the stored secret for every secret field that is empty in `self`.
    ///
    /// Empty incoming secrets mean "unchanged"; send a non-empty value to
    /// replace a stored secret.
    pub fn preserve_secrets_from(&mut self, previous: &CameraConfig) {
        preserve_secret(&mut self.source_password, &previous.source_password);
        preserve_secret(
            &mut self.notifications.email.password,
            &previous.notifications.email.password,
        );
        preserve_secret(
            &mut self.notifications.telegram.bot_token,
            &previous.notifications.telegram.bot_token,
        );
        preserve_secret(&mut self.upload.password, &previous.upload.password);
        preserve_secret(&mut self.ptz.password, &previous.ptz.password);
    }

    fn validate_base(&self) -> Result<(), CoreError> {
        validate::validate_text("name", &self.name, 1, 100)?;
        self.resolution_dimensions()?;
        validate::validate_u32_range("framerate", self.framerate, 1, 60)?;
        if !matches!(self.rotation, 0 | 90 | 180 | 270) {
            return Err(CoreError::validation(
                "rotation",
                "must be 0, 90, 180 or 270",
            ));
        }
        validate::validate_optional_text("source_username", &self.source_username, 128)?;
        validate::validate_optional_text("source_password", &self.source_password, 512)?;
        validate::validate_optional_text("source_extra", &self.source_extra, 1024)?;
        validate::validate_optional_text("extra_motion_options", &self.extra_motion_options, 4096)?;
        validate::validate_optional_text("created_at", &self.created_at, 64)?;
        validate::validate_optional_text("updated_at", &self.updated_at, 64)?;
        self.validate_source()
    }

    fn validate_source(&self) -> Result<(), CoreError> {
        match self.camera_type {
            CameraType::Local => validate::validate_text("device", &self.device, 1, 128),
            CameraType::Netcam => self.validate_network_source(&["rtsp", "rtsps", "http", "https"]),
            CameraType::Mjpeg => self.validate_network_source(&["http", "https"]),
        }
    }

    fn validate_network_source(&self, schemes: &[&str]) -> Result<(), CoreError> {
        validate::validate_optional_text("device", &self.device, 128)?;
        if self.source_url.is_empty() {
            if self.enabled {
                return Err(CoreError::validation(
                    "source_url",
                    "required for an enabled network camera",
                ));
            }
            return Ok(());
        }
        validate::validate_url("source_url", &self.source_url, schemes)
    }
}

fn preserve_secret(incoming: &mut String, stored: &str) {
    if incoming.is_empty() {
        incoming.push_str(stored);
    }
}
