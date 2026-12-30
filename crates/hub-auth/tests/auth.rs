#![allow(
    clippy::expect_used,
    reason = "integration test helpers use expect for concise fixture setup"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hub_auth::{
    API_KEY_USERNAME, AuthError, AuthService, ManualClock, SESSION_COOKIE_NAME, SessionGrant,
    reset_setup_token,
};
use hub_core::{AuthSettingsUpdate, Role};
use hub_store::{Store, UserRecord};
use sha2::{Digest, Sha256};
use tempfile::tempdir;

const BASE_TIME_SECS: u64 = 1_798_632_000; // 2026-12-30T12:00:00Z
const ADMIN_PASSWORD: &str = "adminpass1";
const GUEST_PASSWORD: &str = "guestpass1";

struct Harness {
    _dir: tempfile::TempDir,
    store: Arc<Store>,
    clock: Arc<ManualClock>,
    service: AuthService,
    token_path: PathBuf,
}

fn harness() -> Harness {
    let dir = tempdir().expect("tempdir");
    let store = Arc::new(Store::open(dir.path().join("hub.sqlite3")).expect("store"));
    let token_path = dir.path().join("setup-token");
    let clock = Arc::new(ManualClock::new(
        UNIX_EPOCH + Duration::from_secs(BASE_TIME_SECS),
    ));
    let service = AuthService::with_clock(Arc::clone(&store), token_path.clone(), clock.clone())
        .expect("service");
    Harness {
        _dir: dir,
        store,
        clock,
        service,
        token_path,
    }
}

fn read_token(path: &std::path::Path) -> String {
    fs::read_to_string(path)
        .expect("read token")
        .trim()
        .to_owned()
}

fn setup_admin(harness: &Harness) -> SessionGrant {
    let token = read_token(&harness.token_path);
    harness
        .service
        .complete_setup(&token, "admin", ADMIN_PASSWORD)
        .expect("complete setup")
}

fn session_context(harness: &Harness, token: &str) -> hub_auth::AuthContext {
    harness
        .service
        .resolve_session(token)
        .expect("resolve")
        .expect("session present")
}

fn guest_update(
    auth_enabled: bool,
    guest_enabled: bool,
    guest_username: &str,
    guest_password: Option<&str>,
) -> AuthSettingsUpdate {
    AuthSettingsUpdate {
        auth_enabled,
        guest_enabled,
        guest_username: guest_username.to_owned(),
        guest_password: guest_password.map(str::to_owned),
    }
}

