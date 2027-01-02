#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

mod common;

use std::fs::{self, File, FileTimes};
use std::time::{Duration, UNIX_EPOCH};

use axum::http::{Method, StatusCode};
use common::{GUEST_PASSWORD, TestApp};
use serde_json::json;

fn set_mtime(path: &std::path::Path, rfc3339: &str) {
    let timestamp = chrono::DateTime::parse_from_rfc3339(rfc3339)
        .unwrap()
        .timestamp() as u64;
    let time = UNIX_EPOCH + Duration::from_secs(timestamp);
    let file = File::options().write(true).open(path).unwrap();
    file.set_times(FileTimes::new().set_modified(time)).unwrap();
}

fn write_fixture(root: &std::path::Path, relative: &str, bytes: &[u8], mtime: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    set_mtime(&path, mtime);
}

async fn fixture_app() -> TestApp {
    let mut app = TestApp::new().await;
    app.setup_admin().await;
    write_fixture(
        &app.media_root,
        "1/pictures/2026-12-30/12-00-00.jpg",
        b"0123456789",
        "2026-12-30T12:00:00Z",
    );
    write_fixture(
        &app.media_root,
        "1/pictures/2026-12-30/12-00-01.jpg",
        b"second",
        "2026-12-30T12:00:01Z",
    );
    write_fixture(
        &app.media_root,
        "1/pictures/2026-12-30/12-00-02.jpg",
        b"third",
        "2026-12-30T12:00:02Z",
    );
    write_fixture(
        &app.media_root,
        "1/pictures/2026-12-30/note.txt",
        b"text",
        "2026-12-30T12:00:03Z",
    );
    write_fixture(
        &app.media_root,
        "1/movies/2026-12-30/12-30-00.mp4",
        b"not-really-mp4",
        "2026-12-30T12:30:00Z",
    );
    app
}

