//! System statistics sampler, hub/system info and log access.

pub mod logs;
pub mod parse;

pub use logs::{LogError, LogService, MAX_LOG_LINES, validate_log_name};
pub use parse::{CpuTimes, OsRelease};

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use hub_core::{CpuStats, DiskStats, Settings, SystemInfo, SystemStats};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default interval between background samples.
pub const DEFAULT_SAMPLE_INTERVAL: Duration = Duration::from_secs(2);
/// Maximum samples kept in the optional history ring.
pub const HISTORY_CAPACITY: usize = 60;

const MIN_SAMPLE_INTERVAL: Duration = Duration::from_millis(10);
const MAX_SAMPLE_INTERVAL: Duration = Duration::from_secs(60);
const PROC_READ_MAX_BYTES: u64 = 64 * 1024;
const DISK_MOUNT: &str = "/home";
const HWMON_ROOT: &str = "/sys/class/hwmon";
const THERMAL_ROOT: &str = "/sys/class/thermal";
const DRM_ROOT: &str = "/sys/class/drm";

fn read_proc_text(path: &str) -> Option<String> {
    parse::read_bounded_file(Path::new(path), PROC_READ_MAX_BYTES)
}

struct SystemSampler {
    previous_cpu: Option<CpuTimes>,
}

impl SystemSampler {
    fn new() -> Self {
        let previous_cpu = read_proc_text("/proc/stat")
            .as_deref()
            .and_then(parse::parse_proc_stat);
        Self { previous_cpu }
    }

    fn sample(&mut self) -> SystemStats {
        let current_cpu = read_proc_text("/proc/stat")
            .as_deref()
            .and_then(parse::parse_proc_stat);
        let usage_percent = match (self.previous_cpu, current_cpu) {
            (Some(previous), Some(current)) => parse::cpu_usage_percent(&previous, &current),
            _ => 0.0,
        };
        if current_cpu.is_some() {
            self.previous_cpu = current_cpu;
        }
        let load_1m = read_proc_text("/proc/loadavg")
            .and_then(|text| parse::parse_loadavg(&text))
            .unwrap_or(0.0);
        let temperature_c =
            parse::read_cpu_temperature(Path::new(HWMON_ROOT), Path::new(THERMAL_ROOT));
        let memory = read_proc_text("/proc/meminfo")
            .as_deref()
            .and_then(parse::parse_meminfo)
            .unwrap_or_default();
        let gpu = parse::read_amd_gpu(Path::new(DRM_ROOT));
        let disk = parse::read_disk_stats(Path::new(DISK_MOUNT))
            .or_else(|| parse::read_disk_stats(Path::new("/")))
            .unwrap_or_else(|| DiskStats {
                mount: DISK_MOUNT.to_owned(),
                ..DiskStats::default()
            });
        let uptime_seconds = read_proc_text("/proc/uptime")
            .and_then(|text| parse::parse_uptime_seconds(&text))
            .unwrap_or(0);
        SystemStats {
            generated_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            cpu: CpuStats {
                usage_percent: parse::clamp_percent(usage_percent),
                load_1m,
                temperature_c,
            },
            memory,
            gpu,
            disk,
            uptime_seconds,
        }
    }
}

/// Error returned when the background monitor cannot be started.
#[derive(Debug, Error)]
pub enum SystemMonitorError {
    /// [`SystemMonitor::start`] needs an active Tokio runtime.
    #[error("system monitor requires an active tokio runtime")]
    NoRuntime,
}

struct MonitorRuntime {
    task: Option<tokio::task::JoinHandle<()>>,
    stop: Option<tokio::sync::watch::Sender<bool>>,
    active: bool,
    generation: u64,
}

impl MonitorRuntime {
    fn new() -> Self {
        Self {
            task: None,
            stop: None,
            active: false,
            generation: 0,
        }
    }
}

/// Background sampler keeping the latest [`SystemStats`] in memory.
///
/// `new()` samples once synchronously so [`SystemMonitor::current_stats`] is
/// always populated; [`SystemMonitor::start`] then updates every
/// [`DEFAULT_SAMPLE_INTERVAL`] (or the interval given to
/// [`SystemMonitor::with_interval`]). Failed metric reads fall back to
/// defaults and never terminate the loop.
pub struct SystemMonitor {
    stats: Arc<RwLock<SystemStats>>,
    history: Arc<RwLock<VecDeque<SystemStats>>>,
    interval: Duration,
    runtime: Arc<Mutex<MonitorRuntime>>,
}

