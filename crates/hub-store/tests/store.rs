#![allow(
    clippy::expect_used,
    reason = "integration test helpers use expect for concise fixture setup"
)]

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hub_core::{CameraConfig, CameraType, EventType, Role, Settings};
use hub_store::{
    ApiKeyRecord, NewEvent, SessionRecord, Store, StoreError, UserRecord, format_rfc3339_utc,
    parse_rfc3339_utc,
};
use rusqlite::{Connection, params};
use tempfile::tempdir;

fn temp_db() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("camera-hub.sqlite3");
    (dir, path)
}

fn sample_camera(name: &str) -> CameraConfig {
    CameraConfig {
        name: name.to_owned(),
        ..CameraConfig::default()
    }
}

#[test]
fn memory_store_seeds_default_settings_and_camera() {
    let store = Store::open_in_memory().expect("open memory store");
    assert_eq!(store.schema_version().expect("schema version"), 1);
    let settings = store.get_settings().expect("settings");
    assert_eq!(settings, Settings::default());
    let cameras = store.list_cameras().expect("cameras");
    assert_eq!(cameras.len(), 1);
    let camera = &cameras[0];
    assert_eq!(camera.id, 1);
    assert_eq!(camera.name, "Kamera");
    assert_eq!(camera.camera_type, CameraType::Local);
    assert_eq!(camera.device, "/dev/video0");
    assert_eq!(camera.resolution, "1280x720");
    assert_eq!(camera.framerate, 15);
    assert!(camera.enabled);
    assert!(camera.motion.enabled);
    assert_eq!(camera.motion.min_interval_seconds, 5);
    assert_eq!(camera.motion.max_per_minute, 30);
    assert!(!camera.created_at.is_empty());
    assert_eq!(camera.created_at, camera.updated_at);
}

