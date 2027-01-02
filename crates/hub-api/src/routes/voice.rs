//! Voice output detection and WebSocket talk-back endpoint.

use std::net::SocketAddr;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use hub_capture::{CaptureError, VoiceTalker};
use hub_core::{CameraConfig, VoiceOutput};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::OwnedSemaphorePermit;
use tokio::time::Instant;

use crate::auth_mw::{constant_time_eq, strict_origin_matches};
use crate::error::ApiError;
use crate::extract::{Auth, RequestAuth, is_https};
use crate::reply::ok;
use crate::routes::{camera_for_read, parse_camera_id};
use crate::state::AppState;

const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_DURATION: Duration = Duration::from_secs(60);
const REVALIDATE_INTERVAL: Duration = Duration::from_secs(2);
const MAX_BINARY_MESSAGE: usize = 8 * 1024;
const MAX_TEXT_MESSAGE: usize = 2 * 1024;
const MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024;
const PCM_FORMAT: &str = "pcm_s16le";
const PCM_SAMPLE_RATE: u32 = 16_000;
const PCM_CHANNELS: u8 = 1;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StartFrame {
    #[serde(rename = "type")]
    _kind: StartKind,
    output: VoiceOutput,
    #[serde(default)]
    csrf_token: Option<String>,
}

#[derive(Debug, Deserialize)]
enum StartKind {
    #[serde(rename = "start")]
    Start,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StopFrame {
    #[serde(rename = "type")]
    _kind: StopKind,
}

#[derive(Debug, Deserialize)]
enum StopKind {
    #[serde(rename = "stop")]
    Stop,
}

struct VoiceError {
    code: &'static str,
    message: String,
    close_code: u16,
    close_reason: &'static str,
}

impl VoiceError {
    fn new(
        code: &'static str,
        message: impl Into<String>,
        close_code: u16,
        close_reason: &'static str,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            close_code,
            close_reason,
        }
    }
}

enum SessionIdentity {
    AnonymousAdmin,
    Session {
        token: String,
        csrf_token: Option<String>,
    },
}

struct VoiceContext {
    state: AppState,
    camera: CameraConfig,
    identity: SessionIdentity,
    username: String,
    _permit: OwnedSemaphorePermit,
}

enum FrameOutcome {
    Audio,
    Continue,
    Stop,
    Closed,
    Error(VoiceError),
}

enum SessionEnd {
    Stopped,
    ClientClosed,
    Error(VoiceError),
}

/// `POST /api/v1/cameras/{id}/voice/detect` (admin, CSRF for sessions).
pub async fn detect(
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
    let voice = state.capture.voice_detect(&camera).await;
    ok(&json!({"ok": true, "voice": voice}))
}

/// `GET /api/v1/cameras/{id}/voice/stream` WebSocket upgrade.
pub async fn stream(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(id_text): Path<String>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    auth.require_admin()?;
    if !auth.is_anonymous_admin() && !auth.is_session() {
        return Err(ApiError::forbidden("voice requires browser session"));
    }
    let id = parse_camera_id(&id_text)?;
    let camera = camera_for_read(&state, &auth, id)?;
    let https_request = is_https(
        &headers,
        peer.ip(),
        &state.config.trusted_proxies,
        state.config.tls_enabled,
    );
    if !strict_origin_matches(&headers, https_request) {
        return Err(ApiError::forbidden("invalid origin for voice websocket"));
    }
    let identity = session_identity(&auth)?;
    let username = actor_username(&auth);
    let permit = state
        .voice_sessions
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::service_unavailable("voice session capacity reached"))?;
    let context = VoiceContext {
        state,
        camera,
        identity,
        username,
        _permit: permit,
    };
    Ok(ws
        .max_message_size(MAX_BINARY_MESSAGE)
        .max_frame_size(MAX_BINARY_MESSAGE)
        .on_upgrade(move |socket| handle_socket(socket, context)))
}

