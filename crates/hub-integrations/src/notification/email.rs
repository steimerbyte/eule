//! SMTP email delivery via `lettre` (tokio + rustls).

use std::time::Duration;

use hub_core::{EmailSettings, EmailTls};
use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, Message, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};

use crate::http::ensure_crypto_provider;
use crate::redact::{sanitize_secrets, truncate_chars};
use crate::template::{TemplateEscape, TemplateValues, expand_braced_template};

const SMTP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
const MAX_ERROR_CHARS: usize = 200;

fn sanitized_error(error: &str, settings: &EmailSettings) -> String {
    let sanitized = sanitize_secrets(error, &[settings.password.as_str()]);
    truncate_chars(&sanitized, MAX_ERROR_CHARS)
}

fn parse_mailbox(role: &str, text: &str) -> Result<Mailbox, String> {
    text.trim()
        .parse::<Mailbox>()
        .map_err(|_| format!("invalid {role} email address"))
}

fn parse_recipients(settings: &EmailSettings) -> Result<Vec<Mailbox>, String> {
    let mut recipients = Vec::new();
    for address in settings.to.split(',') {
        let trimmed = address.trim();
        if trimmed.is_empty() {
            return Err("recipient list contains an empty address".to_owned());
        }
        recipients.push(parse_mailbox("recipient", trimmed)?);
    }
    if recipients.is_empty() {
        return Err("no email recipients configured".to_owned());
    }
    Ok(recipients)
}

fn email_body(values: &TemplateValues) -> String {
    let mut body = format!(
        "{}: {}\nTime: {}\nEvent: {} ({})\n",
        values.event_type, values.camera, values.time, values.event, values.event_type
    );
    if !values.picture.is_empty() {
        body.push_str(&format!("Picture: {}\n", values.picture));
    }
    if !values.movie.is_empty() {
        body.push_str(&format!("Movie: {}\n", values.movie));
    }
    body
}

fn content_type_for(filename: &str) -> ContentType {
    let lower = filename.to_ascii_lowercase();
    let mime = if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else {
        "image/jpeg"
    };
    ContentType::parse(mime).unwrap_or(ContentType::TEXT_PLAIN)
}

fn build_subject(settings: &EmailSettings, values: &TemplateValues) -> String {
    let expanded = expand_braced_template(&settings.subject, values, TemplateEscape::Raw);
    if expanded.trim().is_empty() {
        format!("{}: {}", values.event_type, values.camera)
    } else {
        expanded
    }
}

/// Builds a `lettre` message with optional JPEG/picture attachment.
pub(crate) fn build_email_message(
    settings: &EmailSettings,
    values: &TemplateValues,
    picture: Option<(&str, &[u8])>,
) -> Result<Message, String> {
    let from = parse_mailbox("sender", &settings.from)?;
    let recipients = parse_recipients(settings)?;
    let subject = build_subject(settings, values);
    let body = email_body(values);
    let mut builder = Message::builder().from(from).subject(subject);
    for recipient in recipients {
        builder = builder.to(recipient);
    }
    let attachment = picture.filter(|(_, bytes)| {
        settings.attach_picture && !bytes.is_empty() && bytes.len() <= MAX_ATTACHMENT_BYTES
    });
    match attachment {
        Some((filename, bytes)) => {
            let filename = if filename.is_empty() {
                "snapshot.jpg"
            } else {
                filename
            };
            let text_part = SinglePart::plain(body);
            let attachment_part = Attachment::new(filename.to_owned())
                .body(bytes.to_vec(), content_type_for(filename));
            builder
                .multipart(
                    MultiPart::mixed()
                        .singlepart(text_part)
                        .singlepart(attachment_part),
                )
                .map_err(|error| {
                    format!(
                        "failed to build email: {}",
                        truncate_chars(&error.to_string(), MAX_ERROR_CHARS)
                    )
                })
        }
        None => builder.body(body).map_err(|error| {
            format!(
                "failed to build email: {}",
                truncate_chars(&error.to_string(), MAX_ERROR_CHARS)
            )
        }),
    }
}

/// Maps hub email TLS settings to lettre TLS parameters.
pub(crate) fn map_tls(settings: &EmailSettings) -> Result<Tls, String> {
    match settings.tls {
        EmailTls::None => Ok(Tls::None),
        EmailTls::Starttls | EmailTls::Ssl => {
            let mut builder = TlsParameters::builder(settings.smtp_host.clone());
            if !settings.verify_tls {
                builder = builder
                    .dangerous_accept_invalid_certs(true)
                    .dangerous_accept_invalid_hostnames(true);
            }
            let parameters = builder
                .build()
                .map_err(|error| sanitized_error(&error.to_string(), settings))?;
            Ok(match settings.tls {
                EmailTls::Starttls => Tls::Required(parameters),
                _ => Tls::Wrapper(parameters),
            })
        }
    }
}

