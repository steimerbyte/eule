//! Authentication and authorization DTOs.

use serde::{Deserialize, Serialize};

use crate::{CoreError, validate};

/// User role. Admins can mutate configuration; guests are read-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Full administrative access.
    Admin,
    /// Read-only access to non-admin-only cameras and system read endpoints.
    Guest,
}

impl Role {
    /// Returns the wire name of the role.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Guest => "guest",
        }
    }

    /// Returns `true` for [`Role::Admin`].
    pub fn is_admin(self) -> bool {
        self == Self::Admin
    }
}

/// Capability flags exposed to the SPA for UI gating.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Capabilities {
    /// Read camera configs, state, snapshots, streams and media.
    pub view_cameras: bool,
    /// Trigger snapshots, actions, pause/resume.
    pub control_cameras: bool,
    /// Create, update, delete and test cameras.
    pub manage_cameras: bool,
    /// Read and update hub settings.
    pub manage_settings: bool,
    /// Manage users and auth settings.
    pub manage_users: bool,
    /// List, create and revoke API keys.
    pub manage_api_keys: bool,
    /// Create and restore backups.
    pub backup_restore: bool,
    /// List and tail logs.
    pub view_logs: bool,
    /// Read system info and stats.
    pub view_system: bool,
}

impl Capabilities {
    /// Capabilities granted to `role`.
    pub fn for_role(role: Role) -> Self {
        match role {
            Role::Admin => Self {
                view_cameras: true,
                control_cameras: true,
                manage_cameras: true,
                manage_settings: true,
                manage_users: true,
                manage_api_keys: true,
                backup_restore: true,
                view_logs: true,
                view_system: true,
            },
            Role::Guest => Self {
                view_cameras: true,
                view_system: true,
                ..Self::default()
            },
        }
    }
}

/// Public user description embedded in `/me` and user listings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSummary {
    /// Login name.
    pub username: String,
    /// Assigned role.
    pub role: Role,
    /// Effective capabilities.
    pub capabilities: Capabilities,
}

/// Response of `GET /api/v1/me` (also returned by login/setup).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeResponse {
    /// Whether the caller is authenticated (or auth is explicitly disabled).
    pub authenticated: bool,
    /// Whether authentication is enabled.
    pub auth_enabled: bool,
    /// Whether first-run setup is still required.
    pub setup_required: bool,
    /// Authenticated user, or `null` for anonymous callers.
    pub user: Option<UserSummary>,
    /// CSRF token required for cookie-authenticated mutations, or `null`.
    pub csrf_token: Option<String>,
}

/// Response of `GET /api/v1/setup/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupStatus {
    /// Whether no admin account exists yet and setup is required.
    pub setup_required: bool,
    /// Whether authentication is currently enabled.
    pub auth_enabled: bool,
}

/// Public metadata for an API key (never includes the secret value).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeySummary {
    /// Opaque key identifier.
    pub id: String,
    /// Human-readable label.
    pub name: String,
    /// RFC 3339 UTC creation timestamp.
    pub created_at: String,
    /// RFC 3339 UTC last-use timestamp, or `null`.
    pub last_used_at: Option<String>,
}

/// Response of `POST /api/v1/apikeys`; `key` is shown exactly once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeyCreated {
    /// Opaque key identifier.
    pub id: String,
    /// Human-readable label.
    pub name: String,
    /// Plaintext key value (`ch_` prefix), returned only on creation.
    pub key: String,
    /// RFC 3339 UTC creation timestamp.
    pub created_at: String,
}

/// Response of `GET /api/v1/auth/settings` (secrets are never returned).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthSettings {
    /// Authentication master switch.
    pub auth_enabled: bool,
    /// Whether the guest account may log in.
    pub guest_enabled: bool,
    /// Login name of the guest account.
    pub guest_username: String,
    /// Whether a guest password is currently stored.
    pub guest_password_set: bool,
}

/// Request body of `PUT /api/v1/auth/settings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthSettingsUpdate {
    /// Authentication master switch; `false` is an explicit opt-in.
    pub auth_enabled: bool,
    /// Whether the guest account may log in.
    pub guest_enabled: bool,
    /// Login name of the guest account.
    pub guest_username: String,
    /// New guest password; omitted or empty keeps the stored password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_password: Option<String>,
}

impl AuthSettingsUpdate {
    /// Validates auth settings update fields.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate_username("guest_username", &self.guest_username)?;
        if let Some(password) = &self.guest_password
            && !password.is_empty()
        {
            validate::validate_text("guest_password", password, 8, 128)?;
        }
        Ok(())
    }
}

/// Validates a login user name (`[A-Za-z0-9._-]`, 1..=64 chars).
pub(crate) fn validate_username(field: &str, value: &str) -> Result<(), CoreError> {
    validate::validate_text(field, value, 1, 64)?;
    if !value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(CoreError::validation(
            field,
            "may only contain letters, digits, '.', '_' and '-'",
        ));
    }
    Ok(())
}
