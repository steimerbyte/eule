//! Upload service for FTP, FTPS (explicit TLS) and WebDAV.
//!
//! FTP/FTPS uploads are executed through the `curl` binary using argv-only
//! invocation (no shell). Credentials are passed via a private (0600)
//! temporary `--netrc-file` that is removed when the function returns; the
//! `--user` argument is never used and credentials are never written to logs.
//! Plain `ftp` is intentionally allowed only when the admin explicitly selects
//! `upload.service = "ftp"`; it transmits files and credentials unencrypted
//! and logs a warning. Use `ftps` or `webdav` with TLS whenever possible.
//!
//! WebDAV uploads use `reqwest` PUT with streaming file bodies, optional basic
//! auth and `verify_tls` support. When `delete_local` is enabled, the local
//! file passed to [`UploadService::upload_and_maybe_delete`] is deleted only
//! after a successful upload; callers must pass the intended media file.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use hub_core::{CameraConfig, UploadService as UploadKind, UploadSettings};
use serde::{Deserialize, Serialize};

use crate::encoding::percent_encode_component;
use crate::http::{build_http_client, describe_reqwest_error, read_capped_response};
use crate::process::{ProcessError, run_argv};
use crate::redact::{sanitize_secrets, truncate_chars};

const CURL_MAX_TIME_SECS: u64 = 60;
const CURL_CONNECT_TIMEOUT_SECS: u64 = 15;
const CURL_OUTPUT_BYTES: usize = 16 * 1024;
const WEBDAV_TIMEOUT: Duration = Duration::from_secs(60);
const WEBDAV_MAX_RESPONSE_BYTES: usize = 4 * 1024;
const MAX_ERROR_CHARS: usize = 300;

/// Outcome of an upload attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadResult {
    /// Whether the upload succeeded.
    pub ok: bool,
    /// Safe human-readable message (never contains credentials).
    pub message: String,
    /// Whether the local file was deleted after a successful upload.
    pub deleted_local: bool,
}

impl UploadResult {
    fn failure(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: message.into(),
            deleted_local: false,
        }
    }
}

/// Stateless upload service.
#[derive(Debug, Clone, Copy, Default)]
pub struct UploadService;

impl UploadService {
    /// Creates an upload service.
    pub fn new() -> Self {
        Self
    }

    /// Uploads `local_path` according to `camera.upload`, deleting the local
    /// file afterwards when `delete_local` is enabled and the upload succeeded.
    ///
    /// Returns `ok = false` without touching the file when upload is disabled.
    pub async fn upload_and_maybe_delete(
        &self,
        local_path: &Path,
        camera: &CameraConfig,
    ) -> UploadResult {
        let settings = &camera.upload;
        if !settings.enabled {
            return UploadResult::failure("upload is disabled");
        }
        match perform_upload(settings, local_path).await {
            Ok(()) => {
                if settings.service == UploadKind::Ftp {
                    tracing::warn!(
                        camera_id = camera.id,
                        "plain FTP upload uses an unencrypted connection"
                    );
                }
                let mut deleted_local = false;
                let mut message = "upload succeeded".to_owned();
                if settings.delete_local {
                    match tokio::fs::remove_file(local_path).await {
                        Ok(()) => deleted_local = true,
                        Err(_) => {
                            message =
                                "upload succeeded but local file could not be deleted".to_owned();
                        }
                    }
                }
                UploadResult {
                    ok: true,
                    message,
                    deleted_local,
                }
            }
            Err(error) => UploadResult::failure(sanitize_upload_error(settings, &error)),
        }
    }