fn session_identity(auth: &RequestAuth) -> Result<SessionIdentity, ApiError> {
    if auth.is_anonymous_admin() {
        return Ok(SessionIdentity::AnonymousAdmin);
    }
    let token = auth
        .session_token
        .clone()
        .ok_or_else(|| ApiError::unauthorized("not authenticated"))?;
    let csrf_token = auth
        .context
        .as_ref()
        .and_then(|context| context.csrf_token.clone());
    Ok(SessionIdentity::Session { token, csrf_token })
}

fn actor_username(auth: &RequestAuth) -> String {
    auth.actor()
        .map(|context| context.user.username.clone())
        .unwrap_or_else(|| hub_auth::ANONYMOUS_USERNAME.to_owned())
}

async fn handle_socket(mut socket: WebSocket, context: VoiceContext) {
    let start = match await_start_frame(&mut socket).await {
        Ok(frame) => frame,
        Err(Some(error)) => {
            send_error_and_close(&mut socket, &error).await;
            return;
        }
        Err(None) => return,
    };
    if let Err(error) = verify_csrf(&context, start.csrf_token.as_deref()) {
        send_error_and_close(&mut socket, &error).await;
        return;
    }
    match context
        .state
        .capture
        .voice_start(&context.camera, start.output)
        .await
    {
        Ok(talker) => run_session(socket, &context, start.output, talker).await,
        Err(error) => send_error_and_close(&mut socket, &map_start_error(error)).await,
    }
}

async fn await_start_frame(socket: &mut WebSocket) -> Result<StartFrame, Option<VoiceError>> {
    let deadline = Instant::now() + FIRST_FRAME_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let message = match tokio::time::timeout(remaining, socket.recv()).await {
            Err(_) => {
                return Err(Some(timeout_error(
                    "Zeitüberschreitung vor dem Start der Sprachausgabe.",
                )));
            }
            Ok(None) => return Err(None),
            Ok(Some(Ok(message))) => message,
            Ok(Some(Err(error))) => {
                return Err(oversized_error(&error));
            }
        };
        match message {
            Message::Text(text) => {
                return serde_json::from_str::<StartFrame>(text.as_str())
                    .map_err(|_| Some(bad_request_error("Ungültige Startnachricht.")));
            }
            Message::Binary(_) => {
                return Err(Some(bad_request_error(
                    "Erste Nachricht muss eine Startnachricht sein.",
                )));
            }
            Message::Ping(_) | Message::Pong(_) => {}
            Message::Close(_) => return Err(None),
        }
    }
}

fn verify_csrf(context: &VoiceContext, supplied: Option<&str>) -> Result<(), VoiceError> {
    let SessionIdentity::Session { csrf_token, .. } = &context.identity else {
        return Ok(());
    };
    let expected = csrf_token
        .as_deref()
        .filter(|token| !token.is_empty())
        .ok_or_else(forbidden_error)?;
    let supplied = supplied.ok_or_else(forbidden_error)?;
    if constant_time_eq(expected.as_bytes(), supplied.as_bytes()) {
        Ok(())
    } else {
        Err(forbidden_error())
    }
}

async fn session_still_valid(context: &VoiceContext) -> bool {
    match context.state.auth.is_auth_enabled() {
        Ok(false) => true,
        Ok(true) => match &context.identity {
            SessionIdentity::AnonymousAdmin => false,
            SessionIdentity::Session { token, .. } => {
                match context.state.auth.resolve_session(token) {
                    Ok(Some(actor)) => actor.is_admin(),
                    _ => false,
                }
            }
        },
        Err(_) => false,
    }
}