fn sha256_hex(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

#[test]
fn setup_token_file_mode_validation_and_consumption() {
    let harness = harness();
    assert_eq!(SESSION_COOKIE_NAME, "hub_session");
    let status = harness.service.setup_status().expect("status");
    assert!(status.setup_required);
    assert!(status.auth_enabled);

    let metadata = fs::metadata(&harness.token_path).expect("token exists");
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    let token = read_token(&harness.token_path);
    assert!(token.len() >= 32);
    assert_eq!(harness.store.count_admins().expect("admins"), 0);

    assert!(matches!(
        harness
            .service
            .complete_setup("wrong-token", "admin", ADMIN_PASSWORD),
        Err(AuthError::InvalidSetupToken)
    ));
    assert_eq!(harness.store.count_admins().expect("admins"), 0);
    assert!(harness.token_path.exists());

    assert!(matches!(
        harness
            .service
            .complete_setup(&token, "bad name", ADMIN_PASSWORD),
        Err(AuthError::Core(_))
    ));
    assert!(matches!(
        harness.service.complete_setup(&token, "admin", "short"),
        Err(AuthError::Core(_))
    ));
    assert_eq!(harness.store.count_admins().expect("admins"), 0);
    assert!(harness.token_path.exists());

    let grant = harness
        .service
        .complete_setup(&token, "admin", ADMIN_PASSWORD)
        .expect("setup success");
    assert!(grant.token.len() >= 32);
    assert!(grant.csrf_token.len() >= 32);
    assert_eq!(grant.expires_at, "2027-01-06T12:00:00Z");
    assert_eq!(grant.user.username, "admin");
    assert_eq!(grant.user.role, Role::Admin);
    assert!(grant.user.capabilities.manage_users);
    assert!(!harness.token_path.exists(), "token file consumed");
    assert_eq!(harness.store.count_admins().expect("admins"), 1);
    let admin = harness
        .store
        .get_user("admin")
        .expect("get user")
        .expect("admin exists");
    assert!(admin.password_hash.starts_with("$argon2id$"));
    assert!(!admin.password_hash.contains(ADMIN_PASSWORD));
    assert!(matches!(
        harness
            .service
            .complete_setup(&token, "other", ADMIN_PASSWORD),
        Err(AuthError::SetupAlreadyCompleted)
    ));
    let status = harness.service.setup_status().expect("status");
    assert!(!status.setup_required);
    assert!(status.auth_enabled);

    // A stale token file is removed when the service restarts with an admin.
    fs::write(&harness.token_path, "stale").expect("write stale token");
    let _restarted =
        AuthService::new(Arc::clone(&harness.store), harness.token_path.clone()).expect("restart");
    assert!(!harness.token_path.exists());
}

#[test]
fn setup_reuses_existing_token_file() {
    let dir = tempdir().expect("tempdir");
    let store = Arc::new(Store::open(dir.path().join("hub.sqlite3")).expect("store"));
    let token_path = dir.path().join("nested").join("setup-token");
    fs::create_dir_all(token_path.parent().expect("parent")).expect("mkdir");
    fs::write(&token_path, "preexisting-setup-token\n").expect("write");
    fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).expect("chmod");
    let clock = Arc::new(ManualClock::new(
        UNIX_EPOCH + Duration::from_secs(BASE_TIME_SECS),
    ));
    let service =
        AuthService::with_clock(Arc::clone(&store), token_path.clone(), clock).expect("service");
    assert_eq!(read_token(&token_path), "preexisting-setup-token");
    let grant = service
        .complete_setup("preexisting-setup-token", "admin", ADMIN_PASSWORD)
        .expect("setup with existing token");
    assert_eq!(grant.user.username, "admin");
    assert!(!token_path.exists());
}

#[test]
fn setup_rate_limit_blocks_with_backoff() {
    let harness = harness();
    let token = read_token(&harness.token_path);
    for _ in 0..5 {
        assert!(matches!(
            harness
                .service
                .complete_setup("wrong", "admin", ADMIN_PASSWORD),
            Err(AuthError::InvalidSetupToken)
        ));
    }
    assert!(matches!(
        harness
            .service
            .complete_setup("wrong", "admin", ADMIN_PASSWORD),
        Err(AuthError::RateLimited {
            retry_after_seconds: 30
        })
    ));
    assert!(matches!(
        harness
            .service
            .complete_setup(&token, "admin", ADMIN_PASSWORD),
        Err(AuthError::RateLimited {
            retry_after_seconds: 30
        })
    ));
    harness.clock.advance(Duration::from_secs(29));
    assert!(matches!(
        harness
            .service
            .complete_setup(&token, "admin", ADMIN_PASSWORD),
        Err(AuthError::RateLimited {
            retry_after_seconds: 1
        })
    ));
    harness.clock.advance(Duration::from_secs(1));
    let grant = harness
        .service
        .complete_setup(&token, "admin", ADMIN_PASSWORD)
        .expect("unblocked");
    assert_eq!(grant.user.username, "admin");
}

