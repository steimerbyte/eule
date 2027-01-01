#![allow(
    clippy::field_reassign_with_default,
    reason = "tests start from CameraConfig::default() and mutate individual fields to exercise validation boundaries"
)]

use hub_core::{
    ActionButton, ActionsSettings, AuthSettingsUpdate, CameraConfig, CameraType, CoreError,
    EmailTls, ScheduleSettings, Settings,
};

fn assert_valid(camera: &CameraConfig) {
    if let Err(error) = camera.validate() {
        panic!("expected valid camera config, got {error}");
    }
}

fn assert_invalid(camera: &CameraConfig, expected_field: &str) {
    let Err(CoreError::Validation { field, .. }) = camera.validate() else {
        panic!("expected validation error for {expected_field}");
    };
    assert_eq!(field, expected_field);
}

#[test]
fn resolution_bounds_and_syntax() {
    let mut camera = CameraConfig::default();
    for valid in ["96x96", "1280x720", "4096x4096", "096x096"] {
        camera.resolution = valid.to_owned();
        assert_valid(&camera);
    }
    for invalid in [
        "95x720",
        "1280x95",
        "4097x720",
        "1280x4097",
        "1280X720",
        "1280x",
        "x720",
        "1280x720x1",
        "abc",
        "1280*720",
        "",
    ] {
        camera.resolution = invalid.to_owned();
        assert_invalid(&camera, "resolution");
    }
    camera.resolution = "1280x720".to_owned();
    assert_eq!(
        camera.resolution_dimensions().expect("valid resolution"),
        (1280, 720)
    );
}

#[test]
fn framerate_rotation_and_name_bounds() {
    let mut camera = CameraConfig::default();
    for valid in [1, 60] {
        camera.framerate = valid;
        assert_valid(&camera);
    }
    for invalid in [0, 61, u32::MAX] {
        camera.framerate = invalid;
        assert_invalid(&camera, "framerate");
    }
    camera.framerate = 15;

    for valid in [0, 90, 180, 270] {
        camera.rotation = valid;
        assert_valid(&camera);
    }
    for invalid in [45, 360, 1] {
        camera.rotation = invalid;
        assert_invalid(&camera, "rotation");
    }
    camera.rotation = 0;

    camera.name = String::new();
    assert_invalid(&camera, "name");
    camera.name = "   ".to_owned();
    assert_invalid(&camera, "name");
    camera.name = "a".repeat(101);
    assert_invalid(&camera, "name");
    camera.name = "a\nb".to_owned();
    assert_invalid(&camera, "name");
    camera.name = "a".repeat(100);
    assert_valid(&camera);
}

#[test]
fn quality_and_streaming_bounds() {
    let mut camera = CameraConfig::default();
    for invalid in [0, 101] {
        camera.pictures.quality = invalid;
        assert_invalid(&camera, "pictures.quality");
        camera.pictures.quality = 85;
        camera.movies.quality = invalid;
        assert_invalid(&camera, "movies.quality");
        camera.movies.quality = 75;
        camera.streaming.quality = invalid;
        assert_invalid(&camera, "streaming.quality");
        camera.streaming.quality = 75;
    }
    camera.pictures.quality = 1;
    camera.movies.quality = 100;
    camera.streaming.quality = 100;
    assert_valid(&camera);

    camera.streaming.framerate = 0;
    assert_invalid(&camera, "streaming.framerate");
    camera.streaming.framerate = 61;
    assert_invalid(&camera, "streaming.framerate");
    camera.streaming.framerate = 15;
    camera.streaming.resize_percent = 9;
    assert_invalid(&camera, "streaming.resize_percent");
    camera.streaming.resize_percent = 101;
    assert_invalid(&camera, "streaming.resize_percent");
    camera.streaming.resize_percent = 10;
    assert_valid(&camera);
}

