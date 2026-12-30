//! Network camera snapshots and MJPEG stream proxying.

use std::collections::VecDeque;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream::{BoxStream, Stream, StreamExt};
use hub_core::{CameraConfig, CameraType};
use tokio::io::AsyncReadExt;
use tokio::process::ChildStdout;
use tokio::process::{Child, Command};

use crate::CAPTURE_CONTENT_TYPE;
use crate::CaptureError;
use crate::MjpegStream;
use crate::ffmpeg::{build_stream_args, run_ffmpeg_snapshot, sanitize_message};
use crate::framing::{
    JpegFrameExtractor, MAX_FRAME_BYTES, Redactor, build_source_url, format_mjpeg_part,
};

const MAX_HTTP_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;
const ERROR_TEXT_LIMIT: usize = 300;
const STREAM_READ_BUFFER: usize = 8192;

fn upstream_error(redactor: &Redactor, message: impl AsRef<str>) -> CaptureError {
    CaptureError::Upstream(redactor.clean(message.as_ref(), ERROR_TEXT_LIMIT))
}

async fn fetch_response(
    client: &reqwest::Client,
    url: &str,
    redactor: &Redactor,
    timeout: Duration,
) -> Result<reqwest::Response, CaptureError> {
    let response = client
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .map_err(|error| upstream_error(redactor, error.to_string()))?;
    if !response.status().is_success() {
        return Err(CaptureError::Upstream(format!(
            "upstream returned HTTP {}",
            response.status()
        )));
    }
    Ok(response)
}

/// Fetches the first JPEG frame from an HTTP(S) MJPEG or still-image URL.
pub(crate) async fn fetch_jpeg_url(
    client: &reqwest::Client,
    url: &str,
    redactor: &Redactor,
    timeout: Duration,
) -> Result<Vec<u8>, CaptureError> {
    let work = async {
        let response = fetch_response(client, url, redactor, timeout).await?;
        let mut stream: BoxStream<'static, reqwest::Result<Bytes>> =
            Box::pin(response.bytes_stream());
        let mut extractor = JpegFrameExtractor::new(MAX_FRAME_BYTES);
        let mut total = 0usize;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| upstream_error(redactor, error.to_string()))?;
            total = total.saturating_add(chunk.len());
            if total > MAX_HTTP_SNAPSHOT_BYTES {
                return Err(CaptureError::Snapshot(
                    "upstream snapshot exceeds size limit".to_owned(),
                ));
            }
            let mut frames = Vec::new();
            extractor.push_into(&chunk, &mut frames);
            if let Some(frame) = frames.into_iter().next() {
                return Ok(frame);
            }
        }
        Err(CaptureError::Snapshot(
            "upstream response contained no JPEG frame".to_owned(),
        ))
    };
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| CaptureError::Timeout("http snapshot".to_owned()))?
}

/// Fetches a snapshot from a configured network camera over HTTP(S).
pub(crate) async fn fetch_http_snapshot(
    client: &reqwest::Client,
    config: &CameraConfig,
    timeout: Duration,
) -> Result<Vec<u8>, CaptureError> {
    let url = build_source_url(config);
    let redactor = Redactor::from_config(config);
    fetch_jpeg_url(client, &url, &redactor, timeout).await
}

async fn read_first_http_part(
    stream: &mut BoxStream<'static, reqwest::Result<Bytes>>,
    extractor: &mut JpegFrameExtractor,
    pending: &mut VecDeque<Bytes>,
    redactor: &Redactor,
) -> Result<Bytes, CaptureError> {
    let mut total = 0usize;
    loop {
        let Some(chunk) = stream.next().await else {
            return Err(CaptureError::Snapshot(
                "upstream stream closed before first frame".to_owned(),
            ));
        };
        let chunk = chunk.map_err(|error| upstream_error(redactor, error.to_string()))?;
        total = total.saturating_add(chunk.len());
        if total > MAX_HTTP_SNAPSHOT_BYTES {
            return Err(CaptureError::Snapshot(
                "upstream stream exceeded startup size limit".to_owned(),
            ));
        }
        let mut frames = Vec::new();
        extractor.push_into(&chunk, &mut frames);
        for frame in frames {
            pending.push_back(format_mjpeg_part(&frame));
        }
        if let Some(part) = pending.pop_front() {
            return Ok(part);
        }
    }
}

