//! Core domain types, configuration and shared errors for camera-hub.
//!
//! `hub-core` is dependency-light: it provides typed, serializable models for
//! settings, cameras, media, events, auth and system information plus
//! validation, secret-redaction and secret-preservation helpers. It performs
//! no I/O and has no database, HTTP or process dependencies.

#![forbid(unsafe_code)]

mod auth;
mod camera;
mod error;
mod events;
mod media;
mod settings;
mod system;
mod validate;

pub use auth::{
    ApiKeyCreated, ApiKeySummary, AuthSettings, AuthSettingsUpdate, Capabilities, MeResponse, Role,
    SetupStatus, UserSummary,
};
pub use camera::{
    ActionButton, ActionsSettings, CameraConfig, CameraPublic, CameraState, CameraType, CameraUrls,
    EmailSettings, EmailSettingsPublic, EmailTls, MotionSettings, MovieCodec, MovieMode,
    MoviesSettings, NotificationSettings, NotificationSettingsPublic, OverlaySettings, PictureMode,
    PicturesSettings, PtzCapability, PtzProtocol, PtzSettings, PtzSettingsPublic, ScheduleDays,
    ScheduleMode, ScheduleSettings, ShellSettings, StreamingSettings, TelegramSettings,
    TelegramSettingsPublic, TimeRange, TimelapseSettings, UploadService, UploadSettings,
    UploadSettingsPublic, VoiceCapability, VoiceOutput, VoiceProtocol, VoiceSettings,
    VoiceSettingsPublic, VoiceState, WebhookBodyType, WebhookSettings, WebhookSettingsPublic,
};
pub use error::CoreError;
pub use events::{EventRecord, EventType};
pub use media::{
    MediaItem, MediaKind, MediaPage, MediaPathParts, build_media_rel_path,
    normalize_media_rel_path, parse_media_rel_path,
};
pub use settings::{
    DEFAULT_LANGUAGE, DEFAULT_MEDIA_ROOT, DEFAULT_SERVER_NAME, DEFAULT_TIMEZONE, GeneralSettings,
    Settings, StorageSettings, SystemSettings,
};
pub use system::{
    AppManifest, CpuStats, DiscoverDevice, DiskStats, Format, GpuStats, LogInfo, ManifestIcon,
    MemoryStats, SystemInfo, SystemStats,
};

/// Base path for the versioned HTTP API.
pub const API_PREFIX: &str = "/api/v1";

/// Product display name shown in the UI and API metadata.
pub const APP_DISPLAY_NAME: &str = "Eule";

/// Product tagline shown in the UI.
pub const APP_TAGLINE: &str = "Selbstgehostete Kameraüberwachung mit Weitblick";