#[test]
fn motion_ranges_and_rate_limits() {
    let mut camera = CameraConfig::default();
    for invalid in [f64::NAN, f64::INFINITY, -0.1, 100.1] {
        camera.motion.threshold_percent = invalid;
        assert_invalid(&camera, "motion.threshold_percent");
    }
    camera.motion.threshold_percent = 0.0;
    assert_valid(&camera);
    camera.motion.threshold_percent = 100.0;
    assert_valid(&camera);
    camera.motion.threshold_percent = 2.0;

    camera.motion.pixel_diff_threshold = 256;
    assert_invalid(&camera, "motion.pixel_diff_threshold");
    camera.motion.pixel_diff_threshold = 0;
    assert_valid(&camera);
    camera.motion.pixel_diff_threshold = 25;

    camera.motion.noise_level = 256;
    assert_invalid(&camera, "motion.noise_level");
    camera.motion.noise_level = 255;
    assert_valid(&camera);
    camera.motion.noise_level = 0;

    camera.motion.light_switch_percent = 101;
    assert_invalid(&camera, "motion.light_switch_percent");
    camera.motion.light_switch_percent = 0;

    camera.motion.threshold_maximum = 101;
    assert_invalid(&camera, "motion.threshold_maximum");
    camera.motion.threshold_maximum = 100;

    camera.motion.minimum_motion_frames = 0;
    assert_invalid(&camera, "motion.minimum_motion_frames");
    camera.motion.minimum_motion_frames = 1;

    camera.motion.event_gap_seconds = 3601;
    assert_invalid(&camera, "motion.event_gap_seconds");
    camera.motion.event_gap_seconds = 0;
    assert_valid(&camera);
    camera.motion.event_gap_seconds = 10;

    camera.motion.min_interval_seconds = 0;
    assert_valid(&camera);
    camera.motion.min_interval_seconds = 86_401;
    assert_invalid(&camera, "motion.min_interval_seconds");
    camera.motion.min_interval_seconds = 0;

    camera.motion.max_per_minute = 0;
    assert_invalid(&camera, "motion.max_per_minute");
    camera.motion.max_per_minute = 1001;
    assert_invalid(&camera, "motion.max_per_minute");
    camera.motion.max_per_minute = 1;
    assert_valid(&camera);
    camera.motion.max_per_minute = 1000;
    assert_valid(&camera);
}

#[test]
fn motion_mask_grid_bounds() {
    let mut camera = CameraConfig::default();
    assert_eq!(camera.motion.mask_cols * camera.motion.mask_rows, 576);
    camera.motion.mask_cells = vec![0, 575];
    assert_valid(&camera);
    camera.motion.mask_cells = vec![576];
    assert_invalid(&camera, "motion.mask_cells[0]");
    camera.motion.mask_cells = vec![5, 5];
    assert_invalid(&camera, "motion.mask_cells[1]");

    camera.motion.mask_cols = 2;
    camera.motion.mask_rows = 2;
    camera.motion.mask_cells = vec![0, 1, 2, 3];
    assert_valid(&camera);
    camera.motion.mask_cells = vec![0, 4];
    assert_invalid(&camera, "motion.mask_cells[1]");
    camera.motion.mask_cells = vec![0, 1, 2, 3, 4];
    assert_invalid(&camera, "motion.mask_cells");
    camera.motion.mask_cells = Vec::new();
    camera.motion.mask_cols = 0;
    assert_invalid(&camera, "motion.mask_cols");
    camera.motion.mask_cols = 129;
    assert_invalid(&camera, "motion.mask_cols");
    camera.motion.mask_cols = 32;
    camera.motion.mask_rows = 0;
    assert_invalid(&camera, "motion.mask_rows");
    camera.motion.mask_rows = 129;
    assert_invalid(&camera, "motion.mask_rows");
}

#[test]
fn schedule_ranges_and_overnight() {
    let mut camera = CameraConfig::default();
    camera.schedule = ScheduleSettings {
        enabled: true,
        mode: hub_core::ScheduleMode::During,
        days: hub_core::ScheduleDays {
            mon: vec![
                ["00:00".to_owned(), "23:59".to_owned()],
                ["22:00".to_owned(), "06:00".to_owned()],
            ],
            ..hub_core::ScheduleDays::default()
        },
    };
    assert_valid(&camera);

    for invalid in [
        "24:00", "12:60", "9:00", "12:0", "aa:bb", "12:00:00", "", "-1:00",
    ] {
        camera.schedule.days.mon = vec![["12:00".to_owned(), invalid.to_owned()]];
        let Err(CoreError::Validation { field, .. }) = camera.validate() else {
            panic!("expected invalid schedule time {invalid}");
        };
        assert_eq!(field, "schedule.days.mon[0][1]");
    }
    camera.schedule.days.mon = vec![["22:00".to_owned(), "06:00".to_owned()]];
    assert_valid(&camera);
    camera.schedule.days.mon = (0..17)
        .map(|_| ["00:00".to_owned(), "01:00".to_owned()])
        .collect();
    assert_invalid(&camera, "schedule.days.mon");
}

