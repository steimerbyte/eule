#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::field_reassign_with_default,
    reason = "integration test code asserts with expect/unwrap/panic and mutates camera fixtures"
)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hub_capture::{CaptureConfig, CaptureError, CaptureManager, VoiceOutput, VoiceProtocol};
use hub_core::{CameraConfig, CameraType, VoiceState};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

const PACTL_SUCCESS: &str = r#"#!/bin/sh
case "$1" in
  info) printf 'Server Name: PulseAudio\nDefault Sink: fake_sink\nDefault Source: fake_mic\n' ;;
  list) printf '0\tfake_sink\tPipeWire\ts16le 2ch 48000Hz\tRUNNING\n' ;;
  *) exit 1 ;;
esac
"#;
const PACTL_NO_DEFAULT_SINK: &str = r#"#!/bin/sh
case "$1" in
  info) printf 'Server Name: PulseAudio\nDefault Source: fake_mic\n' ;;
  list) printf '0\tfake_sink\tPipeWire\ts16le 2ch 48000Hz\tRUNNING\n' ;;
  *) exit 1 ;;
esac
"#;
const PACTL_MISMATCH: &str = r#"#!/bin/sh
case "$1" in
  info) printf 'Default Sink: ghost_sink\n' ;;
  list) printf '0\tfake_sink\tPipeWire\ts16le 2ch 48000Hz\tRUNNING\n' ;;
  *) exit 1 ;;
esac
"#;
const PACTL_FAIL: &str = "#!/bin/sh\nexit 1\n";

struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let unique = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "camera-hub-voice-{name}-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write script");
    let mut permissions = std::fs::metadata(&path)
        .expect("script metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).expect("chmod script");
    path
}

fn capture_config(dir: &TestDir, pactl_bin: PathBuf, ffmpeg_bin: PathBuf) -> CaptureConfig {
    CaptureConfig {
        data_dir: dir.path().join("data"),
        ustreamer_bin: PathBuf::from("/nonexistent/camera-hub-ustreamer"),
        ffmpeg_bin,
        v4l2_ctl_bin: PathBuf::from("/nonexistent/camera-hub-v4l2-ctl"),
        pactl_bin,
        readiness_timeout: Duration::from_millis(200),
        snapshot_timeout: Duration::from_secs(1),
        stream_connect_timeout: Duration::from_secs(1),
        filter_timeout: Duration::from_secs(1),
        test_timeout: Duration::from_millis(500),
        stop_grace: Duration::from_millis(100),
        drawtext_available: Some(false),
        ..CaptureConfig::default()
    }
}

fn recording_ffmpeg_script(argv_path: &Path, stdin_path: &Path) -> String {
    format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat > '{}'\nexit 0\n",
        argv_path.display(),
        stdin_path.display()
    )
}

fn onvif_camera(id: u64, port: u16) -> CameraConfig {
    CameraConfig {
        id,
        name: format!("Cam {id}"),
        camera_type: CameraType::Mjpeg,
        source_url: format!("http://127.0.0.1:{port}/video"),
        ..CameraConfig::default()
    }
}

#[derive(Clone)]
enum AudioOutputsBehavior {
    Present,
    Empty,
}

#[derive(Clone)]
struct OnvifBehavior {
    audio_outputs: AudioOutputsBehavior,
    profiles_backchannel: bool,
    audio_fault: Option<String>,
    http_status: Option<u16>,
    media_xaddr: Option<String>,
    media_path: String,
}

impl Default for OnvifBehavior {
    fn default() -> Self {
        Self {
            audio_outputs: AudioOutputsBehavior::Empty,
            profiles_backchannel: false,
            audio_fault: None,
            http_status: None,
            media_xaddr: None,
            media_path: "/onvif/media_service".to_owned(),
        }
    }
}

