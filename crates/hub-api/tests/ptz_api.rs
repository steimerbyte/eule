#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

mod common;

use std::io::Read;

use axum::http::{Method, StatusCode};
use common::{ADMIN_PASSWORD, GUEST_PASSWORD, TestApp};
use serde_json::{Value, json};

const FAKE_V4L2_SCRIPT: &str = r#"#!/bin/sh
case "$*" in
  *--list-ctrls*)
    printf '%s\n' \
      'pan_absolute 0x009a0908 (int) : min=-54000 max=54000 step=3600 default=0 value=0' \
      'tilt_absolute 0x009a0909 (int) : min=-36000 max=36000 step=3600 default=0 value=0' \
      'zoom_absolute 0x009a090a (int) : min=100 max=500 step=1 default=100 value=100'
    ;;
  *) exit 0 ;;
esac
"#;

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
async fn ptz_endpoint_validation_auth_and_not_found() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;

    let anon = app
        .json_raw(
            Method::POST,
            "/api/v1/cameras/1/ptz",
            &json!({"action": "detect"}),
            &[],
        )
        .await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED, "{}", anon.text());

    let cookie = app.cookie.clone().unwrap_or_default();
    let no_csrf = app
        .raw(
            Method::POST,
            "/api/v1/cameras/1/ptz",
            Some(serde_json::to_vec(&json!({"action": "detect"})).unwrap()),
            Some("application/json"),
            &[("cookie", cookie.as_str())],
        )
        .await;
    assert_eq!(no_csrf.status, StatusCode::FORBIDDEN, "{}", no_csrf.text());

    let wrong_type = app
        .admin_raw_body(
            Method::POST,
            "/api/v1/cameras/1/ptz",
            b"{\"action\":\"detect\"}".to_vec(),
            "text/plain",
        )
        .await;
    assert_eq!(wrong_type.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

    for body in [
        json!({"action": "zoom"}),
        json!({}),
        json!({"action": "stop", "speed": 1}),
        json!({"action": "move", "pan": 1.01}),
        json!({"action": "move", "tilt": -1.01}),
        json!({"action": "move", "zoom": 2}),
    ] {
        let resp = app
            .admin_json(Method::POST, "/api/v1/cameras/1/ptz", &body)
            .await;
        assert_eq!(
            resp.status,
            StatusCode::BAD_REQUEST,
            "body {body}: {}",
            resp.text()
        );
    }
    for raw in [
        r#"{"action":"move","pan":1e999}"#,
        r#"{"action":"move","pan":NaN}"#,
    ] {
        let resp = app
            .admin_raw_body(
                Method::POST,
                "/api/v1/cameras/1/ptz",
                raw.as_bytes().to_vec(),
                "application/json",
            )
            .await;
        assert_eq!(
            resp.status,
            StatusCode::BAD_REQUEST,
            "raw {raw}: {}",
            resp.text()
        );
    }

    let missing = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/9999/ptz",
            &json!({"action": "detect"}),
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    let bad_id = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/nope/ptz",
            &json!({"action": "detect"}),
        )
        .await;
    assert_eq!(bad_id.status, StatusCode::BAD_REQUEST);

    enable_guest_and_login(&mut app).await;
    let guest = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/ptz",
            &json!({"action": "detect"}),
        )
        .await;
    assert_eq!(guest.status, StatusCode::FORBIDDEN, "{}", guest.text());
    app.shutdown().await;
}

