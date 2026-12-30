//! Auth settings (master switch, guest account) and user removal guard.

use hub_core::{AuthSettings, AuthSettingsUpdate, CoreError, Role};
use serde::{Deserialize, Serialize};

use crate::crypto::{hash_password, verify_password};
use crate::error::AuthError;
use crate::model::AuthContext;
use crate::service::AuthService;

pub(crate) const AUTH_SETTINGS_KEY: &str = "auth_settings";

/// Persisted auth settings including the guest password hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredAuthSettings {
    #[serde(default = "default_auth_enabled")]
    pub(crate) auth_enabled: bool,
    #[serde(default)]
    pub(crate) guest_enabled: bool,
    #[serde(default = "default_guest_username")]
    pub(crate) guest_username: String,
    #[serde(default)]
    pub(crate) guest_password_hash: Option<String>,
}

impl Default for StoredAuthSettings {
    fn default() -> Self {
        Self {
            auth_enabled: true,
            guest_enabled: false,
            guest_username: default_guest_username(),
            guest_password_hash: None,
        }
    }
}

impl StoredAuthSettings {
    pub(crate) fn public(&self) -> AuthSettings {
        AuthSettings {
            auth_enabled: self.auth_enabled,
            guest_enabled: self.guest_enabled,
            guest_username: self.guest_username.clone(),
            guest_password_set: self
                .guest_password_hash
                .as_deref()
                .is_some_and(|hash| !hash.is_empty()),
        }
    }
}

fn default_auth_enabled() -> bool {
    true
}

fn default_guest_username() -> String {
    "guest".to_owned()
}

impl AuthService {
    pub(crate) fn load_auth_settings(&self) -> Result<StoredAuthSettings, AuthError> {
        Ok(self
            .store
            .get_setting_json::<StoredAuthSettings>(AUTH_SETTINGS_KEY)?
            .unwrap_or_default())
    }

    pub(crate) fn save_auth_settings(
        &self,
        settings: &StoredAuthSettings,
    ) -> Result<(), AuthError> {
        Ok(self.store.set_setting_json(AUTH_SETTINGS_KEY, settings)?)
    }

    /// Returns public auth settings (never includes password hashes).
    pub fn get_auth_settings(&self) -> Result<AuthSettings, AuthError> {
        Ok(self.load_auth_settings()?.public())
    }

    /// Updates auth settings after enforcing actor and password confirmation.
    ///
    /// While auth is enabled, disabling it requires an admin *session* and
    /// `current_admin_password` matching that admin. While auth is disabled
    /// the API treats callers as anonymous admin, so enabling or changing
    /// guest settings is allowed without an actor (API_CONTRACT.md 2.1).
    pub fn update_auth_settings(
        &self,
        actor: Option<&AuthContext>,
        update: &AuthSettingsUpdate,
        current_admin_password: Option<&str>,
    ) -> Result<AuthSettings, AuthError> {
        let current = self.load_auth_settings()?;
        update.validate()?;
        self.authorize_settings_change(&current, actor, update, current_admin_password)?;
        if self.store.get_user(&update.guest_username)?.is_some() {
            return Err(CoreError::validation(
                "guest_username",
                "must not match an admin username",
            )
            .into());
        }
        let new_guest_password = update
            .guest_password
            .as_deref()
            .filter(|password| !password.is_empty());
        let guest_password_hash = match new_guest_password {
            Some(password) => Some(hash_password(password)?),
            None => current.guest_password_hash.clone(),
        };
        let next = StoredAuthSettings {
            auth_enabled: update.auth_enabled,
            guest_enabled: update.guest_enabled,
            guest_username: update.guest_username.clone(),
            guest_password_hash,
        };
        let guest_sessions_invalid = new_guest_password.is_some()
            || !next.guest_enabled
            || current.guest_username != next.guest_username;
        self.save_auth_settings(&next)?;
        if guest_sessions_invalid && !current.guest_username.is_empty() {
            let _ = self
                .store
                .delete_sessions_for_user(&current.guest_username)?;
        }
        Ok(next.public())
    }

    /// Removes a user account; refuses to remove the last admin.
    pub fn remove_user(&self, username: &str) -> Result<bool, AuthError> {
        let Some(user) = self.store.get_user(username)? else {
            return Ok(false);
        };
        if user.role.is_admin() && self.store.count_admins()? <= 1 {
            return Err(AuthError::LastAdmin);
        }
        Ok(self.store.remove_user(username)?)
    }

    fn authorize_settings_change(
        &self,
        current: &StoredAuthSettings,
        actor: Option<&AuthContext>,
        update: &AuthSettingsUpdate,
        current_admin_password: Option<&str>,
    ) -> Result<(), AuthError> {
        if !current.auth_enabled {
            return Ok(());
        }
        let Some(actor) = actor else {
            return Err(AuthError::Forbidden("admin session required"));
        };
        if actor.is_api_key() {
            return Err(AuthError::Forbidden(
                "api key not allowed for this endpoint",
            ));
        }
        if actor.user.role != Role::Admin {
            return Err(AuthError::Forbidden("admin role required"));
        }
        if update.auth_enabled {
            return Ok(());
        }
        let Some(password) = current_admin_password.filter(|value| !value.is_empty()) else {
            return Err(AuthError::CurrentPasswordRequired);
        };
        let Some(user) = self.store.get_user(&actor.user.username)? else {
            return Err(AuthError::Forbidden("admin account not found"));
        };
        if !user.role.is_admin() {
            return Err(AuthError::Forbidden("admin role required"));
        }
        if !verify_password(password, &user.password_hash) {
            return Err(AuthError::InvalidCurrentPassword);
        }
        Ok(())
    }
}
