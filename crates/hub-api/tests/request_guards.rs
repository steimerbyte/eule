#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

mod common;

use axum::http::{Method, StatusCode};
use common::{ADMIN_PASSWORD, TestApp};
use serde_json::json;

#[tokio::test]
async fn json_body_requires_application_json_content_type() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;
    let body = serde_json::to_vec(&json!({"name": "ct-test"})).unwrap();
    let wrong = app
        .admin_raw_body(Method::POST, "/api/v1/apikeys", body.clone(), "text/plain")
        .await;
    assert_eq!(wrong.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(
        wrong
            .header("content-type")
            .unwrap_or_default()
            .contains("application/json")
    );
    assert!(wrong.json()["error"].as_str().is_some());
    let cookie = app.cookie.clone().unwrap();
    let csrf = app.csrf.clone().unwrap();
    let missing = app
        .raw(
            Method::POST,
            "/api/v1/apikeys",
            Some(body.clone()),
            None,
            &[("cookie", cookie.as_str()), ("x-csrf-token", csrf.as_str())],
        )
        .await;
    assert_eq!(missing.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let accepted = app
        .admin_raw_body(
            Method::POST,
            "/api/v1/apikeys",
            body,
            "Application/JSON; charset=UTF-8",
        )
        .await;
    assert_eq!(accepted.status, StatusCode::CREATED, "{}", accepted.text());

    let app2 = TestApp::new().await;
    let bad_login_body =
        serde_json::to_vec(&json!({"username": "admin", "password": "x"})).unwrap();
    let bad_login = app2
        .raw(
            Method::POST,
            "/api/v1/auth/login",
            Some(bad_login_body),
            Some("text/plain"),
            &[],
        )
        .await;
    assert_eq!(bad_login.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    app.shutdown().await;
    app2.shutdown().await;
}

#[tokio::test]
async fn origin_gate_blocks_cross_origin_session_and_api_key_requests() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;
    let cookie = app.cookie.clone().unwrap();
    let csrf = app.csrf.clone().unwrap();
    let body = json!({"name": "origin-test"});
    for (name, value) in [
        ("sec-fetch-site", "cross-site"),
        ("origin", "https://evil.example"),
        ("origin", "null"),
        ("origin", "not-a-url"),
        ("origin", "https://example.test:8443"),
        ("origin", "https://example.test/path"),
    ] {
        let headers = [
            ("cookie", cookie.as_str()),
            ("x-csrf-token", csrf.as_str()),
            ("host", "example.test"),
            (name, value),
        ];
        let resp = app
            .json_raw(Method::POST, "/api/v1/apikeys", &body, &headers)
            .await;
        assert_eq!(
            resp.status,
            StatusCode::FORBIDDEN,
            "{name}: {value}: {}",
            resp.text()
        );
        assert_eq!(resp.json()["error"], "cross-origin request blocked");
    }

    let same_origin_headers = [
        ("cookie", cookie.as_str()),
        ("x-csrf-token", csrf.as_str()),
        ("host", "example.test"),
        ("origin", "https://example.test"),
        ("sec-fetch-site", "same-origin"),
    ];
    let created = app
        .json_raw(Method::POST, "/api/v1/apikeys", &body, &same_origin_headers)
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text());
    let api_key = created.json()["key"].as_str().unwrap().to_owned();

    let explicit_port_headers = [
        ("cookie", cookie.as_str()),
        ("x-csrf-token", csrf.as_str()),
        ("host", "example.test:443"),
        ("origin", "https://example.test"),
    ];
    let explicit_default = app
        .json_raw(
            Method::POST,
            "/api/v1/apikeys",
            &body,
            &explicit_port_headers,
        )
        .await;
    assert_eq!(
        explicit_default.status,
        StatusCode::CREATED,
        "{}",
        explicit_default.text()
    );

    let missing_csrf = app
        .json_raw(
            Method::POST,
            "/api/v1/apikeys",
            &body,
            &[
                ("cookie", cookie.as_str()),
                ("host", "example.test"),
                ("origin", "https://example.test"),
            ],
        )
        .await;
    assert_eq!(missing_csrf.status, StatusCode::FORBIDDEN);
    assert_eq!(missing_csrf.json()["error"], "invalid csrf token");

    let settings = app.admin_get("/api/v1/settings").await.json();
    let api_cross_origin = app
        .json_raw(
            Method::PUT,
            "/api/v1/settings",
            &settings,
            &[
                ("x-api-key", api_key.as_str()),
                ("host", "example.test"),
                ("origin", "https://evil.example"),
            ],
        )
        .await;
    assert_eq!(api_cross_origin.status, StatusCode::FORBIDDEN);
    assert_eq!(
        api_cross_origin.json()["error"],
        "cross-origin request blocked"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn origin_gate_covers_setup_and_login() {
    let mut app = TestApp::new().await;
    let setup_body = json!({
        "token": app.setup_token.clone(),
        "username": "admin",
        "password": ADMIN_PASSWORD,
    });
    let wrong_origin = app
        .json_raw(
            Method::POST,
            "/api/v1/setup",
            &setup_body,
            &[("host", "example.test"), ("origin", "https://evil.example")],
        )
        .await;
    assert_eq!(wrong_origin.status, StatusCode::FORBIDDEN);
    let cross_site = app
        .json_raw(
            Method::POST,
            "/api/v1/setup",
            &setup_body,
            &[("sec-fetch-site", "cross-site")],
        )
        .await;
    assert_eq!(cross_site.status, StatusCode::FORBIDDEN);
    let status = app.get_anon("/api/v1/setup/status").await;
    assert_eq!(status.json()["setup_required"], true);
    let setup_ok = app
        .json_raw(
            Method::POST,
            "/api/v1/setup",
            &setup_body,
            &[("host", "example.test"), ("origin", "http://example.test")],
        )
        .await;
    assert_eq!(setup_ok.status, StatusCode::OK, "{}", setup_ok.text());
    app.capture_session(&setup_ok);

    app.set_cookie(None, None);
    let login_body = json!({"username": "admin", "password": ADMIN_PASSWORD});
    let bad_login = app
        .json_raw(
            Method::POST,
            "/api/v1/auth/login",
            &login_body,
            &[("host", "example.test"), ("origin", "https://evil.example")],
        )
        .await;
    assert_eq!(bad_login.status, StatusCode::FORBIDDEN);
    let cross_site_login = app
        .json_raw(
            Method::POST,
            "/api/v1/auth/login",
            &login_body,
            &[("sec-fetch-site", "cross-site")],
        )
        .await;
    assert_eq!(cross_site_login.status, StatusCode::FORBIDDEN);
    let good_login = app
        .json_raw(
            Method::POST,
            "/api/v1/auth/login",
            &login_body,
            &[
                ("host", "example.test"),
                ("origin", "http://example.test"),
                ("sec-fetch-site", "same-origin"),
            ],
        )
        .await;
    assert_eq!(good_login.status, StatusCode::OK, "{}", good_login.text());
    app.capture_session(&good_login);
    app.shutdown().await;
}

#[tokio::test]
async fn origin_gate_applies_when_auth_is_disabled() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;
    let disable = json!({
        "auth_enabled": false,
        "guest_enabled": true,
        "guest_username": "guest",
        "current_password": ADMIN_PASSWORD,
    });
    let resp = app
        .admin_json(Method::PUT, "/api/v1/auth/settings", &disable)
        .await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    let enable = json!({
        "auth_enabled": true,
        "guest_enabled": true,
        "guest_username": "guest",
    });
    let blocked = app
        .json_raw(
            Method::PUT,
            "/api/v1/auth/settings",
            &enable,
            &[("host", "example.test"), ("origin", "https://evil.example")],
        )
        .await;
    assert_eq!(blocked.status, StatusCode::FORBIDDEN);
    assert_eq!(blocked.json()["error"], "cross-origin request blocked");
    let cross_site = app
        .json_raw(
            Method::PUT,
            "/api/v1/auth/settings",
            &enable,
            &[("sec-fetch-site", "cross-site")],
        )
        .await;
    assert_eq!(cross_site.status, StatusCode::FORBIDDEN);
    let allowed = app
        .json_raw(
            Method::PUT,
            "/api/v1/auth/settings",
            &enable,
            &[("host", "example.test"), ("origin", "http://example.test")],
        )
        .await;
    assert_eq!(allowed.status, StatusCode::OK, "{}", allowed.text());
    assert_eq!(allowed.json()["auth_enabled"], true);
    app.shutdown().await;
}
