//! Snapshot validation, optional transform pipeline and persistence.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use hub_core::{CameraConfig, MediaItem, MediaKind};

use crate::error::MediaError;
use crate::ffmpeg::run_ffmpeg;
use crate::ffmpeg_args::{
    FilterInputs, build_snapshot_args, build_snapshot_filters, jpeg_qscale_for_quality,
};
use crate::manager::MediaManager;
use crate::template::{RenderContext, render_media_rel_path};
use crate::util::{ensure_dir, finalize_temp, random_token_hex, temp_sibling, write_atomic};

const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(15);
const JOB_WAIT: Duration = Duration::from_secs(30);
const RAW_QUALITY_THRESHOLD: u32 = 95;

/// Pixel bounding box of detected motion in the final image orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MotionBbox {
    /// Left pixel offset.
    pub x: u32,
    /// Top pixel offset.
    pub y: u32,
    /// Box width in pixels.
    pub width: u32,
    /// Box height in pixels.
    pub height: u32,
}

/// Optional metadata supplied with a snapshot.
#[derive(Debug, Clone, Default)]
pub struct SnapshotMeta {
    /// Capture timestamp used for the filename/overlay (`None` uses the current time).
    pub captured_at: Option<SystemTime>,
    /// Frame number rendered by `%q`.
    pub frame_number: Option<u64>,
    /// Motion bounding box drawn when `motion.locate_motion` or
    /// `motion.create_debug_media` is enabled.
    pub bbox: Option<MotionBbox>,
}

/// Validates that `bytes` start with JPEG SOI and end with JPEG EOI markers.
pub fn validate_jpeg(bytes: &[u8]) -> Result<(), MediaError> {
    if bytes.len() < 4 || !bytes.starts_with(&[0xFF, 0xD8]) || !bytes.ends_with(&[0xFF, 0xD9]) {
        return Err(MediaError::invalid(
            "jpeg data must start with SOI (FF D8) and end with EOI (FF D9)",
        ));
    }
    Ok(())
}

impl MediaManager {
    /// Saves a JPEG snapshot for `camera_id`, applying quality, rotation, overlay and bbox.
    pub async fn save_snapshot(
        &self,
        camera_id: u64,
        config: &CameraConfig,
        jpeg_bytes: &[u8],
        reason: &str,
        event_id: Option<i64>,
        meta: &SnapshotMeta,
    ) -> Result<MediaItem, MediaError> {
        self.validate_snapshot_input(camera_id, config, jpeg_bytes)?;
        let timezone = self.timezone()?;
        let captured_at = meta.captured_at.unwrap_or_else(SystemTime::now);
        let timestamp = DateTime::<Utc>::from(captured_at).with_timezone(&timezone);
        let context = RenderContext {
            timestamp,
            camera_name: &config.name,
            camera_id,
            event_number: event_id,
            frame_number: meta.frame_number,
        };
        let rel_template = render_media_rel_path(
            camera_id,
            MediaKind::Pictures,
            &config.pictures.filename_template,
            &context,
        )?;
        let plan = self.snapshot_plan(config, meta, &context);
        let unique_rel = self.paths.next_unique_rel(&rel_template)?;
        let final_path = self.paths.resolve_writable(&unique_rel)?;
        if plan.is_fast_path() {
            write_atomic(&final_path, jpeg_bytes)?;
        } else {
            self.run_snapshot_transform(jpeg_bytes, &final_path, &plan)
                .await?;
        }
        let item = self.media_item_for(&unique_rel, MediaKind::Pictures, &final_path)?;
        tracing::debug!(
            camera_id,
            kind = MediaKind::Pictures.as_str(),
            path = %unique_rel,
            reason,
            "snapshot saved"
        );
        Ok(item)
    }

