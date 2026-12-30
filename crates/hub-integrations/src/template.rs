//! Placeholder values and expansion for notification templates.
//!
//! Two placeholder dialects are supported:
//!
//! - Braced (`{camera}`, `{event}`, `{event_type}`, `{time}`, `{timestamp}`,
//!   `{picture}`, `{movie}`) for webhook URLs/bodies, email subjects and
//!   Telegram text. Expansion can escape values for JSON strings, form
//!   fields or URL query components so a camera name cannot break the
//!   surrounding payload.
//! - Percent (`%Y %m %d %H %M %S %q %v %f %c`, `%%`) for MotionEye-style
//!   shell hooks. Values are substituted verbatim into already-tokenised
//!   argv tokens.

use chrono::{DateTime, Datelike, Timelike, Utc};
use chrono_tz::Tz;

use crate::encoding::{form_encode_value, percent_encode_component};

/// Hard cap for a single expanded template result (bytes).
pub(crate) const MAX_EXPANDED_TEMPLATE_BYTES: usize = 256 * 1024;

/// Escaping applied to substituted braced placeholder values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateEscape {
    /// No escaping (plain text bodies).
    Raw,
    /// JSON string content escaping without the surrounding quotes.
    JsonString,
    /// `application/x-www-form-urlencoded` value encoding.
    FormValue,
    /// Percent-encoding for a URL query/path component.
    UrlQuery,
}

/// Values available to notification templates.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TemplateValues {
    /// Camera display name (`{camera}`, `%c`).
    pub camera: String,
    /// Event id as decimal text (`{event}`, `%q`).
    pub event: String,
    /// Event kind such as `motion`, `snapshot`, `movie` or `test`.
    pub event_type: String,
    /// Notification phase (`event_start`, `event_end`, `picture_save`,
    /// `movie_end` or `test`).
    pub event_phase: String,
    /// Local timestamp formatted as `YYYY-MM-DD HH:MM:SS` (`{time}`).
    pub time: String,
    /// UTC RFC 3339 timestamp (`{timestamp}`).
    pub timestamp: String,
    /// Picture path/name as provided by the caller (`{picture}`, `%f`).
    pub picture: String,
    /// Movie path/name as provided by the caller (`{movie}`, `%v`).
    pub movie: String,
    year: String,
    month: String,
    day: String,
    hour: String,
    minute: String,
    second: String,
}

/// Inputs for building [`TemplateValues`].
#[derive(Debug, Clone, Copy)]
pub struct TemplateEvent<'a> {
    /// Camera display name.
    pub camera: &'a str,
    /// Event timestamp (UTC).
    pub timestamp: DateTime<Utc>,
    /// IANA timezone name from hub settings.
    pub timezone: &'a str,
    /// Event id.
    pub event_id: u64,
    /// Camera event kind (`motion`, `snapshot`, `movie`, `action`, `test`).
    pub event_type: &'a str,
    /// Notification phase (`event_start`, `event_end`, ...).
    pub event_phase: &'a str,
    /// Picture path/name.
    pub picture: &'a str,
    /// Movie path/name.
    pub movie: &'a str,
}

impl TemplateValues {
    /// Builds template values, formatting the timestamp in the IANA timezone
    /// from hub settings. Unknown/invalid timezone names fall back to UTC.
    pub fn from_event(event: &TemplateEvent<'_>) -> Self {
        let tz = resolve_timezone(event.timezone);
        let local = event.timestamp.with_timezone(&tz);
        Self {
            camera: event.camera.to_owned(),
            event: event.event_id.to_string(),
            event_type: event.event_type.to_owned(),
            event_phase: event.event_phase.to_owned(),
            time: local.format("%Y-%m-%d %H:%M:%S").to_string(),
            timestamp: event
                .timestamp
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            picture: event.picture.to_owned(),
            movie: event.movie.to_owned(),
            year: format!("{:04}", local.year()),
            month: format!("{:02}", local.month()),
            day: format!("{:02}", local.day()),
            hour: format!("{:02}", local.hour()),
            minute: format!("{:02}", local.minute()),
            second: format!("{:02}", local.second()),
        }
    }

    fn lookup(&self, key: &str) -> Option<&str> {
        match key {
            "camera" => Some(&self.camera),
            "event" => Some(&self.event),
            "event_type" => Some(&self.event_type),
            "event_phase" => Some(&self.event_phase),
            "time" => Some(&self.time),
            "timestamp" => Some(&self.timestamp),
            "picture" => Some(&self.picture),
            "movie" => Some(&self.movie),
            _ => None,
        }
    }

    fn percent_lookup(&self, code: char) -> Option<&str> {
        match code {
            'Y' => Some(&self.year),
            'm' => Some(&self.month),
            'd' => Some(&self.day),
            'H' => Some(&self.hour),
            'M' => Some(&self.minute),
            'S' => Some(&self.second),
            'q' => Some(&self.event),
            'v' => Some(&self.movie),
            'f' => Some(&self.picture),
            'c' => Some(&self.camera),
            _ => None,
        }
    }
}

/// Parses an IANA timezone name, falling back to UTC.
pub fn resolve_timezone(name: &str) -> Tz {
    name.parse::<Tz>().unwrap_or(Tz::UTC)
}

