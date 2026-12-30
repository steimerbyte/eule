//! Telegram Bot API delivery (sendMessage/sendPhoto/sendVideo).
//!
//! The bot token is placed in the request URL path only. All errors and log
//! messages are built without the URL and sanitized against the token, and
//! responses are read with a hard byte cap.

use std::path::PathBuf;

use bytes::Bytes;
use hub_core::TelegramSettings;
use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize};

use crate::http::{
    DeliveryError, RetryPolicy, describe_reqwest_error, read_capped_response, with_retry,
};
use crate::redact::{sanitize_secrets, truncate_chars};
use crate::template::TemplateValues;

const TELEGRAM_MAX_RESPONSE_BYTES: usize = 16 * 1024;
const TELEGRAM_MAX_UPLOAD_BYTES: u64 = 50 * 1024 * 1024;
const MAX_DESCRIPTION_CHARS: usize = 200;

/// Movie payload for `sendVideo` (in-memory bytes or a local file path).
#[derive(Debug, Clone)]
pub(crate) enum VideoSource {
    /// In-memory movie bytes.
    Bytes(Bytes),
    /// Local movie file streamed from disk.
    File(PathBuf),
}

#[derive(Serialize)]
struct TelegramMessage<'a> {
    chat_id: &'a str,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    message_thread_id: Option<i64>,
}

#[derive(Deserialize)]
struct TelegramResponse {
    ok: bool,
    #[serde(default)]
    description: Option<String>,
}

/// Default notification text built from template values.
pub(crate) fn default_text(values: &TemplateValues) -> String {
    let mut text = format!(
        "{}: {}\nTime: {}\nEvent: {}",
        values.event_type, values.camera, values.time, values.event
    );
    if !values.picture.is_empty() {
        text.push_str(&format!("\nPicture: {}", values.picture));
    }
    if !values.movie.is_empty() {
        text.push_str(&format!("\nMovie: {}", values.movie));
    }
    text
}

fn api_url(base: &str, token: &str, method: &str) -> String {
    format!("{}/bot{token}/{method}", base.trim_end_matches('/'))
}

fn sanitized_telegram_text(text: &str, settings: &TelegramSettings) -> String {
    let sanitized = sanitize_secrets(text, &[settings.bot_token.as_str()]);
    truncate_chars(&sanitized, MAX_DESCRIPTION_CHARS)
}

fn validate_telegram(settings: &TelegramSettings) -> Result<(), DeliveryError> {
    if settings.bot_token.is_empty() || settings.bot_token.chars().any(char::is_whitespace) {
        return Err(DeliveryError::permanent(
            "telegram bot_token is not configured",
        ));
    }
    if settings.chat_id.is_empty() || settings.chat_id.chars().any(char::is_whitespace) {
        return Err(DeliveryError::permanent(
            "telegram chat_id is not configured",
        ));
    }
    Ok(())
}

fn parse_thread_id(settings: &TelegramSettings) -> Result<Option<i64>, DeliveryError> {
    if settings.thread_id.is_empty() {
        return Ok(None);
    }
    settings
        .thread_id
        .parse::<i64>()
        .map(Some)
        .map_err(|_| DeliveryError::permanent("telegram thread_id is invalid"))
}

fn check_telegram_response(
    status: reqwest::StatusCode,
    body: &[u8],
    settings: &TelegramSettings,
) -> Result<(), DeliveryError> {
    let parsed = serde_json::from_slice::<TelegramResponse>(body).ok();
    if status.is_success() {
        return match parsed {
            Some(response) if response.ok => Ok(()),
            Some(response) => {
                let description = response
                    .description
                    .unwrap_or_else(|| "request rejected".to_owned());
                Err(DeliveryError::permanent(sanitized_telegram_text(
                    &format!("telegram API error: {description}"),
                    settings,
                )))
            }
            None => Err(DeliveryError::permanent(
                "telegram returned an invalid response",
            )),
        };
    }
    let code = status.as_u16();
    let transient = status.is_server_error() || code == 429;
    let detail = parsed
        .and_then(|response| response.description)
        .map(|description| format!(": {}", sanitized_telegram_text(&description, settings)))
        .unwrap_or_default();
    Err(DeliveryError {
        transient,
        message: format!("telegram returned HTTP {code}{detail}"),
    })
}

async fn execute_telegram(
    request: reqwest::RequestBuilder,
    settings: &TelegramSettings,
) -> Result<(), DeliveryError> {
    let response = request.send().await.map_err(|error| {
        let message = format!("telegram {}", describe_reqwest_error(&error));
        if error.is_builder() || error.is_redirect() {
            DeliveryError::permanent(message)
        } else {
            DeliveryError::transient(message)
        }
    })?;
    let status = response.status();
    let body = read_capped_response(response, TELEGRAM_MAX_RESPONSE_BYTES).await;
    check_telegram_response(status, &body, settings)
}

async fn send_message_once(
    client: &reqwest::Client,
    base: &str,
    settings: &TelegramSettings,
    text: &str,
) -> Result<(), DeliveryError> {
    validate_telegram(settings)?;
    let message = TelegramMessage {
        chat_id: &settings.chat_id,
        text,
        message_thread_id: parse_thread_id(settings)?,
    };
    let request = client
        .post(api_url(base, &settings.bot_token, "sendMessage"))
        .json(&message);
    execute_telegram(request, settings).await
}

