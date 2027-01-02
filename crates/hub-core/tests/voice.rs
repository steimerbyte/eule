#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::field_reassign_with_default,
    reason = "tests assert with expect/unwrap/panic and start from CameraConfig::default() to exercise voice serde and validation"
)]

use hub_core::{
    CameraConfig, CameraPublic, CameraState, CameraUrls, CoreError, VoiceCapability, VoiceOutput,
    VoiceProtocol, VoiceSettings, VoiceSettingsPublic, VoiceState,
};
use serde_json::{Value, json};

fn default_camera_value() -> Value {
    serde_json::to_value(CameraConfig::default()).expect("default camera serializes")
}

#[test]
fn default_camera_config_omits_voice_for_rollback_safety() {
    let camera = CameraConfig::default();
    camera.validate().expect("default camera validates");
    assert_eq!(camera.voice, VoiceSettings::default());
    assert_eq!(camera.voice.output, VoiceOutput::System);
    assert!(camera.voice.is_default());

    let value = default_camera_value();
    assert!(
        value.get("voice").is_none(),
        "default voice settings must not be serialized: {value}"
    );

    let encoded = serde_json::to_string(&camera).expect("serialize camera");
    assert!(!encoded.contains("\"voice\""));

    let legacy: CameraConfig =
        serde_json::from_value(value).expect("legacy JSON without voice still parses");
    assert_eq!(legacy.voice, VoiceSettings::default());
    assert!(legacy.voice.is_default());
}

#[test]
fn voice_settings_serialize_only_when_non_default_and_reject_unknown_fields() {
    let mut camera = CameraConfig::default();
    camera.voice.output = VoiceOutput::Camera;

    let value = serde_json::to_value(&camera).expect("serialize non-default voice");
    assert_eq!(value["voice"], json!({"output": "camera"}));
    assert!(!camera.voice.is_default());

    let roundtrip: CameraConfig =
        serde_json::from_value(value).expect("non-default voice round-trips");
    assert_eq!(roundtrip.voice.output, VoiceOutput::Camera);

    let explicit_system: CameraConfig =
        serde_json::from_value(json!({"voice": {"output": "system"}}))
            .expect("explicit system output parses");
    assert!(explicit_system.voice.is_default());
    let reserialized = serde_json::to_value(&explicit_system).expect("serialize");
    assert!(
        reserialized.get("voice").is_none(),
        "explicit default must be omitted on serialize"
    );

    assert!(serde_json::from_value::<CameraConfig>(json!({"voice": {"bogus": true}})).is_err());
    assert!(
        serde_json::from_value::<CameraConfig>(json!({"voice": {"output": "bluetooth"}})).is_err()
    );
    assert!(serde_json::from_value::<CameraConfig>(json!({"voice": null})).is_err());
}

#[test]
fn camera_output_validation_is_rejected_in_v1() {
    let mut camera = CameraConfig::default();
    camera.voice.output = VoiceOutput::Camera;
    let error = camera.validate().expect_err("camera output rejected");
    let CoreError::Validation { field, message } = error;
    assert_eq!(field, "voice.output");
    assert!(message.contains("not supported in v1"), "{message}");

    let settings = VoiceSettings {
        output: VoiceOutput::Camera,
    };
    assert!(settings.validate().is_err());
    assert!(VoiceSettings::default().validate().is_ok());
}

#[test]
fn voice_wire_names_and_display_match_contract() {
    assert_eq!(VoiceOutput::default(), VoiceOutput::System);
    assert_eq!(VoiceOutput::System.to_string(), "system");
    assert_eq!(VoiceOutput::Camera.to_string(), "camera");
    assert_eq!(
        serde_json::to_value(VoiceOutput::System).expect("serialize"),
        json!("system")
    );
    assert_eq!(
        serde_json::to_value(VoiceOutput::Camera).expect("serialize"),
        json!("camera")
    );
    assert_eq!(
        serde_json::to_value(VoiceProtocol::System).expect("serialize"),
        json!("system")
    );
    assert_eq!(
        serde_json::to_value(VoiceProtocol::Onvif).expect("serialize"),
        json!("onvif")
    );
    assert_eq!(
        serde_json::to_value(VoiceSettingsPublic::default()).expect("serialize"),
        json!({"output": "system"})
    );
}

