#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

mod common;

use std::fs::{self, File, FileTimes};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, UNIX_EPOCH};

use axum::http::{Method, StatusCode};
use common::{ADMIN_PASSWORD, GUEST_PASSWORD, TestApp};
use serde_json::{Value, json};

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

fn camera_with_guest_secrets() -> Value {
    json!({
        "name": "Guest Leak Camera",
        "enabled": false,
        "admin_only": false,
        "type": "netcam",
        "resolution": "640x480",
        "framerate": 10,
        "source_url": "rtsp://DUMMY_SRC_USER:DUMMY_SRC_SECRET@cam.example:554/DUMMY_SRC_PATH_SECRET/stream?token=DUMMY_SRC_QUERY_SECRET#DUMMY_SRC_FRAG_SECRET",
        "source_username": "DUMMY_USER_SECRET",
        "source_password": "DUMMY_PASS_SECRET",
        "source_extra": "DUMMY_EXTRA_SECRET",
        "extra_motion_options": "DUMMY_MOTION_SECRET",
        "notifications": {
            "webhook": {
                "enabled": true,
                "url": "https://DUMMY_WEBHOOK_USER:DUMMY_WEBHOOK_PASS@hooks.example/services/T/B/DUMMY_WEBHOOK_PATH_SECRET?token=DUMMY_WEBHOOK_SECRET#DUMMY_WEBHOOK_FRAG",
                "method": "POST",
                "body_type": "json",
                "body_template": "DUMMY_BODY_SECRET {\"camera\":\"{camera}\"}",
                "verify_tls": true
            },
            "shell": {
                "enabled": true,
                "event_start": "echo DUMMY_SHELL_SECRET",
                "event_end": "echo DUMMY_SHELL_END_SECRET",
                "picture_save": "echo DUMMY_SHELL_PIC_SECRET",
                "movie_end": "echo DUMMY_SHELL_MOVIE_SECRET"
            },
            "email": {
                "enabled": true,
                "smtp_host": "DUMMY_SMTP_HOST_SECRET.example",
                "smtp_port": 587,
                "tls": "starttls",
                "username": "DUMMY_EMAIL_USER_SECRET",
                "password": "DUMMY_EMAIL_PASS_SECRET",
                "verify_tls": true,
                "from": "DUMMY_FROM_SECRET@example.org",
                "to": "DUMMY_TO_SECRET@example.org",
                "subject": "DUMMY_SUBJECT_SECRET",
                "attach_picture": true
            },
            "telegram": {
                "enabled": true,
                "bot_token": "DUMMY_BOT_SECRET",
                "chat_id": "12345",
                "thread_id": "7",
                "text_first": true,
                "send_movies": false
            }
        },
        "upload": {
            "enabled": true,
            "service": "webdav",
            "host": "DUMMY_UPLOAD_HOST_SECRET.example",
            "port": 21,
            "url": "https://DUMMY_UPLOAD_USER:DUMMY_UPLOAD_PASS@dav.example/DUMMY_UPLOAD_PATH_SECRET?token=DUMMY_UPLOAD_QUERY_SECRET#DUMMY_UPLOAD_FRAG_SECRET",
            "path": "/DUMMY_UPLOAD_DIR_SECRET",
            "username": "DUMMY_UPLOAD_USER_SECRET",
            "password": "DUMMY_UPLOAD_PASS_SECRET",
            "verify_tls": true,
            "delete_local": false
        },
        "actions": {
            "buttons": [
                {"id": "beep", "name": "Beep", "command": "echo DUMMY_ACTION_SECRET"}
            ]
        }
    })
}

