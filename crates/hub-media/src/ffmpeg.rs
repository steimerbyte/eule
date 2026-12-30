//! Bounded ffmpeg process execution, logging and the global job semaphore.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::error::MediaError;
use crate::util::ensure_dir;

/// Default global cap on concurrent ffmpeg jobs.
pub const DEFAULT_MAX_CONCURRENT_JOBS: usize = 2;
/// Hard upper bound accepted for the job semaphore size.
const MAX_CONCURRENT_JOBS_CAP: usize = 8;
/// Maximum captured stderr tail in bytes.
const STDERR_TAIL_BYTES: usize = 4096;

/// Global bounded semaphore shared by every ffmpeg job in a [`crate::MediaManager`].
#[derive(Debug, Clone)]
pub(crate) struct JobLimiter {
    semaphore: Arc<Semaphore>,
}

impl JobLimiter {
    /// Creates a limiter clamped to `1..=8` concurrent jobs.
    pub(crate) fn new(max_jobs: usize) -> Self {
        let clamped = max_jobs.clamp(1, MAX_CONCURRENT_JOBS_CAP);
        Self {
            semaphore: Arc::new(Semaphore::new(clamped)),
        }
    }

    /// Waits up to `wait` for a job permit, returning [`MediaError::Busy`] on timeout.
    pub(crate) async fn acquire(&self, wait: Duration) -> Result<OwnedSemaphorePermit, MediaError> {
        let permit = tokio::time::timeout(wait, self.semaphore.clone().acquire_owned()).await;
        match permit {
            Ok(Ok(permit)) => Ok(permit),
            Ok(Err(_)) => Err(MediaError::Busy),
            Err(_) => Err(MediaError::Busy),
        }
    }

    /// Acquires a permit without waiting, returning [`MediaError::Busy`] when full.
    pub(crate) fn try_acquire_now(&self) -> Result<OwnedSemaphorePermit, MediaError> {
        self.semaphore
            .clone()
            .try_acquire_owned()
            .map_err(|_| MediaError::Busy)
    }

    /// Acquires a permit without waiting.
    #[cfg(test)]
    pub(crate) fn try_acquire(&self) -> Option<OwnedSemaphorePermit> {
        self.try_acquire_now().ok()
    }

    /// Number of currently available permits.
    #[cfg(test)]
    pub(crate) fn available_permits(&self) -> usize {
        self.semaphore.available_permits()
    }
}

/// Runs ffmpeg to completion under a wall-clock timeout, killing it on expiry.
pub(crate) async fn run_ffmpeg(
    binary: &Path,
    args: &[String],
    timeout: Duration,
    job: &'static str,
    stdin_data: Option<Vec<u8>>,
) -> Result<(), MediaError> {
    let mut child = spawn_ffmpeg_process(binary, args, stdin_data.is_some())?;
    let stderr_handle = spawn_stderr_reader(child.stderr.take());
    let writer_handle = spawn_stdin_writer(child.stdin.take(), stdin_data);
    let status = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(result) => result.map_err(|error| {
            MediaError::ffmpeg(None, format!("failed waiting for ffmpeg: {error}"))
        })?,
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            finish_async(writer_handle).await;
            let _ = tokio::time::timeout(Duration::from_secs(1), stderr_handle).await;
            return Err(MediaError::Timeout { job });
        }
    };
    finish_async(writer_handle).await;
    let message = stderr_handle.await.unwrap_or_default();
    if status.success() {
        return Ok(());
    }
    let fallback = format!("ffmpeg exited with status {status}");
    let message = if message.is_empty() {
        fallback
    } else {
        message
    };
    Err(MediaError::ffmpeg(status.code(), message))
}

fn spawn_ffmpeg_process(
    binary: &Path,
    args: &[String],
    has_stdin: bool,
) -> Result<Child, MediaError> {
    let mut command = Command::new(binary);
    command
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if has_stdin {
        command.stdin(Stdio::piped());
    } else {
        command.stdin(Stdio::null());
    }
    command
        .spawn()
        .map_err(|error| MediaError::ffmpeg(None, format!("failed to spawn ffmpeg: {error}")))
}

fn spawn_stderr_reader(
    stderr: Option<tokio::process::ChildStderr>,
) -> tokio::task::JoinHandle<String> {
    tokio::spawn(async move {
        match stderr {
            Some(stderr) => read_stderr_tail(stderr).await,
            None => String::new(),
        }
    })
}

fn spawn_stdin_writer(
    stdin: Option<tokio::process::ChildStdin>,
    data: Option<Vec<u8>>,
) -> Option<tokio::task::JoinHandle<()>> {
    let (Some(mut stdin), Some(data)) = (stdin, data) else {
        return None;
    };
    Some(tokio::spawn(async move {
        let _ = stdin.write_all(&data).await;
        let _ = stdin.shutdown().await;
    }))
}

async fn finish_async<T>(handle: Option<tokio::task::JoinHandle<T>>) {
    if let Some(handle) = handle {
        let _ = tokio::time::timeout(Duration::from_secs(1), handle).await;
    }
}

async fn read_stderr_tail(mut stderr: tokio::process::ChildStderr) -> String {
    let mut collected: Vec<u8> = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        match stderr.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                collected.extend_from_slice(&chunk[..count]);
                if collected.len() > STDERR_TAIL_BYTES {
                    let excess = collected.len() - STDERR_TAIL_BYTES;
                    collected.drain(..excess);
                }
            }
        }
    }
    String::from_utf8_lossy(&collected).trim().to_owned()
}

