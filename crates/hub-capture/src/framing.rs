//! URL/credential helpers, JPEG framing and overlay template rendering.

use bytes::Bytes;
use chrono::{Datelike, Timelike};
use chrono_tz::Tz;
use hub_core::CameraConfig;

use crate::CaptureError;

/// Maximum accepted size of one JPEG frame from an upstream MJPEG stream.
pub(crate) const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// Maximum multipart header block size.
const MAX_HEADER_BYTES: usize = 16 * 1024;

/// Validates that `bytes` start with JPEG SOI and end with JPEG EOI.
pub(crate) fn validate_jpeg(bytes: &[u8]) -> Result<(), CaptureError> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Err(CaptureError::InvalidJpeg(
            "missing JPEG SOI marker".to_owned(),
        ));
    }
    let mut end = bytes.len();
    while end > 2 && matches!(bytes[end - 1], b'\n' | b'\r' | b' ' | b'\t' | 0) {
        end -= 1;
    }
    if end < 4 || bytes[end - 2] != 0xFF || bytes[end - 1] != 0xD9 {
        return Err(CaptureError::InvalidJpeg(
            "missing JPEG EOI marker".to_owned(),
        ));
    }
    Ok(())
}

/// Percent-encodes a username or password for URL userinfo (RFC 3986 unreserved kept).
pub(crate) fn percent_encode_userinfo(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if unreserved {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push_str(&format!("{byte:02X}"));
        }
    }
    encoded
}

