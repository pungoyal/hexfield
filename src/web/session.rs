//! Web game sessions (`Table`, `WebGame`, `Replay`), views, long-poll notifications, and background reviews.

pub const MODES: [&str; 3] = ["solo", "hotseat", "online"];
pub const COUNTER_TRIES: usize = 2;
pub const OFFER_SECONDS: f64 = 30.0;
pub const HEX_R: f64 = 60.0;
