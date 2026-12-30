//! Login, logout, session resolution and password changes.

use std::time::{Duration, SystemTime};

use hub_core::{Capabilities, Role, UserSummary};
use hub_store::{SessionRecord, UserRecord, format_rfc3339_utc};

use crate::crypto::{
    hash_password, random_token_hex, sha256_hex, verify_dummy_password, verify_password,
};
use crate::error::AuthError;
use crate::model::{AuthContext, AuthMethod, SessionGrant};
use crate::service::AuthService;
use crate::settings_ops::StoredAuthSettings;
use crate::validation::{validate_password, validate_username};

const SESSION_TTL_SECONDS: u64 = 7 * 24 * 60 * 60;
const LOGIN_KEY_MAX_CHARS: usize = 64;

impl AuthService {
    /// Verifies credentials and creates a session (cookie token + CSRF token).
    pub fn login(
        &self,
        username: &str,
        password: &str,
        client_ip: &str,
    ) -> Result<SessionGrant, AuthError> {
        if self.store.count_admins()? == 0 {
            return Err(AuthError::SetupRequired);
        }
        let settings = self.load_auth_settings()?;
        if !settings.auth_enabled {
            return Err(AuthError::AuthDisabled);
        }
        let now = self.now();
        let limiter_key = login_limiter_key(username, client_ip);
        if let Err(retry_after_seconds) = self.login_limiter.check(&limiter_key, now) {
            return Err(AuthError::RateLimited {
                retry_after_seconds,
            });
        }
        if validate_username("username", username).is_err() {
            verify_dummy_password(password);
            self.login_limiter.record_failure(&limiter_key, now);
            return Err(AuthError::InvalidCredentials);
        }
        let account = self.find_login_account(username, &settings)?;
        let Some((role, password_hash)) = account else {
            verify_dummy_password(password);
            self.login_limiter.record_failure(&limiter_key, now);
            return Err(AuthError::InvalidCredentials);
        };
        if !verify_password(password, &password_hash) {
            self.login_limiter.record_failure(&limiter_key, now);
            return Err(AuthError::InvalidCredentials);
        }
        self.login_limiter.clear(&limiter_key);
        let now_text = format_rfc3339_utc(now);
        let _ = self.store.delete_expired_sessions(&now_text)?;
        self.create_session_grant(username, role, now)
    }

    /// Deletes the session for `token`; returns `true` when it existed.
    pub fn logout(&self, token: &str) -> Result<bool, AuthError> {
        Ok(self.store.delete_session(&sha256_hex(token))?)
    }

    /// Resolves a session token to an [`AuthContext`] with sliding expiry.
    pub fn resolve_session(&self, token: &str) -> Result<Option<AuthContext>, AuthError> {
        if token.is_empty() {
            return Ok(None);
        }
        let token_hash = sha256_hex(token);
        let Some(session) = self.store.get_session(&token_hash)? else {
            return Ok(None);
        };
        let now = self.now();
        let now_text = format_rfc3339_utc(now);
        if session.expires_at <= now_text {
            let _ = self.store.delete_session(&token_hash)?;
            return Ok(None);
        }
        let settings = self.load_auth_settings()?;
        if !self.session_account_valid(&session, &settings)? {
            let _ = self.store.delete_session(&token_hash)?;
            return Ok(None);
        }
        let renewed = format_rfc3339_utc(session_expiry(now));
        if renewed != session.expires_at {
            let _ = self.store.touch_session(&token_hash, &renewed)?;
        }
        Ok(Some(AuthContext {
            user: UserSummary {
                username: session.username,
                role: session.role,
                capabilities: Capabilities::for_role(session.role),
            },
            method: AuthMethod::Session,
            csrf_token: Some(session.csrf_token),
            session_token_hash: Some(token_hash),
        }))
    }

    /// Changes the caller's own password and invalidates other sessions.
    pub fn change_password(
        &self,
        actor: &AuthContext,
        current_password: &str,
        new_password: &str,
    ) -> Result<(), AuthError> {
        if actor.is_api_key() {
            return Err(AuthError::Forbidden(
                "api key not allowed for this endpoint",
            ));
        }
        if !self.is_auth_enabled()? {
            return Err(AuthError::AuthDisabled);
        }
        validate_password("new_password", new_password)?;
        match actor.user.role {
            Role::Admin => self.change_admin_password(actor, current_password, new_password),
            Role::Guest => self.change_guest_password(actor, current_password, new_password),
        }
    }