/// Returns the source URL with configured credentials embedded safely.
///
/// If the URL already contains a userinfo component, it is left untouched.
pub(crate) fn build_source_url(config: &CameraConfig) -> String {
    let url = config.source_url.as_str();
    if config.source_username.is_empty() && config.source_password.is_empty() {
        return url.to_owned();
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.contains('@') {
        return url.to_owned();
    }
    let user = percent_encode_userinfo(&config.source_username);
    let password = percent_encode_userinfo(&config.source_password);
    let userinfo = if password.is_empty() {
        user
    } else if user.is_empty() {
        format!(":{password}")
    } else {
        format!("{user}:{password}")
    };
    format!("{scheme}://{userinfo}@{rest}")
}

/// Splits `source_extra` into ffmpeg input arguments (whitespace separated).
pub(crate) fn tokenize_source_extra(extra: &str) -> Vec<String> {
    extra
        .split_whitespace()
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Formats one JPEG frame as a `--frame` multipart chunk for the hub stream.
pub(crate) fn format_mjpeg_part(jpeg: &[u8]) -> Bytes {
    let header = format!(
        "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
        jpeg.len()
    );
    let mut part = Vec::with_capacity(header.len() + jpeg.len() + 2);
    part.extend_from_slice(header.as_bytes());
    part.extend_from_slice(jpeg);
    part.extend_from_slice(b"\r\n");
    Bytes::from(part)
}

/// Incrementally extracts complete JPEG frames from a multipart or raw MJPEG byte stream.
#[derive(Debug)]
pub(crate) struct JpegFrameExtractor {
    buffer: Vec<u8>,
    max_frame_bytes: usize,
}

impl JpegFrameExtractor {
    /// Creates an extractor bounded to `max_frame_bytes` per frame.
    pub(crate) fn new(max_frame_bytes: usize) -> Self {
        Self {
            buffer: Vec::new(),
            max_frame_bytes,
        }
    }

    /// Feeds one chunk and returns all complete JPEG frames found.
    #[cfg(test)]
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        self.push_into(chunk, &mut frames);
        frames
    }

    /// Feeds one chunk and appends complete JPEG frames to `out`.
    pub(crate) fn push_into(&mut self, chunk: &[u8], out: &mut Vec<Vec<u8>>) {
        if chunk.is_empty() {
            return;
        }
        let cap = self.max_frame_bytes.saturating_add(MAX_HEADER_BYTES);
        let slice = if chunk.len() > cap {
            &chunk[..cap]
        } else {
            chunk
        };
        self.buffer.extend_from_slice(slice);
        self.extract(out);
    }

    fn extract(&mut self, out: &mut Vec<Vec<u8>>) {
        loop {
            let leading = self
                .buffer
                .iter()
                .take_while(|byte| byte.is_ascii_whitespace())
                .count();
            if leading > 0 {
                self.buffer.drain(..leading);
            }
            if self.buffer.is_empty() {
                return;
            }
            if self.buffer.starts_with(b"--") {
                match parse_multipart_part(&self.buffer, self.max_frame_bytes) {
                    MultipartStep::Complete { frame, consumed } => {
                        self.buffer.drain(..consumed);
                        if validate_jpeg(&frame).is_ok() {
                            out.push(frame);
                        }
                    }
                    MultipartStep::NeedMore => {
                        if self.buffer.len() > self.max_frame_bytes.saturating_add(MAX_HEADER_BYTES)
                        {
                            self.buffer.clear();
                        }
                        return;
                    }
                    MultipartStep::Invalid => {
                        self.buffer.clear();
                        return;
                    }
                }
            } else if self.buffer.starts_with(&[0xFF, 0xD8]) {
                let Some(end) = find_jpeg_end(&self.buffer) else {
                    if self.buffer.len() > self.max_frame_bytes {
                        self.buffer.clear();
                    }
                    return;
                };
                let frame: Vec<u8> = self.buffer.drain(..end).collect();
                if frame.len() <= self.max_frame_bytes && validate_jpeg(&frame).is_ok() {
                    out.push(frame);
                }
            } else {
                self.resync();
                if self.buffer.is_empty() {
                    return;
                }
            }
        }
    }

    fn resync(&mut self) {
        let marker = self
            .buffer
            .windows(2)
            .position(|pair| pair == [0xFF, 0xD8] || pair == *b"--");
        if let Some(position) = marker {
            if position > 0 {
                self.buffer.drain(..position);
            }
            return;
        }
        let keep = usize::from(self.buffer.last() == Some(&0xFF));
        let drain_len = self.buffer.len().saturating_sub(keep);
        self.buffer.drain(..drain_len);
    }
}

enum MultipartStep {
    Complete { frame: Vec<u8>, consumed: usize },
    NeedMore,
    Invalid,
}

fn parse_multipart_part(buffer: &[u8], max_frame_bytes: usize) -> MultipartStep {
    let Some((header_end, delimiter_len)) = find_header_end(buffer) else {
        return if buffer.len() > MAX_HEADER_BYTES {
            MultipartStep::Invalid
        } else {
            MultipartStep::NeedMore
        };
    };
    let headers = String::from_utf8_lossy(&buffer[..header_end]);
    let content_length = parse_content_length(&headers);
    let body_start = header_end + delimiter_len;
    if let Some(length) = content_length {
        return complete_fixed_part(buffer, body_start, length, max_frame_bytes);
    }
    if let Some(boundary_offset) = find_boundary(&buffer[body_start..]) {
        let boundary_pos = body_start + boundary_offset;
        let frame = buffer[body_start..boundary_pos].to_vec();
        return MultipartStep::Complete {
            frame,
            consumed: boundary_pos,
        };
    }
    if buffer.len() > max_frame_bytes.saturating_add(MAX_HEADER_BYTES) {
        MultipartStep::Invalid
    } else {
        MultipartStep::NeedMore
    }
}

fn complete_fixed_part(
    buffer: &[u8],
    body_start: usize,
    length: usize,
    max_frame_bytes: usize,
) -> MultipartStep {
    if length == 0 || length > max_frame_bytes {
        return MultipartStep::Invalid;
    }
    let Some(body_end) = body_start.checked_add(length) else {
        return MultipartStep::Invalid;
    };
    if buffer.len() < body_end {
        return MultipartStep::NeedMore;
    }
    let frame = buffer[body_start..body_end].to_vec();
    let mut consumed = body_end;
    if buffer[consumed..].starts_with(b"\r\n") {
        consumed += 2;
    } else if buffer[consumed..].starts_with(b"\n") {
        consumed += 1;
    }
    MultipartStep::Complete { frame, consumed }
}

fn find_header_end(buffer: &[u8]) -> Option<(usize, usize)> {
    if let Some(pos) = find_subslice(buffer, b"\r\n\r\n") {
        return Some((pos, 4));
    }
    find_subslice(buffer, b"\n\n").map(|pos| (pos, 2))
}

fn parse_content_length(headers: &str) -> Option<usize> {
    headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if !name.trim().eq_ignore_ascii_case("content-length") {
            return None;
        }
        value.trim().parse::<usize>().ok()
    })
}

fn find_boundary(buffer: &[u8]) -> Option<usize> {
    if let Some(pos) = find_subslice(buffer, b"\r\n--") {
        return Some(pos);
    }
    find_subslice(buffer, b"\n--")
}

