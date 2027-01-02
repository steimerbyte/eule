//! Voice capability detection, talker guards and system speaker playback.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};
use std::time::Duration;

use hub_core::{CameraConfig, CameraType, VoiceCapability, VoiceOutput, VoiceProtocol, VoiceState};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::Mutex;

use crate::CaptureError;
use crate::manager::CaptureManager;
use crate::voice_onvif::{self, CameraAudioOutput};

const SYSTEM_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_PROBE_OUTPUT_BYTES: usize = 64 * 1024;
const ONVIF_VOICE_TIMEOUT: Duration = Duration::from_secs(3);
const REASON_LIMIT: usize = 200;
const MAX_VOICE_LABEL_CHARS: usize = 40;
const PCM_WRITE_TIMEOUT: Duration = Duration::from_millis(250);
const PLAYBACK_STOP_TIMEOUT: Duration = Duration::from_millis(800);
const KILL_WAIT_TIMEOUT: Duration = Duration::from_millis(200);
const SYSTEM_UNAVAILABLE_REASON: &str = "Kein Audio-Ausgabegerät erkannt";
const CAMERA_DISABLED_REASON: &str = "Kamera deaktiviert";
const LOCAL_SPEAKER_REASON: &str = "Lokale Kamera: kein steuerbarer Lautsprecher";
const BACKCHANNEL_UNSUPPORTED_REASON: &str = "ONVIF-Rückkanal: Wiedergabe in v1 nicht unterstützt";
const NO_CAMERA_SPEAKER_REASON: &str = "Kein Kamera-Lautsprecher erkannt";
const ONVIF_PROBE_FAILED_REASON: &str = "ONVIF-Abfrage fehlgeschlagen";

struct CachedVoice {
    fingerprint: u64,
    state: VoiceState,
}

#[derive(Default)]
struct VoiceCache {
    entries: HashMap<u64, CachedVoice>,
    generations: HashMap<u64, u64>,
}

impl VoiceCache {
    fn generation(&self, camera_id: u64) -> u64 {
        self.generations.get(&camera_id).copied().unwrap_or(0)
    }

    fn bump_generation(&mut self, camera_id: u64) {
        let generation = self.generations.entry(camera_id).or_insert(0);
        *generation = generation.wrapping_add(1);
    }
}

/// In-memory voice capability cache and active talker guards.
pub(crate) struct VoiceStore {
    cache: Mutex<VoiceCache>,
    locks: Mutex<HashMap<u64, Arc<Mutex<()>>>>,
    start_lock: Mutex<()>,
    active: StdMutex<HashMap<u64, VoiceOutput>>,
}

impl VoiceStore {
    pub(crate) fn new() -> Self {
        Self {
            cache: Mutex::new(VoiceCache::default()),
            locks: Mutex::new(HashMap::new()),
            start_lock: Mutex::new(()),
            active: StdMutex::new(HashMap::new()),
        }
    }

    fn lock_active(&self) -> MutexGuard<'_, HashMap<u64, VoiceOutput>> {
        // Poison recovery is safe: `active` is a plain slot map with single insert/remove mutations.
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn active_output(&self, camera_id: u64) -> Option<VoiceOutput> {
        self.lock_active().get(&camera_id).copied()
    }

    fn ensure_idle(&self, camera_id: u64) -> Result<(), CaptureError> {
        let active = self.lock_active();
        if active.contains_key(&camera_id) {
            return Err(CaptureError::VoiceBusy(
                "Für diese Kamera ist bereits eine Sprachausgabe aktiv".to_owned(),
            ));
        }
        if !active.is_empty() {
            return Err(CaptureError::VoiceBusy(
                "Es ist bereits eine Sprachausgabe aktiv".to_owned(),
            ));
        }
        Ok(())
    }

    fn reserve(
        self: &Arc<Self>,
        camera_id: u64,
        output: VoiceOutput,
    ) -> Result<VoiceGuard, CaptureError> {
        self.ensure_idle(camera_id)?;
        self.lock_active().insert(camera_id, output);
        Ok(VoiceGuard {
            store: Arc::clone(self),
            camera_id,
        })
    }

    fn release(&self, camera_id: u64) {
        self.lock_active().remove(&camera_id);
    }

