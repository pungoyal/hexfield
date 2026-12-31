//! Static rules data: resources, costs, tile/number/dock bags, and the fixed beginner map.

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

pub const TIMBER: usize = 0;
pub const CLAY: usize = 1;
pub const WOOL: usize = 2;
pub const GRAIN: usize = 3;
pub const STONE: usize = 4;
pub const BADLANDS: usize = 5;

pub const NUM_RESOURCES: usize = 5;
pub const RES_NAMES: [&str; 5] = ["timber", "clay", "wool", "grain", "stone"];

pub const COST_TRAIL: [i32; 5] = [1, 1, 0, 0, 0];
pub const COST_VILLAGE: [i32; 5] = [1, 1, 1, 1, 0];
pub const COST_TOWN: [i32; 5] = [0, 0, 0, 2, 3];
pub const COST_VENTURE: [i32; 5] = [0, 0, 1, 1, 1];

pub const RANGER: usize = 0;
pub const LANDMARK: usize = 1;
pub const PATHFINDER: usize = 2;
pub const HOARD: usize = 3;
pub const WINDFALL: usize = 4;
pub const UNKNOWN_VENTURE: usize = 5;

pub const VENTURE_NAMES: [&str; 6] = [
    "ranger",
    "landmark",
    "pathfinder",
    "hoard",
    "windfall",
    "unknown",
];
pub const VENTURE_DECK_COUNTS: [usize; 5] = [14, 5, 2, 2, 2];
pub const LARGE_VENTURE_DECK_COUNTS: [usize; 5] = [20, 5, 3, 3, 3];

pub const MAX_VILLAGES: usize = 5;
pub const MAX_TOWNS: usize = 4;
pub const MAX_TRAILS: usize = 15;
pub const BANK_START: i32 = 19;
pub const LARGE_BANK_START: i32 = 24;
pub const WIN_FAME: i32 = 10;
pub const MIN_WIN_FAME: i32 = 6;
pub const MAX_WIN_FAME: i32 = 15;
pub const FRIENDLY_BANDIT_MAX_FAME: i32 = 2;
pub const DEFAULT_DISCARD_LIMIT: i32 = 7;
pub const MAX_DISCARD_LIMIT: i32 = 20;
pub const LARGE_FROM: usize = 5;

/// Standard 19-hex tile bag (exact order matters for MT19937 shuffles).
pub const TILE_BAG: [usize; 19] = [
    TIMBER, TIMBER, TIMBER, TIMBER, WOOL, WOOL, WOOL, WOOL, GRAIN, GRAIN, GRAIN, GRAIN, CLAY, CLAY,
    CLAY, STONE, STONE, STONE, BADLANDS,
];

/// Standard 18-number bag (exact order matters for MT19937 shuffles).
pub const NUMBER_BAG: [u8; 18] = [2, 3, 3, 4, 4, 5, 5, 6, 6, 8, 8, 9, 9, 10, 10, 11, 11, 12];

/// Standard 9-dock bag (exact order matters for MT19937 shuffles).
pub const DOCK_BAG: [DockKind; 9] = [
    DockKind::Any,
    DockKind::Any,
    DockKind::Any,
    DockKind::Any,
    DockKind::Resource(TIMBER),
    DockKind::Resource(CLAY),
    DockKind::Resource(WOOL),
    DockKind::Resource(GRAIN),
    DockKind::Resource(STONE),
];

/// 5-6 player 30-hex tile bag (exact order matters for MT19937 shuffles).
pub const LARGE_TILE_BAG: [usize; 30] = [
    TIMBER, TIMBER, TIMBER, TIMBER, TIMBER, TIMBER, WOOL, WOOL, WOOL, WOOL, WOOL, WOOL, GRAIN,
    GRAIN, GRAIN, GRAIN, GRAIN, GRAIN, CLAY, CLAY, CLAY, CLAY, CLAY, STONE, STONE, STONE, STONE,
    STONE, BADLANDS, BADLANDS,
];

