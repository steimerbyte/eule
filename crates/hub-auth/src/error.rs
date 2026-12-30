//! Authentication error type.

use hub_core::CoreError;
use hub_store::StoreError;
use thiserror::Error;

/// Errors returned by authorization and onboarding operations.
#[derive(Debug, Error)]
pub enum AuthError {
    /// Underlying store failure.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Domain validation failure (bad username, password length, DTO fields).
    #[error(transparent)]
    Core(#[from] CoreError),
    /// Setup-token file I/O failure.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// No admin account exists yet.
    #[error("setup required")]
    SetupRequired,
    /// An admin account already exists.
    #[error("setup already completed")]
    SetupAlreadyCompleted,
    /// Setup token did not match.
    #[error("invalid setup token")]
    InvalidSetupToken,
    /// Setup is required but the token file is missing or unusable.
    #[error("setup token file is missing or unreadable")]
    SetupTokenUnavailable,
    /// Unknown user or wrong password (deliberately generic).
    #[error("invalid credentials")]
    InvalidCredentials,
    /// Current password did not match.
    #[error("invalid current password")]
    InvalidCurrentPassword,
    /// Disabling auth requires the current admin password.
    #[error("current password required")]
    CurrentPasswordRequired,
    /// Authentication is currently disabled.
    #[error("authentication is disabled")]
    AuthDisabled,
    /// Operation is not allowed for this actor or endpoint.
    #[error("forbidden: {0}")]
    Forbidden(&'static str),
    /// Too many failed attempts; retry later.
    #[error("too many failed attempts; retry after {retry_after_seconds} seconds")]
    RateLimited {
        /// Seconds until the limiter unblocks this key.
        retry_after_seconds: u64,
    },
    /// Argon2 hashing failure.
    #[error("password hashing failed")]
    PasswordHash,
    /// OS randomness failure.
    #[error("secure randomness unavailable")]
    RandomUnavailable,
    /// Removing the only remaining admin is not allowed.
    #[error("cannot remove the last admin")]
    LastAdmin,
}
