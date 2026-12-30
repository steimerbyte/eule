#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test code asserts with expect/unwrap"
)]

mod common;

use std::net::SocketAddr;

use axum::http::{Method, StatusCode};
use common::{ADMIN_PASSWORD, Resp, TestApp};
use hub_api::parse_trusted_proxies;
use serde_json::json;

async fn login_from_peer(
    app: &TestApp,
    peer: SocketAddr,
    password: &str,
    headers: &[(&str, &str)],
) -> Resp {
    let body = serde_json::to_vec(&json!({"username": "admin", "password": password})).unwrap();
    app.raw_from_peer(
        peer,
        Method::POST,
        "/api/v1/auth/login",
        Some(body),
        Some("application/json"),
        headers,
    )
    .await
}

#[tokio::test]
async fn rotating_spoofed_forwarded_for_does_not_bypass_peer_bucket() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;
    let peer = app.peer_addr;
    for index in 0..5 {
        let spoofed = format!("203.0.113.{index}");
        let resp = login_from_peer(
            &app,
            peer,
            "wrong-password",
            &[("x-forwarded-for", spoofed.as_str())],
        )
        .await;
        assert_eq!(resp.status, StatusCode::UNAUTHORIZED, "{}", resp.text());
    }
    let blocked = login_from_peer(
        &app,
        peer,
        "wrong-password",
        &[("x-forwarded-for", "203.0.113.99")],
    )
    .await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    app.shutdown().await;
}

#[tokio::test]
async fn different_peers_get_independent_login_buckets() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;
    let peer_a = app.peer_addr;
    let peer_b = SocketAddr::from(([192, 0, 2, 2], 41_000));
    for index in 0..5 {
        let spoofed = format!("203.0.113.{index}");
        let resp = login_from_peer(
            &app,
            peer_a,
            "wrong-password",
            &[("x-forwarded-for", spoofed.as_str())],
        )
        .await;
        assert_eq!(resp.status, StatusCode::UNAUTHORIZED);
    }
    let blocked = login_from_peer(
        &app,
        peer_a,
        "wrong-password",
        &[("x-forwarded-for", "203.0.113.100")],
    )
    .await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    let other_peer = login_from_peer(
        &app,
        peer_b,
        "wrong-password",
        &[("x-forwarded-for", "203.0.113.100")],
    )
    .await;
    assert_eq!(other_peer.status, StatusCode::UNAUTHORIZED);
    app.shutdown().await;
}

#[tokio::test]
async fn trusted_proxy_peer_honors_forwarded_for() {
    let trusted = parse_trusted_proxies("198.51.100.0/24").unwrap();
    let mut app = TestApp::new_with_trusted_proxies(trusted).await;
    app.setup_admin().await;
    let proxy_peer = SocketAddr::from(([198, 51, 100, 10], 40_000));
    let client = "203.0.113.7";
    for _ in 0..5 {
        let resp = login_from_peer(
            &app,
            proxy_peer,
            "wrong-password",
            &[("x-forwarded-for", client)],
        )
        .await;
        assert_eq!(resp.status, StatusCode::UNAUTHORIZED);
    }
    let blocked = login_from_peer(
        &app,
        proxy_peer,
        "wrong-password",
        &[("x-forwarded-for", client)],
    )
    .await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    let other_client = login_from_peer(
        &app,
        proxy_peer,
        "wrong-password",
        &[("x-forwarded-for", "203.0.113.8")],
    )
    .await;
    assert_eq!(other_client.status, StatusCode::UNAUTHORIZED);
    app.shutdown().await;
}

#[tokio::test]
async fn secure_cookie_requires_trusted_proxy_https_headers() {
    let mut app = TestApp::new().await;
    app.setup_admin().await;
    app.set_cookie(None, None);
    let untrusted = login_from_peer(
        &app,
        app.peer_addr,
        ADMIN_PASSWORD,
        &[("x-forwarded-proto", "https")],
    )
    .await;
    assert_eq!(untrusted.status, StatusCode::OK);
    let untrusted_cookie = untrusted.header("set-cookie").unwrap_or_default();
    assert!(!untrusted_cookie.contains("; Secure"));
    let untrusted_forwarded = login_from_peer(
        &app,
        app.peer_addr,
        ADMIN_PASSWORD,
        &[("forwarded", "for=203.0.113.1;proto=https")],
    )
    .await;
    assert_eq!(untrusted_forwarded.status, StatusCode::OK);
    assert!(
        !untrusted_forwarded
            .header("set-cookie")
            .unwrap_or_default()
            .contains("; Secure")
    );
    app.capture_session(&untrusted_forwarded);
    let untrusted_logout = app
        .raw_from_peer(
            app.peer_addr,
            Method::POST,
            "/api/v1/auth/logout",
            None,
            None,
            &[
                ("cookie", app.cookie.clone().unwrap().as_str()),
                ("x-csrf-token", app.csrf.clone().unwrap().as_str()),
                ("x-forwarded-proto", "https"),
            ],
        )
        .await;
    assert_eq!(untrusted_logout.status, StatusCode::OK);
    assert!(
        !untrusted_logout
            .header("set-cookie")
            .unwrap_or_default()
            .contains("; Secure")
    );
    app.shutdown().await;

    let trusted = parse_trusted_proxies("198.51.100.0/24").unwrap();
    let mut app = TestApp::new_with_trusted_proxies(trusted).await;
    app.setup_admin().await;
    app.set_cookie(None, None);
    let proxy_peer = SocketAddr::from(([198, 51, 100, 10], 40_000));
    let trusted_login = login_from_peer(
        &app,
        proxy_peer,
        ADMIN_PASSWORD,
        &[("x-forwarded-proto", "https")],
    )
    .await;
    assert_eq!(trusted_login.status, StatusCode::OK);
    assert!(
        trusted_login
            .header("set-cookie")
            .unwrap_or_default()
            .contains("; Secure")
    );
    app.capture_session(&trusted_login);
    let trusted_logout = app
        .raw_from_peer(
            proxy_peer,
            Method::POST,
            "/api/v1/auth/logout",
            None,
            None,
            &[
                ("cookie", app.cookie.clone().unwrap().as_str()),
                ("x-csrf-token", app.csrf.clone().unwrap().as_str()),
                ("x-forwarded-proto", "https"),
            ],
        )
        .await;
    assert_eq!(trusted_logout.status, StatusCode::OK);
    assert!(
        trusted_logout
            .header("set-cookie")
            .unwrap_or_default()
            .contains("; Secure")
    );
    let forwarded_login = login_from_peer(
        &app,
        proxy_peer,
        ADMIN_PASSWORD,
        &[("forwarded", "for=203.0.113.1;proto=https")],
    )
    .await;
    assert_eq!(forwarded_login.status, StatusCode::OK);
    assert!(
        forwarded_login
            .header("set-cookie")
            .unwrap_or_default()
            .contains("; Secure")
    );
    app.shutdown().await;
}