    pub(crate) async fn lock_for(&self, camera_id: u64) -> Arc<Mutex<()>> {
        self.locks
            .lock()
            .await
            .entry(camera_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    async fn generation(&self, camera_id: u64) -> u64 {
        self.cache.lock().await.generation(camera_id)
    }

    async fn cached_state(&self, camera_id: u64) -> Option<VoiceState> {
        self.cache
            .lock()
            .await
            .entries
            .get(&camera_id)
            .map(|entry| entry.state.clone())
    }

    async fn store(&self, config: &CameraConfig, state: VoiceState, generation: u64) {
        let mut cache = self.cache.lock().await;
        if cache.generation(config.id) != generation {
            return;
        }
        cache.entries.insert(
            config.id,
            CachedVoice {
                fingerprint: fingerprint(config),
                state,
            },
        );
    }

    async fn update_system_capability(
        &self,
        config: &CameraConfig,
        capability: VoiceCapability,
        generation: u64,
    ) {
        let fingerprint = fingerprint(config);
        let mut cache = self.cache.lock().await;
        if cache.generation(config.id) != generation {
            return;
        }
        match cache.entries.get_mut(&config.id) {
            Some(entry) if entry.fingerprint == fingerprint => {
                entry.state.system_speaker = capability;
            }
            _ => {
                cache.entries.insert(
                    config.id,
                    CachedVoice {
                        fingerprint,
                        state: VoiceState {
                            system_speaker: capability,
                            ..VoiceState::default()
                        },
                    },
                );
            }
        }
    }

    pub(crate) async fn invalidate(&self, camera_id: u64) {
        let mut cache = self.cache.lock().await;
        cache.bump_generation(camera_id);
        cache.entries.remove(&camera_id);
    }

    pub(crate) async fn remove_camera(&self, camera_id: u64) {
        self.invalidate(camera_id).await;
        self.locks.lock().await.remove(&camera_id);
    }

    pub(crate) async fn clear(&self) {
        let mut cache = self.cache.lock().await;
        for generation in cache.generations.values_mut() {
            *generation = generation.wrapping_add(1);
        }
        cache.entries.clear();
        drop(cache);
        self.locks.lock().await.clear();
    }
}

struct VoiceGuard {
    store: Arc<VoiceStore>,
    camera_id: u64,
}

impl Drop for VoiceGuard {
    fn drop(&mut self) {
        self.store.release(self.camera_id);
    }
}

/// Active system-speaker playback session returned by
/// [`CaptureManager::voice_start`].
///
/// Dropping the handle kills the playback process and releases the talker
/// guard; call [`VoiceTalker::finish`] for a graceful shutdown.
pub struct VoiceTalker {
    child: Child,
    stdin: Option<ChildStdin>,
    guard: Option<VoiceGuard>,
}

impl VoiceTalker {
    /// Writes raw 16 kHz mono s16le PCM bytes to the playback process.
    ///
    /// Empty frames are ignored. Each write waits at most 250 ms before
    /// failing with [`CaptureError::VoiceFailed`].
    pub async fn write_pcm(&mut self, bytes: &[u8]) -> Result<(), CaptureError> {
        if bytes.is_empty() {
            return Ok(());
        }
        match self.child.try_wait() {
            Ok(Some(_)) => return Err(playback_failed()),
            Ok(None) => {}
            Err(_) => return Err(playback_failed()),
        }
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(playback_failed());
        };
        match tokio::time::timeout(PCM_WRITE_TIMEOUT, stdin.write_all(bytes)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(playback_failed()),
            Err(_) => Err(CaptureError::VoiceFailed(
                "Zeitüberschreitung beim Senden der Audiodaten".to_owned(),
            )),
        }
    }

    /// Closes stdin, waits up to 800 ms for a clean exit, then kills the child
    /// and releases the talker guard.
    pub async fn finish(mut self) -> Result<(), CaptureError> {
        self.stdin.take();
        let outcome = match tokio::time::timeout(PLAYBACK_STOP_TIMEOUT, self.child.wait()).await {
            Ok(Ok(status)) if status.success() => Ok(()),
            Ok(Ok(_)) | Ok(Err(_)) => {
                let _ = self.child.start_kill();
                let _ = tokio::time::timeout(KILL_WAIT_TIMEOUT, self.child.wait()).await;
                Err(playback_failed())
            }
            Err(_) => {
                let _ = self.child.start_kill();
                let _ = tokio::time::timeout(KILL_WAIT_TIMEOUT, self.child.wait()).await;
                Err(CaptureError::VoiceFailed(
                    "Sprachausgabe wurde nicht rechtzeitig beendet".to_owned(),
                ))
            }
        };
        self.guard.take();
        outcome
    }
}

impl Drop for VoiceTalker {
    fn drop(&mut self) {
        self.stdin.take();
        if self.guard.take().is_some() {
            let _ = self.child.start_kill();
        }
    }
}

impl CaptureManager {
    /// Returns the cached voice state for a camera, or `None` for unknown cameras.
    ///
    /// `active` and `active_output` reflect live talkers; command and camera
    /// speaker capabilities reflect the last completed detection.
    pub async fn voice_state(&self, camera_id: u64) -> Option<VoiceState> {
        let known = self.camera_known(camera_id).await;
        let cached = self.inner.voice.cached_state(camera_id).await;
        let active = self.inner.voice.active_output(camera_id);
        if cached.is_none() && !known && active.is_none() {
            return None;
        }
        Some(with_activity(cached.unwrap_or_default(), active))
    }

