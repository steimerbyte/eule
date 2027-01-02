#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

mod common;

use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, LazyLock, Mutex, Once};
use std::time::Duration;

use axum::http::{Method, StatusCode, Uri};
use common::{ADMIN_PASSWORD, GUEST_PASSWORD, TestApp};
use futures_util::{SinkExt, StreamExt};
use hub_core::{CameraConfig, VoiceOutput};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const FAKE_PACTL: &str = r#"#!/bin/sh
case "$*" in
  "info") printf 'Server Name: test\nDefault Sink: test_sink\n' ;;
  "list short sinks") printf '0\ttest_sink\tPipeWire\ts16le\tRUNNING\n' ;;
  *) exit 1 ;;
esac
"#;

const FAKE_FFMPEG: &str = r#"#!/bin/sh
dir=$(dirname "$0")
printf '%s\n' "$@" > "$dir/ffmpeg-argv.txt"
cat > "$dir/ffmpeg-input.pcm"
exit 0
"#;

const EXIT_FFMPEG: &str = "#!/bin/sh\nexit 0\n";

type ClientSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

struct WsServer {
    addr: SocketAddr,
    task: JoinHandle<()>,
}

impl WsServer {
    async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

async fn spawn_ws_server(app: &TestApp) -> WsServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app.router.clone();
    let task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    WsServer { addr, task }
}

async fn connect_raw(
    addr: SocketAddr,
    path: &str,
    cookie: Option<&str>,
    origin: Option<&str>,
    host: Option<&str>,
    extra: &[(&str, &str)],
) -> Result<ClientSocket, WsError> {
    let uri: Uri = format!("ws://{addr}{path}").parse().unwrap();
    let mut request = uri.into_client_request().unwrap();
    let headers = request.headers_mut();
    if let Some(cookie) = cookie {
        headers.insert("cookie", cookie.parse().unwrap());
    }
    if let Some(origin) = origin {
        headers.insert("origin", origin.parse().unwrap());
    }
    if let Some(host) = host {
        headers.insert("host", host.parse().unwrap());
    }
    for (name, value) in extra {
        headers.insert(
            axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            value.parse().unwrap(),
        );
    }
    let (socket, _) = connect_async(request).await?;
    Ok(socket)
}

async fn connect_admin(app: &TestApp, server: &WsServer) -> ClientSocket {
    let origin = format!("http://{}", server.addr);
    connect_raw(
        server.addr,
        "/api/v1/cameras/1/voice/stream",
        app.cookie.as_deref(),
        Some(&origin),
        None,
        &[],
    )
    .await
    .unwrap()
}

fn expect_rejection(result: Result<ClientSocket, WsError>) -> (StatusCode, String) {
    match result {
        Err(WsError::Http(response)) => {
            let status = response.status();
            let body = response
                .body()
                .as_ref()
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                .unwrap_or_default();
            (status, body)
        }
        Err(other) => panic!("unexpected ws error: {other}"),
        Ok(_) => panic!("expected websocket rejection"),
    }
}

async fn recv_within(socket: &mut ClientSocket, duration: Duration) -> Message {
    tokio::time::timeout(duration, socket.next())
        .await
        .expect("ws recv timed out")
        .expect("ws stream ended")
        .expect("ws recv error")
}

async fn recv_message(socket: &mut ClientSocket) -> Message {
    recv_within(socket, Duration::from_secs(6)).await
}

async fn recv_text_json(socket: &mut ClientSocket) -> Value {
    let message = recv_message(socket).await;
    let Message::Text(text) = message else {
        panic!("expected text frame, got {message:?}");
    };
    serde_json::from_str(text.as_str()).unwrap()
}

async fn next_close_code(socket: &mut ClientSocket) -> u16 {
    loop {
        match recv_message(socket).await {
            Message::Close(Some(frame)) => return u16::from(frame.code),
            Message::Close(None) => panic!("close frame without code"),
            _ => {}
        }
    }
}

async fn expect_error_close(socket: &mut ClientSocket) -> (String, String, u16) {
    let value = recv_text_json(socket).await;
    assert_eq!(value["type"], "error", "unexpected frame {value}");
    let code = value["code"].as_str().unwrap_or_default().to_owned();
    let message = value["message"].as_str().unwrap_or_default().to_owned();
    let close = next_close_code(socket).await;
    (code, message, close)
}

async fn expect_stopped_and_close(socket: &mut ClientSocket) {
    let value = recv_text_json(socket).await;
    assert_eq!(
        value,
        json!({"type": "stopped"}),
        "unexpected frame {value}"
    );
    assert_eq!(next_close_code(socket).await, 1000);
}

