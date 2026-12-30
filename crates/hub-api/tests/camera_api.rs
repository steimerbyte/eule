#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

mod common;

use axum::http::{Method, StatusCode};
use common::{ADMIN_PASSWORD, GUEST_PASSWORD, TestApp};
use serde_json::json;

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

#[tokio::test]
async fn cameras_crud_admin_only_and_secret_preservation() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;

    let list = app.admin_get("/api/v1/cameras").await;
    assert_eq!(list.status, StatusCode::OK);
    let initial = list.json()["cameras"].as_array().unwrap().clone();
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0]["id"], 1);
    assert_eq!(initial[0]["name"], "Kamera");
    assert!(initial[0]["urls"]["snapshot_url"].as_str().is_some());
    assert!(initial[0]["state"]["online"].is_boolean());

    // validation failures
    let unknown = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras",
            &json!({"name": "Bad", "bogus": 1}),
        )
        .await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
    let invalid_res = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras",
            &json!({"name": "Bad", "resolution": "10x10"}),
        )
        .await;
    assert_eq!(invalid_res.status, StatusCode::BAD_REQUEST);

    // create admin-only camera with secrets and custom action
    let create_body = json!({
        "name": "Front Door",
        "admin_only": true,
        "enabled": false,
        "device": "/nonexistent/video99",
        "source_password": "top-secret-password",
        "resolution": "640x480",
        "actions": {
            "buttons": [
                {"id": "beep", "name": "Beep", "command": "/bin/true"},
                {"id": "bad", "name": "Bad", "command": "echo 'unterminated"}
            ]
        }
    });
    let created = app
        .admin_json(Method::POST, "/api/v1/cameras", &create_body)
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text());
    let camera = created.json();
    let camera_id = camera["id"].as_u64().unwrap();
    assert!(camera_id >= 2);
    assert_eq!(camera["name"], "Front Door");
    assert_eq!(camera["admin_only"], true);
    assert_eq!(camera["source_password_set"], true);
    assert!(!created.text().contains("top-secret-password"));
    assert!(camera.get("source_password").is_none());
    assert!(camera["urls"]["stream_url"].as_str().is_some());

    // get + state
    let got = app.admin_get(&format!("/api/v1/cameras/{camera_id}")).await;
    assert_eq!(got.status, StatusCode::OK);
    assert_eq!(got.json()["id"], camera_id);
    let state = app
        .admin_get(&format!("/api/v1/cameras/{camera_id}/state"))
        .await;
    assert_eq!(state.status, StatusCode::OK);
    assert!(state.json()["online"].is_boolean());
    assert_eq!(
        app.admin_get("/api/v1/cameras/9999").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.admin_get("/api/v1/cameras/not-a-number").await.status,
        StatusCode::BAD_REQUEST
    );

    // update preserves stored secret when incoming password is empty
    let mut update_body = create_body.clone();
    update_body["name"] = json!("Front Door Renamed");
    update_body["source_password"] = json!("");
    update_body["actions"]["buttons"] = json!([]);
    let updated = app
        .admin_json(
            Method::PUT,
            &format!("/api/v1/cameras/{camera_id}"),
            &update_body,
        )
        .await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.text());
    assert_eq!(updated.json()["name"], "Front Door Renamed");
    assert_eq!(updated.json()["source_password_set"], true);
    assert!(!updated.text().contains("top-secret-password"));

    // test endpoint on saved unsaved configs
    let test_unsaved = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/test",
            &json!({"name": "Probe", "device": "/nonexistent/video99"}),
        )
        .await;
    assert_eq!(test_unsaved.status, StatusCode::BAD_REQUEST);
    let test_saved = app.admin_post_test(&camera_id).await;
    assert_eq!(test_saved.status, StatusCode::BAD_REQUEST);

    // guest role cannot see admin-only camera
    enable_guest_and_login(&mut app).await;
    let guest_list = app.get("/api/v1/cameras").await;
    assert_eq!(guest_list.status, StatusCode::OK);
    let guest_cameras = guest_list.json()["cameras"].as_array().unwrap().clone();
    assert!(guest_cameras.iter().all(|c| c["id"] != camera_id));
    assert!(guest_cameras.iter().any(|c| c["id"] == 1));
    assert_eq!(
        app.get(&format!("/api/v1/cameras/{camera_id}"))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get(&format!("/api/v1/cameras/{camera_id}/state"))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get(&format!("/api/v1/cameras/{camera_id}/snapshot.jpg"))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/api/v1/cameras/1/snapshot.jpg?width=1")
            .await
            .status,
        StatusCode::BAD_REQUEST
    );

    // back to admin: delete
    app.login_as("admin", ADMIN_PASSWORD).await;
    let deleted = app
        .admin_delete(&format!("/api/v1/cameras/{camera_id}"))
        .await;
    assert_eq!(deleted.status, StatusCode::OK);
    assert_eq!(deleted.json()["ok"], true);
    assert_eq!(
        app.admin_get(&format!("/api/v1/cameras/{camera_id}"))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.admin_delete(&format!("/api/v1/cameras/{camera_id}"))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    app.shutdown().await;
}

