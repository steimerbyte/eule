//! Request extractors, auth context and query helpers for hub-api handlers.

use std::collections::HashMap;
use std::net::IpAddr;

use axum::body::Body;
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, Uri, header};
use http_body_util::BodyExt;
use hub_auth::AuthContext;
use hub_auth::AuthMethod;
use hub_core::Role;
use serde::de::DeserializeOwned;

use crate::error::ApiError;
use crate::trusted_proxy::TrustedProxy;

/// Maximum JSON request body size (1 MiB).
pub const MAX_JSON_BODY_BYTES: usize = 1024 * 1024;
/// Maximum backup restore body size (8 MiB).
pub const MAX_RESTORE_BODY_BYTES: usize = 8 * 1024 * 1024;

/// Resolved per-request authentication state.
#[derive(Debug, Clone, Default)]
pub struct RequestAuth {
    /// Authenticated session or API-key context, when one was presented.
    pub context: Option<AuthContext>,
    /// Whether authentication is currently enabled.
    pub auth_enabled: bool,
    /// Whether first-run setup is still pending.
    pub setup_required: bool,
    /// Raw `hub_session` cookie value when a session was presented.
    pub session_token: Option<String>,
}

impl RequestAuth {
    /// Whether requests are currently treated as the built-in anonymous admin.
    pub fn is_anonymous_admin(&self) -> bool {
        !self.auth_enabled
    }

    /// Effective role, including the auth-off anonymous admin.
    pub fn role(&self) -> Option<Role> {
        if self.is_anonymous_admin() {
            return Some(Role::Admin);
        }
        self.context.as_ref().map(|context| context.user.role)
    }

    /// Whether the caller is authenticated (auth-off counts as authenticated).
    pub fn is_authenticated(&self) -> bool {
        self.is_anonymous_admin() || self.context.is_some()
    }

    /// Whether the effective role is admin.
    pub fn is_admin(&self) -> bool {
        self.role() == Some(Role::Admin)
    }

    /// Whether the request authenticated via a session cookie.
    pub fn is_session(&self) -> bool {
        self.context
            .as_ref()
            .is_some_and(|context| context.method == AuthMethod::Session)
    }

    /// Requires any authenticated caller (auth-off passes).
    pub fn require_authenticated(&self) -> Result<(), ApiError> {
        if self.is_authenticated() {
            Ok(())
        } else {
            Err(ApiError::unauthorized("not authenticated"))
        }
    }

    /// Requires an admin role (session, API key or auth-off anonymous admin).
    pub fn require_admin(&self) -> Result<(), ApiError> {
        self.require_authenticated()?;
        if self.is_admin() {
            Ok(())
        } else {
            Err(ApiError::forbidden("forbidden"))
        }
    }

    /// Requires an admin session; API keys are rejected for this endpoint.
    pub fn require_admin_session(&self) -> Result<(), ApiError> {
        self.require_authenticated()?;
        if self.is_anonymous_admin() {
            return Ok(());
        }
        match &self.context {
            Some(context) if context.is_api_key() => {
                Err(ApiError::forbidden("api key not allowed for this endpoint"))
            }
            Some(context) if context.is_admin() => Ok(()),
            Some(_) => Err(ApiError::forbidden("forbidden")),
            None => Err(ApiError::unauthorized("not authenticated")),
        }
    }

    /// Requires an authenticated cookie session (admin or guest); API keys are rejected.
    pub fn require_session(&self) -> Result<(), ApiError> {
        self.require_authenticated()?;
        if self.is_anonymous_admin() {
            return Ok(());
        }
        match &self.context {
            Some(context) if context.is_api_key() => {
                Err(ApiError::forbidden("api key not allowed for this endpoint"))
            }
            Some(_) => Ok(()),
            None => Err(ApiError::unauthorized("not authenticated")),
        }
    }

    /// Returns the session/API-key actor context (not set for auth-off anonymous admin).
    pub fn actor(&self) -> Option<&AuthContext> {
        if self.is_anonymous_admin() {
            None
        } else {
            self.context.as_ref()
        }
    }
}

/// Authenticated request context extractor.
pub struct Auth(pub RequestAuth);

impl<S> FromRequestParts<S> for Auth
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<RequestAuth>()
            .cloned()
            .map(Auth)
            .ok_or_else(|| ApiError::internal("auth middleware missing"))
    }
}

/// Parsed JSON body wrapper enforcing the `application/json` content type and
/// the 1 MiB limit, mapping errors to 400/413/415.
pub struct JsonBody<T>(pub T);