    /// Uploads a small temporary text file to verify connectivity and
    /// credentials. The temporary file is always removed afterwards.
    pub async fn test_upload(&self, settings: &UploadSettings) -> UploadResult {
        let Ok(mut temp) = tempfile::Builder::new()
            .prefix("camera-hub-upload-test-")
            .suffix(".txt")
            .tempfile()
        else {
            return UploadResult::failure("failed to create temporary test file");
        };
        if temp.write_all(b"Eule upload test\n").is_err() || temp.flush().is_err() {
            return UploadResult::failure("failed to write temporary test file");
        }
        let mut test_settings = settings.clone();
        test_settings.delete_local = false;
        let path = temp.path().to_owned();
        match perform_upload(&test_settings, &path).await {
            Ok(()) => UploadResult {
                ok: true,
                message: "upload succeeded".to_owned(),
                deleted_local: false,
            },
            Err(error) => UploadResult::failure(sanitize_upload_error(settings, &error)),
        }
    }
}

fn sanitize_upload_error(settings: &UploadSettings, error: &str) -> String {
    let sanitized = sanitize_secrets(
        error,
        &[settings.password.as_str(), settings.username.as_str()],
    );
    truncate_chars(&sanitized, MAX_ERROR_CHARS)
}

async fn perform_upload(settings: &UploadSettings, local_path: &Path) -> Result<(), String> {
    let metadata = tokio::fs::metadata(local_path)
        .await
        .map_err(|_| "local file is not readable".to_owned())?;
    if !metadata.is_file() {
        return Err("local path is not a file".to_owned());
    }
    let Some(filename) = local_path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
    else {
        return Err("invalid local file path".to_owned());
    };
    match settings.service {
        UploadKind::Ftp | UploadKind::Ftps => upload_ftp(settings, local_path, filename).await,
        UploadKind::Webdav => upload_webdav(settings, local_path, filename).await,
    }
}

fn build_remote_path(settings: &UploadSettings, filename: &str) -> Result<String, String> {
    if filename.is_empty()
        || filename == "."
        || filename == ".."
        || filename.contains('/')
        || filename.contains('\\')
    {
        return Err("invalid upload file name".to_owned());
    }
    if !settings.path.starts_with('/') || settings.path.contains('\\') {
        return Err("upload path must be absolute".to_owned());
    }
    let mut path = String::new();
    for segment in settings
        .path
        .split('/')
        .filter(|segment| !segment.is_empty())
    {
        if segment == "." || segment == ".." {
            return Err("upload path must not contain traversal segments".to_owned());
        }
        path.push('/');
        path.push_str(&percent_encode_component(segment));
    }
    path.push('/');
    path.push_str(&percent_encode_component(filename));
    Ok(path)
}

fn build_ftp_url(settings: &UploadSettings, filename: &str) -> Result<String, String> {
    let host = settings.host.trim();
    if host.is_empty() {
        return Err("upload host is not configured".to_owned());
    }
    if !(1..=65535).contains(&settings.port) {
        return Err("invalid upload port".to_owned());
    }
    if host.contains(['?', '#', '/', '\\', '@']) || host.chars().any(char::is_whitespace) {
        return Err("invalid upload host".to_owned());
    }
    let host_part = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let path = build_remote_path(settings, filename)?;
    Ok(format!("ftp://{host_part}:{}{path}", settings.port))
}

fn build_webdav_url(settings: &UploadSettings, filename: &str) -> Result<url::Url, String> {
    let trimmed = settings.url.trim();
    let base = url::Url::parse(trimmed).map_err(|_| "upload URL is invalid".to_owned())?;
    match base.scheme() {
        "http" | "https" => {}
        _ => return Err("upload URL must use http or https".to_owned()),
    }
    if base.host_str().is_none() {
        return Err("upload URL has no host".to_owned());
    }
    if base.query().is_some() || base.fragment().is_some() {
        return Err("upload URL must not contain query or fragment".to_owned());
    }
    if !base.username().is_empty() || base.password().is_some() {
        return Err("upload URL must not contain credentials".to_owned());
    }
    let path = build_remote_path(settings, filename)?;
    let full = format!("{}{path}", trimmed.trim_end_matches('/'));
    let url = url::Url::parse(&full).map_err(|_| "upload URL is invalid".to_owned())?;
    if url.host_str().is_none() {
        return Err("upload URL has no host".to_owned());
    }
    Ok(url)
}

