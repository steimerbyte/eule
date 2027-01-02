use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use hub_capture::{CAPTURE_CONTENT_TYPE, CaptureConfig, CaptureError, CaptureManager};
use hub_core::{CameraConfig, CameraType};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const FRAME_A: &[u8] = &[0xFF, 0xD8, 0x10, 0x20, 0xFF, 0xD9];
const FRAME_B: &[u8] = &[0xFF, 0xD8, 0x30, 0x40, 0xFF, 0xD9];

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn test_config() -> CaptureConfig {
    let unique = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    CaptureConfig {
        data_dir: std::env::temp_dir().join(format!(
            "camera-hub-capture-test-{}-{unique}",
            std::process::id()
        )),
        ustreamer_bin: PathBuf::from("/nonexistent/camera-hub-ustreamer"),
        ffmpeg_bin: PathBuf::from("/nonexistent/camera-hub-ffmpeg"),
        v4l2_ctl_bin: PathBuf::from("/nonexistent/camera-hub-v4l2-ctl"),
        readiness_timeout: Duration::from_millis(200),
        snapshot_timeout: Duration::from_secs(2),
        stream_connect_timeout: Duration::from_secs(2),
        filter_timeout: Duration::from_secs(2),
        test_timeout: Duration::from_millis(500),
        stop_grace: Duration::from_millis(200),
        drawtext_available: Some(false),
        ..CaptureConfig::default()
    }
}

fn mjpeg_camera(id: u64, url: String) -> CameraConfig {
    CameraConfig {
        id,
        name: format!("Camera {id}"),
        camera_type: CameraType::Mjpeg,
        source_url: url,
        ..CameraConfig::default()
    }
}

fn http_response(content_type: &str, body: &[u8]) -> Vec<u8> {
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut response = header.into_bytes();
    response.extend_from_slice(body);
    response
}

