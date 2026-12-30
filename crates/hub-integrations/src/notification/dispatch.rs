use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use chrono::Utc;
use hub_core::{CameraConfig, TelegramSettings};
use tokio::sync::{Semaphore, mpsc, watch};

use super::{
    BoundingBox, MAX_PICTURE_BYTES, NotificationContext, NotificationEventKind, NotificationJob,
    Shared, ShellHook, email, shell, telegram, webhook,
};
use crate::http::DeliveryError;
use crate::redact::truncate_chars;
use crate::template::{TemplateEvent, TemplateValues};

pub(super) async fn run_dispatcher(
    mut receiver: mpsc::Receiver<NotificationJob>,
    shared: Arc<Shared>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let semaphore = Arc::new(Semaphore::new(shared.options.max_concurrency));
    loop {
        tokio::select! {
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    break;
                }
            }
            maybe_job = receiver.recv() => {
                let Some(job) = maybe_job else {
                    break;
                };
                let Ok(permit) = Arc::clone(&semaphore).acquire_owned().await else {
                    break;
                };
                let shared = Arc::clone(&shared);
                tokio::spawn(async move {
                    let _permit = permit;
                    run_job(&shared, job).await;
                });
            }
        }
    }
}

fn display_path(path: Option<&Path>) -> String {
    path.map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

async fn run_job(shared: &Shared, job: NotificationJob) {
    let timezone = shared.current_timezone();
    let timestamp = job.context.timestamp.unwrap_or_else(Utc::now);
    let event_type = job
        .context
        .event_type
        .clone()
        .unwrap_or_else(|| job.kind.default_event_type().to_owned());
    let picture_display = display_path(job.context.picture_path.as_deref());
    let movie_display = display_path(job.context.movie_path.as_deref());
    let values = TemplateValues::from_event(&TemplateEvent {
        camera: &job.camera.name,
        timestamp,
        timezone: &timezone,
        event_id: job.event_id,
        event_type: &event_type,
        event_phase: job.kind.phase(),
        picture: &picture_display,
        movie: &movie_display,
    });
    match job.kind {
        NotificationEventKind::EventStart => {
            let _ = tokio::join!(
                run_webhook_if(shared, &job.camera, &values, job.context.bbox.as_ref()),
                run_shell_if(shared, &job.camera, ShellHook::EventStart, &values),
                run_email_if(shared, &job.camera, &values, &job.context),
                run_telegram_start_if(shared, &job.camera, &values, &job.context),
            );
        }
        NotificationEventKind::EventEnd => {
            let _ = tokio::join!(
                run_webhook_if(shared, &job.camera, &values, job.context.bbox.as_ref()),
                run_shell_if(shared, &job.camera, ShellHook::EventEnd, &values),
            );
        }
        NotificationEventKind::PictureSaved => {
            let _ = tokio::join!(
                run_shell_if(shared, &job.camera, ShellHook::PictureSave, &values),
                run_upload_if(shared, &job.camera, job.context.picture_path.as_deref()),
            );
        }
        NotificationEventKind::MovieSaved => {
            let _ = tokio::join!(
                run_shell_if(shared, &job.camera, ShellHook::MovieEnd, &values),
                run_upload_if(shared, &job.camera, job.context.movie_path.as_deref()),
                run_telegram_movie_if(shared, &job.camera, &values, &job.context),
            );
        }
    }
}

async fn run_webhook_if(
    shared: &Shared,
    camera: &CameraConfig,
    values: &TemplateValues,
    bbox: Option<&BoundingBox>,
) {
    let settings = &camera.notifications.webhook;
    if !settings.enabled {
        return;
    }
    let client = shared.clients.for_verify(settings.verify_tls);
    if let Err(error) =
        webhook::send_webhook(client, settings, values, bbox, shared.retry_policy()).await
    {
        shared.log_throttled(
            &format!("webhook:{}", camera.id),
            &format!(
                "webhook notification failed (camera {}): {}",
                camera.id, error.message
            ),
        );
    }
}

async fn run_shell_if(
    shared: &Shared,
    camera: &CameraConfig,
    hook: ShellHook,
    values: &TemplateValues,
) {
    let settings = &camera.notifications.shell;
    if !settings.enabled {
        return;
    }
    let command = hook.command(settings);
    if command.trim().is_empty() {
        return;
    }
    match shell::run_shell_hooks(command, values, shared.options.shell_timeout).await {
        Ok(outcomes) => {
            for outcome in outcomes {
                if outcome.exit_code != Some(0) {
                    let stderr = shared.sanitize_for_camera(camera, outcome.stderr.trim());
                    let stderr = truncate_chars(&stderr, 300);
                    shared.log_throttled(
                        &format!("shell:{}:{}", camera.id, hook.phase()),
                        &format!(
                            "shell hook {} failed (camera {}, exit {:?}): {}",
                            hook.phase(),
                            camera.id,
                            outcome.exit_code,
                            stderr
                        ),
                    );
                }
            }
        }
        Err(error) => {
            shared.log_throttled(
                &format!("shell:{}:{}", camera.id, hook.phase()),
                &format!(
                    "shell hook {} failed (camera {}): {}",
                    hook.phase(),
                    camera.id,
                    error
                ),
            );
        }
    }
}

fn picture_filename(context: &NotificationContext) -> String {
    context
        .picture_path
        .as_deref()
        .and_then(|path| path.file_name())
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("snapshot.jpg")
        .to_owned()
}

async fn load_picture(context: &NotificationContext) -> Option<(String, Bytes)> {
    if let Some(bytes) = &context.picture {
        if bytes.is_empty() || bytes.len() as u64 > MAX_PICTURE_BYTES {
            return None;
        }
        return Some((picture_filename(context), bytes.clone()));
    }
    let path = context.picture_path.as_deref()?;
    let metadata = tokio::fs::metadata(path).await.ok()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_PICTURE_BYTES {
        return None;
    }
    let bytes = tokio::fs::read(path).await.ok()?;
    Some((picture_filename(context), Bytes::from(bytes)))
}

async fn run_email_if(
    shared: &Shared,
    camera: &CameraConfig,
    values: &TemplateValues,
    context: &NotificationContext,
) {
    let settings = &camera.notifications.email;
    if !settings.enabled {
        return;
    }
    let picture = if settings.attach_picture {
        load_picture(context).await
    } else {
        None
    };
    let picture_ref = picture
        .as_ref()
        .map(|(name, bytes)| (name.as_str(), bytes.as_ref()));
    let result = match email::build_email_message(settings, values, picture_ref) {
        Ok(message) => email::send_email(settings, message).await,
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        shared.log_throttled(
            &format!("email:{}", camera.id),
            &format!(
                "email notification failed (camera {}): {}",
                camera.id, error
            ),
        );
    }
}

async fn telegram_picture(
    shared: &Shared,
    settings: &TelegramSettings,
    picture: &Option<(String, Bytes)>,
) -> Result<(), DeliveryError> {
    let Some((filename, bytes)) = picture else {
        return Ok(());
    };
    telegram::send_photo(
        &shared.clients.verified,
        &shared.options.telegram_api_base,
        settings,
        None,
        filename,
        bytes.clone(),
        shared.retry_policy(),
    )
    .await
}

async fn run_telegram_start_if(
    shared: &Shared,
    camera: &CameraConfig,
    values: &TemplateValues,
    context: &NotificationContext,
) {
    let settings = &camera.notifications.telegram;
    if !settings.enabled {
        return;
    }
    let text = telegram::default_text(values);
    let picture = load_picture(context).await;
    let client = &shared.clients.verified;
    let base = &shared.options.telegram_api_base;
    let policy = shared.retry_policy();
    let result = if settings.text_first {
        match telegram::send_message(client, base, settings, &text, policy).await {
            Ok(()) => telegram_picture(shared, settings, &picture).await,
            Err(error) => Err(error),
        }
    } else {
        match telegram_picture(shared, settings, &picture).await {
            Ok(()) => telegram::send_message(client, base, settings, &text, policy).await,
            Err(error) => Err(error),
        }
    };
    if let Err(error) = result {
        shared.log_throttled(
            &format!("telegram:{}", camera.id),
            &format!(
                "telegram notification failed (camera {}): {}",
                camera.id, error.message
            ),
        );
    }
}

fn movie_source(context: &NotificationContext) -> Option<telegram::VideoSource> {
    if let Some(bytes) = &context.movie {
        return Some(telegram::VideoSource::Bytes(bytes.clone()));
    }
    context
        .movie_path
        .as_ref()
        .map(|path| telegram::VideoSource::File(path.clone()))
}

async fn run_telegram_movie_if(
    shared: &Shared,
    camera: &CameraConfig,
    values: &TemplateValues,
    context: &NotificationContext,
) {
    let settings = &camera.notifications.telegram;
    if !settings.enabled || !settings.send_movies {
        return;
    }
    let Some(source) = movie_source(context) else {
        return;
    };
    let text = telegram::default_text(values);
    let caption = format!("{}: {}", values.event_type, values.camera);
    let client = &shared.clients.verified;
    let base = &shared.options.telegram_api_base;
    let policy = shared.retry_policy();
    let result = if settings.text_first {
        match telegram::send_message(client, base, settings, &text, policy).await {
            Ok(()) => {
                telegram::send_video(client, base, settings, Some(&caption), &source, policy).await
            }
            Err(error) => Err(error),
        }
    } else {
        match telegram::send_video(client, base, settings, Some(&caption), &source, policy).await {
            Ok(()) => telegram::send_message(client, base, settings, &text, policy).await,
            Err(error) => Err(error),
        }
    };
    if let Err(error) = result {
        shared.log_throttled(
            &format!("telegram-movie:{}", camera.id),
            &format!(
                "telegram movie notification failed (camera {}): {}",
                camera.id, error.message
            ),
        );
    }
}

async fn run_upload_if(shared: &Shared, camera: &CameraConfig, path: Option<&Path>) {
    if !camera.upload.enabled {
        return;
    }
    let Some(path) = path else {
        return;
    };
    let result = shared.upload.upload_and_maybe_delete(path, camera).await;
    if !result.ok {
        shared.log_throttled(
            &format!("upload:{}", camera.id),
            &format!("upload failed (camera {}): {}", camera.id, result.message),
        );
    }
}