#[tokio::test]
async fn media_list_paging_and_guest_visibility() {
    let mut app = fixture_app().await;

    let page1 = app
        .admin_get("/api/v1/cameras/1/media?kind=pictures&limit=2")
        .await;
    assert_eq!(page1.status, StatusCode::OK, "{}", page1.text());
    let body = page1.json();
    let items = body["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["name"], "12-00-02.jpg");
    assert_eq!(items[1]["name"], "12-00-01.jpg");
    assert_eq!(items[0]["date"], "2026-12-30");
    assert_eq!(items[0]["kind"], "pictures");
    assert!(
        items[0]["url"]
            .as_str()
            .unwrap()
            .contains("/api/v1/media/file?path=")
    );
    assert!(
        items[0]["thumbnail_url"]
            .as_str()
            .unwrap()
            .contains("/api/v1/media/thumbnail?path=")
    );
    let cursor = body["next_cursor"].as_str().unwrap().to_owned();
    assert!(cursor.starts_with("offset:"));
    let page2 = app
        .admin_get(&format!(
            "/api/v1/cameras/1/media?kind=pictures&limit=2&cursor={cursor}"
        ))
        .await;
    assert_eq!(page2.status, StatusCode::OK);
    let page2_body = page2.json();
    let items2 = page2_body["items"].as_array().unwrap();
    assert_eq!(items2.len(), 1);
    assert_eq!(items2[0]["name"], "12-00-00.jpg");
    assert!(page2_body["next_cursor"].is_null());

    let default_kind = app.admin_get("/api/v1/cameras/1/media").await.json();
    assert_eq!(default_kind["items"].as_array().unwrap().len(), 3);
    let movies = app
        .admin_get("/api/v1/cameras/1/media?kind=movies")
        .await
        .json();
    assert_eq!(movies["items"].as_array().unwrap().len(), 1);
    assert_eq!(movies["items"][0]["name"], "12-30-00.mp4");

    assert_eq!(
        app.admin_get("/api/v1/cameras/1/media?kind=audio")
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.admin_get("/api/v1/cameras/1/media?cursor=bogus")
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.admin_get("/api/v1/cameras/1/media?limit=notanumber")
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.admin_get("/api/v1/cameras/999/media").await.status,
        StatusCode::NOT_FOUND
    );

    // admin-only camera fixture hidden from guest
    let admin_only = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras",
            &json!({
                "name": "Private",
                "admin_only": true,
                "enabled": false,
                "device": "/nonexistent/video98"
            }),
        )
        .await;
    assert_eq!(
        admin_only.status,
        StatusCode::CREATED,
        "{}",
        admin_only.text()
    );
    let private_id = admin_only.json()["id"].as_u64().unwrap();
    write_fixture(
        &app.media_root,
        &format!("{private_id}/pictures/2026-12-30/private.jpg"),
        b"private-photo",
        "2026-12-30T12:00:00Z",
    );

    let enable = json!({
        "auth_enabled": true,
        "guest_enabled": true,
        "guest_username": "guest",
        "guest_password": GUEST_PASSWORD,
    });
    assert_eq!(
        app.admin_json(Method::PUT, "/api/v1/auth/settings", &enable)
            .await
            .status,
        StatusCode::OK
    );
    app.set_cookie(None, None);
    app.login_as("guest", GUEST_PASSWORD).await;

    assert_eq!(
        app.get("/api/v1/cameras/1/media").await.status,
        StatusCode::OK
    );
    let private_path = format!("{private_id}/pictures/2026-12-30/private.jpg");
    assert_eq!(
        app.get(&format!("/api/v1/cameras/{private_id}/media"))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get(&format!(
            "/api/v1/media/file?path={}",
            private_path.replace('/', "%2F")
        ))
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get(&format!("/api/v1/cameras/{private_id}/media/zip"))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    // media delete & timelapse are admin-only for guests
    assert_eq!(
        app.admin_json(
            Method::POST,
            "/api/v1/cameras/1/media/delete",
            &json!({"paths": ["1/pictures/2026-12-30/12-00-00.jpg"]})
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.admin_json(
            Method::POST,
            "/api/v1/cameras/1/media/timelapse",
            &json!({"date": "2026-12-30"})
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    app.shutdown().await;
}

#[tokio::test]
async fn media_file_range_download_traversal_and_thumbnail_errors() {
    let app = fixture_app().await;
    let path = "/api/v1/media/file?path=1/pictures/2026-12-30/12-00-00.jpg";

    let full = app.get(path).await;
    assert_eq!(full.status, StatusCode::OK);
    assert_eq!(full.header("content-type").as_deref(), Some("image/jpeg"));
    assert_eq!(full.header("accept-ranges").as_deref(), Some("bytes"));
    assert_eq!(full.header("content-length").as_deref(), Some("10"));
    let disposition = full.header("content-disposition").unwrap_or_default();
    assert!(disposition.starts_with("inline; filename=\"12-00-00.jpg\""));
    assert_eq!(full.body.as_ref(), b"0123456789");

    let ranged = app
        .raw(
            Method::GET,
            path,
            None,
            None,
            &[
                ("cookie", app.cookie.clone().unwrap().as_str()),
                ("range", "bytes=2-5"),
            ],
        )
        .await;
    assert_eq!(ranged.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        ranged.header("content-range").as_deref(),
        Some("bytes 2-5/10")
    );
    assert_eq!(ranged.header("content-length").as_deref(), Some("4"));
    assert_eq!(ranged.body.as_ref(), b"2345");

    let suffix = app
        .raw(
            Method::GET,
            path,
            None,
            None,
            &[
                ("cookie", app.cookie.clone().unwrap().as_str()),
                ("range", "bytes=-3"),
            ],
        )
        .await;
    assert_eq!(suffix.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        suffix.header("content-range").as_deref(),
        Some("bytes 7-9/10")
    );
    assert_eq!(suffix.body.as_ref(), b"789");

    let unsatisfiable = app
        .raw(
            Method::GET,
            path,
            None,
            None,
            &[
                ("cookie", app.cookie.clone().unwrap().as_str()),
                ("range", "bytes=50-60"),
            ],
        )
        .await;
    assert_eq!(unsatisfiable.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(
        unsatisfiable.header("content-range").as_deref(),
        Some("bytes */10")
    );
    assert!(unsatisfiable.json()["error"].as_str().is_some());

    let multi = app
        .raw(
            Method::GET,
            path,
            None,
            None,
            &[
                ("cookie", app.cookie.clone().unwrap().as_str()),
                ("range", "bytes=0-1,3-4"),
            ],
        )
        .await;
    assert_eq!(multi.status, StatusCode::RANGE_NOT_SATISFIABLE);

    let download = app.get(&format!("{path}&download=1")).await;
    assert_eq!(download.status, StatusCode::OK);
    let disposition = download.header("content-disposition").unwrap_or_default();
    assert!(disposition.starts_with("attachment; filename=\"12-00-00.jpg\""));

    // traversal / invalid paths
    for bad in [
        "../etc/passwd",
        "1/../1/pictures/2026-12-30/12-00-00.jpg",
        "1/pictures/2026-12-30/../../etc/passwd",
        "0/pictures/x.jpg",
        "abc/pictures/x.jpg",
        "1/unknown/x.jpg",
        "/1/pictures/2026-12-30/12-00-00.jpg",
        "1\\pictures\\x.jpg",
    ] {
        let encoded = urlencode(bad);
        let resp = app.get(&format!("/api/v1/media/file?path={encoded}")).await;
        assert_eq!(
            resp.status,
            StatusCode::BAD_REQUEST,
            "path {bad:?}: {}",
            resp.text()
        );
    }
    let missing_path = app.get("/api/v1/media/file").await;
    assert_eq!(missing_path.status, StatusCode::BAD_REQUEST);
    let nonexistent = app
        .get("/api/v1/media/file?path=1/pictures/2026-12-30/missing.jpg")
        .await;
    assert_eq!(nonexistent.status, StatusCode::NOT_FOUND);

    // symlink escaping media root rejected
    let outside = app.dir.path().join("outside.jpg");
    fs::write(&outside, b"outside-secret").unwrap();
    let link = app.media_root.join("1/pictures/2026-12-30/link.jpg");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let symlink_resp = app
        .get("/api/v1/media/file?path=1/pictures/2026-12-30/link.jpg")
        .await;
    assert_eq!(symlink_resp.status, StatusCode::BAD_REQUEST);
    assert!(!symlink_resp.text().contains("outside-secret"));

    // thumbnail error shapes
    assert_eq!(
        app.get("/api/v1/media/thumbnail?path=../etc/passwd")
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.get("/api/v1/media/thumbnail?path=1/pictures/2026-12-30/missing.jpg")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get("/api/v1/media/thumbnail?path=1/pictures/2026-12-30/note.txt")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    app.shutdown().await;
}

fn urlencode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[tokio::test]
async fn media_zip_delete_and_timelapse_validation() {
    let app = fixture_app().await;

    let zip = app
        .get("/api/v1/cameras/1/media/zip?kind=pictures&date=2026-12-30")
        .await;
    assert_eq!(zip.status, StatusCode::OK, "{}", zip.text());
    assert_eq!(
        zip.header("content-type").as_deref(),
        Some("application/zip")
    );
    let disposition = zip.header("content-disposition").unwrap_or_default();
    assert!(
        disposition.contains("filename=\"camera-1-pictures-2026-12-30.zip\""),
        "unexpected disposition {disposition:?}"
    );
    assert!(zip.body.starts_with(b"PK\x03\x04"));
    let length: usize = zip
        .header("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    assert_eq!(length, zip.body.len());

    assert_eq!(
        app.get("/api/v1/cameras/1/media/zip?kind=pictures&date=2026-13-99")
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.get("/api/v1/cameras/1/media/zip?kind=other")
            .await
            .status,
        StatusCode::BAD_REQUEST
    );

    // delete validation
    let conflict = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/media/delete",
            &json!({"paths": ["1/pictures/2026-12-30/12-00-00.jpg"], "all": true, "kind": "pictures"}),
        )
        .await;
    assert_eq!(conflict.status, StatusCode::BAD_REQUEST);
    let missing_fields = app
        .admin_json(Method::POST, "/api/v1/cameras/1/media/delete", &json!({}))
        .await;
    assert_eq!(missing_fields.status, StatusCode::BAD_REQUEST);
    let wrong_camera = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/media/delete",
            &json!({"paths": ["2/pictures/2026-12-30/other.jpg"]}),
        )
        .await;
    assert_eq!(wrong_camera.status, StatusCode::BAD_REQUEST);
    let empty_paths = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/media/delete",
            &json!({"paths": []}),
        )
        .await;
    assert_eq!(empty_paths.status, StatusCode::BAD_REQUEST);
    let bad_kind = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/media/delete",
            &json!({"all": true, "kind": "audio"}),
        )
        .await;
    assert_eq!(bad_kind.status, StatusCode::BAD_REQUEST);

    // delete one path
    let deleted = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/media/delete",
            &json!({"paths": ["1/pictures/2026-12-30/12-00-01.jpg"]}),
        )
        .await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.text());
    assert_eq!(deleted.json()["ok"], true);
    assert_eq!(deleted.json()["deleted"], 1);
    assert!(
        !app.media_root
            .join("1/pictures/2026-12-30/12-00-01.jpg")
            .exists()
    );

    // delete whole date group
    let deleted_all = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/media/delete",
            &json!({"all": true, "kind": "pictures", "date": "2026-12-30"}),
        )
        .await;
    assert_eq!(deleted_all.status, StatusCode::OK, "{}", deleted_all.text());
    let remaining = app
        .admin_get("/api/v1/cameras/1/media?kind=pictures")
        .await
        .json();
    assert!(remaining["items"].as_array().unwrap().is_empty());

    // timelapse validation (ffmpeg unavailable / no pictures -> 400, not 500)
    let bad_fps = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/media/timelapse",
            &json!({"date": "2026-12-30", "fps": 0}),
        )
        .await;
    assert_eq!(bad_fps.status, StatusCode::BAD_REQUEST);
    let bad_date = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/media/timelapse",
            &json!({"date": "not-a-date"}),
        )
        .await;
    assert_eq!(bad_date.status, StatusCode::BAD_REQUEST);
    let no_pictures = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/media/timelapse",
            &json!({"date": "2020-01-01"}),
        )
        .await;
    assert_eq!(no_pictures.status, StatusCode::BAD_REQUEST);
    let unknown_camera = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/999/media/timelapse",
            &json!({"date": "2026-12-30"}),
        )
        .await;
    assert_eq!(unknown_camera.status, StatusCode::NOT_FOUND);
    assert_eq!(
        app.get("/api/v1/media/timelapse/unknown-token")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    app.shutdown().await;
}

