//! Static SPA file serving, fallback routing and method-not-allowed handling.

use std::path::{Path, PathBuf};

use axum::extract::{OriginalUri, State};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::error::ApiError;
use crate::state::AppState;

const INDEX_FILE: &str = "index.html";
const PLAIN_NOT_FOUND: &str = "not found";

/// Router fallback: API 404 JSON, non-GET 405 JSON, otherwise static SPA handling.
pub async fn fallback(
    State(state): State<AppState>,
    method: Method,
    OriginalUri(uri): OriginalUri,
) -> Response {
    let path = uri.path();
    if path == "/api" || path.starts_with("/api/") {
        return ApiError::not_found("not found").into_response();
    }
    if method != Method::GET {
        return ApiError::method_not_allowed("method not allowed").into_response();
    }
    serve_static(&state.config.web_dir, path).await
}

/// Handles requests whose path matches a route but with an unsupported method.
pub async fn method_not_allowed() -> ApiError {
    ApiError::method_not_allowed("method not allowed")
}

async fn serve_static(web_dir: &Path, raw_path: &str) -> Response {
    let Ok(decoded) = percent_encoding::percent_decode_str(raw_path).decode_utf8() else {
        return plain_error(StatusCode::NOT_FOUND, PLAIN_NOT_FOUND);
    };
    let Some(relative) = safe_relative(&decoded) else {
        return plain_error(StatusCode::NOT_FOUND, PLAIN_NOT_FOUND);
    };
    let Ok(web_root) = tokio::fs::canonicalize(web_dir).await else {
        return plain_error(StatusCode::NOT_FOUND, PLAIN_NOT_FOUND);
    };
    if !relative.is_empty() {
        if let Some(file) = resolve_existing(&web_root, &relative).await {
            return serve_file(&file, &relative).await;
        }
        if looks_like_asset(&relative) {
            return plain_error(StatusCode::NOT_FOUND, PLAIN_NOT_FOUND);
        }
    }
    match resolve_existing(&web_root, INDEX_FILE).await {
        Some(index) => serve_file(&index, INDEX_FILE).await,
        None => plain_error(StatusCode::NOT_FOUND, PLAIN_NOT_FOUND),
    }
}

/// Decodes and validates a request path into a relative web path (empty = index).
fn safe_relative(path: &str) -> Option<String> {
    let trimmed = path.strip_prefix('/').unwrap_or(path);
    if trimmed.is_empty() {
        return Some(String::new());
    }
    if trimmed.contains('\\') || trimmed.chars().any(char::is_control) {
        return None;
    }
    let mut segments = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return None;
        }
        segments.push(segment);
    }
    Some(segments.join("/"))
}

fn looks_like_asset(relative: &str) -> bool {
    if relative.starts_with("assets/") {
        return true;
    }
    relative
        .rsplit('/')
        .next()
        .is_some_and(|name| name.contains('.') && !name.starts_with('.'))
}

async fn resolve_existing(web_root: &Path, relative: &str) -> Option<PathBuf> {
    let candidate = web_root.join(relative);
    let canonical = tokio::fs::canonicalize(&candidate).await.ok()?;
    if !canonical.starts_with(web_root) {
        return None;
    }
    let metadata = tokio::fs::metadata(&canonical).await.ok()?;
    metadata.is_file().then_some(canonical)
}

async fn serve_file(path: &Path, relative: &str) -> Response {
    let Ok(bytes) = tokio::fs::read(path).await else {
        return plain_error(StatusCode::NOT_FOUND, PLAIN_NOT_FOUND);
    };
    let is_index = relative == INDEX_FILE;
    let content_type = if is_index {
        "text/html; charset=utf-8".to_owned()
    } else {
        let raw = mime_guess::from_path(path)
            .first_raw()
            .unwrap_or("application/octet-stream");
        if raw.starts_with("text/") || raw == "application/javascript" || raw == "image/svg+xml" {
            format!("{raw}; charset=utf-8")
        } else {
            raw.to_owned()
        }
    };
    let mut response = Response::new(axum::body::Body::from(bytes));
    let headers = response.headers_mut();
    if let Ok(value) = header::HeaderValue::from_str(&content_type) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-cache"),
    );
    response
}

fn plain_error(status: StatusCode, message: &'static str) -> Response {
    let mut response = Response::new(axum::body::Body::from(message));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}