fn netrc_token(value: &str) -> String {
    if value.is_empty() {
        return "\"\"".to_owned();
    }
    let needs_quotes = value
        .chars()
        .any(|ch| ch.is_whitespace() || ch == '"' || ch == '\\');
    if !needs_quotes {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        if ch == '"' || ch == '\\' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

/// Builds curl netrc file content for the FTP host.
pub(crate) fn build_netrc_content(host: &str, username: &str, password: &str) -> String {
    format!(
        "machine {}\n  login {}\n  password {}\n",
        netrc_token(host),
        netrc_token(username),
        netrc_token(password)
    )
}

/// Builds the curl argv for an FTP/FTPS upload.
pub(crate) fn build_curl_args(
    settings: &UploadSettings,
    local_path: &Path,
    remote_url: &str,
    netrc_path: Option<&Path>,
) -> Result<Vec<String>, String> {
    let local = local_path
        .to_str()
        .filter(|path| !path.is_empty())
        .ok_or_else(|| "local file path is not valid UTF-8".to_owned())?;
    let mut args = vec![
        "--fail".to_owned(),
        "--silent".to_owned(),
        "--show-error".to_owned(),
        "--max-time".to_owned(),
        CURL_MAX_TIME_SECS.to_string(),
        "--connect-timeout".to_owned(),
        CURL_CONNECT_TIMEOUT_SECS.to_string(),
        "--ftp-create-dirs".to_owned(),
        "--proto".to_owned(),
        "=ftp,ftps".to_owned(),
    ];
    if settings.service == UploadKind::Ftps {
        args.push("--ssl-reqd".to_owned());
    }
    if !settings.verify_tls {
        args.push("--insecure".to_owned());
    }
    if let Some(netrc) = netrc_path {
        let netrc = netrc
            .to_str()
            .ok_or_else(|| "netrc path is invalid".to_owned())?;
        args.push("--netrc-file".to_owned());
        args.push(netrc.to_owned());
    }
    args.push("--upload-file".to_owned());
    args.push(local.to_owned());
    args.push(remote_url.to_owned());
    Ok(args)
}

fn create_netrc_file(
    host: &str,
    username: &str,
    password: &str,
) -> Result<Option<tempfile::NamedTempFile>, String> {
    if username.is_empty() && password.is_empty() {
        return Ok(None);
    }
    let content = build_netrc_content(host, username, password);
    let mut file = tempfile::Builder::new()
        .prefix("camera-hub-netrc-")
        .tempfile()
        .map_err(|_| "failed to create temporary netrc file".to_owned())?;
    file.write_all(content.as_bytes())
        .map_err(|_| "failed to write temporary netrc file".to_owned())?;
    file.flush()
        .map_err(|_| "failed to write temporary netrc file".to_owned())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|_| "failed to secure temporary netrc file".to_owned())?;
    }
    Ok(Some(file))
}

async fn upload_ftp(
    settings: &UploadSettings,
    local_path: &Path,
    filename: &str,
) -> Result<(), String> {
    if settings.host.is_empty() {
        return Err("upload host is not configured".to_owned());
    }
    if !(1..=65535).contains(&settings.port) {
        return Err("invalid upload port".to_owned());
    }
    let remote_url = build_ftp_url(settings, filename)?;
    let netrc = create_netrc_file(&settings.host, &settings.username, &settings.password)?;
    let args = build_curl_args(
        settings,
        local_path,
        &remote_url,
        netrc.as_ref().map(|file| file.path()),
    )?;
    let timeout = Duration::from_secs(CURL_MAX_TIME_SECS.saturating_add(5));
    let outcome = run_argv("curl", &args, timeout, CURL_OUTPUT_BYTES).await;
    drop(netrc);
    let output = outcome.map_err(|error| match error {
        ProcessError::Timeout => "FTP upload timed out".to_owned(),
        ProcessError::Spawn(_) => "curl is not available".to_owned(),
        ProcessError::Io(_) => "FTP upload failed".to_owned(),
    })?;
    if output.exit_code == Some(0) && !output.timed_out {
        return Ok(());
    }
    let code = output
        .exit_code
        .map(|code| code.to_string())
        .unwrap_or_else(|| "signal".to_owned());
    let detail = truncate_chars(output.stderr.trim(), 200);
    if detail.is_empty() {
        Err(format!("FTP upload failed (exit {code})"))
    } else {
        Err(format!("FTP upload failed (exit {code}): {detail}"))
    }
}

