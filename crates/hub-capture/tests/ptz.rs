#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hub_capture::{CaptureConfig, CaptureError, CaptureManager, PtzProtocol};
use hub_core::{CameraConfig, CameraType};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let unique = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "camera-hub-ptz-{name}-{}-{unique}",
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

fn capture_config(v4l2_ctl_bin: PathBuf) -> CaptureConfig {
    let unique = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let data_dir = std::env::temp_dir().join(format!(
        "camera-hub-ptz-data-{}-{unique}",
        std::process::id()
    ));
    CaptureConfig {
        data_dir,
        ustreamer_bin: PathBuf::from("/nonexistent/camera-hub-ustreamer"),
        ffmpeg_bin: PathBuf::from("/nonexistent/camera-hub-ffmpeg"),
        v4l2_ctl_bin,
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

fn onvif_camera(id: u64, port: u16) -> CameraConfig {
    CameraConfig {
        id,
        name: format!("PTZ Camera {id}"),
        camera_type: CameraType::Mjpeg,
        source_url: format!("http://127.0.0.1:{port}/video"),
        ..CameraConfig::default()
    }
}

#[derive(Clone)]
struct MockBehavior {
    profiles: Vec<(String, bool)>,
    omit_ptz_capability: bool,
    media_path: String,
    ptz_path: String,
    profiles_fault: Option<String>,
    control_fault: Option<String>,
    control_http_error: bool,
}

impl Default for MockBehavior {
    fn default() -> Self {
        Self {
            profiles: vec![("profile_main".to_owned(), true)],
            omit_ptz_capability: false,
            media_path: "/onvif/media_service".to_owned(),
            ptz_path: "/onvif/ptz_service".to_owned(),
            profiles_fault: None,
            control_fault: None,
            control_http_error: false,
        }
    }
}

#[derive(Debug, Clone)]
struct CapturedRequest {
    path: String,
    content_type: String,
    body: String,
}

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Option<(String, String, String)> {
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
    let content_type = header_text
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-type")
                .then(|| value.trim().to_owned())
        })
        .unwrap_or_default();
    Some((path, content_type, body))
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

fn capabilities_xml(behavior: &MockBehavior, port: u16) -> String {
    let mut capabilities = String::from(
        "<tds:GetCapabilitiesResponse xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\" xmlns:tt=\"http://www.onvif.org/ver10/schema\"><tds:Capabilities>",
    );
    if !behavior.omit_ptz_capability {
        capabilities.push_str(&format!(
            "<tt:PTZ><tt:XAddr>http://127.0.0.1:{port}{}</tt:XAddr></tt:PTZ>",
            behavior.ptz_path
        ));
    }
    capabilities.push_str(&format!(
        "<tt:Media><tt:XAddr>http://127.0.0.1:{port}{}</tt:XAddr></tt:Media></tds:Capabilities></tds:GetCapabilitiesResponse>",
        behavior.media_path
    ));
    success_envelope(&capabilities)
}

fn profiles_xml(profiles: &[(String, bool)]) -> String {
    let mut inner = String::from(
        "<trt:GetProfilesResponse xmlns:trt=\"http://www.onvif.org/ver10/media/wsdl\" xmlns:tt=\"http://www.onvif.org/ver10/schema\">",
    );
    for (token, has_ptz) in profiles {
        inner.push_str(&format!(
            "<trt:Profiles token=\"{token}\" fixed=\"true\"><tt:Name>{token}</tt:Name>"
        ));
        if *has_ptz {
            inner.push_str("<tt:PTZConfiguration token=\"ptz0\"/>");
        }
        inner.push_str("</trt:Profiles>");
    }
    inner.push_str("</trt:GetProfilesResponse>");
    success_envelope(&inner)
}

fn response_for(behavior: &MockBehavior, port: u16, body: &str) -> Vec<u8> {
    if body.contains("GetCapabilities") {
        let xml = capabilities_xml(behavior, port);
        return soap_response(200, &xml);
    }
    if body.contains("GetProfiles") {
        if let Some(reason) = &behavior.profiles_fault {
            return soap_response(200, &fault_envelope(reason));
        }
        let xml = profiles_xml(&behavior.profiles);
        return soap_response(200, &xml);
    }
    if body.contains("ContinuousMove") || body.contains("Stop") {
        if behavior.control_http_error {
            return soap_response(500, "upstream failure");
        }
        if let Some(reason) = &behavior.control_fault {
            return soap_response(200, &fault_envelope(reason));
        }
        return soap_response(200, &success_envelope("<tptz:Response/>"));
    }
    soap_response(404, "not found")
}

async fn spawn_mock_onvif(
    behavior: MockBehavior,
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
                let Some((path, content_type, body)) = read_http_request(&mut socket).await else {
                    return;
                };
                captured
                    .lock()
                    .expect("capture lock")
                    .push(CapturedRequest {
                        path: path.clone(),
                        content_type,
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

fn last_request(captured: &Arc<Mutex<Vec<CapturedRequest>>>) -> CapturedRequest {
    requests(captured)
        .last()
        .cloned()
        .expect("request recorded")
}

#[tokio::test]
async fn onvif_detection_requires_ptz_profile_and_resolves_capabilities() {
    let behavior = MockBehavior {
        profiles: vec![
            ("profile_plain".to_owned(), false),
            ("profile_ptz".to_owned(), true),
        ],
        media_path: "/custom/media_service".to_owned(),
        ..MockBehavior::default()
    };
    let (port, captured, server) = spawn_mock_onvif(behavior).await;
    let manager = CaptureManager::new(capture_config(PathBuf::from("/nonexistent/v4l2-ctl")))
        .expect("manager");

    let camera = onvif_camera(1, port);
    let capability = manager.ptz_detect(&camera).await;
    assert!(capability.detected);
    assert!(capability.available);
    assert_eq!(capability.protocol, Some(PtzProtocol::Onvif));
    assert!(capability.reason.is_none());
    assert!(capability.detected_at.is_some());
    assert_eq!(manager.ptz_state(camera.id).await, capability);

    let recorded = requests(&captured);
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0].path, "/onvif/device_service");
    assert!(recorded[0].body.contains("GetCapabilities"));
    assert!(
        recorded[0]
            .content_type
            .starts_with("application/soap+xml; charset=utf-8")
    );
    assert_eq!(recorded[1].path, "/custom/media_service");
    assert!(recorded[1].body.contains("GetProfiles"));

    let mut override_camera = camera.clone();
    override_camera.id = 2;
    override_camera.ptz.profile_token = "profile_ptz".to_owned();
    assert!(manager.ptz_detect(&override_camera).await.available);
    let moved = manager
        .ptz_move(&override_camera, 0.5, 0.0, 0.0)
        .await
        .expect("move with override profile");
    assert!(moved.available);
    assert!(
        last_request(&captured)
            .body
            .contains("<tptz:ProfileToken>profile_ptz</tptz:ProfileToken>")
    );

    override_camera.ptz.profile_token = "profile_plain".to_owned();
    let no_ptz = manager.ptz_detect(&override_camera).await;
    assert!(no_ptz.detected);
    assert!(!no_ptz.available);
    assert!(no_ptz.protocol.is_none());
    assert!(no_ptz.reason.is_some());

    override_camera.ptz.profile_token = "does_not_exist".to_owned();
    let missing = manager.ptz_detect(&override_camera).await;
    assert!(!missing.available);
    assert!(missing.reason.is_some());

    let (plain_port, _, plain_server) = spawn_mock_onvif(MockBehavior {
        profiles: vec![("only_plain".to_owned(), false)],
        ..MockBehavior::default()
    })
    .await;
    let plain = manager.ptz_detect(&onvif_camera(3, plain_port)).await;
    assert!(plain.detected);
    assert!(!plain.available);
    assert!(plain.protocol.is_none());
    assert!(plain.reason.is_some());

    let (fallback_port, fallback_captured, fallback_server) = spawn_mock_onvif(MockBehavior {
        omit_ptz_capability: true,
        profiles: vec![("fallback_profile".to_owned(), true)],
        ..MockBehavior::default()
    })
    .await;
    let fallback_camera = onvif_camera(4, fallback_port);
    let fallback = manager.ptz_detect(&fallback_camera).await;
    assert!(fallback.available, "fallback PTZ path should work");
    manager
        .ptz_move(&fallback_camera, 0.25, 0.0, 0.0)
        .await
        .expect("move via fallback PTZ path");
    assert_eq!(last_request(&fallback_captured).path, "/onvif/ptz_service");

    manager.stop_all().await;
    server.abort();
    plain_server.abort();
    fallback_server.abort();
}

#[tokio::test]
async fn onvif_move_stop_and_wsse_security_header() {
    let (port, captured, server) = spawn_mock_onvif(MockBehavior::default()).await;
    let manager = CaptureManager::new(capture_config(PathBuf::from("/nonexistent/v4l2-ctl")))
        .expect("manager");
    let mut camera = onvif_camera(5, port);
    camera.source_username = "source-user".to_owned();
    camera.source_password = "source-secret".to_owned();
    camera.ptz.username = "alice".to_owned();
    camera.ptz.password = "s3cret!".to_owned();

    let detected = manager.ptz_detect(&camera).await;
    assert!(detected.available);
    let request = last_request(&captured);
    assert!(request.body.contains("GetProfiles"));
    let capabilities = &requests(&captured)[0];
    assert!(capabilities.body.contains("<wsse:Security"));
    assert!(capabilities.body.contains("s:mustUnderstand=\"1\""));
    assert!(
        capabilities
            .body
            .contains("<wsse:Username>alice</wsse:Username>")
    );
    assert!(capabilities.body.contains("PasswordDigest"));
    assert!(capabilities.body.contains("<wsse:Nonce EncodingType="));
    assert!(capabilities.body.contains("<wsu:Created>"));
    assert!(!capabilities.body.contains("s3cret!"));
    assert!(!capabilities.body.contains("source-secret"));
    let password = element_text_before(&capabilities.body, "</wsse:Password>");
    assert_eq!(password.len(), 28);
    assert!(password.ends_with('='));
    let nonce = element_text_before(&capabilities.body, "</wsse:Nonce>");
    assert_eq!(nonce.len(), 24);
    assert!(nonce.ends_with("=="));

    let moved = manager
        .ptz_move(&camera, 0.5, -0.25, 1.0)
        .await
        .expect("continuous move");
    assert!(moved.available);
    let request = last_request(&captured);
    assert_eq!(request.path, "/onvif/ptz_service");
    assert!(request.body.contains("<tptz:ContinuousMove>"));
    assert!(
        request
            .body
            .contains("<tptz:ProfileToken>profile_main</tptz:ProfileToken>")
    );
    assert!(
        request
            .body
            .contains("<tt:PanTilt x=\"0.5000\" y=\"-0.2500\"/>")
    );
    assert!(request.body.contains("<tt:Zoom x=\"1.0000\"/>"));
    assert!(request.body.contains("<wsse:Security"));

    manager
        .ptz_move(&camera, 0.0, 0.0, 0.0)
        .await
        .expect("zero move stops");
    let request = last_request(&captured);
    assert_eq!(request.path, "/onvif/ptz_service");
    assert!(request.body.contains("<tptz:Stop>"));
    assert!(!request.body.contains("ContinuousMove"));
    assert!(request.body.contains("<tptz:PanTilt>true</tptz:PanTilt>"));
    assert!(request.body.contains("<tptz:Zoom>true</tptz:Zoom>"));

    let count_before_stop = requests(&captured).len();
    manager.ptz_stop(&camera).await.expect("ptz stop");
    assert_eq!(requests(&captured).len(), count_before_stop + 1);
    assert!(last_request(&captured).body.contains("<tptz:Stop>"));

    let count_before_invalid = requests(&captured).len();
    assert!(matches!(
        manager.ptz_move(&camera, f64::NAN, 0.0, 0.0).await,
        Err(CaptureError::InvalidArgument(_))
    ));
    assert!(matches!(
        manager.ptz_move(&camera, 1.1, 0.0, 0.0).await,
        Err(CaptureError::InvalidArgument(_))
    ));
    assert_eq!(requests(&captured).len(), count_before_invalid);

    let mut source_camera = onvif_camera(6, port);
    source_camera.source_username = "cam-user".to_owned();
    source_camera.source_password = "cam-secret".to_owned();
    assert!(manager.ptz_detect(&source_camera).await.available);
    let request = last_request(&captured);
    assert!(
        request
            .body
            .contains("<wsse:Username>cam-user</wsse:Username>")
    );
    assert!(!request.body.contains("cam-secret"));

    let mut no_credentials = onvif_camera(7, port);
    no_credentials.source_username.clear();
    no_credentials.source_password.clear();
    assert!(manager.ptz_detect(&no_credentials).await.available);
    let request = last_request(&captured);
    assert!(!request.body.contains("<wsse:Security"));
    assert!(!request.body.contains("<s:Security"));

    manager.stop_all().await;
    server.abort();
}

fn element_text_before<'a>(body: &'a str, closing_tag: &str) -> &'a str {
    let marker_position = body.find(closing_tag).expect("closing tag present");
    let head = &body[..marker_position];
    let open = head.rfind('>').expect("open tag");
    &head[open + 1..]
}

