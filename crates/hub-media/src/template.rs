//! MotionEye-style filename and overlay template rendering.
//!
//! Supported filename conversion specifiers: `%Y %m %d %H %M %S %I %p %l %q %v %$ %%`.
//! `%q` is the frame number, `%v` the event number and `%$` the sanitized camera
//! name. Overlay templates additionally support `%T` (`HH:MM:SS`) and pass
//! unknown `%` sequences through literally.

use chrono::{DateTime, Datelike, Timelike};
use chrono_tz::Tz;
use hub_core::{MediaKind, build_media_rel_path, normalize_media_rel_path};

use crate::error::MediaError;

/// Context values substituted into filename and overlay templates.
#[derive(Debug, Clone)]
pub struct RenderContext<'a> {
    /// Timestamp rendered in the hub timezone.
    pub timestamp: DateTime<Tz>,
    /// Camera display name (`%$`).
    pub camera_name: &'a str,
    /// Camera id (used by sanitized fallbacks).
    pub camera_id: u64,
    /// Motion event number (`%v`), if any.
    pub event_number: Option<i64>,
    /// Frame number (`%q`), if any.
    pub frame_number: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenderMode {
    Filename,
    Overlay,
}

/// Returns the canonical file extension (with dot) for a media kind.
pub fn kind_extension(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Pictures => ".jpg",
        MediaKind::Movies => ".mp4",
    }
}

/// Renders and validates a filename template into a relative path without extension.
pub fn render_filename_template(
    template: &str,
    context: &RenderContext<'_>,
) -> Result<String, MediaError> {
    validate_filename_template_shape(template)?;
    let rendered = render_specifiers(template, context, RenderMode::Filename)?;
    let normalized = normalize_media_rel_path(&rendered)?;
    Ok(normalized)
}

/// Renders a full media path `<camera_id>/<kind>/<rendered-template><extension>`.
pub fn render_media_rel_path(
    camera_id: u64,
    kind: MediaKind,
    template: &str,
    context: &RenderContext<'_>,
) -> Result<String, MediaError> {
    let rendered = render_filename_template(template, context)?;
    let with_extension = format!("{rendered}{}", kind_extension(kind));
    let path = build_media_rel_path(camera_id, kind, &with_extension)?;
    Ok(path)
}

/// Renders an overlay text template without filesystem restrictions.
pub fn render_overlay_template(template: &str, context: &RenderContext<'_>) -> String {
    render_specifiers(template, context, RenderMode::Overlay).unwrap_or_default()
}

/// Sanitizes a camera name for use as a single filename component (`%$`).
pub(crate) fn sanitize_filename_component(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '_' | '-' | '(' | ')') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "camera".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn validate_filename_template_shape(template: &str) -> Result<(), MediaError> {
    let length = template.chars().count();
    if length == 0 || length > 200 {
        return Err(MediaError::invalid(
            "filename template must be between 1 and 200 characters",
        ));
    }
    if template.starts_with('/') || template.ends_with('/') || template.contains("//") {
        return Err(MediaError::invalid(
            "filename template must be a relative path without empty segments",
        ));
    }
    if template.contains('\\') || template.chars().any(char::is_control) {
        return Err(MediaError::invalid(
            "filename template must not contain backslashes or control characters",
        ));
    }
    for component in template.split('/') {
        if component == "." || component == ".." {
            return Err(MediaError::invalid(
                "filename template must not contain '.' or '..' segments",
            ));
        }
    }
    validate_template_chars(template)
}

fn validate_template_chars(template: &str) -> Result<(), MediaError> {
    let mut chars = template.chars();
    while let Some(ch) = chars.next() {
        let plain =
            ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '_' | '-' | '.' | '(' | ')' | '/');
        if plain {
            continue;
        }
        if ch != '%' {
            return Err(MediaError::invalid(format!(
                "filename template contains unsupported character '{ch}'"
            )));
        }
        let Some(code) = chars.next() else {
            return Err(MediaError::invalid(
                "filename template ends with an incomplete '%' specifier",
            ));
        };
        if !is_filename_specifier(code) {
            return Err(MediaError::invalid(format!(
                "filename template contains unsupported specifier '%{code}'"
            )));
        }
    }
    Ok(())
}

fn is_filename_specifier(code: char) -> bool {
    matches!(
        code,
        'Y' | 'm' | 'd' | 'H' | 'M' | 'S' | 'I' | 'p' | 'l' | 'q' | 'v' | '$' | '%'
    )
}

fn render_specifiers(
    template: &str,
    context: &RenderContext<'_>,
    mode: RenderMode,
) -> Result<String, MediaError> {
    let mut output = String::with_capacity(template.len() + 16);
    let mut chars = template.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            output.push(ch);
            continue;
        }
        let Some(code) = chars.next() else {
            if mode == RenderMode::Filename {
                return Err(MediaError::invalid("incomplete '%' specifier"));
            }
            output.push('%');
            break;
        };
        match render_code(code, context, mode) {
            Some(value) => output.push_str(&value),
            None if mode == RenderMode::Overlay => {
                output.push('%');
                output.push(code);
            }
            None => {
                return Err(MediaError::invalid(format!(
                    "unsupported specifier '%{code}'"
                )));
            }
        }
    }
    Ok(output)
}

