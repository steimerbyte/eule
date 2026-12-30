//! Cached JPEG thumbnail generation for pictures and movies.

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::time::Duration;

use hub_core::{MediaKind, parse_media_rel_path};

use crate::error::MediaError;
use crate::ffmpeg::run_ffmpeg;
use crate::ffmpeg_args::build_thumbnail_args;
use crate::manager::MediaManager;
use crate::paths::{MOVIE_EXTENSIONS, PICTURE_EXTENSIONS, extension_allowed};
use crate::snapshot::validate_jpeg;
use crate::util::{ensure_dir, finalize_temp, temp_sibling};

const THUMBNAIL_TIMEOUT: Duration = Duration::from_secs(15);
const JOB_WAIT: Duration = Duration::from_secs(30);

impl MediaManager {
    /// Returns a cached JPEG thumbnail for a picture or the first movie frame.
    pub async fn thumbnail(&self, relative: &str) -> Result<Vec<u8>, MediaError> {
        let parts = parse_media_rel_path(relative)?;
        let supported = match parts.kind {
            MediaKind::Pictures => PICTURE_EXTENSIONS,
            MediaKind::Movies => MOVIE_EXTENSIONS,
        };
        if !extension_allowed(&parts.normalized, supported) {
            return Err(MediaError::UnsupportedMedia(relative.to_owned()));
        }
        let absolute = self.paths.resolve_existing(&parts.normalized)?;
        let metadata = fs::metadata(&absolute)?;
        let mtime = metadata
            .modified()
            .map(crate::util::metadata_epoch_secs)
            .unwrap_or(0);
        let cache_path = self.thumbnail_cache_path(&parts.normalized, mtime, metadata.len());
        if let Ok(cache_meta) = fs::symlink_metadata(&cache_path)
            && cache_meta.file_type().is_file()
        {
            return Ok(fs::read(&cache_path)?);
        }
        self.generate_thumbnail(&absolute, &cache_path).await?;
        Ok(fs::read(&cache_path)?)
    }

    fn thumbnail_cache_path(&self, relative: &str, mtime: u64, size: u64) -> PathBuf {
        let mut hasher = DefaultHasher::new();
        relative.hash(&mut hasher);
        mtime.hash(&mut hasher);
        size.hash(&mut hasher);
        let key = hasher.finish();
        self.paths
            .cache_dir
            .join("thumbs")
            .join(format!("{key:016x}.jpg"))
    }

    async fn generate_thumbnail(
        &self,
        input: &std::path::Path,
        cache_path: &std::path::Path,
    ) -> Result<(), MediaError> {
        let _permit = self.limiter.acquire(JOB_WAIT).await?;
        let thumbs_dir = self.paths.cache_dir.join("thumbs");
        ensure_dir(&thumbs_dir)?;
        let temp_output = temp_sibling(cache_path);
        let args = build_thumbnail_args(input, &temp_output);
        let result = run_ffmpeg(&self.ffmpeg, &args, THUMBNAIL_TIMEOUT, "thumbnail", None).await;
        if let Err(error) = result {
            let _ = fs::remove_file(&temp_output);
            return Err(error);
        }
        let bytes = match fs::read(&temp_output) {
            Ok(bytes) => bytes,
            Err(error) => {
                let _ = fs::remove_file(&temp_output);
                return Err(error.into());
            }
        };
        if let Err(error) = validate_jpeg(&bytes) {
            let _ = fs::remove_file(&temp_output);
            return Err(error);
        }
        finalize_temp(&temp_output, cache_path)?;
        Ok(())
    }
}
