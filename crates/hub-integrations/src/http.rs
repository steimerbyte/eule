//! Shared reqwest client construction and error/response helpers.

use std::sync::Once;
use std::time::Duration;

use thiserror::Error;

static CRYPTO_PROVIDER: Once = Once::new();

/// Installs the rustls ring crypto provider once for reqwest/lettre.
#[allow(
    deprecated,
    reason = "ring is the compiled crypto backend for reqwest/lettre; post-quantum key exchange is not required for notification TLS"
)]
pub(crate) fn ensure_crypto_provider() {
    CRYPTO_PROVIDER.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Builds a reqwest client with rustls, bounded timeout and optional TLS
/// certificate verification bypass.
pub(crate) fn build_http_client(
    verify_tls: bool,
    timeout: Duration,
) -> Result<reqwest::Client, String> {
    ensure_crypto_provider();
    reqwest::Client::builder()
        .timeout(timeout)
        .tls_danger_accept_invalid_certs(!verify_tls)
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()
        .map_err(|error| {
            format!(
                "failed to build HTTP client: {}",
                describe_reqwest_error(&error)
            )
        })
}

/// Error detail for a request without leaking the request URL (which may
/// contain credentials or bot tokens).
pub(crate) fn describe_reqwest_error(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "request timed out"
    } else if error.is_connect() {
        "connection failed"
    } else if error.is_redirect() {
        "too many redirects"
    } else if error.is_body() {
        "request body failed"
    } else if error.is_decode() {
        "response decode failed"
    } else {
        "request failed"
    }
}

/// Reads at most `max_bytes` from a response body and drops the rest.
pub(crate) async fn read_capped_response(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Vec<u8> {
    let mut body = Vec::new();
    while body.len() < max_bytes {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let remaining = max_bytes - body.len();
                let take = chunk.len().min(remaining);
                body.extend_from_slice(&chunk[..take]);
                if take < chunk.len() {
                    break;
                }
            }
            Ok(None) | Err(_) => break,
        }
    }
    body
}

/// Delivery failure classification used by the retry loop.
#[derive(Debug, Clone, Error)]
#[error("{message}")]
pub(crate) struct DeliveryError {
    pub(crate) transient: bool,
    pub(crate) message: String,
}

impl DeliveryError {
    pub(crate) fn transient(message: impl Into<String>) -> Self {
        Self {
            transient: true,
            message: message.into(),
        }
    }

    pub(crate) fn permanent(message: impl Into<String>) -> Self {
        Self {
            transient: false,
            message: message.into(),
        }
    }
}

/// Retry policy passed to network senders.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RetryPolicy {
    pub(crate) attempts: u32,
    pub(crate) backoff: Duration,
}

const MAX_RETRY_BACKOFF: Duration = Duration::from_secs(2);

/// Runs `action` up to `policy.attempts` times with capped linear backoff
/// when the error is transient.
pub(crate) async fn with_retry<F, Fut, T>(
    policy: RetryPolicy,
    mut action: F,
) -> Result<T, DeliveryError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, DeliveryError>>,
{
    let attempts = policy.attempts.max(1);
    let mut attempt = 0_u32;
    loop {
        attempt = attempt.saturating_add(1);
        match action().await {
            Ok(value) => return Ok(value),
            Err(error) => {
                if !error.transient || attempt >= attempts {
                    return Err(error);
                }
                let delay = policy
                    .backoff
                    .saturating_mul(attempt)
                    .min(MAX_RETRY_BACKOFF);
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
            }
        }
    }
}