    /// Refreshes system speaker and camera speaker detection for `camera` and
    /// caches the result.
    ///
    /// Disabled cameras still detect the system speaker and report
    /// `Kamera deaktiviert` for the camera speaker.
    pub async fn voice_detect(&self, camera: &CameraConfig) -> VoiceState {
        let lock = self.inner.voice.lock_for(camera.id).await;
        let _guard = lock.lock().await;
        let generation = self.inner.voice.generation(camera.id).await;
        let (system_speaker, _) = self.detect_system_speaker().await;
        let camera_speaker = self.detect_camera_speaker(camera).await;
        let stored = VoiceState {
            active: false,
            active_output: None,
            system_speaker,
            camera_speaker,
        };
        self.inner
            .voice
            .store(camera, stored.clone(), generation)
            .await;
        with_activity(stored, self.inner.voice.active_output(camera.id))
    }

    /// Starts system speaker playback for `camera` and returns the talker handle.
    ///
    /// Camera speaker output is detection-only in v1 and returns
    /// [`CaptureError::VoiceUnsupported`]. A second concurrent talker returns
    /// [`CaptureError::VoiceBusy`].
    pub async fn voice_start(
        &self,
        camera: &CameraConfig,
        output: VoiceOutput,
    ) -> Result<VoiceTalker, CaptureError> {
        if output == VoiceOutput::Camera {
            return Err(CaptureError::VoiceUnsupported(
                "Kamera-Lautsprecher wird in v1 nicht unterstützt".to_owned(),
            ));
        }
        let _start_guard = self.inner.voice.start_lock.lock().await;
        self.inner.voice.ensure_idle(camera.id)?;
        let generation = self.inner.voice.generation(camera.id).await;
        let (capability, sink) = self.detect_system_speaker().await;
        self.inner
            .voice
            .update_system_capability(camera, capability.clone(), generation)
            .await;
        if !capability.available {
            let reason = capability
                .reason
                .unwrap_or_else(|| SYSTEM_UNAVAILABLE_REASON.to_owned());
            return Err(CaptureError::VoiceUnavailable(reason));
        }
        let Some(sink) = sink else {
            return Err(CaptureError::VoiceUnavailable(
                SYSTEM_UNAVAILABLE_REASON.to_owned(),
            ));
        };
        let guard = self.inner.voice.reserve(camera.id, output)?;
        let label = sanitize_voice_label(&camera.name);
        let args = build_voice_args(&sink, &label);
        let mut child = spawn_voice_child(&self.inner.config.ffmpeg_bin, &args)?;
        let Some(stdin) = child.stdin.take() else {
            let _ = child.start_kill();
            return Err(voice_start_failed());
        };
        Ok(VoiceTalker {
            child,
            stdin: Some(stdin),
            guard: Some(guard),
        })
    }

