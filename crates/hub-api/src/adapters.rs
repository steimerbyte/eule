//! Adapters connecting hub-motion and hub-media callbacks to the store,
//! notifications and media pipeline.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use hub_capture::CaptureManager;
use hub_core::{CameraConfig, EventType, MediaItem, MovieMode};
use hub_integrations::{BoundingBox, NotificationContext, NotificationService};
use hub_media::{MovieEventSink, SnapshotMeta};
use hub_motion::{
    MotionBbox as MotionEventBbox, MotionError, MotionEventEnd, MotionEventStart, MotionEventStore,
    MotionFrame, MotionSink, NewMotionEvent, SnapshotReason, SnapshotRequest,
};
use hub_store::{NewEvent, Store};

use crate::error::ApiError;
use crate::state::{SharedMedia, current_media};

/// Persists motion event start/end records in the hub store.
pub struct StoreEventAdapter {
    pub(crate) store: Arc<Store>,
}

impl MotionEventStore for StoreEventAdapter {
    fn start_event<'a>(&'a self, event: NewMotionEvent) -> BoxFuture<'a, Result<u64, MotionError>> {
        Box::pin(async move {
            let details =
                serde_json::to_string(&event.metadata).unwrap_or_else(|_| "{}".to_owned());
            let new_event = NewEvent {
                camera_id: event.camera_id,
                event_type: EventType::Motion,
                started_at: event.started_at,
                ended_at: None,
                details,
                picture_path: None,
                movie_path: None,
            };
            self.store
                .create_event(&new_event)
                .map(|record| record.id)
                .map_err(|error| MotionError::Store(error.to_string()))
        })
    }

    fn end_event<'a>(
        &'a self,
        event_id: u64,
        ended_at: &'a str,
    ) -> BoxFuture<'a, Result<(), MotionError>> {
        Box::pin(async move {
            self.store
                .end_event(event_id, ended_at)
                .map(|_| ())
                .map_err(|error| MotionError::Store(error.to_string()))
        })
    }
}

/// Motion sink that stores snapshots, drives movies, notifications and uploads.
pub struct HubMotionSink {
    pub(crate) store: Arc<Store>,
    pub(crate) media: SharedMedia,
    pub(crate) capture: Arc<CaptureManager>,
    pub(crate) notifications: NotificationService,
}

impl MotionSink for HubMotionSink {
    fn on_event_start<'a>(
        &'a self,
        event: MotionEventStart,
    ) -> BoxFuture<'a, Result<(), MotionError>> {
        Box::pin(async move { self.handle_event_start(event).await })
    }

    fn on_motion_frame<'a>(&'a self, frame: MotionFrame) -> BoxFuture<'a, Result<(), MotionError>> {
        Box::pin(async move {
            let _ = frame;
            Ok(())
        })
    }

    fn on_event_end<'a>(&'a self, event: MotionEventEnd) -> BoxFuture<'a, Result<(), MotionError>> {
        Box::pin(async move { self.handle_event_end(event).await })
    }

    fn on_snapshot_request<'a>(
        &'a self,
        request: SnapshotRequest,
    ) -> BoxFuture<'a, Result<(), MotionError>> {
        Box::pin(async move { self.handle_snapshot_request(request).await })
    }
}

impl HubMotionSink {
    fn camera(&self, camera_id: u64) -> Result<Option<CameraConfig>, MotionError> {
        self.store
            .get_camera(camera_id)
            .map_err(|error| MotionError::Store(error.to_string()))
    }

