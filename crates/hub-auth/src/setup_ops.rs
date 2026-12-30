//! First-run setup and local setup-token reset.

use hub_core::Role;
use hub_store::UserRecord;
use hub_store::format_rfc3339_utc;

use crate::crypto::{constant_time_eq, hash_password};
use crate::error::AuthError;
use crate::model::SessionGrant;
use crate::service::AuthService;
use crate::token_file::{read_setup_token, remove_setup_token};
use crate::validation::{validate_password, validate_username};

const SETUP_LIMITER_KEY: &str = "setup";

impl AuthService {
    /// Completes first-run setup: validates token/credentials, creates the
    /// first admin, deletes the token file and opens a session.
    pub fn complete_setup(
        &self,
        token: &str,
        username: &str,
        password: &str,
    ) -> Result<SessionGrant, AuthError> {
        if self.store.count_admins()? > 0 {
            return Err(AuthError::SetupAlreadyCompleted);
        }
        let now = self.now();
        if let Err(retry_after_seconds) = self.setup_limiter.check(SETUP_LIMITER_KEY, now) {
            return Err(AuthError::RateLimited {
                retry_after_seconds,
            });
        }
        let Some(expected_token) = read_setup_token(&self.setup_token_path)? else {
            return Err(AuthError::SetupTokenUnavailable);
        };
        if !constant_time_eq(token, &expected_token) {
            self.setup_limiter.record_failure(SETUP_LIMITER_KEY, now);
            return Err(AuthError::InvalidSetupToken);
        }
        validate_username("username", username)?;
        validate_password("password", password)?;
        let now_text = format_rfc3339_utc(now);
        let user = UserRecord {
            username: username.to_owned(),
            role: Role::Admin,
            password_hash: hash_password(password)?,
            created_at: now_text.clone(),
            updated_at: now_text,
        };
        if !self.store.insert_first_admin(&user)? {
            return Err(AuthError::SetupAlreadyCompleted);
        }
        remove_setup_token(&self.setup_token_path)?;
        self.setup_limiter.clear(SETUP_LIMITER_KEY);
        self.create_session_grant(username, Role::Admin, now)
    }
}