    /// Saves a manual snapshot when `pictures.manual_snapshot` is enabled.
    ///
    /// Manual snapshots do not check `pictures.enabled` or capture modes; rate
    /// limiting and mode gating for automatic snapshots live in `hub-motion`.
    pub async fn save_manual_snapshot(
        &self,
        config: &CameraConfig,
        jpeg_bytes: &[u8],
        event_id: Option<i64>,
        meta: &SnapshotMeta,
    ) -> Result<MediaItem, MediaError> {
        if !config.pictures.manual_snapshot {
            return Err(MediaError::invalid(
                "manual snapshots are disabled for this camera",
            ));
        }
        if config.id == 0 {
            return Err(MediaError::invalid("camera id must be positive"));
        }
        self.save_snapshot(config.id, config, jpeg_bytes, "manual", event_id, meta)
            .await
    }

    fn validate_snapshot_input(
        &self,
        camera_id: u64,
        config: &CameraConfig,
        jpeg_bytes: &[u8],
    ) -> Result<(), MediaError> {
        if camera_id == 0 {
            return Err(MediaError::invalid("camera id must be positive"));
        }
        if !matches!(config.rotation, 0 | 90 | 180 | 270) {
            return Err(MediaError::invalid(
                "camera rotation must be 0, 90, 180 or 270",
            ));
        }
        if !(1..=100).contains(&config.pictures.quality) {
            return Err(MediaError::invalid(
                "pictures.quality must be between 1 and 100",
            ));
        }
        validate_jpeg(jpeg_bytes)
    }

    fn snapshot_plan(
        &self,
        config: &CameraConfig,
        meta: &SnapshotMeta,
        context: &RenderContext<'_>,
    ) -> SnapshotPlan {
        let font_file = crate::ffmpeg::find_font_file();
        let drawtext = self.drawtext_available() && font_file.is_some();
        let draw_bbox = meta.bbox.is_some()
            && (config.motion.locate_motion || config.motion.create_debug_media);
        let filter = build_snapshot_filters(&FilterInputs {
            rotation: config.rotation,
            overlay: &config.overlay,
            context,
            drawtext_available: drawtext,
            font_file: font_file.as_deref(),
            bbox: meta.bbox,
            draw_bbox,
        });
        let qscale = (config.pictures.quality < RAW_QUALITY_THRESHOLD)
            .then(|| jpeg_qscale_for_quality(config.pictures.quality));
        SnapshotPlan { filter, qscale }
    }

    async fn run_snapshot_transform(
        &self,
        jpeg_bytes: &[u8],
        final_path: &Path,
        plan: &SnapshotPlan,
    ) -> Result<(), MediaError> {
        let _permit = self.limiter.acquire(JOB_WAIT).await?;
        let temp_dir = self.paths.cache_dir.join("tmp");
        ensure_dir(&temp_dir)?;
        let input_path = temp_dir.join(format!(".tmp-{}.jpg", random_token_hex(8)));
        let output_path = temp_sibling(final_path);
        fs::write(&input_path, jpeg_bytes)?;
        let args = build_snapshot_args(
            &input_path,
            &output_path,
            plan.filter.as_deref(),
            plan.qscale,
        );
        let result = run_ffmpeg(&self.ffmpeg, &args, SNAPSHOT_TIMEOUT, "snapshot", None).await;
        let _ = fs::remove_file(&input_path);
        if let Err(error) = result {
            let _ = fs::remove_file(&output_path);
            return Err(error);
        }
        if let Err(error) = verify_output_jpeg(&output_path) {
            let _ = fs::remove_file(&output_path);
            return Err(error);
        }
        finalize_temp(&output_path, final_path)?;
        Ok(())
    }
}

struct SnapshotPlan {
    filter: Option<String>,
    qscale: Option<u32>,
}

impl SnapshotPlan {
    fn is_fast_path(&self) -> bool {
        self.filter.is_none() && self.qscale.is_none()
    }
}

fn verify_output_jpeg(path: &Path) -> Result<(), MediaError> {
    let metadata = fs::metadata(path)?;
    if metadata.len() < 4 {
        return Err(MediaError::ffmpeg(
            None,
            "ffmpeg produced an empty snapshot",
        ));
    }
    let bytes = fs::read(path)?;
    validate_jpeg(&bytes)
}