fn assert_guest_redaction(camera: &Value) {
    assert_eq!(camera["name"], "Guest Leak Camera");
    assert_eq!(camera["type"], "netcam");
    assert_eq!(camera["resolution"], "640x480");
    assert_eq!(camera["framerate"], 10);
    assert_eq!(camera["enabled"], false);
    assert_eq!(camera["admin_only"], false);
    assert_eq!(camera["source_url"], "");
    assert_eq!(camera["source_username"], "");
    assert_eq!(camera["source_extra"], "");
    assert_eq!(camera["extra_motion_options"], "");
    assert_eq!(camera["source_password_set"], true);

    let notifications = &camera["notifications"];
    assert_eq!(notifications["webhook"]["enabled"], true);
    assert_eq!(notifications["webhook"]["url"], "");
    assert_eq!(notifications["webhook"]["body_template"], "");
    assert_eq!(notifications["shell"]["enabled"], true);
    assert_eq!(notifications["shell"]["event_start"], "");
    assert_eq!(notifications["shell"]["event_end"], "");
    assert_eq!(notifications["shell"]["picture_save"], "");
    assert_eq!(notifications["shell"]["movie_end"], "");
    assert_eq!(notifications["email"]["enabled"], true);
    assert_eq!(notifications["email"]["smtp_host"], "");
    assert_eq!(notifications["email"]["username"], "");
    assert_eq!(notifications["email"]["from"], "");
    assert_eq!(notifications["email"]["to"], "");
    assert_eq!(notifications["email"]["subject"], "");
    assert_eq!(notifications["email"]["password_set"], true);
    assert_eq!(notifications["telegram"]["enabled"], true);
    assert_eq!(notifications["telegram"]["chat_id"], "12345");
    assert_eq!(notifications["telegram"]["thread_id"], "7");
    assert_eq!(notifications["telegram"]["bot_token_set"], true);

    assert_eq!(camera["upload"]["host"], "");
    assert_eq!(camera["upload"]["url"], "");
    assert_eq!(camera["upload"]["path"], "");
    assert_eq!(camera["upload"]["username"], "");
    assert_eq!(camera["upload"]["password_set"], true);
    assert_eq!(camera["actions"]["buttons"][0]["id"], "beep");
    assert_eq!(camera["actions"]["buttons"][0]["name"], "Beep");
    assert_eq!(camera["actions"]["buttons"][0]["command"], "");

    assert!(camera["urls"]["stream_url"].is_string());
    assert!(camera["state"].is_object());
    assert!(camera["streaming"].is_object());
    assert!(camera["motion"].is_object());
    assert!(camera["schedule"].is_object());
    assert!(camera["timelapse"].is_object());
    assert!(camera["pictures"].is_object());
    assert!(camera["movies"].is_object());
}

#[tokio::test]
async fn guest_camera_list_and_get_redact_secret_bearing_fields() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;
    let created = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras",
            &camera_with_guest_secrets(),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text());
    let camera_id = created.json()["id"].as_u64().unwrap();

    // Admin responses keep editable (non-password) configuration values.
    for path in [
        "/api/v1/cameras".to_owned(),
        format!("/api/v1/cameras/{camera_id}"),
    ] {
        let admin_resp = app.admin_get(&path).await;
        assert_eq!(admin_resp.status, StatusCode::OK);
        let admin_text = admin_resp.text();
        for expected in [
            "DUMMY_SRC_SECRET",
            "DUMMY_SRC_PATH_SECRET",
            "DUMMY_SRC_QUERY_SECRET",
            "DUMMY_USER_SECRET",
            "DUMMY_EXTRA_SECRET",
            "DUMMY_MOTION_SECRET",
            "DUMMY_WEBHOOK_PATH_SECRET",
            "DUMMY_WEBHOOK_SECRET",
            "DUMMY_BODY_SECRET",
            "DUMMY_SHELL_SECRET",
            "DUMMY_SMTP_HOST_SECRET.example",
            "DUMMY_EMAIL_USER_SECRET",
            "DUMMY_FROM_SECRET@example.org",
            "DUMMY_TO_SECRET@example.org",
            "DUMMY_SUBJECT_SECRET",
            "DUMMY_UPLOAD_HOST_SECRET.example",
            "DUMMY_UPLOAD_PATH_SECRET",
            "DUMMY_UPLOAD_DIR_SECRET",
            "DUMMY_UPLOAD_USER_SECRET",
            "DUMMY_ACTION_SECRET",
        ] {
            assert!(
                admin_text.contains(expected),
                "admin response {path} lost editable value {expected}"
            );
        }
        for password in [
            "DUMMY_PASS_SECRET",
            "DUMMY_EMAIL_PASS_SECRET",
            "DUMMY_BOT_SECRET",
            "DUMMY_UPLOAD_PASS_SECRET",
        ] {
            assert!(
                !admin_text.contains(password),
                "admin response {path} leaked password {password}"
            );
        }
    }

    enable_guest_and_login(&mut app).await;

    let guest_list = app.get("/api/v1/cameras").await;
    assert_eq!(guest_list.status, StatusCode::OK);
    let guest_list_text = guest_list.text();
    assert!(
        !guest_list_text.contains("DUMMY_"),
        "guest camera list leaked secret-bearing value"
    );
    let list_camera = guest_list.json()["cameras"]
        .as_array()
        .unwrap()
        .iter()
        .find(|camera| camera["id"] == camera_id)
        .cloned()
        .expect("guest list contains non-admin camera");
    assert_guest_redaction(&list_camera);

    let guest_get = app.get(&format!("/api/v1/cameras/{camera_id}")).await;
    assert_eq!(guest_get.status, StatusCode::OK);
    assert!(
        !guest_get.text().contains("DUMMY_"),
        "guest camera get leaked secret-bearing value"
    );
    assert_guest_redaction(&guest_get.json());

    app.shutdown().await;
}