fn find_jpeg_end(buffer: &[u8]) -> Option<usize> {
    let mut index = 2;
    while index + 1 < buffer.len() {
        if buffer[index] == 0xFF && buffer[index + 1] == 0xD9 {
            return Some(index + 2);
        }
        index += 1;
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Redacts configured network credentials from diagnostic text.
#[derive(Debug, Clone, Default)]
pub(crate) struct Redactor {
    username: String,
    password: String,
}

impl Redactor {
    /// Captures the secret fields of `config`.
    pub(crate) fn from_config(config: &CameraConfig) -> Self {
        Self {
            username: config.source_username.clone(),
            password: config.source_password.clone(),
        }
    }

    /// Removes credentials and bounds the message length.
    pub(crate) fn clean(&self, message: &str, limit: usize) -> String {
        let mut cleaned = message.to_owned();
        if !self.password.is_empty() {
            cleaned = cleaned.replace(&self.password, "***");
        }
        if !self.username.is_empty() {
            cleaned = cleaned.replace(&self.username, "***");
        }
        cleaned.trim().chars().take(limit).collect()
    }
}

/// Parses an IANA timezone name, falling back to UTC for unknown names.
pub(crate) fn resolve_timezone(name: &str) -> Tz {
    name.parse::<Tz>().unwrap_or(Tz::UTC)
}

/// Renders the supported strftime subset (`%Y %m %d %H %M %S`, `%%`) in local time.
pub(crate) fn render_overlay_template(template: &str, now: &chrono::DateTime<Tz>) -> String {
    let mut rendered = String::with_capacity(template.len() + 8);
    let mut chars = template.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            rendered.push(ch);
            continue;
        }
        match chars.next() {
            Some('Y') => rendered.push_str(&format!("{:04}", now.year())),
            Some('m') => rendered.push_str(&format!("{:02}", now.month())),
            Some('d') => rendered.push_str(&format!("{:02}", now.day())),
            Some('H') => rendered.push_str(&format!("{:02}", now.hour())),
            Some('M') => rendered.push_str(&format!("{:02}", now.minute())),
            Some('S') => rendered.push_str(&format!("{:02}", now.second())),
            Some('%') => rendered.push('%'),
            Some(other) => {
                rendered.push('%');
                rendered.push(other);
            }
            None => rendered.push('%'),
        }
    }
    rendered
}