async fn send_text(socket: &mut ClientSocket, value: &Value) {
    socket.send(Message::text(value.to_string())).await.unwrap();
}

async fn send_start(socket: &mut ClientSocket, csrf: Option<&str>, output: &str) {
    let mut frame = json!({"type": "start", "output": output});
    if let Some(csrf) = csrf {
        frame["csrf_token"] = json!(csrf);
    }
    send_text(socket, &frame).await;
}

async fn start_and_ready(app: &TestApp, server: &WsServer) -> ClientSocket {
    let mut socket = connect_admin(app, server).await;
    send_start(&mut socket, Some(&app.csrf_token()), "system").await;
    let ready = recv_text_json(&mut socket).await;
    assert_eq!(ready["type"], "ready", "unexpected frame {ready}");
    socket
}

async fn enable_guest_and_login(app: &mut TestApp) {
    let enable = json!({
        "auth_enabled": true,
        "guest_enabled": true,
        "guest_username": "guest",
        "guest_password": GUEST_PASSWORD,
    });
    let resp = app
        .admin_json(Method::PUT, "/api/v1/auth/settings", &enable)
        .await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    app.set_cookie(None, None);
    app.login_as("guest", GUEST_PASSWORD).await;
}

async fn login_admin(app: &mut TestApp) {
    app.set_cookie(None, None);
    app.login_as("admin", ADMIN_PASSWORD).await;
}

