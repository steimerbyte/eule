//! Deterministic ffmpeg command-line and filter-graph builders.

use std::path::Path;

use hub_core::{MovieCodec, MoviesSettings, OverlaySettings};

use crate::snapshot::MotionBbox;
use crate::template::{RenderContext, render_overlay_template};

/// Font size for overlay scale 1; scaled linearly and clamped.
const BASE_FONT_SIZE: u32 = 16;
/// Maximum font size for overlay scale 10.
const MAX_FONT_SIZE: u32 = 160;

/// Inputs for building snapshot/video filter chains.
pub(crate) struct FilterInputs<'a> {
    /// Camera rotation in degrees (0, 90, 180 or 270).
    pub rotation: u32,
    /// Overlay templates and scale.
    pub overlay: &'a OverlaySettings,
    /// Render context at capture/segment start time.
    pub context: &'a RenderContext<'a>,
    /// Whether ffmpeg has a usable `drawtext` filter and font.
    pub drawtext_available: bool,
    /// Font file path for `drawtext`.
    pub font_file: Option<&'a Path>,
    /// Motion bounding box in pixels (snapshot only).
    pub bbox: Option<MotionBbox>,
    /// Whether to draw the motion bounding box.
    pub draw_bbox: bool,
}

/// Inputs for a movie recording ffmpeg command.
pub(crate) struct MovieJobSpec<'a> {
    /// Stream URL or input path.
    pub input_url: &'a str,
    /// Temporary output path (`.mp4`).
    pub output_path: &'a Path,
    /// Movie recording settings.
    pub settings: &'a MoviesSettings,
    /// Prebuilt rotation/overlay filter chain, if any.
    pub video_filter: Option<&'a str>,
}

/// Maps a 1..=100 quality to an x264/x265 CRF value (lower is better).
pub(crate) fn crf_for_quality(quality: u32) -> u32 {
    let clamped = quality.clamp(1, 100);
    (51 - (clamped * 33 / 100)).clamp(0, 51)
}

/// Maps a 1..=100 quality to an ffmpeg MJPEG `-q:v` scale (1 best .. 31 worst).
pub(crate) fn jpeg_qscale_for_quality(quality: u32) -> u32 {
    let clamped = quality.clamp(1, 100);
    let qscale = 1 + (100 - clamped) * 30 / 99;
    qscale.clamp(1, 31)
}

/// Maps a 1..=100 quality to a VAAPI QP value.
pub(crate) fn vaapi_qp_for_quality(quality: u32) -> u32 {
    crf_for_quality(quality)
}

/// Maps a 1..=100 quality to a V4L2 M2M target bitrate in bits/s.
pub(crate) fn v4l2_bitrate_for_quality(quality: u32) -> u64 {
    let clamped = u64::from(quality.clamp(1, 100));
    200_000 + clamped * 7_800_000 / 100
}

/// Returns the ffmpeg transpose filter name for a rotation degree value.
pub(crate) fn rotation_filter(rotation: u32) -> Option<&'static str> {
    match rotation {
        90 => Some("transpose=1"),
        180 => Some("hflip,vflip"),
        270 => Some("transpose=2"),
        _ => None,
    }
}

/// Builds a snapshot filter chain, or `None` when no filters are needed.
pub(crate) fn build_snapshot_filters(input: &FilterInputs<'_>) -> Option<String> {
    let mut filters = base_filters(input);
    if input.draw_bbox
        && let Some(bbox) = input.bbox.filter(|bbox| bbox.width > 0 && bbox.height > 0)
    {
        filters.push(format!(
            "drawbox=x={}:y={}:w={}:h={}:color=red@0.8:t=3",
            bbox.x, bbox.y, bbox.width, bbox.height
        ));
    }
    join_filters(filters)
}

/// Builds a movie filter chain (rotation and overlay only).
pub(crate) fn build_video_filters(input: &FilterInputs<'_>) -> Option<String> {
    join_filters(base_filters(input))
}