#[tokio::test]
async fn ptz_detect_state_unavailable_and_disabled() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;

    let detect = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/ptz",
            &json!({"action": "detect"}),
        )
        .await;
    assert_eq!(detect.status, StatusCode::OK, "{}", detect.text());
    let body = detect.json();
    assert_eq!(body["ok"], true);
    assert_eq!(body["ptz"]["detected"], true);
    assert_eq!(body["ptz"]["available"], false);
    assert_eq!(body["ptz"]["protocol"], Value::Null);
    assert!(
        body["ptz"]["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert!(body["ptz"]["detected_at"].as_str().is_some());

    let state = app.admin_get("/api/v1/cameras/1/state").await;
    assert_eq!(state.status, StatusCode::OK);
    assert_eq!(state.json()["ptz"], body["ptz"]);

    let list = app.admin_get("/api/v1/cameras").await.json();
    let camera = &list["cameras"][0];
    assert_eq!(camera["state"]["ptz"], body["ptz"]);
    assert_eq!(camera["ptz"]["enabled"], true);
    assert_eq!(camera["ptz"]["password_set"], false);

    for request in [
        json!({"action": "move", "pan": 0.5}),
        json!({"action": "stop"}),
    ] {
        let resp = app
            .admin_json(Method::POST, "/api/v1/cameras/1/ptz", &request)
            .await;
        assert_eq!(
            resp.status,
            StatusCode::CONFLICT,
            "request {request}: {}",
            resp.text()
        );
        assert!(
            resp.json()["error"]
                .as_str()
                .is_some_and(|error| error.contains("ptz not available"))
        );
    }

    let update = app
        .admin_json(
            Method::PUT,
            "/api/v1/cameras/1",
            &json!({"ptz": {"enabled": false}}),
        )
        .await;
    assert_eq!(update.status, StatusCode::OK, "{}", update.text());
    let disabled = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/ptz",
            &json!({"action": "detect"}),
        )
        .await;
    assert_eq!(disabled.status, StatusCode::OK, "{}", disabled.text());
    let disabled_body = disabled.json();
    assert_eq!(disabled_body["ptz"]["detected"], true);
    assert_eq!(disabled_body["ptz"]["available"], false);
    assert_eq!(disabled_body["ptz"]["reason"], "PTZ deaktiviert");
    app.shutdown().await;
}

#[tokio::test]
async fn ptz_v4l2_fake_tool_detect_move_stop() {
    let mut app = TestApp::new_with_v4l2_ctl(FAKE_V4L2_SCRIPT).await;
    app.setup_admin().await;

    let detect = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras/1/ptz",
            &json!({"action": "detect"}),
        )
        .await;
    assert_eq!(detect.status, StatusCode::OK, "{}", detect.text());
    let body = detect.json();
    assert_eq!(body["ok"], true);
    assert_eq!(body["ptz"]["available"], true);
    assert_eq!(body["ptz"]["detected"], true);
    assert_eq!(body["ptz"]["protocol"], "v4l2");
    assert_eq!(body["ptz"]["reason"], Value::Null);

    for request in [
        json!({"action": "move", "pan": 1.0, "tilt": -1.0, "zoom": 0.5}),
        json!({"action": "move"}),
        json!({"action": "move", "pan": 0.0, "tilt": 0.0, "zoom": 0.0}),
        json!({"action": "stop"}),
    ] {
        let resp = app
            .admin_json(Method::POST, "/api/v1/cameras/1/ptz", &request)
            .await;
        assert_eq!(
            resp.status,
            StatusCode::OK,
            "request {request}: {}",
            resp.text()
        );
        let json = resp.json();
        assert_eq!(json["ok"], true);
        assert_eq!(json["ptz"]["available"], true);
        assert_eq!(json["ptz"]["protocol"], "v4l2");
    }

    let state = app.admin_get("/api/v1/cameras/1/state").await.json();
    assert_eq!(state["ptz"]["available"], true);
    assert_eq!(state["ptz"]["protocol"], "v4l2");
    app.shutdown().await;
}

