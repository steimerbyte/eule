//! External integrations for camera-hub: system monitor, log reader,
//! notifications (webhook, shell hooks, email, Telegram) and upload services
//! (FTP, FTPS, WebDAV).
//!
//! The crate performs no output to stdout/stderr; diagnostics go through
//! `tracing` and secrets (passwords, Telegram bot tokens, URL credentials) are
//! redacted before they reach logs or user-facing messages.
//!
//! # Placeholders
//!
//! Webhook, shell, email and Telegram templates share [`TemplateValues`].
//! Braced placeholders (`{camera}`, `{event}`, `{event_type}`, `{time}`,
//! `{timestamp}`, `{picture}`, `{movie}`) are used in webhook URLs/bodies,
//! email subjects and Telegram text. Shell hooks (MotionEye style) accept
//! `%Y %m %d %H %M %S` (local time in the configured hub timezone), `%q`
//! (event id), `%f` (picture path), `%v` (movie path) and `%c` (camera name).
//! `%%` renders a literal percent sign. Unknown placeholders are left intact.
//! Shell hooks are tokenised *before* substitution and executed without a
//! shell, so placeholder values can never split arguments or inject commands.

#![forbid(unsafe_code)]

pub mod encoding;
mod http;
pub mod notification;
mod process;
pub mod redact;
pub mod system;
pub mod template;
pub mod upload;

pub use notification::{
    BoundingBox, NotificationContext, NotificationError, NotificationOptions, NotificationService,
    TestResult, TestService,
};
pub use system::{
    HostDetails, LogError, LogService, SystemMonitor, SystemMonitorError, host_details, system_info,
};
pub use upload::{UploadResult, UploadService};
