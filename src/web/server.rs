//! Axum HTTP server for the Hexfield browser UI, REST/long-poll API, passkeys, and static assets.

use axum::{Router, routing::get};
use subtle::ConstantTimeEq;

pub const DEFAULT_PORT: u16 = 8765;
pub const MIN_HOST_KEY: usize = 16;

/// Constant-time equality comparison for host key digests.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

/// Build the base Axum router (scaffold placeholder).
pub fn router() -> Router {
    Router::new().route("/healthz", get(|| async { "ok" }))
}

pub async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let _app = router();
    Ok(())
}