#[tokio::test]
async fn ptz_settings_validation_secret_preservation_and_guest_redaction() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;

    let ptz_camera = json!({
        "name": "PTZ Cam",
        "source_username": "source-user",
        "source_password": "source-secret",
        "ptz": {
            "enabled": true,
            "device_url": "http://192.0.2.50/onvif/device_service",
            "profile_token": "profile-1",
            "username": "ptz-user",
            "password": "ptz-secret",
        }
    });
    let updated = app
        .admin_json(Method::PUT, "/api/v1/cameras/1", &ptz_camera)
        .await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.text());
    let updated_json = updated.json();
    assert_eq!(
        updated_json["ptz"],
        json!({
            "enabled": true,
            "device_url": "http://192.0.2.50/onvif/device_service",
            "profile_token": "profile-1",
            "username": "ptz-user",
            "password_set": true,
        })
    );
    let updated_text = updated.text();
    assert!(!updated_text.contains("ptz-secret"));
    assert!(!updated_text.contains("source-secret"));

    // empty ptz.password preserves the stored secret
    let mut preserved_body = ptz_camera.clone();
    preserved_body["ptz"]["password"] = json!("");
    let preserved = app
        .admin_json(Method::PUT, "/api/v1/cameras/1", &preserved_body)
        .await;
    assert_eq!(preserved.status, StatusCode::OK, "{}", preserved.text());
    assert_eq!(preserved.json()["ptz"]["password_set"], true);
    assert!(!preserved.text().contains("ptz-secret"));

    for invalid in [
        json!({"ptz": {"device_url": "ftp://192.0.2.50/onvif"}}),
        json!({"ptz": {"bogus": true}}),
    ] {
        let resp = app
            .admin_json(Method::PUT, "/api/v1/cameras/1", &invalid)
            .await;
        assert_eq!(
            resp.status,
            StatusCode::BAD_REQUEST,
            "body {invalid}: {}",
            resp.text()
        );
    }

    enable_guest_and_login(&mut app).await;
    let guest_camera = app.get("/api/v1/cameras/1").await;
    assert_eq!(guest_camera.status, StatusCode::OK);
    assert_eq!(
        guest_camera.json()["ptz"],
        json!({
            "enabled": false,
            "device_url": "",
            "profile_token": "",
            "username": "",
            "password_set": false,
        })
    );
    let guest_text = guest_camera.text();
    assert!(!guest_text.contains("192.0.2.50"));
    assert!(!guest_text.contains("ptz-secret"));
    assert!(!guest_text.contains("source-secret"));

    let guest_list = app.get("/api/v1/cameras").await;
    assert_eq!(guest_list.status, StatusCode::OK);
    let guest_cameras = guest_list.json();
    let guest_entry = &guest_cameras["cameras"][0];
    assert_eq!(guest_entry["ptz"]["device_url"], "");
    assert_eq!(guest_entry["ptz"]["username"], "");
    assert_eq!(guest_entry["ptz"]["profile_token"], "");
    assert_eq!(guest_entry["ptz"]["password_set"], false);

    let guest_state = app.get("/api/v1/cameras/1/state").await;
    assert_eq!(guest_state.status, StatusCode::OK);
    assert!(guest_state.json()["ptz"].is_object());

    login_admin(&mut app).await;
    let created = app
        .admin_json(
            Method::POST,
            "/api/v1/cameras",
            &json!({"name": "Legacy Camera", "enabled": false}),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text());
    assert_eq!(
        created.json()["ptz"],
        json!({
            "enabled": true,
            "device_url": "",
            "profile_token": "",
            "username": "",
            "password_set": false,
        })
    );

    // omitting the ptz block resets non-secret fields but preserves the password
    let legacy = app
        .admin_json(
            Method::PUT,
            "/api/v1/cameras/1",
            &json!({"name": "Legacy Camera"}),
        )
        .await;
    assert_eq!(legacy.status, StatusCode::OK, "{}", legacy.text());
    assert_eq!(
        legacy.json()["ptz"],
        json!({
            "enabled": true,
            "device_url": "",
            "profile_token": "",
            "username": "",
            "password_set": true,
        })
    );
    app.shutdown().await;
}

