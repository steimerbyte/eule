//! Camera media library and media file serving endpoints.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::path::Path as FsPath;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use futures_util::Stream;
use hub_core::{MediaKind, parse_media_rel_path};
use hub_media::{ListMediaQuery, TimelapseRequest, ZipDownload, content_type_for_path, range_info};
use serde::Deserialize;
use serde_json::json;
use tokio::fs::File as TokioFile;
use tokio::io::{AsyncReadExt, Take};
use tokio_util::io::ReaderStream;

use crate::error::ApiError;
use crate::extract::{Auth, JsonBody, query_params, query_u32};
use crate::reply::ok;
use crate::routes::{camera_for_read, parse_camera_id};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteMediaBody {
    #[serde(default)]
    paths: Option<Vec<String>>,
    #[serde(default)]
    all: Option<bool>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    date: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimelapseBody {
    date: String,
    #[serde(default)]
    fps: Option<u32>,
}

pub async fn list_media(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, ApiError> {
    auth.require_authenticated()?;
    let id = parse_camera_id(&id_text)?;
    let _camera = camera_for_read(&state, &auth, id)?;
    let params = query_params(&uri);
    let kind = parse_kind(params.get("kind").map(String::as_str))?;
    let limit = query_u32(&params, "limit")?.unwrap_or(60).clamp(1, 200) as usize;
    let cursor = params
        .get("cursor")
        .cloned()
        .filter(|value| !value.is_empty());
    let mut query = ListMediaQuery::new(id, kind);
    query.limit = limit;
    query.cursor = cursor;
    let page = state.current_media().list_media(&query)?;
    ok(&page)
}

pub async fn delete_media(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
    JsonBody(body): JsonBody<DeleteMediaBody>,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    let id = parse_camera_id(&id_text)?;
    if state.store.get_camera(id)?.is_none() {
        return Err(ApiError::not_found("camera not found"));
    }
    let media = state.current_media();
    let deleted = match (body.paths, body.all) {
        (Some(paths), None) => {
            if body.kind.is_some() || body.date.is_some() {
                return Err(ApiError::bad_request(
                    "paths cannot be combined with kind or date",
                ));
            }
            media.delete_group(id, MediaKind::Pictures, None, Some(&paths))?
        }
        (None, Some(true)) => {
            let kind_text = body
                .kind
                .ok_or_else(|| ApiError::bad_request("kind is required when all is true"))?;
            let kind = parse_kind(Some(&kind_text))?;
            let date = body.date.filter(|value| !value.is_empty());
            media.delete_group(id, kind, date.as_deref(), None)?
        }
        (None, Some(false)) => {
            return Err(ApiError::bad_request(
                "all must be true or paths must be provided",
            ));
        }
        (Some(_), Some(_)) => {
            return Err(ApiError::bad_request(
                "paths and all are mutually exclusive",
            ));
        }
        (None, None) => {
            return Err(ApiError::bad_request("paths or all is required"));
        }
    };
    ok(&json!({"ok": true, "deleted": deleted}))
}

pub async fn zip_media(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, ApiError> {
    auth.require_authenticated()?;
    let id = parse_camera_id(&id_text)?;
    let _camera = camera_for_read(&state, &auth, id)?;
    let params = query_params(&uri);
    let kind = parse_kind(params.get("kind").map(String::as_str))?;
    let date = params
        .get("date")
        .cloned()
        .filter(|value| !value.is_empty());
    let timeout_seconds = state.store.get_settings()?.system.zip_timeout_seconds;
    let media = state.current_media();
    let download = media
        .zip_group(
            id,
            kind,
            date.as_deref(),
            Duration::from_secs(u64::from(timeout_seconds)),
        )
        .await?;
    let file = match File::open(&download.path) {
        Ok(file) => file,
        Err(error) => {
            let _ = tokio::fs::remove_file(&download.path).await;
            return Err(ApiError::internal(error.to_string()));
        }
    };
    let bytes_file = tokio::fs::File::from_std(file);
    let _ = tokio::fs::remove_file(&download.path).await;
    let size_bytes = download.size_bytes;
    let filename = download.filename.clone();
    let stream = ZipBodyStream {
        inner: ReaderStream::new(bytes_file),
        _download: download,
    };
    let mut response = Response::new(axum::body::Body::from_stream(stream));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/zip"),
    );
    headers.insert(
        header::CONTENT_LENGTH,
        header::HeaderValue::from(size_bytes),
    );
    insert_disposition(headers, "attachment", &filename);
    Ok(response)
}

struct ZipBodyStream {
    inner: ReaderStream<TokioFile>,
    _download: ZipDownload,
}

impl Stream for ZipBodyStream {
    type Item = <ReaderStream<TokioFile> as Stream>::Item;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.inner).poll_next(cx)
    }
}

pub async fn create_timelapse(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
    JsonBody(body): JsonBody<TimelapseBody>,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    let id = parse_camera_id(&id_text)?;
    let camera = state
        .store
        .get_camera(id)?
        .ok_or_else(|| ApiError::not_found("camera not found"))?;
    let fps = body.fps.unwrap_or(camera.timelapse.fps);
    if !(1..=60).contains(&fps) {
        return Err(ApiError::bad_request(format!(
            "invalid fps: must be between 1 and 60 (got {fps})"
        )));
    }
    if body.date.trim().is_empty() {
        return Err(ApiError::bad_request("date is required"));
    }
    let timeout_seconds = state.store.get_settings()?.system.timelapse_timeout_seconds;
    let request = TimelapseRequest {
        camera_id: id,
        date: Some(body.date),
        start_mtime: None,
        end_mtime: None,
        interval_seconds: camera.timelapse.interval_seconds,
        fps,
        timeout: Duration::from_secs(u64::from(timeout_seconds)),
    };
    let result = state.current_media().build_timelapse(&request).await?;
    ok(&json!({
        "ok": true,
        "name": result.name,
        "url": format!("/api/v1/media/timelapse/{}", result.token),
        "size_bytes": result.size_bytes,
    }))
}

