//! Machine opponents and coach: position evaluator, beam search, win-now search, and trading AI.
//!
//! Direct port of `hexfield/ai.py`:
//! - `Evaluator`: fame-equivalent board evaluation (bandit-aware diminishing production,
//!   dock synergy, gap penalties, expansion room within 2 trails, hand quality & 7-risk,
//!   ventures, Great Trail / Great Patrol races, early/late resource shifts, leader & 8+
//!   fame opponent threat weights). Strictly evaluates on `GameState::sim_view(viewer)`.
//! - `AIPlayer`: opening snake-draft lookahead, beam search with bank-trade macros, exact
//!   bounded `find_win` search, bandit/discard/pre-roll ranger decisions, player trade
//!   proposals/evaluations/counter-offers, and coach analysis/review helpers.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::sync::Arc;

use serde_json::{Value, json};

use crate::board::Board;
use crate::constants::{
    BADLANDS, COST_TOWN, COST_TRAIL, COST_VENTURE, COST_VILLAGE, DockKind, HOARD, LANDMARK,
    MAX_TOWNS, MAX_TRAILS, MAX_VILLAGES, NUM_RESOURCES, PATHFINDER, RANGER, RES_NAMES,
    UNKNOWN_VENTURE, WINDFALL,
};
use crate::game::{Action, GameState, Phase, fmt_cards};
use crate::rng::{PyRandom, Seed};

pub const STYLE_NAMES: [&str; 5] = ["balanced", "builder", "citizen", "general", "trader"];
pub const LEVEL_NAMES: [&str; 3] = ["easy", "medium", "hard"];

const SETUP_W: [f64; 5] = [1.10, 1.10, 0.80, 1.00, 0.87];
const DIST_DISC: [f64; 3] = [0.55, 0.38, 0.22];
const TRAIL_SETTLE: [i32; 5] = [2, 2, 1, 1, 0];

/// All 38 evaluation weight names, in canonical order matching Python `PARAMS`.
pub const PARAM_NAMES: [&str; 38] = [
    "pip_value",
    "w_timber_early",
    "w_clay_early",
    "w_wool_early",
    "w_grain_early",
    "w_stone_early",
    "w_timber_late",
    "w_clay_late",
    "w_wool_late",
    "w_grain_late",
    "w_stone_late",
    "missing_res",
    "expansion",
    "dock_any",
    "hand_card",
    "hand_build",
    "util_village",
    "util_trail_settle",
    "util_town",
    "util_venture",
    "util_trail",
    "seven_risk",
    "venture_ranger",
    "venture_trail",
    "venture_hoard",
    "venture_windfall",
    "venture_hidden",
    "patrol_ranger",
    "patrol_reach",
    "patrol_near",
    "award_threat",
    "trail_race",
    "opp_base",
    "opp_lead",
    "opp_8",
    "opp_9",
    "trade_margin",
    "propose_gain",
];

/// Human-readable description for each play style (matches `STYLE_NOTES`).
pub fn style_note(style: &str) -> &'static str {
    match style {
        "balanced" => "plays the position",
        "builder" => "expands fast and races for the Great Trail",
        "citizen" => "wants grain and stone, and builds towns early",
        "general" => "buys ventures and goes for the Great Patrol",
        "trader" => "settles on docks and trades often",
        _ => "plays the position",
    }
}

/// Style multiplier factors applied to default `EvalParams` (matches `STYLES`).
pub fn style_factors(style: &str) -> Option<&'static [(&'static str, f64)]> {
    static BALANCED: &[(&str, f64)] = &[];
    static BUILDER: &[(&str, f64)] = &[
        ("w_timber_early", 1.12),
        ("w_clay_early", 1.12),
        ("w_timber_late", 1.2),
        ("w_clay_late", 1.2),
        ("expansion", 1.35),
        ("trail_race", 1.6),
        ("util_village", 1.15),
        ("util_trail", 1.6),
    ];
    static CITIZEN: &[(&str, f64)] = &[
        ("w_grain_early", 1.15),
        ("w_stone_early", 1.25),
        ("w_grain_late", 1.08),
        ("w_stone_late", 1.08),
        ("util_town", 1.25),
        ("expansion", 0.85),
    ];
    static GENERAL: &[(&str, f64)] = &[
        ("w_wool_early", 1.15),
        ("w_wool_late", 1.25),
        ("util_venture", 2.0),
        ("venture_ranger", 1.3),
        ("venture_hoard", 1.2),
        ("venture_windfall", 1.2),
        ("patrol_ranger", 1.6),
        ("patrol_reach", 1.5),
        ("patrol_near", 1.5),
    ];
    static TRADER: &[(&str, f64)] = &[
        ("dock_any", 2.2),
        ("hand_card", 1.25),
        ("trade_margin", 0.4),
        ("propose_gain", 0.5),
        ("missing_res", 0.8),
    ];

    match style {
        "balanced" => Some(BALANCED),
        "builder" => Some(BUILDER),
        "citizen" => Some(CITIZEN),
        "general" => Some(GENERAL),
        "trader" => Some(TRADER),
        _ => None,
    }
}

/// Evaluation weights in fame-equivalents (matches `PARAMS` in `hexfield/ai.py`).
#[derive(Debug, Clone, PartialEq)]
pub struct EvalParams {
    pub pip_value: f64,
    pub w_timber_early: f64,
    pub w_clay_early: f64,
    pub w_wool_early: f64,
    pub w_grain_early: f64,
    pub w_stone_early: f64,
    pub w_timber_late: f64,
    pub w_clay_late: f64,
    pub w_wool_late: f64,
    pub w_grain_late: f64,
    pub w_stone_late: f64,
    pub missing_res: f64,
    pub expansion: f64,
    pub dock_any: f64,
    pub hand_card: f64,
    pub hand_build: f64,
    pub util_village: f64,
    pub util_trail_settle: f64,
    pub util_town: f64,
    pub util_venture: f64,
    pub util_trail: f64,
    pub seven_risk: f64,
    pub venture_ranger: f64,
    pub venture_trail: f64,
    pub venture_hoard: f64,
    pub venture_windfall: f64,
    pub venture_hidden: f64,
    pub patrol_ranger: f64,
    pub patrol_reach: f64,
    pub patrol_near: f64,
    pub award_threat: f64,
    pub trail_race: f64,
    pub opp_base: f64,
    pub opp_lead: f64,
    pub opp_8: f64,
    pub opp_9: f64,
    pub trade_margin: f64,
    pub propose_gain: f64,
}

impl Default for EvalParams {
    fn default() -> Self {
        Self {
            pip_value: 0.105,
            w_timber_early: 1.15,
            w_clay_early: 1.15,
            w_wool_early: 0.80,
            w_grain_early: 1.00,
            w_stone_early: 0.80,
            w_timber_late: 0.70,
            w_clay_late: 0.70,
            w_wool_late: 0.70,
            w_grain_late: 1.15,
            w_stone_late: 1.25,
            missing_res: 3.2,
            expansion: 1.0,
            dock_any: 1.2,
            hand_card: 0.09,
            hand_build: 0.40,
            util_village: 1.5,
            util_trail_settle: 1.25,
            util_town: 1.45,
            util_venture: 0.5,
            util_trail: 0.3,
            seven_risk: 0.13,
            venture_ranger: 0.33,
            venture_trail: 0.42,
            venture_hoard: 0.45,
            venture_windfall: 0.55,
            venture_hidden: 0.30,
            patrol_ranger: 0.1,
            patrol_reach: 0.55,
            patrol_near: 0.2,
            award_threat: 0.3,
            trail_race: 0.75,
            opp_base: 0.28,
            opp_lead: 0.25,
            opp_8: 0.35,
            opp_9: 0.4,
            trade_margin: 0.05,
            propose_gain: 0.25,
        }
    }
}

impl EvalParams {
    pub fn get(&self, name: &str) -> Option<f64> {
        Some(match name {
            "pip_value" => self.pip_value,
            "w_timber_early" => self.w_timber_early,
            "w_clay_early" => self.w_clay_early,
            "w_wool_early" => self.w_wool_early,
            "w_grain_early" => self.w_grain_early,
            "w_stone_early" => self.w_stone_early,
            "w_timber_late" => self.w_timber_late,
            "w_clay_late" => self.w_clay_late,
            "w_wool_late" => self.w_wool_late,
            "w_grain_late" => self.w_grain_late,
            "w_stone_late" => self.w_stone_late,
            "missing_res" => self.missing_res,
            "expansion" => self.expansion,
            "dock_any" => self.dock_any,
            "hand_card" => self.hand_card,
            "hand_build" => self.hand_build,
            "util_village" => self.util_village,
            "util_trail_settle" => self.util_trail_settle,
            "util_town" => self.util_town,
            "util_venture" => self.util_venture,
            "util_trail" => self.util_trail,
            "seven_risk" => self.seven_risk,
            "venture_ranger" => self.venture_ranger,
            "venture_trail" => self.venture_trail,
            "venture_hoard" => self.venture_hoard,
            "venture_windfall" => self.venture_windfall,
            "venture_hidden" => self.venture_hidden,
            "patrol_ranger" => self.patrol_ranger,
            "patrol_reach" => self.patrol_reach,
            "patrol_near" => self.patrol_near,
            "award_threat" => self.award_threat,
            "trail_race" => self.trail_race,
            "opp_base" => self.opp_base,
            "opp_lead" => self.opp_lead,
            "opp_8" => self.opp_8,
            "opp_9" => self.opp_9,
            "trade_margin" => self.trade_margin,
            "propose_gain" => self.propose_gain,
            _ => return None,
        })
    }

    pub fn set(&mut self, name: &str, val: f64) -> Result<(), String> {
        match name {
            "pip_value" => self.pip_value = val,
            "w_timber_early" => self.w_timber_early = val,
            "w_clay_early" => self.w_clay_early = val,
            "w_wool_early" => self.w_wool_early = val,
            "w_grain_early" => self.w_grain_early = val,
            "w_stone_early" => self.w_stone_early = val,
            "w_timber_late" => self.w_timber_late = val,
            "w_clay_late" => self.w_clay_late = val,
            "w_wool_late" => self.w_wool_late = val,
            "w_grain_late" => self.w_grain_late = val,
            "w_stone_late" => self.w_stone_late = val,
            "missing_res" => self.missing_res = val,
            "expansion" => self.expansion = val,
            "dock_any" => self.dock_any = val,
            "hand_card" => self.hand_card = val,
            "hand_build" => self.hand_build = val,
            "util_village" => self.util_village = val,
            "util_trail_settle" => self.util_trail_settle = val,
            "util_town" => self.util_town = val,
            "util_venture" => self.util_venture = val,
            "util_trail" => self.util_trail = val,
            "seven_risk" => self.seven_risk = val,
            "venture_ranger" => self.venture_ranger = val,
            "venture_trail" => self.venture_trail = val,
            "venture_hoard" => self.venture_hoard = val,
            "venture_windfall" => self.venture_windfall = val,
            "venture_hidden" => self.venture_hidden = val,
            "patrol_ranger" => self.patrol_ranger = val,
            "patrol_reach" => self.patrol_reach = val,
            "patrol_near" => self.patrol_near = val,
            "award_threat" => self.award_threat = val,
            "trail_race" => self.trail_race = val,
            "opp_base" => self.opp_base = val,
            "opp_lead" => self.opp_lead = val,
            "opp_8" => self.opp_8 = val,
            "opp_9" => self.opp_9 = val,
            "trade_margin" => self.trade_margin = val,
            "propose_gain" => self.propose_gain = val,
            _ => return Err(format!("unknown evaluation parameter: {name}")),
        }
        Ok(())
    }

    /// Build parameters for a play style and optional overrides (matches `make_params`).
    pub fn make(style: &str, overrides: Option<&BTreeMap<String, f64>>) -> Result<Self, String> {
        let factors = style_factors(style).ok_or_else(|| format!("unknown play style: {style}"))?;
        let mut p = Self::default();
        for &(k, f) in factors {
            let cur = p.get(k).expect("built-in style factor key must exist");
            p.set(k, cur * f)?;
        }
        if let Some(ov) = overrides {
            let mut unknown: Vec<&String> =
                ov.keys().filter(|k| p.get(k.as_str()).is_none()).collect();
            if !unknown.is_empty() {
                unknown.sort();
                return Err(format!("unknown evaluation parameters: {unknown:?}"));
            }
            for (k, &v) in ov {
                p.set(k, v)?;
            }
        }
        Ok(p)
    }