fn base_filters(input: &FilterInputs<'_>) -> Vec<String> {
    let mut filters = Vec::new();
    if let Some(rotation) = rotation_filter(input.rotation) {
        filters.push(rotation.to_owned());
    }
    if !input.drawtext_available {
        return filters;
    }
    let Some(font_file) = input.font_file else {
        return filters;
    };
    let fontsize = (BASE_FONT_SIZE * input.overlay.scale.clamp(1, 10)).clamp(8, MAX_FONT_SIZE);
    let font_value = escape_filter_value(&font_file.to_string_lossy());
    let left = render_overlay_template(&input.overlay.left, input.context);
    if !left.trim().is_empty() {
        filters.push(drawtext_filter(&left, &font_value, fontsize, "10", "10"));
    }
    let right = render_overlay_template(&input.overlay.right, input.context);
    if !right.trim().is_empty() {
        filters.push(drawtext_filter(
            &right,
            &font_value,
            fontsize,
            "w-tw-10",
            "10",
        ));
    }
    filters
}

fn join_filters(filters: Vec<String>) -> Option<String> {
    if filters.is_empty() {
        None
    } else {
        Some(filters.join(","))
    }
}

fn drawtext_filter(text: &str, font_value: &str, fontsize: u32, x: &str, y: &str) -> String {
    let escaped_text = escape_drawtext_text(text);
    format!(
        "drawtext=fontfile={font_value}:text='{escaped_text}':expansion=none:\
         fontsize={fontsize}:fontcolor=white:borderw=2:bordercolor=black@0.8:x={x}:y={y}"
    )
}

fn escape_drawtext_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '\'' => escaped.push_str("\\'"),
            ':' => escaped.push_str("\\:"),
            other if other.is_control() => escaped.push(' '),
            other => escaped.push(other),
        }
    }
    escaped
}