impl<S, T> FromRequest<S> for JsonBody<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, _state: &S) -> Result<Self, Self::Rejection> {
        ensure_json_content_type(request.headers())?;
        let bytes = collect_body(request.into_body(), MAX_JSON_BODY_BYTES).await?;
        let value = serde_json::from_slice::<T>(&bytes)
            .map_err(|error| ApiError::bad_request(format!("invalid JSON: {error}")))?;
        Ok(Self(value))
    }
}

fn ensure_json_content_type(headers: &HeaderMap) -> Result<(), ApiError> {
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media_type| media_type.trim().eq_ignore_ascii_case("application/json"));
    if is_json {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "content type must be application/json",
        ))
    }
}

/// Raw request body wrapper enforcing the 8 MiB restore limit.
pub struct RestoreBody(pub bytes::Bytes);

impl<S> FromRequest<S> for RestoreBody
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let bytes = collect_body(request.into_body(), MAX_RESTORE_BODY_BYTES).await?;
        Ok(Self(bytes))
    }
}

async fn collect_body(body: Body, limit: usize) -> Result<bytes::Bytes, ApiError> {
    let mut body = body;
    let mut buffer: Vec<u8> = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| ApiError::bad_request("failed to read request body"))?;
        if let Ok(data) = frame.into_data() {
            if buffer.len().saturating_add(data.len()) > limit {
                return Err(ApiError::payload_too_large("request body too large"));
            }
            buffer.extend_from_slice(&data);
        }
    }
    Ok(bytes::Bytes::from(buffer))
}

/// Percent-decoded query parameters keyed by name (last value wins).
pub fn query_params(uri: &Uri) -> HashMap<String, String> {
    let mut params = HashMap::new();
    let Some(query) = uri.query() else {
        return params;
    };
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = decode_component(raw_key);
        let value = decode_component(raw_value);
        params.insert(key, value);
    }
    params
}

fn decode_component(raw: &str) -> String {
    let replaced = raw.replace('+', " ");
    percent_encoding::percent_decode_str(&replaced)
        .decode_utf8_lossy()
        .into_owned()
}

/// Reads an optional u32 query parameter; non-numeric values are a 400.
pub fn query_u32(params: &HashMap<String, String>, name: &str) -> Result<Option<u32>, ApiError> {
    match params.get(name) {
        None => Ok(None),
        Some(value) if value.is_empty() => Ok(None),
        Some(value) => value
            .parse::<u32>()
            .map(Some)
            .map_err(|_| ApiError::bad_request(format!("invalid {name}: must be an integer"))),
    }
}

/// Returns whether the immediate peer is a configured trusted proxy.
fn is_trusted_proxy(peer: IpAddr, trusted_proxies: &[TrustedProxy]) -> bool {
    trusted_proxies.iter().any(|proxy| proxy.contains(peer))
}

/// Resolves the client IP used for failed-login rate limiting.
///
/// Forwarded headers are only honored when the peer is a trusted proxy;
/// otherwise the socket peer address is used.
pub fn client_ip(headers: &HeaderMap, peer: IpAddr, trusted_proxies: &[TrustedProxy]) -> String {
    if is_trusted_proxy(peer, trusted_proxies) {
        if let Some(forwarded) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            let first = forwarded.split(',').next().unwrap_or("").trim();
            if !first.is_empty() {
                return first.to_owned();
            }
        }
        if let Some(real_ip) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
            let trimmed = real_ip.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    peer.to_string()
}

/// Returns whether a request was made over HTTPS (built-in TLS or trusted proxy).
pub fn is_https(
    headers: &HeaderMap,
    peer: IpAddr,
    trusted_proxies: &[TrustedProxy],
    tls_enabled: bool,
) -> bool {
    if tls_enabled {
        return true;
    }
    if !is_trusted_proxy(peer, trusted_proxies) {
        return false;
    }
    if let Some(proto) = headers.get("x-forwarded-proto")
        && proto
            .to_str()
            .is_ok_and(|value| value.eq_ignore_ascii_case("https"))
    {
        return true;
    }
    headers
        .get("forwarded")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().contains("proto=https"))
}

/// Builds the `Set-Cookie` value for a new session.
pub fn session_cookie(token: &str, secure: bool) -> String {
    let mut cookie = format!(
        "{}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age=604800",
        hub_auth::SESSION_COOKIE_NAME
    );
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// Builds the `Set-Cookie` value that clears the session cookie.
pub fn clear_session_cookie(secure: bool) -> String {
    let mut cookie = format!("{}=", hub_auth::SESSION_COOKIE_NAME)
        + "; HttpOnly; SameSite=Lax; Path=/; Max-Age=0";
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}