#[test]
fn login_session_resolve_expire_sliding_and_logout() {
    let harness = harness();
    let setup_grant = setup_admin(&harness);
    assert!(harness.service.logout(&setup_grant.token).expect("logout"));
    assert!(
        harness
            .service
            .resolve_session(&setup_grant.token)
            .expect("resolve")
            .is_none()
    );

    assert!(matches!(
        harness.service.login("admin", "wrong-password", "1.2.3.4"),
        Err(AuthError::InvalidCredentials)
    ));
    assert!(matches!(
        harness.service.login("nobody", "whatever-pass", "1.2.3.4"),
        Err(AuthError::InvalidCredentials)
    ));
    let grant = harness
        .service
        .login("admin", ADMIN_PASSWORD, "1.2.3.4")
        .expect("login");
    assert_eq!(grant.user.username, "admin");
    assert_eq!(grant.user.role, Role::Admin);
    assert!(grant.user.capabilities.backup_restore);
    assert_eq!(grant.expires_at, "2027-01-06T12:00:00Z");
    assert!(!grant.csrf_token.is_empty());

    let context = session_context(&harness, &grant.token);
    assert_eq!(context.user.username, "admin");
    assert!(context.is_session());
    assert!(!context.is_api_key());
    assert!(context.is_admin());
    assert_eq!(
        context.csrf_token.as_deref(),
        Some(grant.csrf_token.as_str())
    );
    assert!(context.session_token_hash.is_some());
    let stored = harness
        .store
        .get_session(&sha256_hex(&grant.token))
        .expect("get session")
        .expect("stored session");
    assert_ne!(stored.token_hash, grant.token);
    assert_eq!(stored.csrf_token, grant.csrf_token);
    assert_eq!(stored.username, "admin");
    assert!(
        harness
            .service
            .resolve_session("bogus-token")
            .expect("resolve")
            .is_none()
    );

    // Sliding expiry: resolving at day 6 renews the 7-day window.
    harness.clock.advance(Duration::from_secs(6 * 86_400));
    assert!(
        harness
            .service
            .resolve_session(&grant.token)
            .expect("resolve")
            .is_some()
    );
    harness.clock.advance(Duration::from_secs(6 * 86_400));
    assert!(
        harness
            .service
            .resolve_session(&grant.token)
            .expect("resolve")
            .is_some()
    );
    harness.clock.advance(Duration::from_secs(7 * 86_400 + 1));
    assert!(
        harness
            .service
            .resolve_session(&grant.token)
            .expect("resolve")
            .is_none()
    );
    assert!(
        harness
            .store
            .get_session(&sha256_hex(&grant.token))
            .expect("get session")
            .is_none()
    );

    let fresh = harness
        .service
        .login("admin", ADMIN_PASSWORD, "1.2.3.4")
        .expect("login");
    assert!(harness.service.logout(&fresh.token).expect("logout"));
    assert!(!harness.service.logout(&fresh.token).expect("logout again"));
    assert_eq!(harness.service.purge_expired_sessions().expect("purge"), 0);
}

#[test]
fn login_rate_limit_backoff_and_per_ip_keys() {
    let harness = harness();
    setup_admin(&harness);
    for _ in 0..5 {
        assert!(matches!(
            harness.service.login("admin", "wrong-password", "10.0.0.1"),
            Err(AuthError::InvalidCredentials)
        ));
    }
    assert!(matches!(
        harness.service.login("admin", ADMIN_PASSWORD, "10.0.0.1"),
        Err(AuthError::RateLimited {
            retry_after_seconds: 30
        })
    ));
    let other_ip = harness
        .service
        .login("admin", ADMIN_PASSWORD, "10.0.0.2")
        .expect("different ip not blocked");
    assert_eq!(other_ip.user.username, "admin");

    harness.clock.advance(Duration::from_secs(30));
    assert!(matches!(
        harness.service.login("admin", "wrong-password", "10.0.0.1"),
        Err(AuthError::InvalidCredentials)
    ));
    assert!(matches!(
        harness.service.login("admin", ADMIN_PASSWORD, "10.0.0.1"),
        Err(AuthError::RateLimited {
            retry_after_seconds: 60
        })
    ));
    harness.clock.advance(Duration::from_secs(60));
    let grant = harness
        .service
        .login("admin", ADMIN_PASSWORD, "10.0.0.1")
        .expect("unblocked");
    assert_eq!(grant.user.role, Role::Admin);
    // A successful login clears the failure state for that key.
    assert!(matches!(
        harness.service.login("admin", "wrong-password", "10.0.0.1"),
        Err(AuthError::InvalidCredentials)
    ));
    assert!(
        harness
            .service
            .login("admin", ADMIN_PASSWORD, "10.0.0.1")
            .is_ok()
    );
}

