//! ffmpeg argument builders, display filters and bounded one-shot execution.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::DateTime;
use chrono_tz::Tz;
use hub_core::CameraConfig;
use rand::RngCore;
use rand::rngs::OsRng;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::CaptureError;
use crate::framing::{
    escape_filter_value, render_overlay_template, tokenize_source_extra, validate_jpeg,
};

const FFMPEG_STDERR_LIMIT: usize = 400;
const OVERLAY_FONT_BASE_SIZE: u32 = 20;
const OVERLAY_FONT_MAX_SCALE: u32 = 10;

/// Candidate font files tried when no explicit font is configured.
const FONT_CANDIDATES: [&str; 6] = [
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/liberation-sans/LiberationSans-Regular.ttf",
    "/usr/share/fonts/TTF/LiberationSans-Regular.ttf",
    "/usr/local/share/fonts/DejaVuSans.ttf",
];

static OVERLAY_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Builds ffmpeg arguments for a one-shot network snapshot to JPEG on stdout.
pub(crate) fn build_snapshot_args(config: &CameraConfig, input_url: &str) -> Vec<String> {
    let mut args = base_input_args(config);
    args.push("-i".to_owned());
    args.push(input_url.to_owned());
    args.extend(
        [
            "-an",
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            "mjpeg",
            "-q:v",
            "3",
            "pipe:1",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    args
}

/// Builds ffmpeg arguments for a continuous `mpjpeg` stream on stdout.
pub(crate) fn build_stream_args(config: &CameraConfig, input_url: &str) -> Vec<String> {
    let fps = config.streaming.framerate.clamp(1, 60).to_string();
    let quality = mjpeg_qscale(config.streaming.quality).to_string();
    let mut args = base_input_args(config);
    args.push("-i".to_owned());
    args.push(input_url.to_owned());
    args.extend(
        [
            "-an", "-f", "mpjpeg", "-q:v", &quality, "-r", &fps, "pipe:1",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    args
}

fn base_input_args(config: &CameraConfig) -> Vec<String> {
    let mut args = vec![
        "-v".to_owned(),
        "error".to_owned(),
        "-nostdin".to_owned(),
        "-threads".to_owned(),
        "1".to_owned(),
    ];
    args.extend(tokenize_source_extra(&config.source_extra));
    args
}

/// Maps a 1..=100 JPEG quality setting to an ffmpeg MJPEG qscale (2 best .. 31 worst).
pub(crate) fn mjpeg_qscale(quality: u32) -> u32 {
    let quality = quality.clamp(1, 100);
    31 - (quality * 29 / 100)
}

/// Overlay text file paths and drawtext settings for a display filter chain.
pub(crate) struct DrawtextOverlay<'a> {
    /// Temporary text file rendered from `overlay.left`.
    pub left_file: Option<&'a str>,
    /// Temporary text file rendered from `overlay.right`.
    pub right_file: Option<&'a str>,
    /// `overlay.scale` (1..=10).
    pub scale: u32,
    /// Resolved font file, or `None` to leave font selection to ffmpeg.
    pub font_file: Option<&'a str>,
}

/// Parameters of the display snapshot filter chain.
pub(crate) struct DisplayFilter<'a> {
    /// Rotation in degrees (0/90/180/270).
    pub rotation: u32,
    /// Requested output width.
    pub width: Option<u32>,
    /// Requested output height.
    pub height: Option<u32>,
    /// Optional drawtext overlay.
    pub overlay: Option<DrawtextOverlay<'a>>,
}

/// Builds the ffmpeg `-vf` graph for rotation, resize and overlays.
pub(crate) fn build_display_filter(filter: &DisplayFilter<'_>) -> Option<String> {
    let mut parts = Vec::new();
    match filter.rotation {
        90 => parts.push("transpose=1".to_owned()),
        180 => parts.push("hflip,vflip".to_owned()),
        270 => parts.push("transpose=2".to_owned()),
        _ => {}
    }
    if let Some(scale) = build_scale_filter(filter.width, filter.height) {
        parts.push(scale);
    }
    if let Some(overlay) = &filter.overlay {
        if let Some(left) = overlay.left_file {
            parts.push(build_drawtext(left, overlay, "x=10:y=10"));
        }
        if let Some(right) = overlay.right_file {
            parts.push(build_drawtext(right, overlay, "x=w-tw-10:y=10"));
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(","))
    }
}

fn build_scale_filter(width: Option<u32>, height: Option<u32>) -> Option<String> {
    match (width, height) {
        (Some(width), Some(height)) => Some(format!("scale={width}:{height}")),
        (Some(width), None) => Some(format!("scale={width}:-2")),
        (None, Some(height)) => Some(format!("scale=-2:{height}")),
        (None, None) => None,
    }
}

fn build_drawtext(text_file: &str, overlay: &DrawtextOverlay<'_>, position: &str) -> String {
    let scale = overlay.scale.clamp(1, OVERLAY_FONT_MAX_SCALE);
    let font_size = OVERLAY_FONT_BASE_SIZE * scale;
    let mut options = vec![
        format!("textfile={}", escape_filter_value(text_file)),
        "expansion=none".to_owned(),
    ];
    if let Some(font_file) = overlay.font_file {
        options.push(format!("fontfile={}", escape_filter_value(font_file)));
    }
    options.push(format!("fontsize={font_size}"));
    options.push("fontcolor=white".to_owned());
    options.push("borderw=1".to_owned());
    options.push("bordercolor=black".to_owned());
    options.push(position.to_owned());
    format!("drawtext={}", options.join(":"))
}

/// Builds ffmpeg arguments for transforming a JPEG supplied on stdin to stdout.
pub(crate) fn build_display_args(filter: &str) -> Vec<String> {
    [
        "-v",
        "error",
        "-nostdin",
        "-threads",
        "1",
        "-f",
        "image2pipe",
        "-vcodec",
        "mjpeg",
        "-i",
        "pipe:0",
        "-vf",
        filter,
        "-frames:v",
        "1",
        "-f",
        "image2pipe",
        "-vcodec",
        "mjpeg",
        "-q:v",
        "2",
        "pipe:1",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

/// Resolves a font file: configured path if present, else the first known system font.
pub(crate) fn resolve_font_file(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = configured
        && path.is_file()
    {
        return Some(path.to_path_buf());
    }
    FONT_CANDIDATES
        .iter()
        .map(PathBuf::from)
        .find(|candidate| candidate.is_file())
}

/// Redacts configured secrets from an error message and truncates it.
pub(crate) fn sanitize_message(config: &CameraConfig, message: &str) -> String {
    let redactor = crate::framing::Redactor::from_config(config);
    redactor.clean(message, FFMPEG_STDERR_LIMIT)
}

/// Probes whether the ffmpeg binary supports the `drawtext` filter.
pub(crate) async fn probe_drawtext(ffmpeg_bin: &Path, timeout: Duration) -> bool {
    let mut command = Command::new(ffmpeg_bin);
    command
        .args(["-hide_banner", "-h", "filter=drawtext"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Ok(Ok(output)) = tokio::time::timeout(timeout, command.output()).await else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    text.to_ascii_lowercase().contains("drawtext")
}

fn ffmpeg_command(ffmpeg_bin: &Path, args: &[String]) -> Command {
    let mut command = Command::new(ffmpeg_bin);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

fn output_error(
    config: &CameraConfig,
    stderr: &[u8],
    status: std::process::ExitStatus,
) -> CaptureError {
    let text = sanitize_message(config, &String::from_utf8_lossy(stderr));
    if text.is_empty() {
        CaptureError::Snapshot(format!("ffmpeg exited with {status}"))
    } else {
        CaptureError::Snapshot(format!("ffmpeg failed: {text}"))
    }
}

/// Runs one ffmpeg snapshot command with a bounded timeout and validates the JPEG.
pub(crate) async fn run_ffmpeg_snapshot(
    ffmpeg_bin: &Path,
    config: &CameraConfig,
    input_url: &str,
    timeout: Duration,
) -> Result<Vec<u8>, CaptureError> {
    let args = build_snapshot_args(config, input_url);
    let mut command = ffmpeg_command(ffmpeg_bin, &args);
    let child = command
        .spawn()
        .map_err(|error| CaptureError::Spawn(sanitize_message(config, &error.to_string())))?;
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| CaptureError::Timeout("ffmpeg snapshot".to_owned()))?
        .map_err(CaptureError::Io)?;
    if !output.status.success() {
        return Err(output_error(config, &output.stderr, output.status));
    }
    validate_jpeg(&output.stdout)?;
    Ok(output.stdout)
}

struct TempOverlay {
    paths: Vec<PathBuf>,
    left_file: Option<String>,
    right_file: Option<String>,
}

impl TempOverlay {
    fn new() -> Self {
        Self {
            paths: Vec::new(),
            left_file: None,
            right_file: None,
        }
    }

    async fn write(&mut self, side: Side, text: &str) -> Result<String, CaptureError> {
        let path = create_overlay_file(text).await?;
        self.paths.push(path.clone());
        let rendered = path.to_string_lossy().into_owned();
        match side {
            Side::Left => self.left_file = Some(rendered.clone()),
            Side::Right => self.right_file = Some(rendered.clone()),
        }
        Ok(rendered)
    }

    async fn cleanup(self) {
        for path in self.paths {
            let _ = tokio::fs::remove_file(path).await;
        }
    }
}

const OVERLAY_CREATE_ATTEMPTS: usize = 16;

async fn create_overlay_file(text: &str) -> Result<PathBuf, CaptureError> {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let mut last_error = None;
    for _ in 0..OVERLAY_CREATE_ATTEMPTS {
        let counter = OVERLAY_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nonce = OsRng.next_u64();
        let path = dir.join(format!(
            "camera-hub-overlay-{pid}-{counter}-{nonce:016x}.txt"
        ));
        match write_new_overlay_file(&path, text).await {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                last_error = Some(error);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(last_error
        .unwrap_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "overlay temp file name collision",
            )
        })
        .into())
}

async fn write_new_overlay_file(path: &Path, text: &str) -> std::io::Result<()> {
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).await?;
    let result = write_overlay_contents(&mut file, text).await;
    if result.is_err() {
        drop(file);
        let _ = tokio::fs::remove_file(path).await;
    }
    result
}

async fn write_overlay_contents(file: &mut tokio::fs::File, text: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .await?;
    }
    file.write_all(text.as_bytes()).await?;
    file.flush().await
}

enum Side {
    Left,
    Right,
}

struct DisplayOptions<'a> {
    rotation: u32,
    width: Option<u32>,
    height: Option<u32>,
    left_template: &'a str,
    right_template: &'a str,
    scale: u32,
    now: DateTime<Tz>,
    drawtext: bool,
    ffmpeg_bin: &'a Path,
    font_file: Option<&'a Path>,
    timeout: Duration,
}

/// Applies rotation, optional resize and drawtext overlays to a raw JPEG snapshot.
async fn transform_display_snapshot(
    input: &[u8],
    options: &DisplayOptions<'_>,
) -> Result<Vec<u8>, CaptureError> {
    let base_filter = build_display_filter(&DisplayFilter {
        rotation: options.rotation,
        width: options.width,
        height: options.height,
        overlay: None,
    });
    let mut overlay_files = TempOverlay::new();
    let overlay_ready = prepare_overlay(&mut overlay_files, options).await;
    let result = if overlay_ready {
        run_with_overlay(input, options, &overlay_files, base_filter.as_deref()).await
    } else {
        run_base_transform(input, options, base_filter.as_deref()).await
    };
    overlay_files.cleanup().await;
    result
}

async fn prepare_overlay(overlay: &mut TempOverlay, options: &DisplayOptions<'_>) -> bool {
    if !options.drawtext {
        return false;
    }
    let mut any = false;
    if !options.left_template.is_empty() {
        let text = render_overlay_template(options.left_template, &options.now);
        if overlay.write(Side::Left, &text).await.is_ok() {
            any = true;
        }
    }
    if !options.right_template.is_empty() {
        let text = render_overlay_template(options.right_template, &options.now);
        if overlay.write(Side::Right, &text).await.is_ok() {
            any = true;
        }
    }
    any
}

async fn run_with_overlay(
    input: &[u8],
    options: &DisplayOptions<'_>,
    overlay: &TempOverlay,
    base_filter: Option<&str>,
) -> Result<Vec<u8>, CaptureError> {
    let font = options
        .font_file
        .map(|path| path.to_string_lossy().into_owned());
    let drawtext = DrawtextOverlay {
        left_file: overlay.left_file.as_deref(),
        right_file: overlay.right_file.as_deref(),
        scale: options.scale,
        font_file: font.as_deref(),
    };
    let filter = build_display_filter(&DisplayFilter {
        rotation: options.rotation,
        width: options.width,
        height: options.height,
        overlay: Some(drawtext),
    });
    let Some(filter) = filter else {
        return run_base_transform(input, options, base_filter).await;
    };
    match run_display_filter(input, options, &filter).await {
        Ok(bytes) => Ok(bytes),
        Err(error) => {
            tracing::warn!(error = %error, "drawtext overlay failed; retrying without overlay");
            run_base_transform(input, options, base_filter).await
        }
    }
}

async fn run_base_transform(
    input: &[u8],
    options: &DisplayOptions<'_>,
    base_filter: Option<&str>,
) -> Result<Vec<u8>, CaptureError> {
    let Some(filter) = base_filter else {
        return Ok(input.to_vec());
    };
    run_display_filter(input, options, filter).await
}

async fn run_display_filter(
    input: &[u8],
    options: &DisplayOptions<'_>,
    filter: &str,
) -> Result<Vec<u8>, CaptureError> {
    let args = build_display_args(filter);
    let mut command = Command::new(options.ffmpeg_bin);
    command
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|error| CaptureError::Spawn(error.to_string()))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| CaptureError::Snapshot("ffmpeg stdin unavailable".to_owned()))?;
    let write_future = async move {
        let _ = stdin.write_all(input).await;
        let _ = stdin.shutdown().await;
    };
    let output = tokio::time::timeout(options.timeout, async {
        let (_, output) = tokio::join!(write_future, child.wait_with_output());
        output
    })
    .await
    .map_err(|_| CaptureError::Timeout("ffmpeg display filter".to_owned()))?
    .map_err(CaptureError::Io)?;
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
        return Err(CaptureError::Snapshot(format!(
            "ffmpeg filter failed: {}",
            text.trim()
                .chars()
                .take(FFMPEG_STDERR_LIMIT)
                .collect::<String>()
        )));
    }
    validate_jpeg(&output.stdout)?;
    Ok(output.stdout)
}