pub async fn download_timelapse(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    auth.require_authenticated()?;
    let media = state.current_media();
    let entry = media.resolve_timelapse(&token)?;
    ensure_media_access(&state, &auth, entry.camera_id)?;
    let range = headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok());
    let content_type = content_type_for_path(&entry.path);
    file_response(
        &entry.path,
        content_type,
        Some(("attachment", entry.name.as_str())),
        range,
    )
}

pub async fn media_file(
    State(state): State<AppState>,
    Auth(auth): Auth,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    auth.require_authenticated()?;
    let params = query_params(&uri);
    let raw_path = required_path(&params)?;
    let parts = parse_media_rel_path(&raw_path)?;
    ensure_media_access(&state, &auth, parts.camera_id)?;
    let media = state.current_media();
    let absolute = media.resolve_media_path(&parts.normalized)?;
    let download = params
        .get("download")
        .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"));
    let basename = parts.normalized.rsplit('/').next().unwrap_or("media.bin");
    let disposition = if download {
        Some(("attachment", basename))
    } else {
        Some(("inline", basename))
    };
    let range = headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok());
    let content_type = content_type_for_path(&absolute);
    file_response(&absolute, content_type, disposition, range)
}

pub async fn media_thumbnail(
    State(state): State<AppState>,
    Auth(auth): Auth,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, ApiError> {
    auth.require_authenticated()?;
    let params = query_params(&uri);
    let raw_path = required_path(&params)?;
    let parts = parse_media_rel_path(&raw_path)?;
    ensure_media_access(&state, &auth, parts.camera_id)?;
    let bytes = state.current_media().thumbnail(&parts.normalized).await?;
    let mut response = Response::new(axum::body::Body::from(bytes));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("image/jpeg"),
    );
    Ok(response)
}

fn required_path(params: &HashMap<String, String>) -> Result<String, ApiError> {
    match params.get("path") {
        Some(value) if !value.is_empty() => Ok(value.clone()),
        _ => Err(ApiError::bad_request("path is required")),
    }
}

fn ensure_media_access(
    state: &AppState,
    auth: &crate::extract::RequestAuth,
    camera_id: u64,
) -> Result<(), ApiError> {
    if auth.is_admin() {
        return Ok(());
    }
    match state.store.get_camera(camera_id)? {
        Some(camera) if !camera.admin_only => Ok(()),
        Some(_) => Err(ApiError::forbidden("admin-only camera")),
        None => Err(ApiError::forbidden("camera not found")),
    }
}

fn parse_kind(text: Option<&str>) -> Result<MediaKind, ApiError> {
    match text {
        None | Some("") => Ok(MediaKind::Pictures),
        Some(value) => Ok(value.parse::<MediaKind>()?),
    }
}

fn file_response(
    path: &FsPath,
    content_type: &'static str,
    disposition: Option<(&str, &str)>,
    range_header: Option<&str>,
) -> Result<Response, ApiError> {
    let mut file = File::open(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => ApiError::not_found("media not found"),
        _ => ApiError::internal(error.to_string()),
    })?;
    let total = file
        .metadata()
        .map_err(|error| ApiError::internal(error.to_string()))?
        .len();
    let mut status = StatusCode::OK;
    let mut content_range = None;
    let mut content_length = total;
    if let Some(range_header) = range_header {
        let byte_range =
            range_info(total, range_header).map_err(|_| ApiError::range_not_satisfiable(total))?;
        file.seek(SeekFrom::Start(byte_range.start))
            .map_err(|error| ApiError::internal(error.to_string()))?;
        content_range = Some(byte_range.content_range());
        content_length = byte_range.len();
        status = StatusCode::PARTIAL_CONTENT;
    }
    let async_file: Take<TokioFile> = TokioFile::from_std(file).take(content_length);
    let mut response = Response::new(axum::body::Body::from_stream(ReaderStream::new(async_file)));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(content_type),
    );
    headers.insert(
        header::ACCEPT_RANGES,
        header::HeaderValue::from_static("bytes"),
    );
    headers.insert(
        header::CONTENT_LENGTH,
        header::HeaderValue::from(content_length),
    );
    if let Some(range) = content_range
        && let Ok(value) = header::HeaderValue::from_str(&range)
    {
        headers.insert(header::CONTENT_RANGE, value);
    }
    if let Some((kind, filename)) = disposition {
        insert_disposition(headers, kind, filename);
    }
    Ok(response)
}

fn insert_disposition(headers: &mut HeaderMap, kind: &str, filename: &str) {
    let sanitized: String = filename
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-' | ' ') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let value = format!("{kind}; filename=\"{sanitized}\"");
    if let Ok(header_value) = header::HeaderValue::from_str(&value) {
        headers.insert(header::CONTENT_DISPOSITION, header_value);
    }
}