fn escape_filter_value(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 4);
    for ch in value.chars() {
        if matches!(ch, '\\' | ':' | '\'' | ',' | ';' | '[' | ']') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

/// Builds ffmpeg arguments for a single snapshot transform.
pub(crate) fn build_snapshot_args(
    input: &Path,
    output: &Path,
    filter: Option<&str>,
    qscale: Option<u32>,
) -> Vec<String> {
    let mut args = vec![
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-nostdin".to_owned(),
        "-y".to_owned(),
        "-i".to_owned(),
        input.to_string_lossy().into_owned(),
        "-frames:v".to_owned(),
        "1".to_owned(),
    ];
    if let Some(filter) = filter {
        args.push("-vf".to_owned());
        args.push(filter.to_owned());
    }
    if let Some(qscale) = qscale {
        args.push("-q:v".to_owned());
        args.push(qscale.to_string());
    }
    args.push(output.to_string_lossy().into_owned());
    args
}

/// Builds ffmpeg arguments for a 320x320 JPEG thumbnail of a picture or first movie frame.
pub(crate) fn build_thumbnail_args(input: &Path, output: &Path) -> Vec<String> {
    vec![
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-nostdin".to_owned(),
        "-y".to_owned(),
        "-i".to_owned(),
        input.to_string_lossy().into_owned(),
        "-frames:v".to_owned(),
        "1".to_owned(),
        "-vf".to_owned(),
        "scale=320:320:force_original_aspect_ratio=decrease:force_divisible_by=2".to_owned(),
        "-q:v".to_owned(),
        "5".to_owned(),
        output.to_string_lossy().into_owned(),
    ]
}

/// Builds video encoder arguments for a movie codec and quality.
pub(crate) fn codec_args(codec: MovieCodec, quality: u32, passthrough: bool) -> Vec<String> {
    if passthrough || codec == MovieCodec::Copy {
        return vec!["-c".to_owned(), "copy".to_owned()];
    }
    match codec {
        MovieCodec::Libx264 => vec![
            "-c:v".to_owned(),
            "libx264".to_owned(),
            "-preset".to_owned(),
            "veryfast".to_owned(),
            "-crf".to_owned(),
            crf_for_quality(quality).to_string(),
            "-pix_fmt".to_owned(),
            "yuv420p".to_owned(),
        ],
        MovieCodec::Libx265 => vec![
            "-c:v".to_owned(),
            "libx265".to_owned(),
            "-preset".to_owned(),
            "veryfast".to_owned(),
            "-crf".to_owned(),
            crf_for_quality(quality).to_string(),
            "-pix_fmt".to_owned(),
            "yuv420p".to_owned(),
        ],
        MovieCodec::H264Vaapi => vec![
            "-c:v".to_owned(),
            "h264_vaapi".to_owned(),
            "-qp".to_owned(),
            vaapi_qp_for_quality(quality).to_string(),
        ],
        MovieCodec::H264V4l2m2m => vec![
            "-c:v".to_owned(),
            "h264_v4l2m2m".to_owned(),
            "-b:v".to_owned(),
            v4l2_bitrate_for_quality(quality).to_string(),
        ],
        MovieCodec::Copy => vec!["-c".to_owned(), "copy".to_owned()],
    }
}

/// Builds full ffmpeg arguments for one movie segment.
pub(crate) fn build_movie_args(spec: &MovieJobSpec<'_>) -> Vec<String> {
    let passthrough = spec.settings.passthrough || spec.settings.codec == MovieCodec::Copy;
    let mut args = vec![
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-nostdin".to_owned(),
        "-y".to_owned(),
    ];
    if !passthrough && spec.settings.codec == MovieCodec::H264Vaapi {
        args.push("-vaapi_device".to_owned());
        args.push("/dev/dri/renderD128".to_owned());
    }
    args.push("-i".to_owned());
    args.push(spec.input_url.to_owned());
    args.push("-t".to_owned());
    args.push(spec.settings.max_length_seconds.to_string());
    if passthrough {
        args.extend(["-c".to_owned(), "copy".to_owned()]);
    } else {
        let filter = movie_filter(spec, spec.settings.codec == MovieCodec::H264Vaapi);
        if let Some(filter) = filter {
            args.push("-vf".to_owned());
            args.push(filter);
        }
        args.extend(codec_args(
            spec.settings.codec,
            spec.settings.quality,
            false,
        ));
        args.push("-an".to_owned());
    }
    args.extend(["-movflags".to_owned(), "+faststart".to_owned()]);
    args.push(spec.output_path.to_string_lossy().into_owned());
    args
}

fn movie_filter(spec: &MovieJobSpec<'_>, vaapi: bool) -> Option<String> {
    let base = spec.video_filter.map(str::to_owned);
    if !vaapi {
        return base;
    }
    Some(match base {
        Some(filter) => format!("{filter},format=nv12,hwupload"),
        None => "format=nv12,hwupload".to_owned(),
    })
}

/// Builds ffmpeg arguments for a timelapse reading concatenated JPEGs from stdin.
pub(crate) fn build_timelapse_args(fps: u32, output: &Path) -> Vec<String> {
    let mut args = vec![
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-nostdin".to_owned(),
        "-y".to_owned(),
        "-f".to_owned(),
        "image2pipe".to_owned(),
        "-vcodec".to_owned(),
        "mjpeg".to_owned(),
        "-framerate".to_owned(),
        fps.to_string(),
        "-i".to_owned(),
        "pipe:0".to_owned(),
        "-vf".to_owned(),
        "scale=trunc(iw/2)*2:trunc(ih/2)*2".to_owned(),
        "-c:v".to_owned(),
        "libx264".to_owned(),
        "-preset".to_owned(),
        "veryfast".to_owned(),
        "-crf".to_owned(),
        "23".to_owned(),
        "-pix_fmt".to_owned(),
        "yuv420p".to_owned(),
        "-movflags".to_owned(),
        "+faststart".to_owned(),
        "-an".to_owned(),
    ];
    args.push(output.to_string_lossy().into_owned());
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_core::MovieCodec;
    use std::path::PathBuf;

    fn contains_pair(args: &[String], first: &str, second: &str) -> bool {
        args.windows(2)
            .any(|pair| pair[0] == first && pair[1] == second)
    }

    #[test]
    fn quality_maps_to_crf_and_jpeg_qscale() {
        assert_eq!(crf_for_quality(100), 18);
        assert_eq!(crf_for_quality(75), 27);
        assert_eq!(crf_for_quality(1), 51);
        assert_eq!(crf_for_quality(0), 51);
        assert_eq!(crf_for_quality(999), 18);
        assert!(jpeg_qscale_for_quality(100) < jpeg_qscale_for_quality(80));
        assert!(jpeg_qscale_for_quality(80) < jpeg_qscale_for_quality(10));
        assert!((1..=31).contains(&jpeg_qscale_for_quality(1)));
        assert_eq!(v4l2_bitrate_for_quality(100), 8_000_000);
    }

    #[test]
    fn codec_args_cover_all_codecs_and_passthrough() {
        let x264 = codec_args(MovieCodec::Libx264, 75, false);
        assert!(contains_pair(&x264, "-c:v", "libx264"));
        assert!(contains_pair(&x264, "-crf", "27"));
        let x265 = codec_args(MovieCodec::Libx265, 50, false);
        assert!(contains_pair(&x265, "-c:v", "libx265"));
        let vaapi = codec_args(MovieCodec::H264Vaapi, 75, false);
        assert!(contains_pair(&vaapi, "-c:v", "h264_vaapi"));
        assert!(vaapi.contains(&"-qp".to_owned()));
        let v4l2 = codec_args(MovieCodec::H264V4l2m2m, 75, false);
        assert!(contains_pair(&v4l2, "-c:v", "h264_v4l2m2m"));
        assert!(v4l2.contains(&"-b:v".to_owned()));
        for codec in [MovieCodec::Copy, MovieCodec::Libx264] {
            let passthrough = codec_args(codec, 75, true);
            assert!(contains_pair(&passthrough, "-c", "copy"));
        }
    }

    #[test]
    fn movie_args_include_duration_faststart_and_filter() {
        let settings = MoviesSettings {
            enabled: true,
            quality: 75,
            max_length_seconds: 90,
            ..MoviesSettings::default()
        };
        let output = PathBuf::from("/tmp/out/.tmp-movie.mp4");
        let spec = MovieJobSpec {
            input_url: "rtsp://camera/stream",
            output_path: &output,
            settings: &settings,
            video_filter: Some("transpose=1"),
        };
        let args = build_movie_args(&spec);
        assert!(contains_pair(&args, "-i", "rtsp://camera/stream"));
        assert!(contains_pair(&args, "-t", "90"));
        assert!(contains_pair(&args, "-vf", "transpose=1"));
        assert!(contains_pair(&args, "-movflags", "+faststart"));
        assert!(contains_pair(&args, "-c:v", "libx264"));
        assert!(args.contains(&"-y".to_owned()));
        assert_eq!(
            args.last().map(String::as_str),
            Some("/tmp/out/.tmp-movie.mp4")
        );
    }

    #[test]
    fn copy_passthrough_skips_video_filters_and_uses_copy() {
        let settings = MoviesSettings {
            enabled: true,
            codec: MovieCodec::Libx264,
            passthrough: true,
            max_length_seconds: 30,
            ..MoviesSettings::default()
        };
        let output = PathBuf::from("/tmp/out.mp4");
        let spec = MovieJobSpec {
            input_url: "http://127.0.0.1:8080/video.mjpg",
            output_path: &output,
            settings: &settings,
            video_filter: Some("transpose=1"),
        };
        let args = build_movie_args(&spec);
        assert!(contains_pair(&args, "-c", "copy"));
        assert!(!args.contains(&"-vf".to_owned()));
        assert!(contains_pair(&args, "-t", "30"));
    }

    #[test]
    fn vaapi_args_include_device_and_upload_filter() {
        let settings = MoviesSettings {
            enabled: true,
            codec: MovieCodec::H264Vaapi,
            max_length_seconds: 15,
            ..MoviesSettings::default()
        };
        let output = PathBuf::from("/tmp/vaapi.mp4");
        let spec = MovieJobSpec {
            input_url: "rtsp://cam",
            output_path: &output,
            settings: &settings,
            video_filter: None,
        };
        let args = build_movie_args(&spec);
        assert!(contains_pair(&args, "-vaapi_device", "/dev/dri/renderD128"));
        assert!(contains_pair(&args, "-c:v", "h264_vaapi"));
        assert!(contains_pair(&args, "-vf", "format=nv12,hwupload"));
    }

    #[test]
    fn overlay_filters_escape_text_and_respect_rotation() {
        let overlay = OverlaySettings {
            left: "Cam: 'A' 50%".to_owned(),
            right: "".to_owned(),
            scale: 2,
        };
        let timestamp =
            chrono::TimeZone::with_ymd_and_hms(&chrono_tz::Europe::Berlin, 2026, 12, 30, 12, 0, 0)
                .single()
                .expect("timestamp");
        let context = RenderContext {
            timestamp,
            camera_name: "Cam",
            camera_id: 1,
            event_number: None,
            frame_number: None,
        };
        let filter = build_snapshot_filters(&FilterInputs {
            rotation: 90,
            overlay: &overlay,
            context: &context,
            drawtext_available: true,
            font_file: Some(Path::new("/usr/share/fonts/TTF/DejaVuSans.ttf")),
            bbox: Some(MotionBbox {
                x: 1,
                y: 2,
                width: 3,
                height: 4,
            }),
            draw_bbox: true,
        })
        .expect("filter");
        assert!(filter.contains("transpose=1"));
        assert!(filter.contains("drawbox=x=1:y=2:w=3:h=4"));
        assert!(filter.contains("fontsize=32"));
        assert!(filter.contains("Cam\\: \\'A\\' 50%"));
        assert!(filter.contains("x=10:y=10"));
    }

    #[test]
    fn bbox_and_drawtext_skipped_when_disabled() {
        let overlay = OverlaySettings {
            left: "Left".to_owned(),
            right: "Right".to_owned(),
            scale: 1,
        };
        let timestamp =
            chrono::TimeZone::with_ymd_and_hms(&chrono_tz::Europe::Berlin, 2026, 12, 30, 12, 0, 0)
                .single()
                .expect("timestamp");
        let context = RenderContext {
            timestamp,
            camera_name: "Cam",
            camera_id: 1,
            event_number: None,
            frame_number: None,
        };
        let filter = build_snapshot_filters(&FilterInputs {
            rotation: 0,
            overlay: &overlay,
            context: &context,
            drawtext_available: false,
            font_file: None,
            bbox: Some(MotionBbox {
                x: 0,
                y: 0,
                width: 5,
                height: 5,
            }),
            draw_bbox: false,
        });
        assert!(filter.is_none());
    }

    #[test]
    fn thumbnail_timelapse_and_snapshot_args() {
        let thumb = build_thumbnail_args(Path::new("/a.jpg"), Path::new("/b.jpg"));
        assert!(contains_pair(&thumb, "-frames:v", "1"));
        assert!(thumb.iter().any(|arg| arg.starts_with("scale=320:320")));
        let timelapse = build_timelapse_args(15, Path::new("/out.mp4"));
        assert!(contains_pair(&timelapse, "-framerate", "15"));
        assert!(contains_pair(&timelapse, "-i", "pipe:0"));
        assert!(contains_pair(&timelapse, "-c:v", "libx264"));
        let snapshot = build_snapshot_args(
            Path::new("/in.jpg"),
            Path::new("/out.jpg"),
            Some("transpose=2"),
            Some(5),
        );
        assert!(contains_pair(&snapshot, "-vf", "transpose=2"));
        assert!(contains_pair(&snapshot, "-q:v", "5"));
    }
}