/// Connects to an HTTP(S) MJPEG stream URL and returns the reframed hub stream.
pub(crate) async fn open_mjpeg_url_stream(
    client: &reqwest::Client,
    url: &str,
    redactor: Redactor,
    timeout: Duration,
) -> Result<MjpegStream, CaptureError> {
    let response = tokio::time::timeout(timeout, fetch_response(client, url, &redactor, timeout))
        .await
        .map_err(|_| CaptureError::Timeout("http stream connect".to_owned()))??;
    let mut stream: BoxStream<'static, reqwest::Result<Bytes>> = Box::pin(response.bytes_stream());
    let mut extractor = JpegFrameExtractor::new(MAX_FRAME_BYTES);
    let mut pending = VecDeque::new();
    let first = tokio::time::timeout(
        timeout,
        read_first_http_part(&mut stream, &mut extractor, &mut pending, &redactor),
    )
    .await
    .map_err(|_| CaptureError::Timeout("http stream first frame".to_owned()))??;
    pending.push_front(first);
    let reframed = ReframeStream {
        inner: stream,
        extractor,
        pending,
        finished: false,
        redactor,
    };
    Ok(MjpegStream {
        content_type: CAPTURE_CONTENT_TYPE.to_owned(),
        stream: Box::pin(reframed),
    })
}

/// Connects to an HTTP(S) MJPEG stream for a network camera.
pub(crate) async fn open_http_mjpeg_stream(
    client: &reqwest::Client,
    config: &CameraConfig,
    timeout: Duration,
) -> Result<MjpegStream, CaptureError> {
    let url = build_source_url(config);
    let redactor = Redactor::from_config(config);
    open_mjpeg_url_stream(client, &url, redactor, timeout).await
}

struct ReframeStream {
    inner: BoxStream<'static, reqwest::Result<Bytes>>,
    extractor: JpegFrameExtractor,
    pending: VecDeque<Bytes>,
    finished: bool,
    redactor: Redactor,
}

impl Stream for ReframeStream {
    type Item = Result<Bytes, CaptureError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if let Some(part) = this.pending.pop_front() {
            return Poll::Ready(Some(Ok(part)));
        }
        if this.finished {
            return Poll::Ready(None);
        }
        loop {
            match this.inner.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    this.finished = true;
                    return Poll::Ready(None);
                }
                Poll::Ready(Some(Err(error))) => {
                    this.finished = true;
                    let message = this.redactor.clean(&error.to_string(), ERROR_TEXT_LIMIT);
                    return Poll::Ready(Some(Err(CaptureError::Upstream(message))));
                }
                Poll::Ready(Some(Ok(chunk))) => {
                    let mut frames = Vec::new();
                    this.extractor.push_into(&chunk, &mut frames);
                    for frame in frames {
                        this.pending.push_back(format_mjpeg_part(&frame));
                    }
                    if let Some(part) = this.pending.pop_front() {
                        return Poll::Ready(Some(Ok(part)));
                    }
                }
            }
        }
    }
}

struct FfmpegStreamState {
    _child: Child,
    stdout: ChildStdout,
    extractor: JpegFrameExtractor,
    pending: VecDeque<Bytes>,
    buffer: [u8; STREAM_READ_BUFFER],
    finished: bool,
}

impl FfmpegStreamState {
    async fn next_part(&mut self) -> Option<Result<Bytes, CaptureError>> {
        loop {
            if let Some(part) = self.pending.pop_front() {
                return Some(Ok(part));
            }
            if self.finished {
                return None;
            }
            let read = {
                let Self { stdout, buffer, .. } = self;
                stdout.read(buffer).await
            };
            match read {
                Ok(0) => {
                    self.finished = true;
                    return None;
                }
                Ok(count) => {
                    let mut frames = Vec::new();
                    self.extractor.push_into(&self.buffer[..count], &mut frames);
                    for frame in frames {
                        self.pending.push_back(format_mjpeg_part(&frame));
                    }
                }
                Err(error) => {
                    self.finished = true;
                    return Some(Err(CaptureError::Snapshot(format!(
                        "ffmpeg stream read failed: {error}"
                    ))));
                }
            }
        }
    }
}