#[derive(Debug, Clone)]
struct CapturedRequest {
    path: String,
    body: String,
}

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Option<(String, String)> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
        if buffer.len() > 64 * 1024 {
            return None;
        }
    };
    let header_text = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let content_length = header_text
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("content-length") {
                value.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    let body_start = header_end + 4;
    while buffer.len() < body_start + content_length {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let body_end = buffer.len().min(body_start + content_length);
    let body = String::from_utf8_lossy(&buffer[body_start..body_end]).into_owned();
    let request_line = header_text.lines().next().unwrap_or_default();
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_owned();
    Some((path, body))
}

fn soap_response(status: u16, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status} STATUS\r\nContent-Type: application/soap+xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn success_envelope(body: &str) -> String {
    format!(
        "<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body>{body}</s:Body></s:Envelope>"
    )
}

fn fault_envelope(reason: &str) -> String {
    success_envelope(&format!(
        "<s:Fault><s:Code><s:Value>s:Sender</s:Value></s:Code><s:Reason><s:Text xml:lang=\"en\">{reason}</s:Text></s:Reason></s:Fault>"
    ))
}

fn response_for(behavior: &OnvifBehavior, port: u16, body: &str) -> Vec<u8> {
    if body.contains("GetCapabilities") {
        let media_xaddr = behavior
            .media_xaddr
            .clone()
            .unwrap_or_else(|| format!("http://127.0.0.1:{port}{}", behavior.media_path));
        let inner = format!(
            "<tds:GetCapabilitiesResponse xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\" xmlns:tt=\"http://www.onvif.org/ver10/schema\"><tds:Capabilities><tt:Media><tt:XAddr>{media_xaddr}</tt:XAddr></tt:Media></tds:Capabilities></tds:GetCapabilitiesResponse>"
        );
        return soap_response(200, &success_envelope(&inner));
    }
    if body.contains("GetAudioOutputs") {
        if let Some(status) = behavior.http_status {
            return soap_response(status, "upstream error");
        }
        if let Some(reason) = &behavior.audio_fault {
            return soap_response(200, &fault_envelope(reason));
        }
        let inner = match behavior.audio_outputs {
            AudioOutputsBehavior::Present => {
                "<trt:GetAudioOutputsResponse xmlns:trt=\"http://www.onvif.org/ver10/media/wsdl\"><trt:AudioOutputs token=\"AudioOutput_1\"/></trt:GetAudioOutputsResponse>"
            }
            AudioOutputsBehavior::Empty => {
                "<trt:GetAudioOutputsResponse xmlns:trt=\"http://www.onvif.org/ver10/media/wsdl\"/>"
            }
        };
        return soap_response(200, &success_envelope(inner));
    }
    if body.contains("GetProfiles") {
        let marker = if behavior.profiles_backchannel {
            "<tt:AudioOutputConfiguration token=\"audio0\"/>"
        } else {
            "<tt:VideoEncoderConfiguration/>"
        };
        let inner = format!(
            "<trt:GetProfilesResponse xmlns:trt=\"http://www.onvif.org/ver10/media/wsdl\" xmlns:tt=\"http://www.onvif.org/ver10/schema\"><trt:Profiles token=\"main\" fixed=\"true\"><tt:Name>Main</tt:Name>{marker}</trt:Profiles></trt:GetProfilesResponse>"
        );
        return soap_response(200, &success_envelope(&inner));
    }
    soap_response(404, "not found")
}

async fn spawn_mock_onvif(
    behavior: OnvifBehavior,
) -> (
    u16,
    Arc<Mutex<Vec<CapturedRequest>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let port = listener.local_addr().expect("mock addr").port();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_for_task = captured.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let behavior = behavior.clone();
            let captured = captured_for_task.clone();
            tokio::spawn(async move {
                let Some((path, body)) = read_http_request(&mut socket).await else {
                    return;
                };
                captured
                    .lock()
                    .expect("capture lock")
                    .push(CapturedRequest {
                        path,
                        body: body.clone(),
                    });
                let response = response_for(&behavior, port, &body);
                let _ = socket.write_all(&response).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (port, captured, task)
}

fn requests(captured: &Arc<Mutex<Vec<CapturedRequest>>>) -> Vec<CapturedRequest> {
    captured.lock().expect("capture lock").clone()
}

async fn wait_for_voice(manager: &CaptureManager, camera_id: u64) -> VoiceState {
    for _ in 0..120 {
        if let Some(state) = manager.voice_state(camera_id).await
            && state.system_speaker.detected
            && state.camera_speaker.detected
        {
            return state;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("voice detection for camera {camera_id} did not finish");
}

async fn wait_for_camera_reason(
    manager: &CaptureManager,
    camera_id: u64,
    expected: &str,
) -> VoiceState {
    for _ in 0..120 {
        if let Some(state) = manager.voice_state(camera_id).await
            && state.camera_speaker.detected
            && state.camera_speaker.reason.as_deref() == Some(expected)
        {
            return state;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("voice camera reason for camera {camera_id} did not become {expected}");
}

async fn wait_for_pid(pid_path: &Path) -> u32 {
    for _ in 0..100 {
        if let Ok(text) = std::fs::read_to_string(pid_path)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("pid file was not written");
}

async fn wait_for_pid_exit(pid: u32) {
    for _ in 0..150 {
        if !Path::new(&format!("/proc/{pid}")).exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn system_speaker_detection_success_and_cache() {
    let dir = TestDir::new("pactl-ok");
    let pactl = write_script(dir.path(), "pactl", PACTL_SUCCESS);
    let manager = CaptureManager::new(capture_config(
        &dir,
        pactl,
        PathBuf::from("/nonexistent/camera-hub-ffmpeg"),
    ))
    .expect("manager");
    assert!(manager.voice_state(1).await.is_none());

    let camera = CameraConfig {
        id: 1,
        name: "Local".to_owned(),
        ..CameraConfig::default()
    };
    let state = manager.voice_detect(&camera).await;
    assert!(state.system_speaker.available);
    assert_eq!(state.system_speaker.protocol, Some(VoiceProtocol::System));
    assert!(state.system_speaker.detected);
    assert!(state.system_speaker.reason.is_none());
    assert!(state.system_speaker.detected_at.is_some());
    assert!(!state.camera_speaker.available);
    assert_eq!(
        state.camera_speaker.reason.as_deref(),
        Some("Lokale Kamera: kein steuerbarer Lautsprecher")
    );
    assert!(!state.active);
    assert!(state.active_output.is_none());
    assert_eq!(manager.voice_state(1).await, Some(state));
    assert!(manager.voice_state(999).await.is_none());
}

#[tokio::test]
async fn system_speaker_detection_reports_unavailable_with_bounded_reason() {
    for (name, script) in [
        ("no-default-sink", PACTL_NO_DEFAULT_SINK),
        ("sink-mismatch", PACTL_MISMATCH),
        ("command-error", PACTL_FAIL),
    ] {
        let dir = TestDir::new(name);
        let pactl = write_script(dir.path(), "pactl", script);
        let manager = CaptureManager::new(capture_config(
            &dir,
            pactl,
            PathBuf::from("/nonexistent/camera-hub-ffmpeg"),
        ))
        .expect("manager");
        let camera = CameraConfig {
            id: 1,
            name: "Cam".to_owned(),
            ..CameraConfig::default()
        };
        let state = manager.voice_detect(&camera).await;
        assert!(!state.system_speaker.available, "{name}");
        assert_eq!(state.system_speaker.protocol, None, "{name}");
        assert!(state.system_speaker.detected, "{name}");
        assert_eq!(
            state.system_speaker.reason.as_deref(),
            Some("Kein Audio-Ausgabegerät erkannt"),
            "{name}"
        );
        assert!(
            state
                .system_speaker
                .reason
                .as_deref()
                .is_some_and(|reason| reason.chars().count() <= 200)
        );
        assert!(state.system_speaker.detected_at.is_some());
    }

    let dir = TestDir::new("missing-pactl");
    let manager = CaptureManager::new(capture_config(
        &dir,
        PathBuf::from("/nonexistent/camera-hub-pactl"),
        PathBuf::from("/nonexistent/camera-hub-ffmpeg"),
    ))
    .expect("manager");
    let camera = CameraConfig {
        id: 1,
        ..CameraConfig::default()
    };
    let state = manager.voice_detect(&camera).await;
    assert!(!state.system_speaker.available);
    assert_eq!(
        state.system_speaker.reason.as_deref(),
        Some("Kein Audio-Ausgabegerät erkannt")
    );
    assert!(state.system_speaker.detected);
}

#[tokio::test]
async fn system_speaker_detection_times_out_and_kills_probe() {
    let dir = TestDir::new("pactl-timeout");
    let pactl = write_script(dir.path(), "pactl", "#!/bin/sh\nexec sleep 10\n");
    let manager = CaptureManager::new(capture_config(
        &dir,
        pactl,
        PathBuf::from("/nonexistent/camera-hub-ffmpeg"),
    ))
    .expect("manager");
    let camera = CameraConfig {
        id: 1,
        ..CameraConfig::default()
    };
    let started = Instant::now();
    let state = manager.voice_detect(&camera).await;
    assert!(started.elapsed() >= Duration::from_millis(1800));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(!state.system_speaker.available);
    assert!(state.system_speaker.detected);
    assert_eq!(
        state.system_speaker.reason.as_deref(),
        Some("Kein Audio-Ausgabegerät erkannt")
    );
}

#[tokio::test]
async fn camera_speaker_detects_onvif_audio_output_and_profile_markers() {
    let dir = TestDir::new("onvif-audio");
    let pactl = write_script(dir.path(), "pactl", PACTL_SUCCESS);
    let manager = CaptureManager::new(capture_config(
        &dir,
        pactl,
        PathBuf::from("/nonexistent/camera-hub-ffmpeg"),
    ))
    .expect("manager");

    let (port, captured, server) = spawn_mock_onvif(OnvifBehavior {
        audio_outputs: AudioOutputsBehavior::Present,
        ..OnvifBehavior::default()
    })
    .await;
    let mut camera = onvif_camera(1, port);
    camera.source_username = "camuser".to_owned();
    camera.source_password = "camsecret".to_owned();
    let state = manager.voice_detect(&camera).await;
    assert!(state.system_speaker.available);
    assert!(state.camera_speaker.detected);
    assert!(!state.camera_speaker.available);
    assert_eq!(state.camera_speaker.protocol, Some(VoiceProtocol::Onvif));
    assert_eq!(
        state.camera_speaker.reason.as_deref(),
        Some("ONVIF-Rückkanal: Wiedergabe in v1 nicht unterstützt")
    );
    assert!(state.camera_speaker.detected_at.is_some());
    let recorded = requests(&captured);
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0].path, "/onvif/device_service");
    assert!(recorded[0].body.contains("GetCapabilities"));
    assert!(
        recorded[0]
            .body
            .contains("<wsse:Username>camuser</wsse:Username>")
    );
    assert!(!recorded[0].body.contains("camsecret"));
    assert_eq!(recorded[1].path, "/onvif/media_service");
    assert!(recorded[1].body.contains("GetAudioOutputs"));
    server.abort();

    let (port_marker, captured_marker, server_marker) = spawn_mock_onvif(OnvifBehavior {
        audio_outputs: AudioOutputsBehavior::Empty,
        profiles_backchannel: true,
        media_path: "/onvif/custom_media".to_owned(),
        ..OnvifBehavior::default()
    })
    .await;
    let marker_camera = onvif_camera(2, port_marker);
    let marker_state = manager.voice_detect(&marker_camera).await;
    assert_eq!(
        marker_state.camera_speaker.protocol,
        Some(VoiceProtocol::Onvif)
    );
    assert_eq!(
        marker_state.camera_speaker.reason.as_deref(),
        Some("ONVIF-Rückkanal: Wiedergabe in v1 nicht unterstützt")
    );
    let recorded = requests(&captured_marker);
    assert_eq!(recorded.len(), 3);
    assert_eq!(recorded[0].path, "/onvif/device_service");
    assert_eq!(recorded[1].path, "/onvif/custom_media");
    assert!(recorded[1].body.contains("GetAudioOutputs"));
    assert_eq!(recorded[2].path, "/onvif/custom_media");
    assert!(recorded[2].body.contains("GetProfiles"));
    server_marker.abort();

    let (port_none, captured_none, server_none) = spawn_mock_onvif(OnvifBehavior::default()).await;
    let none_camera = onvif_camera(3, port_none);
    let none_state = manager.voice_detect(&none_camera).await;
    assert!(none_state.camera_speaker.detected);
    assert!(!none_state.camera_speaker.available);
    assert_eq!(none_state.camera_speaker.protocol, None);
    assert_eq!(
        none_state.camera_speaker.reason.as_deref(),
        Some("Kein Kamera-Lautsprecher erkannt")
    );
    assert!(none_state.camera_speaker.detected_at.is_some());
    let recorded = requests(&captured_none);
    assert_eq!(recorded.len(), 3);
    assert!(recorded[2].body.contains("GetProfiles"));
    assert_eq!(manager.voice_state(none_camera.id).await, Some(none_state));
    server_none.abort();
}

#[tokio::test]
async fn camera_speaker_reports_sanitized_faults_and_enforces_same_origin_media() {
    let dir = TestDir::new("onvif-fault");
    let pactl = write_script(dir.path(), "pactl", PACTL_SUCCESS);
    let manager = CaptureManager::new(capture_config(
        &dir,
        pactl,
        PathBuf::from("/nonexistent/camera-hub-ffmpeg"),
    ))
    .expect("manager");

    let (port, _, server) = spawn_mock_onvif(OnvifBehavior {
        audio_fault: Some(
            "auth failed camuser camsecret rtsp://camuser:camsecret@127.0.0.1/live".to_owned(),
        ),
        ..OnvifBehavior::default()
    })
    .await;
    let mut camera = onvif_camera(1, port);
    camera.source_username = "camuser".to_owned();
    camera.source_password = "camsecret".to_owned();
    let state = manager.voice_detect(&camera).await;
    assert!(state.system_speaker.available);
    assert!(state.camera_speaker.detected);
    assert!(!state.camera_speaker.available);
    assert_eq!(state.camera_speaker.protocol, None);
    let reason = state.camera_speaker.reason.expect("reason");
    assert!(
        reason.starts_with("ONVIF-Abfrage fehlgeschlagen"),
        "{reason}"
    );
    for forbidden in ["camuser", "camsecret", "://", "127.0.0.1"] {
        assert!(!reason.contains(forbidden), "leaked {forbidden}: {reason}");
    }
    assert!(reason.chars().count() <= 200);
    server.abort();

    let (port_foreign, captured_foreign, server_foreign) = spawn_mock_onvif(OnvifBehavior {
        audio_outputs: AudioOutputsBehavior::Present,
        media_xaddr: Some("http://127.0.0.1:1/foreign_media".to_owned()),
        ..OnvifBehavior::default()
    })
    .await;
    let foreign_camera = onvif_camera(2, port_foreign);
    let state = manager.voice_detect(&foreign_camera).await;
    assert_eq!(state.camera_speaker.protocol, Some(VoiceProtocol::Onvif));
    let recorded = requests(&captured_foreign);
    assert!(recorded.len() >= 2);
    assert_eq!(recorded[1].path, "/onvif/media_service");
    assert!(
        recorded
            .iter()
            .all(|request| request.path != "/foreign_media")
    );
    server_foreign.abort();

    let (port_http, _, server_http) = spawn_mock_onvif(OnvifBehavior {
        http_status: Some(401),
        ..OnvifBehavior::default()
    })
    .await;
    let http_state = manager.voice_detect(&onvif_camera(3, port_http)).await;
    let reason = http_state.camera_speaker.reason.expect("reason");
    assert!(
        reason.starts_with("ONVIF-Abfrage fehlgeschlagen"),
        "{reason}"
    );
    assert!(reason.contains("401"), "{reason}");
    server_http.abort();
}

#[tokio::test]
async fn camera_speaker_reports_disabled_missing_source_and_local_reasons() {
    let dir = TestDir::new("onvif-reasons");
    let pactl = write_script(dir.path(), "pactl", PACTL_SUCCESS);
    let manager = CaptureManager::new(capture_config(
        &dir,
        pactl,
        PathBuf::from("/nonexistent/camera-hub-ffmpeg"),
    ))
    .expect("manager");

    let (port, captured, server) = spawn_mock_onvif(OnvifBehavior {
        audio_outputs: AudioOutputsBehavior::Present,
        ..OnvifBehavior::default()
    })
    .await;
    let mut disabled = onvif_camera(1, port);
    disabled.enabled = false;
    let state = manager.voice_detect(&disabled).await;
    assert!(state.system_speaker.available);
    assert!(state.camera_speaker.detected);
    assert!(!state.camera_speaker.available);
    assert_eq!(
        state.camera_speaker.reason.as_deref(),
        Some("Kamera deaktiviert")
    );
    assert!(requests(&captured).is_empty());
    server.abort();

    let mut missing = CameraConfig {
        id: 2,
        name: "Missing".to_owned(),
        camera_type: CameraType::Netcam,
        ..CameraConfig::default()
    };
    missing.source_url = String::new();
    let state = manager.voice_detect(&missing).await;
    assert!(state.system_speaker.available);
    assert!(state.camera_speaker.detected);
    assert!(!state.camera_speaker.available);
    assert_eq!(state.camera_speaker.protocol, None);
    let reason = state.camera_speaker.reason.expect("reason");
    assert!(
        reason.starts_with("ONVIF-Abfrage fehlgeschlagen"),
        "{reason}"
    );
    assert!(
        reason.contains("network source URL missing for ONVIF"),
        "{reason}"
    );
}

#[tokio::test]
async fn sync_detects_voice_and_config_change_invalidates_cache() {
    let dir = TestDir::new("sync");
    let pactl = write_script(dir.path(), "pactl", PACTL_SUCCESS);
    let manager = CaptureManager::new(capture_config(
        &dir,
        pactl,
        PathBuf::from("/nonexistent/camera-hub-ffmpeg"),
    ))
    .expect("manager");
    let (port_one, _, server_one) = spawn_mock_onvif(OnvifBehavior {
        audio_outputs: AudioOutputsBehavior::Present,
        ..OnvifBehavior::default()
    })
    .await;
    let (port_two, _, server_two) = spawn_mock_onvif(OnvifBehavior::default()).await;
    let mut camera = onvif_camera(10, port_one);
    manager
        .sync_cameras(std::slice::from_ref(&camera))
        .await
        .expect("sync");
    let detected = wait_for_voice(&manager, camera.id).await;
    assert_eq!(detected.camera_speaker.protocol, Some(VoiceProtocol::Onvif));
    assert!(detected.system_speaker.available);
    assert_eq!(manager.voice_state(camera.id).await, Some(detected.clone()));
    let state = manager.state(camera.id).await;
    assert_eq!(state.voice, Some(detected));

    manager
        .sync_cameras(std::slice::from_ref(&camera))
        .await
        .expect("resync unchanged");
    assert_eq!(
        manager
            .voice_state(camera.id)
            .await
            .map(|state| state.camera_speaker.protocol),
        Some(Some(VoiceProtocol::Onvif))
    );

    camera.source_url = format!("http://127.0.0.1:{port_two}/video");
    manager
        .sync_cameras(std::slice::from_ref(&camera))
        .await
        .expect("sync changed");
    let updated =
        wait_for_camera_reason(&manager, camera.id, "Kein Kamera-Lautsprecher erkannt").await;
    assert_eq!(updated.camera_speaker.protocol, None);
    assert!(!updated.camera_speaker.available);
    assert!(updated.system_speaker.available);

    manager.stop(camera.id).await.expect("stop");
    assert!(manager.voice_state(camera.id).await.is_none());
    server_one.abort();
    server_two.abort();
}

#[tokio::test]
async fn voice_start_streams_pcm_and_releases_guards() {
    let dir = TestDir::new("playback");
    let pactl = write_script(dir.path(), "pactl", PACTL_SUCCESS);
    let argv_path = dir.path().join("argv.txt");
    let stdin_path = dir.path().join("stdin.bin");
    let ffmpeg = write_script(
        dir.path(),
        "fake-ffmpeg",
        &recording_ffmpeg_script(&argv_path, &stdin_path),
    );
    let config = capture_config(&dir, pactl, ffmpeg);
    let data_dir = config.data_dir.clone();
    let manager = CaptureManager::new(config).expect("manager");
    let camera = CameraConfig {
        id: 1,
        name: "Front Door".to_owned(),
        ..CameraConfig::default()
    };

    let mut talker = manager
        .voice_start(&camera, VoiceOutput::System)
        .await
        .expect("start talker");
    let active = manager
        .voice_state(camera.id)
        .await
        .expect("voice state while active");
    assert!(active.active);
    assert_eq!(active.active_output, Some(VoiceOutput::System));
    assert!(active.system_speaker.available);

    let same_camera = manager.voice_start(&camera, VoiceOutput::System).await;
    assert!(matches!(same_camera, Err(CaptureError::VoiceBusy(_))));
    let mut other = camera.clone();
    other.id = 2;
    let other_camera = manager.voice_start(&other, VoiceOutput::System).await;
    assert!(matches!(other_camera, Err(CaptureError::VoiceBusy(_))));

    talker.write_pcm(&[]).await.expect("empty frame ignored");
    talker
        .write_pcm(&[0x01, 0x02, 0x03, 0x04])
        .await
        .expect("first frame");
    talker.write_pcm(&[0xAA, 0xBB]).await.expect("second frame");
    talker.finish().await.expect("finish talker");

    let after = manager
        .voice_state(camera.id)
        .await
        .expect("state after finish");
    assert!(!after.active);
    assert!(after.active_output.is_none());

    let argv_text = std::fs::read_to_string(&argv_path).expect("argv recorded");
    let args: Vec<&str> = argv_text.lines().collect();
    assert_eq!(
        args,
        vec![
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "s16le",
            "-ar",
            "16000",
            "-ac",
            "1",
            "-i",
            "pipe:0",
            "-f",
            "pulse",
            "-device",
            "fake_sink",
            "-stream_name",
            "Eule Front Door",
            "Front Door",
        ]
    );
    assert_eq!(
        std::fs::read(&stdin_path).expect("stdin recorded"),
        vec![0x01, 0x02, 0x03, 0x04, 0xAA, 0xBB]
    );
    assert!(
        !data_dir.exists()
            || std::fs::read_dir(&data_dir)
                .expect("data dir")
                .next()
                .is_none()
    );

    let again = manager
        .voice_start(&camera, VoiceOutput::System)
        .await
        .expect("restart after finish");
    again.finish().await.expect("finish restarted talker");
}

#[tokio::test]
async fn voice_start_rejects_camera_output_and_unavailable_or_missing_player() {
    let dir = TestDir::new("start-errors");
    let pactl = write_script(dir.path(), "pactl", PACTL_SUCCESS);
    let argv_path = dir.path().join("argv.txt");
    let stdin_path = dir.path().join("stdin.bin");
    let ffmpeg = write_script(
        dir.path(),
        "fake-ffmpeg",
        &recording_ffmpeg_script(&argv_path, &stdin_path),
    );
    let manager =
        CaptureManager::new(capture_config(&dir, pactl.clone(), ffmpeg)).expect("manager");
    let camera = CameraConfig {
        id: 1,
        name: "Cam".to_owned(),
        ..CameraConfig::default()
    };

    let unsupported = manager.voice_start(&camera, VoiceOutput::Camera).await;
    assert!(matches!(
        unsupported,
        Err(CaptureError::VoiceUnsupported(_))
    ));

    let failing = write_script(dir.path(), "pactl-fail", PACTL_FAIL);
    let unavailable_manager = CaptureManager::new(capture_config(
        &dir,
        failing,
        PathBuf::from("/nonexistent/camera-hub-ffmpeg"),
    ))
    .expect("manager");
    let unavailable = unavailable_manager
        .voice_start(&camera, VoiceOutput::System)
        .await;
    let Err(CaptureError::VoiceUnavailable(reason)) = unavailable else {
        panic!("expected VoiceUnavailable");
    };
    assert_eq!(reason, "Kein Audio-Ausgabegerät erkannt");
    let state = unavailable_manager
        .voice_state(camera.id)
        .await
        .expect("state");
    assert!(!state.active);
    assert!(!state.system_speaker.available);

    let spawn_fail_manager = CaptureManager::new(capture_config(
        &dir,
        pactl,
        PathBuf::from("/nonexistent/camera-hub-ffmpeg"),
    ))
    .expect("manager");
    let failed = spawn_fail_manager
        .voice_start(&camera, VoiceOutput::System)
        .await;
    assert!(matches!(failed, Err(CaptureError::VoiceFailed(_))));
    let state = spawn_fail_manager
        .voice_state(camera.id)
        .await
        .expect("state");
    assert!(!state.active);
    assert!(state.system_speaker.available);
}

#[tokio::test]
async fn voice_talker_drop_kills_child_and_releases_guard() {
    let dir = TestDir::new("drop");
    let pid_path = dir.path().join("child.pid");
    let stdin_path = dir.path().join("stdin.bin");
    let script = format!(
        "#!/bin/sh\necho $$ > '{}'\nexec cat > '{}'\n",
        pid_path.display(),
        stdin_path.display()
    );
    let ffmpeg = write_script(dir.path(), "fake-ffmpeg", &script);
    let pactl = write_script(dir.path(), "pactl", PACTL_SUCCESS);
    let config = capture_config(&dir, pactl, ffmpeg);
    let data_dir = config.data_dir.clone();
    let manager = CaptureManager::new(config).expect("manager");
    let camera = CameraConfig {
        id: 1,
        name: "Cam".to_owned(),
        ..CameraConfig::default()
    };
    let mut talker = manager
        .voice_start(&camera, VoiceOutput::System)
        .await
        .expect("start");
    talker.write_pcm(&[1, 2, 3, 4]).await.expect("write");
    let pid = wait_for_pid(&pid_path).await;
    assert!(
        Path::new(&format!("/proc/{pid}")).exists(),
        "child should be running"
    );
    drop(talker);
    wait_for_pid_exit(pid).await;
    assert!(
        !Path::new(&format!("/proc/{pid}")).exists(),
        "child still running after drop"
    );
    let state = manager.voice_state(camera.id).await.expect("state");
    assert!(!state.active);
    assert!(state.active_output.is_none());
    assert!(
        !data_dir.exists()
            || std::fs::read_dir(&data_dir)
                .expect("data dir")
                .next()
                .is_none()
    );

    let next = manager
        .voice_start(&camera, VoiceOutput::System)
        .await
        .expect("guard released after drop");
    next.finish().await.expect("finish next talker");
}

#[tokio::test]
async fn voice_talker_write_is_bounded_and_failures_map_to_voice_failed() {
    let dir = TestDir::new("failures");
    let pactl = write_script(dir.path(), "pactl", PACTL_SUCCESS);
    let camera = CameraConfig {
        id: 1,
        name: "Cam".to_owned(),
        ..CameraConfig::default()
    };

    let sleeping = write_script(dir.path(), "sleep-ffmpeg", "#!/bin/sh\nexec sleep 5\n");
    let manager =
        CaptureManager::new(capture_config(&dir, pactl.clone(), sleeping)).expect("manager");
    let mut talker = manager
        .voice_start(&camera, VoiceOutput::System)
        .await
        .expect("start");
    let started = Instant::now();
    let err = talker
        .write_pcm(&vec![0_u8; 1024 * 1024])
        .await
        .expect_err("write must time out");
    assert!(matches!(err, CaptureError::VoiceFailed(_)));
    assert!(started.elapsed() >= Duration::from_millis(200));
    assert!(started.elapsed() < Duration::from_millis(1500));
    drop(talker);
    let state = manager.voice_state(camera.id).await.expect("state");
    assert!(!state.active);

    let exiting = write_script(dir.path(), "exit-ffmpeg", "#!/bin/sh\nexit 1\n");
    let exiting_manager =
        CaptureManager::new(capture_config(&dir, pactl.clone(), exiting)).expect("manager");
    let mut talker = exiting_manager
        .voice_start(&camera, VoiceOutput::System)
        .await
        .expect("start");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let write_err = talker
        .write_pcm(&[0, 0])
        .await
        .expect_err("early exit fails write");
    assert!(matches!(write_err, CaptureError::VoiceFailed(_)));
    let finish_err = talker
        .finish()
        .await
        .expect_err("nonzero exit fails finish");
    assert!(matches!(finish_err, CaptureError::VoiceFailed(_)));
    assert!(
        !exiting_manager
            .voice_state(camera.id)
            .await
            .expect("state")
            .active
    );

    let closed_stdin = write_script(
        dir.path(),
        "closed-stdin-ffmpeg",
        "#!/bin/sh\nexec 0<&-\nexec sleep 5\n",
    );
    let closed_manager =
        CaptureManager::new(capture_config(&dir, pactl, closed_stdin)).expect("manager");
    let mut talker = closed_manager
        .voice_start(&camera, VoiceOutput::System)
        .await
        .expect("start");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let write_err = talker
        .write_pcm(&[1, 2, 3, 4])
        .await
        .expect_err("closed stdin fails write");
    assert!(matches!(write_err, CaptureError::VoiceFailed(_)));
    drop(talker);
}

#[tokio::test]
async fn voice_start_sanitizes_camera_label_in_player_argv() {
    let dir = TestDir::new("label");
    let pactl = write_script(dir.path(), "pactl", PACTL_SUCCESS);
    let argv_path = dir.path().join("argv.txt");
    let stdin_path = dir.path().join("stdin.bin");
    let ffmpeg = write_script(
        dir.path(),
        "fake-ffmpeg",
        &recording_ffmpeg_script(&argv_path, &stdin_path),
    );
    let manager = CaptureManager::new(capture_config(&dir, pactl, ffmpeg)).expect("manager");
    let camera = CameraConfig {
        id: 1,
        name: format!("Cam; $(reboot) & `x` {}", "y".repeat(80)),
        ..CameraConfig::default()
    };
    let talker = manager
        .voice_start(&camera, VoiceOutput::System)
        .await
        .expect("start");
    talker.finish().await.expect("finish");
    let argv_text = std::fs::read_to_string(&argv_path).expect("argv recorded");
    let args: Vec<&str> = argv_text.lines().collect();
    let label = args.last().copied().expect("output url");
    assert!(label.starts_with("Cam (reboot)"), "{label}");
    assert!(label.chars().count() <= 40, "{label}");
    for forbidden in [';', '$', '&', '`', '/'] {
        assert!(!label.contains(forbidden), "unsanitized label {label}");
    }
    let device_pos = args
        .iter()
        .position(|arg| *arg == "-device")
        .expect("device flag");
    assert_eq!(args.get(device_pos + 1), Some(&"fake_sink"));
    let stream_pos = args
        .iter()
        .position(|arg| *arg == "-stream_name")
        .expect("stream flag");
    assert_eq!(
        args.get(stream_pos + 1).map(|arg| arg.starts_with("Eule ")),
        Some(true)
    );
}
