//! Camera CRUD, state, snapshots, streaming, events, actions and tests.

use axum::extract::OriginalUri;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::Response;
use hub_capture::MjpegStream;
use hub_core::CameraConfig;
use hub_core::{EmailSettings, ShellSettings, TelegramSettings, UploadSettings, WebhookSettings};
use hub_integrations::TestService;
use serde::Deserialize;
use serde_json::json;

use crate::error::ApiError;
use crate::extract::{Auth, JsonBody, query_params, query_u32};
use crate::reply::{json, ok, pure_ok};
use crate::routes::{camera_for_read, parse_camera_id};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationTestRequest {
    service: String,
    #[serde(default)]
    config: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PtzRequest {
    action: String,
    #[serde(default)]
    pan: Option<f64>,
    #[serde(default)]
    tilt: Option<f64>,
    #[serde(default)]
    zoom: Option<f64>,
}

impl PtzRequest {
    fn move_axes(&self) -> Result<(f64, f64, f64), ApiError> {
        Ok((
            validate_axis("pan", self.pan.unwrap_or(0.0))?,
            validate_axis("tilt", self.tilt.unwrap_or(0.0))?,
            validate_axis("zoom", self.zoom.unwrap_or(0.0))?,
        ))
    }
}

fn validate_axis(name: &str, value: f64) -> Result<f64, ApiError> {
    if !value.is_finite() || !(-1.0..=1.0).contains(&value) {
        return Err(ApiError::bad_request(format!(
            "invalid {name}: must be a finite number between -1 and 1 (got {value})"
        )));
    }
    Ok(value)
}

pub async fn list_cameras(
    State(state): State<AppState>,
    Auth(auth): Auth,
) -> Result<Response, ApiError> {
    auth.require_authenticated()?;
    let raw = state.store.list_cameras()?;
    let is_admin = auth.is_admin();
    let mut cameras = Vec::with_capacity(raw.len());
    for camera in raw {
        if !is_admin && camera.admin_only {
            continue;
        }
        cameras.push(state.camera_public_for(&camera, is_admin).await);
    }
    ok(&json!({"cameras": cameras}))
}

pub async fn get_camera(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
) -> Result<Response, ApiError> {
    auth.require_authenticated()?;
    let id = parse_camera_id(&id_text)?;
    let camera = camera_for_read(&state, &auth, id)?;
    ok(&state.camera_public_for(&camera, auth.is_admin()).await)
}

pub async fn create_camera(
    State(state): State<AppState>,
    Auth(auth): Auth,
    JsonBody(config): JsonBody<CameraConfig>,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    config.validate()?;
    let created = state.store.create_camera(&config)?;
    if let Err(error) = state.reconcile_cameras().await {
        let _ = state.store.delete_camera(created.id);
        let _ = state.reconcile_cameras().await;
        return Err(ApiError::bad_request(error));
    }
    json(
        axum::http::StatusCode::CREATED,
        &state.camera_public(&created).await,
    )
}

pub async fn update_camera(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
    JsonBody(incoming): JsonBody<CameraConfig>,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    let id = parse_camera_id(&id_text)?;
    let existing = state
        .store
        .get_camera(id)?
        .ok_or_else(|| ApiError::not_found("camera not found"))?;
    let mut config = incoming;
    config.preserve_secrets_from(&existing);
    config.validate()?;
    let Some(updated) = state.store.update_camera(id, &config)? else {
        return Err(ApiError::not_found("camera not found"));
    };
    if let Err(error) = state.reconcile_cameras().await {
        let _ = state.store.update_camera(id, &existing);
        let _ = state.reconcile_cameras().await;
        return Err(ApiError::bad_request(error));
    }
    ok(&state.camera_public(&updated).await)
}

pub async fn delete_camera(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    let id = parse_camera_id(&id_text)?;
    if state.store.get_camera(id)?.is_none() {
        return Err(ApiError::not_found("camera not found"));
    }
    if let Err(error) = state.capture.stop(id).await {
        tracing::warn!(camera_id = id, error = %error, "stopping camera capture failed");
    }
    if let Err(error) = state.current_media().stop_movie(id).await {
        tracing::warn!(camera_id = id, error = %error, "stopping camera movie failed");
    }
    if !state.store.delete_camera(id)? {
        return Err(ApiError::not_found("camera not found"));
    }
    if let Err(error) = state.reconcile_cameras().await {
        tracing::warn!(error = %error, "reconcile after camera delete failed");
    }
    pure_ok()
}

pub async fn test_new_camera(
    State(state): State<AppState>,
    Auth(auth): Auth,
    JsonBody(incoming): JsonBody<CameraConfig>,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    let mut candidate = incoming;
    if candidate.id > 0
        && let Some(stored) = state.store.get_camera(candidate.id)?
    {
        candidate.preserve_secrets_from(&stored);
    }
    candidate.validate()?;
    let result = state.capture.test_camera(&candidate).await;
    if result.ok {
        pure_ok()
    } else {
        Err(ApiError::bad_request(result.message))
    }
}

pub async fn test_saved_camera(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    let id = parse_camera_id(&id_text)?;
    let camera = state
        .store
        .get_camera(id)?
        .ok_or_else(|| ApiError::not_found("camera not found"))?;
    let result = state.capture.test_camera(&camera).await;
    if result.ok {
        pure_ok()
    } else {
        Err(ApiError::bad_request(result.message))
    }
}

pub async fn snapshot(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, ApiError> {
    auth.require_authenticated()?;
    let id = parse_camera_id(&id_text)?;
    let _camera = camera_for_read(&state, &auth, id)?;
    let params = query_params(&uri);
    let width = bounded_dimension(&params, "width")?;
    let height = bounded_dimension(&params, "height")?;
    let bytes = state
        .capture
        .get_display_snapshot(id, width, height)
        .await?;
    let mut response = Response::new(axum::body::Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("image/jpeg"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

fn bounded_dimension(
    params: &std::collections::HashMap<String, String>,
    name: &str,
) -> Result<Option<u32>, ApiError> {
    let value = query_u32(params, name)?;
    if let Some(value) = value
        && !(16..=4096).contains(&value)
    {
        return Err(ApiError::bad_request(format!(
            "invalid {name}: must be between 16 and 4096 (got {value})"
        )));
    }
    Ok(value)
}

pub async fn stream(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
) -> Result<Response, ApiError> {
    auth.require_authenticated()?;
    let id = parse_camera_id(&id_text)?;
    let _camera = camera_for_read(&state, &auth, id)?;
    let MjpegStream {
        content_type,
        stream,
    } = state.capture.open_stream(id).await?;
    let mut response = Response::new(axum::body::Body::from_stream(stream));
    let headers = response.headers_mut();
    let value = header::HeaderValue::from_str(&content_type)
        .unwrap_or_else(|_| header::HeaderValue::from_static(hub_capture::CAPTURE_CONTENT_TYPE));
    headers.insert(header::CONTENT_TYPE, value);
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

pub async fn camera_state(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
) -> Result<Response, ApiError> {
    auth.require_authenticated()?;
    let id = parse_camera_id(&id_text)?;
    let _camera = camera_for_read(&state, &auth, id)?;
    let mut camera_state = state.camera_state(id).await;
    if !auth.is_admin() {
        camera_state.voice = None;
    }
    ok(&camera_state)
}

pub async fn ptz(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
    JsonBody(request): JsonBody<PtzRequest>,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    let id = parse_camera_id(&id_text)?;
    let camera = state
        .store
        .get_camera(id)?
        .ok_or_else(|| ApiError::not_found("camera not found"))?;
    let capability = match request.action.as_str() {
        "detect" => state.capture.ptz_detect(&camera).await,
        "move" => {
            let (pan, tilt, zoom) = request.move_axes()?;
            state.capture.ptz_move(&camera, pan, tilt, zoom).await?
        }
        "stop" => state.capture.ptz_stop(&camera).await?,
        _ => return Err(ApiError::bad_request("action must be detect, move or stop")),
    };
    ok(&json!({"ok": true, "ptz": capability}))
}

pub async fn events(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, ApiError> {
    auth.require_authenticated()?;
    let id = parse_camera_id(&id_text)?;
    let _camera = camera_for_read(&state, &auth, id)?;
    let params = query_params(&uri);
    let limit = query_u32(&params, "limit")?.unwrap_or(50).clamp(1, 200);
    let since = params
        .get("since")
        .map(String::as_str)
        .filter(|value| !value.is_empty());
    let records = state.store.list_events(id, limit, since)?;
    ok(&json!({"events": records}))
}

pub async fn notifications_test(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
    JsonBody(request): JsonBody<NotificationTestRequest>,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    let id = parse_camera_id(&id_text)?;
    let camera = state
        .store
        .get_camera(id)?
        .ok_or_else(|| ApiError::not_found("camera not found"))?;
    let service = parse_test_service(&request.service)?;
    let test_camera = apply_config_override(camera, service, request.config)?;
    let result = state
        .notifications
        .test_notification(id, &test_camera, service)
        .await;
    if result.ok {
        pure_ok()
    } else {
        Err(ApiError::bad_request(result.message))
    }
}

fn parse_test_service(text: &str) -> Result<TestService, ApiError> {
    match text {
        "webhook" => Ok(TestService::Webhook),
        "shell" => Ok(TestService::Shell),
        "email" => Ok(TestService::Email),
        "telegram" => Ok(TestService::Telegram),
        "upload" => Ok(TestService::Upload),
        _ => Err(ApiError::bad_request(
            "service must be webhook, shell, email, telegram or upload",
        )),
    }
}

fn apply_config_override(
    mut camera: CameraConfig,
    service: TestService,
    config: Option<serde_json::Value>,
) -> Result<CameraConfig, ApiError> {
    let Some(value) = config else {
        return Ok(camera);
    };
    let original = camera.clone();
    match service {
        TestService::Webhook => {
            camera.notifications.webhook =
                serde_json::from_value::<WebhookSettings>(value).map_err(invalid_config)?;
        }
        TestService::Shell => {
            camera.notifications.shell =
                serde_json::from_value::<ShellSettings>(value).map_err(invalid_config)?;
        }
        TestService::Email => {
            camera.notifications.email =
                serde_json::from_value::<EmailSettings>(value).map_err(invalid_config)?;
        }
        TestService::Telegram => {
            camera.notifications.telegram =
                serde_json::from_value::<TelegramSettings>(value).map_err(invalid_config)?;
        }
        TestService::Upload => {
            camera.upload =
                serde_json::from_value::<UploadSettings>(value).map_err(invalid_config)?;
        }
    }
    camera.preserve_secrets_from(&original);
    camera.validate()?;
    Ok(camera)
}

fn invalid_config(error: serde_json::Error) -> ApiError {
    ApiError::bad_request(format!("invalid notification config: {error}"))
}

pub async fn action(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path((id_text, action)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    let id = parse_camera_id(&id_text)?;
    let camera = state
        .store
        .get_camera(id)?
        .ok_or_else(|| ApiError::not_found("camera not found"))?;
    crate::actions::execute(&state, &camera, &action).await
}