#[tokio::test]
async fn camera_voice_config_guest_redaction_validation_and_detect() {
    let mut app = TestApp::new_with_voice(Some(FAKE_PACTL), Some(FAKE_FFMPEG)).await;
    app.setup_admin().await;

    // Default config omits `voice` on serialization and parses back as system.
    let default_config = CameraConfig::default();
    assert_eq!(default_config.voice.output, VoiceOutput::System);
    let default_value = serde_json::to_value(&default_config).unwrap();
    assert!(default_value.get("voice").is_none(), "{default_value}");
    let parsed: CameraConfig = serde_json::from_value(default_value).unwrap();
    assert_eq!(parsed.voice.output, VoiceOutput::System);
    let camera_with_system = CameraConfig {
        voice: hub_core::VoiceSettings {
            output: VoiceOutput::System,
        },
        ..CameraConfig::default()
    };
    assert!(
        serde_json::to_value(&camera_with_system)
            .unwrap()
            .get("voice")
            .is_none()
    );

    // Detection accepts an empty body without content type.
    let cookie = app.cookie.clone().unwrap();
    let csrf = app.csrf.clone().unwrap();
    let detect = app
        .raw(
            Method::POST,
            "/api/v1/cameras/1/voice/detect",
            None,
            None,
            &[("cookie", cookie.as_str()), ("x-csrf-token", csrf.as_str())],
        )
        .await;
    assert_eq!(detect.status, StatusCode::OK, "{}", detect.text());
    let body = detect.json();
    assert_eq!(body["ok"], true);
    assert_eq!(body["voice"]["active"], false);
    assert!(body["voice"]["active_output"].is_null());
    assert_eq!(body["voice"]["system_speaker"]["available"], true);
    assert_eq!(body["voice"]["system_speaker"]["protocol"], "system");
    assert_eq!(body["voice"]["system_speaker"]["detected"], true);
    assert!(body["voice"]["system_speaker"]["detected_at"].is_string());
    assert_eq!(body["voice"]["camera_speaker"]["available"], false);

    // CSRF, auth, admin role and unknown camera checks for detect.
    let no_csrf = app
        .raw(
            Method::POST,
            "/api/v1/cameras/1/voice/detect",
            None,
            None,
            &[("cookie", cookie.as_str())],
        )
        .await;
    assert_eq!(no_csrf.status, StatusCode::FORBIDDEN);
    let anonymous = app
        .raw(
            Method::POST,
            "/api/v1/cameras/1/voice/detect",
            None,
            None,
            &[],
        )
        .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    let missing = app
        .raw(
            Method::POST,
            "/api/v1/cameras/999/voice/detect",
            None,
            None,
            &[("cookie", cookie.as_str()), ("x-csrf-token", csrf.as_str())],
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);

    // Admin list/get/state expose voice config and cached state.
    let list = app.admin_get("/api/v1/cameras").await;
    assert_eq!(list.status, StatusCode::OK);
    let cameras = list.json()["cameras"].as_array().unwrap().clone();
    assert_eq!(cameras[0]["voice"]["output"], "system");
    assert_eq!(
        cameras[0]["state"]["voice"]["system_speaker"]["available"],
        true
    );
    let get = app.admin_get("/api/v1/cameras/1").await;
    assert_eq!(get.json()["voice"]["output"], "system");
    assert_eq!(
        get.json()["state"]["voice"]["system_speaker"]["protocol"],
        "system"
    );
    let state = app.admin_get("/api/v1/cameras/1/state").await;
    assert_eq!(state.json()["voice"]["system_speaker"]["available"], true);

    // API keys are allowed for detect.
    let key_resp = app
        .admin_json(Method::POST, "/api/v1/apikeys", &json!({"name": "voice"}))
        .await;
    assert_eq!(key_resp.status, StatusCode::CREATED);
    let key = key_resp.json()["key"].as_str().unwrap().to_owned();
    let key_detect = app
        .raw(
            Method::POST,
            "/api/v1/cameras/1/voice/detect",
            None,
            None,
            &[("x-api-key", key.as_str())],
        )
        .await;
    assert_eq!(key_detect.status, StatusCode::OK, "{}", key_detect.text());

    // Camera voice settings validation: camera output and unknown fields rejected.
    let camera_rejected = app
        .admin_json(
            Method::PUT,
            "/api/v1/cameras/1",
            &json!({"name": "Kamera", "voice": {"output": "camera"}}),
        )
        .await;
    assert_eq!(camera_rejected.status, StatusCode::BAD_REQUEST);
    let unknown_rejected = app
        .admin_json(
            Method::PUT,
            "/api/v1/cameras/1",
            &json!({"name": "Kamera", "voice": {"output": "system", "extra": 1}}),
        )
        .await;
    assert_eq!(unknown_rejected.status, StatusCode::BAD_REQUEST);
    let created_bad = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras",
            &json!({"name": "BadVoice", "voice": {"output": "camera"}}),
        )
        .await;
    assert_eq!(created_bad.status, StatusCode::BAD_REQUEST);
    let updated = app
        .admin_json(
            Method::PUT,
            "/api/v1/cameras/1",
            &json!({"name": "Kamera", "voice": {"output": "system"}}),
        )
        .await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.text());
    assert_eq!(updated.json()["voice"]["output"], "system");
    let default_updated = app
        .admin_json(Method::PUT, "/api/v1/cameras/1", &json!({"name": "Kamera"}))
        .await;
    assert_eq!(
        default_updated.status,
        StatusCode::OK,
        "{}",
        default_updated.text()
    );
    assert_eq!(default_updated.json()["voice"]["output"], "system");

    // Guests see neither voice config nor voice runtime state.
    enable_guest_and_login(&mut app).await;
    let guest_list = app.admin_get("/api/v1/cameras").await;
    assert_eq!(guest_list.status, StatusCode::OK);
    let guest_cameras = guest_list.json()["cameras"].as_array().unwrap().clone();
    assert_eq!(guest_cameras.len(), 1);
    assert!(
        guest_cameras[0].get("voice").is_none(),
        "{}",
        guest_list.text()
    );
    assert!(guest_cameras[0]["state"].get("voice").is_none());
    let guest_get = app.admin_get("/api/v1/cameras/1").await;
    assert_eq!(guest_get.status, StatusCode::OK);
    assert!(
        guest_get.json().get("voice").is_none(),
        "{}",
        guest_get.text()
    );
    assert!(guest_get.json()["state"].get("voice").is_none());
    let guest_state = app.admin_get("/api/v1/cameras/1/state").await;
    assert_eq!(guest_state.status, StatusCode::OK);
    assert!(
        guest_state.json().get("voice").is_none(),
        "{}",
        guest_state.text()
    );
    let guest_detect = app
        .admin_json(Method::POST, "/api/v1/cameras/1/voice/detect", &json!({}))
        .await;
    assert_eq!(guest_detect.status, StatusCode::FORBIDDEN);
    app.shutdown().await;
}

#[tokio::test]
async fn detect_without_system_speaker_reports_unavailable() {
    let mut app = TestApp::new_with_voice(None, None).await;
    app.setup_admin().await;
    let detect = app
        .admin_json(Method::POST, "/api/v1/cameras/1/voice/detect", &json!({}))
        .await;
    assert_eq!(detect.status, StatusCode::OK, "{}", detect.text());
    let voice = &detect.json()["voice"];
    assert_eq!(voice["system_speaker"]["available"], false);
    assert_eq!(voice["system_speaker"]["detected"], true);
    assert!(voice["system_speaker"]["reason"].as_str().is_some());
    assert!(voice["system_speaker"]["protocol"].is_null());
    app.shutdown().await;
}