    pub(crate) async fn apply_voice_config(&self, camera: &CameraConfig) {
        self.inner.voice.invalidate(camera.id).await;
        let manager = self.clone();
        let config = camera.clone();
        tokio::spawn(async move {
            let _ = manager.voice_detect(&config).await;
        });
    }

    pub(crate) async fn refresh_removed_voice(
        &self,
        removed_ids: &[u64],
        desired: &HashMap<u64, CameraConfig>,
    ) {
        for id in removed_ids {
            if desired.contains_key(id) {
                self.invalidate_voice(*id).await;
            } else {
                self.remove_voice_camera(*id).await;
            }
        }
    }

    pub(crate) async fn invalidate_voice(&self, camera_id: u64) {
        self.inner.voice.invalidate(camera_id).await;
    }

    pub(crate) async fn remove_voice_camera(&self, camera_id: u64) {
        self.inner.voice.remove_camera(camera_id).await;
    }

    pub(crate) async fn clear_voice(&self) {
        self.inner.voice.clear().await;
    }

    async fn detect_system_speaker(&self) -> (VoiceCapability, Option<String>) {
        let pactl_bin = self.inner.config.pactl_bin.as_path();
        let Ok(info) = run_bounded_command(
            pactl_bin,
            &["info"],
            SYSTEM_PROBE_TIMEOUT,
            MAX_PROBE_OUTPUT_BYTES,
        )
        .await
        else {
            return (unavailable_system_capability(), None);
        };
        let Some(sink) = parse_default_sink(&String::from_utf8_lossy(&info)) else {
            return (unavailable_system_capability(), None);
        };
        if sink.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
            return (unavailable_system_capability(), None);
        }
        let Ok(sinks) = run_bounded_command(
            pactl_bin,
            &["list", "short", "sinks"],
            SYSTEM_PROBE_TIMEOUT,
            MAX_PROBE_OUTPUT_BYTES,
        )
        .await
        else {
            return (unavailable_system_capability(), None);
        };
        let names = parse_sink_names(&String::from_utf8_lossy(&sinks));
        if names.iter().any(|name| name == &sink) {
            (available_system_capability(), Some(sink))
        } else {
            (unavailable_system_capability(), None)
        }
    }

    async fn detect_camera_speaker(&self, camera: &CameraConfig) -> VoiceCapability {
        if !camera.enabled {
            return unavailable_camera_capability(CAMERA_DISABLED_REASON);
        }
        match camera.camera_type {
            CameraType::Local => unavailable_camera_capability(LOCAL_SPEAKER_REASON),
            CameraType::Netcam | CameraType::Mjpeg => self.probe_camera_speaker(camera).await,
        }
    }

    async fn probe_camera_speaker(&self, camera: &CameraConfig) -> VoiceCapability {
        let probe = voice_onvif::detect(&self.inner.client, camera);
        match tokio::time::timeout(ONVIF_VOICE_TIMEOUT, probe).await {
            Ok(Ok(CameraAudioOutput::Detected)) => VoiceCapability {
                available: false,
                protocol: Some(VoiceProtocol::Onvif),
                detected: true,
                reason: Some(BACKCHANNEL_UNSUPPORTED_REASON.to_owned()),
                detected_at: Some(now_rfc3339()),
            },
            Ok(Ok(CameraAudioOutput::None)) => {
                unavailable_camera_capability(NO_CAMERA_SPEAKER_REASON)
            }
            Ok(Err(reason)) => {
                let detail = sanitize_reason(camera, &reason);
                let combined = format!("{ONVIF_PROBE_FAILED_REASON}: {detail}");
                unavailable_camera_capability(&bounded_reason(&combined))
            }
            Err(_) => unavailable_camera_capability(&format!(
                "{ONVIF_PROBE_FAILED_REASON}: Zeitüberschreitung"
            )),
        }
    }
}

fn with_activity(mut state: VoiceState, active: Option<VoiceOutput>) -> VoiceState {
    state.active = active.is_some();
    state.active_output = active;
    state
}

fn available_system_capability() -> VoiceCapability {
    VoiceCapability {
        available: true,
        protocol: Some(VoiceProtocol::System),
        detected: true,
        reason: None,
        detected_at: Some(now_rfc3339()),
    }
}