fn render_code(code: char, context: &RenderContext<'_>, mode: RenderMode) -> Option<String> {
    let timestamp = &context.timestamp;
    let hour_12 = match timestamp.hour() % 12 {
        0 => 12,
        other => other,
    };
    let value = match code {
        'Y' => format!("{:04}", timestamp.year()),
        'm' => format!("{:02}", timestamp.month()),
        'd' => format!("{:02}", timestamp.day()),
        'H' => format!("{:02}", timestamp.hour()),
        'M' => format!("{:02}", timestamp.minute()),
        'S' => format!("{:02}", timestamp.second()),
        'I' => format!("{hour_12:02}"),
        'p' => if timestamp.hour() < 12 { "AM" } else { "PM" }.to_owned(),
        'l' => format!("{hour_12}"),
        'T' if mode == RenderMode::Overlay => format!(
            "{:02}:{:02}:{:02}",
            timestamp.hour(),
            timestamp.minute(),
            timestamp.second()
        ),
        'q' => context.frame_number.unwrap_or(0).to_string(),
        'v' => context.event_number.unwrap_or(0).to_string(),
        '$' => match mode {
            RenderMode::Filename => sanitize_filename_component(context.camera_name),
            RenderMode::Overlay => context.camera_name.to_owned(),
        },
        '%' => "%".to_owned(),
        _ => return None,
    };
    Some(value)
}

/// Builds the next collision-suffixed candidate (`name-2.ext`, `name-3.ext`, ...).
pub(crate) fn collision_candidate(relative: &str, attempt: u32) -> String {
    if attempt <= 1 {
        return relative.to_owned();
    }
    let (directory, file_name) = match relative.rsplit_once('/') {
        Some((dir, name)) => (Some(dir), name),
        None => (None, relative),
    };
    let (stem, extension) = split_extension(file_name);
    let suffixed = format!("{stem}-{attempt}{extension}");
    match directory {
        Some(dir) => format!("{dir}/{suffixed}"),
        None => suffixed,
    }
}

fn split_extension(file_name: &str) -> (&str, &str) {
    match file_name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            let dot_index = file_name.len() - ext.len() - 1;
            (&file_name[..dot_index], &file_name[dot_index..])
        }
        _ => (file_name, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use chrono_tz::Europe::Berlin;

    fn context<'a>(timestamp: chrono::DateTime<Tz>, camera_name: &'a str) -> RenderContext<'a> {
        RenderContext {
            timestamp,
            camera_name,
            camera_id: 1,
            event_number: Some(7),
            frame_number: Some(42),
        }
    }

    #[test]
    fn renders_supported_specifiers_and_subpaths() {
        let timestamp = Berlin
            .with_ymd_and_hms(2026, 12, 30, 15, 4, 5)
            .single()
            .expect("valid local time");
        let ctx = context(timestamp, "Front Door");
        let rendered =
            render_filename_template("%Y-%m-%d/%H-%M-%S_%I-%p-%l_%q_%v_%$", &ctx).expect("render");
        assert_eq!(rendered, "2026-12-30/15-04-05_03-PM-3_42_7_Front Door");
    }

    #[test]
    fn renders_midnight_as_twelve_am() {
        let timestamp = Berlin
            .with_ymd_and_hms(2026, 1, 2, 0, 9, 8)
            .single()
            .expect("valid local time");
        let ctx = context(timestamp, "Cam");
        let rendered = render_filename_template("%I_%p_%l_%%", &ctx).expect("render");
        assert_eq!(rendered, "12_AM_12_%");
    }

    #[test]
    fn overlay_supports_time_and_keeps_unknown_codes() {
        let timestamp = Berlin
            .with_ymd_and_hms(2026, 12, 30, 8, 7, 6)
            .single()
            .expect("valid local time");
        let ctx = context(timestamp, "Front");
        let text = render_overlay_template("%$ %T 50% %z", &ctx);
        assert_eq!(text, "Front 08:07:06 50% %z");
    }

    #[test]
    fn sanitizes_camera_name_in_filenames() {
        let timestamp = Berlin
            .with_ymd_and_hms(2026, 12, 30, 8, 7, 6)
            .single()
            .expect("valid local time");
        let ctx = context(timestamp, "../evil/name");
        let rendered = render_filename_template("%$", &ctx).expect("render");
        assert_eq!(rendered, "___evil_name");
        assert!(!rendered.contains('/'));
    }

    #[test]
    fn rejects_traversal_absolute_and_unsupported_templates() {
        let timestamp = Berlin
            .with_ymd_and_hms(2026, 12, 30, 8, 7, 6)
            .single()
            .expect("valid local time");
        let ctx = context(timestamp, "Cam");
        for bad in [
            "/etc/passwd",
            "../escape",
            "a/../../b",
            "a//b",
            "dir/",
            "bad\\name",
            "%Q",
            "trailing%",
            "",
        ] {
            assert!(
                render_filename_template(bad, &ctx).is_err(),
                "template should be rejected: {bad}"
            );
        }
    }

    #[test]
    fn builds_canonical_media_paths_with_extensions() {
        let timestamp = Berlin
            .with_ymd_and_hms(2026, 12, 30, 12, 0, 0)
            .single()
            .expect("valid local time");
        let ctx = context(timestamp, "Cam");
        let picture = render_media_rel_path(1, MediaKind::Pictures, "%Y-%m-%d/%H-%M-%S", &ctx)
            .expect("picture path");
        assert_eq!(picture, "1/pictures/2026-12-30/12-00-00.jpg");
        let movie = render_media_rel_path(1, MediaKind::Movies, "%Y-%m-%d/%H-%M-%S", &ctx)
            .expect("movie path");
        assert_eq!(movie, "1/movies/2026-12-30/12-00-00.mp4");
    }

    #[test]
    fn collision_suffixes_insert_before_extension() {
        assert_eq!(
            collision_candidate("1/pictures/d/12-00-00.jpg", 1),
            "1/pictures/d/12-00-00.jpg"
        );
        assert_eq!(
            collision_candidate("1/pictures/d/12-00-00.jpg", 2),
            "1/pictures/d/12-00-00-2.jpg"
        );
        assert_eq!(collision_candidate("1/movies/clip", 3), "1/movies/clip-3");
    }
}
