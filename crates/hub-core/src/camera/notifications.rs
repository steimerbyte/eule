//! Notification settings: webhook, shell, email and Telegram.

use serde::{Deserialize, Serialize};

use crate::{CoreError, validate};

/// Webhook payload encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookBodyType {
    /// `application/json` payload.
    Json,
    /// `application/x-www-form-urlencoded` payload.
    Form,
    /// `text/plain` payload.
    Text,
}

/// Webhook notification settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebhookSettings {
    /// Whether the webhook fires on motion event start.
    pub enabled: bool,
    /// Target HTTP(S) URL.
    pub url: String,
    /// HTTP method (`GET`, `POST`, `PUT` or `PATCH`).
    pub method: String,
    /// Payload encoding for request bodies.
    pub body_type: WebhookBodyType,
    /// Optional body template with `{camera}`, `{event}`, `{time}`, `{picture}` and `{movie}` placeholders.
    pub body_template: String,
    /// Verify TLS certificates.
    pub verify_tls: bool,
}

impl Default for WebhookSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            url: String::new(),
            method: "POST".to_owned(),
            body_type: WebhookBodyType::Json,
            body_template: String::new(),
            verify_tls: true,
        }
    }
}

impl WebhookSettings {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        validate::validate_optional_text("notifications.webhook.url", &self.url, 2048)?;
        if !self.url.is_empty() {
            validate::validate_http_url("notifications.webhook.url", &self.url)?;
        } else if self.enabled {
            return Err(CoreError::validation(
                "notifications.webhook.url",
                "required when webhook notifications are enabled",
            ));
        }
        validate::validate_optional_text(
            "notifications.webhook.body_template",
            &self.body_template,
            8192,
        )?;
        validate::validate_optional_text("notifications.webhook.method", &self.method, 8)?;
        let method = self.method.as_str();
        let allowed = ["GET", "POST", "PUT", "PATCH"];
        if !allowed.contains(&method) {
            return Err(CoreError::validation(
                "notifications.webhook.method",
                "must be GET, POST, PUT or PATCH",
            ));
        }
        Ok(())
    }
}

/// Shell command notification hooks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ShellSettings {
    /// Whether shell hooks are enabled.
    pub enabled: bool,
    /// Command run when a motion event starts.
    pub event_start: String,
    /// Command run when a motion event ends.
    pub event_end: String,
    /// Command run when a picture is saved.
    pub picture_save: String,
    /// Command run when a movie recording ends.
    pub movie_end: String,
}

impl ShellSettings {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        validate::validate_optional_text(
            "notifications.shell.event_start",
            &self.event_start,
            4096,
        )?;
        validate::validate_optional_text("notifications.shell.event_end", &self.event_end, 4096)?;
        validate::validate_optional_text(
            "notifications.shell.picture_save",
            &self.picture_save,
            4096,
        )?;
        validate::validate_optional_text("notifications.shell.movie_end", &self.movie_end, 4096)?;
        Ok(())
    }
}

/// SMTP transport security.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailTls {
    /// Plaintext SMTP.
    None,
    /// STARTTLS upgrade.
    Starttls,
    /// Implicit TLS (SMTPS).
    Ssl,
}

/// Email notification settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EmailSettings {
    /// Whether email notifications are enabled.
    pub enabled: bool,
    /// SMTP server hostname.
    pub smtp_host: String,
    /// SMTP server port (1..=65535).
    pub smtp_port: u32,
    /// SMTP transport security.
    pub tls: EmailTls,
    /// SMTP username (empty for unauthenticated).
    pub username: String,
    /// SMTP password (never returned by the API).
    pub password: String,
    /// Verify SMTP TLS certificates.
    pub verify_tls: bool,
    /// Sender address.
    pub from: String,
    /// Comma-separated recipient addresses.
    pub to: String,
    /// Subject template.
    pub subject: String,
    /// Attach the event picture.
    pub attach_picture: bool,
}

