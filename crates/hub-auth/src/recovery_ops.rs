//! Local recovery: rotate setup token and reset onboarding credentials.

use std::path::{Path, PathBuf};

use hub_store::Store;

use crate::crypto::random_token_hex;
use crate::error::AuthError;
use crate::service::AuthService;
use crate::settings_ops::AUTH_SETTINGS_KEY;
use crate::token_file::write_setup_token;

/// Rotates the 0600 setup-token file and clears onboarding credentials.
///
/// Removes all users, sessions, API keys and auth settings so `/setup` can
/// create a new admin. Intended only for the local CLI `reset-setup-token`
/// command; never expose this over HTTP.
pub fn reset_setup_token(store: &Store, setup_token_path: &Path) -> Result<PathBuf, AuthError> {
    let token = random_token_hex()?;
    write_setup_token(setup_token_path, &token)?;
    let _ = store.remove_all_users()?;
    let _ = store.delete_all_sessions()?;
    let _ = store.delete_all_api_keys()?;
    let _ = store.delete_setting(AUTH_SETTINGS_KEY)?;
    Ok(setup_token_path.to_path_buf())
}

impl AuthService {
    /// Service-level variant of [`reset_setup_token`] that also clears rate
    /// limiter state. Returns the setup-token file path (never the token).
    pub fn reset_setup_token(&self) -> Result<PathBuf, AuthError> {
        let path = reset_setup_token(&self.store, &self.setup_token_path)?;
        self.login_limiter.reset();
        self.setup_limiter.reset();
        Ok(path)
    }
}
