#![allow(
    clippy::field_reassign_with_default,
    reason = "tests start from CameraConfig::default() and mutate individual fields to exercise validation boundaries"
)]

use hub_core::{
    CameraConfig, CameraPublic, CameraState, CameraUrls, CoreError, MediaKind,
    build_media_rel_path, normalize_media_rel_path, parse_media_rel_path,
};

fn camera_with_secrets() -> CameraConfig {
    let mut camera = CameraConfig::default();
    camera.id = 3;
    camera.source_password = "source-secret-123".to_owned();
    camera.notifications.email.password = "smtp-secret-456".to_owned();
    camera.notifications.telegram.bot_token = "telegram-secret-789".to_owned();
    camera.upload.password = "upload-secret-012".to_owned();
    camera.ptz.device_url = "http://camera.local/onvif/device_service".to_owned();
    camera.ptz.profile_token = "profile-1".to_owned();
    camera.ptz.username = "ptz-user".to_owned();
    camera.ptz.password = "ptz-secret-345".to_owned();
    camera
}

#[test]
fn public_view_redacts_all_secrets_and_sets_flags() {
    let camera = camera_with_secrets();
    let public = CameraPublic::from_config(
        &camera,
        CameraState::default(),
        CameraUrls::for_camera(camera.id),
    );
    let text = serde_json::to_string(&public).expect("serialize public camera");
    for secret in [
        "source-secret-123",
        "smtp-secret-456",
        "telegram-secret-789",
        "upload-secret-012",
        "ptz-secret-345",
    ] {
        assert!(!text.contains(secret), "public view leaked {secret}");
    }
    let value = serde_json::to_value(&public).expect("serialize public camera");
    assert_eq!(value["source_password_set"], true);
    assert_eq!(value["notifications"]["email"]["password_set"], true);
    assert_eq!(value["notifications"]["telegram"]["bot_token_set"], true);
    assert_eq!(value["upload"]["password_set"], true);
    assert_eq!(value["ptz"]["password_set"], true);
    assert_eq!(value["ptz"]["enabled"], true);
    assert_eq!(value["ptz"]["username"], "ptz-user");
    assert_eq!(
        value["ptz"]["device_url"],
        "http://camera.local/onvif/device_service"
    );
    assert_eq!(value["ptz"]["profile_token"], "profile-1");
    assert!(value["notifications"]["email"].get("password").is_none());
    assert!(
        value["notifications"]["telegram"]
            .get("bot_token")
            .is_none()
    );
    assert!(value["upload"].get("password").is_none());
    assert!(value["ptz"].get("password").is_none());

    let mut guest = public;
    guest.redact_for_guest();
    let guest_value = serde_json::to_value(&guest).expect("serialize guest camera");
    assert_eq!(guest_value["ptz"]["enabled"], false);
    assert_eq!(guest_value["ptz"]["device_url"], "");
    assert_eq!(guest_value["ptz"]["profile_token"], "");
    assert_eq!(guest_value["ptz"]["username"], "");
    assert_eq!(guest_value["ptz"]["password_set"], false);
    let guest_text = serde_json::to_string(&guest).expect("serialize guest camera");
    for secret in ["ptz-secret-345", "camera.local", "ptz-user", "profile-1"] {
        assert!(!guest_text.contains(secret), "guest view leaked {secret}");
    }
}

#[test]
fn public_view_flags_are_false_when_secrets_are_empty() {
    let camera = CameraConfig::default();
    let public =
        CameraPublic::from_config(&camera, CameraState::default(), CameraUrls::for_camera(1));
    let value = serde_json::to_value(&public).expect("serialize public camera");
    assert_eq!(value["source_password_set"], false);
    assert_eq!(value["notifications"]["email"]["password_set"], false);
    assert_eq!(value["notifications"]["telegram"]["bot_token_set"], false);
    assert_eq!(value["upload"]["password_set"], false);
}