fn unavailable_system_capability() -> VoiceCapability {
    VoiceCapability {
        available: false,
        protocol: None,
        detected: true,
        reason: Some(SYSTEM_UNAVAILABLE_REASON.to_owned()),
        detected_at: Some(now_rfc3339()),
    }
}

fn unavailable_camera_capability(reason: &str) -> VoiceCapability {
    VoiceCapability {
        available: false,
        protocol: None,
        detected: true,
        reason: Some(reason.to_owned()),
        detected_at: Some(now_rfc3339()),
    }
}

fn parse_default_sink(info: &str) -> Option<String> {
    info.lines().find_map(|line| {
        let value = line.trim().strip_prefix("Default Sink:")?.trim();
        (!value.is_empty()).then(|| value.to_owned())
    })
}

fn parse_sink_names(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| line.split_whitespace().nth(1))
        .map(str::to_owned)
        .collect()
}

async fn run_bounded_command(
    bin: &Path,
    args: &[&str],
    timeout: Duration,
    max_stdout: usize,
) -> Result<Vec<u8>, ()> {
    let mut command = Command::new(bin);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|_| ())?;
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.start_kill();
        return Err(());
    };
    let mut bytes = Vec::new();
    let collect = async {
        let mut buffer = [0_u8; 4096];
        loop {
            let count = stdout.read(&mut buffer).await.map_err(|_| ())?;
            if count == 0 {
                break;
            }
            if bytes.len().saturating_add(count) > max_stdout {
                return Err(());
            }
            bytes.extend_from_slice(&buffer[..count]);
        }
        child.wait().await.map_err(|_| ())
    };
    let outcome = tokio::time::timeout(timeout, collect).await;
    match outcome {
        Ok(Ok(status)) if status.success() => Ok(bytes),
        Ok(Ok(_)) | Ok(Err(())) | Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(KILL_WAIT_TIMEOUT, child.wait()).await;
            Err(())
        }
    }
}

fn spawn_voice_child(bin: &Path, args: &[String]) -> Result<Child, CaptureError> {
    let mut command = Command::new(bin);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command.spawn().map_err(|_| voice_start_failed())
}

fn build_voice_args(sink: &str, label: &str) -> Vec<String> {
    vec![
        "-hide_banner".to_owned(),
        "-nostdin".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-f".to_owned(),
        "s16le".to_owned(),
        "-ar".to_owned(),
        "16000".to_owned(),
        "-ac".to_owned(),
        "1".to_owned(),
        "-i".to_owned(),
        "pipe:0".to_owned(),
        "-f".to_owned(),
        "pulse".to_owned(),
        "-device".to_owned(),
        sink.to_owned(),
        "-stream_name".to_owned(),
        format!("Eule {label}"),
        label.to_owned(),
    ]
}

fn sanitize_voice_label(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_' | '.' | '(' | ')') {
                ch
            } else {
                ' '
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let bounded: String = collapsed.chars().take(MAX_VOICE_LABEL_CHARS).collect();
    let trimmed = bounded.trim();
    if trimmed.is_empty() {
        "Kamera".to_owned()
    } else {
        trimmed.to_owned()
    }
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
    let cleaned = strip_urls(&cleaned);
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        "Sprachausgabe fehlgeschlagen".to_owned()
    } else {
        bounded_reason(&collapsed)
    }
}

fn strip_urls(text: &str) -> String {
    text.split_whitespace()
        .map(|token| if token.contains("://") { "***" } else { token })
        .collect::<Vec<_>>()
        .join(" ")
}

fn bounded_reason(text: &str) -> String {
    text.chars().take(REASON_LIMIT).collect()
}

fn playback_failed() -> CaptureError {
    CaptureError::VoiceFailed("Sprachausgabe fehlgeschlagen".to_owned())
}

