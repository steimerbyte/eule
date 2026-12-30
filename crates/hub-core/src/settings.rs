//! Global hub settings.

use serde::{Deserialize, Serialize};

use crate::{CoreError, validate};

/// Default display name of the hub.
pub const DEFAULT_SERVER_NAME: &str = crate::APP_DISPLAY_NAME;
/// Default UI language.
pub const DEFAULT_LANGUAGE: &str = "de";
/// Default IANA timezone.
pub const DEFAULT_TIMEZONE: &str = "Europe/Berlin";
/// Default media root (expanded by the server to the user's home directory).
pub const DEFAULT_MEDIA_ROOT: &str = "~/.local/share/camera-hub/data/media";

/// Complete hub settings document (`GET/PUT /api/v1/settings`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// General display and locale settings.
    pub general: GeneralSettings,
    /// Media storage and retention settings.
    pub storage: StorageSettings,
    /// System and job-timeout settings.
    pub system: SystemSettings,
}

impl Settings {
    /// Validates all settings groups.
    pub fn validate(&self) -> Result<(), CoreError> {
        self.general.validate()?;
        self.storage.validate()?;
        self.system.validate()?;
        Ok(())
    }
}

/// General hub settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GeneralSettings {
    /// Server display name.
    pub server_name: String,
    /// UI language code.
    pub language: String,
    /// IANA timezone used for schedules and media dates.
    pub timezone: String,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            server_name: DEFAULT_SERVER_NAME.to_owned(),
            language: DEFAULT_LANGUAGE.to_owned(),
            timezone: DEFAULT_TIMEZONE.to_owned(),
        }
    }
}

impl GeneralSettings {
    /// Validates general settings.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate::validate_text("general.server_name", &self.server_name, 1, 100)?;
        validate::validate_text("general.language", &self.language, 2, 16)?;
        if !self
            .language
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch == '-')
        {
            return Err(CoreError::validation(
                "general.language",
                "must be a lowercase language code such as 'de' or 'en'",
            ));
        }
        validate::validate_text("general.timezone", &self.timezone, 1, 64)?;
        let valid_timezone = self
            .timezone
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '+' | '-' | '/'))
            && !self.timezone.contains("..")
            && !self.timezone.starts_with('/');
        if !valid_timezone {
            return Err(CoreError::validation(
                "general.timezone",
                "must be an IANA timezone name such as 'Europe/Berlin'",
            ));
        }
        Ok(())
    }
}

/// Media storage settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageSettings {
    /// Media root directory; camera media lives under `<media_root>/<camera_id>/<kind>/...`.
    pub media_root: String,
    /// Interval between retention cleanup runs.
    pub cleanup_interval_hours: u32,
    /// Disk usage percentage that triggers a warning in the UI.
    pub disk_warning_percent: u32,
}

impl Default for StorageSettings {
    fn default() -> Self {
        Self {
            media_root: DEFAULT_MEDIA_ROOT.to_owned(),
            cleanup_interval_hours: 12,
            disk_warning_percent: 90,
        }
    }
}

impl StorageSettings {
    /// Validates storage settings.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate::validate_text("storage.media_root", &self.media_root, 1, 4096)?;
        if self.media_root.split('/').any(|part| part == "..") {
            return Err(CoreError::validation(
                "storage.media_root",
                "must not contain '..' path segments",
            ));
        }
        validate::validate_u32_range(
            "storage.cleanup_interval_hours",
            self.cleanup_interval_hours,
            1,
            168,
        )?;
        validate::validate_u32_range(
            "storage.disk_warning_percent",
            self.disk_warning_percent,
            1,
            100,
        )?;
        Ok(())
    }
}

/// System and bounded-job settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SystemSettings {
    /// Whether host reboot controls are enabled (no power API in v1).
    pub enable_reboot: bool,
    /// Timeout for zip archive jobs (capped at one hour).
    pub zip_timeout_seconds: u32,
    /// Timeout for timelapse jobs (capped at one hour).
    pub timelapse_timeout_seconds: u32,
}

impl Default for SystemSettings {
    fn default() -> Self {
        Self {
            enable_reboot: false,
            zip_timeout_seconds: 300,
            timelapse_timeout_seconds: 600,
        }
    }
}

impl SystemSettings {
    /// Validates system settings.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate::validate_u32_range(
            "system.zip_timeout_seconds",
            self.zip_timeout_seconds,
            1,
            3600,
        )?;
        validate::validate_u32_range(
            "system.timelapse_timeout_seconds",
            self.timelapse_timeout_seconds,
            1,
            3600,
        )?;
        Ok(())
    }
}
