//! Small shared helpers: locks, time, tokens, permissions and atomic writes.

use std::collections::hash_map::DefaultHasher;
use std::fs::{self, File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use crate::error::MediaError;

/// URL query value encoding for media paths: unreserved RFC 3986 characters stay literal.
const QUERY_VALUE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Locks a mutex, mapping poisoning to [`MediaError::LockPoisoned`].
pub(crate) fn lock_mutex<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>, MediaError> {
    mutex.lock().map_err(|_| MediaError::LockPoisoned)
}

/// Takes a read lock, mapping poisoning to [`MediaError::LockPoisoned`].
pub(crate) fn read_lock<T>(lock: &RwLock<T>) -> Result<RwLockReadGuard<'_, T>, MediaError> {
    lock.read().map_err(|_| MediaError::LockPoisoned)
}

/// Takes a write lock, mapping poisoning to [`MediaError::LockPoisoned`].
pub(crate) fn write_lock<T>(lock: &RwLock<T>) -> Result<RwLockWriteGuard<'_, T>, MediaError> {
    lock.write().map_err(|_| MediaError::LockPoisoned)
}

/// Current Unix epoch timestamp in seconds (0 before the epoch).
pub(crate) fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Converts a [`SystemTime`] to Unix epoch seconds (0 before the epoch).
pub(crate) fn system_time_epoch_secs(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Returns the Unix epoch seconds of a file metadata timestamp.
pub(crate) fn metadata_epoch_secs(time: SystemTime) -> u64 {
    system_time_epoch_secs(time)
}

/// Formats an epoch timestamp as `YYYY-MM-DD` in the hub timezone.
pub(crate) fn date_in_timezone(timezone: Tz, epoch_secs: u64) -> String {
    let epoch = i64::try_from(epoch_secs).unwrap_or(i64::MAX);
    let datetime = DateTime::<Utc>::from_timestamp(epoch, 0).unwrap_or_default();
    datetime
        .with_timezone(&timezone)
        .format("%Y-%m-%d")
        .to_string()
}

/// Strictly parses a `YYYY-MM-DD` calendar date.
pub(crate) fn parse_date(value: &str) -> Result<NaiveDate, MediaError> {
    let bytes = value.as_bytes();
    let shape_ok = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit());
    if !shape_ok {
        return Err(MediaError::invalid(format!(
            "date must have the form YYYY-MM-DD (got '{value}')"
        )));
    }
    NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map_err(|_| MediaError::invalid(format!("invalid calendar date '{value}'")))
}

/// Parses an IANA timezone name.
pub(crate) fn parse_timezone(name: &str) -> Result<Tz, MediaError> {
    name.parse::<Tz>()
        .map_err(|_| MediaError::InvalidTimezone(name.to_owned()))
}

/// Expands a leading `~` using `$HOME`; other paths are returned unchanged.
pub(crate) fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~" {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home);
        }
    } else if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(raw)
}

/// Percent-encodes a media path for use in a query string value.
pub(crate) fn encode_query_value(value: &str) -> String {
    utf8_percent_encode(value, QUERY_VALUE_SET).to_string()
}

/// Returns a random URL-safe hex token of `byte_count` random bytes.
pub(crate) fn random_token_hex(byte_count: usize) -> String {
    let mut bytes = vec![0_u8; byte_count.max(8)];
    if let Ok(mut file) = File::open("/dev/urandom")
        && file.read_exact(&mut bytes).is_ok()
    {
        return to_hex(&bytes);
    }
    let mut hasher = DefaultHasher::new();
    SystemTime::now().hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    TEMP_COUNTER
        .fetch_add(1, Ordering::Relaxed)
        .hash(&mut hasher);
    let seed = hasher.finish();
    let mut output = String::new();
    while output.len() < bytes.len() * 2 {
        seed.hash(&mut hasher);
        output.push_str(&format!("{:016x}", hasher.finish()));
    }
    output.truncate(bytes.len() * 2);
    output
}

fn to_hex(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(output, "{byte:02x}");
    }
    output
}

/// Returns true for temporary/incomplete files that must never be served or listed.
pub(crate) fn is_temp_name(name: &str) -> bool {
    name.starts_with(".tmp-") || name.ends_with(".part") || name.ends_with(".partial")
}

