//! Credential field validation mirroring the API contract.
//!
//! `hub-core` keeps these validators crate-private today; see the slice report
//! for the contract gap (export `validate_username`/`validate_text`).

use hub_core::CoreError;

/// Validates a login name: `[A-Za-z0-9._-]{1,64}`.
pub(crate) fn validate_username(field: &str, value: &str) -> Result<(), CoreError> {
    let length = value.chars().count();
    if !(1..=64).contains(&length) {
        return Err(CoreError::validation(
            field,
            format!("length must be between 1 and 64 characters (got {length})"),
        ));
    }
    if !value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(CoreError::validation(
            field,
            "may only contain letters, digits, '.', '_' and '-'",
        ));
    }
    Ok(())
}

/// Validates a password length: 8..=128 characters.
pub(crate) fn validate_password(field: &str, value: &str) -> Result<(), CoreError> {
    let length = value.chars().count();
    if !(8..=128).contains(&length) {
        return Err(CoreError::validation(
            field,
            format!("length must be between 8 and 128 characters (got {length})"),
        ));
    }
    Ok(())
}

/// Validates an API key label: 1..=100 characters, not blank, no control chars.
pub(crate) fn validate_api_key_name(name: &str) -> Result<(), CoreError> {
    let length = name.chars().count();
    if !(1..=100).contains(&length) {
        return Err(CoreError::validation(
            "name",
            format!("length must be between 1 and 100 characters (got {length})"),
        ));
    }
    if name.trim().is_empty() {
        return Err(CoreError::validation("name", "must not be blank"));
    }
    if name.chars().any(char::is_control) {
        return Err(CoreError::validation(
            "name",
            "must not contain control characters",
        ));
    }
    Ok(())
}