#[tokio::test]
async fn onvif_faults_http_errors_and_disabled_ptz_are_reported() {
    let (port, _captured, server) = spawn_mock_onvif(MockBehavior {
        control_fault: Some("ActionNotSupported for alice with s3cret!".to_owned()),
        ..MockBehavior::default()
    })
    .await;
    let manager = CaptureManager::new(capture_config(PathBuf::from("/nonexistent/v4l2-ctl")))
        .expect("manager");
    let mut camera = onvif_camera(8, port);
    camera.ptz.username = "alice".to_owned();
    camera.ptz.password = "s3cret!".to_owned();
    assert!(manager.ptz_detect(&camera).await.available);
    let error = manager
        .ptz_move(&camera, 0.5, 0.0, 0.0)
        .await
        .expect_err("fault must fail");
    assert!(
        matches!(error, CaptureError::PtzFailed(_)),
        "unexpected: {error}"
    );
    let message = error.to_string();
    assert!(message.contains("ActionNotSupported"), "message: {message}");
    assert!(
        !message.contains("alice"),
        "message leaked username: {message}"
    );
    assert!(
        !message.contains("s3cret!"),
        "message leaked password: {message}"
    );

    let (fault_port, _, fault_server) = spawn_mock_onvif(MockBehavior {
        profiles_fault: Some("auth failed for bob secret-pass".to_owned()),
        ..MockBehavior::default()
    })
    .await;
    let mut fault_camera = onvif_camera(9, fault_port);
    fault_camera.source_username = "bob".to_owned();
    fault_camera.source_password = "secret-pass".to_owned();
    let capability = manager.ptz_detect(&fault_camera).await;
    assert!(capability.detected);
    assert!(!capability.available);
    let reason = capability.reason.unwrap_or_default();
    assert!(reason.contains("fault"), "reason: {reason}");
    assert!(!reason.contains("bob"), "reason leaked username: {reason}");
    assert!(
        !reason.contains("secret-pass"),
        "reason leaked password: {reason}"
    );

    let (error_port, _, error_server) = spawn_mock_onvif(MockBehavior {
        control_http_error: true,
        ..MockBehavior::default()
    })
    .await;
    let error_camera = onvif_camera(10, error_port);
    assert!(manager.ptz_detect(&error_camera).await.available);
    let error = manager
        .ptz_move(&error_camera, 0.0, 0.5, 0.0)
        .await
        .expect_err("HTTP 500 must fail");
    assert!(matches!(error, CaptureError::PtzFailed(_)));
    assert!(error.to_string().contains("500"));

    let (disabled_port, disabled_captured, disabled_server) =
        spawn_mock_onvif(MockBehavior::default()).await;
    let mut disabled_camera = onvif_camera(11, disabled_port);
    disabled_camera.ptz.enabled = false;
    let started = std::time::Instant::now();
    let capability = manager.ptz_detect(&disabled_camera).await;
    assert!(started.elapsed() < Duration::from_millis(500));
    assert!(capability.detected);
    assert!(!capability.available);
    assert!(capability.protocol.is_none());
    assert_eq!(capability.reason.as_deref(), Some("PTZ deaktiviert"));
    let error = manager
        .ptz_move(&disabled_camera, 0.5, 0.0, 0.0)
        .await
        .expect_err("disabled PTZ must reject move");
    assert!(matches!(error, CaptureError::PtzUnavailable(_)));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(requests(&disabled_captured).is_empty());

    let mut camera_disabled = onvif_camera(12, disabled_port);
    camera_disabled.enabled = false;
    let capability = manager.ptz_detect(&camera_disabled).await;
    assert!(capability.detected);
    assert!(!capability.available);
    assert_eq!(capability.reason.as_deref(), Some("Kamera deaktiviert"));
    assert!(requests(&disabled_captured).is_empty());

    manager.stop_all().await;
    server.abort();
    fault_server.abort();
    error_server.abort();
    disabled_server.abort();
}

