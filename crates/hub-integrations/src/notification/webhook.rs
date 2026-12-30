//! Webhook delivery with escaped templates, TLS verification toggle, capped
//! response reads and redacted errors.

use hub_core::{WebhookBodyType, WebhookSettings};
use serde::Serialize;

use super::BoundingBox;
use crate::encoding::form_encode_value;
use crate::http::{
    DeliveryError, RetryPolicy, describe_reqwest_error, read_capped_response, with_retry,
};
use crate::template::{TemplateEscape, TemplateValues, expand_braced_template};

const WEBHOOK_MAX_RESPONSE_BYTES: usize = 4 * 1024;

#[derive(Serialize)]
struct WebhookPayload<'a> {
    camera: &'a str,
    event: &'a str,
    event_type: &'a str,
    event_phase: &'a str,
    time: &'a str,
    timestamp: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    picture: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    movie: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bbox: Option<&'a BoundingBox>,
}

fn optional_text(value: &str) -> Option<&str> {
    if value.is_empty() { None } else { Some(value) }
}

fn default_json_body(
    values: &TemplateValues,
    bbox: Option<&BoundingBox>,
) -> Result<String, DeliveryError> {
    let payload = WebhookPayload {
        camera: &values.camera,
        event: &values.event,
        event_type: &values.event_type,
        event_phase: &values.event_phase,
        time: &values.time,
        timestamp: &values.timestamp,
        picture: optional_text(&values.picture),
        movie: optional_text(&values.movie),
        bbox,
    };
    serde_json::to_string(&payload)
        .map_err(|_| DeliveryError::permanent("failed to encode webhook payload"))
}

fn default_form_body(values: &TemplateValues) -> String {
    let mut fields: Vec<(&str, &str)> = vec![
        ("camera", &values.camera),
        ("event", &values.event),
        ("event_type", &values.event_type),
        ("event_phase", &values.event_phase),
        ("time", &values.time),
        ("timestamp", &values.timestamp),
    ];
    if let Some(picture) = optional_text(&values.picture) {
        fields.push(("picture", picture));
    }
    if let Some(movie) = optional_text(&values.movie) {
        fields.push(("movie", movie));
    }
    fields
        .into_iter()
        .map(|(key, value)| format!("{key}={}", form_encode_value(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn default_text_body(values: &TemplateValues) -> String {
    let mut body = format!(
        "{}: {} ({})\nTime: {}\n",
        values.event_type, values.camera, values.event_phase, values.time
    );
    if let Some(picture) = optional_text(&values.picture) {
        body.push_str(&format!("Picture: {picture}\n"));
    }
    if let Some(movie) = optional_text(&values.movie) {
        body.push_str(&format!("Movie: {movie}\n"));
    }
    body
}

/// Builds `(content_type, body)` for a webhook request.
pub(crate) fn build_webhook_body(
    settings: &WebhookSettings,
    values: &TemplateValues,
    bbox: Option<&BoundingBox>,
) -> Result<(&'static str, String), DeliveryError> {
    let template = settings.body_template.as_str();
    match settings.body_type {
        WebhookBodyType::Json => {
            let body = if template.is_empty() {
                default_json_body(values, bbox)?
            } else {
                expand_braced_template(template, values, TemplateEscape::JsonString)
            };
            Ok(("application/json", body))
        }
        WebhookBodyType::Form => {
            let body = if template.is_empty() {
                default_form_body(values)
            } else {
                expand_braced_template(template, values, TemplateEscape::FormValue)
            };
            Ok(("application/x-www-form-urlencoded", body))
        }
        WebhookBodyType::Text => {
            let body = if template.is_empty() {
                default_text_body(values)
            } else {
                expand_braced_template(template, values, TemplateEscape::Raw)
            };
            Ok(("text/plain; charset=utf-8", body))
        }
    }
}

fn webhook_method(raw: &str) -> Result<reqwest::Method, DeliveryError> {
    match raw {
        "GET" => Ok(reqwest::Method::GET),
        "POST" => Ok(reqwest::Method::POST),
        "PUT" => Ok(reqwest::Method::PUT),
        "PATCH" => Ok(reqwest::Method::PATCH),
        _ => Err(DeliveryError::permanent("unsupported webhook method")),
    }
}

fn validate_webhook_url(raw: &str) -> Result<url::Url, DeliveryError> {
    let parsed =
        url::Url::parse(raw).map_err(|_| DeliveryError::permanent("webhook URL is invalid"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        _ => {
            return Err(DeliveryError::permanent(
                "webhook URL must use http or https",
            ));
        }
    }
    if parsed.host_str().is_none() {
        return Err(DeliveryError::permanent("webhook URL has no host"));
    }
    Ok(parsed)
}

/// Performs one webhook attempt. All error messages are URL-free so URL
/// credentials and query tokens never reach logs or API responses.
pub(crate) async fn send_webhook_once(
    client: &reqwest::Client,
    settings: &WebhookSettings,
    values: &TemplateValues,
    bbox: Option<&BoundingBox>,
) -> Result<(), DeliveryError> {
    if settings.url.is_empty() {
        return Err(DeliveryError::permanent("webhook URL is not configured"));
    }
    let method = webhook_method(&settings.method)?;
    let expanded_url = expand_braced_template(&settings.url, values, TemplateEscape::UrlQuery);
    let parsed_url = validate_webhook_url(&expanded_url)?;
    let mut request = client.request(method.clone(), parsed_url);
    if method != reqwest::Method::GET {
        let (content_type, body) = build_webhook_body(settings, values, bbox)?;
        request = request
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(body);
    }
    let response = request.send().await.map_err(|error| {
        let message = format!("webhook {}", describe_reqwest_error(&error));
        if error.is_builder() || error.is_redirect() {
            DeliveryError::permanent(message)
        } else {
            DeliveryError::transient(message)
        }
    })?;
    let status = response.status();
    let _ = read_capped_response(response, WEBHOOK_MAX_RESPONSE_BYTES).await;
    if status.is_success() {
        return Ok(());
    }
    let code = status.as_u16();
    let transient = status.is_server_error() || code == 408 || code == 429;
    Err(DeliveryError {
        transient,
        message: format!("webhook returned HTTP {code}"),
    })
}

/// Sends a webhook with the configured retry policy.
pub(crate) async fn send_webhook(
    client: &reqwest::Client,
    settings: &WebhookSettings,
    values: &TemplateValues,
    bbox: Option<&BoundingBox>,
    policy: RetryPolicy,
) -> Result<(), DeliveryError> {
    with_retry(policy, || send_webhook_once(client, settings, values, bbox)).await
}
