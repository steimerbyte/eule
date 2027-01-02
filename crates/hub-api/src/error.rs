//! JSON error type and conversions from crate errors into HTTP responses.

use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use hub_auth::AuthError;
use hub_capture::CaptureError;
use hub_core::CoreError;
use hub_media::MediaError;
use hub_motion::MotionError;
use hub_store::StoreError;
use serde_json::json;

/// Error rendered as `{"error":"message"}` with an HTTP status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    status: StatusCode,
    message: String,
    content_range: Option<String>,
}

impl ApiError {
    /// Builds an error with an explicit status and message.
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            content_range: None,
        }
    }

    /// 400 Bad Request.
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    /// 401 Unauthorized.
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, message)
    }

    /// 403 Forbidden.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, message)
    }

    /// 404 Not Found.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    /// 405 Method Not Allowed.
    pub fn method_not_allowed(message: impl Into<String>) -> Self {
        Self::new(StatusCode::METHOD_NOT_ALLOWED, message)
    }

    /// 409 Conflict.
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, message)
    }

    /// 502 Bad Gateway.
    pub fn bad_gateway(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, message)
    }

    /// 413 Payload Too Large.
    pub fn payload_too_large(message: impl Into<String>) -> Self {
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, message)
    }

    /// 416 Range Not Satisfiable with `Content-Range: bytes */<size>`.
    pub fn range_not_satisfiable(size: u64) -> Self {
        Self {
            status: StatusCode::RANGE_NOT_SATISFIABLE,
            message: "range not satisfiable".to_owned(),
            content_range: Some(format!("bytes */{size}")),
        }
    }

    /// 429 Too Many Requests.
    pub fn too_many_requests(message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, message)
    }

    /// 503 Service Unavailable.
    pub fn service_unavailable(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, message)
    }

    /// 504 Gateway Timeout.
    pub fn gateway_timeout(message: impl Into<String>) -> Self {
        Self::new(StatusCode::GATEWAY_TIMEOUT, message)
    }

    /// 500 Internal Server Error.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }

    /// Returns the HTTP status of this error.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// Returns the error message.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = json!({"error": self.message}).to_string();
        let mut response = Response::new(axum::body::Body::from(body));
        *response.status_mut() = self.status;
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json; charset=utf-8"),
        );
        if let Some(content_range) = self.content_range
            && let Ok(value) = header::HeaderValue::from_str(&content_range)
        {
            headers.insert(header::CONTENT_RANGE, value);
        }
        response
    }
}

impl From<CoreError> for ApiError {
    fn from(error: CoreError) -> Self {
        Self::bad_request(error.to_string())
    }
}

impl From<AuthError> for ApiError {
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::Core(core) => Self::bad_request(core.to_string()),
            AuthError::SetupRequired => Self::conflict("setup required"),
            AuthError::SetupAlreadyCompleted => Self::conflict("setup already completed"),
            AuthError::InvalidSetupToken | AuthError::SetupTokenUnavailable => {
                Self::forbidden("invalid setup token")
            }
            AuthError::InvalidCredentials => Self::unauthorized("invalid credentials"),
            AuthError::InvalidCurrentPassword => Self::forbidden("invalid current password"),
            AuthError::CurrentPasswordRequired => {
                Self::bad_request("current_password is required to disable authentication")
            }
            AuthError::AuthDisabled => Self::conflict("authentication is disabled"),
            AuthError::Forbidden(message) => Self::forbidden(message),
            AuthError::RateLimited {
                retry_after_seconds,
            } => Self::too_many_requests(format!(
                "too many failed attempts; retry after {retry_after_seconds} seconds"
            )),
            AuthError::PasswordHash | AuthError::RandomUnavailable => {
                Self::internal("authentication backend failure")
            }
            AuthError::LastAdmin => Self::conflict("cannot remove the last admin"),
            AuthError::Store(error) => Self::from(error),
            AuthError::Io(error) => Self::internal(format!("auth storage error: {error}")),
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Validation(core) => Self::bad_request(core.to_string()),
            StoreError::InvalidTimestamp(message) => {
                Self::bad_request(format!("invalid timestamp: {message}"))
            }
            StoreError::Io(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Self::not_found("not found")
            }
            other => Self::internal(other.to_string()),
        }
    }
}

