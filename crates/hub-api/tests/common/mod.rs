#![allow(
    dead_code,
    reason = "shared test helper used by multiple integration test crates"
)]

use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt;
use hub_api::{AppState, HubConfig, TrustedProxy, build_router};
use hub_store::Store;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

pub const ADMIN_PASSWORD: &str = "admin-password-123";
pub const GUEST_PASSWORD: &str = "guest-password-123";
const DEFAULT_PEER: ([u8; 4], u16) = ([192, 0, 2, 1], 41_000);

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: bytes::Bytes,
}

impl Resp {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn header(&self, name: &str) -> Option<String> {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    }
}

pub struct TestApp {
    pub state: AppState,
    pub router: Router,
    pub dir: TempDir,
    pub data_dir: PathBuf,
    pub web_dir: PathBuf,
    pub media_root: PathBuf,
    pub setup_token_path: PathBuf,
    pub setup_token: String,
    pub cookie: Option<String>,
    pub csrf: Option<String>,
    pub peer_addr: SocketAddr,
}

impl TestApp {
    pub async fn new() -> Self {
        Self::create(Vec::new(), None, None, None, false).await
    }

    pub async fn new_with_trusted_proxies(trusted_proxies: Vec<TrustedProxy>) -> Self {
        Self::create(trusted_proxies, None, None, None, false).await
    }

    pub async fn new_with_v4l2_ctl(script: &str) -> Self {
        Self::create(Vec::new(), Some(script), None, None, false).await
    }

    pub async fn new_with_voice(pactl_script: Option<&str>, ffmpeg_script: Option<&str>) -> Self {
        Self::create(Vec::new(), None, pactl_script, ffmpeg_script, false).await
    }

    pub async fn new_with_tls_enabled(tls_enabled: bool) -> Self {
        Self::create(Vec::new(), None, None, None, tls_enabled).await
    }

    async fn create(
        trusted_proxies: Vec<TrustedProxy>,
        v4l2_ctl_script: Option<&str>,
        pactl_script: Option<&str>,
        ffmpeg_script: Option<&str>,
        tls_enabled: bool,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let data_dir = root.join("data");
        let web_dir = root.join("web");
        let media_root = root.join("media");
        let setup_token_path = root.join("setup-token");
        fs::create_dir_all(&web_dir).unwrap();
        fs::create_dir_all(web_dir.join("js")).unwrap();
        fs::write(
            web_dir.join("index.html"),
            "<!doctype html><html><body><div id=\"app\"></div><script type=\"module\" src=\"/js/app.js\"></script></body></html>",
        )
        .unwrap();
        fs::write(web_dir.join("js/app.js"), "console.log('ok');").unwrap();
        fs::write(web_dir.join("style.css"), "body { color: red; }").unwrap();
        let settings = {
            let store = Store::open(data_dir.join("hub.sqlite3")).unwrap();
            let mut settings = store.get_settings().unwrap();
            settings.storage.media_root = media_root.to_string_lossy().into_owned();
            settings.general.timezone = "UTC".to_owned();
            settings.validate().unwrap();
            store.update_settings(&settings).unwrap();
            settings
        };
        let _ = settings;
        let config = HubConfig {
            data_dir: data_dir.clone(),
            web_dir: web_dir.clone(),
            setup_token_path: setup_token_path.clone(),
            ustreamer_bin: root.join("missing-ustreamer"),
            ffmpeg_bin: fake_script(root, "fake-ffmpeg", "missing-ffmpeg", ffmpeg_script),
            v4l2_ctl_bin: fake_script(root, "fake-v4l2ctl", "missing-v4l2ctl", v4l2_ctl_script),
            pactl_bin: fake_script(root, "fake-pactl", "missing-pactl", pactl_script),
            port_base: 19_000,
            retry_interval: Duration::from_secs(5),
            trusted_proxies,
            tls_enabled,
        };
        let state = AppState::initialize(config).await.unwrap();
        let router = build_router(state.clone());
        let setup_token = fs::read_to_string(&setup_token_path)
            .unwrap_or_default()
            .trim()
            .to_owned();
        Self {
            state,
            router,
            dir,
            data_dir,
            web_dir,
            media_root,
            setup_token_path,
            setup_token,
            cookie: None,
            csrf: None,
            peer_addr: SocketAddr::from(DEFAULT_PEER),
        }
    }

    pub async fn raw(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        content_type: Option<&str>,
        headers: &[(&str, &str)],
    ) -> Resp {
        self.raw_from_peer(self.peer_addr, method, path, body, content_type, headers)
            .await
    }

