//! Allowlisted log listing and bounded tail reading for `GET /api/v1/logs*`.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, SecondsFormat, Utc};
use hub_core::LogInfo;
use thiserror::Error;

/// Maximum number of lines returned by [`LogService::read_log`].
pub const MAX_LOG_LINES: usize = 2000;
/// Maximum bytes kept per returned log line (UTF-8 boundary safe).
pub const MAX_LOG_LINE_BYTES: usize = 4096;

const MAX_TAIL_READ_BYTES: u64 = 4 * 1024 * 1024;
const MAX_LOG_NAME_LEN: usize = 128;

/// Errors returned by [`LogService`]; hub-api maps these to `400`/`404`/`500`.
#[derive(Debug, Error)]
pub enum LogError {
    /// Log name does not match the allowlisted single-segment `*.log` shape.
    #[error("invalid log name: {0}")]
    InvalidName(String),
    /// Log file is not present (or is not a regular file).
    #[error("log file not found: {0}")]
    NotFound(String),
    /// Filesystem error while listing or reading logs.
    #[error("log io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Returns whether `name` is a safe single-segment log file name matching
/// `[A-Za-z0-9._-]+\.log`.
pub fn validate_log_name(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_LOG_NAME_LEN {
        return false;
    }
    let Some(prefix) = name.strip_suffix(".log") else {
        return false;
    };
    if prefix.is_empty() {
        return false;
    }
    prefix
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// Lists and tails log files under `<data_dir>/logs`.
#[derive(Debug, Clone)]
pub struct LogService {
    log_dir: PathBuf,
}

impl LogService {
    /// Creates a service rooted at `log_dir`.
    pub fn new(log_dir: impl Into<PathBuf>) -> Self {
        Self {
            log_dir: log_dir.into(),
        }
    }

    /// Creates a service rooted at `<data_dir>/logs`.
    pub fn from_data_dir(data_dir: impl AsRef<Path>) -> Self {
        Self::new(data_dir.as_ref().join("logs"))
    }

    /// Returns the log directory path.
    pub fn log_dir(&self) -> &Path {
        &self.log_dir
    }

    /// Lists regular `*.log` files sorted by name. A missing log directory
    /// yields an empty list.
    pub fn list_logs(&self) -> Result<Vec<LogInfo>, LogError> {
        let entries = match std::fs::read_dir(&self.log_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(LogError::Io(error)),
        };
        let mut logs = Vec::new();
        for entry in entries {
            let entry = entry?;
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if !validate_log_name(name) {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            // `file_type` does not follow symlinks, so symlinked logs are skipped.
            if !file_type.is_file() {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            logs.push(LogInfo {
                name: name.to_owned(),
                size_bytes: metadata.len(),
                modified_at: format_modified_at(metadata.modified().ok()),
            });
        }
        logs.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(logs)
    }

    /// Returns the last `lines` lines (clamped to `1..=2000`) of an allowlisted
    /// log file, with each line capped at [`MAX_LOG_LINE_BYTES`] bytes.
    ///
    /// Only the final 4 MiB of a large log file is read; a line cut by the
    /// read window is discarded.
    pub fn read_log(&self, name: &str, lines: usize) -> Result<String, LogError> {
        if !validate_log_name(name) {
            return Err(LogError::InvalidName(name.to_owned()));
        }
        let path = self.log_dir.join(name);
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(LogError::NotFound(name.to_owned()));
            }
            Err(error) => return Err(LogError::Io(error)),
        };
        if !metadata.file_type().is_file() {
            return Err(LogError::NotFound(name.to_owned()));
        }
        let mut file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(LogError::NotFound(name.to_owned()));
            }
            Err(error) => return Err(LogError::Io(error)),
        };
        let file_len = metadata.len();
        let window = file_len.min(MAX_TAIL_READ_BYTES);
        let start = file_len.saturating_sub(window);
        if start > 0 {
            file.seek(SeekFrom::Start(start))?;
        }
        let mut buffer = Vec::with_capacity(window.min(64 * 1024) as usize);
        file.take(window).read_to_end(&mut buffer)?;
        let data: &[u8] = if start > 0 {
            match buffer.iter().position(|byte| *byte == b'\n') {
                Some(position) => &buffer[position + 1..],
                None => &[],
            }
        } else {
            &buffer
        };
        let text = String::from_utf8_lossy(data);
        Ok(tail_lines(&text, lines))
    }
}

fn format_modified_at(modified: Option<SystemTime>) -> String {
    let timestamp = modified.unwrap_or(SystemTime::UNIX_EPOCH);
    DateTime::<Utc>::from(timestamp).to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn truncate_line(line: &str, max_bytes: usize) -> &str {
    if line.len() <= max_bytes {
        return line;
    }
    let mut end = max_bytes;
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    &line[..end]
}

fn tail_lines(text: &str, lines: usize) -> String {
    let max_lines = lines.clamp(1, MAX_LOG_LINES);
    let mut ring: VecDeque<&str> = VecDeque::with_capacity(max_lines.min(256));
    for line in text.lines() {
        if ring.len() == max_lines {
            ring.pop_front();
        }
        ring.push_back(line);
    }
    let mut output = String::new();
    for (index, line) in ring.iter().enumerate() {
        if index > 0 {
            output.push('\n');
        }
        output.push_str(truncate_line(line, MAX_LOG_LINE_BYTES));
    }
    if !ring.is_empty() {
        output.push('\n');
    }
    output
}
