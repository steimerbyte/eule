//! Authentication resolution, CSRF enforcement, request timeouts and
//! security headers applied to every HTTP request.

use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::uri::Authority;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hub_auth::AuthContext;

use crate::error::ApiError;
use crate::extract::RequestAuth;
use crate::state::AppState;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self' ws: wss:; font-src 'self' data:; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";
const PERMISSIONS_POLICY: &str = "camera=(), microphone=(self), geolocation=()";
const HSTS: &str = "max-age=31536000";

/// Middleware entry point: resolves auth, enforces setup/CSRF gates, applies a
/// request timeout to bounded API calls and adds security headers.
pub async fn auth_middleware(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    if let Err(error) = check_origin(&method, request.headers()) {
        return with_security_headers(error.into_response(), state.config.tls_enabled);
    }
    let auth = match resolve_auth(&state, request.headers()).await {
        Ok(auth) => auth,
        Err(error) => {
            return with_security_headers(error.into_response(), state.config.tls_enabled);
        }
    };
    if let Err(error) = check_gates(&auth, &method, &path, request.headers()) {
        return with_security_headers(error.into_response(), state.config.tls_enabled);
    }
    request.extensions_mut().insert(auth);
    let response = if should_timeout(&path, &method) {
        match tokio::time::timeout(REQUEST_TIMEOUT, next.run(request)).await {
            Ok(response) => response,
            Err(_) => ApiError::gateway_timeout("request timed out").into_response(),
        }
    } else {
        next.run(request).await
    };
    with_security_headers(response, state.config.tls_enabled)
}

async fn resolve_auth(state: &AppState, headers: &HeaderMap) -> Result<RequestAuth, ApiError> {
    let auth_enabled = state.auth.is_auth_enabled()?;
    let setup_required = state.auth.setup_status()?.setup_required;
    if !auth_enabled {
        return Ok(RequestAuth {
            context: None,
            auth_enabled: false,
            setup_required,
            session_token: None,
        });
    }
    if let Some(context) = resolve_api_key_header(state, headers)? {
        return Ok(RequestAuth {
            context: Some(context),
            auth_enabled,
            setup_required,
            session_token: None,
        });
    }
    let session_token = session_cookie(headers);
    let context = match &session_token {
        Some(token) => state.auth.resolve_session(token)?,
        None => None,
    };
    let session_token = if context.is_some() {
        session_token
    } else {
        None
    };
    Ok(RequestAuth {
        context,
        auth_enabled,
        setup_required,
        session_token,
    })
}

fn resolve_api_key_header(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<AuthContext>, ApiError> {
    if let Some(value) = headers.get(header::AUTHORIZATION) {
        let text = value
            .to_str()
            .map_err(|_| ApiError::unauthorized("invalid api key"))?;
        let token = text
            .trim()
            .strip_prefix("Bearer ")
            .or_else(|| text.trim().strip_prefix("bearer "))
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .ok_or_else(|| ApiError::unauthorized("invalid api key"))?;
        return resolve_key(state, token).map(Some);
    }
    if let Some(value) = headers.get("x-api-key") {
        let token = value
            .to_str()
            .map_err(|_| ApiError::unauthorized("invalid api key"))?
            .trim();
        if token.is_empty() {
            return Err(ApiError::unauthorized("invalid api key"));
        }
        return resolve_key(state, token).map(Some);
    }
    Ok(None)
}

fn resolve_key(state: &AppState, token: &str) -> Result<AuthContext, ApiError> {
    state
        .auth
        .resolve_api_key(token)?
        .ok_or_else(|| ApiError::unauthorized("invalid api key"))
}

fn session_cookie(headers: &HeaderMap) -> Option<String> {
    let name = hub_auth::SESSION_COOKIE_NAME;
    for value in headers.get_all(header::COOKIE) {
        let Ok(text) = value.to_str() else {
            continue;
        };
        for part in text.split(';') {
            let (key, val) = part.split_once('=').unwrap_or((part, ""));
            if key.trim() == name {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
    }
    None
}

struct HostPort {
    host: String,
    port: Option<u16>,
}

/// Strict Origin/Host check for WebSocket upgrades: Origin is required, its
/// scheme must match the request TLS mode, and `Sec-Fetch-Site: cross-site` is
/// rejected.
pub(crate) fn strict_origin_matches(headers: &HeaderMap, https_required: bool) -> bool {
    if is_cross_site_fetch(headers) {
        return false;
    }
    let Some(origin) = headers.get(header::ORIGIN) else {
        return false;
    };
    let Ok(origin_text) = origin.to_str() else {
        return false;
    };
    let Some((scheme, authority_text)) = origin_text.split_once("://") else {
        return false;
    };
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "https" => 443,
        "http" if !https_required => 80,
        _ => return false,
    };
    let Some(origin_authority) = parse_host_port(authority_text) else {
        return false;
    };
    let Some(host_header) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Some(host_authority) = parse_host_port(host_header.trim()) else {
        return false;
    };
    origin_authority
        .host
        .eq_ignore_ascii_case(&host_authority.host)
        && host_authority.port.unwrap_or(default_port)
            == origin_authority.port.unwrap_or(default_port)
}

fn check_origin(method: &Method, headers: &HeaderMap) -> Result<(), ApiError> {
    if !is_unsafe_method(method) {
        return Ok(());
    }
    if is_cross_site_fetch(headers) || !origin_matches_host(headers) {
        return Err(ApiError::forbidden("cross-origin request blocked"));
    }
    Ok(())
}

fn is_unsafe_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

fn is_cross_site_fetch(headers: &HeaderMap) -> bool {
    headers
        .get("sec-fetch-site")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("cross-site"))
}

fn origin_matches_host(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin_text) = origin.to_str() else {
        return false;
    };
    let Some((scheme, authority_text)) = origin_text.split_once("://") else {
        return false;
    };
    let default_port = match scheme.to_ascii_lowercase().as_str() {
        "http" => 80,
        "https" => 443,
        _ => return false,
    };
    let Some(origin_authority) = parse_host_port(authority_text) else {
        return false;
    };
    let Some(host_header) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Some(host_authority) = parse_host_port(host_header.trim()) else {
        return false;
    };
    origin_authority
        .host
        .eq_ignore_ascii_case(&host_authority.host)
        && host_authority.port.unwrap_or(default_port)
            == origin_authority.port.unwrap_or(default_port)
}

