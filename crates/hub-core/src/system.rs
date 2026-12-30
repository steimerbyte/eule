//! System statistics, info, discovery, logs and manifest DTOs.

use serde::{Deserialize, Serialize};

use crate::{APP_DISPLAY_NAME, APP_TAGLINE};

/// CPU metrics matching the workstation system-stats widget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CpuStats {
    /// CPU usage percentage (0..=100).
    pub usage_percent: f64,
    /// 1-minute load average.
    pub load_1m: f64,
    /// CPU temperature in degrees Celsius, or `null` when unavailable.
    pub temperature_c: Option<f64>,
}

/// Memory metrics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct MemoryStats {
    /// Used memory in bytes.
    pub used_bytes: u64,
    /// Total memory in bytes.
    pub total_bytes: u64,
    /// Memory usage percentage (0..=100).
    pub usage_percent: f64,
}

/// GPU metrics, omitted when no GPU is present.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GpuStats {
    /// GPU name.
    pub name: String,
    /// GPU utilization percentage (0..=100).
    pub usage_percent: f64,
    /// Used VRAM in bytes.
    pub memory_used_bytes: u64,
    /// Total VRAM in bytes.
    pub memory_total_bytes: u64,
    /// GPU temperature in degrees Celsius, or `null`.
    pub temperature_c: Option<f64>,
}

/// Disk metrics for the media/root filesystem.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DiskStats {
    /// Mount point.
    pub mount: String,
    /// Used bytes.
    pub used_bytes: u64,
    /// Total bytes.
    pub total_bytes: u64,
    /// Disk usage percentage (0..=100).
    pub usage_percent: f64,
}

/// Response of `GET /api/v1/system/stats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SystemStats {
    /// RFC 3339 UTC timestamp when the sample was generated.
    pub generated_at: String,
    /// CPU metrics.
    pub cpu: CpuStats,
    /// Memory metrics.
    pub memory: MemoryStats,
    /// GPU metrics; omitted when unavailable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu: Option<GpuStats>,
    /// Disk metrics.
    pub disk: DiskStats,
    /// Host uptime in seconds.
    pub uptime_seconds: u64,
}

/// Response of `GET /api/v1/system/info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SystemInfo {
    /// camera-hub version.
    pub version: String,
    /// Configured server name.
    pub server_name: String,
    /// Configured UI language.
    pub language: String,
    /// Configured IANA timezone.
    pub timezone: String,
    /// Number of configured cameras.
    pub camera_count: u32,
    /// Hub process uptime in seconds.
    pub uptime_seconds: u64,
}

/// A supported capture format of a local device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Format {
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Maximum framerate for this format.
    pub framerate: u32,
}

/// A discovered local capture device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverDevice {
    /// Device path, e.g. `/dev/video0`.
    pub id: String,
    /// Human-readable device name.
    pub name: String,
    /// Supported capture formats.
    #[serde(default)]
    pub formats: Vec<Format>,
}

/// Metadata for a log file listed by `GET /api/v1/logs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogInfo {
    /// Log file name (safe single path segment).
    pub name: String,
    /// File size in bytes.
    pub size_bytes: u64,
    /// RFC 3339 UTC last-modification timestamp.
    pub modified_at: String,
}

/// PWA manifest icon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestIcon {
    /// Icon URL relative to the SPA root.
    pub src: String,
    /// Icon sizes, e.g. `192x192`.
    pub sizes: String,
    /// MIME type (JSON field `type`).
    #[serde(rename = "type")]
    pub icon_type: String,
}

/// Response of `GET /api/v1/manifest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppManifest {
    /// Full application name.
    pub name: String,
    /// Short application name.
    pub short_name: String,
    /// Description.
    pub description: String,
    /// Start URL.
    pub start_url: String,
    /// Display mode.
    pub display: String,
    /// Background color.
    pub background_color: String,
    /// Theme color.
    pub theme_color: String,
    /// Icons.
    pub icons: Vec<ManifestIcon>,
}

impl Default for AppManifest {
    fn default() -> Self {
        Self {
            name: APP_DISPLAY_NAME.to_owned(),
            short_name: APP_DISPLAY_NAME.to_owned(),
            description: format!(
                "{APP_TAGLINE}: Live-Ansicht, Bewegungserkennung, Medienarchiv und Automationen."
            ),
            start_url: "/".to_owned(),
            display: "standalone".to_owned(),
            background_color: "#081426".to_owned(),
            theme_color: "#0d1b33".to_owned(),
            icons: Vec::new(),
        }
    }
}
