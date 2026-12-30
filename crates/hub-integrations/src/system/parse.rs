//! Pure parsers and fixture-friendly readers for Linux system metrics.
//!
//! Everything that reads `/proc` or `/sys` accepts an explicit root path so
//! tests can supply fixture directories; no global paths are hard-coded here.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use hub_core::{DiskStats, GpuStats, MemoryStats};
use serde::{Deserialize, Serialize};

const MAX_LOAD_AVERAGE: f64 = 100_000.0;
const MAX_UPTIME_SECONDS: f64 = 1.0e12;
const MIN_TEMPERATURE_C: f64 = -50.0;
const MAX_TEMPERATURE_C: f64 = 200.0;
const MAX_SYSFS_FILE_BYTES: u64 = 8 * 1024;
const MAX_GPU_NAME_CHARS: usize = 100;

/// Cumulative CPU jiffies from the aggregate `cpu` line of `/proc/stat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CpuTimes {
    /// Total jiffies across user..steal columns.
    pub total: u64,
    /// Idle plus iowait jiffies.
    pub idle: u64,
}

/// Clamps a percentage to the finite range `0.0..=100.0`.
pub fn clamp_percent(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

fn clamp_temperature(value: f64) -> Option<f64> {
    if value.is_finite() {
        Some(value.clamp(MIN_TEMPERATURE_C, MAX_TEMPERATURE_C))
    } else {
        None
    }
}

/// Parses the aggregate `cpu` line of `/proc/stat`.
pub fn parse_proc_stat(text: &str) -> Option<CpuTimes> {
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(label) = fields.next() else {
            continue;
        };
        if label != "cpu" {
            continue;
        }
        let mut values = [0_u64; 8];
        let mut count = 0_usize;
        for field in fields {
            if count == values.len() {
                break;
            }
            let Ok(value) = field.parse::<u64>() else {
                break;
            };
            values[count] = value;
            count += 1;
        }
        if count < 4 {
            return None;
        }
        let idle = values[3].saturating_add(values[4]);
        let total = values
            .iter()
            .fold(0_u64, |sum, value| sum.saturating_add(*value));
        return Some(CpuTimes { total, idle });
    }
    None
}

/// Computes CPU usage percentage between two samples (0.0 when no time
/// elapsed or counters moved backwards).
pub fn cpu_usage_percent(previous: &CpuTimes, current: &CpuTimes) -> f64 {
    let Some(total_delta) = current.total.checked_sub(previous.total) else {
        return 0.0;
    };
    if total_delta == 0 {
        return 0.0;
    }
    let idle_delta = current.idle.saturating_sub(previous.idle).min(total_delta);
    let busy_delta = total_delta - idle_delta;
    clamp_percent(busy_delta as f64 / total_delta as f64 * 100.0)
}

/// Parses `/proc/meminfo` into memory metrics (`used = total - available`).
pub fn parse_meminfo(text: &str) -> Option<MemoryStats> {
    let mut total_kb: Option<u64> = None;
    let mut available_kb: Option<u64> = None;
    let mut fallback_kb = 0_u64;
    let mut has_fallback = false;
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(value) = rest
            .split_whitespace()
            .next()
            .and_then(|token| token.parse::<u64>().ok())
        else {
            continue;
        };
        match key.trim() {
            "MemTotal" => total_kb = Some(value),
            "MemAvailable" => available_kb = Some(value),
            "MemFree" | "Buffers" | "Cached" => {
                fallback_kb = fallback_kb.saturating_add(value);
                has_fallback = true;
            }
            _ => {}
        }
    }
    let total_kb = total_kb?;
    let available_kb = available_kb.unwrap_or(if has_fallback { fallback_kb } else { 0 });
    let total_bytes = total_kb.saturating_mul(1024);
    let available_bytes = available_kb.saturating_mul(1024).min(total_bytes);
    let used_bytes = total_bytes.saturating_sub(available_bytes);
    let usage_percent = if total_bytes > 0 {
        clamp_percent(used_bytes as f64 / total_bytes as f64 * 100.0)
    } else {
        0.0
    };
    Some(MemoryStats {
        used_bytes,
        total_bytes,
        usage_percent,
    })
}

/// Parses the 1-minute load average from `/proc/loadavg`.
pub fn parse_loadavg(text: &str) -> Option<f64> {
    let value = text.split_whitespace().next()?.parse::<f64>().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    Some(value.min(MAX_LOAD_AVERAGE))
}

