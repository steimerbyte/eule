//! Auth service core: construction, setup status and `/me` shaping.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use hub_core::{Capabilities, MeResponse, Role, SetupStatus, UserSummary};
use hub_store::{Store, format_rfc3339_utc};

use crate::clock::{Clock, SystemClock};
use crate::error::AuthError;
use crate::model::{ANONYMOUS_USERNAME, AuthContext};
use crate::rate_limit::AttemptLimiter;
use crate::token_file;

/// Authentication, session and API-key service.
pub struct AuthService {
    pub(crate) store: Arc<Store>,
    pub(crate) setup_token_path: PathBuf,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) login_limiter: AttemptLimiter,
    pub(crate) setup_limiter: AttemptLimiter,
}

impl AuthService {
    /// Creates a service with the system clock and ensures the setup token file.
    pub fn new(store: Arc<Store>, setup_token_path: impl Into<PathBuf>) -> Result<Self, AuthError> {
        Self::with_clock(store, setup_token_path, Arc::new(SystemClock))
    }

    /// Creates a service with an injected clock (tests use [`crate::ManualClock`]).
    pub fn with_clock(
        store: Arc<Store>,
        setup_token_path: impl Into<PathBuf>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, AuthError> {
        let service = Self {
            store,
            setup_token_path: setup_token_path.into(),
            clock,
            login_limiter: AttemptLimiter::new(),
            setup_limiter: AttemptLimiter::new(),
        };
        service.sync_setup_token_file()?;
        Ok(service)
    }

    /// Shared store handle.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Returns the setup-token file path (callers may log this path only).
    pub fn setup_token_path(&self) -> &Path {
        &self.setup_token_path
    }

    /// Current clock time.
    pub(crate) fn now(&self) -> SystemTime {
        self.clock.now()
    }

    /// Current time as canonical RFC 3339 UTC.
    pub(crate) fn now_rfc3339(&self) -> String {
        format_rfc3339_utc(self.clock.now())
    }

    /// `GET /setup/status` payload.
    pub fn setup_status(&self) -> Result<SetupStatus, AuthError> {
        Ok(SetupStatus {
            setup_required: self.store.count_admins()? == 0,
            auth_enabled: self.is_auth_enabled()?,
        })
    }

    /// Whether authentication is currently enabled.
    pub fn is_auth_enabled(&self) -> Result<bool, AuthError> {
        Ok(self.load_auth_settings()?.auth_enabled)
    }

    /// Shapes `GET /me` for the given resolved context and server state.
    ///
    /// While auth is disabled, all callers are treated as the built-in
    /// anonymous admin with `setup_required=false` and no CSRF token.
    pub fn me(
        &self,
        auth_context: Option<&AuthContext>,
        auth_enabled: bool,
        setup_required: bool,
    ) -> MeResponse {
        if !auth_enabled {
            return MeResponse {
                authenticated: true,
                auth_enabled: false,
                setup_required: false,
                user: Some(UserSummary {
                    username: ANONYMOUS_USERNAME.to_owned(),
                    role: Role::Admin,
                    capabilities: Capabilities::for_role(Role::Admin),
                }),
                csrf_token: None,
            };
        }
        match auth_context {
            Some(context) => MeResponse {
                authenticated: true,
                auth_enabled: true,
                setup_required,
                user: Some(context.user.clone()),
                csrf_token: if context.is_api_key() {
                    None
                } else {
                    context.csrf_token.clone()
                },
            },
            None => MeResponse {
                authenticated: false,
                auth_enabled: true,
                setup_required,
                user: None,
                csrf_token: None,
            },
        }
    }

    /// Deletes all expired sessions and returns the number removed.
    pub fn purge_expired_sessions(&self) -> Result<u64, AuthError> {
        let now = self.now_rfc3339();
        Ok(self.store.delete_expired_sessions(&now)?)
    }

    fn sync_setup_token_file(&self) -> Result<(), AuthError> {
        if self.store.count_admins()? == 0 {
            token_file::ensure_setup_token(&self.setup_token_path)?;
        } else {
            token_file::remove_setup_token(&self.setup_token_path)?;
        }
        Ok(())
    }
}