#[test]
fn api_key_lifecycle_and_context() {
    let harness = harness();
    setup_admin(&harness);
    let created = harness
        .service
        .create_api_key("home-assistant")
        .expect("create key");
    assert!(created.id.len() >= 32);
    assert!(created.key.starts_with("ch_"));
    assert_eq!(created.name, "home-assistant");
    assert_eq!(created.created_at, "2026-12-30T12:00:00Z");

    let records = harness.store.list_api_keys().expect("store list");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].key_hash, sha256_hex(&created.key));
    assert_ne!(records[0].key_hash, created.key);
    assert!(records[0].last_used_at.is_none());

    let context = harness
        .service
        .resolve_api_key(&created.key)
        .expect("resolve")
        .expect("api key valid");
    assert!(context.is_api_key());
    assert!(!context.is_session());
    assert_eq!(context.user.username, API_KEY_USERNAME);
    assert_eq!(context.user.role, Role::Admin);
    assert!(context.user.capabilities.manage_cameras);
    assert!(context.csrf_token.is_none());

    let summaries = harness.service.list_api_keys().expect("list");
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].id, created.id);
    assert_eq!(summaries[0].name, "home-assistant");
    assert_eq!(
        summaries[0].last_used_at.as_deref(),
        Some("2026-12-30T12:00:00Z")
    );
    assert!(
        harness
            .service
            .resolve_api_key("ch_wrong")
            .expect("resolve")
            .is_none()
    );
    assert!(
        harness
            .service
            .resolve_api_key("not-a-key")
            .expect("resolve")
            .is_none()
    );

    for bad_name in [
        String::new(),
        "   ".to_owned(),
        "x".repeat(101),
        "bad\nname".to_owned(),
    ] {
        assert!(matches!(
            harness.service.create_api_key(&bad_name),
            Err(AuthError::Core(_))
        ));
    }
    assert!(!harness.service.delete_api_key("missing").expect("delete"));
    assert!(harness.service.delete_api_key(&created.id).expect("delete"));
    assert!(!harness.service.delete_api_key(&created.id).expect("delete"));
    assert!(
        harness
            .service
            .resolve_api_key(&created.key)
            .expect("resolve")
            .is_none()
    );
    assert!(harness.service.list_api_keys().expect("list").is_empty());
}

#[test]
fn password_change_invalidates_other_sessions() {
    let harness = harness();
    let setup_grant = setup_admin(&harness);
    let second = harness
        .service
        .login("admin", ADMIN_PASSWORD, "1.1.1.1")
        .expect("second login");
    let current_context = session_context(&harness, &setup_grant.token);
    assert!(session_context(&harness, &second.token).is_admin());

    assert!(matches!(
        harness
            .service
            .change_password(&current_context, "wrong-current", "newpassword1"),
        Err(AuthError::InvalidCurrentPassword)
    ));
    assert!(matches!(
        harness
            .service
            .change_password(&current_context, ADMIN_PASSWORD, "short"),
        Err(AuthError::Core(_))
    ));
    harness
        .service
        .change_password(&current_context, ADMIN_PASSWORD, "newpassword1")
        .expect("change password");
    assert!(
        harness
            .service
            .resolve_session(&setup_grant.token)
            .expect("resolve")
            .is_some()
    );
    assert!(
        harness
            .service
            .resolve_session(&second.token)
            .expect("resolve")
            .is_none()
    );
    assert!(matches!(
        harness.service.login("admin", ADMIN_PASSWORD, "1.1.1.1"),
        Err(AuthError::InvalidCredentials)
    ));
    assert!(
        harness
            .service
            .login("admin", "newpassword1", "1.1.1.1")
            .is_ok()
    );

    let key = harness.service.create_api_key("automation").expect("key");
    let api_context = harness
        .service
        .resolve_api_key(&key.key)
        .expect("resolve")
        .expect("api context");
    assert!(matches!(
        harness
            .service
            .change_password(&api_context, "newpassword1", "anotherpass1"),
        Err(AuthError::Forbidden(_))
    ));

    let admin_context = session_context(&harness, &setup_grant.token);
    let update = guest_update(true, true, "guest", Some(GUEST_PASSWORD));
    harness
        .service
        .update_auth_settings(Some(&admin_context), &update, None)
        .expect("enable guest");
    let guest_grant = harness
        .service
        .login("guest", GUEST_PASSWORD, "1.1.1.1")
        .expect("guest login");
    assert_eq!(guest_grant.user.role, Role::Guest);
    assert!(guest_grant.user.capabilities.view_cameras);
    assert!(guest_grant.user.capabilities.view_system);
    assert!(!guest_grant.user.capabilities.control_cameras);
    assert!(!guest_grant.user.capabilities.manage_users);
    let guest_context = session_context(&harness, &guest_grant.token);
    assert_eq!(guest_context.user.role, Role::Guest);
    assert!(matches!(
        harness
            .service
            .change_password(&guest_context, "wrong-guest", "guestpass2"),
        Err(AuthError::InvalidCurrentPassword)
    ));
    harness
        .service
        .change_password(&guest_context, GUEST_PASSWORD, "guestpass2")
        .expect("guest password change");
    assert!(
        harness
            .service
            .resolve_session(&guest_grant.token)
            .expect("resolve")
            .is_some()
    );
    assert!(matches!(
        harness.service.login("guest", GUEST_PASSWORD, "1.1.1.1"),
        Err(AuthError::InvalidCredentials)
    ));
    assert!(
        harness
            .service
            .login("guest", "guestpass2", "1.1.1.1")
            .is_ok()
    );
}