impl Default for SystemMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemMonitor {
    /// Creates a monitor with the default 2 second interval.
    pub fn new() -> Self {
        Self::with_interval(DEFAULT_SAMPLE_INTERVAL)
    }

    /// Creates a monitor with a clamped interval (`10ms..=60s`).
    pub fn with_interval(interval: Duration) -> Self {
        let interval = interval.clamp(MIN_SAMPLE_INTERVAL, MAX_SAMPLE_INTERVAL);
        let initial = SystemSampler::new().sample();
        Self {
            stats: Arc::new(RwLock::new(initial)),
            history: Arc::new(RwLock::new(VecDeque::with_capacity(HISTORY_CAPACITY))),
            interval,
            runtime: Arc::new(Mutex::new(MonitorRuntime::new())),
        }
    }

    /// Returns a snapshot of the latest system stats.
    pub fn current_stats(&self) -> SystemStats {
        read_stats(&self.stats)
    }

    /// Returns up to the last [`HISTORY_CAPACITY`] samples (oldest first).
    pub fn history(&self) -> Vec<SystemStats> {
        read_history(&self.history)
    }

    /// Starts the background sampler. Idempotent while already running.
    pub fn start(&self) -> Result<(), SystemMonitorError> {
        let handle =
            tokio::runtime::Handle::try_current().map_err(|_| SystemMonitorError::NoRuntime)?;
        let mut runtime = lock_runtime(&self.runtime);
        if runtime
            .task
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return Ok(());
        }
        runtime.active = true;
        runtime.generation = runtime.generation.wrapping_add(1);
        let generation = runtime.generation;
        let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
        let stats = Arc::clone(&self.stats);
        let history = Arc::clone(&self.history);
        let monitor_runtime = Arc::clone(&self.runtime);
        let interval = self.interval;
        let task = handle.spawn(async move {
            let mut sampler = SystemSampler::new();
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        let snapshot = sampler.sample();
                        // Commit under the runtime lock so stop() returns only
                        // after any in-flight sample has either committed or
                        // been discarded by the generation check.
                        let runtime_guard = lock_runtime(&monitor_runtime);
                        if !runtime_guard.active || runtime_guard.generation != generation {
                            break;
                        }
                        store_stats(&stats, &snapshot);
                        push_history(&history, &snapshot);
                    }
                }
            }
        });
        runtime.task = Some(task);
        runtime.stop = Some(stop_tx);
        Ok(())
    }

    /// Stops the background sampler if it is running.
    pub fn stop(&self) {
        let mut runtime = lock_runtime(&self.runtime);
        runtime.active = false;
        if let Some(stop) = runtime.stop.take() {
            let _ = stop.send(true);
        }
        if let Some(task) = runtime.task.take() {
            task.abort();
        }
    }

    /// Returns whether the background sampler is currently running.
    pub fn is_running(&self) -> bool {
        let runtime = lock_runtime(&self.runtime);
        runtime
            .task
            .as_ref()
            .is_some_and(|task| !task.is_finished())
    }
}

impl Drop for SystemMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

// The lock only guards a plain-data snapshot that is always replaced as a
// whole value; recovering the guard after a panic cannot observe torn state.
fn read_stats(stats: &RwLock<SystemStats>) -> SystemStats {
    match stats.read() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

fn read_history(history: &RwLock<VecDeque<SystemStats>>) -> Vec<SystemStats> {
    match history.read() {
        Ok(guard) => guard.iter().cloned().collect(),
        Err(poisoned) => poisoned.into_inner().iter().cloned().collect(),
    }
}

fn store_stats(stats: &RwLock<SystemStats>, snapshot: &SystemStats) {
    match stats.write() {
        Ok(mut guard) => *guard = snapshot.clone(),
        Err(poisoned) => *poisoned.into_inner() = snapshot.clone(),
    }
}

fn push_history(history: &RwLock<VecDeque<SystemStats>>, snapshot: &SystemStats) {
    let mut guard = match history.write() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if guard.len() >= HISTORY_CAPACITY {
        guard.pop_front();
    }
    guard.push_back(snapshot.clone());
}

// The runtime state is just a JoinHandle and a watch sender; both remain
// valid after a panic, so poison recovery is safe.
fn lock_runtime(runtime: &Mutex<MonitorRuntime>) -> std::sync::MutexGuard<'_, MonitorRuntime> {
    match runtime.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Builds the API-contract [`SystemInfo`] response.
///
/// Contract gap: hub-core's `SystemInfo` does not carry hostname, OS/kernel,
/// media root or feature flags; use [`host_details`] for the richer,
/// non-contract view.
pub fn system_info(settings: &Settings, camera_count: u32, hub_started: Instant) -> SystemInfo {
    SystemInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        server_name: settings.general.server_name.clone(),
        language: settings.general.language.clone(),
        timezone: settings.general.timezone.clone(),
        camera_count,
        uptime_seconds: hub_started.elapsed().as_secs(),
    }
}

