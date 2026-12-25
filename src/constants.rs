//! Static rules data: resources, costs, tile/number/dock bags, and the fixed beginner map.

pub const TIMBER: usize = 0;
pub const CLAY: usize = 1;
pub const WOOL: usize = 2;
pub const GRAIN: usize = 3;
pub const STONE: usize = 4;
pub const BADLANDS: usize = 5;

pub const NUM_RESOURCES: usize = 5;
pub const RESOURCES: [usize; 5] = [TIMBER, CLAY, WOOL, GRAIN, STONE];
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
pub const LARGE_FROM: usize = 5;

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