    pub async fn raw_from_peer(
        &self,
        peer: SocketAddr,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        content_type: Option<&str>,
        headers: &[(&str, &str)],
    ) -> Resp {
        let mut builder = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        if let Some(content_type) = content_type {
            builder = builder.header("content-type", content_type);
        }
        let mut request = builder
            .body(body.map(Body::from).unwrap_or_else(Body::empty))
            .unwrap();
        request.extensions_mut().insert(ConnectInfo(peer));
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        Resp {
            status,
            headers,
            body,
        }
    }

    pub async fn json_raw(
        &self,
        method: Method,
        path: &str,
        body: &Value,
        headers: &[(&str, &str)],
    ) -> Resp {
        self.raw(
            method,
            path,
            Some(serde_json::to_vec(body).unwrap()),
            Some("application/json"),
            headers,
        )
        .await
    }

    fn cookie_header(&self) -> String {
        let cookie = self.cookie.clone().unwrap_or_default();
        match &self.csrf {
            Some(csrf) => format!("{}\n{}", cookie, csrf),
            None => cookie,
        }
    }

    pub async fn get(&self, path: &str) -> Resp {
        let cookie = self.cookie.clone().unwrap_or_default();
        let headers = [("cookie", cookie.as_str())];
        self.raw(Method::GET, path, None, None, &headers).await
    }

    pub async fn get_anon(&self, path: &str) -> Resp {
        self.raw(Method::GET, path, None, None, &[]).await
    }

    pub async fn admin_json(&self, method: Method, path: &str, body: &Value) -> Resp {
        let cookie = self.cookie.clone().unwrap_or_default();
        let csrf = self.csrf.clone().unwrap_or_default();
        let headers = [("cookie", cookie.as_str()), ("x-csrf-token", csrf.as_str())];
        self.json_raw(method, path, body, &headers).await
    }

    pub async fn admin_get(&self, path: &str) -> Resp {
        self.get(path).await
    }

    pub async fn admin_delete(&self, path: &str) -> Resp {
        let cookie = self.cookie.clone().unwrap_or_default();
        let csrf = self.csrf.clone().unwrap_or_default();
        let headers = [("cookie", cookie.as_str()), ("x-csrf-token", csrf.as_str())];
        self.raw(Method::DELETE, path, None, None, &headers).await
    }

    pub async fn admin_raw_body(
        &self,
        method: Method,
        path: &str,
        body: Vec<u8>,
        content_type: &str,
    ) -> Resp {
        let cookie = self.cookie.clone().unwrap_or_default();
        let csrf = self.csrf.clone().unwrap_or_default();
        let headers = [("cookie", cookie.as_str()), ("x-csrf-token", csrf.as_str())];
        self.raw(method, path, Some(body), Some(content_type), &headers)
            .await
    }

    pub fn capture_session(&mut self, resp: &Resp) {
        let set_cookie = resp.header("set-cookie").unwrap_or_default();
        let value = set_cookie.split(';').next().unwrap_or("").trim().to_owned();
        assert!(
            value.starts_with("hub_session="),
            "expected session cookie, got {set_cookie:?}"
        );
        self.cookie = Some(value);
        self.csrf = resp
            .json()
            .get("csrf_token")
            .and_then(Value::as_str)
            .map(str::to_owned);
    }

    pub async fn setup_admin(&mut self) {
        let body = serde_json::json!({
            "token": self.setup_token.clone(),
            "username": "admin",
            "password": ADMIN_PASSWORD,
        });
        let resp = self
            .json_raw(Method::POST, "/api/v1/setup", &body, &[])
            .await;
        assert_eq!(resp.status, StatusCode::OK, "setup failed: {}", resp.text());
        self.capture_session(&resp);
    }

    pub async fn login(&self, username: &str, password: &str) -> Resp {
        let body = serde_json::json!({"username": username, "password": password});
        self.json_raw(Method::POST, "/api/v1/auth/login", &body, &[])
            .await
    }

    pub async fn login_as(&mut self, username: &str, password: &str) {
        let resp = self.login(username, password).await;
        assert_eq!(resp.status, StatusCode::OK, "login failed: {}", resp.text());
        self.capture_session(&resp);
    }

    pub fn set_cookie(&mut self, cookie: Option<String>, csrf: Option<String>) {
        self.cookie = cookie;
        self.csrf = csrf;
    }

    pub fn csrf_token(&self) -> String {
        self.csrf.clone().unwrap_or_default()
    }

    pub fn cookie_only_header(&self) -> Vec<(String, String)> {
        vec![(
            "cookie".to_owned(),
            self.cookie_header()
                .split('\n')
                .next()
                .unwrap_or("")
                .to_owned(),
        )]
    }

    pub async fn shutdown(self) {
        self.state.shutdown().await;
    }
}

fn fake_script(root: &Path, name: &str, missing_name: &str, script: Option<&str>) -> PathBuf {
    let Some(script) = script else {
        return root.join(missing_name);
    };
    let path = root.join(name);
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}
