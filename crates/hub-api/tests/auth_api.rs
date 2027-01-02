#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

mod common;

use std::os::unix::fs::PermissionsExt;

use axum::http::{Method, StatusCode};
use common::{ADMIN_PASSWORD, GUEST_PASSWORD, TestApp};
use serde_json::{Value, json};

#[tokio::test]
async fn health_manifest_openapi_and_security_headers() {
    let app = TestApp::new().await;
    let health = app.get_anon("/api/v1/health").await;
    assert_eq!(health.status, StatusCode::OK);
    let body = health.json();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["ok"], true);
    assert_eq!(body["name"], "Eule");
    assert!(body["version"].as_str().is_some_and(|v| !v.is_empty()));
    let csp = health.header("content-security-policy").unwrap_or_default();
    assert!(csp.contains("default-src 'self'"));
    assert!(csp.contains("script-src 'self'"));
    assert!(csp.contains("style-src 'self' 'unsafe-inline'"));
    assert!(csp.contains("connect-src 'self' ws: wss:"));
    assert!(csp.contains("frame-ancestors 'none'"));
    assert_eq!(
        health.header("permissions-policy").as_deref(),
        Some("camera=(), microphone=(self), geolocation=()")
    );
    assert!(health.header("strict-transport-security").is_none());
    assert_eq!(
        health.header("x-content-type-options").as_deref(),
        Some("nosniff")
    );
    assert_eq!(
        health.header("referrer-policy").as_deref(),
        Some("strict-origin-when-cross-origin")
    );
    assert_eq!(health.header("x-frame-options").as_deref(), Some("DENY"));

    let manifest = app.get_anon("/api/v1/manifest").await;
    assert_eq!(manifest.status, StatusCode::OK);
    let manifest_body = manifest.json();
    assert_eq!(manifest_body["name"], "Eule");
    assert_eq!(manifest_body["short_name"], "Eule");
    assert_eq!(manifest_body["background_color"], "#081426");
    assert_eq!(manifest_body["theme_color"], "#0d1b33");
    assert!(
        manifest_body["icons"]
            .as_array()
            .is_some_and(|icons| icons.iter().any(|icon| icon["src"] == "/favicon.svg"))
    );

    let openapi = app.get_anon("/api/v1/openapi.json").await;
    assert_eq!(openapi.status, StatusCode::OK);
    let doc = openapi.json();
    assert_eq!(doc["openapi"], "3.0.3");
    assert_eq!(doc["info"]["title"], "Eule API");
    assert!(
        doc["info"]["description"]
            .as_str()
            .is_some_and(|description| description.contains("Eule"))
    );
    let paths = doc["paths"].as_object().unwrap();
    for path in [
        "/api/v1/health",
        "/api/v1/setup",
        "/api/v1/cameras",
        "/api/v1/cameras/{id}/snapshot.jpg",
        "/api/v1/media/file",
        "/api/v1/backup/restore",
        "/api/v1/logs/{name}",
    ] {
        assert!(paths.contains_key(path), "missing openapi path {path}");
    }
    app.shutdown().await;
}