    pub fn for_style(style: &str) -> Result<Self, String> {
        Self::make(style, None)
    }
}

/// Difficulty search parameters (matches `LEVELS`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelConfig {
    pub beam: usize,
    pub depth: usize,
    pub noise: f64,
    pub lookahead: bool,
}

pub fn level_config(level: &str) -> Option<LevelConfig> {
    match level {
        "easy" => Some(LevelConfig {
            beam: 1,
            depth: 1,
            noise: 0.9,
            lookahead: false,
        }),
        "medium" => Some(LevelConfig {
            beam: 2,
            depth: 2,
            noise: 0.35,
            lookahead: false,
        }),
        "hard" => Some(LevelConfig {
            beam: 5,
            depth: 4,
            noise: 0.0,
            lookahead: true,
        }),
        _ => None,
    }
}

/// Target build kind for a macro step (`bank` trades bundled with the build they fund).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuildKind {
    Town,
    Village,
    Venture,
    Trail,
}

impl BuildKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            BuildKind::Town => "town",
            BuildKind::Village => "village",
            BuildKind::Venture => "venture",
            BuildKind::Trail => "trail",
        }
    }

    pub const fn action_kind(&self) -> &'static str {
        match self {
            BuildKind::Town => "town",
            BuildKind::Village => "settle",
            BuildKind::Venture => "buy_venture",
            BuildKind::Trail => "trail",
        }
    }

    pub const fn cost(&self) -> [i32; 5] {
        match self {
            BuildKind::Town => COST_TOWN,
            BuildKind::Village => COST_VILLAGE,
            BuildKind::Venture => COST_VENTURE,
            BuildKind::Trail => COST_TRAIL,
        }
    }
}

/// One step in a planned sequence: either a concrete `Action` or a bank-trade + build macro.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PlanStep {
    Action(Action),
    Macro {
        trades: Vec<(usize, usize)>,
        target: BuildKind,
    },
}

impl PlanStep {
    /// The first concrete game action executed for this step.
    pub fn first_action(&self) -> Action {
        match self {
            PlanStep::Action(a) => a.clone(),
            PlanStep::Macro { trades, .. } => Action::Bank {
                give: trades[0].0,
                get: trades[0].1,
            },
        }
    }

    pub fn as_action(&self) -> Option<&Action> {
        match self {
            PlanStep::Action(a) => Some(a),
            PlanStep::Macro { .. } => None,
        }
    }

    /// Wire-compatible JSON representation (identical to Python action / macro tuples).
    pub fn to_json_value(&self) -> Value {
        match self {
            PlanStep::Action(a) => a.to_json_value(),
            PlanStep::Macro { trades, target } => {
                let tr: Vec<Value> = trades.iter().map(|&(g, w)| json!(["bank", g, w])).collect();
                json!(["macro", tr, target.as_str()])
            }
        }
    }
}

/// Result of `AIPlayer::decide`: either a game action or a player trade proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Action(Action),
    Propose { give: [i32; 5], get: [i32; 5] },
}

impl Decision {
    pub fn to_json_value(&self) -> Value {
        match self {
            Decision::Action(a) => a.to_json_value(),
            Decision::Propose { give, get } => json!(["propose", give, get]),
        }
    }
}

/// One ranked candidate option returned by `analyze`, `rank_*`, and `best_value`.
#[derive(Debug, Clone, PartialEq)]
pub struct RankedOption {
    pub score: f64,
    pub step: PlanStep,
    pub why: String,
}

/// A trade proposal evaluated by `propose_trades`.
#[derive(Debug, Clone, PartialEq)]
pub struct TradeOffer {
    pub gain: f64,
    pub give: [i32; 5],
    pub get: [i32; 5],
}

/// A counter-offer returned by `counter_offer` (from the proposer's side).
#[derive(Debug, Clone, PartialEq)]
pub struct CounterOffer {
    pub give: [i32; 5],
    pub get: [i32; 5],
    pub gain: f64,
}

/// Coach verdict band (matches `cli.py::VERDICTS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    pub name: &'static str,
    pub color: u8,
    pub symbol: &'static str,
}

pub const VERDICTS: [(f64, Verdict); 5] = [
    (
        0.05,
        Verdict {
            name: "best",
            color: 46,
            symbol: "✓",
        },
    ),
    (
        0.20,
        Verdict {
            name: "good",
            color: 114,
            symbol: "✓",
        },
    ),
    (
        0.50,
        Verdict {
            name: "inaccuracy",
            color: 220,
            symbol: "?!",
        },
    ),
    (
        1.00,
        Verdict {
            name: "mistake",
            color: 208,
            symbol: "?",
        },
    ),
    (
        9e9,
        Verdict {
            name: "blunder",
            color: 196,
            symbol: "??",
        },
    ),
];

pub fn verdict(delta: f64) -> Verdict {
    for &(limit, v) in &VERDICTS {
        if delta < limit {
            return v;
        }
    }
    VERDICTS[4].1
}

pub fn verdict_name(delta: f64) -> &'static str {
    verdict(delta).name
}

/// Per-player evaluation and production breakdown for coach `eval` views.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerEvalRow {
    pub player: usize,
    pub value: f64,
    pub pips: [f64; 5],
}

/// Post-move coach review summary.
#[derive(Debug, Clone, PartialEq)]
pub struct MoveReview {
    pub mine: f64,
    pub best: f64,
    pub delta: f64,
    pub verdict: Verdict,
    pub best_step: Option<PlanStep>,
    pub best_why: String,
}

// ------------------------------------------------------------------- helpers

#[inline]
fn f64_bits_norm(x: f64) -> u64 {
    if x == 0.0 {
        0.0_f64.to_bits()
    } else {
        x.to_bits()
    }
}

/// Return the FIRST item maximizing `key(item)` (matches Python `max(xs, key=...)`).
fn first_max_by<T, F>(items: impl IntoIterator<Item = T>, mut cmp: F) -> Option<T>
where
    F: FnMut(&T, &T) -> std::cmp::Ordering,
{
    let mut best: Option<T> = None;
    for item in items {
        match best {
            None => best = Some(item),
            Some(ref cur) => {
                if cmp(&item, cur) == std::cmp::Ordering::Greater {
                    best = Some(item);
                }
            }
        }
    }
    best
}

fn ensure_sim_hands(s: &mut GameState) -> &mut Vec<[f64; 5]> {
    if s.sim_hands.is_none() {
        let sh: Vec<[f64; 5]> = s.hands.iter().map(|h| h.map(|x| x as f64)).collect();
        s.sim_hands = Some(sh);
    }
    s.sim_hands.as_mut().unwrap()
}

fn add_cards_both(s: &mut GameState, q: usize, delta: [i32; 5]) {
    for (i, &d) in delta.iter().enumerate() {
        s.hands[q][i] += d;
    }
    if let Some(ref mut sh) = s.sim_hands {
        for (i, &d) in delta.iter().enumerate() {
            sh[q][i] += d as f64;
        }
    }
}

// ================================================================== Evaluator

/// Fame-equivalent board position evaluator.
#[derive(Debug, Clone)]
pub struct Evaluator {
    pub board: Arc<Board>,
    pub params: EvalParams,
    pub w_early: [f64; 5],
    pub w_late: [f64; 5],
    pub venture_value: [f64; 5],
}

impl Evaluator {
    pub fn new(board: Arc<Board>, params: EvalParams) -> Self {
        let w_early = [
            params.w_timber_early,
            params.w_clay_early,
            params.w_wool_early,
            params.w_grain_early,
            params.w_stone_early,
        ];
        let w_late = [
            params.w_timber_late,
            params.w_clay_late,
            params.w_wool_late,
            params.w_grain_late,
            params.w_stone_late,
        ];
        let mut venture_value = [0.0; 5];
        venture_value[RANGER] = params.venture_ranger;
        venture_value[PATHFINDER] = params.venture_trail;
        venture_value[HOARD] = params.venture_hoard;
        venture_value[WINDFALL] = params.venture_windfall;
        Self {
            board,
            params,
            w_early,
            w_late,
            venture_value,
        }
    }

    pub fn with_default_params(board: Arc<Board>) -> Self {
        Self::new(board, EvalParams::default())
    }

    /// Expected cards per 36 rolls per resource for player `q` (excluding the bandit hex).
    pub fn production(&self, s: &GameState, q: usize) -> [f64; 5] {
        let b = &self.board;
        let mut prod = [0.0; 5];
        for (lvl, verts) in [(1.0, &s.villages[q]), (2.0, &s.towns[q])] {
            for &v in verts {
                for &h in &b.vertex_hexes[v] {
                    if h == s.bandit {
                        continue;
                    }
                    let r = b.hex_resource[h];
                    if r != BADLANDS {
                        prod[r] += b.hex_pips[h] as f64 * lvl;
                    }
                }
            }
        }
        prod
    }

    /// Total pips of player `q` currently blocked by the bandit.
    pub fn blocked_pips(&self, s: &GameState, q: usize) -> i32 {
        let h = s.bandit;
        let b = &self.board;
        if b.hex_resource[h] == BADLANDS {
            return 0;
        }
        let mut tot = 0i32;
        for &v in &b.hex_vertices[h] {
            if s.v_owner[v] == Some(q) {
                tot += b.hex_pips[h] as i32 * s.v_level[v] as i32;
            }
        }
        tot
    }

    /// `dist[v]` = trails needed to reach `v` from `q`'s network (`0..=2`), else `9`.
    pub fn reach(&self, s: &GameState, q: usize) -> Vec<u8> {
        let b = &self.board;
        let mut dist = vec![9u8; b.vertex_count()];
        let mut dq = VecDeque::new();
        for &e in &s.trails[q] {
            let (va, vb) = b.edge_vertices[e];
            for v in [va, vb] {
                if dist[v] != 0 {
                    dist[v] = 0;
                    dq.push_back(v);
                }
            }
        }
        for &v in s.villages[q].iter().chain(s.towns[q].iter()) {
            if dist[v] != 0 {
                dist[v] = 0;
                dq.push_back(v);
            }
        }
        while let Some(v) = dq.pop_front() {
            let d = dist[v];
            if d >= 2 {
                continue;
            }
            if s.v_owner[v].is_some_and(|o| o != q) {
                continue;
            }
            for &e in &b.vertex_edges[v] {
                if s.e_owner[e].is_some() {
                    continue;
                }
                let (a, c) = b.edge_vertices[e];
                let w = if a == v { c } else { a };
                if dist[w] > d + 1 {
                    dist[w] = d + 1;
                    dq.push_back(w);
                }
            }
        }
        dist
    }

    pub fn vertex_quality(
        &self,
        s: &GameState,
        v: usize,
        prod: &[f64; 5],
        weights: &[f64; 5],
    ) -> f64 {
        let b = &self.board;
        let mut val = 0.0;
        for &h in &b.vertex_hexes[v] {
            if h == s.bandit {
                continue;
            }
            let r = b.hex_resource[h];
            if r == BADLANDS {
                continue;
            }
            let pip = b.hex_pips[h] as f64;
            val += weights[r] * b.scarcity[r] * pip;
            if prod[r] == 0.0 {
                val += 1.8;
            }
        }
        match b.vertex_dock[v] {
            Some(DockKind::Any) => val += self.params.dock_any,
            Some(DockKind::Resource(dr)) if prod[dr] >= 5.0 => val += 0.35 * prod[dr],
            _ => {}
        }
        val
    }