#[tokio::test]
async fn voice_stream_pre_upgrade_auth_origin_and_camera_checks() {
    let mut app = TestApp::new_with_voice(Some(FAKE_PACTL), Some(FAKE_FFMPEG)).await;
    app.setup_admin().await;
    let server = spawn_ws_server(&app).await;
    let path = "/api/v1/cameras/1/voice/stream";
    let origin = format!("http://{}", server.addr);

    // Unauthenticated -> 401.
    let (status, _) =
        expect_rejection(connect_raw(server.addr, path, None, Some(&origin), None, &[]).await);
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Guest -> 403.
    enable_guest_and_login(&mut app).await;
    let (status, _) = expect_rejection(
        connect_raw(
            server.addr,
            path,
            app.cookie.as_deref(),
            Some(&origin),
            None,
            &[],
        )
        .await,
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    login_admin(&mut app).await;

    // API key -> 403 with explicit browser-session message.
    let key_resp = app
        .admin_json(Method::POST, "/api/v1/apikeys", &json!({"name": "ws"}))
        .await;
    let key = key_resp.json()["key"].as_str().unwrap().to_owned();
    let (status, body) = expect_rejection(
        connect_raw(
            server.addr,
            path,
            None,
            Some(&origin),
            None,
            &[("x-api-key", &key)],
        )
        .await,
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("voice requires browser session"), "{body}");

    let cookie = app.cookie.clone().unwrap();
    // Missing Origin -> 403.
    let (status, _) =
        expect_rejection(connect_raw(server.addr, path, Some(&cookie), None, None, &[]).await);
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Origin: null -> 403.
    let (status, _) = expect_rejection(
        connect_raw(server.addr, path, Some(&cookie), Some("null"), None, &[]).await,
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Foreign Origin -> 403.
    let (status, _) = expect_rejection(
        connect_raw(
            server.addr,
            path,
            Some(&cookie),
            Some("http://evil.example"),
            None,
            &[],
        )
        .await,
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Port mismatch between Origin and Host -> 403.
    let (status, _) = expect_rejection(
        connect_raw(
            server.addr,
            path,
            Some(&cookie),
            Some("http://example.test:8080"),
            Some("example.test:8081"),
            &[],
        )
        .await,
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Sec-Fetch-Site: cross-site -> 403 even with matching Origin.
    let (status, _) = expect_rejection(
        connect_raw(
            server.addr,
            path,
            Some(&cookie),
            Some(&origin),
            None,
            &[("sec-fetch-site", "cross-site")],
        )
        .await,
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Unknown camera -> 404.
    let (status, _) = expect_rejection(
        connect_raw(
            server.addr,
            "/api/v1/cameras/999/voice/stream",
            Some(&cookie),
            Some(&origin),
            None,
            &[],
        )
        .await,
    );
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Same-origin admin upgrades.
    let socket = connect_admin(&app, &server).await;
    drop(socket);
    server.stop().await;
    app.shutdown().await;
}

#[tokio::test]
async fn voice_stream_tls_mode_requires_https_origin() {
    let mut app = TestApp::new_with_tls_enabled(true).await;
    app.setup_admin().await;
    let server = spawn_ws_server(&app).await;
    let path = "/api/v1/cameras/1/voice/stream";
    let cookie = app.cookie.clone().unwrap();

    // Plain-http Origin is rejected while TLS mode is enabled.
    let http_origin = format!("http://{}", server.addr);
    let (status, _) = expect_rejection(
        connect_raw(
            server.addr,
            path,
            Some(&cookie),
            Some(&http_origin),
            None,
            &[],
        )
        .await,
    );
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Matching https Origin is accepted.
    let https_origin = format!("https://{}", server.addr);
    let socket = connect_raw(
        server.addr,
        path,
        Some(&cookie),
        Some(&https_origin),
        None,
        &[],
    )
    .await
    .unwrap();
    drop(socket);
    server.stop().await;
    app.shutdown().await;
}

#[tokio::test]
async fn voice_stream_rejects_bad_start_frames_and_unsupported_output() {
    let mut app = TestApp::new_with_voice(Some(FAKE_PACTL), Some(FAKE_FFMPEG)).await;
    app.setup_admin().await;
    let server = spawn_ws_server(&app).await;
    let csrf = app.csrf_token();

    // Missing CSRF token -> forbidden/4403.
    let mut socket = connect_admin(&app, &server).await;
    send_start(&mut socket, None, "system").await;
    let (code, _, close) = expect_error_close(&mut socket).await;
    assert_eq!((code.as_str(), close), ("forbidden", 4403));
    drop(socket);

    // Wrong CSRF token -> forbidden/4403.
    let mut socket = connect_admin(&app, &server).await;
    send_start(&mut socket, Some("wrong-token"), "system").await;
    let (code, _, close) = expect_error_close(&mut socket).await;
    assert_eq!((code.as_str(), close), ("forbidden", 4403));
    drop(socket);

    // Invalid JSON -> bad_request/4400.
    let mut socket = connect_admin(&app, &server).await;
    socket.send(Message::text("not json")).await.unwrap();
    let (code, _, close) = expect_error_close(&mut socket).await;
    assert_eq!((code.as_str(), close), ("bad_request", 4400));
    drop(socket);

    // Unknown field -> bad_request/4400.
    let mut socket = connect_admin(&app, &server).await;
    send_text(
        &mut socket,
        &json!({"type": "start", "output": "system", "csrf_token": csrf, "extra": true}),
    )
    .await;
    let (code, _, close) = expect_error_close(&mut socket).await;
    assert_eq!((code.as_str(), close), ("bad_request", 4400));
    drop(socket);

    // Bad output -> bad_request/4400.
    let mut socket = connect_admin(&app, &server).await;
    send_start(&mut socket, Some(&csrf), "monitor").await;
    let (code, _, close) = expect_error_close(&mut socket).await;
    assert_eq!((code.as_str(), close), ("bad_request", 4400));
    drop(socket);

    // Wrong type -> bad_request/4400.
    let mut socket = connect_admin(&app, &server).await;
    send_text(
        &mut socket,
        &json!({"type": "begin", "output": "system", "csrf_token": csrf}),
    )
    .await;
    let (code, _, close) = expect_error_close(&mut socket).await;
    assert_eq!((code.as_str(), close), ("bad_request", 4400));
    drop(socket);

    // Binary first frame -> bad_request/4400.
    let mut socket = connect_admin(&app, &server).await;
    socket.send(Message::binary(vec![0u8; 8])).await.unwrap();
    let (code, _, close) = expect_error_close(&mut socket).await;
    assert_eq!((code.as_str(), close), ("bad_request", 4400));
    drop(socket);

    // Camera output is detection-only in v1 -> unsupported/4415.
    let mut socket = connect_admin(&app, &server).await;
    send_start(&mut socket, Some(&csrf), "camera").await;
    let (code, message, close) = expect_error_close(&mut socket).await;
    assert_eq!((code.as_str(), close), ("unsupported", 4415));
    assert!(!message.is_empty());
    drop(socket);

    server.stop().await;
    app.shutdown().await;
}

#[tokio::test]
async fn voice_stream_talker_roundtrip_stop_busy_and_limits() {
    let mut app = TestApp::new_with_voice(Some(FAKE_PACTL), Some(FAKE_FFMPEG)).await;
    app.setup_admin().await;
    let server = spawn_ws_server(&app).await;
    let csrf = app.csrf_token();

    // Normal session: ready, PCM frames, stop, stopped, close 1000.
    let mut socket = connect_admin(&app, &server).await;
    send_start(&mut socket, Some(&csrf), "system").await;
    let ready = recv_text_json(&mut socket).await;
    assert_eq!(ready["type"], "ready");
    assert_eq!(ready["output"], "system");
    assert_eq!(ready["max_seconds"], 60);
    assert_eq!(ready["format"], "pcm_s16le");
    assert_eq!(ready["sample_rate"], 16000);
    assert_eq!(ready["channels"], 1);
    let first_frame = vec![0x11u8; 1024];
    let second_frame = vec![0x22u8; 1024];
    socket
        .send(Message::binary(first_frame.clone()))
        .await
        .unwrap();
    socket
        .send(Message::binary(second_frame.clone()))
        .await
        .unwrap();
    send_text(&mut socket, &json!({"type": "stop"})).await;
    expect_stopped_and_close(&mut socket).await;
    drop(socket);

    let mut expected_audio = first_frame;
    expected_audio.extend_from_slice(&second_frame);
    let recorded =
        std::fs::read(app.dir.path().join("ffmpeg-input.pcm")).expect("fake ffmpeg recorded PCM");
    assert_eq!(recorded, expected_audio);
    let argv = std::fs::read_to_string(app.dir.path().join("ffmpeg-argv.txt"))
        .expect("fake ffmpeg recorded argv");
    for expected in [
        "-f",
        "pulse",
        "-device",
        "test_sink",
        "Eule Kamera",
        "Kamera",
    ] {
        assert!(argv.contains(expected), "argv missing {expected}: {argv}");
    }

    // Second concurrent talker -> busy/4409; first stays usable.
    let mut first = start_and_ready(&app, &server).await;
    let mut second = connect_admin(&app, &server).await;
    send_start(&mut second, Some(&csrf), "system").await;
    let (code, _, close) = expect_error_close(&mut second).await;
    assert_eq!((code.as_str(), close), ("busy", 4409));
    drop(second);
    send_text(&mut first, &json!({"type": "stop"})).await;
    expect_stopped_and_close(&mut first).await;
    drop(first);

    // Oversized binary message -> close 1009.
    let mut socket = start_and_ready(&app, &server).await;
    socket.send(Message::binary(vec![0u8; 8193])).await.unwrap();
    let (code, _, close) = expect_error_close(&mut socket).await;
    assert_eq!(code, "bad_request");
    assert_eq!(close, 1009);
    drop(socket);

    // Unexpected text after ready -> bad_request/4400.
    let mut socket = start_and_ready(&app, &server).await;
    send_text(&mut socket, &json!({"type": "hello"})).await;
    let (code, _, close) = expect_error_close(&mut socket).await;
    assert_eq!((code.as_str(), close), ("bad_request", 4400));
    drop(socket);

    // Oversized text after ready -> bad_request/1009.
    let mut socket = start_and_ready(&app, &server).await;
    let oversized = format!("{{\"type\":\"stop\",\"pad\":\"{}\"}}", "x".repeat(3000));
    socket.send(Message::text(oversized)).await.unwrap();
    let (code, _, close) = expect_error_close(&mut socket).await;
    assert_eq!((code.as_str(), close), ("bad_request", 1009));
    drop(socket);

    // Total audio budget (4 MiB) exceeded -> bad_request/1009.
    let mut socket = start_and_ready(&app, &server).await;
    let frame = vec![0u8; 8192];
    for _ in 0..512 {
        socket.send(Message::binary(frame.clone())).await.unwrap();
    }
    socket.send(Message::binary(vec![0u8; 1])).await.unwrap();
    let (code, _, close) = expect_error_close(&mut socket).await;
    assert_eq!((code.as_str(), close), ("bad_request", 1009));
    drop(socket);

    server.stop().await;
    app.shutdown().await;
}

#[tokio::test]
async fn voice_stream_no_system_speaker_is_unavailable() {
    let mut app = TestApp::new_with_voice(None, Some(FAKE_FFMPEG)).await;
    app.setup_admin().await;
    let server = spawn_ws_server(&app).await;
    let mut socket = connect_admin(&app, &server).await;
    send_start(&mut socket, Some(&app.csrf_token()), "system").await;
    let (code, message, close) = expect_error_close(&mut socket).await;
    assert_eq!((code.as_str(), close), ("unavailable", 4503));
    assert!(!message.is_empty());
    assert!(!message.contains("://"));
    drop(socket);
    server.stop().await;
    app.shutdown().await;
}

#[tokio::test]
async fn voice_stream_player_write_failure_closes_1011() {
    let mut app = TestApp::new_with_voice(Some(FAKE_PACTL), Some(EXIT_FFMPEG)).await;
    app.setup_admin().await;
    let server = spawn_ws_server(&app).await;
    let mut socket = start_and_ready(&app, &server).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    socket.send(Message::binary(vec![0u8; 64])).await.unwrap();
    let (code, _, close) = expect_error_close(&mut socket).await;
    assert_eq!((code.as_str(), close), ("player_error", 1011));
    drop(socket);
    server.stop().await;
    app.shutdown().await;
}

#[tokio::test]
async fn voice_stream_auth_off_skips_csrf() {
    let mut app = TestApp::new_with_voice(Some(FAKE_PACTL), Some(FAKE_FFMPEG)).await;
    app.setup_admin().await;
    let disable = json!({
        "auth_enabled": false,
        "guest_enabled": false,
        "guest_username": "guest",
        "current_password": ADMIN_PASSWORD,
    });
    let resp = app
        .admin_json(Method::PUT, "/api/v1/auth/settings", &disable)
        .await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    app.set_cookie(None, None);
    let server = spawn_ws_server(&app).await;
    let origin = format!("http://{}", server.addr);
    let mut socket = connect_raw(
        server.addr,
        "/api/v1/cameras/1/voice/stream",
        None,
        Some(&origin),
        None,
        &[],
    )
    .await
    .unwrap();
    send_start(&mut socket, None, "system").await;
    let ready = recv_text_json(&mut socket).await;
    assert_eq!(ready["type"], "ready");
    send_text(&mut socket, &json!({"type": "stop"})).await;
    expect_stopped_and_close(&mut socket).await;
    drop(socket);
    server.stop().await;
    app.shutdown().await;
}

#[tokio::test]
async fn voice_stream_pending_session_cap_is_four() {
    let mut app = TestApp::new_with_voice(Some(FAKE_PACTL), Some(FAKE_FFMPEG)).await;
    app.setup_admin().await;
    let server = spawn_ws_server(&app).await;
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(connect_admin(&app, &server).await);
    }
    let (status, _) = expect_rejection(
        connect_raw(
            server.addr,
            "/api/v1/cameras/1/voice/stream",
            app.cookie.as_deref(),
            Some(&format!("http://{}", server.addr)),
            None,
            &[],
        )
        .await,
    );
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    drop(held);
    server.stop().await;
    app.shutdown().await;
}

#[tokio::test]
async fn voice_stream_idle_timeout_and_session_revocation() {
    let mut app = TestApp::new_with_voice(Some(FAKE_PACTL), Some(FAKE_FFMPEG)).await;
    app.setup_admin().await;
    let server = spawn_ws_server(&app).await;

    // No binary frame within 5 s -> timeout/4408.
    let mut socket = start_and_ready(&app, &server).await;
    let value = recv_within(&mut socket, Duration::from_secs(8)).await;
    let Message::Text(text) = value else {
        panic!("expected timeout text frame");
    };
    let error: Value = serde_json::from_str(text.as_str()).unwrap();
    assert_eq!(error["type"], "error");
    assert_eq!(error["code"], "timeout");
    assert_eq!(next_close_code(&mut socket).await, 4408);
    drop(socket);

    // Session logout while active -> unauthorized/4401 on revalidation.
    let mut socket = start_and_ready(&app, &server).await;
    socket.send(Message::binary(vec![1u8; 320])).await.unwrap();
    let cookie = app.cookie.clone().unwrap();
    let csrf = app.csrf.clone().unwrap();
    let logout = app
        .raw(
            Method::POST,
            "/api/v1/auth/logout",
            None,
            None,
            &[("cookie", cookie.as_str()), ("x-csrf-token", csrf.as_str())],
        )
        .await;
    assert_eq!(logout.status, StatusCode::OK, "{}", logout.text());
    let error = recv_text_json(&mut socket).await;
    assert_eq!(error["type"], "error");
    assert_eq!(error["code"], "unauthorized");
    assert_eq!(next_close_code(&mut socket).await, 4401);
    drop(socket);

    server.stop().await;
    app.shutdown().await;
}

#[tokio::test]
async fn security_headers_voice_and_tls_cookie_behavior() {
    let mut plain = TestApp::new().await;
    let health = plain.get_anon("/api/v1/health").await;
    assert_eq!(
        health.header("permissions-policy").as_deref(),
        Some("camera=(), microphone=(self), geolocation=()")
    );
    let csp = health.header("content-security-policy").unwrap_or_default();
    assert!(csp.contains("connect-src 'self' ws: wss:"), "{csp}");
    assert!(csp.contains("script-src 'self'"), "{csp}");
    assert!(health.header("strict-transport-security").is_none());
    let setup_body = json!({
        "token": plain.setup_token.clone(),
        "username": "admin",
        "password": ADMIN_PASSWORD,
    });
    let setup = plain
        .json_raw(Method::POST, "/api/v1/setup", &setup_body, &[])
        .await;
    assert_eq!(setup.status, StatusCode::OK);
    let cookie_header = setup.header("set-cookie").unwrap_or_default();
    assert!(!cookie_header.contains("; Secure"), "{cookie_header}");
    plain.capture_session(&setup);
    let logout = plain
        .raw(
            Method::POST,
            "/api/v1/auth/logout",
            None,
            None,
            &[
                ("cookie", plain.cookie.clone().unwrap().as_str()),
                ("x-csrf-token", plain.csrf.clone().unwrap().as_str()),
            ],
        )
        .await;
    assert_eq!(logout.status, StatusCode::OK);
    assert!(
        !logout
            .header("set-cookie")
            .unwrap_or_default()
            .contains("; Secure")
    );
    plain.shutdown().await;

    let mut tls = TestApp::new_with_tls_enabled(true).await;
    let health = tls.get_anon("/api/v1/health").await;
    assert_eq!(
        health.header("strict-transport-security").as_deref(),
        Some("max-age=31536000")
    );
    let missing = tls.get_anon("/missing.js").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_eq!(
        missing.header("strict-transport-security").as_deref(),
        Some("max-age=31536000")
    );
    let setup_body = json!({
        "token": tls.setup_token.clone(),
        "username": "admin",
        "password": ADMIN_PASSWORD,
    });
    let setup = tls
        .json_raw(Method::POST, "/api/v1/setup", &setup_body, &[])
        .await;
    assert_eq!(setup.status, StatusCode::OK);
    let cookie_header = setup.header("set-cookie").unwrap_or_default();
    assert!(cookie_header.contains("; Secure"), "{cookie_header}");
    tls.capture_session(&setup);
    let logout = tls
        .raw(
            Method::POST,
            "/api/v1/auth/logout",
            None,
            None,
            &[
                ("cookie", tls.cookie.clone().unwrap().as_str()),
                ("x-csrf-token", tls.csrf.clone().unwrap().as_str()),
            ],
        )
        .await;
    assert_eq!(logout.status, StatusCode::OK);
    assert!(
        logout
            .header("set-cookie")
            .unwrap_or_default()
            .contains("; Secure")
    );
    tls.shutdown().await;
}

#[tokio::test]
async fn openapi_includes_voice_paths_and_schemas() {
    let app = TestApp::new().await;
    let resp = app.get_anon("/api/v1/openapi.json").await;
    assert_eq!(resp.status, StatusCode::OK);
    let doc = resp.json();
    let paths = doc["paths"].as_object().unwrap();
    assert!(paths.contains_key("/api/v1/cameras/{id}/voice/detect"));
    assert!(paths.contains_key("/api/v1/cameras/{id}/voice/stream"));
    let schemas = doc["components"]["schemas"].as_object().unwrap();
    for name in [
        "VoiceSettings",
        "VoiceSettingsPublic",
        "VoiceCapability",
        "VoiceState",
        "VoiceProtocol",
        "VoiceOutput",
    ] {
        assert!(schemas.contains_key(name), "missing schema {name}");
    }
    assert!(schemas["CameraConfig"]["properties"].get("voice").is_some());
    assert!(schemas["CameraPublic"]["properties"].get("voice").is_some());
    assert!(schemas["CameraState"]["properties"].get("voice").is_some());
    app.shutdown().await;
}

#[derive(Clone)]
struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogWriter {
    type Writer = LogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

static LOG_BUFFER: LazyLock<Arc<Mutex<Vec<u8>>>> =
    LazyLock::new(|| Arc::new(Mutex::new(Vec::new())));
static LOG_INSTALL: Once = Once::new();

fn install_log_capture() -> Arc<Mutex<Vec<u8>>> {
    let buffer = LOG_BUFFER.clone();
    LOG_INSTALL.call_once(|| {
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(LogWriter(buffer.clone()))
            .finish();
        let _ = tracing::subscriber::set_global_default(subscriber);
    });
    buffer
}

#[tokio::test]
async fn voice_logs_are_metadata_only_without_secrets_or_audio() {
    let logs = install_log_capture();
    let mut app = TestApp::new_with_voice(Some(FAKE_PACTL), Some(FAKE_FFMPEG)).await;
    app.setup_admin().await;
    let server = spawn_ws_server(&app).await;
    let csrf = app.csrf_token();
    let cookie = app.cookie.clone().unwrap();
    let cookie_token = cookie
        .strip_prefix("hub_session=")
        .unwrap_or(&cookie)
        .to_owned();
    let audio_payload = b"SECRET-AUDIO-PAYLOAD-0123456789";

    let mut socket = connect_admin(&app, &server).await;
    send_start(&mut socket, Some(&csrf), "system").await;
    let ready = recv_text_json(&mut socket).await;
    assert_eq!(ready["type"], "ready");
    socket
        .send(Message::binary(audio_payload.to_vec()))
        .await
        .unwrap();
    send_text(&mut socket, &json!({"type": "stop"})).await;
    expect_stopped_and_close(&mut socket).await;
    drop(socket);
    server.stop().await;
    app.shutdown().await;

    // Give the tracing writer a moment to receive the final events.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let captured = String::from_utf8_lossy(&logs.lock().unwrap()).into_owned();
    assert!(captured.contains("voice session started"), "{captured}");
    assert!(captured.contains("voice session stopped"), "{captured}");
    assert!(captured.contains("camera_id=1"), "{captured}");
    assert!(captured.contains("username=admin"), "{captured}");
    let expected_bytes = format!("bytes_in={}", audio_payload.len());
    assert!(captured.contains(&expected_bytes), "{captured}");
    assert!(!captured.contains("SECRET-AUDIO-PAYLOAD-0123456789"));
    assert!(!captured.contains(&csrf), "csrf token leaked into logs");
    assert!(
        !captured.contains(&cookie_token),
        "session cookie leaked into logs"
    );
}
