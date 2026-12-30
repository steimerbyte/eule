#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration tests use expect/unwrap for fixtures and assertions"
)]
use std::fs;
use std::time::{Duration, Instant};

use chrono::DateTime;
use hub_core::Settings;
use hub_integrations::system::parse::{
    cpu_usage_percent, disk_stats_from_raw, parse_loadavg, parse_meminfo,
    parse_millidegrees_celsius, parse_os_release, parse_proc_stat, parse_sysfs_u64,
    parse_uptime_seconds, read_amd_gpu, read_cpu_temperature, read_hwmon_coretemp_c,
};
use hub_integrations::system::{SystemMonitor, host_details, system_info};
use serde_json::Value;

fn write(path: &std::path::Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture dirs");
    }
    fs::write(path, content).expect("write fixture");
}

#[test]
fn proc_stat_delta_computes_usage_and_handles_regression() {
    let first = "\
cpu  100 0 50 850 0 0 0 0 0 0
cpu0 50 0 25 425 0 0 0 0 0 0
";
    let second = "\
cpu  110 0 55 935 0 0 0 0 0 0
cpu0 55 0 27 468 0 0 0 0 0 0
";
    let previous = parse_proc_stat(first).expect("first cpu line");
    let current = parse_proc_stat(second).expect("second cpu line");
    assert_eq!(previous.total, 1000);
    assert_eq!(previous.idle, 850);
    assert!(cpu_usage_percent(&previous, &current) > 14.9);
    assert!(cpu_usage_percent(&previous, &current) < 15.1);
    let regressed = parse_proc_stat("cpu 1 0 1 10 0 0 0 0\n").expect("third cpu line");
    assert_eq!(cpu_usage_percent(&current, &regressed), 0.0);
    assert_eq!(cpu_usage_percent(&previous, &previous), 0.0);
    assert!(parse_proc_stat("cpu 1 2 3\n").is_none());
    assert!(parse_proc_stat("intr 123\n").is_none());
}

#[test]
fn meminfo_uses_available_or_fallback_and_clamps() {
    let with_available = "MemTotal:       1000 kB\nMemFree: 100 kB\nMemAvailable:   250 kB\n";
    let memory = parse_meminfo(with_available).expect("meminfo");
    assert_eq!(memory.total_bytes, 1000 * 1024);
    assert_eq!(memory.used_bytes, 750 * 1024);
    assert!((memory.usage_percent - 75.0).abs() < 0.001);

    let fallback = "MemTotal: 1000 kB\nMemFree: 100 kB\nBuffers: 50 kB\nCached: 150 kB\n";
    let memory = parse_meminfo(fallback).expect("fallback meminfo");
    assert_eq!(memory.used_bytes, 700 * 1024);
    assert!((memory.usage_percent - 70.0).abs() < 0.001);

    let huge = "MemTotal: 18446744073709551615 kB\nMemAvailable: 0 kB\n";
    let memory = parse_meminfo(huge).expect("huge meminfo");
    assert!(memory.usage_percent.is_finite());
    assert!((0.0..=100.0).contains(&memory.usage_percent));
    assert!(parse_meminfo("MemFree: 10 kB\n").is_none());
}

#[test]
fn loadavg_uptime_temperature_parsers_clamp_and_reject() {
    assert!((parse_loadavg("0.52 0.58 0.59 1/123 4567\n").expect("load") - 0.52).abs() < 1e-9);
    assert_eq!(parse_loadavg("1e300 0 0").expect("huge load"), 100_000.0);
    assert!(parse_loadavg("-1 0 0").is_none());
    assert!(parse_loadavg("nan 0 0").is_none());
    assert_eq!(parse_uptime_seconds("12345.67 2345.00\n"), Some(12345));
    assert_eq!(parse_uptime_seconds("1e300 0"), Some(1_000_000_000_000));
    assert_eq!(parse_uptime_seconds("-5 0"), None);
    assert_eq!(parse_millidegrees_celsius("52300\n"), Some(52.3));
    assert_eq!(parse_millidegrees_celsius("-60000\n"), Some(-50.0));
    assert_eq!(parse_millidegrees_celsius("1e300\n"), Some(200.0));
    assert_eq!(parse_millidegrees_celsius("garbage"), None);
    assert_eq!(parse_sysfs_u64(" 42 \n"), Some(42));
    assert_eq!(parse_sysfs_u64("-1"), None);
}

#[test]
fn os_release_and_kernel_fields_parse() {
    let release = parse_os_release(
        "# comment\nNAME=\"CachyOS\"\nID=cachyos\nVERSION_ID=\"1\"\nPRETTY_NAME=\"CachyOS Linux\"\n",
    );
    assert_eq!(release.name, "CachyOS");
    assert_eq!(release.id, "cachyos");
    assert_eq!(release.version_id, "1");
    assert_eq!(release.pretty_name, "CachyOS Linux");
}

#[test]
fn hwmon_coretemp_preferred_and_thermal_zone_fallback() {
    let temp = tempfile::tempdir().expect("tempdir");
    let hwmon = temp.path().join("hwmon");
    write(&hwmon.join("hwmon0/name"), "acpitz\n");
    write(&hwmon.join("hwmon0/temp1_input"), "30000\n");
    write(&hwmon.join("hwmon1/name"), "coretemp\n");
    write(&hwmon.join("hwmon1/temp1_input"), "51250\n");
    assert_eq!(read_hwmon_coretemp_c(&hwmon), Some(51.25));

    let thermal = temp.path().join("thermal");
    write(&thermal.join("thermal_zone0/type"), "acpitz\n");
    write(&thermal.join("thermal_zone0/temp"), "25000\n");
    write(&thermal.join("thermal_zone1/type"), "x86_pkg_temp\n");
    write(&thermal.join("thermal_zone1/temp"), "47800\n");
    assert_eq!(read_cpu_temperature(&hwmon, &thermal), Some(51.25));

    let hwmon_without_coretemp = temp.path().join("hwmon-other");
    write(&hwmon_without_coretemp.join("hwmon0/name"), "acpitz\n");
    write(
        &hwmon_without_coretemp.join("hwmon0/temp1_input"),
        "30000\n",
    );
    assert_eq!(
        read_cpu_temperature(&hwmon_without_coretemp, &thermal),
        Some(47.8)
    );
    assert_eq!(read_hwmon_coretemp_c(&temp.path().join("missing")), None);
}

