#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use hub_capture::{
    CAPTURE_CONTENT_TYPE, CaptureConfig, CaptureError, CaptureManager, MAX_CONCURRENT_SNAPSHOTS,
    MAX_CONCURRENT_STREAMS, MAX_STREAMS_PER_CAMERA,
};
use hub_core::{CameraConfig, CameraType};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

const FRAME_A: &[u8] = &[0xFF, 0xD8, 0x10, 0x20, 0xFF, 0xD9];

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn test_config() -> CaptureConfig {
    let unique = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    CaptureConfig {
        data_dir: std::env::temp_dir().join(format!(
            "camera-hub-resource-test-{}-{unique}",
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
    let mut camera = CameraConfig {
        id,
        name: format!("Camera {id}"),
        camera_type: CameraType::Mjpeg,
        source_url: url,
        ..CameraConfig::default()
    };
    // Background ONVIF probing would add connections to the gated test servers.
    camera.ptz.enabled = false;
    camera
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

fn multipart_stream(frames: &[&[u8]]) -> Vec<u8> {
    let mut body = Vec::new();
    for frame in frames {
        body.extend_from_slice(
            format!(
                "--boundary\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
                frame.len()
            )
            .as_bytes(),
        );
        body.extend_from_slice(frame);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"--boundary--\r\n");
    body
}

async fn spawn_fake_server(response: Vec<u8>) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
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
    (port, task)
}

async fn spawn_gated_server() -> (u16, Arc<AtomicUsize>, watch::Sender<bool>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let connections = Arc::new(AtomicUsize::new(0));
    let (release_tx, release_rx) = watch::channel(false);
    let body = Arc::new(http_response("image/jpeg", FRAME_A));
    let task_connections = connections.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let connections = task_connections.clone();
            let mut release = release_rx.clone();
            let body = body.clone();
            tokio::spawn(async move {
                let mut buffer = [0_u8; 2048];
                let _ = socket.read(&mut buffer).await;
                connections.fetch_add(1, Ordering::SeqCst);
                let already_released = *release.borrow();
                if !already_released {
                    let _ = release.changed().await;
                }
                let _ = socket.write_all(&body).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (port, connections, release_tx, task)
}

async fn wait_for_connections(connections: &AtomicUsize, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while connections.load(Ordering::SeqCst) < expected {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {expected} upstream connections"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn snapshot_permits_bound_display_capture_and_release() {
    let (port, connections, release, server) = spawn_gated_server().await;
    let manager = CaptureManager::new(test_config()).unwrap();
    let camera = mjpeg_camera(1, format!("http://127.0.0.1:{port}/snapshot"));
    manager
        .sync_cameras(std::slice::from_ref(&camera))
        .await
        .unwrap();

    let mut tasks = Vec::new();
    for _ in 0..MAX_CONCURRENT_SNAPSHOTS {
        let manager = manager.clone();
        tasks.push(tokio::spawn(async move {
            manager.get_display_snapshot(1, None, None).await
        }));
    }
    wait_for_connections(&connections, MAX_CONCURRENT_SNAPSHOTS).await;

    let busy = manager.get_display_snapshot(1, None, None).await;
    assert!(
        matches!(busy, Err(CaptureError::Busy)),
        "expected Busy, got {busy:?}"
    );
    assert_eq!(
        connections.load(Ordering::SeqCst),
        MAX_CONCURRENT_SNAPSHOTS,
        "busy snapshot must not start upstream work"
    );

    release.send(true).unwrap();
    for task in tasks {
        assert_eq!(task.await.unwrap().unwrap(), FRAME_A);
    }
    let after = manager.get_display_snapshot(1, None, None).await.unwrap();
    assert_eq!(after, FRAME_A);
    manager.stop_all().await;
    server.abort();
}

#[tokio::test]
async fn stream_permits_bound_per_camera_and_global_capacity() {
    let stream_body = multipart_stream(&[FRAME_A]);
    let (port, server) = spawn_fake_server(http_response(
        "multipart/x-mixed-replace; boundary=boundary",
        &stream_body,
    ))
    .await;
    let full_cameras = MAX_CONCURRENT_STREAMS / MAX_STREAMS_PER_CAMERA;
    let remainder = MAX_CONCURRENT_STREAMS % MAX_STREAMS_PER_CAMERA;
    let next_camera = full_cameras as u64 + 1;
    let spare_camera = next_camera + 1;
    let manager = CaptureManager::new(test_config()).unwrap();
    let cameras: Vec<CameraConfig> = (1..=spare_camera)
        .map(|camera_id| mjpeg_camera(camera_id, format!("http://127.0.0.1:{port}/stream")))
        .collect();
    manager.sync_cameras(&cameras).await.unwrap();

    let mut held = Vec::new();
    for camera_id in 1..=full_cameras as u64 {
        for _ in 0..MAX_STREAMS_PER_CAMERA {
            held.push(manager.open_stream(camera_id).await.unwrap());
        }
    }
    for _ in 0..remainder {
        held.push(manager.open_stream(next_camera).await.unwrap());
    }
    assert_eq!(held.len(), MAX_CONCURRENT_STREAMS);
    assert_eq!(held[0].content_type, CAPTURE_CONTENT_TYPE);

    let per_camera_busy = manager.open_stream(1).await;
    assert!(
        matches!(per_camera_busy, Err(CaptureError::Busy)),
        "expected per-camera Busy, got {per_camera_busy:?}"
    );
    let global_busy = manager.open_stream(spare_camera).await;
    assert!(
        matches!(global_busy, Err(CaptureError::Busy)),
        "expected global Busy, got {global_busy:?}"
    );

    let dropped = held.remove(0);
    drop(dropped);
    let reopened = manager.open_stream(1).await.unwrap();
    assert!(matches!(
        manager.open_stream(spare_camera).await,
        Err(CaptureError::Busy)
    ));
    held.push(reopened);
    assert_eq!(held.len(), MAX_CONCURRENT_STREAMS);

    held.clear();
    let first = manager.open_stream(spare_camera).await;
    assert!(first.is_ok(), "dropped streams must release permits");
    let first = first.unwrap();
    let mut per_camera = vec![first];
    for _ in 1..MAX_STREAMS_PER_CAMERA {
        per_camera.push(manager.open_stream(spare_camera).await.unwrap());
    }
    assert!(matches!(
        manager.open_stream(spare_camera).await,
        Err(CaptureError::Busy)
    ));
    drop(per_camera);
    assert!(manager.open_stream(spare_camera).await.is_ok());
    manager.stop_all().await;
    server.abort();
}

#[tokio::test]
async fn failed_stream_open_releases_stream_permits() {
    let manager = CaptureManager::new(test_config()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_port = listener.local_addr().unwrap().port();
    drop(listener);
    let bad_camera = mjpeg_camera(1, format!("http://127.0.0.1:{closed_port}/stream"));
    manager
        .sync_cameras(std::slice::from_ref(&bad_camera))
        .await
        .unwrap();
    for _ in 0..=MAX_STREAMS_PER_CAMERA {
        let error = manager.open_stream(1).await.unwrap_err();
        assert!(
            !matches!(error, CaptureError::Busy),
            "failed stream open leaked a permit: {error}"
        );
    }

    let stream_body = multipart_stream(&[FRAME_A]);
    let (port, server) = spawn_fake_server(http_response(
        "multipart/x-mixed-replace; boundary=boundary",
        &stream_body,
    ))
    .await;
    let good_camera = mjpeg_camera(1, format!("http://127.0.0.1:{port}/stream"));
    manager
        .sync_cameras(std::slice::from_ref(&good_camera))
        .await
        .unwrap();
    let mut held = Vec::new();
    for _ in 0..MAX_STREAMS_PER_CAMERA {
        held.push(manager.open_stream(1).await.unwrap());
    }
    assert!(matches!(
        manager.open_stream(1).await,
        Err(CaptureError::Busy)
    ));
    drop(held);
    manager.stop_all().await;
    server.abort();
}