impl TestApp {
    async fn admin_post_test(&self, camera_id: &u64) -> common::Resp {
        let cookie = self.cookie.clone().unwrap_or_default();
        let csrf = self.csrf.clone().unwrap_or_default();
        self.raw(
            Method::POST,
            &format!("/api/v1/cameras/{camera_id}/test"),
            None,
            None,
            &[("cookie", cookie.as_str()), ("x-csrf-token", csrf.as_str())],
        )
        .await
    }
}

#[tokio::test]
async fn actions_builtins_custom_and_validation() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;

    // custom buttons require valid command at execution time
    let created = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras",
            &json!({
                "name": "Actions",
                "enabled": false,
                "pictures": {"enabled": false},
                "actions": {"buttons": [
                    {"id": "true_cmd", "name": "True", "command": "/bin/true"},
                    {"id": "bad_cmd", "name": "Bad", "command": "echo 'unterminated"}
                ]}
            }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text());
    let camera_id = created.json()["id"].as_u64().unwrap();

    // snapshot disabled -> 400
    let snap = app
        .admin_json(
            Method::POST,
            &format!("/api/v1/cameras/{camera_id}/actions/snapshot"),
            &json!({}),
        )
        .await;
    assert_eq!(snap.status, StatusCode::BAD_REQUEST);
    assert!(
        snap.json()["error"]
            .as_str()
            .unwrap_or("")
            .contains("manual snapshots are disabled")
    );

    for action in [
        "pause",
        "resume",
        "detection_pause",
        "detection_resume",
        "detection_toggle",
    ] {
        let resp = app
            .admin_json(
                Method::POST,
                &format!("/api/v1/cameras/{camera_id}/actions/{action}"),
                &json!({}),
            )
            .await;
        assert_eq!(
            resp.status,
            StatusCode::OK,
            "action {action}: {}",
            resp.text()
        );
        assert_eq!(resp.json()["ok"], true);
    }
    // eventend on idle camera is a no-op; eventstart on offline camera is 503
    let end = app
        .admin_json(
            Method::POST,
            &format!("/api/v1/cameras/{camera_id}/actions/eventend"),
            &json!({}),
        )
        .await;
    assert_eq!(end.status, StatusCode::OK);
    let start = app
        .admin_json(
            Method::POST,
            &format!("/api/v1/cameras/{camera_id}/actions/eventstart"),
            &json!({}),
        )
        .await;
    assert_eq!(start.status, StatusCode::SERVICE_UNAVAILABLE);

    let unknown = app
        .admin_json(
            Method::POST,
            &format!("/api/v1/cameras/{camera_id}/actions/nope"),
            &json!({}),
        )
        .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);

    let custom = app
        .admin_json(
            Method::POST,
            &format!("/api/v1/cameras/{camera_id}/actions/true_cmd"),
            &json!({}),
        )
        .await;
    assert_eq!(custom.status, StatusCode::OK, "{}", custom.text());
    assert_eq!(custom.json()["ok"], true);

    let bad = app
        .admin_json(
            Method::POST,
            &format!("/api/v1/cameras/{camera_id}/actions/bad_cmd"),
            &json!({}),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    // action recorded as event
    let events = app
        .admin_get(&format!("/api/v1/cameras/{camera_id}/events?limit=10"))
        .await;
    assert_eq!(events.status, StatusCode::OK);
    let list = events.json()["events"].as_array().unwrap().clone();
    assert!(list.iter().any(|event| event["type"] == "action"
        && event["details"].as_str().unwrap_or("").contains("true_cmd")));
    let invalid_since = app
        .admin_get(&format!(
            "/api/v1/cameras/{camera_id}/events?since=not-a-date"
        ))
        .await;
    assert_eq!(invalid_since.status, StatusCode::BAD_REQUEST);

    // guest cannot trigger actions
    enable_guest_and_login(&mut app).await;
    let guest_action = app
        .admin_json(
            Method::POST,
            &format!("/api/v1/cameras/{camera_id}/actions/pause"),
            &json!({}),
        )
        .await;
    assert_eq!(guest_action.status, StatusCode::FORBIDDEN);

    // notifications test: validation + shell success
    app.login_as("admin", ADMIN_PASSWORD).await;
    let bad_service = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/notifications/test",
            &json!({"service": "bogus"}),
        )
        .await;
    assert_eq!(bad_service.status, StatusCode::BAD_REQUEST);
    let bad_webhook = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/notifications/test",
            &json!({"service": "webhook", "config": {"url": "not-a-url"}}),
        )
        .await;
    assert_eq!(bad_webhook.status, StatusCode::BAD_REQUEST);
    let unknown_field = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/notifications/test",
            &json!({"service": "webhook", "config": {"bogus": 1}}),
        )
        .await;
    assert_eq!(unknown_field.status, StatusCode::BAD_REQUEST);
    let shell_ok = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/notifications/test",
            &json!({"service": "shell", "config": {"enabled": true, "event_start": "/bin/true"}}),
        )
        .await;
    assert_eq!(shell_ok.status, StatusCode::OK, "{}", shell_ok.text());
    assert_eq!(shell_ok.json()["ok"], true);
    let shell_fail = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/notifications/test",
            &json!({"service": "shell", "config": {"enabled": true, "event_start": "/bin/false"}}),
        )
        .await;
    assert_eq!(shell_fail.status, StatusCode::BAD_REQUEST);
    app.shutdown().await;
}

