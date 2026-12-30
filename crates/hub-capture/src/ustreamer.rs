//! ustreamer argument building, V4L2 discovery parsing and local supervision.

use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use hub_core::{CameraConfig, DiscoverDevice, Format};
use tokio::process::{Child, Command};
use tokio::sync::watch;

use crate::types::CaptureConfig;
use crate::{CaptureError, state::CameraShared};

const INITIAL_RESTART_BACKOFF: Duration = Duration::from_millis(500);
const MAX_RESTART_BACKOFF: Duration = Duration::from_secs(10);
const STABLE_ONLINE_DURATION: Duration = Duration::from_secs(10);
const READINESS_POLL_INTERVAL: Duration = Duration::from_millis(100);
const READINESS_PROBE_TIMEOUT: Duration = Duration::from_millis(500);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(4);

/// Builds ustreamer CLI arguments for a local camera.
pub(crate) fn build_ustreamer_args(config: &CameraConfig, port: u16) -> Vec<String> {
    vec![
        format!("--device={}", config.device),
        "--format=MJPEG".to_owned(),
        "--encoder=HW".to_owned(),
        format!("--resolution={}", config.resolution),
        format!("--desired-fps={}", config.framerate),
        "--host=127.0.0.1".to_owned(),
        format!("--port={port}"),
        "--persistent".to_owned(),
        "--slowdown".to_owned(),
        "--device-timeout=5".to_owned(),
        "--no-log-colors".to_owned(),
    ]
}

/// Computes the loopback port for a local camera id.
pub(crate) fn local_port(port_base: u16, camera_id: u64) -> Result<u16, CaptureError> {
    let offset = u16::try_from(camera_id)
        .map_err(|_| CaptureError::InvalidConfig("camera id exceeds port range".to_owned()))?;
    port_base
        .checked_add(offset)
        .ok_or_else(|| CaptureError::InvalidConfig("camera port overflows u16".to_owned()))
}

/// Parses `v4l2-ctl --list-devices` output into video capture devices.
pub(crate) fn parse_v4l2_devices(output: &str) -> Vec<DiscoverDevice> {
    let mut devices = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut current_name: Option<String> = None;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indented = line.starts_with([' ', '\t']);
        if !indented && trimmed.ends_with(':') {
            current_name = Some(trimmed.trim_end_matches(':').trim().to_owned());
            continue;
        }
        if !indented || !is_video_device_path(trimmed) {
            continue;
        }
        if !seen.insert(trimmed.to_owned()) {
            continue;
        }
        let name = current_name.clone().unwrap_or_else(|| trimmed.to_owned());
        devices.push(DiscoverDevice {
            id: trimmed.to_owned(),
            name,
            formats: Vec::new(),
        });
    }
    devices
}

fn is_video_device_path(path: &str) -> bool {
    let Some(suffix) = path.strip_prefix("/dev/video") else {
        return false;
    };
    !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
}

/// Parses `v4l2-ctl --list-formats-ext` output into discrete formats.
pub(crate) fn parse_v4l2_formats(output: &str) -> Vec<Format> {
    let mut formats: Vec<Format> = Vec::new();
    let mut current_size: Option<(u32, u32)> = None;
    let mut current_fps: u32 = 0;
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Size:") {
            if let Some((width, height)) = parse_discrete_size(rest) {
                if let Some((prev_w, prev_h)) = current_size.replace((width, height)) {
                    push_format(&mut formats, prev_w, prev_h, current_fps);
                }
                current_fps = 0;
            }
        } else if trimmed.starts_with("Interval:")
            && let Some(fps) = parse_interval_fps(trimmed)
        {
            current_fps = current_fps.max(fps);
        }
    }
    if let Some((width, height)) = current_size {
        push_format(&mut formats, width, height, current_fps);
    }
    formats
}

fn push_format(formats: &mut Vec<Format>, width: u32, height: u32, framerate: u32) {
    if let Some(existing) = formats
        .iter_mut()
        .find(|format| format.width == width && format.height == height)
    {
        existing.framerate = existing.framerate.max(framerate);
        return;
    }
    formats.push(Format {
        width,
        height,
        framerate,
    });
}