#[test]
fn migrations_are_idempotent_and_reopen_keeps_data() {
    let (_dir, path) = temp_db();
    {
        let store = Store::open(&path).expect("open");
        let mut settings = store.get_settings().expect("settings");
        settings.general.server_name = "Home Hub".to_owned();
        store.update_settings(&settings).expect("update settings");
        let created = store
            .create_camera(&sample_camera("Garden"))
            .expect("create");
        assert_eq!(created.id, 2);
    }
    let store = Store::open(&path).expect("reopen");
    assert_eq!(store.schema_version().expect("schema version"), 1);
    let settings = store.get_settings().expect("settings");
    assert_eq!(settings.general.server_name, "Home Hub");
    let cameras = store.list_cameras().expect("cameras");
    assert_eq!(
        cameras.iter().map(|camera| camera.id).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(cameras[1].name, "Garden");
    drop(store);
    let store = Store::open(&path).expect("reopen again");
    assert_eq!(store.list_cameras().expect("cameras").len(), 2);
}

#[test]
fn settings_update_validates_and_merges_defaults() {
    let (_dir, path) = temp_db();
    let store = Store::open(&path).expect("open");
    let mut settings = store.get_settings().expect("settings");
    settings.general.timezone = "UTC".to_owned();
    settings.system.zip_timeout_seconds = 120;
    store.update_settings(&settings).expect("update");
    assert_eq!(store.get_settings().expect("get"), settings);

    let mut invalid = settings.clone();
    invalid.general.server_name = String::new();
    let error = store.update_settings(&invalid).expect_err("must reject");
    assert!(matches!(error, StoreError::Validation(_)));
    assert_eq!(store.get_settings().expect("get"), settings);

    let raw = Connection::open(&path).expect("raw open");
    raw.execute(
        "UPDATE settings SET value = ?1 WHERE key = 'settings'",
        params![r#"{"general":{"server_name":"Merged"}}"#],
    )
    .expect("raw partial write");
    let merged = store.get_settings().expect("merged settings");
    assert_eq!(merged.general.server_name, "Merged");
    assert_eq!(merged.general.language, "de");
    assert_eq!(merged.storage.media_root, hub_core::DEFAULT_MEDIA_ROOT);
    assert_eq!(merged.system.timelapse_timeout_seconds, 600);

    raw.execute(
        "UPDATE settings SET value = 'not json' WHERE key = 'settings'",
        [],
    )
    .expect("raw corrupt write");
    let error = store.get_settings().expect_err("corrupt settings");
    assert!(matches!(error, StoreError::InvalidJson { .. }));
}

#[test]
fn camera_crud_persists_and_ids_are_never_reused() {
    let (_dir, path) = temp_db();
    let store = Store::open(&path).expect("open");
    let created = store
        .create_camera(&sample_camera("Front"))
        .expect("create");
    assert_eq!(created.id, 2);
    assert!(!created.created_at.is_empty());
    let original_created_at = created.created_at.clone();

    let mut update = sample_camera("Front Door");
    update.id = 999;
    update.created_at = "bogus".to_owned();
    update.updated_at = "bogus".to_owned();
    let updated = store
        .update_camera(2, &update)
        .expect("update")
        .expect("exists");
    assert_eq!(updated.id, 2);
    assert_eq!(updated.created_at, original_created_at);
    assert_ne!(updated.updated_at, "bogus");
    assert_eq!(
        store.get_camera(2).expect("get").expect("exists").name,
        "Front Door"
    );
    assert!(store.update_camera(999, &update).expect("update").is_none());
    assert!(store.get_camera(u64::MAX).expect("get").is_none());

    assert!(store.delete_camera(1).expect("delete"));
    assert!(!store.delete_camera(1).expect("delete again"));
    let next = store.create_camera(&sample_camera("Back")).expect("create");
    assert_eq!(next.id, 3);
    assert!(store.delete_camera(3).expect("delete"));
    let later = store.create_camera(&sample_camera("Side")).expect("create");
    assert_eq!(later.id, 4);
    drop(store);

    let reopened = Store::open(&path).expect("reopen");
    let cameras = reopened.list_cameras().expect("list");
    assert_eq!(
        cameras.iter().map(|camera| camera.id).collect::<Vec<_>>(),
        vec![2, 4]
    );
    assert_eq!(cameras[0].name, "Front Door");
    assert_eq!(cameras[1].name, "Side");
}

#[test]
fn replace_settings_and_cameras_is_atomic() {
    let store = Store::open_in_memory().expect("open");
    let mut settings = Settings::default();
    settings.general.server_name = "Restored".to_owned();
    let mut restored_a = sample_camera("Restored A");
    restored_a.id = 5;
    restored_a.created_at = "2026-01-01T00:00:00Z".to_owned();
    restored_a.updated_at = "2026-01-02T00:00:00Z".to_owned();
    let restored_b = sample_camera("Restored B");

    let mut invalid = sample_camera("Bad");
    invalid.name = String::new();
    assert!(matches!(
        store.replace_settings_and_cameras(&settings, &[restored_a.clone(), invalid]),
        Err(StoreError::Validation(_))
    ));
    assert_eq!(store.list_cameras().expect("list").len(), 1);
    assert_eq!(
        store.get_settings().expect("settings").general.server_name,
        "Eule"
    );

    let restored = store
        .replace_settings_and_cameras(&settings, &[restored_a, restored_b])
        .expect("replace");
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].id, 5);
    assert_eq!(restored[0].created_at, "2026-01-01T00:00:00Z");
    assert_eq!(restored[1].id, 6);
    assert_eq!(
        store.get_settings().expect("settings").general.server_name,
        "Restored"
    );
    let ids: Vec<u64> = store
        .list_cameras()
        .expect("list")
        .iter()
        .map(|camera| camera.id)
        .collect();
    assert_eq!(ids, vec![5, 6]);
}

#[test]
fn events_crud_ordering_since_and_constraints() {
    let store = Store::open_in_memory().expect("open");
    let mut first = NewEvent {
        camera_id: 1,
        event_type: EventType::Motion,
        started_at: "2026-12-30T12:00:00Z".to_owned(),
        ended_at: None,
        details: "motion started".to_owned(),
        picture_path: Some("1/pictures/a.jpg".to_owned()),
        movie_path: None,
    };
    let event_a = store.create_event(&first).expect("create a");
    first.started_at = "2026-12-30T13:05:00+01:00".to_owned();
    first.details = "second".to_owned();
    first.event_type = EventType::Snapshot;
    first.picture_path = None;
    let event_b = store.create_event(&first).expect("create b");
    assert_eq!(event_b.started_at, "2026-12-30T12:05:00Z");
    assert_eq!(event_b.event_type, EventType::Snapshot);
    first.started_at = "2026-12-30T12:10:00Z".to_owned();
    first.details = "third".to_owned();
    first.event_type = EventType::Movie;
    first.movie_path = Some("1/movies/m.mkv".to_owned());
    let event_c = store.create_event(&first).expect("create c");

    let listed = store.list_events(1, 50, None).expect("list");
    assert_eq!(
        listed.iter().map(|event| event.id).collect::<Vec<_>>(),
        vec![event_c.id, event_b.id, event_a.id]
    );
    assert_eq!(listed[2].details, "motion started");
    assert_eq!(listed[2].picture_path.as_deref(), Some("1/pictures/a.jpg"));
    let limited = store.list_events(1, 2, None).expect("limited");
    assert_eq!(limited.len(), 2);
    assert_eq!(limited[0].id, event_c.id);
    let since_exact = store
        .list_events(1, 50, Some("2026-12-30T12:05:00Z"))
        .expect("since");
    assert_eq!(
        since_exact.iter().map(|event| event.id).collect::<Vec<_>>(),
        vec![event_c.id, event_b.id]
    );
    let since_offset = store
        .list_events(1, 50, Some("2026-12-30T13:05:00+01:00"))
        .expect("since offset");
    assert_eq!(
        since_offset
            .iter()
            .map(|event| event.id)
            .collect::<Vec<_>>(),
        vec![event_c.id, event_b.id]
    );
    assert!(matches!(
        store.list_events(1, 50, Some("not-a-date")),
        Err(StoreError::InvalidTimestamp(_))
    ));

    assert!(
        store
            .end_event(event_a.id, "2026-12-30T12:01:00Z")
            .expect("end")
    );
    let ended = store.get_event(event_a.id).expect("get").expect("exists");
    assert_eq!(ended.ended_at.as_deref(), Some("2026-12-30T12:01:00Z"));
    assert!(
        !store
            .end_event(9999, "2026-12-30T12:01:00Z")
            .expect("missing")
    );
    assert!(
        store
            .list_events(999, 50, None)
            .expect("unknown camera")
            .is_empty()
    );

    let mut orphan = first.clone();
    orphan.camera_id = 999;
    assert!(matches!(
        store.create_event(&orphan),
        Err(StoreError::Sqlite(_))
    ));
    let mut bad_time = first;
    bad_time.started_at = "2026-12-30".to_owned();
    assert!(matches!(
        store.create_event(&bad_time),
        Err(StoreError::InvalidTimestamp(_))
    ));
}

