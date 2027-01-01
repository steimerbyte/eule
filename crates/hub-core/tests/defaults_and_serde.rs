#![allow(
    clippy::field_reassign_with_default,
    reason = "tests start from CameraConfig::default() and mutate individual fields to exercise validation boundaries"
)]

use hub_core::{
    API_PREFIX, AppManifest, CameraConfig, CameraPublic, CameraState, CameraType, CameraUrls,
    Capabilities, EventRecord, EventType, MeResponse, MediaItem, MediaKind, MediaPage, Role,
    SetupStatus, SystemStats, UserSummary,
};
use serde_json::{Value, json};

fn parse_camera(input: &str) -> Result<CameraConfig, serde_json::Error> {
    serde_json::from_str(input)
}

fn camera_json() -> Value {
    let Ok(value) = serde_json::to_value(CameraConfig::default()) else {
        panic!("default camera must serialize");
    };
    value
}

#[test]
fn default_camera_config_matches_contract_and_validates() {
    let camera = CameraConfig::default();
    camera.validate().expect("default config must be valid");
    let value = camera_json();

    assert_eq!(value["id"], json!(0));
    assert_eq!(value["name"], json!("Camera"));
    assert_eq!(value["enabled"], json!(true));
    assert_eq!(value["admin_only"], json!(false));
    assert_eq!(value["type"], json!("local"));
    assert_eq!(value["device"], json!("/dev/video0"));
    assert_eq!(value["resolution"], json!("1280x720"));
    assert_eq!(value["framerate"], json!(15));
    assert_eq!(value["rotation"], json!(0));
    assert_eq!(value["source_url"], json!(""));
    assert_eq!(value["source_password"], json!(""));
    assert_eq!(
        value["ptz"],
        json!({
            "enabled": true,
            "device_url": "",
            "profile_token": "",
            "username": "",
            "password": ""
        })
    );

    assert_eq!(
        value["streaming"],
        json!({
            "enabled": true,
            "framerate": 15,
            "quality": 75,
            "resize_percent": 100,
            "motion_optimized": true
        })
    );
    assert_eq!(
        value["overlay"],
        json!({"left": "", "right": "%Y-%m-%d %H:%M:%S", "scale": 1})
    );
    assert_eq!(
        value["pictures"],
        json!({
            "enabled": true,
            "mode": "motion-triggered",
            "interval_seconds": 60,
            "quality": 85,
            "filename_template": "%Y-%m-%d/%H-%M-%S",
            "preserve_days": 0,
            "manual_snapshot": true,
            "pre_capture_frames": 0,
            "post_capture_frames": 0
        })
    );
    assert_eq!(
        value["movies"],
        json!({
            "enabled": false,
            "mode": "motion-triggered",
            "quality": 75,
            "codec": "libx264",
            "max_length_seconds": 60,
            "filename_template": "%Y-%m-%d/%H-%M-%S",
            "preserve_days": 0,
            "passthrough": false
        })
    );
    assert_eq!(
        value["timelapse"],
        json!({"enabled": false, "interval_seconds": 60, "fps": 15, "preserve_days": 0})
    );
    assert_eq!(
        value["motion"],
        json!({
            "enabled": true,
            "threshold_percent": 2.0,
            "pixel_diff_threshold": 25,
            "noise_level": 0,
            "light_switch_percent": 0,
            "despeckle": true,
            "threshold_tune": false,
            "noise_tune": false,
            "threshold_maximum": 100,
            "minimum_motion_frames": 1,
            "event_gap_seconds": 10,
            "min_interval_seconds": 5,
            "max_per_minute": 30,
            "mask_enabled": false,
            "mask_cols": 32,
            "mask_rows": 18,
            "mask_cells": [],
            "show_changes": false,
            "locate_motion": true,
            "create_debug_media": false
        })
    );
    assert_eq!(
        value["schedule"],
        json!({
            "enabled": false,
            "mode": "during",
            "days": {
                "mon": [],
                "tue": [],
                "wed": [],
                "thu": [],
                "fri": [],
                "sat": [],
                "sun": []
            }
        })
    );
    assert_eq!(
        value["notifications"],
        json!({
            "webhook": {
                "enabled": false,
                "url": "",
                "method": "POST",
                "body_type": "json",
                "body_template": "",
                "verify_tls": true
            },
            "shell": {
                "enabled": false,
                "event_start": "",
                "event_end": "",
                "picture_save": "",
                "movie_end": ""
            },
            "email": {
                "enabled": false,
                "smtp_host": "",
                "smtp_port": 587,
                "tls": "starttls",
                "username": "",
                "password": "",
                "verify_tls": true,
                "from": "",
                "to": "",
                "subject": "Motion detected: {camera}",
                "attach_picture": true
            },
            "telegram": {
                "enabled": false,
                "bot_token": "",
                "chat_id": "",
                "thread_id": "",
                "text_first": true,
                "send_movies": false
            }
        })
    );
    assert_eq!(
        value["upload"],
        json!({
            "enabled": false,
            "service": "ftp",
            "host": "",
            "port": 21,
            "url": "",
            "path": "/",
            "username": "",
            "password": "",
            "verify_tls": true,
            "delete_local": false
        })
    );
    assert_eq!(value["actions"], json!({"buttons": []}));
}

