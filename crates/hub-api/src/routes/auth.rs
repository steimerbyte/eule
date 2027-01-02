//! Setup, login, session, password and API-key endpoints.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use hub_core::AuthSettingsUpdate;
use serde::Deserialize;
use serde_json::json;

use crate::error::ApiError;
use crate::extract::{
    Auth, JsonBody, RequestAuth, clear_session_cookie, client_ip, is_https, session_cookie,
};
use crate::reply::{json, ok, pure_ok};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupRequest {
    token: String,
    username: String,
    password: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginRequest {
    username: String,
    password: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PasswordRequest {
    current_password: String,
    new_password: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthSettingsUpdateRequest {
    auth_enabled: bool,
    guest_enabled: bool,
    guest_username: String,
    #[serde(default)]
    guest_password: Option<String>,
    #[serde(default)]
    current_password: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiKeyCreateRequest {
    name: String,
}

pub async fn setup_status(State(state): State<AppState>) -> Result<Response, ApiError> {
    ok(&state.auth.setup_status()?)
}

pub async fn setup_submit(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    JsonBody(request): JsonBody<SetupRequest>,
) -> Result<Response, ApiError> {
    let grant = state
        .auth
        .complete_setup(&request.token, &request.username, &request.password)?;
    let body = grant.me_response(false);
    let mut response = ok(&body)?;
    let secure = is_https(
        &headers,
        peer.ip(),
        &state.config.trusted_proxies,
        state.config.tls_enabled,
    );
    set_cookie(&mut response, &session_cookie(&grant.token, secure))?;
    Ok(response)
}

pub async fn login(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    JsonBody(request): JsonBody<LoginRequest>,
) -> Result<Response, ApiError> {
    let client_ip = client_ip(&headers, peer.ip(), &state.config.trusted_proxies);
    let grant = state
        .auth
        .login(&request.username, &request.password, &client_ip)?;
    let setup_required = state.auth.setup_status()?.setup_required;
    let body = grant.me_response(setup_required);
    let mut response = ok(&body)?;
    let secure = is_https(
        &headers,
        peer.ip(),
        &state.config.trusted_proxies,
        state.config.tls_enabled,
    );
    set_cookie(&mut response, &session_cookie(&grant.token, secure))?;
    Ok(response)
}

pub async fn logout(
    State(state): State<AppState>,
    Auth(auth): Auth,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if auth.is_anonymous_admin() {
        return Err(ApiError::unauthorized("not authenticated"));
    }
    auth.require_session()?;
    let token = auth
        .session_token
        .as_deref()
        .ok_or_else(|| ApiError::unauthorized("not authenticated"))?;
    state.auth.logout(token)?;
    let mut response = pure_ok()?;
    let secure = is_https(
        &headers,
        peer.ip(),
        &state.config.trusted_proxies,
        state.config.tls_enabled,
    );
    set_cookie(&mut response, &clear_session_cookie(secure))?;
    Ok(response)
}

pub async fn me(State(state): State<AppState>, Auth(auth): Auth) -> Result<Response, ApiError> {
    let response = current_me(&state, &auth)?;
    ok(&response)
}

pub async fn change_password(
    State(state): State<AppState>,
    Auth(auth): Auth,
    JsonBody(request): JsonBody<PasswordRequest>,
) -> Result<Response, ApiError> {
    if auth.is_anonymous_admin() {
        return Err(ApiError::conflict("authentication is disabled"));
    }
    auth.require_session()?;
    let actor = auth
        .actor()
        .ok_or_else(|| ApiError::unauthorized("not authenticated"))?;
    state
        .auth
        .change_password(actor, &request.current_password, &request.new_password)?;
    pure_ok()
}

pub async fn get_auth_settings(
    State(state): State<AppState>,
    Auth(auth): Auth,
) -> Result<Response, ApiError> {
    auth.require_admin_session()?;
    ok(&state.auth.get_auth_settings()?)
}

pub async fn put_auth_settings(
    State(state): State<AppState>,
    Auth(auth): Auth,
    JsonBody(request): JsonBody<AuthSettingsUpdateRequest>,
) -> Result<Response, ApiError> {
    auth.require_admin_session()?;
    let update = AuthSettingsUpdate {
        auth_enabled: request.auth_enabled,
        guest_enabled: request.guest_enabled,
        guest_username: request.guest_username,
        guest_password: request.guest_password,
    };
    let result = state.auth.update_auth_settings(
        auth.actor(),
        &update,
        request.current_password.as_deref(),
    )?;
    ok(&result)
}

pub async fn list_api_keys(
    State(state): State<AppState>,
    Auth(auth): Auth,
) -> Result<Response, ApiError> {
    auth.require_admin_session()?;
    let keys = state.auth.list_api_keys()?;
    ok(&json!({"api_keys": keys}))
}

pub async fn create_api_key(
    State(state): State<AppState>,
    Auth(auth): Auth,
    JsonBody(request): JsonBody<ApiKeyCreateRequest>,
) -> Result<Response, ApiError> {
    auth.require_admin_session()?;
    let created = state.auth.create_api_key(&request.name)?;
    json(StatusCode::CREATED, &created)
}

pub async fn delete_api_key(
    State(state): State<AppState>,
    Auth(auth): Auth,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<Response, ApiError> {
    auth.require_admin_session()?;
    if state.auth.delete_api_key(&id)? {
        pure_ok()
    } else {
        Err(ApiError::not_found("api key not found"))
    }
}

fn current_me(state: &AppState, auth: &RequestAuth) -> Result<hub_core::MeResponse, ApiError> {
    Ok(state.auth.me(
        auth.context.as_ref(),
        auth.auth_enabled,
        auth.setup_required,
    ))
}

fn set_cookie(response: &mut Response, value: &str) -> Result<(), ApiError> {
    let header_value = header::HeaderValue::from_str(value)
        .map_err(|_| ApiError::internal("invalid cookie header"))?;
    response
        .headers_mut()
        .insert(header::SET_COOKIE, header_value);
    Ok(())
}