#[test]
fn users_sessions_and_api_keys_crud() {
    let store = Store::open_in_memory().expect("open");
    let admin = UserRecord {
        username: "admin".to_owned(),
        role: Role::Admin,
        password_hash: "hash-1".to_owned(),
        created_at: "2026-12-30T12:00:00Z".to_owned(),
        updated_at: "2026-12-30T12:00:00Z".to_owned(),
    };
    assert!(store.insert_first_admin(&admin).expect("first admin"));
    assert!(!store.insert_first_admin(&admin).expect("second admin"));
    assert_eq!(store.count_admins().expect("count"), 1);
    let mut updated = admin.clone();
    updated.password_hash = "hash-2".to_owned();
    updated.updated_at = "2026-12-30T13:00:00Z".to_owned();
    store.upsert_user(&updated).expect("upsert");
    let loaded = store.get_user("admin").expect("get").expect("exists");
    assert_eq!(loaded.password_hash, "hash-2");
    assert_eq!(loaded.created_at, "2026-12-30T12:00:00Z");
    assert_eq!(loaded.updated_at, "2026-12-30T13:00:00Z");
    assert_eq!(store.list_users().expect("list").len(), 1);
    assert!(!store.remove_user("missing").expect("remove missing"));
    assert!(store.get_user("missing").expect("get").is_none());

    let session = SessionRecord {
        token_hash: "token-1".to_owned(),
        username: "admin".to_owned(),
        role: Role::Admin,
        csrf_token: "csrf-1".to_owned(),
        created_at: "2026-12-30T12:00:00Z".to_owned(),
        expires_at: "2027-01-06T12:00:00Z".to_owned(),
    };
    store.create_session(&session).expect("create session");
    assert!(matches!(
        store.create_session(&session),
        Err(StoreError::Sqlite(_))
    ));
    let loaded = store.get_session("token-1").expect("get").expect("exists");
    assert_eq!(loaded.csrf_token, "csrf-1");
    assert!(
        store
            .touch_session("token-1", "2027-02-01T00:00:00Z")
            .expect("touch")
    );
    assert_eq!(
        store
            .get_session("token-1")
            .expect("get")
            .expect("exists")
            .expires_at,
        "2027-02-01T00:00:00Z"
    );
    let expired = SessionRecord {
        token_hash: "token-expired".to_owned(),
        expires_at: "2026-01-01T00:00:00Z".to_owned(),
        ..session.clone()
    };
    store.create_session(&expired).expect("create expired");
    let other = SessionRecord {
        token_hash: "token-other".to_owned(),
        ..session.clone()
    };
    store.create_session(&other).expect("create other");
    let removed = store
        .delete_expired_sessions("2026-12-30T00:00:00Z")
        .expect("purge");
    assert_eq!(removed, 1);
    assert!(store.get_session("token-expired").expect("get").is_none());
    let removed = store
        .delete_sessions_for_user_except("admin", "token-1")
        .expect("except");
    assert_eq!(removed, 1);
    assert!(store.get_session("token-other").expect("get").is_none());
    assert!(store.get_session("token-1").expect("get").is_some());
    assert!(store.delete_session("token-1").expect("delete"));
    assert!(!store.delete_session("token-1").expect("delete again"));

    let key = ApiKeyRecord {
        id: "key-1".to_owned(),
        label: "home-assistant".to_owned(),
        key_hash: "hash-key-1".to_owned(),
        created_at: "2026-12-30T12:00:00Z".to_owned(),
        last_used_at: None,
    };
    store.create_api_key(&key).expect("create key");
    let duplicate = ApiKeyRecord {
        id: "key-2".to_owned(),
        ..key.clone()
    };
    assert!(matches!(
        store.create_api_key(&duplicate),
        Err(StoreError::Sqlite(_))
    ));
    assert_eq!(store.list_api_keys().expect("list").len(), 1);
    assert_eq!(
        store
            .get_api_key_by_hash("hash-key-1")
            .expect("get")
            .expect("exists")
            .label,
        "home-assistant"
    );
    assert!(store.get_api_key_by_hash("missing").expect("get").is_none());
    assert!(
        store
            .touch_api_key("key-1", "2026-12-30T14:00:00Z")
            .expect("touch")
    );
    assert_eq!(
        store
            .get_api_key_by_hash("hash-key-1")
            .expect("get")
            .expect("exists")
            .last_used_at
            .as_deref(),
        Some("2026-12-30T14:00:00Z")
    );
    assert!(
        !store
            .touch_api_key("missing", "2026-12-30T14:00:00Z")
            .expect("touch")
    );
    assert!(store.delete_api_key("key-1").expect("delete"));
    assert!(!store.delete_api_key("key-1").expect("delete again"));
    assert!(store.list_api_keys().expect("list").is_empty());
}