#[test]
fn action_button_constraints() {
    let mut camera = CameraConfig::default();
    camera.actions = ActionsSettings {
        buttons: vec![ActionButton {
            id: "light_on".to_owned(),
            name: "Light on".to_owned(),
            command: "/usr/local/bin/light on".to_owned(),
        }],
    };
    assert_valid(&camera);

    for reserved in ["snapshot", "pause", "resume"] {
        camera.actions.buttons[0].id = reserved.to_owned();
        assert_invalid(&camera, "actions.buttons[0].id");
    }
    for invalid_id in ["", "has space", "a/b", "ä"] {
        camera.actions.buttons[0].id = invalid_id.to_owned();
        assert_invalid(&camera, "actions.buttons[0].id");
    }
    camera.actions.buttons[0].id = "light_on".to_owned();
    camera.actions.buttons[0].name = String::new();
    assert_invalid(&camera, "actions.buttons[0].name");
    camera.actions.buttons[0].name = "Light".to_owned();
    camera.actions.buttons[0].command = "   ".to_owned();
    assert_invalid(&camera, "actions.buttons[0].command");
    camera.actions.buttons[0].command = "/bin/true".to_owned();

    camera.actions.buttons = vec![
        ActionButton {
            id: "a".to_owned(),
            name: "A".to_owned(),
            command: "x".to_owned(),
        },
        ActionButton {
            id: "a".to_owned(),
            name: "B".to_owned(),
            command: "y".to_owned(),
        },
    ];
    assert_invalid(&camera, "actions.buttons[1].id");

    camera.actions.buttons = (0..33)
        .map(|index| ActionButton {
            id: format!("b{index}"),
            name: "B".to_owned(),
            command: "x".to_owned(),
        })
        .collect();
    assert_invalid(&camera, "actions.buttons");
}

#[test]
fn network_camera_sources() {
    let mut camera = CameraConfig::default();
    camera.camera_type = CameraType::Local;
    camera.device = String::new();
    assert_invalid(&camera, "device");
    camera.device = "/dev/video0".to_owned();

    camera.camera_type = CameraType::Netcam;
    assert_invalid(&camera, "source_url");
    camera.enabled = false;
    assert_valid(&camera);
    camera.enabled = true;
    for valid in [
        "rtsp://cam/1",
        "rtsps://cam/1",
        "http://cam/mjpeg",
        "https://cam/x",
    ] {
        camera.source_url = valid.to_owned();
        assert_valid(&camera);
    }
    camera.source_url = "ftp://cam/1".to_owned();
    assert_invalid(&camera, "source_url");
    camera.source_url = "rtsp://".to_owned();
    assert_invalid(&camera, "source_url");

    camera.camera_type = CameraType::Mjpeg;
    camera.source_url = "http://cam/mjpeg".to_owned();
    assert_valid(&camera);
    camera.source_url = "rtsp://cam/1".to_owned();
    assert_invalid(&camera, "source_url");

    camera.source_username = "u".repeat(129);
    assert_invalid(&camera, "source_username");
    camera.source_username = "user".to_owned();
    camera.extra_motion_options = "x".repeat(4097);
    assert_invalid(&camera, "extra_motion_options");
}

#[test]
fn ptz_validation_bounds() {
    let mut camera = CameraConfig::default();
    for valid in [
        "",
        "http://192.0.2.50/onvif/device_service",
        "https://cam.local/onvif/device_service?x=1",
    ] {
        camera.ptz.device_url = valid.to_owned();
        assert_valid(&camera);
    }
    for invalid in ["ftp://cam/onvif", "rtsp://cam/x", "not-a-url", "http://"] {
        camera.ptz.device_url = invalid.to_owned();
        assert_invalid(&camera, "ptz.device_url");
    }
    camera.ptz.device_url = "x".repeat(513);
    assert_invalid(&camera, "ptz.device_url");
    camera.ptz.device_url = String::new();

    camera.ptz.profile_token = "p".repeat(256);
    assert_valid(&camera);
    camera.ptz.profile_token = "p".repeat(257);
    assert_invalid(&camera, "ptz.profile_token");
    camera.ptz.profile_token = String::new();

    camera.ptz.username = "u".repeat(128);
    assert_valid(&camera);
    camera.ptz.username = "u".repeat(129);
    assert_invalid(&camera, "ptz.username");
    camera.ptz.username = String::new();

    camera.ptz.password = "s".repeat(512);
    assert_valid(&camera);
    camera.ptz.password = "s".repeat(513);
    assert_invalid(&camera, "ptz.password");
    camera.ptz.password = "bad\npassword".to_owned();
    assert_invalid(&camera, "ptz.password");
}

