//! Small response builders with consistent JSON content types.

use axum::http::{StatusCode, header};
use axum::response::Response;
use serde::Serialize;

use crate::error::ApiError;

/// Builds a JSON response with `application/json; charset=utf-8`.
pub fn json<T: Serialize>(status: StatusCode, value: &T) -> Result<Response, ApiError> {
    let body = serde_json::to_vec(value)
        .map_err(|error| ApiError::internal(format!("response serialization failed: {error}")))?;
    let mut response = Response::new(axum::body::Body::from(body));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json; charset=utf-8"),
    );
    Ok(response)
}

/// Builds a `200 OK` JSON response.
pub fn ok<T: Serialize>(value: &T) -> Result<Response, ApiError> {
    json(StatusCode::OK, value)
}

/// Builds `{"ok":true}` with `200 OK`.
pub fn pure_ok() -> Result<Response, ApiError> {
    ok(&serde_json::json!({"ok": true}))
}

/// Builds a plain text response with an explicit content type.
pub fn text(status: StatusCode, content_type: &'static str, body: String) -> Response {
    let mut response = Response::new(axum::body::Body::from(body));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(content_type),
    );
    response
}
