//! PTZ capability cache and control dispatch for `CaptureManager`.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;

use hub_core::{CameraConfig, CameraType, PtzCapability, PtzProtocol};
use tokio::sync::Mutex;

use crate::CaptureError;
use crate::manager::CaptureManager;
use crate::ptz_onvif::{self, OnvifConnection};
use crate::ptz_v4l2::{self, V4l2Connection};

const ONVIF_DETECT_TIMEOUT: Duration = Duration::from_secs(3);
const REASON_LIMIT: usize = 200;
const DISABLED_REASON: &str = "Kamera deaktiviert";
const PTZ_DISABLED_REASON: &str = "PTZ deaktiviert";

#[derive(Clone)]
enum PtzContext {
    Onvif(OnvifConnection),
    V4l2(V4l2Connection),
}

struct CachedPtz {
    fingerprint: u64,
    capability: PtzCapability,
    context: Option<PtzContext>,
}

/// In-memory PTZ cache and per-camera operation locks.
pub(crate) struct PtzStore {
    entries: Mutex<HashMap<u64, CachedPtz>>,
    locks: Mutex<HashMap<u64, Arc<Mutex<()>>>>,
}

impl PtzStore {
    pub(crate) fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            locks: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) async fn capability(&self, camera_id: u64) -> PtzCapability {
        self.entries
            .lock()
            .await
            .get(&camera_id)
            .map(|entry| entry.capability.clone())
            .unwrap_or_default()
    }

    pub(crate) async fn lock_for(&self, camera_id: u64) -> Arc<Mutex<()>> {
        let mut locks = self.locks.lock().await;
        locks
            .entry(camera_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    async fn cached(&self, config: &CameraConfig) -> Option<(PtzCapability, Option<PtzContext>)> {
        let fingerprint = fingerprint(config);
        let entries = self.entries.lock().await;
        entries
            .get(&config.id)
            .filter(|entry| entry.fingerprint == fingerprint)
            .map(|entry| (entry.capability.clone(), entry.context.clone()))
    }

    async fn store(
        &self,
        config: &CameraConfig,
        capability: PtzCapability,
        context: Option<PtzContext>,
    ) {
        let cached = CachedPtz {
            fingerprint: fingerprint(config),
            capability,
            context,
        };
        self.entries.lock().await.insert(config.id, cached);
    }

    pub(crate) async fn invalidate(&self, camera_id: u64) {
        self.entries.lock().await.remove(&camera_id);
    }

    pub(crate) async fn remove_camera(&self, camera_id: u64) {
        self.entries.lock().await.remove(&camera_id);
        self.locks.lock().await.remove(&camera_id);
    }

    pub(crate) async fn clear(&self) {
        self.entries.lock().await.clear();
        self.locks.lock().await.clear();
    }
}

impl CaptureManager {
    /// Returns the cached PTZ capability for a camera (undetected default if never probed).
    pub async fn ptz_state(&self, camera_id: u64) -> PtzCapability {
        self.inner.ptz.capability(camera_id).await
    }

    /// Runs or refreshes PTZ detection for `camera` and caches the result.
    pub async fn ptz_detect(&self, camera: &CameraConfig) -> PtzCapability {
        let lock = self.inner.ptz.lock_for(camera.id).await;
        let _guard = lock.lock().await;
        let (capability, _) = self.detect_locked(camera).await;
        capability
    }

    /// Moves a PTZ camera by normalized pan/tilt/zoom values in `[-1.0, 1.0]`.
    ///
    /// All-zero input is equivalent to [`CaptureManager::ptz_stop`].
    pub async fn ptz_move(
        &self,
        camera: &CameraConfig,
        pan: f64,
        tilt: f64,
        zoom: f64,
    ) -> Result<PtzCapability, CaptureError> {
        validate_axis("pan", pan)?;
        validate_axis("tilt", tilt)?;
        validate_axis("zoom", zoom)?;
        let lock = self.inner.ptz.lock_for(camera.id).await;
        let _guard = lock.lock().await;
        let (capability, context) = self.ensure_detected_locked(camera).await;
        if !capability.available {
            return Err(unavailable_error(&capability));
        }
        let Some(mut context) = context else {
            return Err(CaptureError::PtzUnavailable(
                "PTZ context unavailable".to_owned(),
            ));
        };
        let stopped = pan == 0.0 && tilt == 0.0 && zoom == 0.0;
        match &mut context {
            PtzContext::Onvif(connection) => {
                let result = if stopped {
                    ptz_onvif::stop(&self.inner.client, connection).await
                } else {
                    ptz_onvif::continuous_move(&self.inner.client, connection, pan, tilt, zoom)
                        .await
                };
                result.map_err(|error| ptz_failed(camera, &error))?;
            }
            PtzContext::V4l2(connection) => {
                if !stopped {
                    ptz_v4l2::apply_move(
                        &self.inner.config.v4l2_ctl_bin,
                        connection,
                        pan,
                        tilt,
                        zoom,
                    )
                    .await
                    .map_err(|error| ptz_failed(camera, &error))?;
                }
            }
        }
        self.finish_control(camera, capability, context).await
    }

    /// Stops all PTZ movement for a camera.
    pub async fn ptz_stop(&self, camera: &CameraConfig) -> Result<PtzCapability, CaptureError> {
        let lock = self.inner.ptz.lock_for(camera.id).await;
        let _guard = lock.lock().await;
        let (capability, context) = self.ensure_detected_locked(camera).await;
        if !capability.available {
            return Err(unavailable_error(&capability));
        }
        let Some(context) = context else {
            return Err(CaptureError::PtzUnavailable(
                "PTZ context unavailable".to_owned(),
            ));
        };
        if let PtzContext::Onvif(connection) = &context {
            ptz_onvif::stop(&self.inner.client, connection)
                .await
                .map_err(|error| ptz_failed(camera, &error))?;
        }
        self.finish_control(camera, capability, context).await
    }

    pub(crate) async fn apply_ptz_config(&self, camera: &CameraConfig) {
        if !camera.enabled {
            self.store_unavailable(camera, DISABLED_REASON).await;
            return;
        }
        if !camera.ptz.enabled {
            self.store_unavailable(camera, PTZ_DISABLED_REASON).await;
            return;
        }
        self.inner.ptz.invalidate(camera.id).await;
        let manager = self.clone();
        let config = camera.clone();
        tokio::spawn(async move {
            let _ = manager.ptz_detect(&config).await;
        });
    }

    pub(crate) async fn invalidate_ptz(&self, camera_id: u64) {
        self.inner.ptz.invalidate(camera_id).await;
    }

    pub(crate) async fn remove_ptz_camera(&self, camera_id: u64) {
        self.inner.ptz.remove_camera(camera_id).await;
    }

    pub(crate) async fn clear_ptz(&self) {
        self.inner.ptz.clear().await;
    }

    async fn store_unavailable(&self, camera: &CameraConfig, reason: &str) {
        let capability = PtzCapability {
            available: false,
            protocol: None,
            detected: true,
            reason: Some(reason.to_owned()),
            detected_at: Some(now_rfc3339()),
        };
        self.inner.ptz.store(camera, capability, None).await;
    }

    async fn detect_locked(&self, camera: &CameraConfig) -> (PtzCapability, Option<PtzContext>) {
        let (capability, context) = self.probe_camera(camera).await;
        self.inner
            .ptz
            .store(camera, capability.clone(), context.clone())
            .await;
        (capability, context)
    }

    async fn probe_camera(&self, camera: &CameraConfig) -> (PtzCapability, Option<PtzContext>) {
        if !camera.enabled {
            return (unavailable_capability(DISABLED_REASON), None);
        }
        if !camera.ptz.enabled {
            return (unavailable_capability(PTZ_DISABLED_REASON), None);
        }
        match camera.camera_type {
            CameraType::Local => self.probe_v4l2(camera).await,
            CameraType::Netcam | CameraType::Mjpeg => self.probe_onvif(camera).await,
        }
    }

    async fn probe_onvif(&self, camera: &CameraConfig) -> (PtzCapability, Option<PtzContext>) {
        let detect = ptz_onvif::detect(&self.inner.client, camera);
        match tokio::time::timeout(ONVIF_DETECT_TIMEOUT, detect).await {
            Ok(Ok(connection)) => (
                available_capability(PtzProtocol::Onvif),
                Some(PtzContext::Onvif(connection)),
            ),
            Ok(Err(reason)) => (
                unavailable_capability(&sanitize_reason(camera, &reason)),
                None,
            ),
            Err(_) => (unavailable_capability("ONVIF detection timed out"), None),
        }
    }

    async fn probe_v4l2(&self, camera: &CameraConfig) -> (PtzCapability, Option<PtzContext>) {
        match ptz_v4l2::detect(&self.inner.config.v4l2_ctl_bin, camera).await {
            Ok(connection) => (
                available_capability(PtzProtocol::V4l2),
                Some(PtzContext::V4l2(connection)),
            ),
            Err(reason) => (
                unavailable_capability(&sanitize_reason(camera, &reason)),
                None,
            ),
        }
    }

    async fn ensure_detected_locked(
        &self,
        camera: &CameraConfig,
    ) -> (PtzCapability, Option<PtzContext>) {
        if let Some((capability, context)) = self.inner.ptz.cached(camera).await
            && capability.detected
            && (context.is_some() || !capability.available)
        {
            return (capability, context);
        }
        self.detect_locked(camera).await
    }

    async fn finish_control(
        &self,
        camera: &CameraConfig,
        mut capability: PtzCapability,
        context: PtzContext,
    ) -> Result<PtzCapability, CaptureError> {
        capability.detected_at = Some(now_rfc3339());
        self.inner
            .ptz
            .store(camera, capability.clone(), Some(context))
            .await;
        Ok(capability)
    }
}

fn available_capability(protocol: PtzProtocol) -> PtzCapability {
    PtzCapability {
        available: true,
        protocol: Some(protocol),
        detected: true,
        reason: None,
        detected_at: Some(now_rfc3339()),
    }
}

fn unavailable_capability(reason: &str) -> PtzCapability {
    PtzCapability {
        available: false,
        protocol: None,
        detected: true,
        reason: Some(reason.to_owned()),
        detected_at: Some(now_rfc3339()),
    }
}

fn unavailable_error(capability: &PtzCapability) -> CaptureError {
    let reason = capability
        .reason
        .as_deref()
        .filter(|reason| !reason.is_empty())
        .unwrap_or("PTZ unavailable");
    CaptureError::PtzUnavailable(reason.to_owned())
}

fn ptz_failed(camera: &CameraConfig, message: &str) -> CaptureError {
    CaptureError::PtzFailed(sanitize_reason(camera, message))
}

fn validate_axis(name: &str, value: f64) -> Result<(), CaptureError> {
    if !value.is_finite() || !(-1.0..=1.0).contains(&value) {
        return Err(CaptureError::InvalidArgument(format!(
            "{name} must be a finite number between -1.0 and 1.0"
        )));
    }
    Ok(())
}

fn sanitize_reason(camera: &CameraConfig, message: &str) -> String {
    let mut cleaned = message.to_owned();
    for secret in [
        camera.source_password.as_str(),
        camera.ptz.password.as_str(),
        camera.source_username.as_str(),
        camera.ptz.username.as_str(),
    ] {
        if !secret.is_empty() {
            cleaned = cleaned.replace(secret, "***");
        }
    }
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let bounded: String = collapsed.chars().take(REASON_LIMIT).collect();
    if bounded.is_empty() {
        "PTZ request failed".to_owned()
    } else {
        bounded
    }
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn fingerprint(config: &CameraConfig) -> u64 {
    let mut hasher = DefaultHasher::new();
    config.enabled.hash(&mut hasher);
    let camera_type = match config.camera_type {
        CameraType::Local => 0_u8,
        CameraType::Netcam => 1,
        CameraType::Mjpeg => 2,
    };
    camera_type.hash(&mut hasher);
    config.device.hash(&mut hasher);
    config.source_url.hash(&mut hasher);
    config.source_username.hash(&mut hasher);
    config.source_password.hash(&mut hasher);
    config.ptz.enabled.hash(&mut hasher);
    config.ptz.device_url.hash(&mut hasher);
    config.ptz.profile_token.hash(&mut hasher);
    config.ptz.username.hash(&mut hasher);
    config.ptz.password.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(
        clippy::field_reassign_with_default,
        reason = "test builds a camera with credential fields for sanitization"
    )]
    fn sanitize_reason_redacts_both_credential_pairs_and_bounds_length() {
        let mut camera = CameraConfig::default();
        camera.source_username = "source-user".to_owned();
        camera.source_password = "source-secret".to_owned();
        camera.ptz.username = "ptz-user".to_owned();
        camera.ptz.password = "ptz-secret".to_owned();
        let text = format!(
            "source-user source-secret ptz-user ptz-secret {}",
            "x".repeat(500)
        );
        let cleaned = sanitize_reason(&camera, &text);
        assert!(!cleaned.contains("source-user"));
        assert!(!cleaned.contains("source-secret"));
        assert!(!cleaned.contains("ptz-user"));
        assert!(!cleaned.contains("ptz-secret"));
        assert!(cleaned.chars().count() <= REASON_LIMIT);
    }

    #[test]
    fn fingerprint_changes_with_ptz_and_source_fields() {
        let base = CameraConfig::default();
        let initial = fingerprint(&base);
        let mut changed = base.clone();
        changed.ptz.device_url = "http://192.0.2.50/onvif/device_service".to_owned();
        assert_ne!(initial, fingerprint(&changed));
        changed.ptz.device_url.clear();
        changed.ptz.password = "secret".to_owned();
        assert_ne!(initial, fingerprint(&changed));
        changed.ptz.password.clear();
        changed.source_url = "rtsp://cam/live".to_owned();
        assert_ne!(initial, fingerprint(&changed));
    }

    #[test]
    fn validate_axis_rejects_non_finite_and_out_of_range() {
        assert!(validate_axis("pan", -1.0).is_ok());
        assert!(validate_axis("pan", 1.0).is_ok());
        assert!(matches!(
            validate_axis("pan", f64::NAN),
            Err(CaptureError::InvalidArgument(_))
        ));
        assert!(matches!(
            validate_axis("tilt", f64::INFINITY),
            Err(CaptureError::InvalidArgument(_))
        ));
        assert!(matches!(
            validate_axis("zoom", 1.01),
            Err(CaptureError::InvalidArgument(_))
        ));
    }
}