    pub(crate) fn create_session_grant(
        &self,
        username: &str,
        role: Role,
        now: SystemTime,
    ) -> Result<SessionGrant, AuthError> {
        let token = random_token_hex()?;
        let csrf_token = random_token_hex()?;
        let session = SessionRecord {
            token_hash: sha256_hex(&token),
            username: username.to_owned(),
            role,
            csrf_token: csrf_token.clone(),
            created_at: format_rfc3339_utc(now),
            expires_at: format_rfc3339_utc(session_expiry(now)),
        };
        self.store.create_session(&session)?;
        Ok(SessionGrant {
            token,
            csrf_token,
            expires_at: session.expires_at,
            user: UserSummary {
                username: username.to_owned(),
                role,
                capabilities: Capabilities::for_role(role),
            },
        })
    }

    fn find_login_account(
        &self,
        username: &str,
        settings: &StoredAuthSettings,
    ) -> Result<Option<(Role, String)>, AuthError> {
        if let Some(user) = self.store.get_user(username)? {
            return Ok(Some((user.role, user.password_hash)));
        }
        if settings.guest_enabled
            && settings.guest_username == username
            && let Some(hash) = settings
                .guest_password_hash
                .as_deref()
                .filter(|hash| !hash.is_empty())
        {
            return Ok(Some((Role::Guest, hash.to_owned())));
        }
        Ok(None)
    }

    fn session_account_valid(
        &self,
        session: &SessionRecord,
        settings: &StoredAuthSettings,
    ) -> Result<bool, AuthError> {
        if session.role.is_admin() {
            let user = self.store.get_user(&session.username)?;
            return Ok(user.is_some_and(|user| user.role.is_admin()));
        }
        let guest_ok = settings.guest_enabled
            && settings.guest_username == session.username
            && settings
                .guest_password_hash
                .as_deref()
                .is_some_and(|hash| !hash.is_empty());
        Ok(guest_ok)
    }

    fn change_admin_password(
        &self,
        actor: &AuthContext,
        current_password: &str,
        new_password: &str,
    ) -> Result<(), AuthError> {
        let Some(user) = self.store.get_user(&actor.user.username)? else {
            return Err(AuthError::Forbidden("admin account not found"));
        };
        if !user.role.is_admin() {
            return Err(AuthError::Forbidden("admin role required"));
        }
        if !verify_password(current_password, &user.password_hash) {
            return Err(AuthError::InvalidCurrentPassword);
        }
        let password_hash = hash_password(new_password)?;
        let updated = UserRecord {
            password_hash,
            updated_at: self.now_rfc3339(),
            ..user
        };
        self.store.upsert_user(&updated)?;
        self.invalidate_other_sessions(&actor.user.username, actor.session_token_hash.as_deref())
    }

    fn change_guest_password(
        &self,
        actor: &AuthContext,
        current_password: &str,
        new_password: &str,
    ) -> Result<(), AuthError> {
        let mut settings = self.load_auth_settings()?;
        if settings.guest_username != actor.user.username || !settings.guest_enabled {
            return Err(AuthError::Forbidden("guest account not available"));
        }
        let Some(existing_hash) = settings.guest_password_hash.as_deref() else {
            return Err(AuthError::InvalidCurrentPassword);
        };
        if !verify_password(current_password, existing_hash) {
            return Err(AuthError::InvalidCurrentPassword);
        }
        settings.guest_password_hash = Some(hash_password(new_password)?);
        self.save_auth_settings(&settings)?;
        self.invalidate_other_sessions(&actor.user.username, actor.session_token_hash.as_deref())
    }

    fn invalidate_other_sessions(
        &self,
        username: &str,
        keep_token_hash: Option<&str>,
    ) -> Result<(), AuthError> {
        match keep_token_hash {
            Some(keep) => {
                let _ = self.store.delete_sessions_for_user_except(username, keep)?;
            }
            None => {
                let _ = self.store.delete_sessions_for_user(username)?;
            }
        }
        Ok(())
    }
}

fn session_expiry(now: SystemTime) -> SystemTime {
    now.checked_add(Duration::from_secs(SESSION_TTL_SECONDS))
        .unwrap_or(now)
}

fn login_limiter_key(username: &str, client_ip: &str) -> String {
    let user: String = username.chars().take(LOGIN_KEY_MAX_CHARS).collect();
    let ip: String = client_ip.chars().take(LOGIN_KEY_MAX_CHARS).collect();
    format!("{user}|{ip}")
}