#[test]
fn corrupt_stored_json_and_bad_rows_are_reported() {
    let (_dir, path) = temp_db();
    let store = Store::open(&path).expect("open");
    let raw = Connection::open(&path).expect("raw open");
    raw.execute("UPDATE cameras SET config_json = '{bad' WHERE id = 1", [])
        .expect("corrupt camera");
    assert!(matches!(
        store.get_camera(1),
        Err(StoreError::InvalidJson { .. })
    ));
    assert!(matches!(
        store.list_cameras(),
        Err(StoreError::InvalidJson { .. })
    ));

    raw.execute(
        "INSERT INTO events (camera_id, type, started_at, details_json, created_at) \
         VALUES (1, 'unknown-kind', '2026-12-30T12:00:00Z', '\"x\"', '2026-12-30T12:00:00Z')",
        [],
    )
    .expect("insert bad event type");
    let events = store.list_events(1, 50, None);
    assert!(matches!(events, Err(StoreError::CorruptData(_))));

    let bad_role = raw.execute(
        "INSERT INTO users (username, role, password_hash, created_at, updated_at) \
         VALUES ('weird', 'owner', 'h', 't', 't')",
        [],
    );
    assert!(bad_role.is_err(), "role CHECK constraint must reject");

    raw.execute("UPDATE events SET details_json = 'not json'", [])
        .expect("corrupt event details");
    assert!(matches!(
        store.list_events(1, 50, None),
        Err(StoreError::InvalidJson { .. })
    ));
}

#[test]
fn rfc3339_format_and_parse_roundtrip() {
    let epoch = UNIX_EPOCH + Duration::from_secs(1_798_632_000);
    assert_eq!(format_rfc3339_utc(epoch), "2026-12-30T12:00:00Z");
    let parsed = parse_rfc3339_utc("2026-12-30T12:00:00Z").expect("parse z");
    assert_eq!(format_rfc3339_utc(parsed), "2026-12-30T12:00:00Z");
    let offset = parse_rfc3339_utc("2026-12-30T13:00:00+01:00").expect("parse offset");
    assert_eq!(offset, parsed);
    let negative = parse_rfc3339_utc("2026-12-30T07:00:00-05:00").expect("parse negative");
    assert_eq!(negative, parsed);
    let fractional = parse_rfc3339_utc("2024-02-29T00:00:00.250Z").expect("parse fraction");
    assert_eq!(format_rfc3339_utc(fractional), "2024-02-29T00:00:00Z");
    for invalid in [
        "2023-02-29T00:00:00Z",
        "2026-12-30T24:00:00Z",
        "2026-12-30T12:00:00",
        "2026-13-01T00:00:00Z",
        "not-a-date",
    ] {
        assert!(
            parse_rfc3339_utc(invalid).is_err(),
            "expected invalid: {invalid}"
        );
    }
    let pre_epoch = SystemTime::UNIX_EPOCH - Duration::from_secs(1);
    assert_eq!(format_rfc3339_utc(pre_epoch), "1970-01-01T00:00:00Z");
}
