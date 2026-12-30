//! Secret redaction helpers for logs and user-facing error messages.

use url::Url;

/// Returns a log-safe representation of `url`: scheme, host and path only.
///
/// Userinfo, query string and fragment are removed because webhook/Telegram
/// URLs may carry credentials or tokens. Invalid URLs never leak their raw
/// text.
pub fn redact_url(url: &str) -> String {
    let Ok(mut parsed) = Url::parse(url) else {
        return "<invalid-url>".to_owned();
    };
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.set_query(None);
    parsed.set_fragment(None);
    parsed.to_string()
}

/// Replaces every occurrence of the configured secret values with `***`.
pub fn sanitize_secrets(message: &str, secrets: &[&str]) -> String {
    let mut sanitized = message.to_owned();
    for secret in secrets {
        if !secret.is_empty() {
            sanitized = sanitized.replace(secret, "***");
        }
    }
    sanitized
}

/// Truncates `text` to at most `max_chars` characters for bounded messages.
pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => text[..end].to_owned(),
        None => text.to_owned(),
    }
}
