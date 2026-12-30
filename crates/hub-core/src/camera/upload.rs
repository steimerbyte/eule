//! Upload target settings (FTP, FTPS and WebDAV).

use serde::{Deserialize, Serialize};

use crate::{CoreError, validate};

/// Supported upload service. SFTP is intentionally deferred/excluded in v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadService {
    /// Plain FTP.
    Ftp,
    /// FTP over explicit TLS.
    Ftps,
    /// WebDAV over HTTP(S).
    Webdav,
}

/// Upload settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UploadSettings {
    /// Whether uploading is enabled.
    pub enabled: bool,
    /// Upload service.
    pub service: UploadService,
    /// FTP/FTPS host (used by `ftp` and `ftps`).
    pub host: String,
    /// FTP/FTPS port (1..=65535).
    pub port: u32,
    /// WebDAV base URL (used by `webdav`).
    pub url: String,
    /// Remote directory path (absolute).
    pub path: String,
    /// Upload username.
    pub username: String,
    /// Upload password (never returned by the API).
    pub password: String,
    /// Verify TLS certificates.
    pub verify_tls: bool,
    /// Delete the local file after a successful upload.
    pub delete_local: bool,
}

impl Default for UploadSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            service: UploadService::Ftp,
            host: String::new(),
            port: 21,
            url: String::new(),
            path: "/".to_owned(),
            username: String::new(),
            password: String::new(),
            verify_tls: true,
            delete_local: false,
        }
    }
}

impl UploadSettings {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        validate::validate_u32_range("upload.port", self.port, 1, 65535)?;
        validate::validate_optional_text("upload.host", &self.host, 255)?;
        if !self.host.is_empty() {
            validate::validate_host("upload.host", &self.host)?;
        }
        validate::validate_optional_text("upload.url", &self.url, 2048)?;
        if !self.url.is_empty() {
            validate::validate_http_url("upload.url", &self.url)?;
        }
        validate::validate_upload_path("upload.path", &self.path)?;
        validate::validate_optional_text("upload.username", &self.username, 128)?;
        validate::validate_optional_text("upload.password", &self.password, 512)?;
        if !self.enabled {
            return Ok(());
        }
        match self.service {
            UploadService::Ftp | UploadService::Ftps => {
                if self.host.is_empty() {
                    return Err(CoreError::validation(
                        "upload.host",
                        "required when FTP/FTPS upload is enabled",
                    ));
                }
            }
            UploadService::Webdav => {
                if self.url.is_empty() {
                    return Err(CoreError::validation(
                        "upload.url",
                        "required when WebDAV upload is enabled",
                    ));
                }
            }
        }
        Ok(())
    }
}
