//! OpenAPI 3.0.3 document describing the complete v1 HTTP API.

use hub_core::{APP_DISPLAY_NAME, APP_TAGLINE};
use serde_json::{Value, json};

/// Returns the OpenAPI 3.0.3 JSON document for `/api/v1/openapi.json`.
pub fn document() -> Value {
    json!({
        "openapi": "3.0.3",
        "info": info(),
        "servers": [{"url": "/"}],
        "tags": tags(),
        "components": components(),
        "security": [{"cookieAuth": []}, {"apiKeyAuth": []}],
        "paths": paths()
    })
}

fn info() -> Value {
    json!({
        "title": format!("{APP_DISPLAY_NAME} API"),
        "version": env!("CARGO_PKG_VERSION"),
        "description": format!("{APP_DISPLAY_NAME} – {APP_TAGLINE}: capture, motion detection, media library, notifications and system monitoring.")
    })
}

fn tags() -> Value {
    json!([
        {"name": "auth", "description": "Setup, sessions, auth settings and API keys"},
        {"name": "settings", "description": "Hub settings, backup, restore and manifests"},
        {"name": "cameras", "description": "Camera configuration, capture and actions"},
        {"name": "media", "description": "Media library, files, thumbnails, zip and timelapse"},
        {"name": "system", "description": "System stats, info, logs and device discovery"}
    ])
}

fn components() -> Value {
    json!({
        "securitySchemes": {
            "cookieAuth": {"type": "apiKey", "in": "cookie", "name": "hub_session", "description": "Session cookie; mutations also require X-CSRF-Token."},
            "apiKeyAuth": {"type": "apiKey", "in": "header", "name": "X-API-Key", "description": "Admin API key (ch_ prefix); Authorization: Bearer is also accepted."},
            "csrfHeader": {"type": "apiKey", "in": "header", "name": "X-CSRF-Token", "description": "CSRF token from /me for cookie-session mutations."}
        },
        "schemas": schemas()
    })
}

