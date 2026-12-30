//! The public [`MediaManager`] facade and its configuration builders.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

use chrono_tz::Tz;
use hub_core::{DEFAULT_TIMEZONE, Settings};

use crate::error::MediaError;
use crate::ffmpeg::{
    DEFAULT_MAX_CONCURRENT_JOBS, JobLimiter, detect_ffmpeg_filter, find_font_file,
};
use crate::movie::{MovieEventSink, MovieRecorder, StreamUrlProvider};
use crate::paths::MediaPaths;
use crate::timelapse::TimelapseStore;
use crate::util::{expand_tilde, parse_timezone, read_lock, write_lock};

/// Media root, data directory and bounded job configuration for camera media.
pub struct MediaManager {
    pub(crate) paths: MediaPaths,
    pub(crate) timezone: RwLock<Tz>,
    pub(crate) limiter: JobLimiter,
    pub(crate) ffmpeg: PathBuf,
    pub(crate) drawtext: OnceLock<bool>,
    pub(crate) recorder: Arc<MovieRecorder>,
    pub(crate) timelapse: Arc<TimelapseStore>,
    pub(crate) stream_provider: Option<Arc<dyn StreamUrlProvider>>,
    pub(crate) movie_sink: Option<Arc<dyn MovieEventSink>>,
}

impl MediaManager {
    /// Creates a manager for `media_root` with caches/logs under `data_dir`.
    pub fn new(
        media_root: impl AsRef<Path>,
        data_dir: impl AsRef<Path>,
    ) -> Result<Self, MediaError> {
        let paths = MediaPaths::new(media_root.as_ref(), data_dir.as_ref())?;
        let timelapse = Arc::new(TimelapseStore::new(&paths.cache_dir));
        let timezone = DEFAULT_TIMEZONE.parse::<Tz>().unwrap_or(Tz::UTC);
        Ok(Self {
            paths,
            timezone: RwLock::new(timezone),
            limiter: JobLimiter::new(DEFAULT_MAX_CONCURRENT_JOBS),
            ffmpeg: PathBuf::from("/usr/bin/ffmpeg"),
            drawtext: OnceLock::new(),
            recorder: Arc::new(MovieRecorder::new()),
            timelapse,
            stream_provider: None,
            movie_sink: None,
        })
    }

    /// Creates a manager using `settings.storage.media_root` and
    /// `settings.general.timezone`; `~` is expanded using `$HOME`.
    pub fn from_settings(
        settings: &Settings,
        data_dir: impl AsRef<Path>,
    ) -> Result<Self, MediaError> {
        let raw_root = settings.storage.media_root.trim();
        if raw_root.is_empty() {
            return Err(MediaError::invalid("storage.media_root must not be empty"));
        }
        let media_root = expand_tilde(raw_root);
        let timezone = parse_timezone(&settings.general.timezone)?;
        let manager = Self::new(&media_root, data_dir)?;
        *write_lock(&manager.timezone)? = timezone;
        Ok(manager)
    }

    /// Overrides the ffmpeg executable path.
    pub fn with_ffmpeg(mut self, binary: impl Into<PathBuf>) -> Self {
        self.ffmpeg = binary.into();
        self
    }

    /// Sets the global concurrent ffmpeg job limit (clamped to `1..=8`).
    pub fn with_max_concurrent_jobs(mut self, max_jobs: usize) -> Self {
        self.limiter = JobLimiter::new(max_jobs);
        self
    }

    /// Sets the provider that resolves per-camera stream URLs for recording.
    pub fn with_stream_url_provider(mut self, provider: Arc<dyn StreamUrlProvider>) -> Self {
        self.stream_provider = Some(provider);
        self
    }

    /// Sets the callback invoked whenever a movie segment is finalized.
    pub fn with_movie_sink(mut self, sink: Arc<dyn MovieEventSink>) -> Self {
        self.movie_sink = Some(sink);
        self
    }

    /// Updates the hub timezone used for media dates and template rendering.
    pub fn set_timezone(&self, name: &str) -> Result<(), MediaError> {
        let timezone = parse_timezone(name)?;
        *write_lock(&self.timezone)? = timezone;
        Ok(())
    }

    /// Canonical media root directory.
    pub fn media_root(&self) -> &Path {
        &self.paths.media_root
    }

    /// Canonical data directory containing `cache/` and `logs/`.
    pub fn data_dir(&self) -> &Path {
        &self.paths.data_dir
    }

    /// Cache directory for thumbnails, zips and timelapses.
    pub fn cache_dir(&self) -> &Path {
        &self.paths.cache_dir
    }

    /// Resolves a canonical relative media path to an existing regular file.
    ///
    /// Rejects traversal, non-canonical layout, symlinks and escapes.
    pub fn resolve_media_path(&self, relative: &str) -> Result<PathBuf, MediaError> {
        self.paths.resolve_existing(relative)
    }

    /// Returns true when ffmpeg `drawtext` and a usable font file are available.
    pub fn drawtext_available(&self) -> bool {
        *self.drawtext.get_or_init(|| {
            detect_ffmpeg_filter(&self.ffmpeg, "drawtext") && find_font_file().is_some()
        })
    }

    /// Returns the currently configured hub timezone.
    pub(crate) fn timezone(&self) -> Result<Tz, MediaError> {
        Ok(*read_lock(&self.timezone)?)
    }
}