/// Richer host information not present in the v1 `SystemInfo` DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostDetails {
    /// Hostname from `/proc/sys/kernel/hostname`.
    pub hostname: String,
    /// `ID` from `/etc/os-release`.
    pub os_id: String,
    /// Human-readable OS name.
    pub os_name: String,
    /// OS version id.
    pub os_version: String,
    /// Kernel release from `/proc/sys/kernel/osrelease`.
    pub kernel: String,
    /// camera-hub crate version.
    pub hub_version: String,
    /// Cached `rustc --version` output when the compiler is on `PATH`.
    pub rust_version: Option<String>,
    /// Configured media root.
    pub media_root: String,
    /// Number of configured cameras (supplied by the caller).
    pub camera_count: u32,
    /// Built-in integration capabilities compiled into this crate.
    pub features: Vec<String>,
}

/// Thread-safe process-lifetime cache for the `rustc --version` probe.
#[derive(Debug, Default)]
pub struct RustcVersionCache {
    version: OnceLock<Option<String>>,
}

impl RustcVersionCache {
    /// Creates an empty cache.
    pub const fn new() -> Self {
        Self {
            version: OnceLock::new(),
        }
    }

    /// Returns the cached `rustc --version` output, probing `rustc` at most once.
    pub fn version(&self) -> Option<String> {
        self.cached(|| probe_rustc_version(Path::new("rustc")))
    }

    /// Returns the cached probe result, invoking `probe` at most once.
    pub fn cached(&self, probe: impl FnOnce() -> Option<String>) -> Option<String> {
        self.version.get_or_init(probe).clone()
    }
}

static RUSTC_VERSION: RustcVersionCache = RustcVersionCache::new();

fn probe_rustc_version(binary: &Path) -> Option<String> {
    let output = std::process::Command::new(binary)
        .arg("--version")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if text.is_empty() {
        None
    } else {
        Some(crate::redact::truncate_chars(&text, 120))
    }
}

fn rustc_version() -> Option<String> {
    RUSTC_VERSION.version()
}

fn supported_features() -> Vec<String> {
    [
        "system-monitor",
        "logs",
        "notifications-webhook",
        "notifications-shell",
        "notifications-email",
        "notifications-telegram",
        "upload-ftp",
        "upload-ftps",
        "upload-webdav",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

/// Collects host details from `/etc/os-release`, `/proc` and settings.
pub fn host_details(settings: &Settings, camera_count: u32) -> HostDetails {
    let os_release = parse::read_bounded_file(Path::new("/etc/os-release"), 16 * 1024)
        .map(|text| parse::parse_os_release(&text))
        .unwrap_or_default();
    let hostname = parse::read_bounded_file(Path::new("/proc/sys/kernel/hostname"), 1024)
        .map(|text| parse::parse_hostname(&text))
        .unwrap_or_default();
    let kernel = parse::read_bounded_file(Path::new("/proc/sys/kernel/osrelease"), 1024)
        .map(|text| parse::parse_kernel_release(&text))
        .unwrap_or_default();
    let os_name = if os_release.pretty_name.is_empty() {
        os_release.name
    } else {
        os_release.pretty_name
    };
    HostDetails {
        hostname,
        os_id: os_release.id,
        os_name,
        os_version: os_release.version_id,
        kernel,
        hub_version: env!("CARGO_PKG_VERSION").to_owned(),
        rust_version: rustc_version(),
        media_root: settings.storage.media_root.clone(),
        camera_count,
        features: supported_features(),
    }
}
