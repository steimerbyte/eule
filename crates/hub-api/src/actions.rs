//! Built-in camera actions and safe custom action command execution.

use std::process::Stdio;
use std::time::{Duration, SystemTime};

use axum::response::Response;
use chrono::Utc;
use hub_core::{ActionButton, CameraConfig};
use hub_integrations::template::{TemplateEvent, TemplateValues, expand_shell_template};
use hub_store::{NewEvent, format_rfc3339_utc};
use tokio::process::Command;

use crate::adapters::save_manual_snapshot;
use crate::error::ApiError;
use crate::reply::pure_ok;
use crate::state::AppState;

const ACTION_TIMEOUT: Duration = Duration::from_secs(15);

/// Executes a built-in or configured custom camera action.
pub async fn execute(
    state: &AppState,
    camera: &CameraConfig,
    action: &str,
) -> Result<Response, ApiError> {
    match action {
        "snapshot" => execute_snapshot(state, camera).await,
        "pause" | "detection_pause" => {
            state.motion.set_detection_paused(camera.id, true).await?;
            pure_ok()
        }
        "resume" | "detection_resume" => {
            state.motion.set_detection_paused(camera.id, false).await?;
            pure_ok()
        }
        "detection_toggle" => execute_toggle(state, camera.id).await,
        "eventstart" => {
            state.motion.trigger_manual_event(camera.id).await?;
            pure_ok()
        }
        "eventend" => {
            state.motion.end_manual_event(camera.id).await?;
            pure_ok()
        }
        other => execute_custom(state, camera, other).await,
    }
}

async fn execute_snapshot(state: &AppState, camera: &CameraConfig) -> Result<Response, ApiError> {
    if !camera.pictures.enabled || !camera.pictures.manual_snapshot {
        return Err(ApiError::bad_request("manual snapshots are disabled"));
    }
    let _item = save_manual_snapshot(state, camera).await?;
    pure_ok()
}

async fn execute_toggle(state: &AppState, camera_id: u64) -> Result<Response, ApiError> {
    let current = state.motion.state(camera_id).await;
    state
        .motion
        .set_detection_paused(camera_id, !current.paused)
        .await?;
    pure_ok()
}

async fn execute_custom(
    state: &AppState,
    camera: &CameraConfig,
    action: &str,
) -> Result<Response, ApiError> {
    let Some(button) = camera
        .actions
        .buttons
        .iter()
        .find(|button| button.id == action)
    else {
        return Err(ApiError::not_found("unknown action"));
    };
    let timezone = state
        .store
        .get_settings()
        .map(|settings| settings.general.timezone)
        .unwrap_or_else(|_| hub_core::DEFAULT_TIMEZONE.to_owned());
    let argv = build_argv(camera, button, &timezone)?;
    spawn_action_command(argv, camera.id, action.to_owned());
    record_action_event(state, camera.id, action);
    pure_ok()
}

fn build_argv(
    camera: &CameraConfig,
    button: &ActionButton,
    timezone: &str,
) -> Result<Vec<String>, ApiError> {
    let tokens = shlex::split(button.command.trim())
        .filter(|tokens| !tokens.is_empty())
        .ok_or_else(|| ApiError::bad_request("invalid action command"))?;
    let values = TemplateValues::from_event(&TemplateEvent {
        camera: &camera.name,
        timestamp: Utc::now(),
        timezone,
        event_id: 0,
        event_type: "action",
        event_phase: "action",
        picture: "",
        movie: "",
    });
    Ok(tokens
        .into_iter()
        .map(|token| expand_shell_template(&token, &values))
        .collect())
}

fn spawn_action_command(argv: Vec<String>, camera_id: u64, action: String) {
    let Some((program, args)) = argv.split_first() else {
        return;
    };
    let program = program.clone();
    let args = args.to_vec();
    tokio::spawn(async move {
        let mut command = Command::new(&program);
        command
            .args(&args)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(home) = std::env::var_os("HOME") {
            command.env("HOME", home);
        }
        match command.spawn() {
            Ok(mut child) => match tokio::time::timeout(ACTION_TIMEOUT, child.wait()).await {
                Ok(Ok(status)) => {
                    tracing::info!(camera_id, action = %action, ?status, "custom action finished");
                }
                Ok(Err(error)) => {
                    tracing::warn!(camera_id, action = %action, error = %error, "custom action wait failed");
                }
                Err(_) => {
                    let _ = child.kill().await;
                    tracing::warn!(camera_id, action = %action, "custom action timed out");
                }
            },
            Err(error) => {
                tracing::warn!(camera_id, action = %action, error = %error, "custom action failed to start");
            }
        }
    });
}

fn record_action_event(state: &AppState, camera_id: u64, action: &str) {
    let now = format_rfc3339_utc(SystemTime::now());
    let event = NewEvent {
        camera_id,
        event_type: hub_core::EventType::Action,
        started_at: now.clone(),
        ended_at: Some(now),
        details: format!("action: {action}"),
        picture_path: None,
        movie_path: None,
    };
    if let Err(error) = state.store.create_event(&event) {
        tracing::warn!(camera_id, error = %error, "action event insert failed");
    }
}