/// Parses the uptime in whole seconds from `/proc/uptime`.
pub fn parse_uptime_seconds(text: &str) -> Option<u64> {
    let value = text.split_whitespace().next()?.parse::<f64>().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    Some(value.min(MAX_UPTIME_SECONDS).floor() as u64)
}

/// Converts a sysfs millidegree reading to clamped Celsius.
pub fn parse_millidegrees_celsius(text: &str) -> Option<f64> {
    let millidegrees = text.trim().parse::<f64>().ok()?;
    clamp_temperature(millidegrees / 1000.0)
}

/// Parses a non-negative integer sysfs attribute.
pub fn parse_sysfs_u64(text: &str) -> Option<u64> {
    text.trim().parse::<u64>().ok()
}

/// Parses the kernel release from `/proc/sys/kernel/osrelease`.
pub fn parse_kernel_release(text: &str) -> String {
    text.trim().to_owned()
}

/// Parses the hostname from `/proc/sys/kernel/hostname`.
pub fn parse_hostname(text: &str) -> String {
    text.trim().to_owned()
}

/// Parsed subset of `/etc/os-release`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OsRelease {
    /// `ID` field.
    pub id: String,
    /// `NAME` field.
    pub name: String,
    /// `VERSION_ID` field.
    pub version_id: String,
    /// `PRETTY_NAME` field.
    pub pretty_name: String,
}

/// Parses `/etc/os-release` key/value lines.
pub fn parse_os_release(text: &str) -> OsRelease {
    let mut release = OsRelease::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, raw_value)) = line.split_once('=') else {
            continue;
        };
        let value = raw_value
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .to_owned();
        match key.trim() {
            "ID" => release.id = value,
            "NAME" => release.name = value,
            "VERSION_ID" => release.version_id = value,
            "PRETTY_NAME" => release.pretty_name = value,
            _ => {}
        }
    }
    release
}

/// Converts raw `statvfs` counters into [`DiskStats`].
pub fn disk_stats_from_raw(
    mount: &str,
    blocks: u64,
    blocks_free: u64,
    blocks_available: u64,
    fragment_size: u64,
) -> DiskStats {
    let total_bytes = blocks.saturating_mul(fragment_size);
    let free_blocks = blocks_free.min(blocks);
    let used_bytes = blocks
        .saturating_sub(free_blocks)
        .saturating_mul(fragment_size)
        .min(total_bytes);
    let available_bytes = blocks_available
        .min(blocks)
        .saturating_mul(fragment_size)
        .min(total_bytes);
    let usable_bytes = used_bytes.saturating_add(available_bytes);
    let usage_percent = if usable_bytes > 0 {
        clamp_percent(used_bytes as f64 / usable_bytes as f64 * 100.0)
    } else {
        0.0
    };
    DiskStats {
        mount: mount.to_owned(),
        used_bytes,
        total_bytes,
        usage_percent,
    }
}

/// Reads filesystem usage for `mount` via `statvfs` (safe wrapper).
pub fn read_disk_stats(mount: &Path) -> Option<DiskStats> {
    let stats = rustix::fs::statvfs(mount).ok()?;
    Some(disk_stats_from_raw(
        &mount.to_string_lossy(),
        stats.f_blocks,
        stats.f_bfree,
        stats.f_bavail,
        stats.f_frsize,
    ))
}

/// Reads at most `max_bytes` from a small sysfs/procfs file as lossy UTF-8.
pub(crate) fn read_bounded_file(path: &Path, max_bytes: u64) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buffer = Vec::new();
    file.take(max_bytes).read_to_end(&mut buffer).ok()?;
    Some(String::from_utf8_lossy(&buffer).into_owned())
}

fn read_sysfs_text(path: &Path) -> Option<String> {
    read_bounded_file(path, MAX_SYSFS_FILE_BYTES)
}

fn read_first_temp_input(directory: &Path) -> Option<f64> {
    for name in ["temp1_input", "temp2_input", "temp3_input"] {
        if let Some(celsius) = read_sysfs_text(&directory.join(name))
            .and_then(|text| parse_millidegrees_celsius(&text))
        {
            return Some(celsius);
        }
    }
    None
}

