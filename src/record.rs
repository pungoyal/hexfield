//! Game records: format 2 (seed-driven dice) and format 3 (`Luck`-driven chance) JSON replay.

use serde_json::Value;

pub const FORMAT_VERSION: u32 = 3;
pub const READABLE_VERSIONS: [u32; 2] = [2, 3];

/// Raw JSON record representation helper (scaffold placeholder).
pub fn parse_raw_record(text: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str(text)
}