fn parse_discrete_size(rest: &str) -> Option<(u32, u32)> {
    let rest = rest.trim();
    let rest = rest.strip_prefix("Discrete")?.trim();
    let (width_text, height_text) = rest.split_once('x')?;
    let width = width_text.trim().parse::<u32>().ok()?;
    let height = height_text.trim().parse::<u32>().ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

fn parse_interval_fps(trimmed: &str) -> Option<u32> {
    let open = trimmed.find('(')?;
    let close = trimmed[open..].find("fps)")? + open;
    let number = trimmed[open + 1..close].trim();
    let fps = number.parse::<f64>().ok()?;
    if !fps.is_finite() || fps <= 0.0 {
        return None;
    }
    Some(fps.round().clamp(1.0, 1000.0) as u32)
}

/// Scans `/dev` for `video*` entries as a discovery fallback.
pub(crate) fn scan_dev_video_dir(dir: &Path) -> Vec<DiscoverDevice> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            name.strip_prefix("video").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
            })
        })
        .collect();
    names.sort_by_key(|name| {
        name.strip_prefix("video")
            .and_then(|suffix| suffix.parse::<u32>().ok())
            .unwrap_or(u32::MAX)
    });
    names
        .into_iter()
        .map(|name| {
            let id = format!("/dev/{name}");
            let suffix = name.strip_prefix("video").unwrap_or("");
            DiscoverDevice {
                name: format!("Video device {suffix}"),
                id,
                formats: Vec::new(),
            }
        })
        .collect()
}

/// Discovers V4L2 capture devices, falling back to `/dev/video*` scanning.
pub(crate) async fn discover_devices(v4l2_ctl_bin: &Path) -> Vec<DiscoverDevice> {
    let listed = run_v4l2_ctl(v4l2_ctl_bin, &["--list-devices"], DISCOVERY_TIMEOUT).await;
    let devices = listed
        .as_deref()
        .map(parse_v4l2_devices)
        .unwrap_or_default();
    if devices.is_empty() {
        return scan_dev_video_dir(Path::new("/dev"));
    }
    let tasks = devices.into_iter().map(|mut device| async {
        let args = ["--device", device.id.as_str(), "--list-formats-ext"];
        if let Some(output) = run_v4l2_ctl(v4l2_ctl_bin, &args, DISCOVERY_TIMEOUT).await {
            device.formats = parse_v4l2_formats(&output);
        }
        device
    });
    join_all(tasks).await
}

async fn run_v4l2_ctl(bin: &Path, args: &[&str], timeout: Duration) -> Option<String> {
    let mut command = Command::new(bin);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

enum Readiness {
    Ready,
    Exited(String),
    Timeout,
    Shutdown,
}

struct LocalRunOutcome {
    shutdown_requested: bool,
    was_ready: bool,
    online_for: Duration,
    error: Option<String>,
}

fn open_log_file(config: &CaptureConfig, camera_id: u64) -> (Stdio, Stdio) {
    if let Err(error) = std::fs::create_dir_all(config.data_dir.join("logs")) {
        tracing::warn!(camera_id, %error, "cannot create ustreamer log directory");
        return (Stdio::null(), Stdio::null());
    }
    let path: PathBuf = config
        .data_dir
        .join("logs")
        .join(format!("ustreamer-{camera_id}.log"));
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(file) => match (file.try_clone(), file) {
            (Ok(stdout), stderr) => (Stdio::from(stdout), Stdio::from(stderr)),
            (Err(_), stderr) => (Stdio::null(), Stdio::from(stderr)),
        },
        Err(error) => {
            tracing::warn!(camera_id, %error, path = %path.display(), "cannot open ustreamer log file");
            (Stdio::null(), Stdio::null())
        }
    }
}

async fn wait_or_shutdown(shutdown: &mut watch::Receiver<bool>, duration: Duration) -> bool {
    if *shutdown.borrow() {
        return true;
    }
    tokio::select! {
        _ = tokio::time::sleep(duration) => false,
        changed = shutdown.changed() => changed.is_err() || *shutdown.borrow(),
    }
}

async fn probe_state(client: &reqwest::Client, port: u16) -> bool {
    let url = format!("http://127.0.0.1:{port}/state");
    let response = client
        .get(url)
        .timeout(READINESS_PROBE_TIMEOUT)
        .send()
        .await;
    matches!(response, Ok(response) if response.status().is_success())
}

async fn wait_until_ready(
    client: &reqwest::Client,
    port: u16,
    child: &mut Child,
    shutdown: &mut watch::Receiver<bool>,
    timeout: Duration,
) -> Readiness {
    let Some(deadline) = tokio::time::Instant::now().checked_add(timeout) else {
        return Readiness::Timeout;
    };
    loop {
        if *shutdown.borrow() {
            return Readiness::Shutdown;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                return Readiness::Exited(format!("ustreamer exited with {status}"));
            }
            Ok(None) => {}
            Err(error) => return Readiness::Exited(format!("ustreamer wait failed: {error}")),
        }
        if probe_state(client, port).await {
            return Readiness::Ready;
        }
        if tokio::time::Instant::now() >= deadline {
            return Readiness::Timeout;
        }
        if wait_or_shutdown(shutdown, READINESS_POLL_INTERVAL).await {
            return Readiness::Shutdown;
        }
    }
}