/// Builds a unique temporary sibling path next to `final_path`, keeping its extension.
pub(crate) fn temp_sibling(final_path: &Path) -> PathBuf {
    let parent = final_path.parent().unwrap_or_else(|| Path::new("."));
    let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let extension = final_path.extension().and_then(|ext| ext.to_str());
    let name = match extension {
        Some(ext) if !ext.is_empty() => {
            format!(".tmp-{}-{sequence}.{ext}", std::process::id())
        }
        _ => format!(".tmp-{}-{sequence}", std::process::id()),
    };
    parent.join(name)
}

/// Creates a directory tree with restrictive permissions on Unix.
pub(crate) fn ensure_dir(path: &Path) -> Result<(), MediaError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o750);
        builder.create(path)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(path)?;
        Ok(())
    }
}

/// Applies the canonical media file permission mode (`0640` on Unix).
pub(crate) fn set_file_permissions(path: &Path) -> Result<(), MediaError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o640))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Writes `bytes` to a temporary sibling, fsyncs and atomically renames it into place.
pub(crate) fn write_atomic(final_path: &Path, bytes: &[u8]) -> Result<(), MediaError> {
    let temp_path = temp_sibling(final_path);
    let result = write_temp_and_rename(final_path, &temp_path, bytes);
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

fn write_temp_and_rename(
    final_path: &Path,
    temp_path: &Path,
    bytes: &[u8],
) -> Result<(), MediaError> {
    let mut file = open_new_file(temp_path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    finalize_temp(temp_path, final_path)
}

fn open_new_file(path: &Path) -> Result<File, MediaError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o640);
    }
    Ok(options.open(path)?)
}

/// Applies file permissions and atomically renames a finished temporary file.
pub(crate) fn finalize_temp(temp_path: &Path, final_path: &Path) -> Result<(), MediaError> {
    set_file_permissions(temp_path)?;
    fs::rename(temp_path, final_path)?;
    Ok(())
}

/// Removes empty parent directories from `start` up to (excluding) `root`.
pub(crate) fn remove_empty_ancestors(root: &Path, start: &Path) -> Result<u64, MediaError> {
    let mut removed = 0_u64;
    let mut current = start.to_path_buf();
    while current != *root && current.starts_with(root) {
        let mut entries = match fs::read_dir(&current) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(error.into()),
        };
        if entries.next().is_some() {
            break;
        }
        drop(entries);
        match fs::remove_dir(&current) {
            Ok(()) => removed = removed.saturating_add(1),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        match current.parent() {
            Some(parent) => current = parent.to_path_buf(),
            None => break,
        }
    }
    Ok(removed)
}

/// Removes all empty directories under `base` bottom-up (symlinks are skipped).
pub(crate) fn remove_empty_dirs_under(root: &Path, base: &Path) -> Result<u64, MediaError> {
    let mut directories = Vec::new();
    let mut stack = vec![base.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        directories.push(dir);
        for entry in entries {
            let entry = entry?;
            let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if metadata.is_dir() && !metadata.file_type().is_symlink() {
                stack.push(entry.path());
            }
        }
    }
    directories.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
    let mut removed = 0_u64;
    for dir in directories {
        if dir == *root || !dir.starts_with(root) {
            continue;
        }
        let Ok(mut entries) = fs::read_dir(&dir) else {
            continue;
        };
        if entries.next().is_some() {
            continue;
        }
        drop(entries);
        if fs::remove_dir(&dir).is_ok() {
            removed = removed.saturating_add(1);
        }
    }
    Ok(removed)
}

/// Maximum allowed wall-clock timeout for zip and timelapse jobs.
pub(crate) const MAX_JOB_TIMEOUT: Duration = Duration::from_secs(3600);
const MIN_JOB_TIMEOUT: Duration = Duration::from_secs(1);

/// Validates zip/timelapse job timeouts against the documented 1..=3600 s range.
pub(crate) fn validate_job_timeout(timeout: Duration) -> Result<(), MediaError> {
    if timeout < MIN_JOB_TIMEOUT || timeout > MAX_JOB_TIMEOUT {
        return Err(MediaError::invalid(
            "timeout must be between 1 and 3600 seconds",
        ));
    }
    Ok(())
}