#[tokio::test]
async fn offline_snapshot_and_stream_return_503() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;
    let snap = app.get("/api/v1/cameras/1/snapshot.jpg").await;
    assert_eq!(
        snap.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{}",
        snap.text()
    );
    assert!(snap.json()["error"].as_str().is_some());
    let stream = app.get("/api/v1/cameras/1/stream.mjpg").await;
    assert_eq!(
        stream.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{}",
        stream.text()
    );
    let state = app.get("/api/v1/cameras/1/state").await.json();
    assert_eq!(state["online"], false);
    assert!(state.get("last_error").is_some());
    app.shutdown().await;
}

#[tokio::test]
async fn settings_get_put_and_dump() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;

    let settings = app.admin_get("/api/v1/settings").await;
    assert_eq!(settings.status, StatusCode::OK);
    let mut body = settings.json();
    assert_eq!(body["general"]["server_name"], "Eule");

    // unknown field rejected
    let mut unknown = body.clone();
    unknown["general"]["bogus"] = json!(true);
    let resp = app
        .admin_json(Method::PUT, "/api/v1/settings", &unknown)
        .await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);

    // invalid values rejected
    let mut invalid = body.clone();
    invalid["system"]["zip_timeout_seconds"] = json!(0);
    let resp = app
        .admin_json(Method::PUT, "/api/v1/settings", &invalid)
        .await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    let mut invalid_tz = body.clone();
    invalid_tz["general"]["timezone"] = json!("Not/AZone");
    let resp = app
        .admin_json(Method::PUT, "/api/v1/settings", &invalid_tz)
        .await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);

    // valid update
    body["general"]["server_name"] = json!("Eule Test");
    body["general"]["timezone"] = json!("UTC");
    body["storage"]["cleanup_interval_hours"] = json!(24);
    let updated = app.admin_json(Method::PUT, "/api/v1/settings", &body).await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.text());
    assert_eq!(updated.json()["general"]["server_name"], "Eule Test");
    let reloaded = app.admin_get("/api/v1/settings").await.json();
    assert_eq!(reloaded["general"]["server_name"], "Eule Test");
    assert_eq!(reloaded["general"]["timezone"], "UTC");
    assert_eq!(reloaded["storage"]["cleanup_interval_hours"], 24);

    // media_root change is applied to the live media manager
    let new_media_root = app.dir.path().join("media2");
    std::fs::create_dir_all(new_media_root.join("1/pictures/2026-12-30")).unwrap();
    std::fs::write(
        new_media_root.join("1/pictures/2026-12-30/12-00-00.jpg"),
        b"newroot",
    )
    .unwrap();
    body["storage"]["media_root"] = json!(new_media_root.to_string_lossy());
    let updated = app.admin_json(Method::PUT, "/api/v1/settings", &body).await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.text());
    let file = app
        .get("/api/v1/media/file?path=1/pictures/2026-12-30/12-00-00.jpg")
        .await;
    assert_eq!(file.status, StatusCode::OK, "{}", file.text());
    assert_eq!(file.body.as_ref(), b"newroot");

    // dump: admin session only, redacted
    let dump = app.admin_get("/api/v1/settings/dump").await;
    assert_eq!(dump.status, StatusCode::OK);
    let dump_body = dump.json();
    assert!(dump_body["generated_at"].as_str().is_some());
    assert_eq!(dump_body["settings"]["general"]["server_name"], "Eule Test");
    assert!(
        dump_body["cameras"]
            .as_array()
            .is_some_and(|c| !c.is_empty())
    );
    let users = dump_body["users"].as_array().unwrap();
    assert!(users.iter().any(|user| user["username"] == "admin"
        && user["role"] == "admin"
        && user.get("password_hash").is_none()));
    assert!(dump_body["api_keys"].is_array());
    assert!(!dump.text().contains("salt"));
    assert!(!dump.text().contains("password_hash"));

    // guest and API key denied
    let created_key = app
        .admin_json(
            Method::POST,
            "/api/v1/apikeys",
            &json!({"name": "dump-test"}),
        )
        .await;
    let key = created_key.json()["key"].as_str().unwrap().to_owned();
    let api_dump = app
        .raw(
            Method::GET,
            "/api/v1/settings/dump",
            None,
            None,
            &[("x-api-key", key.as_str())],
        )
        .await;
    assert_eq!(api_dump.status, StatusCode::FORBIDDEN);
    let guest_dump = app
        .admin_json(
            Method::PUT,
            "/api/v1/auth/settings",
            &json!({
                "auth_enabled": true,
                "guest_enabled": true,
                "guest_username": "guest",
                "guest_password": GUEST_PASSWORD,
            }),
        )
        .await;
    assert_eq!(guest_dump.status, StatusCode::OK);
    app.set_cookie(None, None);
    app.login_as("guest", GUEST_PASSWORD).await;
    assert_eq!(
        app.get("/api/v1/settings/dump").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.admin_json(Method::PUT, "/api/v1/settings", &reloaded)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    app.shutdown().await;
}

