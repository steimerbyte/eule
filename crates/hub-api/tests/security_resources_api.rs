#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

mod common;

use std::fs;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use common::TestApp;
use tower::ServiceExt;

async fn open_zip_response(app: &TestApp) -> Response {
    let cookie = app.cookie.clone().expect("admin session cookie");
    let request = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/cameras/1/media/zip?kind=pictures")
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .expect("build request");
    app.router
        .clone()
        .oneshot(request)
        .await
        .expect("zip response")
}

#[tokio::test]
async fn zip_endpoint_returns_503_when_media_limiter_is_exhausted() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;
    let picture_dir = app.media_root.join("1/pictures/2026-12-30");
    fs::create_dir_all(&picture_dir).expect("create media dir");
    fs::write(picture_dir.join("12-00-00.jpg"), b"fixture-jpeg").expect("write fixture");
    let path = "/api/v1/cameras/1/media/zip?kind=pictures";

    let first = open_zip_response(&app).await;
    assert_eq!(first.status(), StatusCode::OK);
    let second = open_zip_response(&app).await;
    assert_eq!(second.status(), StatusCode::OK);

    let busy = app.get(path).await;
    assert_eq!(busy.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(busy.json()["error"], "media job queue is busy");

    drop(first);
    let ok = app.get(path).await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.text());
    assert!(ok.body.starts_with(b"PK\x03\x04"));
    let length: usize = ok
        .header("content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    assert_eq!(length, ok.body.len());
    drop(second);
    app.shutdown().await;
}
