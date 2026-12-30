//! Health, manifest, OpenAPI, settings, dump and backup/restore endpoints.

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::Response;
use chrono::{SecondsFormat, Utc};
use hub_core::{APP_DISPLAY_NAME, AppManifest, Capabilities, ManifestIcon, Settings, UserSummary};
use serde_json::json;

use crate::auth_mw::json_response;
use crate::backup::{create_backup, parse_restore};
use crate::error::ApiError;
use crate::extract::{Auth, JsonBody, RestoreBody};
use crate::reply::{json, ok, pure_ok};
use crate::state::AppState;

pub async fn health() -> Response {
    json_response(
        StatusCode::OK,
        json!({
            "status": "ok",
            "ok": true,
            "version": env!("CARGO_PKG_VERSION"),
            "name": APP_DISPLAY_NAME
        }),
    )
}

pub async fn manifest() -> Result<Response, ApiError> {
    let manifest = AppManifest {
        icons: vec![
            ManifestIcon {
                src: "/assets/eule-192.png".to_owned(),
                sizes: "192x192".to_owned(),
                icon_type: "image/png".to_owned(),
            },
            ManifestIcon {
                src: "/assets/eule-512.png".to_owned(),
                sizes: "512x512".to_owned(),
                icon_type: "image/png".to_owned(),
            },
            ManifestIcon {
                src: "/favicon.svg".to_owned(),
                sizes: "any".to_owned(),
                icon_type: "image/svg+xml".to_owned(),
            },
        ],
        ..AppManifest::default()
    };
    ok(&manifest)
}

pub async fn openapi() -> Result<Response, ApiError> {
    json(StatusCode::OK, &crate::openapi::document())
}

pub async fn get_settings(
    State(state): State<AppState>,
    Auth(auth): Auth,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    ok(&state.store.get_settings()?)
}

pub async fn put_settings(
    State(state): State<AppState>,
    Auth(auth): Auth,
    JsonBody(settings): JsonBody<Settings>,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    settings.validate()?;
    validate_timezone(&settings)?;
    let previous = state.store.get_settings()?;
    state.store.update_settings(&settings)?;
    if let Err(error) = state.apply_settings_change(&previous, &settings).await {
        if let Err(rollback) = state.store.update_settings(&previous) {
            tracing::error!(error = %rollback, "failed to roll back settings after apply error");
        }
        return Err(error);
    }
    ok(&settings)
}

pub async fn settings_dump(
    State(state): State<AppState>,
    Auth(auth): Auth,
) -> Result<Response, ApiError> {
    auth.require_admin_session()?;
    let settings = state.store.get_settings()?;
    let raw_cameras = state.store.list_cameras()?;
    let mut cameras = Vec::with_capacity(raw_cameras.len());
    for camera in &raw_cameras {
        cameras.push(state.camera_public(camera).await);
    }
    let users: Vec<UserSummary> = state
        .store
        .list_users()?
        .into_iter()
        .map(|user| UserSummary {
            username: user.username,
            role: user.role,
            capabilities: Capabilities::for_role(user.role),
        })
        .collect();
    let api_keys = state.auth.list_api_keys()?;
    let generated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    ok(&json!({
        "generated_at": generated_at,
        "settings": settings,
        "cameras": cameras,
        "users": users,
        "api_keys": api_keys,
    }))
}

pub async fn backup(State(state): State<AppState>, Auth(auth): Auth) -> Result<Response, ApiError> {
    auth.require_admin_session()?;
    let settings = state.store.get_settings()?;
    let cameras = state.store.list_cameras()?;
    let bytes = create_backup(&settings, &cameras)?;
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let disposition = format!("attachment; filename=\"camera-hub-backup-{stamp}.tar.gz\"");
    let mut response = Response::new(axum::body::Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/gzip"),
    );
    let value = header::HeaderValue::from_str(&disposition)
        .map_err(|_| ApiError::internal("invalid backup filename"))?;
    headers.insert(header::CONTENT_DISPOSITION, value);
    Ok(response)
}

pub async fn restore(
    State(state): State<AppState>,
    Auth(auth): Auth,
    RestoreBody(body): RestoreBody,
) -> Result<Response, ApiError> {
    auth.require_admin_session()?;
    let payload = parse_restore(&body)?;
    let previous_settings = state.store.get_settings()?;
    let previous_cameras = state.store.list_cameras()?;
    let settings = payload.settings.unwrap_or(previous_settings.clone());
    let cameras = payload.cameras.unwrap_or(previous_cameras);
    validate_restore(&settings, &cameras)?;
    state
        .store
        .replace_settings_and_cameras(&settings, &cameras)?;
    state
        .apply_settings_change(&previous_settings, &settings)
        .await?;
    if let Err(error) = state.reconcile_cameras().await {
        tracing::warn!(error = %error, "camera reconcile after restore failed");
    }
    pure_ok()
}

fn validate_timezone(settings: &Settings) -> Result<(), ApiError> {
    settings
        .general
        .timezone
        .parse::<chrono_tz::Tz>()
        .map(|_| ())
        .map_err(|_| {
            ApiError::bad_request(format!(
                "invalid general.timezone '{}'",
                settings.general.timezone
            ))
        })
}

fn validate_restore(
    settings: &Settings,
    cameras: &[hub_core::CameraConfig],
) -> Result<(), ApiError> {
    settings.validate()?;
    validate_timezone(settings)?;
    let mut seen_ids = std::collections::HashSet::new();
    for camera in cameras {
        camera.validate()?;
        if camera.id > 0 && !seen_ids.insert(camera.id) {
            return Err(ApiError::bad_request(format!(
                "duplicate camera id {} in cameras.json",
                camera.id
            )));
        }
    }
    Ok(())
}
