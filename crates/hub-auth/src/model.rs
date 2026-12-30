//! Public auth context and session grant models.

use hub_core::{Capabilities, MeResponse, UserSummary};

/// HTTP cookie name for session auth (the API crate sets cookie attributes).
pub const SESSION_COOKIE_NAME: &str = "hub_session";
/// Built-in username reported for auth-off anonymous admin requests.
pub const ANONYMOUS_USERNAME: &str = "anonymous";
/// Built-in username reported for API-key authenticated requests.
pub const API_KEY_USERNAME: &str = "api-key";

/// How a request authenticated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod {
    /// Session cookie token.
    Session,
    /// `ch_` API key.
    ApiKey,
}

/// Resolved authentication context for a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthContext {
    /// Public user summary (username, role, capabilities).
    pub user: UserSummary,
    /// Authentication method.
    pub method: AuthMethod,
    /// CSRF token for cookie sessions; `None` for API keys.
    pub csrf_token: Option<String>,
    /// SHA-256 hash of the current session token (session auth only).
    pub session_token_hash: Option<String>,
}

impl AuthContext {
    /// Returns `true` for API-key authentication.
    pub fn is_api_key(&self) -> bool {
        self.method == AuthMethod::ApiKey
    }

    /// Returns `true` for cookie-session authentication.
    pub fn is_session(&self) -> bool {
        self.method == AuthMethod::Session
    }

    /// Returns `true` when the role is admin.
    pub fn is_admin(&self) -> bool {
        self.user.role.is_admin()
    }

    /// Returns the effective capability flags.
    pub fn capabilities(&self) -> &Capabilities {
        &self.user.capabilities
    }
}

/// Result of `complete_setup` or `login`: session tokens plus the user.
///
/// The plaintext `token` is the cookie value and is never stored in the DB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionGrant {
    /// Opaque session token for the `hub_session` cookie.
    pub token: String,
    /// Per-session CSRF token (sent as `X-CSRF-Token`).
    pub csrf_token: String,
    /// RFC 3339 UTC expiry timestamp.
    pub expires_at: String,
    /// Authenticated user summary.
    pub user: UserSummary,
}

impl SessionGrant {
    /// Builds the [`AuthContext`] equivalent to this grant.
    pub fn context(&self) -> AuthContext {
        AuthContext {
            user: self.user.clone(),
            method: AuthMethod::Session,
            csrf_token: Some(self.csrf_token.clone()),
            session_token_hash: Some(crate::crypto::sha256_hex(&self.token)),
        }
    }

    /// Builds the `MeResponse` for the login/setup response body.
    pub fn me_response(&self, setup_required: bool) -> MeResponse {
        MeResponse {
            authenticated: true,
            auth_enabled: true,
            setup_required,
            user: Some(self.user.clone()),
            csrf_token: Some(self.csrf_token.clone()),
        }
    }
}