async fn terminate_child(child: &mut Child, grace: Duration) {
    if let Some(pid) = child.id() {
        let mut kill = Command::new("kill");
        kill.arg("-TERM")
            .arg(pid.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let _ = kill.status().await;
    }
    if tokio::time::timeout(grace, child.wait()).await.is_err() {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}

async fn spawn_ustreamer_child(
    capture_config: &CaptureConfig,
    camera_config: &CameraConfig,
    port: u16,
) -> Result<Child, String> {
    let (stdout, stderr) = open_log_file(capture_config, camera_config.id);
    let mut command = Command::new(&capture_config.ustreamer_bin);
    command
        .args(build_ustreamer_args(camera_config, port))
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .kill_on_drop(true);
    command
        .spawn()
        .map_err(|error| format!("failed to spawn ustreamer: {error}"))
}

fn local_outcome(
    shutdown_requested: bool,
    was_ready: bool,
    online_for: Duration,
    error: Option<String>,
) -> LocalRunOutcome {
    LocalRunOutcome {
        shutdown_requested,
        was_ready,
        online_for,
        error,
    }
}

async fn run_ready_child(
    child: &mut Child,
    capture_config: &CaptureConfig,
    shared: &CameraShared,
    shutdown: &mut watch::Receiver<bool>,
) -> LocalRunOutcome {
    shared.set_online(true, None).await;
    let ready_at = tokio::time::Instant::now();
    let wait_event = tokio::select! {
        result = child.wait() => WaitEvent::Exited(result.ok()),
        _ = shutdown.changed() => WaitEvent::Shutdown,
    };
    match wait_event {
        WaitEvent::Exited(Some(status)) => {
            let message = format!("ustreamer exited with {status}");
            shared.set_online(false, Some(message.clone())).await;
            local_outcome(false, true, ready_at.elapsed(), Some(message))
        }
        WaitEvent::Exited(None) | WaitEvent::Shutdown => {
            terminate_child(child, capture_config.stop_grace).await;
            shared.set_online(false, None).await;
            local_outcome(true, true, ready_at.elapsed(), None)
        }
    }
}

async fn run_ustreamer_once(
    client: &reqwest::Client,
    capture_config: &CaptureConfig,
    camera_config: &CameraConfig,
    port: u16,
    shared: &CameraShared,
    shutdown: &mut watch::Receiver<bool>,
) -> LocalRunOutcome {
    let mut child = match spawn_ustreamer_child(capture_config, camera_config, port).await {
        Ok(child) => child,
        Err(message) => {
            shared.set_online(false, Some(message.clone())).await;
            return local_outcome(false, false, Duration::ZERO, Some(message));
        }
    };
    let readiness = wait_until_ready(
        client,
        port,
        &mut child,
        shutdown,
        capture_config.readiness_timeout,
    )
    .await;
    match readiness {
        Readiness::Shutdown => {
            terminate_child(&mut child, capture_config.stop_grace).await;
            shared.set_online(false, None).await;
            local_outcome(true, false, Duration::ZERO, None)
        }
        Readiness::Ready => run_ready_child(&mut child, capture_config, shared, shutdown).await,
        Readiness::Exited(message) => {
            shared.set_online(false, Some(message.clone())).await;
            local_outcome(false, false, Duration::ZERO, Some(message))
        }
        Readiness::Timeout => {
            let message = format!(
                "ustreamer not ready within {:?}",
                capture_config.readiness_timeout
            );
            terminate_child(&mut child, capture_config.stop_grace).await;
            shared.set_online(false, Some(message.clone())).await;
            local_outcome(false, false, Duration::ZERO, Some(message))
        }
    }
}

enum WaitEvent {
    Exited(Option<ExitStatus>),
    Shutdown,
}

/// Supervises one local camera's ustreamer child with bounded exponential backoff.
pub(crate) async fn run_local_supervisor(
    client: reqwest::Client,
    capture_config: CaptureConfig,
    camera_config: CameraConfig,
    port: u16,
    shared: Arc<CameraShared>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut delay = INITIAL_RESTART_BACKOFF;
    loop {
        if *shutdown.borrow() {
            break;
        }
        let outcome = run_ustreamer_once(
            &client,
            &capture_config,
            &camera_config,
            port,
            &shared,
            &mut shutdown,
        )
        .await;
        if outcome.shutdown_requested || *shutdown.borrow() {
            break;
        }
        let stable = outcome.was_ready && outcome.online_for >= STABLE_ONLINE_DURATION;
        if stable {
            delay = INITIAL_RESTART_BACKOFF;
        }
        tracing::warn!(
            camera_id = camera_config.id,
            delay_ms = delay.as_millis(),
            error = outcome.error.as_deref(),
            "restarting ustreamer"
        );
        if wait_or_shutdown(&mut shutdown, delay).await {
            break;
        }
        if !stable {
            delay = delay.saturating_mul(2).min(MAX_RESTART_BACKOFF);
        }
    }
    shared.set_online(false, None).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ustreamer_args_match_contract() {
        let config = CameraConfig {
            id: 3,
            device: "/dev/video2".to_owned(),
            resolution: "1920x1080".to_owned(),
            framerate: 30,
            ..CameraConfig::default()
        };
        assert_eq!(
            build_ustreamer_args(&config, 19_003),
            vec![
                "--device=/dev/video2",
                "--format=MJPEG",
                "--encoder=HW",
                "--resolution=1920x1080",
                "--desired-fps=30",
                "--host=127.0.0.1",
                "--port=19003",
                "--persistent",
                "--slowdown",
                "--device-timeout=5",
                "--no-log-colors",
            ]
        );
    }

    #[test]
    fn local_port_checks_overflow() {
        assert_eq!(local_port(19_000, 7).unwrap(), 19_007);
        assert!(local_port(65_535, 1).is_err());
        assert!(local_port(19_000, 100_000).is_err());
    }

    #[test]
    fn parses_list_devices_output() {
        let sample = "HP 5MP Camera: HP 5MP Camera (usb-0000:00:14.0-1):\n\t/dev/video0\n\t/dev/video1\n\t/dev/media0\n\nVirtual Cam: Virtual:\n  /dev/video2\n  /dev/vbi0\n";
        let devices = parse_v4l2_devices(sample);
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].id, "/dev/video0");
        assert_eq!(
            devices[0].name,
            "HP 5MP Camera: HP 5MP Camera (usb-0000:00:14.0-1)"
        );
        assert_eq!(devices[2].id, "/dev/video2");
        assert_eq!(devices[2].name, "Virtual Cam: Virtual");
    }

    #[test]
    fn parses_list_formats_ext_output() {
        let sample = "ioctl: VIDIOC_ENUM_FMT\n\tType: Video Capture\n\t[0]: 'MJPG' (Motion-JPEG, compressed)\n\t\tSize: Discrete 1280x720\n\t\t\tInterval: Discrete 0.033s (30.000 fps)\n\t\t\tInterval: Discrete 0.067s (15.000 fps)\n\t\tSize: Discrete 640x480\n\t\t\tInterval: Discrete 0.040s (25.000 fps)\n\t[1]: 'YUYV' (YUYV 4:2:2)\n\t\tSize: Discrete 1280x720\n\t\t\tInterval: Discrete 0.100s (10.000 fps)\n";
        let formats = parse_v4l2_formats(sample);
        assert_eq!(
            formats,
            vec![
                Format {
                    width: 1280,
                    height: 720,
                    framerate: 30
                },
                Format {
                    width: 640,
                    height: 480,
                    framerate: 25
                },
            ]
        );
    }

    #[test]
    fn ignores_stepwise_sizes() {
        let sample = "\tSize: Stepwise 32x32 - 640x480 with step 2/2\n\tSize: Discrete 800x600\n\t\tInterval: Discrete 0.033s (30.000 fps)\n";
        let formats = parse_v4l2_formats(sample);
        assert_eq!(
            formats,
            vec![Format {
                width: 800,
                height: 600,
                framerate: 30
            }]
        );
    }

    #[test]
    fn scans_dev_directory_fallback() {
        let dir = std::env::temp_dir().join(format!("camera-hub-dev-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("video10"), b"").unwrap();
        std::fs::write(dir.join("video2"), b"").unwrap();
        std::fs::write(dir.join("media0"), b"").unwrap();
        let devices = scan_dev_video_dir(&dir);
        assert_eq!(
            devices
                .iter()
                .map(|device| device.id.as_str())
                .collect::<Vec<_>>(),
            vec!["/dev/video2", "/dev/video10"]
        );
        assert_eq!(devices[0].name, "Video device 2");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