impl Default for EmailSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            smtp_host: String::new(),
            smtp_port: 587,
            tls: EmailTls::Starttls,
            username: String::new(),
            password: String::new(),
            verify_tls: true,
            from: String::new(),
            to: String::new(),
            subject: "Motion detected: {camera}".to_owned(),
            attach_picture: true,
        }
    }
}

impl EmailSettings {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        validate::validate_u32_range("notifications.email.smtp_port", self.smtp_port, 1, 65535)?;
        validate::validate_optional_text("notifications.email.smtp_host", &self.smtp_host, 255)?;
        if !self.smtp_host.is_empty() {
            validate::validate_host("notifications.email.smtp_host", &self.smtp_host)?;
        }
        validate::validate_optional_text("notifications.email.username", &self.username, 128)?;
        validate::validate_optional_text("notifications.email.password", &self.password, 512)?;
        validate::validate_optional_text("notifications.email.subject", &self.subject, 200)?;
        if self.enabled {
            self.validate_enabled()
        } else {
            self.validate_optional_addresses()
        }
    }

    fn validate_enabled(&self) -> Result<(), CoreError> {
        if self.smtp_host.is_empty() {
            return Err(CoreError::validation(
                "notifications.email.smtp_host",
                "required when email notifications are enabled",
            ));
        }
        validate::validate_email_address("notifications.email.from", &self.from)?;
        validate::validate_email_list("notifications.email.to", &self.to)
    }

    fn validate_optional_addresses(&self) -> Result<(), CoreError> {
        if !self.from.is_empty() {
            validate::validate_email_address("notifications.email.from", &self.from)?;
        }
        if !self.to.is_empty() {
            validate::validate_email_list("notifications.email.to", &self.to)?;
        }
        Ok(())
    }
}

/// Telegram notification settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TelegramSettings {
    /// Whether Telegram notifications are enabled.
    pub enabled: bool,
    /// Bot token from BotFather (never returned by the API).
    pub bot_token: String,
    /// Target chat id.
    pub chat_id: String,
    /// Optional forum topic/thread id (digits only).
    pub thread_id: String,
    /// Send text before media.
    pub text_first: bool,
    /// Also send movie files.
    pub send_movies: bool,
}

impl Default for TelegramSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            bot_token: String::new(),
            chat_id: String::new(),
            thread_id: String::new(),
            text_first: true,
            send_movies: false,
        }
    }
}

impl TelegramSettings {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        validate::validate_optional_text("notifications.telegram.bot_token", &self.bot_token, 256)?;
        validate::validate_optional_text("notifications.telegram.chat_id", &self.chat_id, 64)?;
        validate::validate_optional_text("notifications.telegram.thread_id", &self.thread_id, 20)?;
        if !self.thread_id.is_empty() && !self.thread_id.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(CoreError::validation(
                "notifications.telegram.thread_id",
                "must contain digits only",
            ));
        }
        if self.enabled {
            if self.bot_token.is_empty() || self.bot_token.chars().any(char::is_whitespace) {
                return Err(CoreError::validation(
                    "notifications.telegram.bot_token",
                    "required without whitespace when Telegram notifications are enabled",
                ));
            }
            if self.chat_id.is_empty() || self.chat_id.chars().any(char::is_whitespace) {
                return Err(CoreError::validation(
                    "notifications.telegram.chat_id",
                    "required without whitespace when Telegram notifications are enabled",
                ));
            }
        }
        Ok(())
    }
}

/// All per-camera notification settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct NotificationSettings {
    /// Webhook settings.
    pub webhook: WebhookSettings,
    /// Shell command hooks.
    pub shell: ShellSettings,
    /// Email settings.
    pub email: EmailSettings,
    /// Telegram settings.
    pub telegram: TelegramSettings,
}

impl NotificationSettings {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        self.webhook.validate()?;
        self.shell.validate()?;
        self.email.validate()?;
        self.telegram.validate()
    }
}