/// Sends a prepared message using the configured SMTP transport.
pub(crate) async fn send_email(settings: &EmailSettings, message: Message) -> Result<(), String> {
    if settings.smtp_host.is_empty() {
        return Err("SMTP host is not configured".to_owned());
    }
    let Ok(port) = u16::try_from(settings.smtp_port) else {
        return Err("invalid SMTP port".to_owned());
    };
    ensure_crypto_provider();
    let tls = map_tls(settings)?;
    let mut builder =
        AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(settings.smtp_host.clone())
            .port(port)
            .timeout(Some(SMTP_TIMEOUT))
            .tls(tls);
    if !settings.username.is_empty() {
        builder = builder.credentials(Credentials::new(
            settings.username.clone(),
            settings.password.clone(),
        ));
    }
    let mailer = builder.build();
    match mailer.send(message).await {
        Ok(_) => Ok(()),
        Err(error) => Err(sanitized_error(&error.to_string(), settings)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::{TemplateEvent, TemplateValues};
    use chrono::{DateTime, Utc};

    fn values() -> TemplateValues {
        TemplateValues::from_event(&TemplateEvent {
            camera: "Cam",
            timestamp: DateTime::parse_from_rfc3339("2026-01-15T12:34:56Z")
                .expect("timestamp")
                .with_timezone(&Utc),
            timezone: "UTC",
            event_id: 3,
            event_type: "motion",
            event_phase: "event_start",
            picture: "/p.jpg",
            movie: "",
        })
    }

    fn settings() -> EmailSettings {
        EmailSettings {
            from: "hub@example.com".to_owned(),
            to: "a@first.test, b@second.test".to_owned(),
            subject: "Motion detected: {camera}".to_owned(),
            ..EmailSettings::default()
        }
    }

    #[test]
    fn builds_message_with_attachment_and_multiple_recipients() {
        let message = build_email_message(&settings(), &values(), Some(("snap.jpg", b"JPEGBYTES")))
            .expect("build message");
        let formatted = String::from_utf8_lossy(&message.formatted()).into_owned();
        assert!(formatted.contains("From: hub@example.com"));
        assert!(formatted.contains("a@first.test"));
        assert!(formatted.contains("b@second.test"));
        assert!(formatted.contains("Subject: Motion detected: Cam"));
        assert!(formatted.contains("snap.jpg"));
        assert!(formatted.contains("image/jpeg"));
        assert!(formatted.contains("motion: Cam"));

        let mut no_attach = settings();
        no_attach.attach_picture = false;
        let message = build_email_message(&no_attach, &values(), Some(("snap.jpg", b"JPEGBYTES")))
            .expect("build without attachment");
        let formatted = String::from_utf8_lossy(&message.formatted()).into_owned();
        assert!(!formatted.contains("snap.jpg"));

        let message = build_email_message(&settings(), &values(), None).expect("plain message");
        let formatted = String::from_utf8_lossy(&message.formatted()).into_owned();
        assert!(!formatted.contains("Content-Disposition: attachment"));
    }

    #[test]
    fn rejects_invalid_addresses_without_panicking() {
        let mut bad_from = settings();
        bad_from.from = "not-an-email".to_owned();
        assert!(build_email_message(&bad_from, &values(), None).is_err());
        let mut bad_to = settings();
        bad_to.to = "a@first.test, ".to_owned();
        assert!(build_email_message(&bad_to, &values(), None).is_err());
    }

    #[test]
    fn maps_tls_modes() {
        let mut config = settings();
        config.smtp_host = "smtp.example.test".to_owned();
        config.tls = EmailTls::None;
        assert_eq!(format!("{:?}", map_tls(&config).expect("tls none")), "None");
        config.tls = EmailTls::Starttls;
        assert_eq!(
            format!("{:?}", map_tls(&config).expect("tls starttls")),
            "Required"
        );
        config.tls = EmailTls::Ssl;
        assert_eq!(
            format!("{:?}", map_tls(&config).expect("tls ssl")),
            "Wrapper"
        );
        config.verify_tls = false;
        assert_eq!(
            format!("{:?}", map_tls(&config).expect("tls insecure")),
            "Wrapper"
        );
    }
}
