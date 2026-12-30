//! Web server, live/replay game sessions, passkey verification, and SQLite accounts.

#[cfg(not(target_arch = "wasm32"))]
pub mod accounts;
pub mod local;
#[cfg(not(target_arch = "wasm32"))]
pub mod passkey;
#[cfg(not(target_arch = "wasm32"))]
pub mod server;
pub mod session;