async fn spawn_fake_server(
    response: Vec<u8>,
) -> std::io::Result<(u16, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let body = Arc::new(response);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let body = body.clone();
            tokio::spawn(async move {
                let mut buffer = [0_u8; 2048];
                let _ = socket.read(&mut buffer).await;
                let _ = socket.write_all(&body).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    Ok((port, task))
}

fn multipart_part(frame: &[u8]) -> Vec<u8> {
    let mut part = format!(
        "--boundary\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
        frame.len()
    )
    .into_bytes();
    part.extend_from_slice(frame);
    part.extend_from_slice(b"\r\n");
    part
}

fn multipart_stream(frames: &[&[u8]]) -> Vec<u8> {
    let mut body = Vec::new();
    for frame in frames {
        body.extend_from_slice(&multipart_part(frame));
    }
    body.extend_from_slice(b"--boundary--\r\n");
    body
}

#[tokio::test]
async fn rejects_duplicate_local_device_and_duplicate_ids() {
    let manager = CaptureManager::new(test_config()).unwrap();
    let first = CameraConfig {
        id: 1,
        device: "/dev/video0".to_owned(),
        ..CameraConfig::default()
    };
    let second = CameraConfig {
        id: 2,
        device: "/dev/video0".to_owned(),
        ..CameraConfig::default()
    };
    let error = manager
        .sync_cameras(&[first.clone(), second.clone()])
        .await
        .unwrap_err();
    match error {
        CaptureError::DuplicateDevice { device, camera_ids } => {
            assert_eq!(device, "/dev/video0");
            assert_eq!(camera_ids, vec![1, 2]);
        }
        other => panic!("unexpected error: {other}"),
    }
    assert!(!manager.state(1).await.online);

    let mut duplicate_id = second;
    duplicate_id.id = 1;
    duplicate_id.device = "/dev/video1".to_owned();
    assert!(manager.sync_cameras(&[first, duplicate_id]).await.is_err());
}

#[tokio::test]
async fn disabled_local_camera_is_offline_and_rejects_snapshot() {
    let manager = CaptureManager::new(test_config()).unwrap();
    let config = CameraConfig {
        id: 3,
        enabled: false,
        device: "/dev/video0".to_owned(),
        ..CameraConfig::default()
    };
    manager.sync_cameras(&[config]).await.unwrap();
    assert!(!manager.state(3).await.online);
    let error = manager.get_snapshot(3).await.unwrap_err();
    assert!(matches!(error, CaptureError::CameraDisabled(3)));
}

#[tokio::test]
async fn mjpeg_snapshot_and_display_fallback_over_http() {
    let (port, server) = spawn_fake_server(http_response("image/jpeg", FRAME_A))
        .await
        .unwrap();
    let manager = CaptureManager::new(test_config()).unwrap();
    let config = mjpeg_camera(1, format!("http://127.0.0.1:{port}/snap"));
    manager
        .sync_cameras(std::slice::from_ref(&config))
        .await
        .unwrap();
    let snapshot = manager.get_snapshot(1).await.unwrap();
    assert_eq!(snapshot, FRAME_A);
    assert!(manager.state(1).await.online);

    let display = manager.get_display_snapshot(1, None, None).await.unwrap();
    assert_eq!(
        display, FRAME_A,
        "drawtext disabled -> raw snapshot without ffmpeg"
    );
    assert!(matches!(
        manager.get_display_snapshot(1, Some(15), None).await,
        Err(CaptureError::InvalidArgument(_))
    ));
    assert!(matches!(
        manager.get_display_snapshot(1, None, Some(5000)).await,
        Err(CaptureError::InvalidArgument(_))
    ));

    let result = manager.test_camera(&config).await;
    assert!(result.ok, "test failed: {}", result.message);
    assert!(result.message.contains("JPEG"));
    manager.stop_all().await;
    server.abort();
}

#[tokio::test]
async fn stream_proxy_reframes_upstream_multipart_frames() {
    let body = multipart_stream(&[FRAME_A, FRAME_B]);
    let (port, server) = spawn_fake_server(http_response(
        "multipart/x-mixed-replace; boundary=boundary",
        &body,
    ))
    .await
    .unwrap();
    let manager = CaptureManager::new(test_config()).unwrap();
    let config = mjpeg_camera(2, format!("http://127.0.0.1:{port}/stream"));
    manager.sync_cameras(&[config]).await.unwrap();
    let mut stream = manager.open_stream(2).await.unwrap();
    assert_eq!(stream.content_type, CAPTURE_CONTENT_TYPE);
    let mut parts: Vec<Bytes> = Vec::new();
    while parts.len() < 2 {
        let item = tokio::time::timeout(Duration::from_secs(2), stream.stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        parts.push(item);
    }
    for (part, expected) in parts.iter().zip([FRAME_A, FRAME_B]) {
        assert!(part.starts_with(b"--frame\r\n"));
        assert!(
            part.windows(expected.len())
                .any(|window| window == expected)
        );
    }
    assert!(
        parts[0]
            .windows(14)
            .any(|window| window == b"Content-Length")
    );
    manager.stop_all().await;
    server.abort();
}

#[tokio::test]
async fn http_mjpeg_stream_outlives_connect_timeout_after_first_frame() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0_u8; 2048];
        let _ = socket.read(&mut request).await;
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=boundary\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        socket.write_all(&multipart_part(FRAME_A)).await.unwrap();
        socket.flush().await.unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
        socket.write_all(&multipart_part(FRAME_B)).await.unwrap();
        let _ = socket.shutdown().await;
    });
    let mut config = test_config();
    config.stream_connect_timeout = Duration::from_millis(120);
    let manager = CaptureManager::new(config).unwrap();
    let camera = mjpeg_camera(5, format!("http://127.0.0.1:{port}/stream"));
    manager
        .sync_cameras(std::slice::from_ref(&camera))
        .await
        .unwrap();
    let mut stream = manager.open_stream(5).await.unwrap();
    for expected in [FRAME_A, FRAME_B] {
        let part = tokio::time::timeout(Duration::from_secs(2), stream.stream.next())
            .await
            .expect("stream stalled")
            .expect("stream ended before next frame")
            .expect("stream failed after first frame");
        assert!(
            part.windows(expected.len())
                .any(|window| window == expected),
            "missing expected frame bytes"
        );
    }
    manager.stop_all().await;
    server.abort();
}