#[test]
fn partial_camera_json_fills_defaults() {
    let camera = parse_camera(
        r#"{"name":"Front door","type":"netcam","source_url":"rtsp://cam.local/stream"}"#,
    )
    .expect("partial camera json must deserialize");
    camera.validate().expect("partial camera must validate");
    assert_eq!(camera.name, "Front door");
    assert_eq!(camera.camera_type, CameraType::Netcam);
    assert_eq!(camera.framerate, 15);
    assert_eq!(camera.motion.threshold_percent, 2.0);
}

#[test]
fn unknown_fields_are_rejected_on_config_types() {
    assert!(parse_camera(r#"{"name":"C","mystery":1}"#).is_err());
    assert!(parse_camera(r#"{"name":"C","motion":{"bogus":true}}"#).is_err());
    assert!(
        parse_camera(r#"{"name":"C","notifications":{"webhook":{"method":"POST","x":1}}}"#)
            .is_err()
    );
    assert!(
        parse_camera(
            r#"{"name":"C","actions":{"buttons":[{"id":"a","name":"A","command":"x","y":1}]}}"#
        )
        .is_err()
    );
}

#[test]
fn enum_wire_names_match_contract() {
    assert_eq!(
        serde_json::to_string(&hub_core::PictureMode::MotionTriggeredOne).expect("serialize"),
        "\"motion-triggered-one\""
    );
    assert_eq!(
        serde_json::to_string(&hub_core::PictureMode::AllFrames).expect("serialize"),
        "\"all-frames\""
    );
    assert_eq!(
        serde_json::to_string(&hub_core::PictureMode::Interval).expect("serialize"),
        "\"interval\""
    );
    assert_eq!(
        serde_json::to_string(&hub_core::MovieMode::Continuous).expect("serialize"),
        "\"continuous\""
    );
    assert_eq!(
        serde_json::to_string(&hub_core::MovieCodec::H264V4l2m2m).expect("serialize"),
        "\"h264_v4l2m2m\""
    );
    assert_eq!(
        serde_json::to_string(&hub_core::MovieCodec::Libx265).expect("serialize"),
        "\"libx265\""
    );
    assert_eq!(
        serde_json::to_string(&hub_core::ScheduleMode::Outside).expect("serialize"),
        "\"outside\""
    );
    assert_eq!(
        serde_json::to_string(&hub_core::UploadService::Webdav).expect("serialize"),
        "\"webdav\""
    );
    assert_eq!(
        serde_json::to_string(&hub_core::WebhookBodyType::Form).expect("serialize"),
        "\"form\""
    );
    assert_eq!(
        serde_json::to_string(&hub_core::EmailTls::Starttls).expect("serialize"),
        "\"starttls\""
    );
    assert_eq!(
        serde_json::to_string(&MediaKind::Movies).expect("serialize"),
        "\"movies\""
    );
    assert_eq!(
        serde_json::to_string(&Role::Guest).expect("serialize"),
        "\"guest\""
    );
    assert_eq!(
        serde_json::to_string(&EventType::Motion).expect("serialize"),
        "\"motion\""
    );
    assert_eq!(
        serde_json::to_string(&CameraType::Mjpeg).expect("serialize"),
        "\"mjpeg\""
    );
}

#[test]
fn invalid_enum_values_are_rejected() {
    assert!(parse_camera(r#"{"name":"C","type":"usb"}"#).is_err());
    assert!(parse_camera(r#"{"name":"C","movies":{"codec":"mpeg4"}}"#).is_err());
    assert!(parse_camera(r#"{"name":"C","pictures":{"mode":"interval-snapshots"}}"#).is_err());
    assert!(parse_camera(r#"{"name":"C","schedule":{"mode":"inside"}}"#).is_err());
    assert!(parse_camera(r#"{"name":"C","upload":{"service":"sftp"}}"#).is_err());
    assert!(parse_camera(r#"{"name":"C","schedule":{"days":{"monday":[]}}}"#).is_err());
}

#[test]
fn settings_defaults_and_serialization() {
    use hub_core::{GeneralSettings, Settings, StorageSettings, SystemSettings};
    let settings = Settings::default();
    settings.validate().expect("default settings valid");
    let value = serde_json::to_value(&settings).expect("serialize settings");
    assert_eq!(
        value,
        json!({
            "general": {
                "server_name": "Eule",
                "language": "de",
                "timezone": "Europe/Berlin"
            },
            "storage": {
                "media_root": "~/.local/share/camera-hub/data/media",
                "cleanup_interval_hours": 12,
                "disk_warning_percent": 90
            },
            "system": {
                "enable_reboot": false,
                "zip_timeout_seconds": 300,
                "timelapse_timeout_seconds": 600
            }
        })
    );
    let parsed: Settings = serde_json::from_value(json!({"general": {"server_name": "Hub"}}))
        .expect("partial settings");
    assert_eq!(parsed.general.server_name, "Hub");
    assert_eq!(parsed.general.language, "de");
    assert_eq!(
        parsed,
        Settings {
            general: GeneralSettings {
                server_name: "Hub".to_owned(),
                ..GeneralSettings::default()
            },
            storage: StorageSettings::default(),
            system: SystemSettings::default(),
        }
    );
}

#[test]
fn auth_and_setup_dtos_serialize() {
    let user = UserSummary {
        username: "admin".to_owned(),
        role: Role::Admin,
        capabilities: Capabilities::for_role(Role::Admin),
    };
    let me = MeResponse {
        authenticated: true,
        auth_enabled: true,
        setup_required: false,
        user: Some(user),
        csrf_token: Some("csrf".to_owned()),
    };
    let value = serde_json::to_value(&me).expect("serialize me");
    assert_eq!(value["authenticated"], json!(true));
    assert_eq!(value["user"]["role"], json!("admin"));
    assert_eq!(value["user"]["capabilities"]["manage_cameras"], json!(true));
    assert_eq!(value["csrf_token"], json!("csrf"));
    assert_eq!(
        serde_json::to_value(SetupStatus {
            setup_required: true,
            auth_enabled: true
        })
        .expect("serialize setup status"),
        json!({"setup_required": true, "auth_enabled": true})
    );
    let guest = Capabilities::for_role(Role::Guest);
    assert!(guest.view_cameras);
    assert!(!guest.control_cameras);
    assert!(!guest.manage_settings);
}

#[test]
fn camera_urls_and_public_view_shape() {
    let urls = CameraUrls::for_camera(7);
    assert_eq!(
        urls.snapshot_url,
        format!("{API_PREFIX}/cameras/7/snapshot.jpg")
    );
    assert_eq!(
        urls.stream_url,
        format!("{API_PREFIX}/cameras/7/stream.mjpg")
    );
    assert_eq!(urls.state_url, format!("{API_PREFIX}/cameras/7/state"));

    let mut config = CameraConfig::default();
    config.id = 7;
    let public = CameraPublic::from_config(&config, CameraState::default(), urls);
    let value = serde_json::to_value(&public).expect("serialize public camera");
    assert_eq!(value["type"], json!("local"));
    assert_eq!(value["source_password_set"], json!(false));
    assert_eq!(
        value["urls"]["snapshot_url"],
        json!("/api/v1/cameras/7/snapshot.jpg")
    );
    assert_eq!(
        value["state"],
        json!({
            "online": false,
            "motion": false,
            "paused": false,
            "recording": false,
            "last_motion_at": null,
            "last_error": null,
            "ptz": {
                "available": false,
                "protocol": null,
                "detected": false,
                "reason": null,
                "detected_at": null
            }
        })
    );
    assert_eq!(
        value["ptz"],
        json!({
            "enabled": true,
            "device_url": "",
            "profile_token": "",
            "username": "",
            "password_set": false
        })
    );
    assert!(value.get("source_password").is_none());
    assert!(value["notifications"]["email"].get("password").is_none());
    assert!(
        value["notifications"]["telegram"]
            .get("bot_token")
            .is_none()
    );
    assert!(value["upload"].get("password").is_none());
}

#[test]
fn ptz_settings_serde_defaults_and_backwards_compatibility() {
    let mut old_camera = camera_json();
    old_camera
        .as_object_mut()
        .expect("camera object")
        .remove("ptz");
    let parsed: CameraConfig =
        serde_json::from_value(old_camera).expect("legacy camera without ptz");
    assert_eq!(parsed.ptz, hub_core::PtzSettings::default());
    assert!(parsed.ptz.enabled);
    assert!(parsed.ptz.device_url.is_empty());
    assert!(parsed.ptz.profile_token.is_empty());
    assert!(parsed.ptz.username.is_empty());
    assert!(parsed.ptz.password.is_empty());

    let partial: CameraConfig = serde_json::from_value(json!({
        "ptz": {"device_url": "http://192.0.2.50/onvif/device_service"}
    }))
    .expect("partial ptz settings use defaults");
    assert!(partial.ptz.enabled);
    assert_eq!(
        partial.ptz.device_url,
        "http://192.0.2.50/onvif/device_service"
    );
    assert!(partial.ptz.profile_token.is_empty());

    let unknown = serde_json::from_value::<CameraConfig>(json!({
        "ptz": {"bogus": true}
    }));
    assert!(unknown.is_err());

    let mut state = CameraState::default();
    assert_eq!(state.ptz, hub_core::PtzCapability::default());
    state.ptz = hub_core::PtzCapability {
        available: true,
        protocol: Some(hub_core::PtzProtocol::V4l2),
        detected: true,
        reason: None,
        detected_at: Some("2026-01-01T00:00:00Z".to_owned()),
    };
    let encoded = serde_json::to_value(CameraState::default()).expect("serialize state");
    assert_eq!(encoded["ptz"]["detected"], json!(false));
    assert_eq!(encoded["ptz"]["protocol"], json!(null));
    let roundtrip = serde_json::from_value::<CameraState>(json!({
        "ptz": {"available": true, "protocol": "onvif", "detected": true}
    }))
    .expect("partial state uses ptz defaults");
    assert_eq!(roundtrip.ptz.protocol, Some(hub_core::PtzProtocol::Onvif));
    assert_eq!(roundtrip.ptz.detected_at, None);
    assert_eq!(
        serde_json::to_value(&state.ptz).expect("serialize ptz")["protocol"],
        json!("v4l2")
    );
}

#[test]
fn system_stats_serialization_matches_widget_fields() {
    let stats = SystemStats {
        generated_at: "2026-12-30T12:00:00Z".to_owned(),
        cpu: hub_core::CpuStats {
            usage_percent: 12.5,
            load_1m: 0.5,
            temperature_c: Some(45.0),
        },
        memory: hub_core::MemoryStats {
            used_bytes: 100,
            total_bytes: 400,
            usage_percent: 25.0,
        },
        gpu: None,
        disk: hub_core::DiskStats {
            mount: "/".to_owned(),
            used_bytes: 10,
            total_bytes: 100,
            usage_percent: 10.0,
        },
        uptime_seconds: 123,
    };
    let value = serde_json::to_value(&stats).expect("serialize stats");
    assert_eq!(value["generated_at"], json!("2026-12-30T12:00:00Z"));
    assert_eq!(value["cpu"]["temperature_c"], json!(45.0));
    assert!(value.get("gpu").is_none());
    assert_eq!(value["disk"]["mount"], json!("/"));
    assert_eq!(value["uptime_seconds"], json!(123));
    let mut with_gpu = stats;
    with_gpu.gpu = Some(hub_core::GpuStats {
        name: "GPU".to_owned(),
        usage_percent: 5.0,
        memory_used_bytes: 1,
        memory_total_bytes: 2,
        temperature_c: None,
    });
    let value = serde_json::to_value(&with_gpu).expect("serialize stats with gpu");
    assert_eq!(value["gpu"]["name"], json!("GPU"));
}

#[test]
fn media_event_manifest_and_discovery_shapes() {
    let picture = MediaItem {
        path: "1/pictures/2026-12-30/12-00-00.jpg".to_owned(),
        name: "12-00-00.jpg".to_owned(),
        kind: MediaKind::Pictures,
        size_bytes: 10,
        mtime: 1_700_000_000,
        date: "2026-12-30".to_owned(),
        duration_seconds: None,
        thumbnail_url: "/api/v1/media/thumbnail?path=1%2Fpictures%2F2026-12-30%2F12-00-00.jpg"
            .to_owned(),
        url: "/api/v1/media/file?path=1%2Fpictures%2F2026-12-30%2F12-00-00.jpg".to_owned(),
    };
    let value = serde_json::to_value(&picture).expect("serialize media item");
    assert_eq!(value["kind"], json!("pictures"));
    assert!(value.get("duration_seconds").is_none());
    let page = MediaPage {
        items: vec![picture],
        next_cursor: None,
    };
    let value = serde_json::to_value(&page).expect("serialize media page");
    assert_eq!(value["next_cursor"], Value::Null);

    let event = EventRecord {
        id: 1,
        camera_id: 2,
        event_type: EventType::Motion,
        started_at: "2026-12-30T12:00:00Z".to_owned(),
        ended_at: None,
        details: "motion started".to_owned(),
        picture_path: Some("2/pictures/2026-12-30/12-00-00.jpg".to_owned()),
        movie_path: None,
    };
    let value = serde_json::to_value(&event).expect("serialize event");
    assert_eq!(value["type"], json!("motion"));
    assert_eq!(value["ended_at"], Value::Null);
    assert_eq!(value["camera_id"], json!(2));

    let manifest = AppManifest::default();
    let value = serde_json::to_value(&manifest).expect("serialize manifest");
    assert_eq!(value["name"], json!("Eule"));
    assert_eq!(value["short_name"], json!("Eule"));
    assert_eq!(
        value["description"],
        json!(
            "Selbstgehostete Kameraüberwachung mit Weitblick: Live-Ansicht, Bewegungserkennung, Medienarchiv und Automationen."
        )
    );
    assert_eq!(value["background_color"], json!("#081426"));
    assert_eq!(value["theme_color"], json!("#0d1b33"));
    assert_eq!(value["start_url"], json!("/"));
    assert_eq!(value["icons"], json!([]));

    let device = hub_core::DiscoverDevice {
        id: "/dev/video0".to_owned(),
        name: "USB Camera".to_owned(),
        formats: vec![hub_core::Format {
            width: 1280,
            height: 720,
            framerate: 15,
        }],
    };
    let value = serde_json::to_value(&device).expect("serialize device");
    assert_eq!(value["id"], json!("/dev/video0"));
    assert_eq!(value["formats"][0]["width"], json!(1280));
}