#[tokio::test]
async fn setup_flow_token_file_and_guards() {
    let mut app = TestApp::new().await;
    let mode = std::fs::metadata(&app.setup_token_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "setup token file must be 0600");
    assert!(!app.setup_token.is_empty(), "setup token must be generated");
    let status_resp = app.get_anon("/api/v1/setup/status").await;
    assert_eq!(status_resp.status, StatusCode::OK);
    assert_eq!(status_resp.json()["setup_required"], true);

    let guarded = app.get_anon("/api/v1/cameras").await;
    assert_eq!(guarded.status, StatusCode::UNAUTHORIZED);
    assert_eq!(guarded.json()["error"], "setup required");

    let bad_token = app
        .json_raw(
            Method::POST,
            "/api/v1/setup",
            &json!({"token": "wrong-token", "username": "admin", "password": ADMIN_PASSWORD}),
            &[],
        )
        .await;
    assert_eq!(bad_token.status, StatusCode::FORBIDDEN);

    let weak = app
        .json_raw(
            Method::POST,
            "/api/v1/setup",
            &json!({"token": app.setup_token.clone(), "username": "admin", "password": "short"}),
            &[],
        )
        .await;
    assert_eq!(weak.status, StatusCode::BAD_REQUEST);

    let setup_body = json!({
        "token": app.setup_token.clone(),
        "username": "admin",
        "password": ADMIN_PASSWORD,
    });
    let ok = app
        .json_raw(Method::POST, "/api/v1/setup", &setup_body, &[])
        .await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.text());
    let set_cookie = ok.header("set-cookie").unwrap_or_default();
    assert!(set_cookie.contains("hub_session="));
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));
    assert!(set_cookie.contains("Path=/"));
    let body = ok.json();
    assert_eq!(body["authenticated"], true);
    assert_eq!(body["auth_enabled"], true);
    assert_eq!(body["setup_required"], false);
    assert_eq!(body["user"]["username"], "admin");
    assert_eq!(body["user"]["role"], "admin");
    assert!(
        body["csrf_token"]
            .as_str()
            .is_some_and(|token| !token.is_empty())
    );
    assert!(
        !app.setup_token_path.exists(),
        "setup token file should be removed after setup"
    );
    app.capture_session(&ok);

    let second = app
        .json_raw(Method::POST, "/api/v1/setup", &setup_body, &[])
        .await;
    assert_eq!(second.status, StatusCode::CONFLICT);

    let status_after = app.get_anon("/api/v1/setup/status").await;
    assert_eq!(status_after.json()["setup_required"], false);
    assert_eq!(status_after.json()["auth_enabled"], true);

    let me_cookie = app.get("/api/v1/me").await;
    assert_eq!(me_cookie.status, StatusCode::OK);
    let me = me_cookie.json();
    assert_eq!(me["authenticated"], true);
    assert_eq!(me["auth_enabled"], true);
    assert_eq!(me["setup_required"], false);
    assert_eq!(me["user"]["username"], "admin");
    assert_eq!(me["user"]["role"], "admin");
    assert_eq!(
        me["user"]["capabilities"]["manage_settings"],
        Value::Bool(true)
    );
    assert_eq!(
        me["user"]["capabilities"]["view_cameras"],
        Value::Bool(true)
    );
    assert!(
        me["user"]["capabilities"]
            .as_object()
            .is_some_and(|caps| !caps.contains_key("password_hash"))
    );
    assert!(
        me["csrf_token"]
            .as_str()
            .is_some_and(|token| token.len() >= 16)
    );

    let me_anon = app.get_anon("/api/v1/me").await;
    assert_eq!(me_anon.status, StatusCode::OK);
    assert_eq!(me_anon.json()["authenticated"], false);
    assert!(me_anon.json()["user"].is_null());
    assert!(me_anon.json()["csrf_token"].is_null());
    app.shutdown().await;
}

