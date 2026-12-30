//! Shared field validation helpers.

use crate::CoreError;

/// Validates a text field's character length and rejects control characters.
pub(crate) fn validate_text(
    field: &str,
    value: &str,
    min_chars: usize,
    max_chars: usize,
) -> Result<(), CoreError> {
    let length = value.chars().count();
    if length < min_chars || length > max_chars {
        return Err(CoreError::validation(
            field,
            format!("length must be between {min_chars} and {max_chars} characters (got {length})"),
        ));
    }
    if min_chars > 0 && value.trim().is_empty() {
        return Err(CoreError::validation(field, "must not be blank"));
    }
    if value.chars().any(char::is_control) {
        return Err(CoreError::validation(
            field,
            "must not contain control characters",
        ));
    }
    Ok(())
}

/// Validates an optional text field (empty is allowed).
pub(crate) fn validate_optional_text(
    field: &str,
    value: &str,
    max_chars: usize,
) -> Result<(), CoreError> {
    validate_text(field, value, 0, max_chars)
}

/// Validates an inclusive `u32` range.
pub(crate) fn validate_u32_range(
    field: &str,
    value: u32,
    min: u32,
    max: u32,
) -> Result<(), CoreError> {
    if !(min..=max).contains(&value) {
        return Err(CoreError::validation(
            field,
            format!("must be between {min} and {max} (got {value})"),
        ));
    }
    Ok(())
}

/// Validates a finite `f64` range.
pub(crate) fn validate_f64_range(
    field: &str,
    value: f64,
    min: f64,
    max: f64,
) -> Result<(), CoreError> {
    if !value.is_finite() || !(min..=max).contains(&value) {
        return Err(CoreError::validation(
            field,
            format!("must be a finite number between {min} and {max} (got {value})"),
        ));
    }
    Ok(())
}

/// Parses and bounds a `WIDTHxHEIGHT` resolution string.
pub(crate) fn parse_resolution(field: &str, value: &str) -> Result<(u32, u32), CoreError> {
    let Some((width_text, height_text)) = value.split_once('x') else {
        return Err(CoreError::validation(
            field,
            "must have the form WIDTHxHEIGHT, for example 1280x720",
        ));
    };
    if height_text.contains('x') {
        return Err(CoreError::validation(
            field,
            "must have the form WIDTHxHEIGHT, for example 1280x720",
        ));
    }
    let width = parse_dimension(field, width_text)?;
    let height = parse_dimension(field, height_text)?;
    Ok((width, height))
}

fn parse_dimension(field: &str, text: &str) -> Result<u32, CoreError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(CoreError::validation(
            field,
            "width and height must be decimal integers",
        ));
    }
    let dimension = text
        .parse::<u32>()
        .map_err(|_| CoreError::validation(field, "width and height are out of range"))?;
    validate_u32_range(field, dimension, 96, 4096)?;
    Ok(dimension)
}

/// Validates a `HH:MM` 24-hour time string.
pub(crate) fn validate_hh_mm(field: &str, value: &str) -> Result<(), CoreError> {
    let bytes = value.as_bytes();
    let valid_shape = bytes.len() == 5
        && bytes[2] == b':'
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[3].is_ascii_digit()
        && bytes[4].is_ascii_digit();
    if !valid_shape {
        return Err(CoreError::validation(
            field,
            "must be a 24-hour time in HH:MM format",
        ));
    }
    let hour = u32::from(bytes[0] - b'0') * 10 + u32::from(bytes[1] - b'0');
    let minute = u32::from(bytes[3] - b'0') * 10 + u32::from(bytes[4] - b'0');
    if hour > 23 || minute > 59 {
        return Err(CoreError::validation(
            field,
            "must be a valid time between 00:00 and 23:59",
        ));
    }
    Ok(())
}