/// Spawns a long-running movie ffmpeg process with stdout/stderr appended to its log.
pub(crate) fn spawn_movie_child(
    binary: &Path,
    args: &[String],
    log_dir: &Path,
    camera_id: u64,
) -> Result<Child, MediaError> {
    ensure_dir(log_dir)?;
    let log_path = log_dir.join(format!("ffmpeg-{camera_id}.log"));
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o640);
    }
    let mut log_file = options.open(&log_path)?;
    let redacted = redact_input_args(args);
    let _ = writeln!(log_file, "\n--- camera {camera_id} args: {redacted:?}");
    let stderr_file = open_log_clone(&log_path)?;
    let stdout_file = open_log_clone(&log_path)?;
    let child = Command::new(binary)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| MediaError::ffmpeg(None, format!("failed to spawn ffmpeg: {error}")))?;
    Ok(child)
}

fn redact_input_args(args: &[String]) -> Vec<String> {
    let mut output = Vec::with_capacity(args.len());
    let mut redact_next = false;
    for arg in args {
        if redact_next {
            output.push("<input>".to_owned());
            redact_next = false;
            continue;
        }
        if arg == "-i" {
            redact_next = true;
        }
        output.push(arg.clone());
    }
    output
}

fn open_log_clone(log_path: &Path) -> Result<File, MediaError> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    Ok(options.open(log_path)?)
}

/// Sends SIGTERM and falls back to SIGKILL after `grace`.
pub(crate) async fn terminate_child(child: &mut Child, grace: Duration) -> Result<(), MediaError> {
    let mut signalled = false;
    if let Some(pid) = child.id() {
        let status = Command::new("kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
        signalled = matches!(status, Ok(result) if result.success());
    }
    if !signalled {
        let _ = child.start_kill();
    }
    match tokio::time::timeout(grace, child.wait()).await {
        Ok(result) => {
            result?;
            Ok(())
        }
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            Ok(())
        }
    }
}

/// Runs a quick ffmpeg probe to check whether a named filter (e.g. `drawtext`) exists.
pub(crate) fn detect_ffmpeg_filter(binary: &Path, filter: &str) -> bool {
    let output = std::process::Command::new(binary)
        .args(["-hide_banner", "-filters"])
        .stdin(Stdio::null())
        .output();
    let Ok(output) = output else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .any(|line| line.split_whitespace().any(|token| token == filter))
}

/// Returns an installed TrueType font file usable by ffmpeg `drawtext`.
pub(crate) fn find_font_file() -> Option<PathBuf> {
    static FONT: LazyLock<Option<PathBuf>> = LazyLock::new(discover_font_file);
    FONT.clone()
}

fn discover_font_file() -> Option<PathBuf> {
    const CANDIDATES: &[&str] = &[
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
    ];
    CANDIDATES
        .iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[tokio::test]
    async fn limiter_bounds_concurrent_jobs() {
        let limiter = JobLimiter::new(2);
        assert_eq!(limiter.available_permits(), 2);
        let first = limiter.try_acquire().expect("first permit");
        let second = limiter.try_acquire().expect("second permit");
        assert!(limiter.try_acquire().is_none());
        assert_eq!(limiter.available_permits(), 0);
        let busy = limiter.acquire(Duration::from_millis(40)).await;
        assert!(matches!(busy, Err(MediaError::Busy)));
        drop(first);
        assert_eq!(limiter.available_permits(), 1);
        let third = limiter.acquire(Duration::from_millis(40)).await;
        assert!(third.is_ok());
        drop((second, third));
    }

    #[tokio::test]
    async fn limiter_clamps_to_supported_range() {
        assert_eq!(JobLimiter::new(0).available_permits(), 1);
        assert_eq!(JobLimiter::new(99).available_permits(), 8);
    }

    #[tokio::test]
    async fn run_ffmpeg_kills_on_timeout() {
        let args = vec![
            "-hide_banner".to_owned(),
            "-loglevel".to_owned(),
            "error".to_owned(),
            "-re".to_owned(),
            "-f".to_owned(),
            "lavfi".to_owned(),
            "-i".to_owned(),
            "testsrc=size=64x64:rate=10".to_owned(),
            "-t".to_owned(),
            "5".to_owned(),
            "-f".to_owned(),
            "null".to_owned(),
            "-".to_owned(),
        ];
        let started = Instant::now();
        let result = run_ffmpeg(
            Path::new("/usr/bin/ffmpeg"),
            &args,
            Duration::from_millis(150),
            "ffmpeg",
            None,
        )
        .await;
        assert!(matches!(result, Err(MediaError::Timeout { .. })));
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn redacts_input_url_in_movie_logs() {
        let args = vec![
            "-hide_banner".to_owned(),
            "-i".to_owned(),
            "rtsp://user:secret@camera/stream".to_owned(),
            "-c".to_owned(),
            "copy".to_owned(),
        ];
        let redacted = redact_input_args(&args);
        assert_eq!(
            redacted,
            vec!["-hide_banner", "-i", "<input>", "-c", "copy"]
        );
    }

    #[tokio::test]
    async fn terminate_child_stops_process() {
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep");
        let started = Instant::now();
        terminate_child(&mut child, Duration::from_secs(2))
            .await
            .expect("terminate");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
