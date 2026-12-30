//! Bounded argv-only child process execution (no shell, cleared environment).

use std::process::Stdio;
use std::time::Duration;

use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

const MIN_TIMEOUT: Duration = Duration::from_millis(10);
const MAX_TIMEOUT: Duration = Duration::from_secs(120);
const PATH_FALLBACK: &str = "/usr/local/bin:/usr/bin:/bin";

/// Child process failure (messages never include program arguments).
#[derive(Debug, Error, PartialEq, Eq)]
pub(crate) enum ProcessError {
    /// Process could not be spawned.
    #[error("failed to start process: {0}")]
    Spawn(String),
    /// Process exceeded its deadline and was killed.
    #[error("process timed out")]
    Timeout,
    /// Waiting for the process failed.
    #[error("process failed: {0}")]
    Io(String),
}

/// Captured result of a finished child process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommandOutput {
    /// Exit code, or `None` when terminated by a signal.
    pub(crate) exit_code: Option<i32>,
    /// Captured stdout (bounded).
    pub(crate) stdout: String,
    /// Captured stderr (bounded).
    pub(crate) stderr: String,
    /// Whether the process was killed after timing out.
    pub(crate) timed_out: bool,
}

async fn read_capped<R: AsyncRead + Unpin>(mut reader: Option<R>, cap: usize) -> String {
    let Some(reader) = reader.as_mut() else {
        return String::new();
    };
    let mut buffer = Vec::with_capacity(cap.min(8192));
    let mut chunk = [0_u8; 4096];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let remaining = cap.saturating_sub(buffer.len());
                if remaining == 0 {
                    break;
                }
                let take = read.min(remaining);
                buffer.extend_from_slice(&chunk[..take]);
                if buffer.len() >= cap {
                    break;
                }
            }
        }
    }
    String::from_utf8_lossy(&buffer).into_owned()
}

async fn collect_output(handle: tokio::task::JoinHandle<String>) -> String {
    handle.await.unwrap_or_default()
}

fn io_label(error: &std::io::Error) -> String {
    match error.raw_os_error() {
        Some(code) => format!("os error {code}"),
        None => "io error".to_owned(),
    }
}

/// Runs `program` with `args` directly (no shell), a cleared environment with
/// only `PATH` preserved, a clamped timeout, and bounded stdout/stderr.
pub(crate) async fn run_argv(
    program: &str,
    args: &[String],
    timeout: Duration,
    max_output: usize,
) -> Result<CommandOutput, ProcessError> {
    let timeout = timeout.clamp(MIN_TIMEOUT, MAX_TIMEOUT);
    let path = std::env::var_os("PATH").unwrap_or_else(|| std::ffi::OsString::from(PATH_FALLBACK));
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .env("PATH", path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|error| ProcessError::Spawn(io_label(&error)))?;
    let stdout_task = tokio::spawn(read_capped(child.stdout.take(), max_output));
    let stderr_task = tokio::spawn(read_capped(child.stderr.take(), max_output));
    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => {
            let stdout = collect_output(stdout_task).await;
            let stderr = collect_output(stderr_task).await;
            Ok(CommandOutput {
                exit_code: status.code(),
                stdout,
                stderr,
                timed_out: false,
            })
        }
        Ok(Err(error)) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stdout_task.abort();
            stderr_task.abort();
            Err(ProcessError::Io(io_label(&error)))
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stdout_task.abort();
            stderr_task.abort();
            Err(ProcessError::Timeout)
        }
    }
}