#[test]
fn camera_public_exposes_voice_settings_and_guest_redaction_removes_them() {
    let mut camera = CameraConfig::default();
    camera.id = 7;
    let public = CameraPublic::from_config(
        &camera,
        CameraState::default(),
        CameraUrls::for_camera(camera.id),
    );
    assert_eq!(
        public.voice,
        Some(VoiceSettingsPublic {
            output: VoiceOutput::System
        })
    );
    let value = serde_json::to_value(&public).expect("serialize public camera");
    assert_eq!(value["voice"], json!({"output": "system"}));
    assert!(
        value["state"].get("voice").is_none(),
        "unset runtime voice state must be omitted"
    );

    camera.voice.output = VoiceOutput::Camera;
    let state = CameraState {
        voice: Some(VoiceState {
            active: true,
            active_output: Some(VoiceOutput::System),
            system_speaker: VoiceCapability {
                available: true,
                protocol: Some(VoiceProtocol::System),
                detected: true,
                reason: None,
                detected_at: Some("2026-01-01T00:00:00Z".to_owned()),
            },
            camera_speaker: VoiceCapability {
                available: false,
                protocol: Some(VoiceProtocol::Onvif),
                detected: true,
                reason: Some("ONVIF-Rückkanal: Wiedergabe in v1 nicht unterstützt".to_owned()),
                detected_at: Some("2026-01-01T00:00:00Z".to_owned()),
            },
        }),
        ..CameraState::default()
    };
    let mut public = CameraPublic::from_config(&camera, state, CameraUrls::for_camera(camera.id));
    assert_eq!(
        public.voice,
        Some(VoiceSettingsPublic {
            output: VoiceOutput::Camera
        })
    );
    let admin_value = serde_json::to_value(&public).expect("serialize admin camera");
    assert_eq!(admin_value["voice"], json!({"output": "camera"}));
    assert_eq!(admin_value["state"]["voice"]["active"], json!(true));
    assert_eq!(
        admin_value["state"]["voice"]["active_output"],
        json!("system")
    );
    assert_eq!(
        admin_value["state"]["voice"]["system_speaker"]["protocol"],
        json!("system")
    );
    assert_eq!(
        admin_value["state"]["voice"]["camera_speaker"]["protocol"],
        json!("onvif")
    );

    public.redact_for_guest();
    assert!(public.voice.is_none());
    assert!(public.state.voice.is_none());
    let guest_value = serde_json::to_value(&public).expect("serialize guest camera");
    assert!(guest_value.get("voice").is_none());
    assert!(guest_value["state"].get("voice").is_none());
}

#[test]
fn camera_state_voice_is_optional_and_roundtrips() {
    let default_value = serde_json::to_value(CameraState::default()).expect("serialize state");
    assert!(default_value.get("voice").is_none());
    let default_state: CameraState =
        serde_json::from_value(json!({"ptz": {"available": true}})).expect("legacy state parses");
    assert!(default_state.voice.is_none());

    let state = CameraState {
        voice: Some(VoiceState::default()),
        ..CameraState::default()
    };
    let encoded = serde_json::to_value(&state).expect("serialize state with voice");
    assert_eq!(
        encoded["voice"],
        json!({
            "active": false,
            "active_output": null,
            "system_speaker": {
                "available": false,
                "protocol": null,
                "detected": false,
                "reason": null,
                "detected_at": null
            },
            "camera_speaker": {
                "available": false,
                "protocol": null,
                "detected": false,
                "reason": null,
                "detected_at": null
            }
        })
    );

    let partial: CameraState = serde_json::from_value(json!({
        "voice": {
            "active": true,
            "active_output": "system",
            "system_speaker": {"available": true, "protocol": "system", "detected": true},
            "camera_speaker": {
                "detected": true,
                "protocol": "onvif",
                "available": false,
                "reason": "ONVIF-Rückkanal: Wiedergabe in v1 nicht unterstützt"
            }
        }
    }))
    .expect("partial voice state uses defaults");
    let voice = partial.voice.expect("voice state present");
    assert!(voice.active);
    assert_eq!(voice.active_output, Some(VoiceOutput::System));
    assert!(voice.system_speaker.available);
    assert_eq!(voice.system_speaker.protocol, Some(VoiceProtocol::System));
    assert!(voice.system_speaker.detected_at.is_none());
    assert!(!voice.camera_speaker.available);
    assert_eq!(voice.camera_speaker.protocol, Some(VoiceProtocol::Onvif));
    assert!(voice.camera_speaker.reason.is_some());
}