/// Escapes a path/value for use as a single-quoted ffmpeg filtergraph option.
pub(crate) fn escape_filter_value(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('\'');
    for ch in value.chars() {
        if matches!(ch, '\\' | '\'' | ':' | ',' | ';' | '[' | ']') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped.push('\'');
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME_A: &[u8] = &[0xFF, 0xD8, 0x11, 0x22, 0xFF, 0xD9];
    const FRAME_B: &[u8] = &[0xFF, 0xD8, 0x33, 0xFF, 0xD9];

    #[test]
    fn validates_jpeg_soi_and_eoi() {
        assert!(validate_jpeg(FRAME_A).is_ok());
        assert!(validate_jpeg(&[0xFF, 0xD8, 0x00, 0x00]).is_err());
        assert!(validate_jpeg(&[0x00, 0xD8, 0xFF, 0xD9]).is_err());
        assert!(validate_jpeg(b"not a jpeg").is_err());
    }

    #[test]
    fn percent_encodes_userinfo_reserved_characters() {
        assert_eq!(percent_encode_userinfo("us er"), "us%20er");
        assert_eq!(percent_encode_userinfo("p@ss:w/rd"), "p%40ss%3Aw%2Frd");
        assert_eq!(percent_encode_userinfo("A-z_0.~"), "A-z_0.~");
    }

    #[test]
    fn builds_source_url_with_userinfo_and_preserves_existing() {
        let mut config = CameraConfig {
            source_url: "rtsp://cam.local/live".to_owned(),
            source_username: "admin".to_owned(),
            source_password: "p@ss".to_owned(),
            ..CameraConfig::default()
        };
        assert_eq!(
            build_source_url(&config),
            "rtsp://admin:p%40ss@cam.local/live"
        );
        config.source_password.clear();
        assert_eq!(build_source_url(&config), "rtsp://admin@cam.local/live");
        config.source_username.clear();
        config.source_password = "secret".to_owned();
        assert_eq!(build_source_url(&config), "rtsp://:secret@cam.local/live");
        config.source_url = "http://existing:creds@host/path?x=1".to_owned();
        assert_eq!(
            build_source_url(&config),
            "http://existing:creds@host/path?x=1"
        );
        config.source_username.clear();
        config.source_password.clear();
        config.source_url = "http://host/path".to_owned();
        assert_eq!(build_source_url(&config), "http://host/path");
    }

    #[test]
    fn tokenizes_source_extra() {
        assert_eq!(
            tokenize_source_extra(" -rtsp_transport tcp  -timeout 5 "),
            vec!["-rtsp_transport", "tcp", "-timeout", "5"]
        );
        assert!(tokenize_source_extra("   ").is_empty());
    }

    #[test]
    fn formats_mjpeg_part_with_frame_boundary() {
        let part = format_mjpeg_part(FRAME_A);
        let text = String::from_utf8_lossy(&part);
        assert!(text.starts_with("--frame\r\nContent-Type: image/jpeg\r\n"));
        assert!(text.contains(&format!("Content-Length: {}", FRAME_A.len())));
        assert!(text.ends_with("\r\n"));
        let marker = b"\r\n\r\n";
        let body_start = part
            .windows(marker.len())
            .position(|window| window == marker)
            .unwrap()
            + marker.len();
        assert_eq!(&part[body_start..body_start + FRAME_A.len()], FRAME_A);
    }

    #[test]
    fn extracts_frames_from_multipart_with_content_length_across_chunks() {
        let mut stream = Vec::new();
        stream.extend_from_slice(b"--ffmpeg\r\nContent-type: image/jpeg\r\nContent-length: ");
        stream.extend_from_slice(FRAME_A.len().to_string().as_bytes());
        stream.extend_from_slice(b"\r\n\r\n");
        stream.extend_from_slice(FRAME_A);
        stream.extend_from_slice(b"\r\n--ffmpeg\r\nContent-Type: image/jpeg\r\nContent-Length: ");
        stream.extend_from_slice(FRAME_B.len().to_string().as_bytes());
        stream.extend_from_slice(b"\r\n\r\n");
        stream.extend_from_slice(FRAME_B);
        stream.extend_from_slice(b"\r\n");

        let mut extractor = JpegFrameExtractor::new(1024);
        let mut frames = Vec::new();
        for chunk in stream.chunks(7) {
            frames.extend(extractor.push(chunk));
        }
        assert_eq!(frames, vec![FRAME_A.to_vec(), FRAME_B.to_vec()]);
    }

    #[test]
    fn extracts_frames_from_multipart_without_content_length() {
        let mut stream = Vec::new();
        stream.extend_from_slice(b"--boundary\r\nContent-Type: image/jpeg\r\n\r\n");
        stream.extend_from_slice(FRAME_A);
        stream.extend_from_slice(b"\r\n--boundary\r\nContent-Type: image/jpeg\r\n\r\n");
        stream.extend_from_slice(FRAME_B);
        stream.extend_from_slice(b"\r\n--boundary--\r\n");
        let mut extractor = JpegFrameExtractor::new(1024);
        assert_eq!(
            extractor.push(&stream),
            vec![FRAME_A.to_vec(), FRAME_B.to_vec()]
        );
    }

    #[test]
    fn extracts_frames_from_raw_jpeg_concatenation() {
        let mut raw = Vec::new();
        raw.extend_from_slice(FRAME_A);
        raw.extend_from_slice(FRAME_B);
        let mut extractor = JpegFrameExtractor::new(1024);
        assert_eq!(
            extractor.push(&raw),
            vec![FRAME_A.to_vec(), FRAME_B.to_vec()]
        );
    }

    #[test]
    fn resyncs_after_garbage_and_respects_frame_cap() {
        let mut extractor = JpegFrameExtractor::new(4);
        let mut data = b"garbage".to_vec();
        data.extend_from_slice(FRAME_A);
        assert!(
            extractor.push(&data).is_empty(),
            "frame larger than cap is dropped"
        );
        let small = [0xFF, 0xD8, 0xFF, 0xD9];
        extractor = JpegFrameExtractor::new(4);
        let mut data = b"noise".to_vec();
        data.extend_from_slice(&small);
        assert_eq!(extractor.push(&data), vec![small.to_vec()]);
    }

    #[test]
    fn renders_overlay_subset_and_leaves_unknown_codes() {
        let tz = resolve_timezone("Europe/Berlin");
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-30T23:04:05Z")
            .unwrap()
            .with_timezone(&tz);
        assert_eq!(
            render_overlay_template("%Y-%m-%d %H:%M:%S %% %q", &now),
            "2026-12-31 00:04:05 % %q"
        );
        assert_eq!(render_overlay_template("", &now), "");
    }

    #[test]
    fn escapes_ffmpeg_filter_values() {
        assert_eq!(escape_filter_value("/tmp/a b.txt"), "'/tmp/a b.txt'");
        assert_eq!(
            escape_filter_value("/tmp/a:b'c.txt"),
            "'/tmp/a\\:b\\'c.txt'"
        );
    }
}
