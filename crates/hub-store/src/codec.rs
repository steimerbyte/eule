//! Typed JSON column encoding helpers.

use serde::{Serialize, de::DeserializeOwned};

use crate::StoreError;

pub(crate) fn encode_json<T: Serialize>(
    context: impl Into<String>,
    value: &T,
) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|source| StoreError::InvalidJson {
        context: context.into(),
        source,
    })
}

pub(crate) fn decode_json<T: DeserializeOwned>(
    context: impl Into<String>,
    json: &str,
) -> Result<T, StoreError> {
    serde_json::from_str(json).map_err(|source| StoreError::InvalidJson {
        context: context.into(),
        source,
    })
}