fn upload_content_type(filename: &str) -> &'static str {
    let lower = filename.to_ascii_lowercase();
    if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".mkv") {
        "video/x-matroska"
    } else if lower.ends_with(".mp4") {
        "video/mp4"
    } else {
        "application/octet-stream"
    }
}

async fn upload_webdav(
    settings: &UploadSettings,
    local_path: &Path,
    filename: &str,
) -> Result<(), String> {
    let url = build_webdav_url(settings, filename)?;
    let metadata = tokio::fs::metadata(local_path)
        .await
        .map_err(|_| "local file is not readable".to_owned())?;
    if !metadata.is_file() {
        return Err("local path is not a file".to_owned());
    }
    let file = tokio::fs::File::open(local_path)
        .await
        .map_err(|_| "local file is not readable".to_owned())?;
    let client = build_http_client(settings.verify_tls, WEBDAV_TIMEOUT)?;
    let mut request = client
        .put(url)
        .header(reqwest::header::CONTENT_LENGTH, metadata.len())
        .header(reqwest::header::CONTENT_TYPE, upload_content_type(filename))
        .body(reqwest::Body::from(file));
    if !settings.username.is_empty() || !settings.password.is_empty() {
        request = request.basic_auth(&settings.username, Some(&settings.password));
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("webdav {}", describe_reqwest_error(&error)))?;
    let status = response.status();
    let _ = read_capped_response(response, WEBDAV_MAX_RESPONSE_BYTES).await;
    if status.is_success() {
        Ok(())
    } else {
        Err(format!("webdav returned HTTP {}", status.as_u16()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(service: UploadKind) -> UploadSettings {
        UploadSettings {
            service,
            host: "ftp.example.test".to_owned(),
            port: 2121,
            path: "/cams".to_owned(),
            username: "user".to_owned(),
            password: "pa ss\"word".to_owned(),
            ..UploadSettings::default()
        }
    }

    #[test]
    fn curl_args_include_hardening_flags_and_no_user_arg() {
        let mut config = settings(UploadKind::Ftps);
        config.verify_tls = false;
        let local = Path::new("/tmp/pic one.jpg");
        let netrc = Path::new("/tmp/netrc-file");
        let args = build_curl_args(
            &config,
            local,
            "ftp://ftp.example.test:2121/cams/pic.jpg",
            Some(netrc),
        )
        .expect("curl args");
        for required in [
            "--fail",
            "--silent",
            "--show-error",
            "--ftp-create-dirs",
            "--ssl-reqd",
            "--insecure",
        ] {
            assert!(args.iter().any(|arg| arg == required), "missing {required}");
        }
        assert!(args.windows(2).any(|pair| pair == ["--max-time", "60"]));
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--netrc-file", "/tmp/netrc-file"])
        );
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--upload-file", "/tmp/pic one.jpg"])
        );
        assert_eq!(
            args.last().map(String::as_str),
            Some("ftp://ftp.example.test:2121/cams/pic.jpg")
        );
        assert!(
            !args
                .iter()
                .any(|arg| arg == "--user" || arg.starts_with("--user="))
        );
        assert!(!args.iter().any(|arg| arg.contains("pa ss")));

        let plain = settings(UploadKind::Ftp);
        let args = build_curl_args(
            &plain,
            local,
            "ftp://ftp.example.test:21/cams/pic.jpg",
            None,
        )
        .expect("plain args");
        assert!(!args.iter().any(|arg| arg == "--ssl-reqd"));
        assert!(!args.iter().any(|arg| arg == "--insecure"));
        assert!(!args.iter().any(|arg| arg == "--netrc-file"));
    }

    #[test]
    fn netrc_content_quotes_special_characters() {
        let content = build_netrc_content("ftp.example.test", "user", "pa ss\"word\\x");
        assert_eq!(
            content,
            "machine ftp.example.test\n  login user\n  password \"pa ss\\\"word\\\\x\"\n"
        );
        let empty_login = build_netrc_content("host", "", "secret");
        assert!(empty_login.contains("login \"\""));
        assert!(empty_login.contains("password secret"));
    }

    #[test]
    fn remote_path_encodes_segments_and_rejects_traversal() {
        let mut config = settings(UploadKind::Webdav);
        config.path = "/cams/a b".to_owned();
        assert_eq!(
            build_remote_path(&config, "pic one.jpg").expect("remote path"),
            "/cams/a%20b/pic%20one.jpg"
        );
        config.path = "/".to_owned();
        assert_eq!(
            build_remote_path(&config, "pic.jpg").expect("root path"),
            "/pic.jpg"
        );
        config.path = "/../etc".to_owned();
        assert!(build_remote_path(&config, "pic.jpg").is_err());
        config.path = "relative".to_owned();
        assert!(build_remote_path(&config, "pic.jpg").is_err());
        config.path = "/cams".to_owned();
        assert!(build_remote_path(&config, "../pic.jpg").is_err());
        assert!(build_remote_path(&config, "a/b.jpg").is_err());
    }

    #[test]
    fn webdav_url_joins_base_path_and_rejects_bad_urls() {
        let mut config = settings(UploadKind::Webdav);
        config.url = "http://dav.example.test/remote.php/dav/".to_owned();
        config.path = "/cams".to_owned();
        let url = build_webdav_url(&config, "pic one.jpg").expect("webdav url");
        assert_eq!(
            url.as_str(),
            "http://dav.example.test/remote.php/dav/cams/pic%20one.jpg"
        );
        config.url = "http://dav.example.test/dav?token=x".to_owned();
        assert!(build_webdav_url(&config, "pic.jpg").is_err());
        config.url = "http://user:pass@dav.example.test/dav".to_owned();
        assert!(build_webdav_url(&config, "pic.jpg").is_err());
        config.url = "ftp://dav.example.test/dav".to_owned();
        assert!(build_webdav_url(&config, "pic.jpg").is_err());
        config.url = "not a url".to_owned();
        assert!(build_webdav_url(&config, "pic.jpg").is_err());
    }

    #[test]
    fn ftp_url_brackets_ipv6_and_encodes_filename() {
        let mut config = settings(UploadKind::Ftp);
        config.host = "::1".to_owned();
        config.port = 21;
        config.path = "/".to_owned();
        assert_eq!(
            build_ftp_url(&config, "a b.jpg").expect("ipv6 ftp url"),
            "ftp://[::1]:21/a%20b.jpg"
        );
        config.host = "bad host".to_owned();
        assert!(build_ftp_url(&config, "a.jpg").is_err());
        config.host = "ftp.example.test".to_owned();
        config.port = 0;
        assert!(build_ftp_url(&config, "a.jpg").is_err());
    }

    #[test]
    fn netrc_file_is_private_and_removed_on_drop() {
        let file = create_netrc_file("ftp.example.test", "user", "secret")
            .expect("netrc file")
            .expect("some netrc file");
        let path = file.path().to_owned();
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path)
            .expect("netrc metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(
            std::fs::read_to_string(&path).expect("netrc content"),
            build_netrc_content("ftp.example.test", "user", "secret")
        );
        drop(file);
        assert!(!path.exists());

        assert!(
            create_netrc_file("host", "", "")
                .expect("anonymous ftp")
                .is_none()
        );
    }
}