#[test]
fn auth_settings_guest_updates_and_me_shapes() {
    let harness = harness();
    let grant = setup_admin(&harness);
    let context = session_context(&harness, &grant.token);
    let defaults = harness.service.get_auth_settings().expect("defaults");
    assert!(defaults.auth_enabled);
    assert!(!defaults.guest_enabled);
    assert_eq!(defaults.guest_username, "guest");
    assert!(!defaults.guest_password_set);

    let anonymous = harness.service.me(None, true, false);
    assert!(!anonymous.authenticated);
    assert!(anonymous.auth_enabled);
    assert!(!anonymous.setup_required);
    assert!(anonymous.user.is_none());
    assert!(anonymous.csrf_token.is_none());
    let authed = harness.service.me(Some(&context), true, false);
    assert!(authed.authenticated);
    assert_eq!(
        authed.csrf_token.as_deref(),
        Some(grant.csrf_token.as_str())
    );
    assert_eq!(authed.user.expect("user").username, "admin");
    let setup_state = harness.service.me(None, true, true);
    assert!(setup_state.setup_required);
    let disabled = harness.service.me(None, false, true);
    assert!(disabled.authenticated);
    assert!(!disabled.auth_enabled);
    assert!(!disabled.setup_required);
    assert!(disabled.csrf_token.is_none());
    let anon_user = disabled.user.expect("anonymous user");
    assert_eq!(anon_user.username, "anonymous");
    assert_eq!(anon_user.role, Role::Admin);
    assert!(anon_user.capabilities.backup_restore);
    assert!(anon_user.capabilities.view_logs);

    let enable_guest = guest_update(true, true, "guest", Some(GUEST_PASSWORD));
    assert!(matches!(
        harness
            .service
            .update_auth_settings(None, &enable_guest, None),
        Err(AuthError::Forbidden(_))
    ));
    let key = harness.service.create_api_key("ct-test").expect("key");
    let api_context = harness
        .service
        .resolve_api_key(&key.key)
        .expect("resolve")
        .expect("context");
    assert!(matches!(
        harness
            .service
            .update_auth_settings(Some(&api_context), &enable_guest, None),
        Err(AuthError::Forbidden(_))
    ));
    assert!(matches!(
        harness.service.update_auth_settings(
            Some(&context),
            &guest_update(true, true, "bad name", None),
            None
        ),
        Err(AuthError::Core(_))
    ));
    assert!(matches!(
        harness.service.update_auth_settings(
            Some(&context),
            &guest_update(true, true, "guest", Some("short")),
            None
        ),
        Err(AuthError::Core(_))
    ));
    assert!(matches!(
        harness.service.update_auth_settings(
            Some(&context),
            &guest_update(true, true, "admin", None),
            None
        ),
        Err(AuthError::Core(_))
    ));

    let updated = harness
        .service
        .update_auth_settings(Some(&context), &enable_guest, None)
        .expect("enable guest");
    assert!(updated.auth_enabled);
    assert!(updated.guest_enabled);
    assert_eq!(updated.guest_username, "guest");
    assert!(updated.guest_password_set);

    let guest_grant = harness
        .service
        .login("guest", GUEST_PASSWORD, "1.2.3.4")
        .expect("guest login");
    let guest_context = session_context(&harness, &guest_grant.token);
    let preserve = guest_update(true, true, "guest", None);
    let preserved = harness
        .service
        .update_auth_settings(Some(&context), &preserve, None)
        .expect("preserve guest password");
    assert!(preserved.guest_password_set);
    assert!(
        harness
            .service
            .resolve_session(&guest_grant.token)
            .expect("resolve")
            .is_some()
    );
    assert!(matches!(
        harness
            .service
            .update_auth_settings(Some(&guest_context), &preserve, None),
        Err(AuthError::Forbidden(_))
    ));
    let empty_password = guest_update(true, true, "guest", Some(""));
    let preserved_empty = harness
        .service
        .update_auth_settings(Some(&context), &empty_password, None)
        .expect("empty password preserves");
    assert!(preserved_empty.guest_password_set);

    let rotate = guest_update(true, true, "guest", Some("guestpass2"));
    harness
        .service
        .update_auth_settings(Some(&context), &rotate, None)
        .expect("rotate guest password");
    assert!(
        harness
            .service
            .resolve_session(&guest_grant.token)
            .expect("resolve")
            .is_none()
    );
    assert!(matches!(
        harness.service.login("guest", GUEST_PASSWORD, "1.2.3.4"),
        Err(AuthError::InvalidCredentials)
    ));
    let guest_grant = harness
        .service
        .login("guest", "guestpass2", "1.2.3.4")
        .expect("new guest password");
    assert!(
        harness
            .service
            .resolve_session(&guest_grant.token)
            .expect("resolve")
            .is_some()
    );

    let rename = guest_update(true, true, "watcher", None);
    harness
        .service
        .update_auth_settings(Some(&context), &rename, None)
        .expect("rename guest");
    assert!(
        harness
            .service
            .resolve_session(&guest_grant.token)
            .expect("resolve")
            .is_none()
    );
    assert!(matches!(
        harness.service.login("guest", "guestpass2", "1.2.3.4"),
        Err(AuthError::InvalidCredentials)
    ));
    let watcher_grant = harness
        .service
        .login("watcher", "guestpass2", "1.2.3.4")
        .expect("renamed guest login");
    let disable_guest = guest_update(true, false, "watcher", None);
    harness
        .service
        .update_auth_settings(Some(&context), &disable_guest, None)
        .expect("disable guest");
    assert!(
        harness
            .service
            .resolve_session(&watcher_grant.token)
            .expect("resolve")
            .is_none()
    );
    assert!(matches!(
        harness.service.login("watcher", "guestpass2", "1.2.3.4"),
        Err(AuthError::InvalidCredentials)
    ));
}