async fn run_session(
    mut socket: WebSocket,
    context: &VoiceContext,
    output: VoiceOutput,
    mut talker: VoiceTalker,
) {
    let started_at = Instant::now();
    tracing::info!(
        camera_id = context.camera.id,
        output = %output,
        username = %context.username,
        "voice session started"
    );
    if send_ready(&mut socket, output).await.is_err() {
        let _ = talker.finish().await;
        log_stopped(context, output, started_at, 0);
        return;
    }
    let (end, bytes_in) = session_loop(&mut socket, context, &mut talker).await;
    match end {
        SessionEnd::Stopped => {
            if talker.finish().await.is_err() {
                tracing::warn!(
                    camera_id = context.camera.id,
                    "voice playback finish failed"
                );
            }
            let _ = send_json(&mut socket, &json!({"type": "stopped"})).await;
            let _ = send_close(&mut socket, 1000, "stopped").await;
        }
        SessionEnd::ClientClosed => {
            let _ = talker.finish().await;
        }
        SessionEnd::Error(error) => {
            let _ = send_error_frame(&mut socket, &error).await;
            let _ = talker.finish().await;
            let _ = send_close(&mut socket, error.close_code, error.close_reason).await;
        }
    }
    log_stopped(context, output, started_at, bytes_in);
}

fn log_stopped(context: &VoiceContext, output: VoiceOutput, started_at: Instant, bytes_in: u64) {
    tracing::info!(
        camera_id = context.camera.id,
        output = %output,
        username = %context.username,
        duration_ms = started_at.elapsed().as_millis() as u64,
        bytes_in,
        "voice session stopped"
    );
}

async fn session_loop(
    socket: &mut WebSocket,
    context: &VoiceContext,
    talker: &mut VoiceTalker,
) -> (SessionEnd, u64) {
    let started = Instant::now();
    let mut idle_deadline = started + IDLE_TIMEOUT;
    let duration_deadline = started + MAX_DURATION;
    let mut revalidate_deadline = started + REVALIDATE_INTERVAL;
    let mut bytes_in: u64 = 0;
    loop {
        tokio::select! {
            message = socket.recv() => {
                let Some(message) = message else {
                    return (SessionEnd::ClientClosed, bytes_in);
                };
                match handle_message(message, talker, &mut bytes_in).await {
                    FrameOutcome::Audio => idle_deadline = Instant::now() + IDLE_TIMEOUT,
                    FrameOutcome::Continue => {}
                    FrameOutcome::Stop => return (SessionEnd::Stopped, bytes_in),
                    FrameOutcome::Closed => return (SessionEnd::ClientClosed, bytes_in),
                    FrameOutcome::Error(error) => return (SessionEnd::Error(error), bytes_in),
                }
            }
            _ = tokio::time::sleep_until(idle_deadline) => {
                return (
                    SessionEnd::Error(timeout_error("Zeitüberschreitung der Sprachausgabe.")),
                    bytes_in,
                );
            }
            _ = tokio::time::sleep_until(duration_deadline) => {
                return (
                    SessionEnd::Error(timeout_error("Maximale Sprachdauer erreicht.")),
                    bytes_in,
                );
            }
            _ = tokio::time::sleep_until(revalidate_deadline) => {
                if !session_still_valid(context).await {
                    return (SessionEnd::Error(unauthorized_error()), bytes_in);
                }
                revalidate_deadline = Instant::now() + REVALIDATE_INTERVAL;
            }
        }
    }
}

async fn handle_message(
    message: Result<Message, axum::Error>,
    talker: &mut VoiceTalker,
    bytes_in: &mut u64,
) -> FrameOutcome {
    let message = match message {
        Ok(message) => message,
        Err(error) => {
            return match oversized_error(&error) {
                Some(error) => FrameOutcome::Error(error),
                None => FrameOutcome::Closed,
            };
        }
    };
    match message {
        Message::Binary(data) => {
            if data.len() > MAX_BINARY_MESSAGE {
                return FrameOutcome::Error(oversized_audio_error());
            }
            if bytes_in.saturating_add(data.len() as u64) > MAX_TOTAL_BYTES {
                return FrameOutcome::Error(total_audio_error());
            }
            if talker.write_pcm(&data).await.is_err() {
                return FrameOutcome::Error(player_error());
            }
            *bytes_in += data.len() as u64;
            FrameOutcome::Audio
        }
        Message::Text(text) => match parse_stop_frame(&text) {
            Ok(()) => FrameOutcome::Stop,
            Err(error) => FrameOutcome::Error(error),
        },
        Message::Close(_) => FrameOutcome::Closed,
        Message::Ping(_) | Message::Pong(_) => FrameOutcome::Continue,
    }
}