#[tokio::test]
async fn backup_download_and_restore_safety() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;

    // create an API key to prove restore keeps auth state
    let created_key = app
        .admin_json(Method::POST, "/api/v1/apikeys", &json!({"name": "persist"}))
        .await;
    let key = created_key.json()["key"].as_str().unwrap().to_owned();

    let backup = app
        .admin_json(Method::POST, "/api/v1/backup", &json!({}))
        .await;
    assert_eq!(backup.status, StatusCode::OK, "{}", backup.text());
    assert_eq!(
        backup.header("content-type").as_deref(),
        Some("application/gzip")
    );
    let disposition = backup.header("content-disposition").unwrap_or_default();
    assert!(disposition.starts_with("attachment; filename=\"camera-hub-backup-"));
    assert!(disposition.ends_with(".tar.gz\""));

    // inspect archive members
    let decoder = flate2::read::GzDecoder::new(backup.body.as_ref());
    let mut archive = tar::Archive::new(decoder);
    let mut names = Vec::new();
    for entry in archive.entries().unwrap() {
        let entry = entry.unwrap();
        names.push(entry.path().unwrap().to_string_lossy().into_owned());
    }
    names.sort();
    assert_eq!(names, vec!["cameras.json", "settings.json"]);

    // API key cannot download or restore backups
    let api_backup = app
        .raw(
            Method::POST,
            "/api/v1/backup",
            None,
            None,
            &[("x-api-key", key.as_str())],
        )
        .await;
    assert_eq!(api_backup.status, StatusCode::FORBIDDEN);

    // build valid modified restore archive
    let current_settings = app.admin_get("/api/v1/settings").await.json();
    let mut restored_settings = current_settings.clone();
    restored_settings["general"]["server_name"] = json!("Restored Hub");
    let restored_cameras = json!([
        {"id": 1, "name": "Kamera", "enabled": false},
        {"id": 5, "name": "Restored Cam", "enabled": false}
    ]);
    let valid_archive = build_archive(&[
        (
            "settings.json",
            &serde_json::to_vec(&restored_settings).unwrap(),
            false,
        ),
        (
            "cameras.json",
            &serde_json::to_vec(&restored_cameras).unwrap(),
            false,
        ),
    ]);
    let restored = app
        .admin_raw_body(
            Method::POST,
            "/api/v1/backup/restore",
            valid_archive,
            "application/gzip",
        )
        .await;
    assert_eq!(restored.status, StatusCode::OK, "{}", restored.text());
    assert_eq!(restored.json()["ok"], true);
    assert_eq!(
        app.admin_get("/api/v1/settings").await.json()["general"]["server_name"],
        "Restored Hub"
    );
    let cameras = app.admin_get("/api/v1/cameras").await.json()["cameras"]
        .as_array()
        .unwrap()
        .clone();
    assert!(
        cameras
            .iter()
            .any(|c| c["id"] == 5 && c["name"] == "Restored Cam")
    );
    // API key + session survive restore
    let after_restore = app
        .raw(
            Method::GET,
            "/api/v1/settings",
            None,
            None,
            &[("x-api-key", key.as_str())],
        )
        .await;
    assert_eq!(after_restore.status, StatusCode::OK);
    assert_eq!(
        app.admin_get("/api/v1/me").await.json()["authenticated"],
        true
    );

    // malicious/unsafe archives rejected and state unchanged
    let cases: Vec<(&str, Vec<u8>)> = vec![
        (
            "traversal member",
            build_archive(&[("../evil.json", b"{}", false)]),
        ),
        (
            "unknown member",
            build_archive(&[("foo.txt", b"{}", false)]),
        ),
        (
            "symlink member",
            build_archive(&[("settings.json", b"", true)]),
        ),
        (
            "invalid settings json",
            build_archive(&[("settings.json", b"{not json", false)]),
        ),
        (
            "unknown settings field",
            build_archive(&[("settings.json", br#"{"general":{"bogus":1}}"#, false)]),
        ),
        (
            "duplicate members",
            build_archive(&[
                ("settings.json", b"{}", false),
                ("settings.json", b"{}", false),
            ]),
        ),
        (
            "duplicate camera ids",
            build_archive(&[(
                "cameras.json",
                br#"[{"id":2,"name":"A"},{"id":2,"name":"B"}]"#,
                false,
            )]),
        ),
        ("empty archive", build_archive(&[])),
    ];
    for (label, bytes) in cases {
        let resp = app
            .admin_raw_body(
                Method::POST,
                "/api/v1/backup/restore",
                bytes,
                "application/gzip",
            )
            .await;
        assert_eq!(
            resp.status,
            StatusCode::BAD_REQUEST,
            "case {label}: {}",
            resp.text()
        );
    }
    assert_eq!(
        app.admin_get("/api/v1/settings").await.json()["general"]["server_name"],
        "Restored Hub"
    );
    assert_eq!(
        app.admin_get("/api/v1/settings/dump").await.status,
        StatusCode::OK
    );

    // oversize body
    let huge = vec![b'a'; 8 * 1024 * 1024 + 1];
    let resp = app
        .admin_raw_body(
            Method::POST,
            "/api/v1/backup/restore",
            huge,
            "application/gzip",
        )
        .await;
    assert_eq!(resp.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        app.admin_get("/api/v1/settings").await.json()["general"]["server_name"],
        "Restored Hub"
    );
    let _ = ADMIN_PASSWORD;
    app.shutdown().await;
}

fn build_archive(members: &[(&str, &[u8], bool)]) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    {
        let mut builder = tar::Builder::new(&mut gz);
        for (name, data, symlink) in members {
            let mut header = tar::Header::new_gnu();
            if header.set_path(name).is_err() {
                let gnu = header.as_gnu_mut().unwrap();
                gnu.name.fill(0);
                gnu.name[..name.len()].copy_from_slice(name.as_bytes());
            }
            if *symlink {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_link_name("/etc/passwd").unwrap();
                header.set_size(0);
            } else {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_size(data.len() as u64);
            }
            header.set_mode(0o644);
            header.set_mtime(0);
            header.set_cksum();
            let data_to_write: &[u8] = if *symlink { &[] } else { data };
            builder.append(&header, data_to_write).unwrap();
        }
        builder.into_inner().unwrap();
    }
    gz.finish().unwrap()
}