fn schemas() -> Value {
    json!({
        "Error": {"type": "object", "required": ["error"], "properties": {"error": {"type": "string"}}},
        "Settings": {"type": "object", "description": "Global hub settings document (general, storage, system)."},
        "CameraConfig": {"type": "object", "description": "Full camera configuration; secrets are write-only.", "properties": {"ptz": {"$ref": "#/components/schemas/PtzSettings"}, "voice": {"$ref": "#/components/schemas/VoiceSettings"}}},
        "CameraPublic": {"type": "object", "description": "Redacted camera configuration with urls and runtime state.", "properties": {"ptz": {"$ref": "#/components/schemas/PtzSettingsPublic"}, "voice": {"$ref": "#/components/schemas/VoiceSettingsPublic", "nullable": true, "description": "Admin-only; omitted/null for guests."}, "state": {"$ref": "#/components/schemas/CameraState"}}},
        "CameraState": {"type": "object", "properties": {"online": {"type": "boolean"}, "motion": {"type": "boolean"}, "paused": {"type": "boolean"}, "recording": {"type": "boolean"}, "last_motion_at": {"type": "string", "nullable": true}, "last_error": {"type": "string", "nullable": true}, "ptz": {"$ref": "#/components/schemas/PtzCapability"}, "voice": {"$ref": "#/components/schemas/VoiceState", "nullable": true, "description": "Admin-only; omitted/null for guests."}}},
        "PtzSettings": {"type": "object", "properties": {"enabled": {"type": "boolean"}, "device_url": {"type": "string"}, "profile_token": {"type": "string"}, "username": {"type": "string"}, "password": {"type": "string", "writeOnly": true}}},
        "PtzSettingsPublic": {"type": "object", "properties": {"enabled": {"type": "boolean"}, "device_url": {"type": "string"}, "profile_token": {"type": "string"}, "username": {"type": "string"}, "password_set": {"type": "boolean"}}},
        "PtzCapability": {"type": "object", "properties": {"available": {"type": "boolean"}, "protocol": {"type": "string", "enum": ["onvif", "v4l2"], "nullable": true}, "detected": {"type": "boolean"}, "reason": {"type": "string", "nullable": true}, "detected_at": {"type": "string", "nullable": true}}},
        "PtzRequest": {"type": "object", "required": ["action"], "additionalProperties": false, "properties": {"action": {"type": "string", "enum": ["detect", "move", "stop"]}, "pan": {"type": "number", "minimum": -1, "maximum": 1, "nullable": true}, "tilt": {"type": "number", "minimum": -1, "maximum": 1, "nullable": true}, "zoom": {"type": "number", "minimum": -1, "maximum": 1, "nullable": true}}},
        "PtzResponse": {"type": "object", "required": ["ok", "ptz"], "properties": {"ok": {"type": "boolean"}, "ptz": {"$ref": "#/components/schemas/PtzCapability"}}},
        "VoiceOutput": {"type": "string", "enum": ["system", "camera"], "default": "system"},
        "VoiceProtocol": {"type": "string", "enum": ["system", "onvif"]},
        "VoiceSettings": {"type": "object", "additionalProperties": false, "properties": {"output": {"$ref": "#/components/schemas/VoiceOutput"}}},
        "VoiceSettingsPublic": {"type": "object", "additionalProperties": false, "properties": {"output": {"$ref": "#/components/schemas/VoiceOutput"}}},
        "VoiceCapability": {"type": "object", "properties": {"available": {"type": "boolean"}, "protocol": {"$ref": "#/components/schemas/VoiceProtocol", "nullable": true}, "detected": {"type": "boolean"}, "reason": {"type": "string", "nullable": true}, "detected_at": {"type": "string", "nullable": true}}},
        "VoiceState": {"type": "object", "properties": {"active": {"type": "boolean"}, "active_output": {"$ref": "#/components/schemas/VoiceOutput", "nullable": true}, "system_speaker": {"$ref": "#/components/schemas/VoiceCapability"}, "camera_speaker": {"$ref": "#/components/schemas/VoiceCapability"}}},
        "VoiceDetectResponse": {"type": "object", "required": ["ok", "voice"], "properties": {"ok": {"type": "boolean"}, "voice": {"$ref": "#/components/schemas/VoiceState"}}},
        "EventRecord": {"type": "object", "properties": {"id": {"type": "integer"}, "camera_id": {"type": "integer"}, "type": {"type": "string", "enum": ["motion", "snapshot", "movie", "action"]}, "started_at": {"type": "string"}, "ended_at": {"type": "string", "nullable": true}, "details": {"type": "string"}, "picture_path": {"type": "string", "nullable": true}, "movie_path": {"type": "string", "nullable": true}}},
        "MediaItem": {"type": "object", "properties": {"path": {"type": "string"}, "name": {"type": "string"}, "kind": {"type": "string"}, "size_bytes": {"type": "integer"}, "mtime": {"type": "integer"}, "date": {"type": "string"}, "duration_seconds": {"type": "number"}, "thumbnail_url": {"type": "string"}, "url": {"type": "string"}}},
        "MediaPage": {"type": "object", "properties": {"items": {"type": "array", "items": {"$ref": "#/components/schemas/MediaItem"}}, "next_cursor": {"type": "string", "nullable": true}}},
        "MeResponse": {"type": "object", "properties": {"authenticated": {"type": "boolean"}, "auth_enabled": {"type": "boolean"}, "setup_required": {"type": "boolean"}, "user": {"type": "object", "nullable": true}, "csrf_token": {"type": "string", "nullable": true}}},
        "ApiKeySummary": {"type": "object", "properties": {"id": {"type": "string"}, "name": {"type": "string"}, "created_at": {"type": "string"}, "last_used_at": {"type": "string", "nullable": true}}},
        "SystemStats": {"type": "object", "description": "CPU, memory, optional GPU, disk and uptime metrics."},
        "SystemInfo": {"type": "object", "description": "Hub/version and host details."},
        "AppManifest": {"type": "object", "description": "PWA web app manifest."}
    })
}