#[tokio::test]
async fn local_snapshot_proxies_loopback_ustreamer_port() {
    let (port, server) = spawn_fake_server(http_response("image/jpeg", FRAME_A))
        .await
        .unwrap();
    let mut config = test_config();
    config.port_base = port - 1;
    let manager = CaptureManager::new(config).unwrap();
    let camera = CameraConfig {
        id: 1,
        device: "/dev/video0".to_owned(),
        ..CameraConfig::default()
    };
    manager.sync_cameras(&[camera]).await.unwrap();
    let snapshot = manager.get_snapshot(1).await.unwrap();
    assert_eq!(snapshot, FRAME_A);
    manager.stop_all().await;
    server.abort();
}

#[tokio::test]
async fn network_failure_paths_and_secret_redaction() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_port = listener.local_addr().unwrap().port();
    drop(listener);

    let manager = CaptureManager::new(test_config()).unwrap();
    let mut config = mjpeg_camera(4, format!("http://127.0.0.1:{closed_port}/stream"));
    config.source_username = "camuser".to_owned();
    config.source_password = "topsecret".to_owned();
    let result = manager.test_camera(&config).await;
    assert!(!result.ok);
    assert!(!result.message.contains("topsecret"));
    assert!(!result.message.contains("camuser"));

    manager.sync_cameras(&[config]).await.unwrap();
    let error = manager.get_snapshot(4).await.unwrap_err();
    assert!(error.is_offline(), "unexpected error: {error}");
    let state = manager.state(4).await;
    assert!(!state.online);
    assert!(state.last_error.is_some());
    assert!(!state.last_error.unwrap_or_default().contains("topsecret"));
    manager.stop_all().await;
}

#[tokio::test]
async fn test_camera_failure_paths_for_local_and_invalid_config() {
    let manager = CaptureManager::new(test_config()).unwrap();
    let missing_device = CameraConfig {
        id: 5,
        device: "/dev/camera-hub-does-not-exist".to_owned(),
        ..CameraConfig::default()
    };
    let result = manager.test_camera(&missing_device).await;
    assert!(!result.ok);
    assert!(result.message.contains("not accessible"));

    let mut invalid = mjpeg_camera(6, "ftp://127.0.0.1/x".to_owned());
    invalid.source_url = "ftp://127.0.0.1/x".to_owned();
    let result = manager.test_camera(&invalid).await;
    assert!(!result.ok);
    assert!(result.message.contains("invalid"));

    let netcam = CameraConfig {
        id: 7,
        camera_type: CameraType::Netcam,
        source_url: "rtsp://127.0.0.1:9/live".to_owned(),
        ..CameraConfig::default()
    };
    let result = manager.test_camera(&netcam).await;
    assert!(!result.ok);
    assert!(!result.message.is_empty());
}

#[tokio::test]
async fn start_stop_and_state_lifecycle() {
    let manager = CaptureManager::new(test_config()).unwrap();
    let config = mjpeg_camera(8, "http://127.0.0.1:1/unused".to_owned());
    manager.start(config.clone()).await.unwrap();
    assert!(manager.state(8).await.online);
    manager.stop(8).await.unwrap();
    assert!(!manager.state(8).await.online);
    assert!(matches!(
        manager.get_snapshot(8).await,
        Err(CaptureError::CameraNotFound(8))
    ));
    manager.stop(8).await.unwrap();

    manager.start(config).await.unwrap();
    let update = hub_capture::MotionStateUpdate {
        motion: true,
        paused: true,
        last_motion_at: Some("2026-12-30T12:00:00Z".to_owned()),
        last_error: Some("motion error".to_owned()),
    };
    manager.set_motion_state(8, update).await.unwrap();
    manager.set_recording(8, true).await.unwrap();
    let state = manager.state(8).await;
    assert!(state.motion);
    assert!(state.paused);
    assert!(state.recording);
    assert_eq!(
        state.last_motion_at.as_deref(),
        Some("2026-12-30T12:00:00Z")
    );
    assert_eq!(state.last_error.as_deref(), Some("motion error"));
    manager.stop_all().await;
    assert!(!manager.state(8).await.online);
}