#[test]
fn notification_validation() {
    let mut camera = CameraConfig::default();
    assert_valid(&camera);

    camera.notifications.webhook.enabled = true;
    assert_invalid(&camera, "notifications.webhook.url");
    camera.notifications.webhook.url = "ftp://example.org/hook".to_owned();
    assert_invalid(&camera, "notifications.webhook.url");
    camera.notifications.webhook.url = "https://example.org/hook".to_owned();
    assert_valid(&camera);
    camera.notifications.webhook.method = "DELETE".to_owned();
    assert_invalid(&camera, "notifications.webhook.method");
    camera.notifications.webhook.method = "post".to_owned();
    assert_invalid(&camera, "notifications.webhook.method");
    camera.notifications.webhook.method = "POST".to_owned();
    camera.notifications.webhook.body_type = hub_core::WebhookBodyType::Text;
    camera.notifications.webhook.body_template = "x".repeat(8193);
    assert_invalid(&camera, "notifications.webhook.body_template");
    camera.notifications.webhook.body_template = "motion {camera}".to_owned();
    assert_valid(&camera);
    camera.notifications.webhook.enabled = false;
    camera.notifications.webhook.url = String::new();
    assert_valid(&camera);

    camera.notifications.email.enabled = true;
    assert_invalid(&camera, "notifications.email.smtp_host");
    camera.notifications.email.smtp_host = "smtp.example.org".to_owned();
    assert_invalid(&camera, "notifications.email.from");
    camera.notifications.email.from = "hub@example.org".to_owned();
    assert_invalid(&camera, "notifications.email.to");
    camera.notifications.email.to = "a@example.org, b@example.org".to_owned();
    assert_valid(&camera);
    camera.notifications.email.tls = EmailTls::Ssl;
    assert_valid(&camera);
    camera.notifications.email.to = "not-an-address".to_owned();
    assert_invalid(&camera, "notifications.email.to");
    camera.notifications.email.to = "a@example.org".to_owned();
    camera.notifications.email.smtp_port = 0;
    assert_invalid(&camera, "notifications.email.smtp_port");
    camera.notifications.email.smtp_port = 65_536;
    assert_invalid(&camera, "notifications.email.smtp_port");
    camera.notifications.email.smtp_port = 465;
    assert_valid(&camera);

    camera.notifications.telegram.enabled = true;
    assert_invalid(&camera, "notifications.telegram.bot_token");
    camera.notifications.telegram.bot_token = "123:token".to_owned();
    assert_invalid(&camera, "notifications.telegram.chat_id");
    camera.notifications.telegram.chat_id = "-100123".to_owned();
    assert_valid(&camera);
    camera.notifications.telegram.thread_id = "abc".to_owned();
    assert_invalid(&camera, "notifications.telegram.thread_id");
    camera.notifications.telegram.thread_id = "42".to_owned();
    assert_valid(&camera);
    camera.notifications.telegram.bot_token = "bad token".to_owned();
    assert_invalid(&camera, "notifications.telegram.bot_token");

    camera.notifications.shell.enabled = true;
    camera.notifications.shell.event_start = "x".repeat(4097);
    assert_invalid(&camera, "notifications.shell.event_start");
}

#[test]
fn upload_validation() {
    let mut camera = CameraConfig::default();
    camera.upload.enabled = true;
    assert_invalid(&camera, "upload.host");
    camera.upload.host = "ftp.example.org".to_owned();
    assert_valid(&camera);
    camera.upload.port = 0;
    assert_invalid(&camera, "upload.port");
    camera.upload.port = 65_536;
    assert_invalid(&camera, "upload.port");
    camera.upload.port = 21;
    camera.upload.host = "ftp.example.org/path".to_owned();
    assert_invalid(&camera, "upload.host");
    camera.upload.host = "ftp.example.org".to_owned();
    camera.upload.path = "relative".to_owned();
    assert_invalid(&camera, "upload.path");
    camera.upload.path = "/a/../b".to_owned();
    assert_invalid(&camera, "upload.path");
    camera.upload.path = "/uploads".to_owned();
    assert_valid(&camera);

    camera.upload.service = hub_core::UploadService::Ftps;
    camera.upload.enabled = false;
    camera.upload.host = String::new();
    assert_valid(&camera);
    camera.upload.enabled = true;
    assert_invalid(&camera, "upload.host");
    camera.upload.enabled = false;

    camera.upload.service = hub_core::UploadService::Webdav;
    camera.upload.host = String::new();
    camera.upload.enabled = true;
    assert_invalid(&camera, "upload.url");
    camera.upload.url = "ftp://dav.example.org".to_owned();
    assert_invalid(&camera, "upload.url");
    camera.upload.url = "https://dav.example.org/remote".to_owned();
    assert_valid(&camera);
}

