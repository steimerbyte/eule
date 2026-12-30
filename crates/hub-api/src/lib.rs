//! axum HTTP API, auth middleware and static web UI serving for camera-hub.
//!
//! [`build_router`] returns the complete axum application wired to an
//! initialized [`AppState`]. The binary (`camera-hub serve`) builds state,
//! binds a listener and serves this router with graceful shutdown.

#![forbid(unsafe_code)]
#![recursion_limit = "512"]

mod actions;
mod adapters;
mod auth_mw;
mod backup;
mod error;
mod extract;
mod openapi;
mod reply;
mod routes;
mod state;
mod trusted_proxy;

pub use routes::build_router;
pub use state::{AppState, AppStateInner, HubConfig, SharedMedia, StartupError};
pub use trusted_proxy::{TrustedProxy, parse_trusted_proxies};