/// Validates a relative filename template (strftime-style `%` specifiers,
/// forward-slash subpaths, no traversal or absolute paths).
pub(crate) fn validate_filename_template(field: &str, value: &str) -> Result<(), CoreError> {
    validate_text(field, value, 1, 200)?;
    if value.starts_with('/') || value.ends_with('/') || value.contains("//") {
        return Err(CoreError::validation(
            field,
            "must be a relative path without empty segments",
        ));
    }
    for component in value.split('/') {
        if component == "." || component == ".." {
            return Err(CoreError::validation(
                field,
                "must not contain '.' or '..' path segments",
            ));
        }
    }
    if !template_chars_allowed(value) {
        return Err(CoreError::validation(
            field,
            "contains unsupported characters (allowed: letters, digits, space, _-()./ and %X strftime codes)",
        ));
    }
    Ok(())
}

fn template_chars_allowed(value: &str) -> bool {
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        let plain =
            ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '_' | '-' | '.' | '(' | ')' | '/');
        if plain {
            continue;
        }
        if ch != '%' {
            return false;
        }
        match chars.next() {
            Some(next) if next.is_ascii_alphabetic() || next == '%' || next == '$' => {}
            _ => return false,
        }
    }
    true
}

/// Validates a URL with an allowed scheme list (lowercase scheme names).
pub(crate) fn validate_url(field: &str, value: &str, schemes: &[&str]) -> Result<(), CoreError> {
    validate_text(field, value, 1, 2048)?;
    if value.chars().any(char::is_whitespace) {
        return Err(CoreError::validation(field, "must not contain whitespace"));
    }
    let Some((scheme, rest)) = value.split_once("://") else {
        return Err(CoreError::validation(
            field,
            format!(
                "must be a URL with one of the schemes: {}",
                schemes.join(", ")
            ),
        ));
    };
    if !schemes
        .iter()
        .any(|allowed| scheme.eq_ignore_ascii_case(allowed))
    {
        return Err(CoreError::validation(
            field,
            format!("unsupported URL scheme (allowed: {})", schemes.join(", ")),
        ));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err(CoreError::validation(field, "URL host must not be empty"));
    }
    Ok(())
}

/// Validates an HTTP(S) URL.
pub(crate) fn validate_http_url(field: &str, value: &str) -> Result<(), CoreError> {
    validate_url(field, value, &["http", "https"])
}

/// Validates a hostname or IP address without scheme or path.
pub(crate) fn validate_host(field: &str, value: &str) -> Result<(), CoreError> {
    validate_text(field, value, 1, 255)?;
    if value
        .chars()
        .any(|ch| ch.is_whitespace() || matches!(ch, '/' | '\\' | '@'))
    {
        return Err(CoreError::validation(
            field,
            "must be a hostname or IP address without scheme or path",
        ));
    }
    Ok(())
}

/// Validates a single plain email address (`local@domain`, no whitespace).
pub(crate) fn validate_email_address(field: &str, value: &str) -> Result<(), CoreError> {
    validate_text(field, value, 3, 254)?;
    if value.chars().any(char::is_whitespace) {
        return Err(CoreError::validation(field, "must not contain whitespace"));
    }
    let Some((local, domain)) = value.split_once('@') else {
        return Err(CoreError::validation(field, "must be an email address"));
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return Err(CoreError::validation(field, "must be an email address"));
    }
    Ok(())
}

/// Validates a comma-separated list of plain email addresses.
pub(crate) fn validate_email_list(field: &str, value: &str) -> Result<(), CoreError> {
    validate_text(field, value, 1, 1000)?;
    let mut count = 0_usize;
    for address in value.split(',') {
        let trimmed = address.trim();
        if trimmed.is_empty() {
            return Err(CoreError::validation(
                field,
                "must not contain empty addresses",
            ));
        }
        validate_email_address(field, trimmed)?;
        count += 1;
    }
    if count == 0 {
        return Err(CoreError::validation(
            field,
            "must contain at least one email address",
        ));
    }
    Ok(())
}

/// Validates an upload target path (absolute, no traversal).
pub(crate) fn validate_upload_path(field: &str, value: &str) -> Result<(), CoreError> {
    validate_text(field, value, 1, 512)?;
    if !value.starts_with('/') {
        return Err(CoreError::validation(field, "must start with '/'"));
    }
    if value.contains('\\') {
        return Err(CoreError::validation(
            field,
            "must use '/' as path separator",
        ));
    }
    if value.split('/').any(|component| component == "..") {
        return Err(CoreError::validation(
            field,
            "must not contain '..' path segments",
        ));
    }
    Ok(())
}