/// Starts an ffmpeg `mpjpeg` stream process and waits for its first frame.
pub(crate) async fn open_ffmpeg_stream(
    ffmpeg_bin: &Path,
    config: &CameraConfig,
    input_url: &str,
    timeout: Duration,
) -> Result<MjpegStream, CaptureError> {
    let args = build_stream_args(config, input_url);
    let mut command = Command::new(ffmpeg_bin);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|error| CaptureError::Spawn(sanitize_message(config, &error.to_string())))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| CaptureError::Spawn("ffmpeg stdout unavailable".to_owned()))?;
    let mut extractor = JpegFrameExtractor::new(MAX_FRAME_BYTES);
    let mut pending = VecDeque::new();
    let mut buffer = [0_u8; STREAM_READ_BUFFER];
    let first = read_first_ffmpeg_part(
        &mut stdout,
        &mut extractor,
        &mut pending,
        &mut buffer,
        timeout,
    )
    .await?;
    pending.push_front(first);
    let state = FfmpegStreamState {
        _child: child,
        stdout,
        extractor,
        pending,
        buffer,
        finished: false,
    };
    let stream = futures_util::stream::unfold(state, |mut state| async move {
        let item = state.next_part().await?;
        Some((item, state))
    });
    Ok(MjpegStream {
        content_type: CAPTURE_CONTENT_TYPE.to_owned(),
        stream: Box::pin(stream),
    })
}

async fn read_first_ffmpeg_part(
    stdout: &mut ChildStdout,
    extractor: &mut JpegFrameExtractor,
    pending: &mut VecDeque<Bytes>,
    buffer: &mut [u8; STREAM_READ_BUFFER],
    timeout: Duration,
) -> Result<Bytes, CaptureError> {
    let work = async {
        loop {
            let count = stdout.read(buffer).await.map_err(CaptureError::Io)?;
            if count == 0 {
                return Err(CaptureError::Snapshot(
                    "ffmpeg stream closed before first frame".to_owned(),
                ));
            }
            let mut frames = Vec::new();
            extractor.push_into(&buffer[..count], &mut frames);
            for frame in frames {
                pending.push_back(format_mjpeg_part(&frame));
            }
            if let Some(part) = pending.pop_front() {
                return Ok(part);
            }
        }
    };
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| CaptureError::Timeout("ffmpeg stream first frame".to_owned()))?
}

/// Captures a snapshot from a network camera (HTTP MJPEG with ffmpeg fallback, or netcam ffmpeg).
pub(crate) async fn network_snapshot(
    client: &reqwest::Client,
    config: &CameraConfig,
    ffmpeg_bin: &Path,
    timeout: Duration,
) -> Result<Vec<u8>, CaptureError> {
    match config.camera_type {
        CameraType::Mjpeg => match fetch_http_snapshot(client, config, timeout).await {
            Ok(bytes) => Ok(bytes),
            Err(http_error) => {
                tracing::debug!(
                    camera_id = config.id,
                    error = %http_error,
                    "mjpeg http snapshot failed; falling back to ffmpeg"
                );
                let url = build_source_url(config);
                match run_ffmpeg_snapshot(ffmpeg_bin, config, &url, timeout).await {
                    Ok(bytes) => Ok(bytes),
                    Err(ffmpeg_error) => {
                        let redactor = Redactor::from_config(config);
                        let combined = format!("{http_error}; ffmpeg: {ffmpeg_error}");
                        Err(CaptureError::Snapshot(
                            redactor.clean(&combined, ERROR_TEXT_LIMIT),
                        ))
                    }
                }
            }
        },
        CameraType::Netcam => {
            let url = build_source_url(config);
            run_ffmpeg_snapshot(ffmpeg_bin, config, &url, timeout).await
        }
        CameraType::Local => Err(CaptureError::InvalidConfig(
            "local camera is not a network source".to_owned(),
        )),
    }
}

/// Opens a live MJPEG stream for a network camera.
pub(crate) async fn open_network_stream(
    client: &reqwest::Client,
    config: &CameraConfig,
    ffmpeg_bin: &Path,
    timeout: Duration,
) -> Result<MjpegStream, CaptureError> {
    let url = build_source_url(config);
    match config.camera_type {
        CameraType::Mjpeg => match open_http_mjpeg_stream(client, config, timeout).await {
            Ok(stream) => Ok(stream),
            Err(http_error) => {
                tracing::debug!(
                    camera_id = config.id,
                    error = %http_error,
                    "mjpeg http stream failed; falling back to ffmpeg mpjpeg"
                );
                open_ffmpeg_stream(ffmpeg_bin, config, &url, timeout).await
            }
        },
        CameraType::Netcam => open_ffmpeg_stream(ffmpeg_bin, config, &url, timeout).await,
        CameraType::Local => Err(CaptureError::InvalidConfig(
            "local camera is not a network source".to_owned(),
        )),
    }
}
