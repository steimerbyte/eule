//! Redacted public camera DTOs (no secret values).

use serde::{Deserialize, Serialize};

use super::notifications::EmailTls;
use super::upload::UploadService;
use super::{
    ActionsSettings, CameraConfig, CameraState, CameraType, CameraUrls, EmailSettings,
    MotionSettings, MoviesSettings, NotificationSettings, OverlaySettings, PicturesSettings,
    PtzSettings, ScheduleSettings, ShellSettings, StreamingSettings, TelegramSettings,
    TimelapseSettings, UploadSettings, VoiceOutput, VoiceSettings, WebhookBodyType,
    WebhookSettings,
};

/// Public camera DTO returned by the camera endpoints.
///
/// Mirrors [`CameraConfig`] with every secret replaced by a `*_set` boolean,
/// plus runtime state and API URLs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraPublic {
    /// Camera id.
    pub id: u64,
    /// Display name.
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
    /// Capture framerate.
    pub framerate: u32,
    /// Rotation in degrees.
    pub rotation: u32,
    /// Network stream URL.
    pub source_url: String,
    /// Network source username.
    pub source_username: String,
    /// Whether a network source password is stored.
    pub source_password_set: bool,
    /// Extra source/transport options.
    pub source_extra: String,
    /// Extra motion-engine options.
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
    /// Notification settings with secrets redacted.
    pub notifications: NotificationSettingsPublic,
    /// Upload settings with the password redacted.
    pub upload: UploadSettingsPublic,
    /// Custom action buttons.
    pub actions: ActionsSettings,
    /// PTZ settings with the password redacted.
    pub ptz: PtzSettingsPublic,
    /// Voice output settings, or `null` when redacted for guests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<VoiceSettingsPublic>,
    /// Runtime API URLs.
    pub urls: CameraUrls,
    /// Current runtime state.
    pub state: CameraState,
}

impl CameraPublic {
    /// Builds the redacted public view for `config` with runtime `state` and `urls`.
    pub fn from_config(config: &CameraConfig, state: CameraState, urls: CameraUrls) -> Self {
        Self {
            id: config.id,
            name: config.name.clone(),
            enabled: config.enabled,
            admin_only: config.admin_only,
            camera_type: config.camera_type,
            device: config.device.clone(),
            resolution: config.resolution.clone(),
            framerate: config.framerate,
            rotation: config.rotation,
            source_url: config.source_url.clone(),
            source_username: config.source_username.clone(),
            source_password_set: !config.source_password.is_empty(),
            source_extra: config.source_extra.clone(),
            extra_motion_options: config.extra_motion_options.clone(),
            created_at: config.created_at.clone(),
            updated_at: config.updated_at.clone(),
            streaming: config.streaming.clone(),
            overlay: config.overlay.clone(),
            pictures: config.pictures.clone(),
            movies: config.movies.clone(),
            timelapse: config.timelapse.clone(),
            motion: config.motion.clone(),
            schedule: config.schedule.clone(),
            notifications: NotificationSettingsPublic::from_settings(&config.notifications),
            upload: UploadSettingsPublic::from_settings(&config.upload),
            actions: config.actions.clone(),
            ptz: PtzSettingsPublic::from(&config.ptz),
            voice: Some(VoiceSettingsPublic::from(&config.voice)),
            urls,
            state,
        }
    }

    /// Removes secret-bearing configuration values for guest responses.
    ///
    /// Admin responses keep these fields because the camera editor needs them;
    /// guests only need the operational shape, URLs and metadata.
    pub fn redact_for_guest(&mut self) {
        self.source_url.clear();
        self.source_username.clear();
        self.source_extra.clear();
        self.extra_motion_options.clear();
        for button in &mut self.actions.buttons {
            button.command.clear();
        }
        self.notifications.webhook.url.clear();
        self.notifications.webhook.body_template.clear();
        self.notifications.shell.event_start.clear();
        self.notifications.shell.event_end.clear();
        self.notifications.shell.picture_save.clear();
        self.notifications.shell.movie_end.clear();
        self.notifications.email.smtp_host.clear();
        self.notifications.email.username.clear();
        self.notifications.email.from.clear();
        self.notifications.email.to.clear();
        self.notifications.email.subject.clear();
        self.upload.host.clear();
        self.upload.url.clear();
        self.upload.path.clear();
        self.upload.username.clear();
        self.ptz = PtzSettingsPublic {
            enabled: false,
            device_url: String::new(),
            profile_token: String::new(),
            username: String::new(),
            password_set: false,
        };
        self.voice = None;
        self.state.voice = None;
    }
}

/// Public webhook settings (no secrets to redact).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookSettingsPublic {
    /// Whether the webhook is enabled.
    pub enabled: bool,
    /// Target URL.
    pub url: String,
    /// HTTP method.
    pub method: String,
    /// Payload encoding.
    pub body_type: WebhookBodyType,
    /// Body template.
    pub body_template: String,
    /// TLS verification flag.
    pub verify_tls: bool,
}

impl From<&WebhookSettings> for WebhookSettingsPublic {
    fn from(settings: &WebhookSettings) -> Self {
        Self {
            enabled: settings.enabled,
            url: settings.url.clone(),
            method: settings.method.clone(),
            body_type: settings.body_type,
            body_template: settings.body_template.clone(),
            verify_tls: settings.verify_tls,
        }
    }
}

