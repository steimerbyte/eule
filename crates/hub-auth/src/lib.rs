//! Setup-token onboarding, sessions and authorization for camera-hub.
//!
//! This crate owns credentials, session tokens, CSRF tokens and API keys. It
//! never prints or logs; the caller logs only the setup-token file path.
//!
//! Local recovery: [`reset_setup_token`] (and [`AuthService::reset_setup_token`])
//! rotates the 0600 setup-token file and clears onboarding credentials (admin
//! users, sessions, API keys, auth settings) so `/setup` can create a new
//! admin. It is for a local CLI command (`reset-setup-token`) and must never be
//! exposed over HTTP.

#![forbid(unsafe_code)]

mod apikey_ops;
mod clock;
mod crypto;
mod error;
mod model;
mod rate_limit;
mod recovery_ops;
mod service;
mod session_ops;
mod settings_ops;
mod setup_ops;
mod token_file;
mod validation;

pub use clock::{Clock, ManualClock, SystemClock};
pub use error::AuthError;
pub use hub_store::format_rfc3339_utc;
pub use model::{
    ANONYMOUS_USERNAME, API_KEY_USERNAME, AuthContext, AuthMethod, SESSION_COOKIE_NAME,
    SessionGrant,
};
pub use recovery_ops::reset_setup_token;
pub use service::AuthService;