fn paths() -> Value {
    json!({
        "/api/v1/health": {"get": public_op("Health check", "system", "OK")},
        "/api/v1/manifest": {"get": public_op("Web app manifest", "settings", "OK")},
        "/api/v1/openapi.json": {"get": public_op("OpenAPI document", "settings", "OK")},
        "/api/v1/setup/status": {"get": public_op("First-run setup status", "auth", "OK")},
        "/api/v1/setup": {"post": public_op("Complete first-run setup", "auth", "MeResponse")},
        "/api/v1/auth/login": {"post": public_op("Log in and set session cookie", "auth", "MeResponse")},
        "/api/v1/auth/logout": {"post": op("Log out (session only)", "auth", "ok")},
        "/api/v1/me": {"get": public_op("Current session/auth state", "auth", "MeResponse")},
        "/api/v1/auth/password": {"post": op("Change own password", "auth", "ok")},
        "/api/v1/auth/settings": {
            "get": op("Read auth settings (session admin)", "auth", "ok"),
            "put": op("Update auth settings (session admin, CSRF)", "auth", "ok")
        },
        "/api/v1/apikeys": {
            "get": op("List API keys (session admin)", "auth", "ok"),
            "post": op("Create API key (session admin, CSRF)", "auth", "created")
        },
        "/api/v1/apikeys/{id}": {"delete": op_with_path("Delete API key (session admin, CSRF)", "auth", "ok", "id")},
        "/api/v1/settings": {
            "get": op("Read hub settings", "settings", "Settings"),
            "put": op("Update hub settings", "settings", "Settings")
        },
        "/api/v1/settings/dump": {"get": op("Redacted configuration dump (session admin)", "settings", "ok")},
        "/api/v1/backup": {"post": op("Download settings+cameras backup tar.gz (session admin, CSRF)", "settings", "binary")},
        "/api/v1/backup/restore": {"post": op("Restore settings/cameras from tar.gz (session admin, CSRF)", "settings", "ok")},
        "/api/v1/cameras": {
            "get": op("List cameras visible to the caller", "cameras", "ok"),
            "post": op("Create camera", "cameras", "created")
        },
        "/api/v1/cameras/test": {"post": op("Test an unsaved camera config", "cameras", "ok")},
        "/api/v1/cameras/{id}": {
            "get": op_with_path("Get camera", "cameras", "CameraPublic", "id"),
            "put": op_with_path("Update camera", "cameras", "CameraPublic", "id"),
            "delete": op_with_path("Delete camera", "cameras", "ok", "id")
        },
        "/api/v1/cameras/{id}/test": {"post": op_with_path("Probe saved camera source", "cameras", "ok", "id")},
        "/api/v1/cameras/{id}/snapshot.jpg": {"get": binary_op("Current JPEG snapshot", "cameras")},
        "/api/v1/cameras/{id}/stream.mjpg": {"get": binary_op("Live MJPEG stream proxy", "cameras")},
        "/api/v1/cameras/{id}/state": {"get": op_with_path("Camera runtime state", "cameras", "CameraState", "id")},
        "/api/v1/cameras/{id}/ptz": {"post": ptz_op()},
        "/api/v1/cameras/{id}/voice/detect": {"post": voice_detect_op()},
        "/api/v1/cameras/{id}/voice/stream": {"get": voice_stream_op()},
        "/api/v1/cameras/{id}/actions/{action}": {"post": op_with_params("Run built-in or custom camera action", "cameras", "ok", &["id", "action"])},
        "/api/v1/cameras/{id}/events": {"get": op_with_path("List camera events (newest first)", "cameras", "ok", "id")},
        "/api/v1/cameras/{id}/notifications/test": {"post": op_with_path("Test a notification or upload config", "cameras", "ok", "id")},
        "/api/v1/cameras/{id}/media": {"get": op_with_path("List camera media page", "media", "MediaPage", "id")},
        "/api/v1/cameras/{id}/media/delete": {"post": op_with_path("Delete media paths or group", "media", "ok", "id")},
        "/api/v1/cameras/{id}/media/zip": {"get": binary_op_with_path("Download media group zip", "media", "id")},
        "/api/v1/cameras/{id}/media/timelapse": {"post": op_with_path("Create timelapse and token URL", "media", "ok", "id")},
        "/api/v1/media/timelapse/{token}": {"get": op_with_path("Download timelapse by token", "media", "binary", "token")},
        "/api/v1/media/file": {"get": op_with_query("Serve media file with Range support", "media", "binary", &["path", "download"])},
        "/api/v1/media/thumbnail": {"get": op_with_query("Serve cached JPEG thumbnail", "media", "binary", &["path"])},
        "/api/v1/system/stats": {"get": op("Current system statistics", "system", "SystemStats")},
        "/api/v1/system/info": {"get": op("System and host information", "system", "SystemInfo")},
        "/api/v1/logs": {"get": op("List hub log files", "system", "ok")},
        "/api/v1/logs/{name}": {"get": op_with_path("Tail a hub log file", "system", "text", "name")},
        "/api/v1/discover/devices": {"get": op("Discover local V4L2 capture devices", "system", "ok")}
    })
}

fn op(summary: &str, tag: &str, schema: &str) -> Value {
    json!({
        "summary": summary,
        "tags": [tag],
        "responses": responses(schema)
    })
}

fn public_op(summary: &str, tag: &str, schema: &str) -> Value {
    json!({
        "summary": summary,
        "tags": [tag],
        "security": [],
        "responses": responses(schema)
    })
}

fn binary_op(summary: &str, tag: &str) -> Value {
    json!({
        "summary": summary,
        "tags": [tag],
        "responses": {
            "200": {"description": "OK", "content": {"application/octet-stream": {"schema": {"type": "string", "format": "binary"}}}},
            "400": error_response(), "401": error_response(), "403": error_response(),
            "404": error_response(), "503": error_response()
        }
    })
}

fn binary_op_with_path(summary: &str, tag: &str, path_param: &str) -> Value {
    let mut value = binary_op(summary, tag);
    if let Some(object) = value.as_object_mut() {
        object.insert("parameters".to_owned(), path_parameters(&[path_param]));
    }
    value
}

fn op_with_path(summary: &str, tag: &str, schema: &str, path_param: &str) -> Value {
    let mut value = op(summary, tag, schema);
    if let Some(object) = value.as_object_mut() {
        object.insert("parameters".to_owned(), path_parameters(&[path_param]));
    }
    value
}