#[tokio::test]
async fn sync_runs_background_detection_invalidates_on_change_and_clears_on_remove() {
    let behavior = MockBehavior {
        profiles: vec![
            ("profile_one".to_owned(), true),
            ("profile_two".to_owned(), true),
        ],
        ..MockBehavior::default()
    };
    let (port, captured, server) = spawn_mock_onvif(behavior).await;
    let manager = CaptureManager::new(capture_config(PathBuf::from("/nonexistent/v4l2-ctl")))
        .expect("manager");
    let mut camera = onvif_camera(20, port);
    camera.ptz.profile_token = "profile_one".to_owned();
    manager
        .sync_cameras(std::slice::from_ref(&camera))
        .await
        .expect("sync");

    let capability = wait_for_ptz_detection(&manager, camera.id).await;
    assert!(capability.available);
    assert_eq!(capability.protocol, Some(PtzProtocol::Onvif));
    let state = manager.state(camera.id).await;
    assert_eq!(state.ptz, capability);

    manager
        .ptz_move(&camera, 0.1, 0.0, 0.0)
        .await
        .expect("move profile one");
    assert!(
        last_request(&captured)
            .body
            .contains("<tptz:ProfileToken>profile_one</tptz:ProfileToken>")
    );

    camera.ptz.profile_token = "profile_two".to_owned();
    manager
        .sync_cameras(std::slice::from_ref(&camera))
        .await
        .expect("resync");
    let refreshed = wait_for_ptz_detection(&manager, camera.id).await;
    assert!(refreshed.available);
    manager
        .ptz_move(&camera, 0.1, 0.0, 0.0)
        .await
        .expect("move profile two");
    assert!(
        last_request(&captured)
            .body
            .contains("<tptz:ProfileToken>profile_two</tptz:ProfileToken>")
    );

    manager.stop(camera.id).await.expect("stop camera");
    let after_stop = manager.ptz_state(camera.id).await;
    assert!(!after_stop.detected);
    assert!(!after_stop.available);

    manager
        .sync_cameras(std::slice::from_ref(&camera))
        .await
        .expect("resync after stop");
    assert!(wait_for_ptz_detection(&manager, camera.id).await.available);
    manager.sync_cameras(&[]).await.expect("remove camera");
    assert!(!manager.ptz_state(camera.id).await.detected);

    let (disabled_port, disabled_captured, disabled_server) =
        spawn_mock_onvif(MockBehavior::default()).await;
    let mut disabled_ptz = CameraConfig {
        id: 21,
        name: "Disabled PTZ".to_owned(),
        camera_type: CameraType::Netcam,
        source_url: "rtsp://127.0.0.1:1/live".to_owned(),
        ..CameraConfig::default()
    };
    disabled_ptz.ptz.enabled = false;
    let mut disabled_camera = onvif_camera(22, disabled_port);
    disabled_camera.enabled = false;
    manager
        .sync_cameras(&[disabled_ptz, disabled_camera])
        .await
        .expect("sync disabled");
    let ptz_off = manager.ptz_state(21).await;
    assert!(ptz_off.detected);
    assert!(!ptz_off.available);
    assert_eq!(ptz_off.reason.as_deref(), Some("PTZ deaktiviert"));
    let camera_off = manager.ptz_state(22).await;
    assert!(camera_off.detected);
    assert!(!camera_off.available);
    assert_eq!(camera_off.reason.as_deref(), Some("Kamera deaktiviert"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(requests(&disabled_captured).is_empty());

    manager.stop_all().await;
    server.abort();
    disabled_server.abort();
}

async fn wait_for_ptz_detection(
    manager: &CaptureManager,
    camera_id: u64,
) -> hub_capture::PtzCapability {
    for _ in 0..200 {
        let capability = manager.ptz_state(camera_id).await;
        if capability.detected {
            return capability;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("PTZ detection did not finish");
}

fn shell_quote(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\\''"))
}

#[cfg(unix)]
fn write_fake_v4l2(list_output: &str, set_failure: bool) -> (TestDir, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;

    let dir = TestDir::new("v4l2");
    let log = dir.path().join("args.log");
    let script = dir.path().join("fake-v4l2-ctl");
    let set_exit = if set_failure { 1 } else { 0 };
    let set_error = if set_failure {
        "echo 'device busy' >&2\n"
    } else {
        ""
    };
    let content = format!(
        "#!/bin/sh\n\
LOG={log}\n\
for arg in \"$@\"; do\n\
  printf '%s\\n' \"$arg\" >> \"$LOG\"\n\
done\n\
printf '%s\\n' '---' >> \"$LOG\"\n\
case \"$*\" in\n\
  *--list-ctrls*)\n\
    cat <<'CTRLS'\n\
{list_output}\n\
CTRLS\n\
    exit 0\n\
    ;;\n\
  *--set-ctrl*)\n\
{set_error}\
    exit {set_exit}\n\
    ;;\n\
esac\n\
exit 0\n",
        log = shell_quote(log.to_str().expect("log path")),
        list_output = list_output.trim_end(),
    );
    std::fs::write(&script, content).expect("write fake script");
    let mut permissions = std::fs::metadata(&script)
        .expect("script metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).expect("chmod script");
    (dir, script, log)
}

fn read_invocations(log: &Path) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let mut invocations = Vec::new();
    let mut current = Vec::new();
    for line in text.lines() {
        if line == "---" {
            invocations.push(std::mem::take(&mut current));
        } else {
            current.push(line.to_owned());
        }
    }
    invocations
}

#[cfg(unix)]
#[tokio::test]
async fn v4l2_detection_move_clamp_and_argv_are_safe() {
    let controls = "pan_absolute 0x009a0908 (int)    : min=-10 max=10 step=1 default=0 value=9\n\
tilt_absolute 0x009a0909 (int)    : min=-10 max=10 step=1 default=0 value=-9\n\
zoom_absolute 0x009a090a (int)    : min=0 max=10 step=1 default=0 value=2";
    let (dir, script, log) = write_fake_v4l2(controls, false);
    let manager = CaptureManager::new(capture_config(script)).expect("manager");
    let marker = format!("/tmp/eule-v4l2-injected-{}", std::process::id());
    let device = format!("/dev/video0; touch {marker}");
    let camera = CameraConfig {
        id: 30,
        device: device.clone(),
        ..CameraConfig::default()
    };

    let capability = manager.ptz_detect(&camera).await;
    assert!(capability.detected);
    assert!(capability.available);
    assert_eq!(capability.protocol, Some(PtzProtocol::V4l2));
    assert!(capability.reason.is_none());
    let invocations = read_invocations(&log);
    assert_eq!(invocations.len(), 1);
    assert_eq!(invocations[0], vec!["-d", device.as_str(), "--list-ctrls"]);

    let moved = manager
        .ptz_move(&camera, 1.0, -1.0, 0.0)
        .await
        .expect("v4l2 move clamps");
    assert!(moved.available);
    assert!(moved.detected_at.is_some());
    let invocations = read_invocations(&log);
    assert_eq!(invocations.len(), 2);
    assert_eq!(
        invocations[1],
        vec![
            "-d",
            device.as_str(),
            "--set-ctrl",
            "pan_absolute=10,tilt_absolute=-10"
        ]
    );

    manager
        .ptz_move(&camera, 0.0, 0.0, 1.0)
        .await
        .expect("zoom move");
    let invocations = read_invocations(&log);
    assert_eq!(invocations.len(), 3);
    assert_eq!(invocations[2][3], "zoom_absolute=3");

    manager
        .ptz_move(&camera, 0.0, 0.0, 0.0)
        .await
        .expect("zero move no-op");
    manager.ptz_stop(&camera).await.expect("v4l2 stop no-op");
    manager
        .ptz_move(&camera, 1.0, 0.0, 0.0)
        .await
        .expect("clamped move no-op");
    assert_eq!(read_invocations(&log).len(), 3);
    assert!(matches!(
        manager.ptz_move(&camera, f64::NAN, 0.0, 0.0).await,
        Err(CaptureError::InvalidArgument(_))
    ));
    assert!(matches!(
        manager.ptz_move(&camera, 0.0, -1.5, 0.0).await,
        Err(CaptureError::InvalidArgument(_))
    ));
    assert_eq!(read_invocations(&log).len(), 3);
    assert!(
        !Path::new(&marker).exists(),
        "device string was shell-evaluated"
    );

    manager.stop_all().await;
    drop(dir);
}

#[cfg(unix)]
#[tokio::test]
async fn v4l2_auto_detects_handles_unavailable_and_failures() {
    let controls = "pan_absolute 0x009a0908 (int)    : min=-100 max=100 step=1 default=0 value=0";
    let (dir, script, log) = write_fake_v4l2(controls, false);
    let manager = CaptureManager::new(capture_config(script)).expect("manager");
    let camera = CameraConfig {
        id: 31,
        device: "/dev/video1".to_owned(),
        ..CameraConfig::default()
    };
    let capability = manager
        .ptz_move(&camera, 0.5, 0.0, 0.0)
        .await
        .expect("move auto-detects");
    assert!(capability.available);
    let invocations = read_invocations(&log);
    assert_eq!(invocations.len(), 2);
    assert_eq!(invocations[0][2], "--list-ctrls");
    assert_eq!(invocations[1][3], "pan_absolute=8");

    let (empty_dir, empty_script, _empty_log) = write_fake_v4l2("", false);
    let empty_manager = CaptureManager::new(capture_config(empty_script)).expect("manager");
    let empty_camera = CameraConfig {
        id: 32,
        device: "/dev/video2".to_owned(),
        ..CameraConfig::default()
    };
    let unavailable = empty_manager.ptz_detect(&empty_camera).await;
    assert!(unavailable.detected);
    assert!(!unavailable.available);
    assert!(unavailable.protocol.is_none());
    assert!(unavailable.reason.is_some());
    assert!(matches!(
        empty_manager.ptz_move(&empty_camera, 0.5, 0.0, 0.0).await,
        Err(CaptureError::PtzUnavailable(_))
    ));

    let (fail_dir, fail_script, fail_log) = write_fake_v4l2(controls, true);
    let fail_manager = CaptureManager::new(capture_config(fail_script)).expect("manager");
    let fail_camera = CameraConfig {
        id: 33,
        device: "/dev/video3".to_owned(),
        ..CameraConfig::default()
    };
    assert!(fail_manager.ptz_detect(&fail_camera).await.available);
    let error = fail_manager
        .ptz_move(&fail_camera, 0.5, 0.0, 0.0)
        .await
        .expect_err("set-ctrl failure must propagate");
    assert!(
        matches!(error, CaptureError::PtzFailed(_)),
        "unexpected: {error}"
    );
    assert!(error.to_string().contains("device busy"));
    assert_eq!(read_invocations(&fail_log).len(), 2);

    let missing_manager =
        CaptureManager::new(capture_config(PathBuf::from("/nonexistent/v4l2-ctl")))
            .expect("manager");
    let missing_camera = CameraConfig {
        id: 34,
        device: "/dev/video9".to_owned(),
        ..CameraConfig::default()
    };
    let missing = missing_manager.ptz_detect(&missing_camera).await;
    assert!(missing.detected);
    assert!(!missing.available);
    assert!(missing.reason.is_some());

    let mut disabled = camera.clone();
    disabled.enabled = false;
    let disabled_capability = manager.ptz_detect(&disabled).await;
    assert_eq!(
        disabled_capability.reason.as_deref(),
        Some("Kamera deaktiviert")
    );
    let mut ptz_disabled = camera;
    ptz_disabled.ptz.enabled = false;
    let ptz_disabled_capability = manager.ptz_detect(&ptz_disabled).await;
    assert_eq!(
        ptz_disabled_capability.reason.as_deref(),
        Some("PTZ deaktiviert")
    );

    manager.stop_all().await;
    empty_manager.stop_all().await;
    fail_manager.stop_all().await;
    missing_manager.stop_all().await;
    drop(dir);
    drop(empty_dir);
    drop(fail_dir);
}