#[tokio::test]
async fn ptz_backup_roundtrip_and_legacy_camera_defaults() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;

    let updated = app
        .admin_json(
            Method::PUT,
            "/api/v1/cameras/1",
            &json!({
                "name": "PTZ Cam",
                "ptz": {
                    "enabled": true,
                    "device_url": "http://192.0.2.50/onvif/device_service",
                    "profile_token": "profile-1",
                    "username": "ptz-user",
                    "password": "ptz-secret",
                }
            }),
        )
        .await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.text());

    let backup = app
        .admin_json(Method::POST, "/api/v1/backup", &json!({}))
        .await;
    assert_eq!(backup.status, StatusCode::OK, "{}", backup.text());
    let archive_bytes = backup.body.to_vec();
    let decoder = flate2::read::GzDecoder::new(archive_bytes.as_slice());
    let mut archive = tar::Archive::new(decoder);
    let mut cameras_json: Option<Value> = None;
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        if entry.path().unwrap().to_string_lossy() == "cameras.json" {
            let mut buffer = Vec::new();
            entry.read_to_end(&mut buffer).unwrap();
            cameras_json = Some(serde_json::from_slice(&buffer).unwrap());
        }
    }
    let cameras_json = cameras_json.expect("cameras.json in backup");
    let backed_up = cameras_json
        .as_array()
        .unwrap()
        .iter()
        .find(|camera| camera["id"] == 1)
        .unwrap();
    assert_eq!(
        backed_up["ptz"]["device_url"],
        "http://192.0.2.50/onvif/device_service"
    );
    assert_eq!(backed_up["ptz"]["profile_token"], "profile-1");
    assert_eq!(backed_up["ptz"]["username"], "ptz-user");
    assert_eq!(backed_up["ptz"]["password"], "ptz-secret");

    let restored = app
        .admin_raw_body(
            Method::POST,
            "/api/v1/backup/restore",
            archive_bytes,
            "application/gzip",
        )
        .await;
    assert_eq!(restored.status, StatusCode::OK, "{}", restored.text());
    let restored_camera = app.admin_get("/api/v1/cameras/1").await.json();
    assert_eq!(
        restored_camera["ptz"]["device_url"],
        "http://192.0.2.50/onvif/device_service"
    );
    assert_eq!(restored_camera["ptz"]["password_set"], true);

    let legacy_archive = build_cameras_archive(&json!([
        {"id": 7, "name": "Legacy Cam", "enabled": false}
    ]));
    let restored = app
        .admin_raw_body(
            Method::POST,
            "/api/v1/backup/restore",
            legacy_archive,
            "application/gzip",
        )
        .await;
    assert_eq!(restored.status, StatusCode::OK, "{}", restored.text());
    let legacy_camera = app.admin_get("/api/v1/cameras/7").await;
    assert_eq!(legacy_camera.status, StatusCode::OK);
    let legacy_json = legacy_camera.json();
    assert_eq!(
        legacy_json["ptz"],
        json!({
            "enabled": true,
            "device_url": "",
            "profile_token": "",
            "username": "",
            "password_set": false,
        })
    );
    assert!(legacy_json["state"]["ptz"].is_object());
    app.shutdown().await;
}

fn build_cameras_archive(cameras: &Value) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    {
        let mut builder = tar::Builder::new(&mut gz);
        let data = serde_json::to_vec(cameras).unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(data.len() as u64);
        header.set_mode(0o600);
        header.set_mtime(0);
        header.set_path("cameras.json").unwrap();
        header.set_cksum();
        builder.append(&header, data.as_slice()).unwrap();
        builder.into_inner().unwrap();
    }
    gz.finish().unwrap()
}

#[tokio::test]
async fn ptz_openapi_documents_endpoint_and_schemas() {
    let app = TestApp::new().await;
    let resp = app.get_anon("/api/v1/openapi.json").await;
    assert_eq!(resp.status, StatusCode::OK);
    let doc = resp.json();
    let post = &doc["paths"]["/api/v1/cameras/{id}/ptz"]["post"];
    assert!(post.is_object(), "missing POST /cameras/{{id}}/ptz");
    for status in ["200", "400", "401", "403", "404", "409", "415", "502"] {
        assert!(
            post["responses"].get(status).is_some(),
            "missing response {status}"
        );
    }
    assert_eq!(
        post["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/PtzRequest"
    );
    let schemas = &doc["components"]["schemas"];
    for name in [
        "PtzRequest",
        "PtzResponse",
        "PtzCapability",
        "PtzSettings",
        "PtzSettingsPublic",
    ] {
        assert!(schemas.get(name).is_some(), "missing schema {name}");
    }
    assert_eq!(
        schemas["CameraState"]["properties"]["ptz"]["$ref"],
        "#/components/schemas/PtzCapability"
    );
    assert_eq!(
        schemas["CameraConfig"]["properties"]["ptz"]["$ref"],
        "#/components/schemas/PtzSettings"
    );
    assert_eq!(
        schemas["CameraPublic"]["properties"]["ptz"]["$ref"],
        "#/components/schemas/PtzSettingsPublic"
    );
    app.shutdown().await;
}
