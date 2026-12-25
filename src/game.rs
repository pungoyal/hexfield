//! Rules engine: game state, legal actions, state transitions, awards, and belief tracking.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Game phase names (wire-compatible with Python / browser JSON).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Phase {
    #[serde(rename = "setup_village")]
    SetupSettle,
    #[serde(rename = "setup_trail")]
    SetupTrail,
    #[serde(rename = "pre_roll")]
    PreRoll,
    #[serde(rename = "main")]
    Main,
    #[serde(rename = "discard")]
    Discard,
    #[serde(rename = "move_bandit")]
    Bandit,
    #[serde(rename = "free_trails")]
    FreeTrails,
    #[serde(rename = "special_build")]
    Special,
    #[serde(rename = "game_over")]
    Over,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiceMode {
    Random,
    Balanced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    Random,
    Beginner,
}

/// Engine error returned when an action violates the rules or is malformed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IllegalAction(pub String);

impl fmt::Display for IllegalAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for IllegalAction {}

/// Recorded chance streams (`dice`, `steal`, `deck`) for format 3 saves and replays.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Luck {
    #[serde(default)]
    pub dice: Vec<u64>,
    #[serde(default)]
    pub steal: Vec<u64>,
    #[serde(default)]
    pub deck: Vec<u64>,
}
