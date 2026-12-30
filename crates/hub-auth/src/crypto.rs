//! Password hashing, token generation and constant-time comparison.

use std::sync::LazyLock;

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use rand::{RngCore, rngs::OsRng};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::error::AuthError;

const TOKEN_BYTES: usize = 32;

/// Generates a 256-bit random token encoded as lowercase hex.
pub(crate) fn random_token_hex() -> Result<String, AuthError> {
    let mut bytes = [0_u8; TOKEN_BYTES];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|_| AuthError::RandomUnavailable)?;
    Ok(hex::encode(bytes))
}

/// Returns the SHA-256 hex digest of `value`.
pub(crate) fn sha256_hex(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

/// Compares two strings in constant time by hashing both to equal length.
pub(crate) fn constant_time_eq(left: &str, right: &str) -> bool {
    let left_digest = Sha256::digest(left.as_bytes());
    let right_digest = Sha256::digest(right.as_bytes());
    bool::from(left_digest.as_slice().ct_eq(right_digest.as_slice()))
}

/// Hashes a password with Argon2id and a fresh random salt.
pub(crate) fn hash_password(password: &str) -> Result<String, AuthError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| AuthError::PasswordHash)
}

/// Verifies a password against an Argon2 PHC hash.
pub(crate) fn verify_password(password: &str, password_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(password_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

static DUMMY_HASH: LazyLock<String> =
    LazyLock::new(|| hash_password("camera-hub-dummy-password").unwrap_or_default());

/// Performs a dummy Argon2 verification so missing accounts cost similar time.
pub(crate) fn verify_dummy_password(password: &str) {
    if !DUMMY_HASH.is_empty() {
        let _ = verify_password(password, &DUMMY_HASH);
    }
}