/// Builds the full display transform options from manager inputs.
pub(crate) struct DisplayRequest<'a> {
    pub config: &'a CameraConfig,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub now: DateTime<Tz>,
    pub drawtext: bool,
    pub ffmpeg_bin: &'a Path,
    pub font_file: Option<&'a Path>,
    pub timeout: Duration,
}

/// Convenience wrapper around [`transform_display_snapshot`].
pub(crate) async fn render_display_snapshot(
    input: &[u8],
    request: &DisplayRequest<'_>,
) -> Result<Vec<u8>, CaptureError> {
    let options = DisplayOptions {
        rotation: request.config.rotation,
        width: request.width,
        height: request.height,
        left_template: &request.config.overlay.left,
        right_template: &request.config.overlay.right,
        scale: request.config.overlay.scale,
        now: request.now,
        drawtext: request.drawtext,
        ffmpeg_bin: request.ffmpeg_bin,
        font_file: request.font_file,
        timeout: request.timeout,
    };
    transform_display_snapshot(input, &options).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn netcam_config() -> CameraConfig {
        CameraConfig {
            source_url: "rtsp://cam.local/live".to_owned(),
            source_username: "user".to_owned(),
            source_password: "secret".to_owned(),
            source_extra: "-rtsp_transport tcp".to_owned(),
            streaming: hub_core::StreamingSettings {
                framerate: 15,
                quality: 75,
                ..hub_core::StreamingSettings::default()
            },
            ..CameraConfig::default()
        }
    }

    #[test]
    fn snapshot_args_include_required_flags_and_extra_options() {
        let config = netcam_config();
        let args = build_snapshot_args(&config, "rtsp://user:secret@cam.local/live");
        let joined = args.join(" ");
        assert!(
            joined.starts_with("-v error -nostdin -threads 1 -rtsp_transport tcp -i "),
            "unexpected args: {joined}"
        );
        assert!(joined.contains("-frames:v 1 -f image2pipe -vcodec mjpeg"));
        assert!(joined.ends_with("pipe:1"));
    }

    #[test]
    fn stream_args_use_mpjpeg_and_clamped_framerate() {
        let config = netcam_config();
        let args = build_stream_args(&config, "http://cam.local/video");
        let joined = args.join(" ");
        assert!(joined.contains("-f mpjpeg"));
        assert!(joined.contains("-r 15"));
        assert!(joined.ends_with("pipe:1"));
    }

    #[test]
    fn qscale_inverts_quality_range() {
        assert_eq!(mjpeg_qscale(100), 2);
        assert_eq!(mjpeg_qscale(1), 31);
        assert_eq!(mjpeg_qscale(75), 10);
        assert_eq!(mjpeg_qscale(0), 31);
        assert_eq!(mjpeg_qscale(1000), 2);
    }

    #[test]
    fn display_filter_combines_rotation_scale_and_overlays() {
        let filter = build_display_filter(&DisplayFilter {
            rotation: 90,
            width: Some(640),
            height: None,
            overlay: Some(DrawtextOverlay {
                left_file: Some("/tmp/left.txt"),
                right_file: Some("/tmp/right.txt"),
                scale: 2,
                font_file: Some("/usr/share/fonts/TTF/DejaVuSans.ttf"),
            }),
        });
        let filter = filter.unwrap_or_default();
        assert!(filter.starts_with("transpose=1,scale=640:-2,drawtext="));
        assert!(filter.contains("textfile='/tmp/left.txt'"));
        assert!(filter.contains("fontsize=40"));
        assert!(filter.contains("x=w-tw-10:y=10"));
        assert_eq!(filter.matches("drawtext=").count(), 2);
    }

    #[test]
    fn display_filter_is_none_without_transforms() {
        let filter = build_display_filter(&DisplayFilter {
            rotation: 0,
            width: None,
            height: None,
            overlay: None,
        });
        assert!(filter.is_none());
        let both = build_display_filter(&DisplayFilter {
            rotation: 180,
            width: Some(100),
            height: Some(50),
            overlay: None,
        });
        assert_eq!(both.unwrap_or_default(), "hflip,vflip,scale=100:50");
    }

    #[test]
    fn display_args_read_stdin_and_write_pipe() {
        let args = build_display_args("hflip");
        let joined = args.join(" ");
        assert!(joined.contains("-i pipe:0 -vf hflip"));
        assert!(joined.ends_with("pipe:1"));
    }

    #[test]
    fn sanitize_message_redacts_credentials_and_truncates() {
        let config = netcam_config();
        let text = format!(
            "connect rtsp://user:secret@host failed {}",
            "x".repeat(1000)
        );
        let cleaned = sanitize_message(&config, &text);
        assert!(!cleaned.contains("secret"));
        assert!(!cleaned.contains("user"));
        assert!(cleaned.chars().count() <= FFMPEG_STDERR_LIMIT);
    }

    #[test]
    fn font_resolution_prefers_existing_configured_file() {
        let temp = std::env::temp_dir().join(format!("camera-hub-font-{}.ttf", std::process::id()));
        std::fs::write(&temp, b"font").unwrap();
        assert_eq!(resolve_font_file(Some(&temp)), Some(temp.clone()));
        let _ = std::fs::remove_file(&temp);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn overlay_temp_files_are_owner_only_and_cleaned_up() {
        use std::os::unix::fs::PermissionsExt;

        let mut overlay = TempOverlay::new();
        let left = overlay
            .write(Side::Left, "2026-12-30 12:00:00")
            .await
            .unwrap();
        let right = overlay.write(Side::Right, "Garden").await.unwrap();
        assert_ne!(left, right);
        for (rendered, expected) in [(&left, "2026-12-30 12:00:00"), (&right, "Garden")] {
            let path = Path::new(rendered);
            let metadata = std::fs::metadata(path).unwrap();
            assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::read_to_string(path).unwrap(), expected);
        }
        overlay.cleanup().await;
        assert!(!Path::new(&left).exists());
        assert!(!Path::new(&right).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn overlay_temp_file_creation_does_not_follow_symlinks() {
        let dir = std::env::temp_dir().join(format!(
            "camera-hub-overlay-test-{}-{}",
            std::process::id(),
            OVERLAY_FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, "unchanged").unwrap();
        let link = dir.join("overlay.txt");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        let error = write_new_overlay_file(&link, "payload").await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "unchanged");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