#[tokio::test]
async fn login_logout_csrf_guest_role_and_password_change() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;
    let admin_cookie = app.cookie.clone().unwrap();
    let admin_csrf = app.csrf.clone().unwrap();

    app.set_cookie(None, None);
    let wrong = app.login("admin", "wrong-password").await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    let right = app.login("admin", ADMIN_PASSWORD).await;
    assert_eq!(right.status, StatusCode::OK);
    app.capture_session(&right);

    // logout requires CSRF token for cookie sessions
    let no_csrf = app
        .raw(
            Method::POST,
            "/api/v1/auth/logout",
            None,
            None,
            &[("cookie", app.cookie.clone().unwrap().as_str())],
        )
        .await;
    assert_eq!(no_csrf.status, StatusCode::FORBIDDEN);
    assert_eq!(no_csrf.json()["error"], "invalid csrf token");

    let wrong_csrf = app
        .raw(
            Method::POST,
            "/api/v1/auth/logout",
            None,
            None,
            &[
                ("cookie", app.cookie.clone().unwrap().as_str()),
                ("x-csrf-token", "definitely-wrong"),
            ],
        )
        .await;
    assert_eq!(wrong_csrf.status, StatusCode::FORBIDDEN);

    let logout = app
        .admin_json(Method::POST, "/api/v1/auth/logout", &json!({}))
        .await;
    assert_eq!(logout.status, StatusCode::OK);
    assert_eq!(logout.json()["ok"], true);
    let cleared = logout.header("set-cookie").unwrap_or_default();
    assert!(cleared.contains("hub_session="));
    assert!(cleared.contains("Max-Age=0"));
    let me_after_logout = app.get("/api/v1/me").await;
    assert_eq!(me_after_logout.json()["authenticated"], false);

    // admin re-login and configure guest
    app.login_as("admin", ADMIN_PASSWORD).await;
    let settings_before = app.admin_get("/api/v1/auth/settings").await;
    assert_eq!(settings_before.status, StatusCode::OK);
    assert_eq!(settings_before.json()["guest_enabled"], false);

    let enable_guest = json!({
        "auth_enabled": true,
        "guest_enabled": true,
        "guest_username": "guest",
        "guest_password": GUEST_PASSWORD,
    });
    let put = app
        .admin_json(Method::PUT, "/api/v1/auth/settings", &enable_guest)
        .await;
    assert_eq!(put.status, StatusCode::OK, "{}", put.text());
    assert_eq!(put.json()["guest_enabled"], true);
    assert_eq!(put.json()["guest_password_set"], true);
    assert!(!put.text().contains(GUEST_PASSWORD));

    app.set_cookie(None, None);
    app.login_as("guest", GUEST_PASSWORD).await;
    let guest_csrf = app.csrf.clone().unwrap();
    let me = app.get("/api/v1/me").await.json();
    assert_eq!(me["user"]["role"], "guest");
    assert_eq!(me["user"]["capabilities"]["view_cameras"], true);
    assert_eq!(me["user"]["capabilities"]["manage_settings"], false);
    assert_eq!(me["user"]["capabilities"]["control_cameras"], false);
    assert_eq!(me["user"]["capabilities"]["backup_restore"], false);

    // guest role boundaries
    assert_eq!(app.get("/api/v1/cameras").await.status, StatusCode::OK);
    assert_eq!(
        app.get("/api/v1/settings").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(app.get("/api/v1/logs").await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        app.admin_json(Method::PUT, "/api/v1/settings", &json!({}))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.admin_json(Method::POST, "/api/v1/cameras", &json!({"name": "nope"}))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.admin_json(Method::POST, "/api/v1/apikeys", &json!({"name": "nope"}))
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    // guest can change own password
    let guest_change = app
        .admin_json(
            Method::POST,
            "/api/v1/auth/password",
            &json!({"current_password": "wrong", "new_password": "new-guest-password-456"}),
        )
        .await;
    assert_eq!(guest_change.status, StatusCode::FORBIDDEN);
    let guest_change = app
        .admin_json(
            Method::POST,
            "/api/v1/auth/password",
            &json!({"current_password": GUEST_PASSWORD, "new_password": "new-guest-password-456"}),
        )
        .await;
    assert_eq!(
        guest_change.status,
        StatusCode::OK,
        "{}",
        guest_change.text()
    );
    assert!(guest_csrf.len() >= 16);

    app.set_cookie(None, None);
    assert_eq!(
        app.login("guest", GUEST_PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
    app.login_as("guest", "new-guest-password-456").await;

    // admin disables auth: requires current_password confirmation
    app.set_cookie(Some(admin_cookie), Some(admin_csrf));
    let disable_missing = json!({
        "auth_enabled": false,
        "guest_enabled": true,
        "guest_username": "guest",
    });
    let resp = app
        .admin_json(Method::PUT, "/api/v1/auth/settings", &disable_missing)
        .await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    let disable_wrong = json!({
        "auth_enabled": false,
        "guest_enabled": true,
        "guest_username": "guest",
        "current_password": "nope",
    });
    let resp = app
        .admin_json(Method::PUT, "/api/v1/auth/settings", &disable_wrong)
        .await;
    assert_eq!(resp.status, StatusCode::FORBIDDEN);
    let disable_ok = json!({
        "auth_enabled": false,
        "guest_enabled": true,
        "guest_username": "guest",
        "current_password": ADMIN_PASSWORD,
    });
    let resp = app
        .admin_json(Method::PUT, "/api/v1/auth/settings", &disable_ok)
        .await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    assert_eq!(resp.json()["auth_enabled"], false);

    // anonymous becomes admin when auth disabled
    let me = app.get_anon("/api/v1/me").await;
    assert_eq!(me.status, StatusCode::OK);
    let me_body = me.json();
    assert_eq!(me_body["authenticated"], true);
    assert_eq!(me_body["auth_enabled"], false);
    assert_eq!(me_body["user"]["username"], "anonymous");
    assert_eq!(me_body["user"]["role"], "admin");
    assert!(me_body["csrf_token"].is_null());
    assert_eq!(
        app.get_anon("/api/v1/settings").await.status,
        StatusCode::OK
    );

    // re-enable auth anonymously while auth is off
    let enable_again = json!({
        "auth_enabled": true,
        "guest_enabled": true,
        "guest_username": "guest",
    });
    let resp = app
        .json_raw(Method::PUT, "/api/v1/auth/settings", &enable_again, &[])
        .await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    assert_eq!(resp.json()["auth_enabled"], true);
    let me_anon = app.get_anon("/api/v1/me").await;
    assert_eq!(me_anon.json()["authenticated"], false);
    assert_eq!(
        app.get_anon("/api/v1/settings").await.status,
        StatusCode::UNAUTHORIZED
    );
    app.shutdown().await;
}

#[tokio::test]
async fn api_keys_work_for_admin_but_not_restricted_endpoints() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;

    let create = app
        .admin_json(
            Method::POST,
            "/api/v1/apikeys",
            &json!({"name": "integration"}),
        )
        .await;
    assert_eq!(create.status, StatusCode::CREATED, "{}", create.text());
    let created = create.json();
    let key = created["key"].as_str().unwrap().to_owned();
    let key_id = created["id"].as_str().unwrap().to_owned();
    assert!(key.starts_with("ch_"), "api key should have ch_ prefix");
    assert!(key_id.len() >= 8);

    let list = app.admin_get("/api/v1/apikeys").await;
    assert_eq!(list.status, StatusCode::OK);
    let keys = list.json()["api_keys"].as_array().unwrap().clone();
    assert!(keys.iter().any(|k| k["id"] == key_id.as_str()));
    assert!(
        !list.text().contains(&key),
        "key hash/plaintext must not be listed"
    );

    // Bearer auth
    let bearer = format!("Bearer {key}");
    let resp = app
        .raw(
            Method::GET,
            "/api/v1/settings",
            None,
            None,
            &[("authorization", bearer.as_str())],
        )
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    // X-API-Key auth
    let resp = app
        .raw(
            Method::GET,
            "/api/v1/system/stats",
            None,
            None,
            &[("x-api-key", key.as_str())],
        )
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    let me = app
        .raw(
            Method::GET,
            "/api/v1/me",
            None,
            None,
            &[("x-api-key", key.as_str())],
        )
        .await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.json()["authenticated"], true);
    assert_eq!(me.json()["user"]["role"], "admin");
    assert!(me.json()["csrf_token"].is_null());

    // API keys can mutate regular admin endpoints without CSRF
    let resp = app
        .json_raw(
            Method::PUT,
            "/api/v1/settings",
            &app.admin_get("/api/v1/settings").await.json(),
            &[("x-api-key", key.as_str())],
        )
        .await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());

    // Session-only endpoints reject API keys
    for (method, path, body) in [
        (Method::GET, "/api/v1/apikeys", None),
        (Method::GET, "/api/v1/settings/dump", None),
        (Method::GET, "/api/v1/auth/settings", None),
        (Method::POST, "/api/v1/backup", None),
        (
            Method::POST,
            "/api/v1/auth/password",
            Some(json!({"current_password": "x", "new_password": "y"})),
        ),
        (Method::POST, "/api/v1/auth/logout", None),
    ] {
        let resp = match body {
            Some(body) => {
                app.json_raw(method, path, &body, &[("x-api-key", key.as_str())])
                    .await
            }
            None => {
                app.raw(method, path, None, None, &[("x-api-key", key.as_str())])
                    .await
            }
        };
        assert_eq!(
            resp.status,
            StatusCode::FORBIDDEN,
            "path {path}: {}",
            resp.text()
        );
        assert_eq!(
            resp.json()["error"],
            "api key not allowed for this endpoint"
        );
    }

    // Invalid API key never falls back to the session cookie
    let invalid = app
        .raw(
            Method::GET,
            "/api/v1/settings",
            None,
            None,
            &[
                ("cookie", app.cookie.clone().unwrap().as_str()),
                ("x-api-key", "ch_invalid"),
            ],
        )
        .await;
    assert_eq!(invalid.status, StatusCode::UNAUTHORIZED);
    assert_eq!(invalid.json()["error"], "invalid api key");

    // Delete key
    let deleted = app.admin_delete(&format!("/api/v1/apikeys/{key_id}")).await;
    assert_eq!(deleted.status, StatusCode::OK);
    let after = app
        .raw(
            Method::GET,
            "/api/v1/settings",
            None,
            None,
            &[("x-api-key", key.as_str())],
        )
        .await;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED);
    let missing = app.admin_delete("/api/v1/apikeys/does-not-exist").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    app.shutdown().await;
}