/// Public email settings with `password_set` instead of the password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailSettingsPublic {
    /// Whether email notifications are enabled.
    pub enabled: bool,
    /// SMTP hostname.
    pub smtp_host: String,
    /// SMTP port.
    pub smtp_port: u32,
    /// SMTP transport security.
    pub tls: EmailTls,
    /// SMTP username.
    pub username: String,
    /// Whether an SMTP password is stored.
    pub password_set: bool,
    /// Verify TLS certificates.
    pub verify_tls: bool,
    /// Sender address.
    pub from: String,
    /// Recipient addresses.
    pub to: String,
    /// Subject template.
    pub subject: String,
    /// Attach the event picture.
    pub attach_picture: bool,
}

impl From<&EmailSettings> for EmailSettingsPublic {
    fn from(settings: &EmailSettings) -> Self {
        Self {
            enabled: settings.enabled,
            smtp_host: settings.smtp_host.clone(),
            smtp_port: settings.smtp_port,
            tls: settings.tls,
            username: settings.username.clone(),
            password_set: !settings.password.is_empty(),
            verify_tls: settings.verify_tls,
            from: settings.from.clone(),
            to: settings.to.clone(),
            subject: settings.subject.clone(),
            attach_picture: settings.attach_picture,
        }
    }
}

/// Public Telegram settings with `bot_token_set` instead of the token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramSettingsPublic {
    /// Whether Telegram notifications are enabled.
    pub enabled: bool,
    /// Whether a bot token is stored.
    pub bot_token_set: bool,
    /// Target chat id.
    pub chat_id: String,
    /// Optional thread id.
    pub thread_id: String,
    /// Send text before media.
    pub text_first: bool,
    /// Also send movies.
    pub send_movies: bool,
}

impl From<&TelegramSettings> for TelegramSettingsPublic {
    fn from(settings: &TelegramSettings) -> Self {
        Self {
            enabled: settings.enabled,
            bot_token_set: !settings.bot_token.is_empty(),
            chat_id: settings.chat_id.clone(),
            thread_id: settings.thread_id.clone(),
            text_first: settings.text_first,
            send_movies: settings.send_movies,
        }
    }
}

/// Public notification settings with secrets redacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationSettingsPublic {
    /// Webhook settings.
    pub webhook: WebhookSettingsPublic,
    /// Shell command hooks.
    pub shell: ShellSettings,
    /// Email settings with redacted password.
    pub email: EmailSettingsPublic,
    /// Telegram settings with redacted token.
    pub telegram: TelegramSettingsPublic,
}

impl NotificationSettingsPublic {
    /// Converts internal notification settings to their redacted public form.
    pub fn from_settings(settings: &NotificationSettings) -> Self {
        Self {
            webhook: WebhookSettingsPublic::from(&settings.webhook),
            shell: settings.shell.clone(),
            email: EmailSettingsPublic::from(&settings.email),
            telegram: TelegramSettingsPublic::from(&settings.telegram),
        }
    }
}

/// Public upload settings with `password_set` instead of the password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadSettingsPublic {
    /// Whether uploads are enabled.
    pub enabled: bool,
    /// Upload service.
    pub service: UploadService,
    /// FTP/FTPS host.
    pub host: String,
    /// FTP/FTPS port.
    pub port: u32,
    /// WebDAV base URL.
    pub url: String,
    /// Remote directory path.
    pub path: String,
    /// Upload username.
    pub username: String,
    /// Whether an upload password is stored.
    pub password_set: bool,
    /// Verify TLS certificates.
    pub verify_tls: bool,
    /// Delete local files after upload.
    pub delete_local: bool,
}

impl UploadSettingsPublic {
    /// Converts internal upload settings to their redacted public form.
    pub fn from_settings(settings: &UploadSettings) -> Self {
        Self {
            enabled: settings.enabled,
            service: settings.service,
            host: settings.host.clone(),
            port: settings.port,
            url: settings.url.clone(),
            path: settings.path.clone(),
            username: settings.username.clone(),
            password_set: !settings.password.is_empty(),
            verify_tls: settings.verify_tls,
            delete_local: settings.delete_local,
        }
    }
}

/// Public PTZ settings with `password_set` instead of the password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtzSettingsPublic {
    /// Whether automatic PTZ detection and control is enabled.
    pub enabled: bool,
    /// ONVIF device service URL override.
    pub device_url: String,
    /// ONVIF media profile token override.
    pub profile_token: String,
    /// ONVIF username override.
    pub username: String,
    /// Whether a PTZ password override is stored.
    pub password_set: bool,
}

impl From<&PtzSettings> for PtzSettingsPublic {
    fn from(settings: &PtzSettings) -> Self {
        Self {
            enabled: settings.enabled,
            device_url: settings.device_url.clone(),
            profile_token: settings.profile_token.clone(),
            username: settings.username.clone(),
            password_set: !settings.password.is_empty(),
        }
    }
}

/// Public voice settings (no secrets to redact).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct VoiceSettingsPublic {
    /// Output target for live voice playback.
    pub output: VoiceOutput,
}

impl From<&VoiceSettings> for VoiceSettingsPublic {
    fn from(settings: &VoiceSettings) -> Self {
        Self {
            output: settings.output,
        }
    }
}
