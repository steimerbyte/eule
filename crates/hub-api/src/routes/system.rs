//! System statistics, info, logs and V4L2 discovery endpoints.

use axum::extract::{OriginalUri, Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use hub_integrations::{LogError, host_details, system_info as hub_system_info};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Auth, query_params, query_u32};
use crate::reply::{ok, text};
use crate::state::AppState;

pub async fn system_stats(
    State(state): State<AppState>,
    Auth(auth): Auth,
) -> Result<Response, ApiError> {
    auth.require_authenticated()?;
    ok(&state.system_monitor.current_stats())
}

pub async fn system_info(
    State(state): State<AppState>,
    Auth(auth): Auth,
) -> Result<Response, ApiError> {
    auth.require_authenticated()?;
    let settings = state.store.get_settings()?;
    let camera_count = state.store.list_cameras()?.len() as u32;
    let mut value =
        serde_json::to_value(hub_system_info(&settings, camera_count, state.hub_started))
            .map_err(|error| ApiError::internal(error.to_string()))?;
    let details = tokio::task::spawn_blocking(move || host_details(&settings, camera_count))
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if let Value::Object(map) = &mut value {
        map.insert("hostname".to_owned(), json!(details.hostname));
        map.insert("os_id".to_owned(), json!(details.os_id));
        map.insert("os_name".to_owned(), json!(details.os_name));
        map.insert("os_version".to_owned(), json!(details.os_version));
        map.insert("kernel".to_owned(), json!(details.kernel));
        map.insert("rust_version".to_owned(), json!(details.rust_version));
        map.insert("media_root".to_owned(), json!(details.media_root));
        map.insert("features".to_owned(), json!(details.features));
    }
    ok(&value)
}

pub async fn list_logs(
    State(state): State<AppState>,
    Auth(auth): Auth,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    let logs = state.logs.list_logs().map_err(log_error)?;
    ok(&json!({"logs": logs}))
}

pub async fn read_log(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(name): Path<String>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    let params = query_params(&uri);
    let lines = query_u32(&params, "lines")?.unwrap_or(200).clamp(1, 2000) as usize;
    let content = state.logs.read_log(&name, lines).map_err(log_error)?;
    Ok(text(StatusCode::OK, "text/plain; charset=utf-8", content))
}

pub async fn discover_devices(
    State(state): State<AppState>,
    Auth(auth): Auth,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    let devices = state.capture.discover_devices().await;
    ok(&json!({"devices": devices}))
}

fn log_error(error: LogError) -> ApiError {
    match error {
        LogError::InvalidName(_) => ApiError::bad_request("invalid log name"),
        LogError::NotFound(_) => ApiError::not_found("log not found"),
        LogError::Io(error) => ApiError::internal(error.to_string()),
    }
}