fn parse_host_port(text: &str) -> Option<HostPort> {
    if text
        .chars()
        .any(|ch| ch.is_whitespace() || matches!(ch, '/' | '?' | '#' | '@'))
    {
        return None;
    }
    let authority: Authority = text.parse().ok()?;
    if authority.host().is_empty() {
        return None;
    }
    Some(HostPort {
        host: authority.host().to_ascii_lowercase(),
        port: authority.port_u16(),
    })
}

fn check_gates(
    auth: &RequestAuth,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if path.starts_with("/api/") && auth.setup_required && !setup_allows(method, path) {
        return Err(ApiError::unauthorized("setup required"));
    }
    if requires_csrf_check(auth, method, path) {
        verify_csrf(auth, headers)?;
    }
    Ok(())
}

fn setup_allows(method: &Method, path: &str) -> bool {
    if method == Method::GET
        && matches!(
            path,
            "/api/v1/health"
                | "/api/v1/manifest"
                | "/api/v1/openapi.json"
                | "/api/v1/setup/status"
                | "/api/v1/me"
        )
    {
        return true;
    }
    method == Method::POST && matches!(path, "/api/v1/setup" | "/api/v1/auth/login")
}

fn requires_csrf_check(auth: &RequestAuth, method: &Method, path: &str) -> bool {
    if !auth.auth_enabled || !auth.is_session() {
        return false;
    }
    if !matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) {
        return false;
    }
    !matches!(path, "/api/v1/setup" | "/api/v1/auth/login")
}

fn verify_csrf(auth: &RequestAuth, headers: &HeaderMap) -> Result<(), ApiError> {
    let expected = auth
        .context
        .as_ref()
        .and_then(|context| context.csrf_token.as_deref());
    let supplied = headers
        .get("x-csrf-token")
        .and_then(|value| value.to_str().ok())
        .map(str::trim);
    match (expected, supplied) {
        (Some(expected), Some(supplied))
            if !expected.is_empty()
                && constant_time_eq(expected.as_bytes(), supplied.as_bytes()) =>
        {
            Ok(())
        }
        _ => Err(ApiError::forbidden("invalid csrf token")),
    }
}

pub(crate) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (l, r) in left.iter().zip(right.iter()) {
        diff |= l ^ r;
    }
    diff == 0
}

fn should_timeout(path: &str, method: &Method) -> bool {
    if *method == Method::GET && (path.ends_with("/stream.mjpg") || is_voice_stream_path(path)) {
        return false;
    }
    if !path.starts_with("/api/") {
        return false;
    }
    !(path == "/api/v1/media/file"
        || path.starts_with("/api/v1/media/timelapse/")
        || path.ends_with("/media/zip")
        || path.ends_with("/media/timelapse"))
}

/// Matches `/api/v1/cameras/{id}/voice/stream`, tolerating percent-encoding
/// and trailing slashes so the request timeout can never interrupt a live
/// WebSocket upgrade.
fn is_voice_stream_path(path: &str) -> bool {
    let decoded = percent_encoding::percent_decode_str(path).decode_utf8_lossy();
    let trimmed = decoded.trim_end_matches('/');
    trimmed.starts_with("/api/v1/cameras/") && trimmed.ends_with("/voice/stream")
}

fn with_security_headers(mut response: Response, tls_enabled: bool) -> Response {
    let headers = response.headers_mut();
    headers
        .entry(header::X_CONTENT_TYPE_OPTIONS)
        .or_insert_with(|| header::HeaderValue::from_static("nosniff"));
    headers
        .entry(header::REFERRER_POLICY)
        .or_insert_with(|| header::HeaderValue::from_static("strict-origin-when-cross-origin"));
    headers
        .entry(header::X_FRAME_OPTIONS)
        .or_insert_with(|| header::HeaderValue::from_static("DENY"));
    headers
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert_with(|| header::HeaderValue::from_static(CSP));
    headers
        .entry(header::HeaderName::from_static("permissions-policy"))
        .or_insert_with(|| header::HeaderValue::from_static(PERMISSIONS_POLICY));
    if tls_enabled {
        headers
            .entry(header::HeaderName::from_static("strict-transport-security"))
            .or_insert_with(|| header::HeaderValue::from_static(HSTS));
    }
    response
}

/// Ensures a response carries JSON content type (used by small handlers).
pub fn json_response(status: StatusCode, value: serde_json::Value) -> Response {
    let body = value.to_string();
    let mut response = Response::new(axum::body::Body::from(body));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
}