    async fn handle_event_start(&self, event: MotionEventStart) -> Result<(), MotionError> {
        let Some(camera) = self.camera(event.camera_id)? else {
            return Ok(());
        };
        let timestamp = parse_timestamp(&event.timestamp);
        let bbox = integration_bbox(event.metadata.bbox);
        self.notifications.notify_event_start(
            &camera,
            event.event_id,
            NotificationContext {
                timestamp,
                event_type: Some("motion".to_owned()),
                bbox,
                picture: Some(event.jpeg.clone()),
                picture_path: None,
                movie_path: None,
                movie: None,
            },
        );
        let media = current_media(&self.media);
        if camera.movies.enabled && camera.movies.mode == MovieMode::MotionTriggered {
            if let Err(error) = media
                .motion_event_started(&camera, event.event_id as i64)
                .await
            {
                tracing::warn!(camera_id = camera.id, error = %error, "starting movie failed");
            }
            let _ = self
                .capture
                .set_recording(camera.id, media.is_recording(camera.id))
                .await;
        }
        if event.metadata.debug
            && let Err(error) = self
                .save_picture(
                    &camera,
                    &event.jpeg,
                    "debug",
                    Some(event.event_id),
                    &event.timestamp,
                    event.metadata.bbox,
                )
                .await
        {
            tracing::warn!(camera_id = camera.id, error = %error, "debug snapshot failed");
        }
        Ok(())
    }

    async fn handle_event_end(&self, event: MotionEventEnd) -> Result<(), MotionError> {
        let Some(camera) = self.camera(event.camera_id)? else {
            return Ok(());
        };
        self.notifications.notify_event_end(
            &camera,
            event.event_id,
            NotificationContext {
                timestamp: parse_timestamp(&event.ended_at),
                event_type: Some("motion".to_owned()),
                bbox: None,
                picture: None,
                picture_path: None,
                movie_path: None,
                movie: None,
            },
        );
        let media = current_media(&self.media);
        if let Err(error) = media
            .motion_event_ended(&camera, event.event_id as i64)
            .await
        {
            tracing::warn!(camera_id = camera.id, error = %error, "ending movie failed");
        }
        let _ = self
            .capture
            .set_recording(camera.id, media.is_recording(camera.id))
            .await;
        Ok(())
    }

    async fn handle_snapshot_request(&self, request: SnapshotRequest) -> Result<(), MotionError> {
        let Some(camera) = self.camera(request.camera_id)? else {
            return Ok(());
        };
        self.save_picture(
            &camera,
            &request.jpeg,
            snapshot_reason_name(request.reason),
            request.event_id,
            &request.timestamp,
            request.metadata.bbox,
        )
        .await?;
        Ok(())
    }

    async fn save_picture(
        &self,
        camera: &CameraConfig,
        jpeg: &[u8],
        reason: &str,
        event_id: Option<u64>,
        timestamp: &str,
        bbox: Option<MotionEventBbox>,
    ) -> Result<MediaItem, MotionError> {
        let media = current_media(&self.media);
        let meta = SnapshotMeta {
            captured_at: parse_timestamp(timestamp).map(SystemTime::from),
            frame_number: None,
            bbox: media_bbox(bbox),
        };
        let item = media
            .save_snapshot(
                camera.id,
                camera,
                jpeg,
                reason,
                event_id.map(|id| id as i64),
                &meta,
            )
            .await
            .map_err(|error| MotionError::Sink(error.to_string()))?;
        if let Some(event_id) = event_id {
            let _ = self.store.set_event_picture_path(event_id, &item.path);
        }
        let absolute = media
            .resolve_media_path(&item.path)
            .unwrap_or_else(|_| media.media_root().join(&item.path));
        self.notifications.notify_picture_saved(
            camera,
            event_id.unwrap_or(0),
            NotificationContext {
                timestamp: parse_timestamp(timestamp),
                event_type: Some("snapshot".to_owned()),
                bbox: integration_bbox(bbox),
                picture: None,
                picture_path: Some(absolute),
                movie_path: None,
                movie: None,
            },
        );
        Ok(item)
    }
}

/// Saves a manual snapshot for the built-in `snapshot` action and records a
/// `snapshot` event plus picture-save notification/upload.
pub async fn save_manual_snapshot(
    state: &crate::state::AppState,
    camera: &CameraConfig,
) -> Result<MediaItem, ApiError> {
    if !camera.pictures.enabled || !camera.pictures.manual_snapshot {
        return Err(ApiError::bad_request("manual snapshots are disabled"));
    }
    let jpeg = state.capture.get_snapshot(camera.id).await?;
    let media = state.current_media();
    let item = media
        .save_manual_snapshot(camera, &jpeg, None, &SnapshotMeta::default())
        .await?;
    let now = hub_store::format_rfc3339_utc(SystemTime::now());
    let event = state
        .store
        .create_event(&NewEvent {
            camera_id: camera.id,
            event_type: EventType::Snapshot,
            started_at: now.clone(),
            ended_at: Some(now),
            details: "manual snapshot".to_owned(),
            picture_path: Some(item.path.clone()),
            movie_path: None,
        })
        .ok();
    let event_id = event.map(|record| record.id).unwrap_or(0);
    let absolute = media
        .resolve_media_path(&item.path)
        .unwrap_or_else(|_| media.media_root().join(&item.path));
    state.notifications.notify_picture_saved(
        camera,
        event_id,
        NotificationContext {
            timestamp: None,
            event_type: Some("snapshot".to_owned()),
            bbox: None,
            picture: None,
            picture_path: Some(absolute),
            movie_path: None,
            movie: None,
        },
    );
    Ok(item)
}