#[test]
fn auth_toggle_requires_admin_session_password_when_disabling() {
    let harness = harness();
    let grant = setup_admin(&harness);
    let context = session_context(&harness, &grant.token);
    let key = harness.service.create_api_key("toggle-key").expect("key");
    let api_context = harness
        .service
        .resolve_api_key(&key.key)
        .expect("resolve")
        .expect("context");

    let disable = guest_update(false, true, "guest", Some(GUEST_PASSWORD));
    assert!(matches!(
        harness
            .service
            .update_auth_settings(Some(&context), &disable, None),
        Err(AuthError::CurrentPasswordRequired)
    ));
    assert!(matches!(
        harness
            .service
            .update_auth_settings(Some(&context), &disable, Some("wrong-password")),
        Err(AuthError::InvalidCurrentPassword)
    ));
    assert!(matches!(
        harness
            .service
            .update_auth_settings(Some(&api_context), &disable, Some(ADMIN_PASSWORD)),
        Err(AuthError::Forbidden(_))
    ));

    let disabled = harness
        .service
        .update_auth_settings(Some(&context), &disable, Some(ADMIN_PASSWORD))
        .expect("disable auth");
    assert!(!disabled.auth_enabled);
    assert!(disabled.guest_enabled);
    assert!(disabled.guest_password_set);
    assert!(!harness.service.is_auth_enabled().expect("is enabled"));
    let status = harness.service.setup_status().expect("status");
    assert!(!status.setup_required);
    assert!(!status.auth_enabled);
    assert!(matches!(
        harness.service.login("admin", ADMIN_PASSWORD, "1.2.3.4"),
        Err(AuthError::AuthDisabled)
    ));
    assert!(matches!(
        harness
            .service
            .change_password(&context, ADMIN_PASSWORD, "newpassword1"),
        Err(AuthError::AuthDisabled)
    ));
    let disabled_me = harness.service.me(Some(&context), false, false);
    assert_eq!(disabled_me.user.expect("anon").username, "anonymous");

    // While disabled the API treats callers as anonymous admin, so enabling
    // auth works without a session or password confirmation.
    let enable = guest_update(true, false, "guest", None);
    let enabled = harness
        .service
        .update_auth_settings(None, &enable, None)
        .expect("enable auth anonymously while disabled");
    assert!(enabled.auth_enabled);
    assert!(!enabled.guest_enabled);
    assert!(enabled.guest_password_set);
    assert!(harness.service.is_auth_enabled().expect("is enabled"));
    assert!(
        harness
            .service
            .login("admin", ADMIN_PASSWORD, "1.2.3.4")
            .is_ok()
    );
}