fn write_fixture(root: &std::path::Path, relative: &str, bytes: &[u8], mtime: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    let timestamp = chrono::DateTime::parse_from_rfc3339(mtime)
        .unwrap()
        .timestamp() as u64;
    let time = UNIX_EPOCH + Duration::from_secs(timestamp);
    let file = File::options().write(true).open(&path).unwrap();
    file.set_times(FileTimes::new().set_modified(time)).unwrap();
}

fn install_fake_ffmpeg(app: &TestApp) {
    let path = app.dir.path().join("missing-ffmpeg");
    fs::write(
        &path,
        "#!/bin/sh\nfor last; do :; done\nprintf '\\377\\330\\377\\331' > \"$last\"\n",
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn deleted_admin_only_camera_media_stays_forbidden_for_guests() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;
    install_fake_ffmpeg(&app);

    let created = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras",
            &json!({
                "name": "Private Camera",
                "admin_only": true,
                "enabled": false,
                "device": "/nonexistent/video96"
            }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text());
    let private_id = created.json()["id"].as_u64().unwrap();

    let jpeg = b"\xFF\xD8\xFF\xDB\xFF\xD9";
    write_fixture(
        &app.media_root,
        "1/pictures/2026-12-30/public.jpg",
        jpeg,
        "2026-12-30T12:00:00Z",
    );
    let private_rel = format!("{private_id}/pictures/2026-12-30/private.jpg");
    write_fixture(&app.media_root, &private_rel, jpeg, "2026-12-30T12:00:00Z");

    let public_file = "/api/v1/media/file?path=1/pictures/2026-12-30/public.jpg";
    let public_thumb = "/api/v1/media/thumbnail?path=1/pictures/2026-12-30/public.jpg";
    let private_file = format!("/api/v1/media/file?path={private_rel}");
    let private_thumb = format!("/api/v1/media/thumbnail?path={private_rel}");

    let timelapse = app
        .admin_json(
            Method::POST,
            &format!("/api/v1/cameras/{private_id}/media/timelapse"),
            &json!({"date": "2026-12-30"}),
        )
        .await;
    assert_eq!(timelapse.status, StatusCode::OK, "{}", timelapse.text());
    let timelapse_url = timelapse.json()["url"].as_str().unwrap().to_owned();

    enable_guest_and_login(&mut app).await;

    // Non-admin camera media stays readable for guests.
    assert_eq!(app.get(public_file).await.status, StatusCode::OK);
    assert_eq!(app.get(public_thumb).await.status, StatusCode::OK);

    // Existing admin-only camera media and timelapse are forbidden for guests.
    assert_eq!(app.get(&private_file).await.status, StatusCode::FORBIDDEN);
    assert_eq!(app.get(&private_thumb).await.status, StatusCode::FORBIDDEN);
    assert_eq!(app.get(&timelapse_url).await.status, StatusCode::FORBIDDEN);

    // Admin can access while the camera exists and after deleting it.
    app.login_as("admin", ADMIN_PASSWORD).await;
    assert_eq!(app.get(&private_file).await.status, StatusCode::OK);
    assert_eq!(app.get(&private_thumb).await.status, StatusCode::OK);
    assert_eq!(app.get(&timelapse_url).await.status, StatusCode::OK);
    let deleted = app
        .admin_delete(&format!("/api/v1/cameras/{private_id}"))
        .await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.text());
    assert_eq!(app.get(&private_file).await.status, StatusCode::OK);
    assert_eq!(app.get(&private_thumb).await.status, StatusCode::OK);
    assert_eq!(app.get(&timelapse_url).await.status, StatusCode::OK);

    // Guests stay forbidden for retained media of the deleted camera.
    app.set_cookie(None, None);
    app.login_as("guest", GUEST_PASSWORD).await;
    assert_eq!(app.get(&private_file).await.status, StatusCode::FORBIDDEN);
    assert_eq!(app.get(&private_thumb).await.status, StatusCode::FORBIDDEN);
    assert_eq!(app.get(&timelapse_url).await.status, StatusCode::FORBIDDEN);

    app.shutdown().await;
}