    /// Position value (in fame-equivalents) of every player as seen by `viewer`.
    pub fn values(&self, s: &GameState, viewer: usize) -> Vec<f64> {
        let n = s.n;
        let b = &self.board;
        let p = &self.params;
        let pip_value = p.pip_value;
        let counts = s.venture_counts;
        let total_counts: usize = counts.iter().sum();
        let left = total_counts - counts[LANDMARK];
        let unknown_venture = (counts[LANDMARK] as f64 * 1.0
            + counts[RANGER] as f64 * self.venture_value[RANGER]
            + counts[PATHFINDER] as f64 * self.venture_value[PATHFINDER]
            + counts[HOARD] as f64 * self.venture_value[HOARD]
            + counts[WINDFALL] as f64 * self.venture_value[WINDFALL])
            / total_counts as f64;
        let p_ranger = counts[RANGER] as f64 / (left + counts[LANDMARK]) as f64;

        if let Some(w) = s.winner {
            return (0..n).map(|q| if q == w { 1000.0 } else { 0.0 }).collect();
        }

        let own_landmarks = s.landmarks(viewer);
        let unknown: i32 = s.deck_size() as i32
            + (0..n)
                .filter(|&q| q != viewer)
                .map(|q| s.venture_count(q))
                .sum::<i32>();
        let p_fame = if unknown != 0 {
            ((counts[LANDMARK] as i32 - own_landmarks) as f64 / unknown as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let mut est_fame = Vec::with_capacity(n);
        for q in 0..n {
            if q == viewer {
                est_fame.push(s.fame(q) as f64);
            } else {
                est_fame.push(s.public_fame(q) as f64 + p_fame * s.venture_count(q) as f64);
            }
        }
        let top = est_fame.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let span = (s.win_fame - 2).max(4) as f64;
        let horizon = ((s.win_fame as f64 - top) / span).clamp(0.2, 1.0);

        let v_count = b.vertex_count();
        let free: Vec<bool> = (0..v_count).map(|v| s.vertex_free(v)).collect();
        let reaches: Vec<Vec<u8>> = (0..n).map(|q| self.reach(s, q)).collect();
        let p7 = (0.155 * (n - 1) as f64).clamp(0.0, 0.6);

        let mut out = Vec::with_capacity(n);
        for q in 0..n {
            let t = ((s.public_fame(q) - 2) as f64 / 6.0).clamp(0.0, 1.0);
            let mut w = [0.0; 5];
            for r in 0..NUM_RESOURCES {
                w[r] = self.w_early[r] * (1.0 - t) + self.w_late[r] * t;
            }
            let sett_left = MAX_VILLAGES - s.villages[q].len();
            let town_left = MAX_TOWNS - s.towns[q].len();
            let prod = self.production(s, q);
            let ratios = s.ratios(q);

            // --- expansion potential
            let dist = &reaches[q];
            let mut spots: Vec<(f64, u8)> = Vec::new();
            if sett_left > 0 {
                for v in 0..v_count {
                    if free[v] && dist[v] <= 2 {
                        let qv = self.vertex_quality(s, v, &prod, &w);
                        let mut disc = DIST_DISC[dist[v] as usize];
                        for (o, reach_o) in reaches.iter().enumerate() {
                            if o != q {
                                let od = reach_o[v];
                                if od < dist[v] {
                                    disc *= 0.45;
                                    break;
                                }
                                if od == dist[v] && od <= 1 {
                                    disc *= 0.75;
                                }
                            }
                        }
                        spots.push((qv * disc, dist[v]));
                    }
                }
                spots.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            }
            let top_k = spots.len().min(2).min(sett_left);
            let exp_sum: f64 = spots[..top_k].iter().map(|&(x, _)| x).sum();
            let exp_val = p.expansion * pip_value * horizon * exp_sum;
            let has_spot0 = spots.iter().take(3).any(|&(_, d)| d == 0);
            let has_spot = !spots.is_empty();
            if !has_spot {
                w[0] *= 0.55;
                w[1] *= 0.55;
            }

            // --- production with diminishing returns
            let mut pv = 0.0;
            let has_2to1 = ratios.contains(&2);
            for r in 0..NUM_RESOURCES {
                let mut x = prod[r];
                let cap = 7.0 + if r == 3 || r == 4 { 5.0 * t } else { 0.0 };
                if x > cap {
                    let k = if ratios[r] == 2 {
                        0.92
                    } else if ratios[r] == 3 {
                        0.72
                    } else {
                        0.58
                    };
                    x = cap + (x - cap) * k;
                }
                pv += w[r] * b.scarcity[r] * x;
                if prod[r] == 0.0 {
                    pv -= p.missing_res * w[r] * if has_2to1 { 0.5 } else { 1.0 };
                }
            }
            let mut prod_val = pip_value * horizon * pv;
            if town_left == 0 && sett_left == 0 {
                prod_val *= 0.6;
            }

            // --- hand: raw card value + bonus for being close to a build
            let h = s.hand_f64(q);
            let hs: f64 = h.iter().sum();
            let mut hv = 0.0;
            for r in 0..NUM_RESOURCES {
                hv += h[r] * (p.hand_card / ratios[r] as f64).max(0.03);
            }
            let mut targets: Vec<([i32; 5], f64)> = Vec::with_capacity(5);
            if sett_left > 0 && has_spot0 {
                targets.push((COST_VILLAGE, p.util_village));
            } else if sett_left > 0 && has_spot {
                targets.push((TRAIL_SETTLE, p.util_trail_settle));
            }
            if town_left > 0 && !s.villages[q].is_empty() {
                targets.push((COST_TOWN, p.util_town));
            }
            if s.deck_size() > 0 {
                targets.push((COST_VENTURE, p.util_venture));
            }
            if has_spot && !has_spot0 {
                targets.push((COST_TRAIL, p.util_trail));
            }
            let mut bonuses: Vec<f64> = Vec::with_capacity(targets.len());
            for (cost, util) in targets {
                let mut have = 0.0;
                let mut deficit = 0.0;
                let mut trade_units = 0.0;
                let mut cost_sum = 0i32;
                for r in 0..NUM_RESOURCES {
                    cost_sum += cost[r];
                    let c = cost[r] as f64;
                    if h[r] >= c {
                        have += c;
                        trade_units += ((h[r] - c) / ratios[r] as f64).floor();
                    } else {
                        have += h[r];
                        deficit += c - h[r];
                    }
                }
                have += deficit.min(trade_units);
                let frac = have / cost_sum as f64;
                bonuses.push(util * frac * frac * p.hand_build);
            }
            if !bonuses.is_empty() {
                bonuses.sort_by(|a, b| b.total_cmp(a));
                hv += bonuses[0]
                    + if bonuses.len() > 1 {
                        0.3 * bonuses[1]
                    } else {
                        0.0
                    };
            }
            if s.discard_limit > 0 && hs > s.discard_limit as f64 {
                hv -= p7 * (hs / 2.0).floor() * p.seven_risk;
            }
            if s.harbormaster_on && s.harbormaster != Some(q) {
                let dp = s.dock_points(q);
                let cur = s.harbormaster.map_or(2, |h| s.dock_points(h));
                if dp >= cur && dp >= 2 {
                    hv += 0.45 * horizon;
                }
            }

            // --- ventures
            let mut dv = 0.0;
            let rangers_in_hand: f64 = if q == viewer {
                for &card in &[RANGER, PATHFINDER, HOARD, WINDFALL] {
                    let c = s.ventures[q][card] + s.new_ventures[q][card];
                    if c != 0 {
                        let mut val = self.venture_value[card];
                        if card == PATHFINDER && !has_spot {
                            val *= 0.5;
                        }
                        if card == RANGER {
                            val += 0.012 * self.blocked_pips(s, q) as f64;
                        }
                        dv += c as f64 * val;
                    }
                }
                let unk = s.new_ventures[q][UNKNOWN_VENTURE] + s.ventures[q][UNKNOWN_VENTURE];
                dv += unk as f64 * unknown_venture;
                (s.ventures[q][RANGER] + s.new_ventures[q][RANGER]) as f64 + p_ranger * unk as f64
            } else {
                let hidden = s.venture_count(q) as f64;
                dv += hidden * p.venture_hidden;
                hidden * p_ranger
            };

            // --- great patrol race
            let mut av = 0.0;
            let best_other = (0..n)
                .filter(|&o| o != q)
                .map(|o| s.rangers[o])
                .max()
                .unwrap_or(0);
            if s.patrol != Some(q) {
                let k = s.rangers[q];
                let needk = 3.max(best_other + 1);
                av += p.patrol_ranger * k as f64;
                if k as f64 + rangers_in_hand >= needk as f64 {
                    av += p.patrol_reach;
                } else if k as f64 + rangers_in_hand + 1.0 >= needk as f64 {
                    av += p.patrol_near;
                }
            } else if best_other >= s.rangers[q] - 1 {
                av -= p.award_threat;
            }

            // --- great trail race
            let mut rv = 0.0;
            let l = s.trail_len[q];
            if s.longest != Some(q) {
                let holder_len = s.longest.map_or(4, |h_idx| s.trail_len[h_idx]);
                let target = 5.max(holder_len + 1);
                if l >= 3 {
                    let ratio = l.min(target) as f64 / target as f64;
                    rv += p.trail_race * ratio.powi(3);
                }
            } else if (0..n)
                .filter(|&o| o != q)
                .map(|o| s.trail_len[o])
                .max()
                .unwrap_or(0)
                >= l.saturating_sub(1)
            {
                rv -= p.award_threat;
            }

            out.push(est_fame[q] + prod_val + exp_val + hv + dv + av + rv);
        }
        out
    }

    /// Decision score for player `p`: own value minus weighted opponent values.
    pub fn score(&self, s: &GameState, p: usize) -> f64 {
        if let Some(w) = s.winner {
            return if w == p { 1000.0 } else { -1000.0 };
        }
        let vals = self.values(s, p);
        let opp: Vec<usize> = (0..s.n).filter(|&q| q != p).collect();
        let lead = first_max_by(opp.iter().copied(), |&a, &b| vals[a].total_cmp(&vals[b]))
            .expect("game has at least one opponent");
        let pr = &self.params;
        let mut sc = vals[p];
        let k = if opp.len() > 3 {
            3.0 / opp.len() as f64
        } else {
            1.0
        };
        for &q in &opp {
            let mut wgt = pr.opp_base * k;
            if q == lead {
                wgt += pr.opp_lead;
            }
            let pv = s.public_fame(q);
            if pv >= s.win_fame - 2 {
                wgt += pr.opp_8;
            }
            if pv >= s.win_fame - 1 {
                wgt += pr.opp_9;
            }
            sc -= wgt * vals[q];
        }
        sc
    }
}

// =================================================================== AIPlayer

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct StateSig {
    hand: [u64; 5],
    trails: Vec<usize>,
    villages: Vec<usize>,
    towns: Vec<usize>,
    ventures: [i32; 6],
    new_ventures: [i32; 6],
    bandit: usize,
    venture_played: bool,
    rangers: Vec<i32>,
}

/// Complete AI player and coach engine.
#[derive(Debug, Clone)]
pub struct AIPlayer {
    pub level: String,
    pub style: String,
    pub params: EvalParams,
    pub ev: Evaluator,
    pub board: Arc<Board>,
    pub cfg: LevelConfig,
    pub rng: PyRandom,
    proposed: Option<(usize, usize)>,
    no_win: Option<((usize, usize), HashSet<StateSig>)>,
    bandit_plan: Option<((usize, usize), Action, String)>,
}

/// Snapshot of an [`AIPlayer`]'s mutable RNG and per-turn proposal state for undo support.
pub type AgentSnapshot = (PyRandom, Option<(usize, usize)>);

impl AIPlayer {
    pub const SETTLE_SCALE: f64 = 0.1;
    pub const SETTLE_SCALE_1: f64 = 0.066;
    pub const TRAIL_SCALE: f64 = 0.03;
    pub const CARD_VALUE: f64 = 0.2;
    pub const SEVEN_RISK: f64 = 0.02;
    pub const WIN_BONUS: f64 = 3.0;
    pub const MAX_NEED: [i32; 5] = [1, 1, 1, 2, 3];
    pub const MAX_OFFER: i32 = 4;

    pub fn new(
        board: Arc<Board>,
        level: &str,
        seed: Option<&Seed>,
        style: &str,
        overrides: Option<&BTreeMap<String, f64>>,
    ) -> Result<Self, String> {
        let params = EvalParams::make(style, overrides)?;
        Self::with_params(board, level, seed, style, params)
    }

    pub fn with_params(
        board: Arc<Board>,
        level: &str,
        seed: Option<&Seed>,
        style: &str,
        params: EvalParams,
    ) -> Result<Self, String> {
        let cfg = level_config(level).ok_or_else(|| format!("unknown bot level: {level}"))?;
        let ev = Evaluator::new(Arc::clone(&board), params.clone());
        let rng = match seed {
            Some(s) => PyRandom::from_seed(s),
            None => PyRandom::from_os(),
        };
        Ok(Self {
            level: level.to_string(),
            style: style.to_string(),
            params,
            ev,
            board,
            cfg,
            rng,
            proposed: None,
            no_win: None,
            bandit_plan: None,
        })
    }

    /// Convenience constructor for a hard, balanced coach/bot.
    pub fn hard(board: Arc<Board>, seed: Option<&Seed>) -> Self {
        Self::new(board, "hard", seed, "balanced", None).expect("hard/balanced is always valid")
    }

    /// Snapshot mutable RNG and per-turn proposal state for undo support.
    pub fn save_state(&self) -> AgentSnapshot {
        (self.rng.clone(), self.proposed)
    }

    /// Restore mutable RNG and per-turn proposal state on undo.
    pub fn restore_state(&mut self, state: AgentSnapshot) {
        self.rng = state.0;
        self.proposed = state.1;
        self.no_win = None;
        self.bandit_plan = None;
    }

    /// Evaluation plus this level's noise (exact scores use `self.ev.score`).
    pub fn score(&mut self, s: &GameState, p: usize) -> f64 {
        let mut sc = self.ev.score(s, p);
        if self.cfg.noise != 0.0 {
            sc += self.rng.uniform(-self.cfg.noise, self.cfg.noise);
        }
        sc
    }

    fn score_after(&self, s: &GameState, a: &Action, p: usize) -> f64 {
        let mut t = s.clone_sim();
        t.apply(a).expect("legal action in score_after");
        self.ev.score(&t, p)
    }

    /// Simulation copy of `s` as `viewer` sees it (belief-only opponent hands, hidden ventures).
    pub fn view(s: &GameState, viewer: usize) -> GameState {
        s.sim_view(viewer)
    }

    // -------------------------------------------------------------- dispatch

    /// Return `(decision, reason)` for the acting player.
    pub fn decide(&mut self, real: &GameState) -> (Decision, String) {
        let p = real.actor();
        let ph = real.phase;
        let s = Self::view(real, p);

        if ph == Phase::Discard {
            let counts = self.choose_discard(&s, p);
            return (
                Decision::Action(Action::Discard(counts)),
                "keeps the cards closest to completing a build".to_string(),
            );
        }
        if matches!(ph, Phase::PreRoll | Phase::Main | Phase::FreeTrails)
            && real.fame(p) >= real.win_fame - 3
            && let Some(line) = self.win_line(&s, p)
            && !line.is_empty()
        {
            let why = self.win_reason(&s, &line);
            return (Decision::Action(line[0].clone()), why);
        }
        if matches!(ph, Phase::Main | Phase::Special) {
            if ph == Phase::Main
                && let Some((give, get, why)) = self.maybe_propose(&s, p)
            {
                return (Decision::Propose { give, get }, why);
            }
            let (_, plan, why) = self.plan_turn(&s, p, None, None);
            let first = plan[0].first_action();
            return (Decision::Action(first), why);
        }

        let mut ranked = self.rank(&s, p);
        if ph == Phase::Bandit {
            let plan = self.bandit_plan.take();
            let legal: HashSet<Action> = real.legal_actions(false).into_iter().collect();
            if let Some((key, act, why)) = plan
                && key == (real.turn, p)
                && legal.contains(&act)
            {
                return (Decision::Action(act), why);
            }
            ranked.retain(|x| x.step.as_action().is_some_and(|a| legal.contains(a)));
        }
        if matches!(ph, Phase::SetupSettle | Phase::SetupTrail) {
            let scale = self.setup_scale(&s) / 0.1;
            ranked = self.noisy(ranked, scale);
        } else if ph == Phase::Bandit {
            ranked = self.noisy(ranked, 1.0);
        }
        if ph == Phase::PreRoll && ranked[0].step == PlanStep::Action(Action::PlayRanger) {
            let mut t = s.clone_sim();
            t.apply(&Action::PlayRanger).expect("legal play_ranger");
            let rr = self.noisy(self.rank_bandit(&t, p), 1.0);
            if let Some(best) = rr.first() {
                let b_act = best.step.first_action();
                self.bandit_plan = Some(((real.turn, p), b_act, best.why.clone()));
                return (
                    Decision::Action(Action::PlayRanger),
                    format!("ranger before rolling: {}", best.why),
                );
            }
        }
        let best = ranked.into_iter().next().expect("non-empty ranked options");
        (Decision::Action(best.step.first_action()), best.why)
    }

    pub fn win_reason(&self, s: &GameState, line: &[Action]) -> String {
        let parts: Vec<String> = line.iter().map(|a| describe_action(s, a)).collect();
        format!("winning line: {}", parts.join(" -> "))
    }

    fn rank(&self, s: &GameState, p: usize) -> Vec<RankedOption> {
        match s.phase {
            Phase::SetupSettle => self.rank_setup_villages(s, p, None),
            Phase::SetupTrail => self.rank_setup_trails(s, p),
            Phase::Bandit => self.rank_bandit(s, p),
            Phase::PreRoll => self.rank_preroll(s, p),
            Phase::FreeTrails => self.rank_simple(s, p, &s.legal_actions(false)),
            _ => Vec::new(),
        }
    }

    fn noisy(&mut self, mut ranked: Vec<RankedOption>, scale: f64) -> Vec<RankedOption> {
        if self.cfg.noise != 0.0 && ranked.len() > 1 {
            let noise = self.cfg.noise * scale;
            for item in &mut ranked {
                item.score += self.rng.uniform(-1.0, 1.0) * noise;
            }
            ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
        }
        ranked
    }

    // ===================================================== opening placement

    /// Opening quality of a set of village spots (pip units).
    pub fn pair_value(&self, verts: &[usize]) -> (f64, [i32; 5]) {
        let b = &self.board;
        let mut prod = [0i32; 5];
        let mut numbers = Vec::new();
        for &v in verts {
            for &h in &b.vertex_hexes[v] {
                let r = b.hex_resource[h];
                if r == BADLANDS {
                    continue;
                }
                prod[r] += b.hex_pips[h] as i32;
                numbers.push(b.hex_number[h]);
            }
        }
        let mut val = 0.0;
        let cap = if verts.len() > 1 { 7.0 } else { 5.0 };
        for r in 0..NUM_RESOURCES {
            let mut x = prod[r] as f64;
            if x > cap {
                x = cap + 0.6 * (x - cap);
            }
            val += SETUP_W[r] * b.scarcity[r] * x;
        }
        let distinct_res = prod.iter().filter(|&&x| x > 0).count();
        val += 1.7 * distinct_res as f64;
        if prod[0] > 0 && prod[1] > 0 {
            val += 1.4;
        }
        if prod[3] > 0 && prod[4] > 0 {
            val += 1.4;
        }
        if prod[2] > 0 && prod[3] > 0 && prod[4] > 0 {
            val += 0.6;
        }
        let unique_nums: HashSet<u8> = numbers.iter().copied().collect();
        val -= 0.4 * (numbers.len() - unique_nums.len()) as f64;
        for &v in verts {
            match b.vertex_dock[v] {
                Some(DockKind::Any) => val += 1.3,
                Some(DockKind::Resource(dr)) => val += (0.55 * (prod[dr] as f64 - 3.0)).max(0.0),
                None => {}
            }
        }
        (val, prod)
    }

    /// Best open spot two trails away from `v`.
    pub fn expansion_room(&self, s: &GameState, v: usize, p: usize) -> f64 {
        let b = &self.board;
        let mut best = 0.0_f64;
        for &w in &b.vertex_neighbors[v] {
            if s.v_owner[w].is_some() {
                continue;
            }
            for &x in &b.vertex_neighbors[w] {
                if x == v || !s.vertex_free(x) {
                    continue;
                }
                let contested = b.vertex_neighbors[w]
                    .iter()
                    .any(|&y| s.v_owner[y].is_some_and(|o| o != p));
                let q = b.vertex_total_pips[x] as f64 * if contested { 0.6 } else { 1.0 };
                if q > best {
                    best = q;
                }
            }
        }
        best
    }

    fn spot_value(&self, s: &GameState, p: usize, v: usize, existing: &[usize]) -> f64 {
        let mut combined = existing.to_vec();
        combined.push(v);
        let (val, _) = self.pair_value(&combined);
        let base = if existing.is_empty() {
            0.0
        } else {
            self.pair_value(existing).0
        };
        val - base + 0.22 * self.expansion_room(s, v, p)
    }

    pub fn setup_scale(&self, s: &GameState) -> f64 {
        if s.phase == Phase::SetupTrail {
            Self::TRAIL_SCALE
        } else if s.setup_idx >= s.n {
            Self::SETTLE_SCALE
        } else {
            Self::SETTLE_SCALE_1
        }
    }

    pub fn rank_setup_villages(
        &self,
        s: &GameState,
        p: usize,
        extra: Option<usize>,
    ) -> Vec<RankedOption> {
        let legal = s.legal_villages(p, true);
        let k = self.setup_scale(s);
        let mine = &s.villages[p];
        let b = &self.board;
        let mut ranked = Vec::new();
        if s.setup_idx >= s.n {
            for &v in &legal {
                let mut val = self.spot_value(s, p, v, mine);
                let res: Vec<usize> = b.vertex_hexes[v]
                    .iter()
                    .map(|&h| b.hex_resource[h])
                    .filter(|&r| r != BADLANDS)
                    .collect();
                val += 0.35 * res.len() as f64;
                if res.contains(&0) && res.contains(&1) {
                    val += 0.6;
                }
                ranked.push(RankedOption {
                    score: val * k,
                    step: PlanStep::Action(Action::Settle(v)),
                    why: self.settle_reason(v, mine),
                });
            }
        } else {
            let mut pre: Vec<(f64, usize)> = legal
                .iter()
                .map(|&v| (self.spot_value(s, p, v, &[]), v))
                .collect();
            pre.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            if self.cfg.lookahead {
                let mut cand: Vec<usize> = pre.iter().take(12).map(|&(_, v)| v).collect();
                if let Some(ex) = extra
                    && !cand.contains(&ex)
                    && legal.contains(&ex)
                {
                    cand.push(ex);
                }
                for &v in &cand {
                    let (total, partner) = self.lookahead_first(s, p, v);
                    let mut why = self.settle_reason(v, &[]);
                    if let Some(pt) = partner {
                        why.push_str(&format!(
                            "; plans to pair it with vertex {pt} ({})",
                            b.describe_vertex(pt)
                        ));
                    }
                    ranked.push(RankedOption {
                        score: total * k,
                        step: PlanStep::Action(Action::Settle(v)),
                        why,
                    });
                }
                for &(val, v) in pre.iter().skip(12) {
                    if !cand.contains(&v) {
                        ranked.push(RankedOption {
                            score: (val + 6.0) * k,
                            step: PlanStep::Action(Action::Settle(v)),
                            why: self.settle_reason(v, &[]),
                        });
                    }
                }
            } else {
                for &(val, v) in &pre {
                    ranked.push(RankedOption {
                        score: val * k,
                        step: PlanStep::Action(Action::Settle(v)),
                        why: self.settle_reason(v, &[]),
                    });
                }
            }
        }
        ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
        ranked
    }

    fn lookahead_first(&self, s: &GameState, p: usize, v: usize) -> (f64, Option<usize>) {
        fn place(t: &mut GameState, q: usize, x: usize) {
            t.v_owner[x] = Some(q);
            t.v_level[x] = 1;
            t.villages[q].push(x);
        }

        let mut t = s.clone_sim();
        place(&mut t, p, v);
        let order = t.setup_order.clone();
        let mut i = t.setup_idx + 1;
        while i < order.len() && order[i] != p {
            let q = order[i];
            let legal = t.legal_villages(q, true);
            if legal.is_empty() {
                break;
            }
            let pick = first_max_by(legal, |&a, &b| {
                let sa = self.spot_value(&t, q, a, &t.villages[q]);
                let sb = self.spot_value(&t, q, b, &t.villages[q]);
                sa.total_cmp(&sb)
            })
            .unwrap();
            place(&mut t, q, pick);
            i += 1;
        }
        let legal = t.legal_villages(p, true);
        if legal.is_empty() {
            return (self.spot_value(s, p, v, &[]), None);
        }
        let best2 = first_max_by(legal, |&a, &b| {
            let sa = self.spot_value(&t, p, a, &[v]);
            let sb = self.spot_value(&t, p, b, &[v]);
            sa.total_cmp(&sb)
        })
        .unwrap();
        let (mut val, _) = self.pair_value(&[v, best2]);
        val += 0.22 * (self.expansion_room(&t, v, p) + self.expansion_room(&t, best2, p));
        (val, Some(best2))
    }

    fn settle_reason(&self, v: usize, existing: &[usize]) -> String {
        let b = &self.board;
        let pips = b.vertex_total_pips[v];
        let mut txt = format!("{} = {pips} pips", b.describe_vertex(v));
        if !existing.is_empty() {
            let (_, before) = self.pair_value(existing);
            let mut combined = existing.to_vec();
            combined.push(v);
            let (_, after) = self.pair_value(&combined);
            let new_res: Vec<&str> = (0..NUM_RESOURCES)
                .filter(|&r| after[r] > 0 && before[r] == 0)
                .map(|r| RES_NAMES[r])
                .collect();
            if !new_res.is_empty() {
                txt.push_str(&format!(", adds {}", new_res.join("/")));
            }
            let missing: Vec<&str> = (0..NUM_RESOURCES)
                .filter(|&r| after[r] == 0)
                .map(|r| RES_NAMES[r])
                .collect();
            if !missing.is_empty() {
                txt.push_str(&format!(", still lacks {}", missing.join("/")));
            }
        }
        txt
    }

    pub fn rank_setup_trails(&self, s: &GameState, p: usize) -> Vec<RankedOption> {
        let b = &self.board;
        let Some(v) = s.last_village else {
            return Vec::new();
        };
        let mut ranked = Vec::new();
        for e in s.legal_setup_trails(p) {
            let (a, c) = b.edge_vertices[e];
            let w = if a == v { c } else { a };
            let mut best = 0.0_f64;
            let mut target = None;
            for &x in &b.vertex_neighbors[w] {
                if x == v || !s.vertex_free(x) {
                    continue;
                }
                let mut q = self.spot_value(s, p, x, &s.villages[p]);
                let mut contested = 0usize;
                for &y in &b.vertex_neighbors[x] {
                    for &z in &b.vertex_neighbors[y] {
                        if s.v_owner[z].is_some_and(|o| o != p) {
                            contested += 1;
                        }
                    }
                }
                q *= 1.0 / (1.0 + 0.25 * contested as f64);
                if q > best {
                    best = q;
                    target = Some(x);
                }
            }
            let mut ring = 0.0_f64;
            for &x in &b.vertex_neighbors[w] {
                if x == v {
                    continue;
                }
                for &y in &b.vertex_neighbors[x] {
                    if y != w && s.vertex_free(y) {
                        ring = ring.max(b.vertex_total_pips[y] as f64);
                    }
                }
            }
            let (val, why) = match target {
                None => (best + 0.15 * ring, "no open spot that way".to_string()),
                Some(tgt) => {
                    let dock_bonus = if b.vertex_dock[tgt].is_some() {
                        0.5
                    } else {
                        0.0
                    };
                    (
                        best + 0.15 * ring + dock_bonus,
                        format!("points toward vertex {tgt} ({})", b.describe_vertex(tgt)),
                    )
                }
            };
            ranked.push(RankedOption {
                score: val * Self::TRAIL_SCALE,
                step: PlanStep::Action(Action::Trail(e)),
                why,
            });
        }
        ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
        ranked
    }

    // ======================================================= bandit / discard

    pub fn rank_bandit(&self, s: &GameState, p: usize) -> Vec<RankedOption> {
        let mut ranked = Vec::new();
        for a in s.legal_actions(false) {
            let Action::Bandit { hex: h, victim } = a else {
                continue;
            };
            let hand = victim.map_or([0.0; 5], |v| s.hand_f64(v));
            let tot: f64 = hand.iter().sum();
            let outcomes: Vec<(f64, Option<usize>)> = if tot > 0.0 {
                (0..NUM_RESOURCES)
                    .filter(|&r| hand[r] > 0.0)
                    .map(|r| (hand[r] / tot, Some(r)))
                    .collect()
            } else {
                vec![(1.0, None)]
            };
            let mut sc = 0.0;
            for (prob, r_opt) in outcomes {
                let mut u = s.clone_sim();
                u.bandit = h;
                u.phase = s.bandit_return;
                if let (Some(vic), Some(r)) = (victim, r_opt) {
                    let sh = ensure_sim_hands(&mut u);
                    let take = 1.0_f64.min(sh[vic][r]);
                    sh[vic][r] -= take;
                    sh[p][r] += take;
                }
                sc += prob * self.ev.score(&u, p);
            }
            ranked.push(RankedOption {
                score: sc,
                step: PlanStep::Action(a),
                why: self.bandit_reason(s, p, h, victim),
            });
        }
        ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
        ranked
    }

    fn bandit_reason(&self, s: &GameState, p: usize, h: usize, victim: Option<usize>) -> String {
        let b = &self.board;
        let r = b.hex_resource[h];
        let label = b.hex_label(h);
        let what = if r == BADLANDS {
            format!("{label} (badlands)")
        } else {
            format!("{label} ({} {})", b.hex_number[h], RES_NAMES[r])
        };
        let mut hit = BTreeSet::new();
        for &v in &b.hex_vertices[h] {
            if let Some(o) = s.v_owner[v]
                && o != p
            {
                hit.insert(s.names[o].as_str());
            }
        }
        let mut txt = format!("bandit on {what}");
        if !hit.is_empty() {
            let names: Vec<&str> = hit.into_iter().collect();
            txt.push_str(&format!(" blocks {}", names.join(", ")));
        }
        if let Some(vic) = victim {
            let cards = s.hand_size_f64(vic).round_ties_even() as i64;
            txt.push_str(&format!(
                "; steals from {} ({cards} cards, {} fame)",
                s.names[vic],
                s.public_fame(vic)
            ));
        }
        txt
    }

    pub fn choose_discard(&self, s: &GameState, p: usize) -> [i32; 5] {
        let n = s.discards.get(&p).copied().unwrap_or(0);
        let mut t = s.clone_sim();
        let mut counts = [0i32; 5];
        for _ in 0..n {
            let mut best: Option<f64> = None;
            let mut br = 0usize;
            for r in 0..NUM_RESOURCES {
                if t.hand_f64(p)[r] > 0.0 {
                    t.hands[p][r] -= 1;
                    if let Some(ref mut sh) = t.sim_hands {
                        sh[p][r] -= 1.0;
                    }
                    let v = self.ev.values(&t, p)[p];
                    t.hands[p][r] += 1;
                    if let Some(ref mut sh) = t.sim_hands {
                        sh[p][r] += 1.0;
                    }
                    if best.is_none() || v > best.unwrap() {
                        best = Some(v);
                        br = r;
                    }
                }
            }
            t.hands[p][br] -= 1;
            if let Some(ref mut sh) = t.sim_hands {
                sh[p][br] -= 1.0;
            }
            counts[br] += 1;
        }
        counts
    }

    /// Value of the AI discard vs. an optional alternative one (for reviews).
    pub fn rank_discards(
        &self,
        s: &GameState,
        p: usize,
        human_counts: Option<[i32; 5]>,
    ) -> Vec<(f64, [i32; 5])> {
        let v = Self::view(s, p);
        let best = self.choose_discard(&v, p);
        let mut list = vec![best];
        if let Some(hc) = human_counts {
            list.push(hc);
        }
        let mut out = Vec::with_capacity(list.len());
        for counts in list {
            let mut t = v.clone_sim();
            for (r, &c) in counts.iter().enumerate() {
                t.hands[p][r] -= c;
                if let Some(ref mut sh) = t.sim_hands {
                    sh[p][r] -= c as f64;
                }
            }
            out.push((self.ev.values(&t, p)[p], counts));
        }
        out
    }

    // ================================================================ turns

    pub fn rank_preroll(&self, s: &GameState, p: usize) -> Vec<RankedOption> {
        let base = self.ev.score(s, p);
        let mut ranked = Vec::with_capacity(2);
        // placeholder at index 0 so roll wins ties under stable sort
        ranked.push(RankedOption {
            score: base,
            step: PlanStep::Action(Action::Roll),
            why: "roll the dice".to_string(),
        });
        let roll = if s.playable(p, RANGER) {
            let (mut sc, mut why) = self.ranger_value(s, p);
            let blocked = self.ev.blocked_pips(s, p) as f64;
            sc += 0.03 * blocked;
            let mut t = s.clone_sim();
            t.apply(&Action::PlayRanger).expect("playable ranger");
            if t.patrol == Some(p) && t.fame(p) >= t.win_fame {
                sc = sc.max(base + Self::WIN_BONUS);
                why = "takes Great Patrol and wins".to_string();
            }
            ranked.push(RankedOption {
                score: sc,
                step: PlanStep::Action(Action::PlayRanger),
                why: format!("ranger before rolling: {why}"),
            });
            base.max(sc - blocked / 36.0 * Self::CARD_VALUE - Self::SEVEN_RISK)
        } else {
            base
        };
        ranked[0].score = roll;
        ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
        ranked
    }

    fn ranger_value(&self, s: &GameState, p: usize) -> (f64, String) {
        let mut t = s.clone_sim();
        t.apply(&Action::PlayRanger).expect("playable ranger");
        let rr = self.rank_bandit(&t, p);
        if let Some(first) = rr.first() {
            (first.score, first.why.clone())
        } else {
            (self.ev.score(&t, p), "ranger".to_string())
        }
    }

    pub fn rank_simple(&self, s: &GameState, p: usize, actions: &[Action]) -> Vec<RankedOption> {
        let mut out: Vec<RankedOption> = actions
            .iter()
            .map(|a| RankedOption {
                score: self.score_after(s, a, p),
                step: PlanStep::Action(a.clone()),
                why: describe_action(s, a),
            })
            .collect();
        out.sort_by(|a, b| b.score.total_cmp(&a.score));
        out
    }

    fn candidates(&self, s: &GameState, p: usize) -> Vec<PlanStep> {
        let h = s.hand_f64(p);
        let mut out: Vec<PlanStep> = s
            .legal_actions(true)
            .into_iter()
            .filter(|a| match a {
                Action::End => false,
                Action::Bank { get, .. } => h[*get] < Self::MAX_NEED[*get] as f64,
                _ => true,
            })
            .map(PlanStep::Action)
            .collect();
        if s.phase == Phase::Main {
            out.extend(self.macros(s, p));
        }
        out
    }

    fn macros(&self, s: &GameState, p: usize) -> Vec<PlanStep> {
        let h = s.hand_f64(p);
        let ratios = s.ratios(p);
        let mut out = Vec::new();
        for kind in [
            BuildKind::Town,
            BuildKind::Village,
            BuildKind::Venture,
            BuildKind::Trail,
        ] {
            match kind {
                BuildKind::Town if s.legal_towns(p).is_empty() => continue,
                BuildKind::Village if s.legal_villages(p, false).is_empty() => continue,
                BuildKind::Trail if s.legal_trails(p).is_empty() => continue,
                BuildKind::Venture if s.deck_size() == 0 => continue,
                _ => {}
            }
            let cost = kind.cost();
            let mut deficit = [0usize; 5];
            let mut total_def = 0usize;
            for r in 0..NUM_RESOURCES {
                let d = ((cost[r] as f64 - h[r]).ceil() as i32).max(0) as usize;
                deficit[r] = d;
                total_def += d;
            }
            if total_def == 0 || total_def > 3 {
                continue;
            }
            let mut spare = [0.0_f64; 5];
            for r in 0..NUM_RESOURCES {
                spare[r] = (h[r] - cost[r] as f64).max(0.0);
            }
            let mut trades = Vec::new();
            for (want, &def_cnt) in deficit.iter().enumerate() {
                for _ in 0..def_cnt {
                    let opts =
                        (0..NUM_RESOURCES).filter(|&r| r != want && spare[r] >= ratios[r] as f64);
                    if let Some(give) = first_max_by(opts, |&a, &b| {
                        let ka = spare[a] - ratios[a] as f64;
                        let kb = spare[b] - ratios[b] as f64;
                        ka.total_cmp(&kb)
                            .then_with(|| (-ratios[a]).cmp(&(-ratios[b])))
                    }) {
                        spare[give] -= ratios[give] as f64;
                        trades.push((give, want));
                    }
                }
            }
            if trades.len() == total_def {
                out.push(PlanStep::Macro {
                    trades,
                    target: kind,
                });
            }
        }
        out
    }

    fn apply_compound(&self, s: &mut GameState, step: &PlanStep, p: usize) -> Result<(), String> {
        match step {
            PlanStep::Macro { trades, target } => {
                for &(give, get) in trades {
                    s.apply(&Action::Bank { give, get })
                        .map_err(|e| e.to_string())?;
                }
                let kind = target.action_kind();
                let builds: Vec<Action> = s
                    .legal_actions(false)
                    .into_iter()
                    .filter(|b| b.kind() == kind)
                    .collect();
                let best = first_max_by(builds, |a, b| {
                    self.score_after(s, a, p)
                        .total_cmp(&self.score_after(s, b, p))
                })
                .ok_or_else(|| "no legal build for macro".to_string())?;
                s.apply(&best).map_err(|e| e.to_string())?;
                Ok(())
            }
            PlanStep::Action(a) => {
                s.apply(a).map_err(|e| e.to_string())?;
                for _ in 0..4 {
                    if s.winner.is_some()
                        || !matches!(s.phase, Phase::Bandit | Phase::FreeTrails)
                        || s.actor() != p
                    {
                        break;
                    }
                    let legal = s.legal_actions(false);
                    let best = first_max_by(legal, |x, y| {
                        self.score_after(s, x, p)
                            .total_cmp(&self.score_after(s, y, p))
                    })
                    .ok_or_else(|| "no legal follow-up".to_string())?;
                    s.apply(&best).map_err(|e| e.to_string())?;
                }
                Ok(())
            }
        }
    }

    fn sig(&self, s: &GameState, p: usize) -> StateSig {
        let mut trails = s.trails[p].clone();
        trails.sort_unstable();
        let mut villages = s.villages[p].clone();
        villages.sort_unstable();
        let mut towns = s.towns[p].clone();
        towns.sort_unstable();
        StateSig {
            hand: s.hand_f64(p).map(f64_bits_norm),
            trails,
            villages,
            towns,
            ventures: s.ventures[p],
            new_ventures: s.new_ventures[p],
            bandit: s.bandit,
            venture_played: s.venture_played,
            rangers: s.rangers.clone(),
        }
    }

    // ========================================================= win-now search

    fn winning_ventures(&self, s: &GameState, p: usize) -> Vec<(bool, i32, usize)> {
        let free = if s.phase == Phase::FreeTrails {
            s.free_trails
        } else {
            0
        };
        let mut opts = vec![(false, 0, free)];
        if s.venture_played || s.phase == Phase::FreeTrails {
            return opts;
        }
        let d = &s.ventures[p];
        if d[RANGER] > 0 && s.patrol != Some(p) {
            let k = s.rangers[p] + 1;
            if k >= 3 && s.patrol.is_none_or(|h| k > s.rangers[h]) {
                opts.push((true, 0, 0));
            }
        }
        if d[WINDFALL] > 0 {
            opts.push((false, 2, 0));
        }
        if d[HOARD] > 0 {
            let max_hoard = (0..NUM_RESOURCES)
                .map(|r| {
                    (0..s.n)
                        .filter(|&q| q != p)
                        .map(|q| s.hand_f64(q)[r].trunc() as i32)
                        .sum::<i32>()
                })
                .max()
                .unwrap_or(0);
            opts.push((false, max_hoard, 0));
        }
        if d[PATHFINDER] > 0 {
            opts.push((false, 0, 2));
        }
        opts
    }

    fn win_possible(&self, s: &GameState, p: usize) -> bool {
        let need = s.win_fame - s.fame(p);
        if need <= 0 {
            return true;
        }
        let need_u = need as usize;
        let b = &self.board;
        let h = s.hand_f64(p);
        let mut ratios = s.ratios(p);
        let sett_left = MAX_VILLAGES - s.villages[p].len();
        let town_left = MAX_TOWNS - s.towns[p].len();
        let trail_left = MAX_TRAILS - s.trails[p].len();

        let mut spots: Vec<usize> = Vec::new();
        if sett_left > 0 {
            let dist = self.ev.reach(s, p);
            let open_spots: Vec<usize> = (0..b.vertex_count())
                .filter(|&v| dist[v] <= 2 && s.vertex_free(v))
                .collect();
            spots = open_spots.iter().map(|&v| dist[v] as usize).collect();
            spots.sort_unstable();
            for v in open_spots {
                match b.vertex_dock[v] {
                    Some(DockKind::Any) => {
                        for x in &mut ratios {
                            *x = (*x).min(3);
                        }
                    }
                    Some(DockKind::Resource(dr)) => {
                        ratios[dr] = ratios[dr].min(2);
                    }
                    None => {}
                }
            }
        }
        let mut lr_trails: Option<usize> = None;
        if s.longest != Some(p) {
            let best_opp = (0..s.n)
                .filter(|&o| o != p)
                .map(|o| s.trail_len[o])
                .max()
                .unwrap_or(0);
            let target = 5.max(best_opp + 1);
            let k = target.saturating_sub(s.trails[p].len()).max(1);
            if k <= trail_left {
                lr_trails = Some(k);
            }
        }
        let lr_opts: &[usize] = if lr_trails.is_some() { &[0, 1] } else { &[0] };
        for (patrol, wild, free) in self.winning_ventures(s, p) {
            let patrol_i = usize::from(patrol);
            for &lr in lr_opts {
                let max_ns = sett_left.min(spots.len()).min(need_u);
                for ns in 0..=max_ns {
                    let max_nc = town_left.min(s.villages[p].len() + ns);
                    for nc in 0..=max_nc {
                        if ns + nc + 2 * (patrol_i + lr) < need_u {
                            continue;
                        }
                        let spot_trails: usize = spots[..ns].iter().sum();
                        let trails = (lr * lr_trails.unwrap_or(0)).max(spot_trails);
                        if trails > trail_left {
                            continue;
                        }
                        let paid = trails.saturating_sub(free);
                        let mut short = 0.0_f64;
                        let mut spare = 0i32;
                        for r in 0..NUM_RESOURCES {
                            let c = (ns as i32 * COST_VILLAGE[r]
                                + nc as i32 * COST_TOWN[r]
                                + paid as i32 * COST_TRAIL[r])
                                as f64;
                            if c > h[r] {
                                short += c - h[r];
                            } else {
                                spare += ((h[r] - c) / ratios[r] as f64).floor() as i32;
                            }
                        }
                        if short <= (wild + spare) as f64 {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    fn win_moves(&self, s: &GameState, p: usize) -> Vec<Action> {
        if s.phase == Phase::PreRoll {
            return if self.winning_ventures(s, p).iter().any(|x| x.0) {
                vec![Action::PlayRanger]
            } else {
                Vec::new()
            };
        }
        if s.phase == Phase::FreeTrails {
            return s.legal_actions(false);
        }
        let mut trades = Vec::new();
        let mut trails = Vec::new();
        let mut ventures = Vec::new();
        let mut builds = Vec::new();
        let lr_open = s.longest != Some(p);
        let patrol = self.winning_ventures(s, p).iter().any(|x| x.0);
        for a in s.legal_actions(true) {
            match a {
                Action::End | Action::BuyVenture => continue,
                Action::Bank { .. } => trades.push(a),
                Action::Trail(_) => trails.push(a),
                Action::PlayRanger => {
                    if patrol {
                        ventures.push(a);
                    }
                }
                Action::PlayPathfinder | Action::PlayHoard(_) | Action::PlayWindfall(_, _) => {
                    ventures.push(a);
                }
                _ => builds.push(a),
            }
        }
        if !lr_open && !s.legal_villages(p, false).is_empty() {
            trails.clear();
        }
        builds.extend(ventures);
        builds.extend(trails);
        builds.extend(trades);
        builds
    }

    /// Breadth-first search for a forced winning action sequence this turn (up to `cap` nodes).
    pub fn find_win(
        &mut self,
        s: &GameState,
        p: usize,
        cap: usize,
        depth: usize,
    ) -> Option<Vec<Action>> {
        if s.winner == Some(p) {
            return Some(Vec::new());
        }
        if s.current != p
            || !matches!(s.phase, Phase::PreRoll | Phase::Main | Phase::FreeTrails)
            || s.fame(p) < s.win_fame - 3
        {
            return None;
        }
        let key = (s.turn, p);
        let root_sig = self.sig(s, p);
        if let Some((ref ck, ref failed)) = self.no_win
            && *ck == key
            && failed.contains(&root_sig)
        {
            return None;
        }
        let mut root = s.clone_sim();
        let _ = ensure_sim_hands(&mut root);
        if let Some(ref mut sh) = root.sim_hands {
            for q in 0..s.n {
                if q != p {
                    for r in 0..NUM_RESOURCES {
                        let floored = (sh[q][r] + 1e-9).floor();
                        sh[q][r] = floored;
                        root.hands[q][r] = floored as i32;
                    }
                }
            }
        }
        if !self.win_possible(&root, p) {
            return None;
        }
        let mut queue: VecDeque<(GameState, Vec<Action>)> = VecDeque::new();
        queue.push_back((root, Vec::new()));
        let mut seen: HashSet<StateSig> = HashSet::new();
        seen.insert(root_sig);
        let mut nodes = 0usize;
        let mut capped = false;
        while let Some((st, path)) = queue.pop_front() {
            if path.len() >= depth {
                capped = true;
                continue;
            }
            for a in self.win_moves(&st, p) {
                nodes += 1;
                if nodes > cap {
                    return None;
                }
                let mut u = st.clone_sim();
                if u.apply(&a).is_err() {
                    continue;
                }
                if u.phase == Phase::Bandit && u.winner.is_none() {
                    let keep_i = u.hands[p];
                    let keep_f = u.sim_hands.as_ref().map(|sh| sh[p]);
                    let legal = u.legal_actions(false);
                    let chosen = legal
                        .iter()
                        .find(|x| matches!(x, Action::Bandit { victim: None, .. }))
                        .or_else(|| legal.first());
                    let Some(ba) = chosen else {
                        continue;
                    };
                    if u.apply(ba).is_err() {
                        continue;
                    }
                    // A steal is never certain.
                    u.hands[p] = keep_i;
                    if let (Some(sh), Some(kf)) = (u.sim_hands.as_mut(), keep_f) {
                        sh[p] = kf;
                    }
                }
                if u.winner == Some(p) {
                    let mut ans = path;
                    ans.push(a);
                    return Some(ans);
                }
                if !matches!(u.phase, Phase::Main | Phase::FreeTrails) {
                    continue;
                }
                let sig = self.sig(&u, p);
                if !seen.insert(sig) {
                    continue;
                }
                if self.win_possible(&u, p) {
                    let mut next_path = path.clone();
                    next_path.push(a);
                    queue.push_back((u, next_path));
                }
            }
        }
        if !capped {
            match self.no_win {
                Some((ck, ref mut set)) if ck == key => {
                    set.extend(seen);
                }
                _ => {
                    self.no_win = Some((key, seen));
                }
            }
        }
        None
    }

    pub fn win_line(&mut self, s: &GameState, p: usize) -> Option<Vec<Action>> {
        self.find_win(s, p, 4000, 10)
    }

    // =========================================================== beam search

    /// Beam search over in-turn action sequences. Returns `(score, plan, why)`.
    pub fn plan_turn(
        &mut self,
        s: &GameState,
        p: usize,
        beam: Option<usize>,
        depth: Option<usize>,
    ) -> (f64, Vec<PlanStep>, String) {
        let beam = beam.unwrap_or(self.cfg.beam);
        let depth = depth.unwrap_or(self.cfg.depth);
        let root = self.score(s, p);
        let mut best_sc = root;
        let mut best_plan = vec![PlanStep::Action(Action::End)];
        let mut frontier: Vec<(f64, Vec<PlanStep>, GameState)> =
            vec![(root, Vec::new(), s.clone_sim())];
        let mut seen: HashSet<StateSig> = HashSet::new();
        seen.insert(self.sig(s, p));

        for _ in 0..depth {
            let mut nxt: Vec<(f64, Vec<PlanStep>, GameState)> = Vec::new();
            for (_, seq, st) in &frontier {
                if st.winner.is_some() || st.actor() != p || st.turn != s.turn {
                    continue;
                }
                for a in self.candidates(st, p) {
                    let mut t = st.clone_sim();
                    if self.apply_compound(&mut t, &a, p).is_err() {
                        continue;
                    }
                    let sig = self.sig(&t, p);
                    if !seen.insert(sig) {
                        continue;
                    }
                    let sc = self.score(&t, p);
                    let mut new_seq = seq.clone();
                    new_seq.push(a);
                    if sc > best_sc + 1e-9 {
                        best_sc = sc;
                        best_plan = new_seq.clone();
                        if matches!(t.phase, Phase::Main | Phase::Special) {
                            best_plan.push(PlanStep::Action(Action::End));
                        }
                    }
                    nxt.push((sc, new_seq, t));
                }
            }
            if nxt.is_empty() {
                break;
            }
            nxt.sort_by(|a, b| b.0.total_cmp(&a.0));
            nxt.truncate(beam);
            frontier = nxt;
        }
        let why = self.plan_reason(s, &best_plan, best_sc - root);
        (best_sc, best_plan, why)
    }

    pub fn plan_reason(&self, s: &GameState, plan: &[PlanStep], gain: f64) -> String {
        if plan[0] == PlanStep::Action(Action::End) {
            return "nothing improves the position - keeps cards".to_string();
        }
        let steps: Vec<String> = plan
            .iter()
            .filter(|a| **a != PlanStep::Action(Action::End))
            .map(|a| describe(s, a))
            .collect();
        format!("plan: {}  (eval +{gain:.2})", steps.join(" -> "))
    }

    // ========================================================= coach analysis

    fn coach_win(&mut self, s: &GameState, p: usize) -> Option<(f64, Vec<Action>)> {
        if !matches!(s.phase, Phase::Main | Phase::FreeTrails) || s.fame(p) < s.win_fame - 3 {
            return None;
        }
        let line = self.win_line(s, p)?;
        if line.is_empty() {
            return None;
        }
        Some((self.ev.score(s, p) + Self::WIN_BONUS, line))
    }

    fn wins_after(&mut self, s: &GameState, a: &Action, p: usize) -> bool {
        let mut t = s.clone_sim();
        if self
            .apply_compound(&mut t, &PlanStep::Action(a.clone()), p)
            .is_err()
        {
            return false;
        }
        t.winner == Some(p) || self.win_line(&t, p).is_some_and(|l| !l.is_empty())
    }

    fn win_text(&self, s: &GameState, line: &[Action]) -> String {
        let parts: Vec<String> = line.iter().map(|x| describe_action(s, x)).collect();
        format!("{}  (wins the game)", parts.join(" -> "))
    }

    fn rescale_win(
        &self,
        ranked: Vec<RankedOption>,
        s: &GameState,
        p: usize,
        win: Option<(f64, Vec<Action>)>,
    ) -> Vec<RankedOption> {
        let w_val = match &win {
            None => self.ev.score(s, p) + Self::WIN_BONUS,
            Some((val, _)) => *val,
        };
        let win_first = win
            .as_ref()
            .map(|(_, line)| PlanStep::Action(line[0].clone()));
        let mut out = Vec::with_capacity(ranked.len() + 1);
        for mut item in ranked {
            if item.score >= 500.0 || win_first.as_ref().is_some_and(|wf| *wf == item.step) {
                item.score = w_val;
            } else if win.is_some() {
                item.score = item.score.min(w_val - 1.0);
            }
            out.push(item);
        }
        if let Some((_, line)) = win {
            let wf = PlanStep::Action(line[0].clone());
            out.retain(|x| x.step != wf);
            out.push(RankedOption {
                score: w_val,
                step: wf,
                why: self.win_text(s, &line),
            });
        }
        out.sort_by(|a, b| b.score.total_cmp(&a.score));
        out
    }

    /// Ranked options for the acting player (used by hint / review).
    pub fn analyze(&mut self, s: &GameState, top: usize) -> Vec<RankedOption> {
        let p = s.actor();
        let v = Self::view(s, p);
        if v.phase == Phase::Discard {
            let c = self.choose_discard(&v, p);
            return vec![RankedOption {
                score: 0.0,
                step: PlanStep::Action(Action::Discard(c)),
                why: format!("discard {}", fmt_cards(&c)),
            }];
        }
        if matches!(v.phase, Phase::Main | Phase::Special) {
            return self.rank_main(&v, p, top);
        }
        let mut ranked = self.rank(&v, p);
        if v.phase == Phase::FreeTrails {
            let win = self.coach_win(&v, p);
            ranked = self.rescale_win(ranked, &v, p, win);
        }
        ranked.truncate(top);
        ranked
    }

    /// Alias for `analyze` used by coach UIs (`hint` / `top_lines`).
    pub fn top_lines(&mut self, s: &GameState, top: usize) -> Vec<RankedOption> {
        self.analyze(s, top)
    }

    pub fn rank_main(&mut self, s: &GameState, p: usize, top: usize) -> Vec<RankedOption> {
        let base = self.ev.score(s, p);
        let win = self.coach_win(s, p);
        let mut firsts: Vec<(f64, PlanStep, GameState)> = Vec::new();
        for a in self.candidates(s, p) {
            let mut t = s.clone_sim();
            if self.apply_compound(&mut t, &a, p).is_err() {
                continue;
            }
            firsts.push((self.ev.score(&t, p), a, t));
        }
        firsts.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut out = vec![RankedOption {
            score: base,
            step: PlanStep::Action(Action::End),
            why: if s.phase == Phase::Special {
                "pass, keep cards".to_string()
            } else {
                "end turn, keep cards".to_string()
            },
        }];
        for (sc0, a, t) in firsts.into_iter().take(8) {
            let (sc, plan) = if matches!(t.phase, Phase::Main | Phase::Special)
                && t.winner.is_none()
                && t.actor() == p
                && t.turn == s.turn
            {
                let (sc, plan, _) = self.plan_turn(&t, p, Some(3), Some(3));
                (sc, plan)
            } else {
                (sc0, vec![PlanStep::Action(Action::End)])
            };
            let mut full_plan = vec![a.clone()];
            full_plan.extend(
                plan.into_iter()
                    .filter(|x| *x != PlanStep::Action(Action::End)),
            );
            let why = full_plan
                .iter()
                .map(|x| describe(s, x))
                .collect::<Vec<_>>()
                .join(" -> ");
            out.push(RankedOption {
                score: sc.max(sc0),
                step: a,
                why,
            });
        }
        let mut rescaled = self.rescale_win(out, s, p, win);
        rescaled.truncate(top);
        rescaled
    }

    /// Engine value of taking concrete action `a` now (with continuation searched).
    pub fn value_of_action(&mut self, s: &GameState, a: &Action) -> f64 {
        self.try_value_of_action(s, a)
            .unwrap_or_else(|| self.ev.score(&Self::view(s, s.actor()), s.actor()))
    }

    /// Fallible engine value of taking concrete action `a` now (returns `None` if `a` cannot be
    /// applied in `s`'s viewer-masked simulation state).
    pub fn try_value_of_action(&mut self, s: &GameState, a: &Action) -> Option<f64> {
        let p = s.actor();
        let ph = s.phase;
        let mut v = Self::view(s, p);
        v.floor_trade_belief(p, a);
        let sc = self.value_of_action_inner(&v, p, ph, a)?;
        if matches!(ph, Phase::Main | Phase::FreeTrails) {
            if let Some((w_val, line)) = self.coach_win(&v, p) {
                return Some(if *a == line[0] || self.wins_after(&v, a, p) {
                    w_val
                } else {
                    sc.min(w_val - 1.0)
                });
            }
            if sc >= 500.0 {
                return Some(self.ev.score(&v, p) + Self::WIN_BONUS);
            }
        }
        Some(sc)
    }

    fn value_of_action_inner(
        &mut self,
        s: &GameState,
        p: usize,
        ph: Phase,
        a: &Action,
    ) -> Option<f64> {
        if matches!(ph, Phase::SetupSettle | Phase::SetupTrail) {
            let ranked = if ph == Phase::SetupSettle {
                let extra = match *a {
                    Action::Settle(v) => Some(v),
                    _ => None,
                };
                self.rank_setup_villages(s, p, extra)
            } else {
                self.rank_setup_trails(s, p)
            };
            for item in &ranked {
                if item.step.as_action() == Some(a) {
                    return Some(item.score);
                }
            }
            if ph == Phase::SetupSettle
                && let Action::Settle(v) = *a
            {
                return Some(
                    (self.spot_value(s, p, v, &s.villages[p]) - 10.0) * self.setup_scale(s),
                );
            }
            return Some(ranked.last().map_or(0.0, |x| x.score));
        }
        if ph == Phase::Bandit {
            for item in self.rank_bandit(s, p) {
                if item.step.as_action() == Some(a) {
                    return Some(item.score);
                }
            }
        }
        if ph == Phase::PreRoll {
            for item in self.rank_preroll(s, p) {
                if item.step.as_action().is_some_and(|b| b.kind() == a.kind()) {
                    return Some(item.score);
                }
            }
            let mut t = s.clone_sim();
            self.apply_compound(&mut t, &PlanStep::Action(a.clone()), p)
                .ok()?;
            return Some(self.ev.score(&t, p));
        }
        if matches!(ph, Phase::Main | Phase::Special) {
            if *a == Action::End {
                return Some(self.ev.score(s, p));
            }
            let mut t = s.clone_sim();
            self.apply_compound(&mut t, &PlanStep::Action(a.clone()), p)
                .ok()?;
            if matches!(t.phase, Phase::Main | Phase::Special)
                && t.winner.is_none()
                && t.actor() == p
                && t.turn == s.turn
            {
                let (sc, _, _) = self.plan_turn(&t, p, Some(4.max(self.cfg.beam)), Some(3));
                return Some(sc.max(self.ev.score(&t, p)));
            }
            return Some(self.ev.score(&t, p));
        }
        let mut t = s.clone_sim();
        t.apply(a).ok()?;
        Some(self.ev.score(&t, p))
    }

    /// Best engine value, step, and description for the current decision.
    pub fn best_value(&mut self, s: &GameState) -> Option<RankedOption> {
        let p = s.actor();
        let ph = s.phase;
        if matches!(ph, Phase::Main | Phase::Special) {
            let v = Self::view(s, p);
            if let Some((w_val, line)) = self.coach_win(&v, p) {
                return Some(RankedOption {
                    score: w_val,
                    step: PlanStep::Action(line[0].clone()),
                    why: format!("plan: {}", self.win_text(&v, &line)),
                });
            }
            let (mut sc, plan, why) = self.plan_turn(&v, p, Some(4.max(self.cfg.beam)), Some(4));
            if sc >= 500.0 {
                sc = self.ev.score(&v, p) + Self::WIN_BONUS;
            }
            return Some(RankedOption {
                score: sc,
                step: plan[0].clone(),
                why,
            });
        }
        self.analyze(s, 1).into_iter().next()
    }

    /// Expand a `PlanStep` into concrete executable `Action`s (expanding macros to bank trades + best build).
    pub fn expand_macro(&self, s: &GameState, step: &PlanStep, viewer: usize) -> Vec<Action> {
        match step {
            PlanStep::Action(a) => vec![a.clone()],
            PlanStep::Macro { trades, target } => {
                let mut t = Self::view(s, viewer);
                let mut steps = Vec::with_capacity(trades.len() + 1);
                for &(give, get) in trades {
                    let tr = Action::Bank { give, get };
                    if t.apply(&tr).is_err() {
                        break;
                    }
                    steps.push(tr);
                }
                let kind = target.action_kind();
                let builds: Vec<Action> = t
                    .legal_actions(false)
                    .into_iter()
                    .filter(|b| b.kind() == kind)
                    .collect();
                if let Some(best) = first_max_by(builds, |a, b| {
                    self.score_after(&t, a, viewer)
                        .total_cmp(&self.score_after(&t, b, viewer))
                }) {
                    steps.push(best);
                }
                steps
            }
        }
    }

    /// Per-player evaluation values and pips breakdown from `viewer`'s perspective.
    pub fn evaluate_players(&self, s: &GameState, viewer: usize) -> Vec<PlayerEvalRow> {
        let v = Self::view(s, viewer);
        let vals = self.ev.values(&v, viewer);
        (0..s.n)
            .map(|p| PlayerEvalRow {
                player: p,
                value: vals[p],
                pips: self.ev.production(s, p),
            })
            .collect()
    }

    /// Coach post-move review of playing `action` (`times` in a row, e.g. repeated bank trade).
    pub fn review_move(
        &mut self,
        s: &GameState,
        action: &Action,
        times: usize,
    ) -> Option<MoveReview> {
        let mut base = s.clone_full();
        base.floor_trade_belief(base.actor(), action);
        let best_opt = self.best_value(&base)?;
        let same = times == 1
            && (best_opt.step.as_action() == Some(action)
                || matches!(best_opt.step, PlanStep::Macro { .. })
                    && best_opt.step.first_action() == *action);
        let mine = if same {
            best_opt.score
        } else {
            let mut t = base;
            for _ in 0..times.saturating_sub(1) {
                t.apply(action).ok()?;
            }
            self.try_value_of_action(&t, action)?
        };
        let delta = (best_opt.score - mine).max(0.0);
        Some(MoveReview {
            mine,
            best: best_opt.score,
            delta,
            verdict: verdict(delta),
            best_step: Some(best_opt.step),
            best_why: best_opt.why,
        })
    }

    /// Coach review of a discard choice.
    pub fn review_discard(&self, s: &GameState, player: usize, counts: [i32; 5]) -> MoveReview {
        let ranked = self.rank_discards(s, player, Some(counts));
        let (best_v, best_c) = ranked[0];
        let (mine_v, _) = ranked[1];
        let delta = (best_v - mine_v).max(0.0);
        MoveReview {
            mine: mine_v,
            best: best_v,
            delta,
            verdict: verdict(delta),
            best_step: Some(PlanStep::Action(Action::Discard(best_c))),
            best_why: format!("discard {}", fmt_cards(&best_c)),
        }
    }

    /// Coach review of accepting or declining a trade offer.
    pub fn review_offer(
        &mut self,
        s: &GameState,
        responder: usize,
        proposer: usize,
        give: [i32; 5],
        get: [i32; 5],
        accepted: bool,
    ) -> (bool, f64, MoveReview) {
        let (ok, gain) = self.evaluate_offer(s, responder, proposer, give, get);
        let mine = if accepted { gain } else { 0.0 };
        let best = if ok { gain } else { 0.0 };
        let delta = (best - mine).max(0.0);
        let review = MoveReview {
            mine,
            best,
            delta,
            verdict: verdict(delta),
            best_step: None,
            best_why: format!(
                "{} (trade worth {gain:+.2} to you)",
                if ok { "accept" } else { "decline" }
            ),
        };
        (ok, gain, review)
    }

    // ============================================================== trading

    /// Proposer gives `give`, receives `get`. Should `responder` accept?
    /// Returns `(accept, gain)`.
    pub fn evaluate_offer(
        &mut self,
        s: &GameState,
        responder: usize,
        proposer: usize,
        give: [i32; 5],
        get: [i32; 5],
    ) -> (bool, f64) {
        if !s.can_afford(responder, &get) {
            return (false, -9.0);
        }
        let sv = Self::view(s, responder);
        let mut t = sv.clone_sim();
        let mut prop_delta = [0i32; 5];
        let mut resp_delta = [0i32; 5];
        for i in 0..NUM_RESOURCES {
            prop_delta[i] = get[i] - give[i];
            resp_delta[i] = give[i] - get[i];
        }
        add_cards_both(&mut t, proposer, prop_delta);
        add_cards_both(&mut t, responder, resp_delta);

        let (without, with_) = if sv.phase == Phase::Main && sv.current == proposer {
            let wo = self.proposer_follow_up(&sv, proposer);
            let wi = self.proposer_follow_up(&t, proposer);
            (wo, wi)
        } else {
            (sv.clone_sim(), t)
        };
        let gain = self.ev.score(&with_, responder) - self.ev.score(&without, responder);
        let mut margin = self.params.trade_margin;
        if sv.public_fame(proposer) >= sv.win_fame - 2 {
            margin += 0.5;
        }
        (gain > margin, gain)
    }

    /// If `responder` declined `give` for `get`, return a nearby counter-offer (from proposer's side).
    pub fn counter_offer(
        &mut self,
        real: &GameState,
        responder: usize,
        proposer: usize,
        give: [i32; 5],
        get: [i32; 5],
    ) -> Option<CounterOffer> {
        if real.public_fame(proposer) >= real.win_fame - 2 || !real.can_afford(responder, &get) {
            return None;
        }
        let (_, base) = self.evaluate_offer(real, responder, proposer, give, get);
        if base < -0.8 {
            return None;
        }
        let believed: [f64; 5] = match real.belief {
            Some(ref b) => b[responder][proposer],
            None => real.hand_f64(proposer),
        };
        let mine = real.hands[responder];
        let mut options: Vec<([i32; 5], [i32; 5])> = Vec::new();
        if give.iter().sum::<i32>() < Self::MAX_OFFER {
            for r in 0..NUM_RESOURCES {
                if get[r] == 0 && believed[r] - give[r] as f64 >= 0.99 {
                    let mut g2 = give;
                    g2[r] += 1;
                    options.push((g2, get));
                }
            }
        }
        if get.iter().sum::<i32>() > 1 {
            for r in 0..NUM_RESOURCES {
                if get[r] > 0 {
                    let mut t2 = get;
                    t2[r] -= 1;
                    options.push((give, t2));
                }
            }
        }
        let mut best: Option<((i32, f64), CounterOffer)> = None;
        for (g2, t2) in options {
            let (ok, gain) = self.evaluate_offer(real, responder, proposer, g2, t2);
            if !ok {
                continue;
            }
            let extra = (0..NUM_RESOURCES).find(|&r| g2[r] > give[r]);
            let key = (extra.map_or(-1, |r| mine[r]), gain);
            let better = match best {
                None => true,
                Some((ref bkey, _)) => {
                    key.0.cmp(&bkey.0).then_with(|| key.1.total_cmp(&bkey.1))
                        == std::cmp::Ordering::Less
                }
            };
            if better {
                best = Some((
                    key,
                    CounterOffer {
                        give: g2,
                        get: t2,
                        gain,
                    },
                ));
            }
        }
        best.map(|(_, c)| c)
    }

    /// What giving `give` for `get` is worth to `p` on its own turn.
    pub fn trade_gain(&mut self, real: &GameState, p: usize, give: [i32; 5], get: [i32; 5]) -> f64 {
        let s = Self::view(real, p);
        if !s.can_afford(p, &give) {
            return -9.0;
        }
        let (base, _, _) = self.plan_turn(&s, p, Some(2), Some(2));
        let mut t = s.clone_sim();
        let mut delta = [0i32; 5];
        for i in 0..NUM_RESOURCES {
            delta[i] = get[i] - give[i];
        }
        add_cards_both(&mut t, p, delta);
        let (sc, _, _) = self.plan_turn(&t, p, Some(2), Some(2));
        sc - base
    }

    /// Would proposer `p` accept this counter-offer? Returns `(accept, gain)`.
    pub fn accepts_counter(
        &mut self,
        real: &GameState,
        p: usize,
        give: [i32; 5],
        get: [i32; 5],
    ) -> (bool, f64) {
        let gain = self.trade_gain(real, p, give, get);
        (gain > 0.6 * self.params.propose_gain, gain)
    }

    fn proposer_follow_up(&mut self, s: &GameState, proposer: usize) -> GameState {
        let (_, plan, _) = self.plan_turn(s, proposer, Some(2), Some(2));
        let mut t = s.clone_sim();
        for a in plan {
            if a == PlanStep::Action(Action::End) || t.phase != Phase::Main {
                break;
            }
            if self.apply_compound(&mut t, &a, proposer).is_err() {
                break;
            }
        }
        t
    }

    fn maybe_propose(&mut self, s: &GameState, p: usize) -> Option<([i32; 5], [i32; 5], String)> {
        let key = (s.turn, p);
        if self.proposed == Some(key) || s.trades_this_turn > 0 {
            return None;
        }
        self.proposed = Some(key);
        let offers = self.propose_trades(s, p);
        let first = offers.into_iter().next()?;
        let why = format!(
            "offers {} for {} (would gain +{:.2})",
            fmt_cards(&first.give),
            fmt_cards(&first.get),
            first.gain
        );
        Some((first.give, first.get, why))
    }

    /// 1:1 / 2:1 offers that unlock a build this turn, best first.
    pub fn propose_trades(&mut self, s: &GameState, p: usize) -> Vec<TradeOffer> {
        let h = s.hand_f64(p);
        let (base_sc, _, _) = self.plan_turn(s, p, Some(2), Some(2));
        let mut offers: Vec<([i32; 5], [i32; 5])> = Vec::new();
        let mut seen: HashSet<([i32; 5], [i32; 5])> = HashSet::new();
        for cost in [COST_TOWN, COST_VILLAGE, COST_VENTURE, COST_TRAIL] {
            let mut deficit = [0.0_f64; 5];
            let mut sum_def = 0.0;
            for r in 0..NUM_RESOURCES {
                deficit[r] = (cost[r] as f64 - h[r]).max(0.0);
                sum_def += deficit[r];
            }
            if (sum_def - 1.0).abs() > 1e-9 {
                continue;
            }
            let Some(want) = (0..NUM_RESOURCES).find(|&r| (deficit[r] - 1.0).abs() < 1e-9) else {
                continue;
            };
            let someone_has = (0..s.n).any(|q| q != p && s.hand_f64(q)[want] > 0.0);
            if !someone_has {
                continue;
            }
            let mut get = [0i32; 5];
            get[want] = 1;
            for give_r in 0..NUM_RESOURCES {
                for n_give in [1i32, 2i32] {
                    if give_r != want && h[give_r] - cost[give_r] as f64 >= n_give as f64 {
                        let mut give = [0i32; 5];
                        give[give_r] = n_give;
                        if seen.insert((give, get)) {
                            offers.push((give, get));
                        }
                    }
                }
            }
        }
        let mut scored: Vec<TradeOffer> = Vec::new();
        for (give, get) in offers {
            let mut t = s.clone_sim();
            let mut delta = [0i32; 5];
            for i in 0..NUM_RESOURCES {
                delta[i] = get[i] - give[i];
            }
            add_cards_both(&mut t, p, delta);
            let (sc, _, _) = self.plan_turn(&t, p, Some(2), Some(2));
            if sc - base_sc > self.params.propose_gain {
                scored.push(TradeOffer {
                    gain: sc - base_sc,
                    give,
                    get,
                });
            }
        }
        scored.sort_by(|a, b| {
            let sa: i32 = a.give.iter().sum();
            let sb: i32 = b.give.iter().sum();
            sa.cmp(&sb).then_with(|| b.gain.total_cmp(&a.gain))
        });
        let mut best: BTreeMap<[i32; 5], TradeOffer> = BTreeMap::new();
        for offer in scored {
            best.entry(offer.get).or_insert(offer);
        }
        let mut out: Vec<TradeOffer> = best.into_values().collect();
        out.sort_by(|a, b| b.gain.total_cmp(&a.gain));
        out
    }
}

// =============================================================== descriptions

/// Human-readable description of a `PlanStep` (matches Python `describe`).
pub fn describe(s: &GameState, step: &PlanStep) -> String {
    match step {
        PlanStep::Action(a) => describe_action(s, a),
        PlanStep::Macro { trades, target } => {
            let actor = s.actor();
            let parts: Vec<String> = trades
                .iter()
                .map(|&(g, w)| {
                    format!(
                        "{} {}->{}",
                        s.trade_ratio(actor, g),
                        RES_NAMES[g],
                        RES_NAMES[w]
                    )
                })
                .collect();
            format!(
                "bank-trade ({}) and build {}",
                parts.join(", "),
                target.as_str()
            )
        }
    }
}

/// Human-readable description of a concrete `Action` (matches Python `describe`).
pub fn describe_action(s: &GameState, a: &Action) -> String {
    let b = &s.board;
    match *a {
        Action::Settle(v) => format!("village at {v} [{}]", b.describe_vertex(v)),
        Action::Town(v) => format!("town at {v} [{}]", b.describe_vertex(v)),
        Action::Trail(e) => format!("trail {e}"),
        Action::BuyVenture => "buy venture".to_string(),
        Action::PlayRanger => "play Ranger".to_string(),
        Action::PlayPathfinder => "play Pathfinder".to_string(),
        Action::PlayHoard(r) => format!("play Hoard ({})", RES_NAMES[r]),
        Action::PlayWindfall(r1, r2) => {
            format!("play Windfall ({}+{})", RES_NAMES[r1], RES_NAMES[r2])
        }
        Action::Bank { give, get } => format!(
            "trade {} {} -> {}",
            s.trade_ratio(s.actor(), give),
            RES_NAMES[give],
            RES_NAMES[get]
        ),
        Action::Trade { partner, give, get } => format!(
            "trade {} for {} with {}",
            fmt_cards(&give),
            fmt_cards(&get),
            s.names.get(partner).map_or("?", String::as_str)
        ),
        Action::Bandit { hex, victim } => {
            let mut txt = format!("bandit to {}", b.hex_label(hex));
            if let Some(vic) = victim
                && let Some(name) = s.names.get(vic)
            {
                txt.push_str(&format!(", rob {name}"));
            }
            txt
        }
        Action::Roll | Action::RollForced(_) => "roll".to_string(),
        Action::End => {
            if s.phase == Phase::Special {
                "pass".to_string()
            } else {
                "end turn".to_string()
            }
        }
        Action::Discard(counts) => format!("discard {}", fmt_cards(&counts)),
        Action::EndFreeTrails => "end_free_trails".to_string(),
    }
}