impl From<MediaError> for ApiError {
    fn from(error: MediaError) -> Self {
        match error {
            MediaError::InvalidArgument(message) => Self::bad_request(message),
            MediaError::Core(core) => Self::bad_request(core.to_string()),
            MediaError::InvalidCursor => Self::bad_request("invalid cursor"),
            MediaError::NotFound(message) => Self::not_found(message),
            MediaError::UnsupportedMedia(message) => Self::not_found(message),
            MediaError::PathEscape | MediaError::SymlinkRejected(_) => {
                Self::bad_request("invalid media path")
            }
            MediaError::RangeNotSatisfiable { size } => Self::range_not_satisfiable(size),
            MediaError::InvalidTimezone(message) => {
                Self::bad_request(format!("invalid timezone: {message}"))
            }
            MediaError::Timeout { job } => Self::gateway_timeout(format!("{job} timed out")),
            MediaError::Busy => Self::service_unavailable("media job queue is busy"),
            MediaError::Io(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Self::not_found("media not found")
            }
            MediaError::Storage(message) => Self::service_unavailable(message),
            other => Self::internal(other.to_string()),
        }
    }
}

impl From<CaptureError> for ApiError {
    fn from(error: CaptureError) -> Self {
        match error {
            CaptureError::CameraNotFound(_) => Self::not_found("camera not found"),
            CaptureError::CameraDisabled(_) | CaptureError::Offline(..) | CaptureError::Busy => {
                Self::service_unavailable(error.to_string())
            }
            CaptureError::InvalidConfig(message) | CaptureError::InvalidArgument(message) => {
                Self::bad_request(message)
            }
            CaptureError::PtzUnavailable(reason) => {
                Self::conflict(format!("ptz not available: {reason}"))
            }
            CaptureError::PtzFailed(_) => Self::bad_gateway("ptz request failed"),
            CaptureError::VoiceUnavailable(reason) => {
                Self::conflict(format!("voice not available: {reason}"))
            }
            CaptureError::VoiceUnsupported(_) => Self::bad_request("voice output not supported"),
            CaptureError::VoiceBusy(_) => Self::conflict("voice output is busy"),
            CaptureError::VoiceFailed(_) => Self::bad_gateway("voice playback failed"),
            CaptureError::DuplicateDevice { .. } => Self::bad_request(error.to_string()),
            CaptureError::Snapshot(_)
            | CaptureError::Upstream(_)
            | CaptureError::Timeout(_)
            | CaptureError::InvalidJpeg(_)
            | CaptureError::Spawn(_) => Self::service_unavailable(error.to_string()),
            CaptureError::Io(_) | CaptureError::StatePoisoned => Self::internal(error.to_string()),
        }
    }
}

impl From<MotionError> for ApiError {
    fn from(error: MotionError) -> Self {
        match error {
            MotionError::CameraNotConfigured(_) => Self::not_found("camera not found"),
            MotionError::InvalidConfig(message) => Self::bad_request(message),
            MotionError::EventAlreadyActive(_) => Self::conflict(error.to_string()),
            MotionError::Capture(_) | MotionError::Timeout(_) => {
                Self::service_unavailable(error.to_string())
            }
            MotionError::Decode(_) | MotionError::Store(_) | MotionError::Sink(_) => {
                Self::internal(error.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_busy_maps_to_service_unavailable() {
        let error = ApiError::from(CaptureError::Busy);
        assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(error.message(), "capture pipeline is busy");
    }

    #[test]
    fn ptz_errors_map_to_conflict_and_generic_bad_gateway() {
        let unavailable =
            ApiError::from(CaptureError::PtzUnavailable("PTZ deaktiviert".to_owned()));
        assert_eq!(unavailable.status(), StatusCode::CONFLICT);
        assert!(unavailable.message().contains("PTZ deaktiviert"));

        let failed = ApiError::from(CaptureError::PtzFailed(
            "http://user:secret@192.0.2.50/onvif".to_owned(),
        ));
        assert_eq!(failed.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(failed.message(), "ptz request failed");
    }
}
