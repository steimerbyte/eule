//! Route table and shared camera lookup helpers.

mod auth;
mod cameras;
mod media;
mod settings;
mod static_files;
mod system;
mod voice;

use axum::Router;
use axum::middleware;
use axum::routing::{delete, get, post};
use hub_core::CameraConfig;

use crate::auth_mw::auth_middleware;
use crate::error::ApiError;
use crate::extract::RequestAuth;
use crate::state::AppState;

/// Builds the complete axum router with auth middleware and SPA fallback.
pub fn build_router(state: AppState) -> Router {
    let api = Router::new()
        .merge(auth_routes())
        .merge(settings_routes())
        .merge(camera_routes())
        .merge(media_routes())
        .merge(system_routes());
    Router::new()
        .merge(api)
        .fallback(static_files::fallback)
        .method_not_allowed_fallback(static_files::method_not_allowed)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        .with_state(state)
}

fn auth_routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/setup/status", get(auth::setup_status))
        .route("/api/v1/setup", post(auth::setup_submit))
        .route("/api/v1/auth/login", post(auth::login))
        .route("/api/v1/auth/logout", post(auth::logout))
        .route("/api/v1/me", get(auth::me))
        .route("/api/v1/auth/password", post(auth::change_password))
        .route(
            "/api/v1/auth/settings",
            get(auth::get_auth_settings).put(auth::put_auth_settings),
        )
        .route(
            "/api/v1/apikeys",
            get(auth::list_api_keys).post(auth::create_api_key),
        )
        .route("/api/v1/apikeys/{id}", delete(auth::delete_api_key))
}

fn settings_routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/health", get(settings::health))
        .route("/api/v1/manifest", get(settings::manifest))
        .route("/api/v1/openapi.json", get(settings::openapi))
        .route(
            "/api/v1/settings",
            get(settings::get_settings).put(settings::put_settings),
        )
        .route("/api/v1/settings/dump", get(settings::settings_dump))
        .route("/api/v1/backup", post(settings::backup))
        .route("/api/v1/backup/restore", post(settings::restore))
}

fn camera_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/cameras",
            get(cameras::list_cameras).post(cameras::create_camera),
        )
        .route("/api/v1/cameras/test", post(cameras::test_new_camera))
        .route(
            "/api/v1/cameras/{id}",
            get(cameras::get_camera)
                .put(cameras::update_camera)
                .delete(cameras::delete_camera),
        )
        .route(
            "/api/v1/cameras/{id}/test",
            post(cameras::test_saved_camera),
        )
        .route("/api/v1/cameras/{id}/snapshot.jpg", get(cameras::snapshot))
        .route("/api/v1/cameras/{id}/stream.mjpg", get(cameras::stream))
        .route("/api/v1/cameras/{id}/state", get(cameras::camera_state))
        .route("/api/v1/cameras/{id}/ptz", post(cameras::ptz))
        .route("/api/v1/cameras/{id}/voice/detect", post(voice::detect))
        .route("/api/v1/cameras/{id}/voice/stream", get(voice::stream))
        .route(
            "/api/v1/cameras/{id}/actions/{action}",
            post(cameras::action),
        )
        .route("/api/v1/cameras/{id}/events", get(cameras::events))
        .route(
            "/api/v1/cameras/{id}/notifications/test",
            post(cameras::notifications_test),
        )
}

fn media_routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/cameras/{id}/media", get(media::list_media))
        .route(
            "/api/v1/cameras/{id}/media/delete",
            post(media::delete_media),
        )
        .route("/api/v1/cameras/{id}/media/zip", get(media::zip_media))
        .route(
            "/api/v1/cameras/{id}/media/timelapse",
            post(media::create_timelapse),
        )
        .route(
            "/api/v1/media/timelapse/{token}",
            get(media::download_timelapse),
        )
        .route("/api/v1/media/file", get(media::media_file))
        .route("/api/v1/media/thumbnail", get(media::media_thumbnail))
}

fn system_routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/system/stats", get(system::system_stats))
        .route("/api/v1/system/info", get(system::system_info))
        .route("/api/v1/logs", get(system::list_logs))
        .route("/api/v1/logs/{name}", get(system::read_log))
        .route("/api/v1/discover/devices", get(system::discover_devices))
}

/// Parses a positive camera id path segment.
pub(crate) fn parse_camera_id(text: &str) -> Result<u64, ApiError> {
    text.parse::<u64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(|| ApiError::bad_request("invalid camera id"))
}

/// Loads a camera for read access and enforces guest admin-only hiding.
pub(crate) fn camera_for_read(
    state: &AppState,
    auth: &RequestAuth,
    id: u64,
) -> Result<CameraConfig, ApiError> {
    let camera = state
        .store
        .get_camera(id)?
        .ok_or_else(|| ApiError::not_found("camera not found"))?;
    if !auth.is_admin() && camera.admin_only {
        return Err(ApiError::forbidden("admin-only camera"));
    }
    Ok(camera)
}