#[test]
fn preserve_secrets_keeps_stored_values_for_empty_incoming() {
    let previous = camera_with_secrets();
    let mut incoming = CameraConfig::default();
    incoming.id = previous.id;
    incoming.name = "Renamed".to_owned();
    incoming.overlay.left = "left".to_owned();
    incoming.notifications.email.smtp_host = "smtp.example.org".to_owned();

    incoming.preserve_secrets_from(&previous);
    assert_eq!(incoming.source_password, "source-secret-123");
    assert_eq!(incoming.notifications.email.password, "smtp-secret-456");
    assert_eq!(
        incoming.notifications.telegram.bot_token,
        "telegram-secret-789"
    );
    assert_eq!(incoming.upload.password, "upload-secret-012");
    assert_eq!(incoming.ptz.password, "ptz-secret-345");
    assert_eq!(incoming.name, "Renamed");
    assert_eq!(incoming.overlay.left, "left");
    assert_eq!(incoming.notifications.email.smtp_host, "smtp.example.org");

    let mut replacement = CameraConfig::default();
    replacement.source_password = "new-source".to_owned();
    replacement.notifications.email.password = "new-smtp".to_owned();
    replacement.notifications.telegram.bot_token = "new-telegram".to_owned();
    replacement.upload.password = "new-upload".to_owned();
    replacement.ptz.password = "new-ptz".to_owned();
    replacement.preserve_secrets_from(&previous);
    assert_eq!(replacement.source_password, "new-source");
    assert_eq!(replacement.notifications.email.password, "new-smtp");
    assert_eq!(replacement.notifications.telegram.bot_token, "new-telegram");
    assert_eq!(replacement.upload.password, "new-upload");
    assert_eq!(replacement.ptz.password, "new-ptz");
}

#[test]
fn media_path_builder_uses_canonical_layout() {
    let picture = build_media_rel_path(1, MediaKind::Pictures, "2026-12-30/12-00-00.jpg")
        .expect("build picture path");
    assert_eq!(picture, "1/pictures/2026-12-30/12-00-00.jpg");

    let movie = build_media_rel_path(12, MediaKind::Movies, "2026-12-30/clip.mp4")
        .expect("build movie path");
    assert_eq!(movie, "12/movies/2026-12-30/clip.mp4");

    assert!(build_media_rel_path(0, MediaKind::Pictures, "a.jpg").is_err());
    for invalid in [
        "",
        "../x.jpg",
        "/abs.jpg",
        "a//b.jpg",
        "a/../b.jpg",
        "a\\b.jpg",
        "a/",
        "./a.jpg",
    ] {
        assert!(
            build_media_rel_path(1, MediaKind::Pictures, invalid).is_err(),
            "expected invalid rendered template {invalid:?}"
        );
    }
}

#[test]
fn media_path_parser_extracts_camera_and_kind() {
    let parts = parse_media_rel_path("7/pictures/2026-12-30/12-00-00.jpg")
        .expect("parse canonical media path");
    assert_eq!(parts.camera_id, 7);
    assert_eq!(parts.kind, MediaKind::Pictures);
    assert_eq!(parts.normalized, "7/pictures/2026-12-30/12-00-00.jpg");

    let parts =
        parse_media_rel_path("12/movies/2026-12-30/sub/clip.mp4").expect("parse nested media path");
    assert_eq!(parts.camera_id, 12);
    assert_eq!(parts.kind, MediaKind::Movies);

    for invalid in [
        "pictures/2026-12-30/x.jpg",
        "0/pictures/x.jpg",
        "01/pictures/x.jpg",
        "1/other/x.jpg",
        "1/pictures",
        "1/pictures/",
        "../1/pictures/x.jpg",
        "/1/pictures/x.jpg",
        "1/pictures/../x.jpg",
    ] {
        assert!(
            parse_media_rel_path(invalid).is_err(),
            "expected invalid media path {invalid:?}"
        );
    }
}

#[test]
fn media_path_normalization_rejects_unsafe_paths() {
    assert_eq!(
        normalize_media_rel_path("1/pictures/2026-12-30/a.jpg").expect("valid path"),
        "1/pictures/2026-12-30/a.jpg"
    );
    for invalid in [
        "",
        "/abs",
        "a\\b",
        "a//b",
        "a/./b",
        "a/../b",
        "a/\u{0007}b",
        &"a".repeat(1025),
    ] {
        let Err(CoreError::Validation { field, .. }) = normalize_media_rel_path(invalid) else {
            panic!("expected invalid path {invalid:?}");
        };
        assert_eq!(field, "path");
    }
}

#[test]
fn media_kind_parsing_and_display() {
    assert_eq!(
        "pictures".parse::<MediaKind>().expect("pictures"),
        MediaKind::Pictures
    );
    assert_eq!(
        "movies".parse::<MediaKind>().expect("movies"),
        MediaKind::Movies
    );
    assert!("other".parse::<MediaKind>().is_err());
    assert_eq!(MediaKind::Pictures.to_string(), "pictures");
    assert_eq!(MediaKind::Movies.as_str(), "movies");
}