fn parse_stop_frame(text: &str) -> Result<(), VoiceError> {
    if text.len() > MAX_TEXT_MESSAGE {
        return Err(oversized_text_error());
    }
    serde_json::from_str::<StopFrame>(text)
        .map(|_| ())
        .map_err(|_| bad_request_error("Ungültige Steuernachricht."))
}

fn oversized_error(error: &axum::Error) -> Option<VoiceError> {
    error
        .to_string()
        .contains("Message too long")
        .then(oversized_audio_error)
}

fn map_start_error(error: CaptureError) -> VoiceError {
    match error {
        CaptureError::VoiceUnsupported(_) => VoiceError::new(
            "unsupported",
            "Sprachausgabe nicht unterstützt.",
            4415,
            "unsupported",
        ),
        CaptureError::VoiceUnavailable(reason) => {
            VoiceError::new("unavailable", reason, 4503, "unavailable")
        }
        CaptureError::VoiceBusy(_) => {
            VoiceError::new("busy", "Sprachausgabe ist gerade belegt.", 4409, "busy")
        }
        CaptureError::VoiceFailed(_) => player_error(),
        _ => player_error(),
    }
}

async fn send_ready(socket: &mut WebSocket, output: VoiceOutput) -> Result<(), axum::Error> {
    send_json(
        socket,
        &json!({
            "type": "ready",
            "output": output,
            "max_seconds": MAX_DURATION.as_secs(),
            "format": PCM_FORMAT,
            "sample_rate": PCM_SAMPLE_RATE,
            "channels": PCM_CHANNELS,
        }),
    )
    .await
}

async fn send_json(socket: &mut WebSocket, value: &serde_json::Value) -> Result<(), axum::Error> {
    socket.send(Message::Text(value.to_string().into())).await
}

async fn send_error_frame(socket: &mut WebSocket, error: &VoiceError) -> Result<(), axum::Error> {
    send_json(
        socket,
        &json!({"type": "error", "code": error.code, "message": error.message}),
    )
    .await
}

async fn send_error_and_close(socket: &mut WebSocket, error: &VoiceError) {
    let _ = send_error_frame(socket, error).await;
    let _ = send_close(socket, error.close_code, error.close_reason).await;
}

async fn send_close(
    socket: &mut WebSocket,
    code: u16,
    reason: &'static str,
) -> Result<(), axum::Error> {
    socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: Utf8Bytes::from_static(reason),
        })))
        .await
}

fn bad_request_error(message: &'static str) -> VoiceError {
    VoiceError::new("bad_request", message, 4400, "bad request")
}

fn oversized_audio_error() -> VoiceError {
    VoiceError::new(
        "bad_request",
        "Audionachricht ist zu groß.",
        1009,
        "message too big",
    )
}

fn oversized_text_error() -> VoiceError {
    VoiceError::new(
        "bad_request",
        "Textnachricht ist zu groß.",
        1009,
        "message too big",
    )
}

fn total_audio_error() -> VoiceError {
    VoiceError::new(
        "bad_request",
        "Maximale Audiodatenmenge überschritten.",
        1009,
        "message too big",
    )
}

fn timeout_error(message: &'static str) -> VoiceError {
    VoiceError::new("timeout", message, 4408, "timeout")
}

fn unauthorized_error() -> VoiceError {
    VoiceError::new(
        "unauthorized",
        "Sitzung ist nicht mehr gültig.",
        4401,
        "unauthorized",
    )
}

fn forbidden_error() -> VoiceError {
    VoiceError::new("forbidden", "CSRF-Token ungültig.", 4403, "forbidden")
}

fn player_error() -> VoiceError {
    VoiceError::new(
        "player_error",
        "Sprachausgabe fehlgeschlagen.",
        1011,
        "player error",
    )
}