#[tokio::test]
async fn static_spa_fallback_security_and_error_shapes() {
    let app = TestApp::new().await;

    let index = app.get_anon("/").await;
    assert_eq!(index.status, StatusCode::OK);
    assert_eq!(
        index.header("content-type").as_deref(),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(index.header("cache-control").as_deref(), Some("no-cache"));
    assert!(index.text().contains("id=\"app\""));
    let csp = index.header("content-security-policy").unwrap_or_default();
    assert!(csp.contains("script-src 'self'"));
    assert!(csp.contains("style-src 'self' 'unsafe-inline'"));
    assert!(csp.contains("connect-src 'self' ws: wss:"));
    assert_eq!(
        index.header("permissions-policy").as_deref(),
        Some("camera=(), microphone=(self), geolocation=()")
    );
    assert_eq!(
        index.header("x-content-type-options").as_deref(),
        Some("nosniff")
    );

    let js = app.get_anon("/js/app.js").await;
    assert_eq!(js.status, StatusCode::OK);
    let js_type = js.header("content-type").unwrap_or_default();
    assert!(js_type.starts_with("text/javascript"), "got {js_type}");
    let css = app.get_anon("/style.css").await;
    assert_eq!(css.status, StatusCode::OK);
    let css_type = css.header("content-type").unwrap_or_default();
    assert!(css_type.starts_with("text/css"), "got {css_type}");

    // SPA route without extension serves index.html
    let spa = app.get_anon("/cameras/1/media").await;
    assert_eq!(spa.status, StatusCode::OK);
    assert_eq!(
        spa.header("content-type").as_deref(),
        Some("text/html; charset=utf-8")
    );
    assert!(spa.text().contains("id=\"app\""));

    // missing assets are plain 404 (not SPA, not JSON)
    for path in ["/assets/missing.js", "/missing.js", "/favicon.svg"] {
        let resp = app.get_anon(path).await;
        assert_eq!(resp.status, StatusCode::NOT_FOUND, "path {path}");
        let content_type = resp.header("content-type").unwrap_or_default();
        assert!(
            content_type.starts_with("text/plain"),
            "path {path}: {content_type}"
        );
        assert!(!resp.text().contains("\"error\""));
    }

    // traversal and symlink escape blocked
    let outside = app.dir.path().join("secret.txt");
    fs::write(&outside, b"top secret").unwrap();
    let symlink = app.web_dir.join("leak.txt");
    std::os::unix::fs::symlink(&outside, &symlink).unwrap();
    let leaked = app.get_anon("/leak.txt").await;
    assert_eq!(leaked.status, StatusCode::NOT_FOUND);
    assert!(!leaked.text().contains("top secret"));
    for path in ["/%2e%2e/%2e%2e/etc/passwd", "/..%2fsecret.txt", "/%2e%2e"] {
        let resp = app.get_anon(path).await;
        assert_eq!(resp.status, StatusCode::NOT_FOUND, "path {path}");
    }

    // directory path never lists contents
    fs::create_dir_all(app.web_dir.join("css")).unwrap();
    fs::write(app.web_dir.join("css/hidden.txt"), b"hidden").unwrap();
    let dir = app.get_anon("/css/").await;
    assert!(!dir.text().contains("hidden.txt"));

    // API unknown endpoint -> JSON 404 with session, 401 without
    let mut app = app;
    app.setup_admin().await;
    let unknown_api = app.get("/api/v1/does-not-exist").await;
    assert_eq!(unknown_api.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown_api.json()["error"], "not found");
    let anon_api = app.get_anon("/api/v1/does-not-exist").await;
    assert_eq!(anon_api.status, StatusCode::NOT_FOUND);
    let anon_settings = app.get_anon("/api/v1/settings").await;
    assert_eq!(anon_settings.status, StatusCode::UNAUTHORIZED);

    // method not allowed shapes
    let patch_api = app
        .admin_json(Method::PATCH, "/api/v1/health", &json!({}))
        .await;
    assert_eq!(patch_api.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(patch_api.json()["error"], "method not allowed");
    let post_static = app
        .raw(
            Method::POST,
            "/some/spa/page",
            Some(b"{}".to_vec()),
            Some("application/json"),
            &[],
        )
        .await;
    assert_eq!(post_static.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(post_static.json()["error"], "method not allowed");
    let api_exact = app.get("/api").await;
    assert_eq!(api_exact.status, StatusCode::NOT_FOUND);
    assert_eq!(api_exact.json()["error"], "not found");
    app.shutdown().await;
}

#[tokio::test]
async fn system_stats_info_logs_and_devices() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;

    let stats = app.admin_get("/api/v1/system/stats").await;
    assert_eq!(stats.status, StatusCode::OK);
    let stats_body = stats.json();
    assert!(stats_body["generated_at"].as_str().is_some());
    assert!(stats_body["cpu"].is_object());
    assert!(stats_body["memory"].is_object());
    assert!(stats_body["disk"].is_object());
    assert!(stats_body["uptime_seconds"].is_number());

    let info = app.admin_get("/api/v1/system/info").await;
    assert_eq!(info.status, StatusCode::OK);
    let info_body = info.json();
    assert_eq!(info_body["version"], env!("CARGO_PKG_VERSION"));
    assert!(info_body["camera_count"].as_u64().is_some());
    assert!(info_body["hostname"].as_str().is_some());
    assert!(info_body["os_id"].as_str().is_some());
    assert!(info_body["media_root"].as_str().is_some());
    assert!(info_body["features"].is_array());

    // logs fixture
    let log_dir = app.data_dir.join("logs");
    fs::create_dir_all(&log_dir).unwrap();
    fs::write(log_dir.join("hub.log"), "line1\nline2\nline3\n").unwrap();
    fs::write(log_dir.join("ignored.txt"), "x").unwrap();
    let logs = app.admin_get("/api/v1/logs").await;
    assert_eq!(logs.status, StatusCode::OK);
    let entries = logs.json()["logs"].as_array().unwrap().clone();
    assert!(
        entries
            .iter()
            .any(|entry| entry["name"] == "hub.log" && entry["size_bytes"] == 18)
    );
    assert!(!entries.iter().any(|entry| entry["name"] == "ignored.txt"));

    let tail = app.admin_get("/api/v1/logs/hub.log?lines=1").await;
    assert_eq!(tail.status, StatusCode::OK);
    let content_type = tail.header("content-type").unwrap_or_default();
    assert!(content_type.starts_with("text/plain"));
    let tail_text = tail.text();
    let lines: Vec<&str> = tail_text.lines().collect();
    assert_eq!(lines, vec!["line3"]);
    let all = app.admin_get("/api/v1/logs/hub.log").await;
    assert_eq!(all.text().lines().count(), 3);

    assert_eq!(
        app.admin_get("/api/v1/logs/bad.txt").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.admin_get("/api/v1/logs/missing.log").await.status,
        StatusCode::NOT_FOUND
    );

    let devices = app.admin_get("/api/v1/discover/devices").await;
    assert_eq!(devices.status, StatusCode::OK);
    assert!(devices.json()["devices"].is_array());

    // guest can read stats/info but not logs/devices
    let enable = json!({
        "auth_enabled": true,
        "guest_enabled": true,
        "guest_username": "guest",
        "guest_password": GUEST_PASSWORD,
    });
    assert_eq!(
        app.admin_json(Method::PUT, "/api/v1/auth/settings", &enable)
            .await
            .status,
        StatusCode::OK
    );
    app.set_cookie(None, None);
    app.login_as("guest", GUEST_PASSWORD).await;
    assert_eq!(app.get("/api/v1/system/stats").await.status, StatusCode::OK);
    assert_eq!(app.get("/api/v1/system/info").await.status, StatusCode::OK);
    assert_eq!(app.get("/api/v1/logs").await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        app.get("/api/v1/logs/hub.log").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/api/v1/discover/devices").await.status,
        StatusCode::FORBIDDEN
    );
    app.shutdown().await;
}