/// Reads CPU temperature from an hwmon root (`coretemp` preferred, then
/// `k10temp`/`zenpower`).
pub fn read_hwmon_coretemp_c(hwmon_root: &Path) -> Option<f64> {
    let entries = std::fs::read_dir(hwmon_root).ok()?;
    let mut candidates: Vec<(u8, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = read_sysfs_text(&path.join("name")) else {
            continue;
        };
        let priority = match name.trim() {
            "coretemp" => 0,
            "k10temp" | "zenpower" => 1,
            _ => continue,
        };
        candidates.push((priority, path));
    }
    candidates.sort();
    candidates
        .iter()
        .find_map(|(_, directory)| read_first_temp_input(directory))
}

/// Reads CPU temperature from `/sys/class/thermal/thermal_zone*`.
pub fn read_thermal_zone_c(thermal_root: &Path) -> Option<f64> {
    let entries = std::fs::read_dir(thermal_root).ok()?;
    let mut candidates: Vec<(u8, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let kind = read_sysfs_text(&path.join("type")).unwrap_or_default();
        let trimmed = kind.trim();
        let priority = if trimmed.contains("x86_pkg_temp")
            || trimmed.contains("coretemp")
            || trimmed.contains("cpu")
            || trimmed.contains("soc_thermal")
        {
            0
        } else {
            1
        };
        candidates.push((
            priority,
            entry.file_name().to_string_lossy().into_owned(),
            path,
        ));
    }
    candidates.sort_by(|left, right| (left.0, &left.1).cmp(&(right.0, &right.1)));
    candidates.iter().find_map(|(_, _, directory)| {
        read_sysfs_text(&directory.join("temp")).and_then(|text| parse_millidegrees_celsius(&text))
    })
}

/// Reads CPU temperature, preferring hwmon `coretemp` and falling back to
/// thermal zones.
pub fn read_cpu_temperature(hwmon_root: &Path, thermal_root: &Path) -> Option<f64> {
    read_hwmon_coretemp_c(hwmon_root).or_else(|| read_thermal_zone_c(thermal_root))
}

fn is_amdgpu_device(device: &Path) -> bool {
    let uevent = read_sysfs_text(&device.join("uevent")).unwrap_or_default();
    if uevent.lines().any(|line| line.trim() == "DRIVER=amdgpu") {
        return true;
    }
    std::fs::read_link(device.join("driver"))
        .ok()
        .and_then(|target| target.file_name().map(|name| name == "amdgpu"))
        .unwrap_or(false)
}

fn read_gpu_hwmon_temp(hwmon_root: &Path) -> Option<f64> {
    let entries = std::fs::read_dir(hwmon_root).ok()?;
    let mut directories: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    directories.sort();
    directories
        .iter()
        .find_map(|directory| read_first_temp_input(directory))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => text[..end].to_owned(),
        None => text.to_owned(),
    }
}

fn read_amd_gpu_device(device: &Path) -> Option<GpuStats> {
    if !is_amdgpu_device(device) {
        return None;
    }
    let usage_percent = read_sysfs_text(&device.join("gpu_busy_percent"))
        .and_then(|text| parse_sysfs_u64(&text))
        .map(|value| clamp_percent(value as f64))
        .unwrap_or(0.0);
    let memory_total_bytes = read_sysfs_text(&device.join("mem_info_vram_total"))
        .and_then(|text| parse_sysfs_u64(&text))
        .unwrap_or(0);
    let mut memory_used_bytes = read_sysfs_text(&device.join("mem_info_vram_used"))
        .and_then(|text| parse_sysfs_u64(&text))
        .unwrap_or(0);
    if memory_total_bytes > 0 {
        memory_used_bytes = memory_used_bytes.min(memory_total_bytes);
    }
    let temperature_c = read_gpu_hwmon_temp(&device.join("hwmon"));
    let name = read_sysfs_text(&device.join("product_name"))
        .map(|text| text.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "AMD GPU".to_owned());
    Some(GpuStats {
        name: truncate_chars(&name, MAX_GPU_NAME_CHARS),
        usage_percent,
        memory_used_bytes,
        memory_total_bytes,
        temperature_c,
    })
}

/// Reads AMD GPU metrics from `/sys/class/drm/card*/device` when an `amdgpu`
/// device is present.
pub fn read_amd_gpu(drm_root: &Path) -> Option<GpuStats> {
    let entries = std::fs::read_dir(drm_root).ok()?;
    let mut devices: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("card"))
        .map(|entry| entry.path().join("device"))
        .filter(|device| device.is_dir())
        .collect();
    devices.sort();
    devices
        .iter()
        .find_map(|device| read_amd_gpu_device(device))
}