fn op_with_params(summary: &str, tag: &str, schema: &str, params: &[&str]) -> Value {
    let mut value = op(summary, tag, schema);
    if let Some(object) = value.as_object_mut() {
        object.insert("parameters".to_owned(), path_parameters(params));
    }
    value
}

fn ptz_op() -> Value {
    json!({
        "summary": "Detect, move or stop camera PTZ (admin, CSRF)",
        "tags": ["cameras"],
        "parameters": path_parameters(&["id"]),
        "requestBody": {
            "required": true,
            "content": {"application/json": {"schema": {"$ref": "#/components/schemas/PtzRequest"}}}
        },
        "responses": {
            "200": {"description": "OK", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/PtzResponse"}}}},
            "400": error_response(), "401": error_response(), "403": error_response(),
            "404": error_response(), "409": error_response(), "415": error_response(),
            "502": error_response()
        }
    })
}

fn voice_detect_op() -> Value {
    json!({
        "summary": "Detect system and camera speaker capabilities (admin; API key allowed; CSRF for sessions)",
        "tags": ["cameras"],
        "parameters": path_parameters(&["id"]),
        "responses": {
            "200": {"description": "OK", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/VoiceDetectResponse"}}}},
            "401": error_response(), "403": error_response(), "404": error_response()
        }
    })
}

fn voice_stream_op() -> Value {
    json!({
        "summary": "WebSocket live voice output to the system speaker (admin browser session)",
        "description": "WebSocket upgrade endpoint. Requires an admin browser session (API keys are rejected with 403), a matching Origin/Host header and, when auth is enabled, the session CSRF token in the first frame. Wire protocol: client sends {\"type\":\"start\",\"output\":\"system\"|\"camera\",\"csrf_token\":\"...\"} within 5 s; server replies {\"type\":\"ready\",\"output\":\"system\",\"max_seconds\":60,\"format\":\"pcm_s16le\",\"sample_rate\":16000,\"channels\":1}; client streams binary PCM frames (<= 8 KiB each, <= 4 MiB total, <= 60 s, idle timeout 5 s) and ends with {\"type\":\"stop\"}; server answers {\"type\":\"stopped\"} and closes 1000. In-band errors use {\"type\":\"error\",\"code\",\"message\"} with close codes 4400 bad_request, 4401 unauthorized, 4403 forbidden, 4408 timeout, 4409 busy, 4415 unsupported, 4503 unavailable, 1009 message too big, 1011 player_error. Camera output is detection-only in v1 (unsupported/4415). Concurrent sessions are capped at 4.",
        "tags": ["cameras"],
        "parameters": path_parameters(&["id"]),
        "x-websocket": true,
        "responses": {
            "101": {"description": "Switching Protocols (WebSocket)"},
            "401": error_response(), "403": error_response(), "404": error_response(),
            "503": error_response()
        }
    })
}

fn op_with_query(summary: &str, tag: &str, schema: &str, params: &[&str]) -> Value {
    let mut value = op(summary, tag, schema);
    if let Some(object) = value.as_object_mut() {
        let parameters: Vec<Value> = params
            .iter()
            .map(|name| {
                json!({"name": name, "in": "query", "required": *name == "path", "schema": {"type": "string"}})
            })
            .collect();
        object.insert("parameters".to_owned(), Value::Array(parameters));
    }
    value
}

fn path_parameters(names: &[&str]) -> Value {
    Value::Array(
        names
            .iter()
            .map(|name| json!({"name": name, "in": "path", "required": true, "schema": {"type": "string"}}))
            .collect(),
    )
}

fn responses(schema: &str) -> Value {
    let success = match schema {
        "created" => {
            json!({"201": {"description": "Created", "content": {"application/json": {"schema": {"type": "object"}}}}})
        }
        "binary" => {
            json!({"200": {"description": "OK", "content": {"application/octet-stream": {"schema": {"type": "string", "format": "binary"}}}}})
        }
        "text" => {
            json!({"200": {"description": "OK", "content": {"text/plain": {"schema": {"type": "string"}}}}})
        }
        "ok" => {
            json!({"200": {"description": "OK", "content": {"application/json": {"schema": {"type": "object"}}}}})
        }
        other => {
            json!({"200": {"description": "OK", "content": {"application/json": {"schema": {"$ref": format!("#/components/schemas/{other}")}}}}})
        }
    };
    let mut map = success.as_object().cloned().unwrap_or_default();
    map.insert("400".to_owned(), error_response());
    map.insert("401".to_owned(), error_response());
    map.insert("403".to_owned(), error_response());
    map.insert("404".to_owned(), error_response());
    Value::Object(map)
}

fn error_response() -> Value {
    json!({"description": "Error", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Error"}}}})
}