#[test]
fn templates_and_media_setting_bounds() {
    let mut camera = CameraConfig::default();
    for invalid in ["../x", "/abs", "a//b", "a/", "a\\b", "bad:*", "trail%", ""] {
        camera.pictures.filename_template = invalid.to_owned();
        assert_invalid(&camera, "pictures.filename_template");
        camera.pictures.filename_template = "%Y-%m-%d/%H-%M-%S".to_owned();
        camera.movies.filename_template = invalid.to_owned();
        assert_invalid(&camera, "movies.filename_template");
        camera.movies.filename_template = "%Y-%m-%d/%H-%M-%S".to_owned();
    }
    camera.pictures.filename_template = "%Y-%m-%d/%H-%M-%S".to_owned();
    camera.movies.filename_template = "clip-%Y%m%d-%H%M%S.mp4".to_owned();
    assert_valid(&camera);

    camera.movies.max_length_seconds = 0;
    assert_invalid(&camera, "movies.max_length_seconds");
    camera.movies.max_length_seconds = 3601;
    assert_invalid(&camera, "movies.max_length_seconds");
    camera.movies.max_length_seconds = 3600;
    assert_valid(&camera);

    camera.timelapse.fps = 0;
    assert_invalid(&camera, "timelapse.fps");
    camera.timelapse.fps = 61;
    assert_invalid(&camera, "timelapse.fps");
    camera.timelapse.fps = 15;
    camera.timelapse.interval_seconds = 0;
    assert_invalid(&camera, "timelapse.interval_seconds");
    camera.timelapse.interval_seconds = 60;
    camera.timelapse.preserve_days = 3651;
    assert_invalid(&camera, "timelapse.preserve_days");
    camera.timelapse.preserve_days = 0;

    camera.pictures.pre_capture_frames = 301;
    assert_invalid(&camera, "pictures.pre_capture_frames");
    camera.pictures.pre_capture_frames = 0;
    camera.pictures.interval_seconds = 0;
    assert_invalid(&camera, "pictures.interval_seconds");
    camera.pictures.interval_seconds = 60;

    camera.overlay.scale = 0;
    assert_invalid(&camera, "overlay.scale");
    camera.overlay.scale = 11;
    assert_invalid(&camera, "overlay.scale");
    camera.overlay.scale = 1;
    camera.overlay.left = "x".repeat(201);
    assert_invalid(&camera, "overlay.left");
}

#[test]
fn settings_validation() {
    let mut settings = Settings::default();
    settings.general.language = "DE".to_owned();
    assert!(settings.validate().is_err());
    settings.general.language = "de".to_owned();
    settings.general.timezone = "../etc/localtime".to_owned();
    assert!(settings.validate().is_err());
    settings.general.timezone = "Europe/Berlin".to_owned();
    settings.storage.cleanup_interval_hours = 0;
    assert!(settings.validate().is_err());
    settings.storage.cleanup_interval_hours = 12;
    settings.storage.disk_warning_percent = 101;
    assert!(settings.validate().is_err());
    settings.storage.disk_warning_percent = 90;
    settings.storage.media_root = "/srv/../media".to_owned();
    assert!(settings.validate().is_err());
    settings.storage.media_root = "/srv/media".to_owned();
    settings.system.zip_timeout_seconds = 3601;
    assert!(settings.validate().is_err());
    settings.system.zip_timeout_seconds = 300;
    settings.system.timelapse_timeout_seconds = 0;
    assert!(settings.validate().is_err());
    settings.system.timelapse_timeout_seconds = 600;
    settings.validate().expect("valid settings");
}

#[test]
fn auth_settings_update_validation() {
    let valid = AuthSettingsUpdate {
        auth_enabled: true,
        guest_enabled: true,
        guest_username: "guest".to_owned(),
        guest_password: Some("longenough".to_owned()),
    };
    valid.validate().expect("valid auth settings update");
    let no_password = AuthSettingsUpdate {
        guest_password: None,
        ..valid.clone()
    };
    no_password.validate().expect("no password keeps stored");
    let mut invalid = valid.clone();
    invalid.guest_username = "bad name".to_owned();
    assert!(invalid.validate().is_err());
    invalid.guest_username = "guest".to_owned();
    invalid.guest_password = Some("short".to_owned());
    assert!(invalid.validate().is_err());
    assert!(
        serde_json::from_str::<AuthSettingsUpdate>(
            r#"{"auth_enabled":true,"guest_enabled":true,"guest_username":"guest","extra":1}"#
        )
        .is_err()
    );
}

#[test]
fn core_error_display_includes_field() {
    let error = CoreError::validation("name", "must not be blank");
    assert_eq!(error.to_string(), "invalid name: must not be blank");
}
