//! Setup-token file handling (mode 0600, atomic rename).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::crypto::random_token_hex;
use crate::error::AuthError;

const TOKEN_FILE_MODE: u32 = 0o600;
const MAX_TOKEN_FILE_BYTES: u64 = 4096;
const TEMP_SUFFIX_CHARS: usize = 16;

/// Ensures the token file exists with a non-empty token; reuses an existing one.
pub(crate) fn ensure_setup_token(path: &Path) -> Result<(), AuthError> {
    if read_setup_token(path)?.is_some() {
        fs::set_permissions(path, fs::Permissions::from_mode(TOKEN_FILE_MODE))?;
        return Ok(());
    }
    let token = random_token_hex()?;
    write_setup_token(path, &token)
}

/// Reads the setup token, returning `None` when the file is missing or blank.
pub(crate) fn read_setup_token(path: &Path) -> Result<Option<String>, AuthError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() || metadata.len() > MAX_TOKEN_FILE_BYTES {
        return Err(AuthError::SetupTokenUnavailable);
    }
    let contents = match fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let trimmed = contents.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_owned()))
    }
}

/// Atomically writes `token` to `path` with mode 0600.
pub(crate) fn write_setup_token(path: &Path, token: &str) -> Result<(), AuthError> {
    let Some(parent) = path.parent() else {
        return Err(AuthError::Forbidden("setup token path has no parent"));
    };
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent)?;
    }
    let temp_path = temp_sibling(path)?;
    if let Err(error) = write_private_file(&temp_path, token) {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(error.into());
    }
    fs::set_permissions(path, fs::Permissions::from_mode(TOKEN_FILE_MODE))?;
    Ok(())
}

/// Removes the setup-token file; returns `true` when it existed.
pub(crate) fn remove_setup_token(path: &Path) -> Result<bool, AuthError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn write_private_file(path: &Path, token: &str) -> Result<(), AuthError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(TOKEN_FILE_MODE)
        .open(path)?;
    file.write_all(token.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    fs::set_permissions(path, fs::Permissions::from_mode(TOKEN_FILE_MODE))?;
    Ok(())
}

fn temp_sibling(path: &Path) -> Result<PathBuf, AuthError> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("setup-token");
    let random = random_token_hex()?;
    let suffix = random.get(..TEMP_SUFFIX_CHARS).unwrap_or(&random);
    Ok(path.with_file_name(format!(".{file_name}.tmp-{suffix}")))
}