fn base_form(settings: &TelegramSettings, caption: Option<&str>) -> Result<Form, DeliveryError> {
    validate_telegram(settings)?;
    let mut form = Form::new().text("chat_id", settings.chat_id.clone());
    if let Some(thread_id) = parse_thread_id(settings)? {
        form = form.text("message_thread_id", thread_id.to_string());
    }
    if let Some(caption) = caption.filter(|text| !text.is_empty()) {
        form = form.text("caption", caption.to_owned());
    }
    Ok(form)
}

fn part_builder(
    body: reqwest::Body,
    length: u64,
    filename: String,
    mime: &str,
) -> Result<Part, DeliveryError> {
    Part::stream_with_length(body, length)
        .file_name(filename)
        .mime_str(mime)
        .map_err(|_| DeliveryError::permanent("invalid media mime type"))
}

async fn send_photo_once(
    client: &reqwest::Client,
    base: &str,
    settings: &TelegramSettings,
    caption: Option<&str>,
    filename: &str,
    bytes: Bytes,
) -> Result<(), DeliveryError> {
    let length = bytes.len() as u64;
    if length > TELEGRAM_MAX_UPLOAD_BYTES {
        return Err(DeliveryError::permanent(
            "photo exceeds Telegram upload limit",
        ));
    }
    let form = base_form(settings, caption)?;
    let part = part_builder(
        reqwest::Body::from(bytes),
        length,
        filename.to_owned(),
        "image/jpeg",
    )?;
    let request = client
        .post(api_url(base, &settings.bot_token, "sendPhoto"))
        .multipart(form.part("photo", part));
    execute_telegram(request, settings).await
}

fn video_mime(filename: &str) -> &'static str {
    let lower = filename.to_ascii_lowercase();
    if lower.ends_with(".mkv") {
        "video/x-matroska"
    } else if lower.ends_with(".webm") {
        "video/webm"
    } else if lower.ends_with(".mov") {
        "video/quicktime"
    } else if lower.ends_with(".avi") {
        "video/x-msvideo"
    } else {
        "video/mp4"
    }
}

async fn file_video_part(path: &PathBuf) -> Result<(Part, String), DeliveryError> {
    let metadata = tokio::fs::metadata(path)
        .await
        .map_err(|_| DeliveryError::permanent("movie file is not readable"))?;
    if !metadata.is_file() {
        return Err(DeliveryError::permanent("movie path is not a file"));
    }
    if metadata.len() > TELEGRAM_MAX_UPLOAD_BYTES {
        return Err(DeliveryError::permanent(
            "movie exceeds Telegram upload limit",
        ));
    }
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("movie.mp4")
        .to_owned();
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|_| DeliveryError::permanent("movie file is not readable"))?;
    let part = part_builder(
        reqwest::Body::from(file),
        metadata.len(),
        filename.clone(),
        video_mime(&filename),
    )?;
    Ok((part, filename))
}

async fn send_video_once(
    client: &reqwest::Client,
    base: &str,
    settings: &TelegramSettings,
    caption: Option<&str>,
    source: &VideoSource,
) -> Result<(), DeliveryError> {
    let form = base_form(settings, caption)?;
    let (part, _filename) = match source {
        VideoSource::Bytes(bytes) => {
            let length = bytes.len() as u64;
            if length > TELEGRAM_MAX_UPLOAD_BYTES {
                return Err(DeliveryError::permanent(
                    "movie exceeds Telegram upload limit",
                ));
            }
            let part = part_builder(
                reqwest::Body::from(bytes.clone()),
                length,
                "movie.mp4".to_owned(),
                "video/mp4",
            )?;
            (part, "movie.mp4".to_owned())
        }
        VideoSource::File(path) => file_video_part(path).await?,
    };
    let request = client
        .post(api_url(base, &settings.bot_token, "sendVideo"))
        .multipart(form.part("video", part));
    execute_telegram(request, settings).await
}

/// Sends a text message with retry.
pub(crate) async fn send_message(
    client: &reqwest::Client,
    base: &str,
    settings: &TelegramSettings,
    text: &str,
    policy: RetryPolicy,
) -> Result<(), DeliveryError> {
    with_retry(policy, || send_message_once(client, base, settings, text)).await
}

/// Sends a photo (multipart upload) with retry.
pub(crate) async fn send_photo(
    client: &reqwest::Client,
    base: &str,
    settings: &TelegramSettings,
    caption: Option<&str>,
    filename: &str,
    bytes: Bytes,
    policy: RetryPolicy,
) -> Result<(), DeliveryError> {
    with_retry(policy, || {
        send_photo_once(client, base, settings, caption, filename, bytes.clone())
    })
    .await
}

/// Sends a video (multipart upload) with retry.
pub(crate) async fn send_video(
    client: &reqwest::Client,
    base: &str,
    settings: &TelegramSettings,
    caption: Option<&str>,
    source: &VideoSource,
    policy: RetryPolicy,
) -> Result<(), DeliveryError> {
    with_retry(policy, || {
        send_video_once(client, base, settings, caption, source)
    })
    .await
}
