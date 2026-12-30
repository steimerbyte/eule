//! API key creation, listing, revocation and resolution.

use hub_core::{ApiKeyCreated, ApiKeySummary, Capabilities, Role, UserSummary};
use hub_store::ApiKeyRecord;

use crate::crypto::{random_token_hex, sha256_hex};
use crate::error::AuthError;
use crate::model::{API_KEY_USERNAME, AuthContext, AuthMethod};
use crate::service::AuthService;
use crate::validation::validate_api_key_name;

const API_KEY_PREFIX: &str = "ch_";

impl AuthService {
    /// Creates an API key; the plaintext `key` is returned exactly once.
    pub fn create_api_key(&self, name: &str) -> Result<ApiKeyCreated, AuthError> {
        validate_api_key_name(name)?;
        let id = random_token_hex()?;
        let key = format!("{API_KEY_PREFIX}{}", random_token_hex()?);
        let created_at = self.now_rfc3339();
        let record = ApiKeyRecord {
            id: id.clone(),
            label: name.to_owned(),
            key_hash: sha256_hex(&key),
            created_at: created_at.clone(),
            last_used_at: None,
        };
        self.store.create_api_key(&record)?;
        Ok(ApiKeyCreated {
            id,
            name: name.to_owned(),
            key,
            created_at,
        })
    }

    /// Lists redacted API key summaries.
    pub fn list_api_keys(&self) -> Result<Vec<ApiKeySummary>, AuthError> {
        let records = self.store.list_api_keys()?;
        Ok(records
            .into_iter()
            .map(|record| ApiKeySummary {
                id: record.id,
                name: record.label,
                created_at: record.created_at,
                last_used_at: record.last_used_at,
            })
            .collect())
    }

    /// Deletes an API key; returns `true` when it existed.
    pub fn delete_api_key(&self, id: &str) -> Result<bool, AuthError> {
        Ok(self.store.delete_api_key(id)?)
    }

    /// Resolves a plaintext API key, updating `last_used_at` on success.
    pub fn resolve_api_key(&self, key: &str) -> Result<Option<AuthContext>, AuthError> {
        if !key.starts_with(API_KEY_PREFIX) {
            return Ok(None);
        }
        let Some(record) = self.store.get_api_key_by_hash(&sha256_hex(key))? else {
            return Ok(None);
        };
        let last_used_at = self.now_rfc3339();
        let _ = self.store.touch_api_key(&record.id, &last_used_at)?;
        Ok(Some(AuthContext {
            user: UserSummary {
                username: API_KEY_USERNAME.to_owned(),
                role: Role::Admin,
                capabilities: Capabilities::for_role(Role::Admin),
            },
            method: AuthMethod::ApiKey,
            csrf_token: None,
            session_token_hash: None,
        }))
    }
}