fn voice_start_failed() -> CaptureError {
    CaptureError::VoiceFailed("Sprachausgabe konnte nicht gestartet werden".to_owned())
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
    config.ptz.device_url.hash(&mut hasher);
    config.ptz.profile_token.hash(&mut hasher);
    config.ptz.username.hash(&mut hasher);
    config.ptz.password.hash(&mut hasher);
    let output = match config.voice.output {
        VoiceOutput::System => 0_u8,
        VoiceOutput::Camera => 1,
    };
    output.hash(&mut hasher);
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
    fn sanitize_reason_redacts_credentials_and_userinfo_and_bounds_length() {
        let mut camera = CameraConfig::default();
        camera.source_username = "source-user".to_owned();
        camera.source_password = "source-secret".to_owned();
        camera.ptz.username = "ptz-user".to_owned();
        camera.ptz.password = "ptz-secret".to_owned();
        let text = format!(
            "rtsp://source-user:source-secret@cam.local/live ptz-user ptz-secret {}",
            "x".repeat(500)
        );
        let cleaned = sanitize_reason(&camera, &text);
        for secret in [
            "source-user",
            "source-secret",
            "ptz-user",
            "ptz-secret",
            "cam.local",
            "://",
        ] {
            assert!(!cleaned.contains(secret), "leaked {secret}: {cleaned}");
        }
        assert!(cleaned.chars().count() <= REASON_LIMIT);
    }

    #[test]
    fn voice_label_is_sanitized_and_truncated() {
        assert_eq!(sanitize_voice_label("Front Door"), "Front Door");
        assert_eq!(
            sanitize_voice_label("Cam; $(reboot) & `x`\n"),
            "Cam (reboot) x"
        );
        assert!(!sanitize_voice_label("Cam; $(reboot) & `x`").contains([';', '$', '&', '`']));
        assert_eq!(sanitize_voice_label("   "), "Kamera");
        let long = "a".repeat(100);
        assert_eq!(sanitize_voice_label(&long).chars().count(), 40);
    }

    #[test]
    fn pulse_args_are_fixed_and_use_valid_ffmpeg_options() {
        let args = build_voice_args("fake_sink", "Front Door");
        let joined = args.join(" ");
        assert_eq!(
            joined,
            "-hide_banner -nostdin -loglevel error -f s16le -ar 16000 -ac 1 -i pipe:0 -f pulse -device fake_sink -stream_name Eule Front Door Front Door"
        );
        assert!(!joined.contains("sh -c"));
    }

    #[test]
    fn sink_parsing_handles_pactl_output() {
        let info =
            "Server Name: PulseAudio\nDefault Sink: alsa_output.speaker\nDefault Source: mic\n";
        assert_eq!(
            parse_default_sink(info).as_deref(),
            Some("alsa_output.speaker")
        );
        assert_eq!(parse_default_sink("Server Name: PulseAudio\n"), None);
        assert_eq!(parse_default_sink("Default Sink:   \n"), None);
        let sinks = "0\talsa_output.speaker\tPipeWire\ts16le\tRUNNING\n1\talsa_output.hdmi\tPipeWire\ts16le\tSUSPENDED\n";
        assert_eq!(
            parse_sink_names(sinks),
            vec!["alsa_output.speaker", "alsa_output.hdmi"]
        );
    }

    #[tokio::test]
    async fn stale_detection_result_is_not_cached_after_invalidation() {
        let store = Arc::new(VoiceStore::new());
        let camera = CameraConfig {
            id: 1,
            ..CameraConfig::default()
        };
        let stale_generation = store.generation(camera.id).await;
        store.invalidate(camera.id).await;
        store
            .store(&camera, VoiceState::default(), stale_generation)
            .await;
        assert!(store.cached_state(camera.id).await.is_none());
        let fresh_generation = store.generation(camera.id).await;
        store
            .store(&camera, VoiceState::default(), fresh_generation)
            .await;
        assert!(store.cached_state(camera.id).await.is_some());
        store.remove_camera(camera.id).await;
        assert!(store.cached_state(camera.id).await.is_none());
    }

    #[test]
    fn fingerprint_changes_with_detection_fields() {
        let base = CameraConfig::default();
        let initial = fingerprint(&base);
        let mut changed = base.clone();
        changed.source_url = "rtsp://cam/live".to_owned();
        assert_ne!(initial, fingerprint(&changed));
        changed.source_url.clear();
        changed.ptz.device_url = "http://192.0.2.50/onvif/device_service".to_owned();
        assert_ne!(initial, fingerprint(&changed));
    }
}