#[test]
fn last_admin_guard_reset_recovery_and_fresh_setup() {
    let harness = harness();
    let old_token = read_token(&harness.token_path);
    let grant = setup_admin(&harness);
    let key = harness.service.create_api_key("automation").expect("key");
    let context = session_context(&harness, &grant.token);

    assert!(matches!(
        harness.service.remove_user("admin"),
        Err(AuthError::LastAdmin)
    ));
    assert_eq!(harness.store.count_admins().expect("admins"), 1);
    assert!(!harness.service.remove_user("missing").expect("missing"));

    let second_admin = UserRecord {
        username: "second".to_owned(),
        role: Role::Admin,
        password_hash: harness
            .store
            .get_user("admin")
            .expect("get")
            .expect("admin")
            .password_hash,
        created_at: "2026-12-30T12:00:00Z".to_owned(),
        updated_at: "2026-12-30T12:00:00Z".to_owned(),
    };
    harness
        .store
        .upsert_user(&second_admin)
        .expect("second admin");
    assert!(harness.service.remove_user("admin").expect("remove"));
    assert_eq!(harness.store.count_admins().expect("admins"), 1);
    assert!(matches!(
        harness.service.remove_user("second"),
        Err(AuthError::LastAdmin)
    ));
    assert!(
        harness
            .service
            .resolve_session(&grant.token)
            .expect("resolve")
            .is_none()
    );
    let _ = context;

    let path = harness.service.reset_setup_token().expect("reset");
    assert_eq!(path, harness.token_path);
    let metadata = fs::metadata(&harness.token_path).expect("token file exists");
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    let new_token = read_token(&harness.token_path);
    assert_ne!(new_token, old_token);
    assert!(!new_token.is_empty());
    assert_eq!(harness.store.count_admins().expect("admins"), 0);
    assert!(harness.store.list_api_keys().expect("keys").is_empty());
    assert!(
        harness
            .service
            .resolve_api_key(&key.key)
            .expect("resolve")
            .is_none()
    );
    let status = harness.service.setup_status().expect("status");
    assert!(status.setup_required);
    assert!(status.auth_enabled);

    let setup_grant = harness
        .service
        .complete_setup(&new_token, "newadmin", "newpass123")
        .expect("setup after reset");
    assert_eq!(setup_grant.user.username, "newadmin");
    assert!(
        harness
            .service
            .login("newadmin", "newpass123", "1.2.3.4")
            .is_ok()
    );

    // Free function variant for CLI usage.
    let second_path = harness._dir.path().join("cli-setup-token");
    let path = reset_setup_token(&harness.store, &second_path).expect("cli reset");
    assert_eq!(path, second_path);
    assert_eq!(
        fs::metadata(&second_path)
            .expect("token file")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let token = read_token(&second_path);
    let restart_service = AuthService::with_clock(
        Arc::clone(&harness.store),
        second_path.clone(),
        harness.clock.clone(),
    )
    .expect("restart service with cli token path");
    let grant = restart_service
        .complete_setup(&token, "cliuser", "cliuserpass1")
        .expect("setup with cli token");
    assert_eq!(grant.user.username, "cliuser");
    assert_eq!(harness.store.count_admins().expect("admins"), 1);
}

#[allow(
    dead_code,
    reason = "compile-time Send/Sync assertion for service handles"
)]
fn _assert_error_is_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<AuthService>();
    assert_send_sync::<AuthError>();
    let _ = SystemTime::UNIX_EPOCH;
}