fn append_limited(out: &mut String, value: &str) {
    let remaining = MAX_EXPANDED_TEMPLATE_BYTES.saturating_sub(out.len());
    if remaining == 0 {
        return;
    }
    if value.len() <= remaining {
        out.push_str(value);
        return;
    }
    let mut end = remaining;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    out.push_str(&value[..end]);
}

fn escape_value(value: &str, escape: TemplateEscape) -> String {
    match escape {
        TemplateEscape::Raw => value.to_owned(),
        TemplateEscape::JsonString => json_string_content(value),
        TemplateEscape::FormValue => form_encode_value(value),
        TemplateEscape::UrlQuery => percent_encode_component(value),
    }
}

fn json_string_content(value: &str) -> String {
    // Serializing a Rust string cannot fail; never panic if serde changes.
    match serde_json::to_string(value) {
        Ok(quoted) if quoted.len() >= 2 => quoted[1..quoted.len() - 1].to_owned(),
        _ => String::new(),
    }
}

/// Placeholder keys are identifiers; any other brace pair is literal text,
/// so JSON objects like `{"camera":"{camera}"}` expand correctly.
fn is_placeholder_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_' || byte.is_ascii_digit())
}

/// Expands `{camera}`, `{event}`, `{event_type}`, `{time}`, `{timestamp}`,
/// `{picture}` and `{movie}` placeholders in `template`.
///
/// Unknown placeholders are preserved verbatim. The result is capped at
/// [`MAX_EXPANDED_TEMPLATE_BYTES`].
pub fn expand_braced_template(
    template: &str,
    values: &TemplateValues,
    escape: TemplateEscape,
) -> String {
    let mut out = String::with_capacity(template.len().min(MAX_EXPANDED_TEMPLATE_BYTES));
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        append_limited(&mut out, &rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            append_limited(&mut out, &rest[open..]);
            return out;
        };
        let key = &after_open[..close];
        if !is_placeholder_key(key) {
            append_limited(&mut out, "{");
            rest = after_open;
            continue;
        }
        match values.lookup(key) {
            Some(raw) => {
                let escaped = escape_value(raw, escape);
                append_limited(&mut out, &escaped);
            }
            None => append_limited(&mut out, &rest[open..open + close + 2]),
        }
        rest = &after_open[close + 1..];
    }
    append_limited(&mut out, rest);
    out
}

fn push_char_limited(out: &mut String, ch: char) {
    let mut buf = [0_u8; 4];
    append_limited(out, ch.encode_utf8(&mut buf));
}

/// Expands MotionEye-style percent placeholders (`%Y %m %d %H %M %S %q %v
/// %f %c`, `%%`) in `template`. Unknown percent sequences are left intact.
pub fn expand_percent_template(template: &str, values: &TemplateValues) -> String {
    let mut out = String::with_capacity(template.len().min(MAX_EXPANDED_TEMPLATE_BYTES));
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            push_char_limited(&mut out, ch);
            continue;
        }
        match chars.peek().copied() {
            Some('%') => {
                chars.next();
                push_char_limited(&mut out, '%');
            }
            Some(code) => match values.percent_lookup(code) {
                Some(value) => {
                    chars.next();
                    append_limited(&mut out, value);
                }
                None => push_char_limited(&mut out, '%'),
            },
            None => push_char_limited(&mut out, '%'),
        }
    }
    out
}

/// Expands percent and braced placeholders in a single pass for shell argv
/// tokens. Values are inserted verbatim and never re-scanned, so a camera
/// name containing `{movie}` cannot trigger a second expansion.
pub fn expand_shell_template(template: &str, values: &TemplateValues) -> String {
    let mut out = String::with_capacity(template.len().min(MAX_EXPANDED_TEMPLATE_BYTES));
    let mut rest = template;
    while !rest.is_empty() {
        let Some(pos) = rest.find(['%', '{']) else {
            append_limited(&mut out, rest);
            break;
        };
        append_limited(&mut out, &rest[..pos]);
        let tail = &rest[pos..];
        if let Some(after_percent) = tail.strip_prefix('%') {
            let mut chars = after_percent.chars();
            match chars.next() {
                Some('%') => {
                    push_char_limited(&mut out, '%');
                    rest = &after_percent[1..];
                }
                Some(code) => match values.percent_lookup(code) {
                    Some(value) => {
                        append_limited(&mut out, value);
                        rest = &after_percent[code.len_utf8()..];
                    }
                    None => {
                        push_char_limited(&mut out, '%');
                        rest = after_percent;
                    }
                },
                None => {
                    push_char_limited(&mut out, '%');
                    rest = after_percent;
                }
            }
            continue;
        }
        let after_open = &tail[1..];
        match after_open.find('}') {
            Some(close) => {
                let key = &after_open[..close];
                if !is_placeholder_key(key) {
                    append_limited(&mut out, "{");
                    rest = after_open;
                    continue;
                }
                match values.lookup(key) {
                    Some(value) => append_limited(&mut out, value),
                    None => append_limited(&mut out, &tail[..close + 2]),
                }
                rest = &after_open[close + 1..];
            }
            None => {
                append_limited(&mut out, tail);
                break;
            }
        }
    }
    out
}