#[test]
fn amdgpu_sysfs_fixture_parses_and_clamps() {
    let temp = tempfile::tempdir().expect("tempdir");
    let drm = temp.path().join("drm");
    write(
        &drm.join("card0/device/uevent"),
        "DRIVER=amdgpu\nPCI_ID=1002:73FF\n",
    );
    write(&drm.join("card0/device/gpu_busy_percent"), "37\n");
    write(&drm.join("card0/device/mem_info_vram_used"), "1000\n");
    write(&drm.join("card0/device/mem_info_vram_total"), "4000\n");
    write(
        &drm.join("card0/device/product_name"),
        "AMD Radeon RX 6600\n",
    );
    write(
        &drm.join("card0/device/hwmon/hwmon0/temp1_input"),
        "55000\n",
    );
    write(&drm.join("card1/device/uevent"), "DRIVER=i915\n");
    let gpu = read_amd_gpu(&drm).expect("amdgpu fixture");
    assert_eq!(gpu.name, "AMD Radeon RX 6600");
    assert!((gpu.usage_percent - 37.0).abs() < 0.001);
    assert_eq!(gpu.memory_used_bytes, 1000);
    assert_eq!(gpu.memory_total_bytes, 4000);
    assert_eq!(gpu.temperature_c, Some(55.0));

    write(&drm.join("card0/device/gpu_busy_percent"), "250\n");
    write(&drm.join("card0/device/mem_info_vram_used"), "9000\n");
    let clamped = read_amd_gpu(&drm).expect("clamped gpu");
    assert_eq!(clamped.usage_percent, 100.0);
    assert_eq!(clamped.memory_used_bytes, 4000);
    assert!(read_amd_gpu(&temp.path().join("missing")).is_none());
}

#[test]
fn disk_stats_from_raw_uses_available_blocks() {
    let stats = disk_stats_from_raw("/home", 1000, 400, 300, 4096);
    assert_eq!(stats.mount, "/home");
    assert_eq!(stats.total_bytes, 1000 * 4096);
    assert_eq!(stats.used_bytes, 600 * 4096);
    assert!((stats.usage_percent - 66.6666).abs() < 0.01);
    let empty = disk_stats_from_raw("/", 0, 0, 0, 4096);
    assert_eq!(empty.usage_percent, 0.0);
}

#[test]
fn system_stats_match_contract_shape() {
    let monitor = SystemMonitor::with_interval(Duration::from_millis(20));
    let stats = monitor.current_stats();
    let value = serde_json::to_value(&stats).expect("serialize stats");
    for key in ["generated_at", "cpu", "memory", "disk", "uptime_seconds"] {
        assert!(value.get(key).is_some(), "missing key {key}");
    }
    DateTime::parse_from_rfc3339(&stats.generated_at).expect("rfc3339 generated_at");
    assert!((0.0..=100.0).contains(&stats.cpu.usage_percent));
    assert!((0.0..=100.0).contains(&stats.memory.usage_percent));
    assert!((0.0..=100.0).contains(&stats.disk.usage_percent));
    assert!(stats.memory.total_bytes > 0);
    assert!(stats.disk.total_bytes > 0);
    assert_eq!(stats.disk.mount, "/home");
    if let Some(gpu) = value.get("gpu") {
        assert!(gpu.get("name").is_some());
        assert!(gpu.get("usage_percent").is_some());
    }
}

#[test]
fn monitor_start_requires_runtime() {
    let monitor = SystemMonitor::new();
    assert!(monitor.start().is_err());
    assert!(!monitor.is_running());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn monitor_samples_in_background_and_stops() {
    let monitor = SystemMonitor::with_interval(Duration::from_millis(20));
    monitor.start().expect("start monitor");
    monitor.start().expect("second start is idempotent");
    assert!(monitor.is_running());
    tokio::time::sleep(Duration::from_millis(120)).await;
    let samples = monitor.history();
    assert!(!samples.is_empty(), "expected at least one sample");
    assert!(samples.len() <= 60);
    assert!(!monitor.current_stats().generated_at.is_empty());
    monitor.stop();
    assert!(!monitor.is_running());
    let count_after_stop = monitor.history().len();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(monitor.history().len(), count_after_stop);
}

#[test]
fn system_info_and_host_details_contract() {
    let settings = Settings::default();
    let started = Instant::now();
    let info = system_info(&settings, 3, started);
    let value: Value = serde_json::to_value(&info).expect("serialize info");
    assert_eq!(value["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(value["server_name"], "Eule");
    assert_eq!(value["language"], "de");
    assert_eq!(value["timezone"], "Europe/Berlin");
    assert_eq!(value["camera_count"], 3);
    assert!(value["uptime_seconds"].is_u64());

    let details = host_details(&settings, 3);
    assert_eq!(details.media_root, settings.storage.media_root);
    assert_eq!(details.camera_count, 3);
    assert!(
        details
            .features
            .iter()
            .any(|feature| feature == "upload-webdav")
    );
    assert!(!details.hub_version.is_empty());
    assert!(!details.kernel.is_empty());
    assert!(!details.hostname.is_empty());
    assert!(!details.os_name.is_empty());
}