/// Movie event sink: links finalized movie files to events and notifications.
pub struct MovieEventSinkImpl {
    store: Arc<Store>,
    notifications: NotificationService,
    media_root: PathBuf,
}

impl MovieEventSinkImpl {
    /// Builds a sink using the given media root for relative paths.
    pub fn new(store: Arc<Store>, notifications: NotificationService, media_root: PathBuf) -> Self {
        Self {
            store,
            notifications,
            media_root,
        }
    }
}

impl MovieEventSink for MovieEventSinkImpl {
    fn on_movie_saved(&self, camera_id: u64, path: &Path, event_id: Option<i64>) {
        let camera = match self.store.get_camera(camera_id) {
            Ok(Some(camera)) => camera,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(camera_id, error = %error, "movie sink camera lookup failed");
                return;
            }
        };
        let relative = path
            .strip_prefix(&self.media_root)
            .ok()
            .map(|rel| rel.to_string_lossy().replace('\\', "/"));
        let now = hub_store::format_rfc3339_utc(SystemTime::now());
        let mut notification_event_id = event_id.and_then(|id| u64::try_from(id).ok()).unwrap_or(0);
        if let Some(relative) = relative.as_deref() {
            let updated = event_id
                .and_then(|id| u64::try_from(id).ok())
                .filter(|id| *id > 0)
                .is_some_and(|id| {
                    self.store
                        .set_event_movie_path(id, relative)
                        .unwrap_or(false)
                });
            if !updated {
                match self.store.create_event(&NewEvent {
                    camera_id,
                    event_type: EventType::Movie,
                    started_at: now.clone(),
                    ended_at: Some(now),
                    details: "movie saved".to_owned(),
                    picture_path: None,
                    movie_path: Some(relative.to_owned()),
                }) {
                    Ok(record) => notification_event_id = record.id,
                    Err(error) => {
                        tracing::warn!(camera_id, error = %error, "movie event insert failed")
                    }
                }
            }
        }
        self.notifications.notify_movie_saved(
            &camera,
            notification_event_id,
            NotificationContext {
                timestamp: None,
                event_type: Some("movie".to_owned()),
                bbox: None,
                picture: None,
                picture_path: None,
                movie_path: Some(path.to_path_buf()),
                movie: None,
            },
        );
    }
}

fn snapshot_reason_name(reason: SnapshotReason) -> &'static str {
    match reason {
        SnapshotReason::PreCapture => "pre_capture",
        SnapshotReason::PostCapture => "post_capture",
        SnapshotReason::MotionTriggered => "motion",
        SnapshotReason::MotionTriggeredOne => "motion_one",
        SnapshotReason::Interval => "interval",
        SnapshotReason::AllFrames => "all_frames",
        SnapshotReason::Manual => "manual",
    }
}

fn media_bbox(bbox: Option<MotionEventBbox>) -> Option<hub_media::MotionBbox> {
    bbox.map(|bbox| hub_media::MotionBbox {
        x: bbox.x,
        y: bbox.y,
        width: bbox.width,
        height: bbox.height,
    })
}

fn integration_bbox(bbox: Option<MotionEventBbox>) -> Option<BoundingBox> {
    bbox.map(|bbox| BoundingBox {
        x: bbox.x,
        y: bbox.y,
        width: bbox.width,
        height: bbox.height,
    })
}

fn parse_timestamp(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|parsed| parsed.with_timezone(&Utc))
}