/// 5-6 player 28-number bag (exact order matters for MT19937 shuffles).
pub const LARGE_NUMBER_BAG: [u8; 28] = [
    2, 2, 12, 12, 3, 3, 3, 4, 4, 4, 5, 5, 5, 6, 6, 6, 8, 8, 8, 9, 9, 9, 10, 10, 10, 11, 11, 11,
];

/// 5-6 player 11-dock bag (exact order matters for MT19937 shuffles).
pub const LARGE_DOCK_BAG: [DockKind; 11] = [
    DockKind::Any,
    DockKind::Any,
    DockKind::Any,
    DockKind::Any,
    DockKind::Any,
    DockKind::Resource(TIMBER),
    DockKind::Resource(CLAY),
    DockKind::Resource(WOOL),
    DockKind::Resource(GRAIN),
    DockKind::Resource(STONE),
    DockKind::Resource(WOOL),
];

/// The fixed beginner board, row by row (3-4-5-4-3), as `(terrain, number)`.
#[rustfmt::skip]
pub const BEGINNER_TILES: [(usize, u8); 19] = [
    (STONE, 10), (WOOL, 2), (TIMBER, 9),
    (GRAIN, 12), (CLAY, 6), (WOOL, 4), (CLAY, 10),
    (GRAIN, 9), (TIMBER, 11), (BADLANDS, 0), (TIMBER, 3), (STONE, 8),
    (TIMBER, 8), (STONE, 3), (GRAIN, 4), (WOOL, 5),
    (CLAY, 5), (GRAIN, 6), (WOOL, 11),
];

/// Fixed beginner docks clockwise from the north-west corner.
pub const BEGINNER_DOCKS: [DockKind; 9] = [
    DockKind::Any,
    DockKind::Resource(GRAIN),
    DockKind::Resource(STONE),
    DockKind::Any,
    DockKind::Resource(WOOL),
    DockKind::Any,
    DockKind::Any,
    DockKind::Resource(CLAY),
    DockKind::Resource(TIMBER),
];

pub const fn pips(number: u8) -> u8 {
    match number {
        2 | 12 => 1,
        3 | 11 => 2,
        4 | 10 => 3,
        5 | 9 => 4,
        6 | 8 => 5,
        _ => 0,
    }
}

/// Dock type: either 3:1 ("any") or 2:1 for a specific resource (0..5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DockKind {
    Any,
    Resource(usize),
}

impl Serialize for DockKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            DockKind::Any => serializer.serialize_str("any"),
            DockKind::Resource(r) => serializer.serialize_u64(r as u64),
        }
    }
}

impl<'de> Deserialize<'de> for DockKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct DockVisitor;
        impl<'de> de::Visitor<'de> for DockVisitor {
            type Value = DockKind;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("\"any\" or resource index 0..5")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<DockKind, E> {
                if v == "any" {
                    Ok(DockKind::Any)
                } else {
                    Err(E::custom(format!("unknown dock kind: {v}")))
                }
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<DockKind, E> {
                if v < NUM_RESOURCES as u64 {
                    Ok(DockKind::Resource(v as usize))
                } else {
                    Err(E::custom(format!("resource index out of range: {v}")))
                }
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<DockKind, E> {
                if (0..NUM_RESOURCES as i64).contains(&v) {
                    Ok(DockKind::Resource(v as usize))
                } else {
                    Err(E::custom(format!("resource index out of range: {v}")))
                }
            }
        }
        deserializer.deserialize_any(DockVisitor)
    }
}

pub fn parse_res(tok: &str) -> Option<usize> {
    let clean = tok
        .trim_matches(|c: char| c == ',' || c == '.')
        .to_ascii_lowercase();
    match clean.as_str() {
        "t" | "ti" | "timber" => Some(TIMBER),
        "c" | "cl" | "clay" => Some(CLAY),
        "w" | "wo" | "wool" => Some(WOOL),
        "g" | "gr" | "grain" => Some(GRAIN),
        "s" | "st" | "stone" => Some(STONE),
        other if other.len() >= 3 => {
            for (r, name) in RES_NAMES.iter().enumerate() {
                if name.starts_with(other) {
                    return Some(r);
                }
            }
            None
        }
        _ => None,
    }
}
