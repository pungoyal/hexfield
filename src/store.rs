//! Saved games and coach statistics on disk (`$HEXFIELD_HOME/games`).

use chrono::Local;

pub const KEEP: usize = 200;

/// Format a new game id matching Python's `YYYYMMDD-HHMMSS-<6 hex>`.
pub fn new_id() -> String {
    let mut bytes = [0u8; 3];
    let _ = crate::rng::fill_secure_random(&mut bytes);
    format!(
        "{}-{:02x}{:02x}{:02x}",
        Local::now().format("%Y%m%d-%H%M%S"),
        bytes[0],
        bytes[1],
        bytes[2]
    )
}
