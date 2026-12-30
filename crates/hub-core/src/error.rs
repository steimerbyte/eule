//! Shared error type for core domain validation.

use thiserror::Error;

/// Errors produced by `hub-core` models and validation helpers.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoreError {
    /// A field failed domain validation.
    #[error("invalid {field}: {message}")]
    Validation {
        /// Field path such as `motion.threshold_percent`.
        field: String,
        /// Human-readable reason.
        message: String,
    },
}

impl CoreError {
    /// Creates a validation error for `field`.
    pub fn validation(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Validation {
            field: field.into(),
            message: message.into(),
        }
    }
}
