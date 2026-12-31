//! Rules engine: game state, legal actions, state transitions, awards, and belief tracking.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::Value;

use crate::board::Board;
use crate::constants::{
    BADLANDS, BANK_START, COST_TOWN, COST_TRAIL, COST_VENTURE, COST_VILLAGE, DEFAULT_DISCARD_LIMIT,
    DockKind, FRIENDLY_BANDIT_MAX_FAME, HOARD, LANDMARK, LARGE_BANK_START, LARGE_FROM,
    LARGE_VENTURE_DECK_COUNTS, MAX_DISCARD_LIMIT, MAX_TOWNS, MAX_TRAILS, MAX_VILLAGES,
    MAX_WIN_FAME, MIN_WIN_FAME, NUM_RESOURCES, PATHFINDER, RANGER, RES_NAMES, UNKNOWN_VENTURE,
    VENTURE_DECK_COUNTS, VENTURE_NAMES, WIN_FAME, WINDFALL,
};
use crate::rng::{PyRandom, Seed, WIDE_SEED, rand_u64};

/// Balanced dice deck reshuffles when fewer than this many cards remain.
pub const BALANCED_RESHUFFLE: usize = 13;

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

impl Phase {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Phase::SetupSettle => "setup_village",
            Phase::SetupTrail => "setup_trail",
            Phase::PreRoll => "pre_roll",
            Phase::Main => "main",
            Phase::Discard => "discard",
            Phase::Bandit => "move_bandit",
            Phase::FreeTrails => "free_trails",
            Phase::Special => "special_build",
            Phase::Over => "game_over",
        }
    }

    pub const fn is_setup(&self) -> bool {
        matches!(self, Phase::SetupSettle | Phase::SetupTrail)
    }
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiceMode {
    #[default]
    Random,
    Balanced,
}

impl DiceMode {
    pub const fn as_str(&self) -> &'static str {
        match self {
            DiceMode::Random => "random",
            DiceMode::Balanced => "balanced",
        }
    }
}

impl FromStr for DiceMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "random" => Ok(DiceMode::Random),
            "balanced" => Ok(DiceMode::Balanced),
            _ => Err(format!("unknown dice mode: {s}")),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    #[default]
    Random,
    Beginner,
}

impl Layout {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Layout::Random => "random",
            Layout::Beginner => "beginner",
        }
    }
}

impl FromStr for Layout {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "random" => Ok(Layout::Random),
            "beginner" => Ok(Layout::Beginner),
            _ => Err(format!("unknown layout: {s}")),
        }
    }
}

/// Engine error returned when an action violates the rules or is malformed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IllegalAction(pub String);

impl IllegalAction {
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

impl fmt::Display for IllegalAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for IllegalAction {}

/// Which chance stream to pull from in `Luck`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LuckStream {
    Dice,
    Steal,
    Deck,
}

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

impl Luck {
    pub fn stream(&self, s: LuckStream) -> &[u64] {
        match s {
            LuckStream::Dice => &self.dice,
            LuckStream::Steal => &self.steal,
            LuckStream::Deck => &self.deck,
        }
    }

    pub fn stream_mut(&mut self, s: LuckStream) -> &mut Vec<u64> {
        match s {
            LuckStream::Dice => &mut self.dice,
            LuckStream::Steal => &mut self.steal,
            LuckStream::Deck => &mut self.deck,
        }
    }

    /// Validate a JSON object representing a `Luck` dict (matches Python `Luck(drawn)`).
    pub fn from_json_value(v: &Value) -> Result<Self, String> {
        let obj = v
            .as_object()
            .ok_or_else(|| "bad luck in this game file".to_string())?;
        let parse_stream = |key: &str| -> Result<Vec<u64>, String> {
            match obj.get(key) {
                None => Ok(Vec::new()),
                Some(Value::Array(arr)) => arr
                    .iter()
                    .map(|x| {
                        x.as_u64()
                            .ok_or_else(|| "bad luck in this game file".to_string())
                    })
                    .collect(),
                Some(_) => Err("bad luck in this game file".to_string()),
            }
        };
        Ok(Self {
            dice: parse_stream("dice")?,
            steal: parse_stream("steal")?,
            deck: parse_stream("deck")?,
        })
    }
}

/// Thread-safe shared handle to a game's `Luck`.
///
/// Cloning `SharedLuck` shares the underlying streams (matching Python's shared reference
/// between `Record`, `GameState`, and `clone(sim=False)` so undos replay the same dice).
/// Call [`SharedLuck::deep_clone`] when forking an independent copy (e.g. `Record::copy`).
#[derive(Debug, Clone, Default)]
pub struct SharedLuck(Arc<Mutex<Luck>>);

impl SharedLuck {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(Luck::default())))
    }

    pub fn from_luck(luck: Luck) -> Self {
        Self(Arc::new(Mutex::new(luck)))
    }

    pub fn snapshot(&self) -> Luck {
        self.0.lock().expect("luck lock poisoned").clone()
    }

    pub fn deep_clone(&self) -> Self {
        Self::from_luck(self.snapshot())
    }

    /// Draw index `idx` from `stream` mod `n`, lazily appending a CSPRNG `u64` if needed.
    pub fn draw(&self, stream: LuckStream, idx: usize, n: usize) -> usize {
        assert!(n > 0, "chance n must be > 0");
        let mut guard = self.0.lock().expect("luck lock poisoned");
        let vec = guard.stream_mut(stream);
        if idx == vec.len() {
            vec.push(rand_u64());
        }
        (vec[idx] % (n as u64)) as usize
    }

    pub fn len(&self, stream: LuckStream) -> usize {
        self.0
            .lock()
            .expect("luck lock poisoned")
            .stream(stream)
            .len()
    }
}

/// Per-stream cursor into `SharedLuck`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LuckAt {
    pub dice: usize,
    pub steal: usize,
    pub deck: usize,
}

impl LuckAt {
    pub fn get(&self, s: LuckStream) -> usize {
        match s {
            LuckStream::Dice => self.dice,
            LuckStream::Steal => self.steal,
            LuckStream::Deck => self.deck,
        }
    }

    pub fn inc(&mut self, s: LuckStream) {
        match s {
            LuckStream::Dice => self.dice += 1,
            LuckStream::Steal => self.steal += 1,
            LuckStream::Deck => self.deck += 1,
        }
    }
}

/// Player attribution for a log event (single seat or `(thief, victim)` pair for private steals).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EventPlayer {
    Single(usize),
    Pair(usize, usize),
}

/// Human-readable log entry recorded by the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameEvent {
    pub turn: usize,
    pub player: Option<EventPlayer>,
    pub kind: String,
    pub msg: String,
}

/// Game action (wire-compatible with Python action tuples / JSON arrays).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Action {
    Settle(usize),
    Trail(usize),
    Town(usize),
    BuyVenture,
    PlayRanger,
    PlayPathfinder,
    PlayHoard(usize),
    PlayWindfall(usize, usize),
    Roll,
    RollForced(u8),
    Discard([i32; 5]),
    Bandit {
        hex: usize,
        victim: Option<usize>,
    },
    Bank {
        give: usize,
        get: usize,
    },
    Trade {
        partner: usize,
        give: [i32; 5],
        get: [i32; 5],
    },
    End,
    EndFreeTrails,
}

impl Action {
    pub const fn kind(&self) -> &'static str {
        match self {
            Action::Settle(_) => "settle",
            Action::Trail(_) => "trail",
            Action::Town(_) => "town",
            Action::BuyVenture => "buy_venture",
            Action::PlayRanger => "play_ranger",
            Action::PlayPathfinder => "play_pathfinder",
            Action::PlayHoard(_) => "play_hoard",
            Action::PlayWindfall(_, _) => "play_windfall",
            Action::Roll | Action::RollForced(_) => "roll",
            Action::Discard(_) => "discard",
            Action::Bandit { .. } => "bandit",
            Action::Bank { .. } => "bank",
            Action::Trade { .. } => "trade",
            Action::End => "end",
            Action::EndFreeTrails => "end_free_trails",
        }
    }

    pub fn to_json_value(&self) -> Value {
        serde_json::to_value(self).expect("Action serialization never fails")
    }

    pub fn from_json_value(v: &Value) -> Result<Self, String> {
        serde_json::from_value(v.clone()).map_err(|e| e.to_string())
    }
}

impl Serialize for Action {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        match self {
            Action::Settle(v) => {
                let mut seq = serializer.serialize_seq(Some(2))?;
                seq.serialize_element("settle")?;
                seq.serialize_element(v)?;
                seq.end()
            }
            Action::Trail(e) => {
                let mut seq = serializer.serialize_seq(Some(2))?;
                seq.serialize_element("trail")?;
                seq.serialize_element(e)?;
                seq.end()
            }
            Action::Town(v) => {
                let mut seq = serializer.serialize_seq(Some(2))?;
                seq.serialize_element("town")?;
                seq.serialize_element(v)?;
                seq.end()
            }
            Action::BuyVenture => {
                let mut seq = serializer.serialize_seq(Some(1))?;
                seq.serialize_element("buy_venture")?;
                seq.end()
            }
            Action::PlayRanger => {
                let mut seq = serializer.serialize_seq(Some(1))?;
                seq.serialize_element("play_ranger")?;
                seq.end()
            }
            Action::PlayPathfinder => {
                let mut seq = serializer.serialize_seq(Some(1))?;
                seq.serialize_element("play_pathfinder")?;
                seq.end()
            }
            Action::PlayHoard(r) => {
                let mut seq = serializer.serialize_seq(Some(2))?;
                seq.serialize_element("play_hoard")?;
                seq.serialize_element(r)?;
                seq.end()
            }
            Action::PlayWindfall(r1, r2) => {
                let mut seq = serializer.serialize_seq(Some(3))?;
                seq.serialize_element("play_windfall")?;
                seq.serialize_element(r1)?;
                seq.serialize_element(r2)?;
                seq.end()
            }
            Action::Roll => {
                let mut seq = serializer.serialize_seq(Some(1))?;
                seq.serialize_element("roll")?;
                seq.end()
            }
            Action::RollForced(total) => {
                let mut seq = serializer.serialize_seq(Some(2))?;
                seq.serialize_element("roll")?;
                seq.serialize_element(total)?;
                seq.end()
            }
            Action::Discard(counts) => {
                let mut seq = serializer.serialize_seq(Some(2))?;
                seq.serialize_element("discard")?;
                seq.serialize_element(counts)?;
                seq.end()
            }
            Action::Bandit { hex, victim } => {
                let mut seq = serializer.serialize_seq(Some(3))?;
                seq.serialize_element("bandit")?;
                seq.serialize_element(hex)?;
                let v: i64 = victim.map_or(-1, |x| x as i64);
                seq.serialize_element(&v)?;
                seq.end()
            }
            Action::Bank { give, get } => {
                let mut seq = serializer.serialize_seq(Some(3))?;
                seq.serialize_element("bank")?;
                seq.serialize_element(give)?;
                seq.serialize_element(get)?;
                seq.end()
            }
            Action::Trade { partner, give, get } => {
                let mut seq = serializer.serialize_seq(Some(4))?;
                seq.serialize_element("trade")?;
                seq.serialize_element(partner)?;
                seq.serialize_element(give)?;
                seq.serialize_element(get)?;
                seq.end()
            }
            Action::End => {
                let mut seq = serializer.serialize_seq(Some(1))?;
                seq.serialize_element("end")?;
                seq.end()
            }
            Action::EndFreeTrails => {
                let mut seq = serializer.serialize_seq(Some(1))?;
                seq.serialize_element("end_free_trails")?;
                seq.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let arr = Vec::<Value>::deserialize(deserializer)?;
        if arr.is_empty() {
            return Err(de::Error::custom("empty action"));
        }
        let kind = arr[0]
            .as_str()
            .ok_or_else(|| de::Error::custom("action kind must be string"))?;

        let get_usize = |idx: usize| -> Result<usize, D::Error> {
            arr.get(idx)
                .and_then(Value::as_u64)
                .map(|v| v as usize)
                .ok_or_else(|| de::Error::custom(format!("missing/invalid integer arg {idx}")))
        };
        let get_cards = |idx: usize| -> Result<[i32; 5], D::Error> {
            let v = arr
                .get(idx)
                .ok_or_else(|| de::Error::custom(format!("missing card array arg {idx}")))?;
            serde_json::from_value::<[i32; 5]>(v.clone()).map_err(de::Error::custom)
        };

        match kind {
            "settle" => Ok(Action::Settle(get_usize(1)?)),
            "trail" => Ok(Action::Trail(get_usize(1)?)),
            "town" => Ok(Action::Town(get_usize(1)?)),
            "buy_venture" => Ok(Action::BuyVenture),
            "play_ranger" => Ok(Action::PlayRanger),
            "play_pathfinder" => Ok(Action::PlayPathfinder),
            "play_hoard" => Ok(Action::PlayHoard(get_usize(1)?)),
            "play_windfall" => Ok(Action::PlayWindfall(get_usize(1)?, get_usize(2)?)),
            "roll" => {
                if arr.len() == 1 {
                    Ok(Action::Roll)
                } else {
                    let total = arr[1]
                        .as_u64()
                        .and_then(|v| u8::try_from(v).ok())
                        .ok_or_else(|| de::Error::custom("invalid roll total"))?;
                    Ok(Action::RollForced(total))
                }
            }
            "discard" => Ok(Action::Discard(get_cards(1)?)),
            "bandit" => {
                let hex = get_usize(1)?;
                let victim = match arr.get(2) {
                    None => None,
                    Some(v) => {
                        let iv = v
                            .as_i64()
                            .ok_or_else(|| de::Error::custom("invalid bandit victim"))?;
                        if iv == -1 {
                            None
                        } else if iv >= 0 {
                            Some(iv as usize)
                        } else {
                            return Err(de::Error::custom("negative bandit victim"));
                        }
                    }
                };
                Ok(Action::Bandit { hex, victim })
            }
            "bank" => Ok(Action::Bank {
                give: get_usize(1)?,
                get: get_usize(2)?,
            }),
            "trade" => Ok(Action::Trade {
                partner: get_usize(1)?,
                give: get_cards(2)?,
                get: get_cards(3)?,
            }),
            "end" => Ok(Action::End),
            "end_free_trails" => Ok(Action::EndFreeTrails),
            other => Err(de::Error::custom(format!("unknown action {other}"))),
        }
    }
}

/// Configuration options for constructing a [`GameState`].
#[derive(Debug, Clone)]
pub struct GameOptions {
    pub n_players: usize,
    pub seed: Option<Seed>,
    pub board: Option<Arc<Board>>,
    pub names: Option<Vec<String>>,
    pub dice: DiceMode,
    pub layout: Layout,
    pub special_build: Option<bool>,
    pub win_fame: i32,
    pub friendly_bandit: bool,
    /// Hand size above which rolling a 7 triggers a half-hand discard (0 disables 7-discards).
    pub discard_limit: i32,
    /// Optional Harbormaster award (+2 fame for 3+ dock points: 1 per village, 2 per town on a dock).
    pub harbormaster: bool,
    pub luck: Option<SharedLuck>,
}

impl GameOptions {
    pub fn new(n_players: usize) -> Self {
        Self {
            n_players,
            seed: None,
            board: None,
            names: None,
            dice: DiceMode::Random,
            layout: Layout::Random,
            special_build: None,
            win_fame: WIN_FAME,
            friendly_bandit: false,
            discard_limit: DEFAULT_DISCARD_LIMIT,
            harbormaster: false,
            luck: None,
        }
    }

    pub fn seed(mut self, seed: impl Into<Seed>) -> Self {
        self.seed = Some(seed.into());
        self
    }

    pub fn maybe_seed(mut self, seed: Option<Seed>) -> Self {
        self.seed = seed;
        self
    }

    pub fn board(mut self, board: Arc<Board>) -> Self {
        self.board = Some(board);
        self
    }

    pub fn names(mut self, names: Vec<String>) -> Self {
        self.names = Some(names);
        self
    }

    pub fn dice(mut self, dice: DiceMode) -> Self {
        self.dice = dice;
        self
    }

    pub fn layout(mut self, layout: Layout) -> Self {
        self.layout = layout;
        self
    }

    pub fn special_build(mut self, special_build: bool) -> Self {
        self.special_build = Some(special_build);
        self
    }

    pub fn win_fame(mut self, win_fame: i32) -> Self {
        self.win_fame = win_fame;
        self
    }

    pub fn friendly_bandit(mut self, friendly_bandit: bool) -> Self {
        self.friendly_bandit = friendly_bandit;
        self
    }

    pub fn discard_limit(mut self, discard_limit: i32) -> Self {
        self.discard_limit = discard_limit;
        self
    }

    pub fn harbormaster(mut self, harbormaster: bool) -> Self {
        self.harbormaster = harbormaster;
        self
    }

    pub fn luck(mut self, luck: SharedLuck) -> Self {
        self.luck = Some(luck);
        self
    }

    pub fn maybe_luck(mut self, luck: Option<SharedLuck>) -> Self {
        self.luck = luck;
        self
    }
}

/// Complete rules state of a Hexfield game.
#[derive(Debug, Clone)]
pub struct GameState {
    pub board: Arc<Board>,
    pub n: usize,
    pub dice_mode: DiceMode,
    pub dice_bag: Option<Vec<(u8, u8)>>,
    pub special_build: bool,
    pub win_fame: i32,
    pub friendly_bandit: bool,
    pub discard_limit: i32,
    pub harbormaster_on: bool,
    pub special_queue: Vec<usize>,
    pub venture_counts: [usize; 5],
    pub bank_start: i32,
    pub names: Vec<String>,
    pub luck: Option<SharedLuck>,
    pub luck_at: LuckAt,
    pub dice_rng: Option<PyRandom>,
    pub steal_rng: Option<PyRandom>,
    pub deck: Option<Vec<usize>>,
    pub deck_len: usize,
    pub hands: Vec<[i32; 5]>,
    /// Optional floating-point hands used inside AI belief simulations (`sim_view`).
    pub sim_hands: Option<Vec<[f64; 5]>>,
    pub ventures: Vec<[i32; 6]>,
    pub new_ventures: Vec<[i32; 6]>,
    pub rangers: Vec<i32>,
    pub v_owner: Vec<Option<usize>>,
    pub v_level: Vec<u8>,
    pub e_owner: Vec<Option<usize>>,
    pub villages: Vec<Vec<usize>>,
    pub towns: Vec<Vec<usize>>,
    pub trails: Vec<Vec<usize>>,
    pub trail_len: Vec<usize>,
    pub bank: [i32; 5],
    pub bandit: usize,
    pub longest: Option<usize>,
    pub patrol: Option<usize>,
    pub harbormaster: Option<usize>,
    pub setup_order: Vec<usize>,
    pub setup_idx: usize,
    pub last_village: Option<usize>,
    pub current: usize,
    pub phase: Phase,
    pub turn: usize,
    pub venture_played: bool,
    pub discards: BTreeMap<usize, i32>,
    pub bandit_return: Phase,
    pub free_trails: usize,
    pub last_roll: Option<(Option<u8>, Option<u8>, u8)>,
    pub winner: Option<usize>,
    pub sim: bool,
    pub events: Option<Vec<GameEvent>>,
    pub roll_hist: [u32; 13],
    /// `belief[viewer][target][res]`: public card tracker for each viewer.
    pub belief: Option<Vec<Vec<[f64; 5]>>>,
    stolen: Option<(usize, usize)>,
    pub trades_this_turn: usize,
}

impl GameState {
    /// Construct a new game state with the given options.
    pub fn with_options(opts: GameOptions) -> Result<Self, String> {
        let n_players = opts.n_players;
        if !(2..=6).contains(&n_players) {
            return Err("2 to 6 players".to_string());
        }
        if !(MIN_WIN_FAME..=MAX_WIN_FAME).contains(&opts.win_fame) {
            return Err(format!(
                "victory target must be {MIN_WIN_FAME} to {MAX_WIN_FAME} fame"
            ));
        }
        if opts.discard_limit != 0 && !(5..=MAX_DISCARD_LIMIT).contains(&opts.discard_limit) {
            return Err(format!(
                "discard limit must be 0 (off) or 5 to {MAX_DISCARD_LIMIT}"
            ));
        }
        let names = match opts.names {
            Some(ns) => {
                if ns.len() != n_players {
                    return Err(format!(
                        "expected {n_players} player names, got {}",
                        ns.len()
                    ));
                }
                ns
            }
            None => (0..n_players).map(|i| format!("P{i}")).collect(),
        };
        let mut master = match &opts.seed {
            Some(s) => PyRandom::from_seed(s),
            None => PyRandom::from_os(),
        };
        let wide =
            opts.luck.is_some() && opts.seed.as_ref().is_none_or(|s| s.abs_ge_u64(WIDE_SEED));
        let mut draw = || -> Seed {
            if wide {
                master.getrandbits_seed(128)
            } else {
                Seed::from_u64(master.randrange(1usize << 30) as u64)
            }
        };

        let large = n_players >= LARGE_FROM;
        let board = match opts.board {
            Some(b) => b,
            None => Arc::new(Board::new(Some(&draw()), large, opts.layout, wide)),
        };

        let dice_bag = (opts.dice == DiceMode::Balanced).then(Vec::new);
        let special_build = opts.special_build.unwrap_or(large);
        let venture_counts = if large {
            LARGE_VENTURE_DECK_COUNTS
        } else {
            VENTURE_DECK_COUNTS
        };
        let bank_start = if large { LARGE_BANK_START } else { BANK_START };

        let dice_rng = PyRandom::from_seed(&draw());
        let steal_rng = PyRandom::from_seed(&draw());
        let mut deck_rng = PyRandom::from_seed(&draw());

        let mut deck = Vec::new();
        for (t, &c) in venture_counts.iter().enumerate() {
            deck.extend(std::iter::repeat_n(t, c));
        }
        if opts.luck.is_none() {
            deck_rng.shuffle(&mut deck);
        }
        let deck_len = deck.len();

        let v_count = board.vertex_count();
        let e_count = board.edge_count();
        let badlands = board.badlands;

        let mut setup_order = Vec::with_capacity(2 * n_players);
        setup_order.extend(0..n_players);
        setup_order.extend((0..n_players).rev());

        Ok(Self {
            board,
            n: n_players,
            dice_mode: opts.dice,
            dice_bag,
            special_build,
            win_fame: opts.win_fame,
            friendly_bandit: opts.friendly_bandit,
            discard_limit: opts.discard_limit,
            harbormaster_on: opts.harbormaster,
            special_queue: Vec::new(),
            venture_counts,
            bank_start,
            names,
            luck: opts.luck,
            luck_at: LuckAt::default(),
            dice_rng: Some(dice_rng),
            steal_rng: Some(steal_rng),
            deck: Some(deck),
            deck_len,
            hands: vec![[0; 5]; n_players],
            sim_hands: None,
            ventures: vec![[0; 6]; n_players],
            new_ventures: vec![[0; 6]; n_players],
            rangers: vec![0; n_players],
            v_owner: vec![None; v_count],
            v_level: vec![0; v_count],
            e_owner: vec![None; e_count],
            villages: vec![Vec::new(); n_players],
            towns: vec![Vec::new(); n_players],
            trails: vec![Vec::new(); n_players],
            trail_len: vec![0; n_players],
            bank: [bank_start; 5],
            bandit: badlands,
            longest: None,
            patrol: None,
            harbormaster: None,
            setup_order,
            setup_idx: 0,
            last_village: None,
            current: 0,
            phase: Phase::SetupSettle,
            turn: 0,
            venture_played: false,
            discards: BTreeMap::new(),
            bandit_return: Phase::Main,
            free_trails: 0,
            last_roll: None,
            winner: None,
            sim: false,
            events: Some(Vec::new()),
            roll_hist: [0; 13],
            belief: Some(vec![vec![[0.0; 5]; n_players]; n_players]),
            stolen: None,
            trades_this_turn: 0,
        })
    }

    /// Shorthand for a standard seeded game (`GameState(n_players, seed=seed)`).
    pub fn new(n_players: usize, seed: Option<Seed>) -> Result<Self, String> {
        Self::with_options(GameOptions::new(n_players).maybe_seed(seed))
    }

    // ------------------------------------------------------------------ clones

    /// Fast clone for AI simulations (strips events, beliefs, deck order, RNGs, and Luck).
    pub fn clone_sim(&self) -> Self {
        Self {
            board: Arc::clone(&self.board),
            n: self.n,
            dice_mode: self.dice_mode,
            dice_bag: self.dice_bag.clone(),
            special_build: self.special_build,
            win_fame: self.win_fame,
            friendly_bandit: self.friendly_bandit,
            discard_limit: self.discard_limit,
            harbormaster_on: self.harbormaster_on,
            special_queue: self.special_queue.clone(),
            venture_counts: self.venture_counts,
            bank_start: self.bank_start,
            names: self.names.clone(),
            luck: None,
            luck_at: self.luck_at,
            dice_rng: None,
            steal_rng: None,
            deck: None,
            deck_len: self.deck_size(),
            hands: self.hands.clone(),
            sim_hands: self.sim_hands.clone(),
            ventures: self.ventures.clone(),
            new_ventures: self.new_ventures.clone(),
            rangers: self.rangers.clone(),
            v_owner: self.v_owner.clone(),
            v_level: self.v_level.clone(),
            e_owner: self.e_owner.clone(),
            villages: self.villages.clone(),
            towns: self.towns.clone(),
            trails: self.trails.clone(),
            trail_len: self.trail_len.clone(),
            bank: self.bank,
            bandit: self.bandit,
            longest: self.longest,
            patrol: self.patrol,
            harbormaster: self.harbormaster,
            setup_order: self.setup_order.clone(),
            setup_idx: self.setup_idx,
            last_village: self.last_village,
            current: self.current,
            phase: self.phase,
            turn: self.turn,
            venture_played: self.venture_played,
            discards: self.discards.clone(),
            bandit_return: self.bandit_return,
            free_trails: self.free_trails,
            last_roll: self.last_roll,
            winner: self.winner,
            sim: true,
            events: None,
            roll_hist: self.roll_hist,
            belief: None,
            stolen: None,
            trades_this_turn: self.trades_this_turn,
        }
    }

    /// Full clone for undo/rollback (preserves events, beliefs, deck, RNGs, and shares `Luck`).
    pub fn clone_full(&self) -> Self {
        self.clone()
    }

    /// Simulation copy of `self` as `viewer` sees it: opponents' hands are replaced by
    /// `belief[viewer]` (floating-point) and opponents' ventures are masked to `UNKNOWN_VENTURE`.
    pub fn sim_view(&self, viewer: usize) -> Self {
        let mut t = self.clone_sim();
        let mut sh: Vec<[f64; 5]> = (0..self.n)
            .map(|q| {
                if q != viewer
                    && let Some(ref b) = self.belief
                {
                    return b[viewer][q];
                }
                self.hand_f64(q)
            })
            .collect();
        // Ensure viewer's row matches exact hand (preserving existing sim_hands when re-viewing).
        sh[viewer] = self.hand_f64(viewer);
        t.sim_hands = Some(sh);
        for q in 0..self.n {
            if q == viewer {
                continue;
            }
            let n_v: i32 = t.ventures[q].iter().sum();
            t.ventures[q] = [0; 6];
            t.ventures[q][UNKNOWN_VENTURE] = n_v;
            let n_nv: i32 = t.new_ventures[q].iter().sum();
            t.new_ventures[q] = [0; 6];
            t.new_ventures[q][UNKNOWN_VENTURE] = n_nv;
        }
        t
    }

    /// Floor `viewer`'s belief (and any `sim_hands`) for `partner` to at least `get` when
    /// reviewing a completed player trade, since accepting the trade proved `partner` held those
    /// cards.
    pub fn floor_trade_belief(&mut self, viewer: usize, a: &Action) {
        let Action::Trade { partner, get, .. } = *a else {
            return;
        };
        if let Some(ref mut belief) = self.belief
            && viewer < belief.len()
            && partner < belief[viewer].len()
        {
            let b = &mut belief[viewer][partner];
            for r in 0..NUM_RESOURCES {
                b[r] = b[r].max(f64::from(get[r]));
            }
        }
        if let Some(ref mut sh) = self.sim_hands
            && partner < sh.len()
        {
            for r in 0..NUM_RESOURCES {
                sh[partner][r] = sh[partner][r].max(f64::from(get[r]));
            }
        }
    }

    pub fn deck_size(&self) -> usize {
        self.deck.as_ref().map_or(self.deck_len, Vec::len)
    }

    /// Uniform pick in `0..n` from the named `Luck` stream.
    pub fn chance(&mut self, stream: LuckStream, n: usize) -> usize {
        let luck = self
            .luck
            .as_ref()
            .expect("chance() called on a GameState without Luck");
        let idx = self.luck_at.get(stream);
        let val = luck.draw(stream, idx, n);
        self.luck_at.inc(stream);
        val
    }

    // ----------------------------------------------------------------- helpers

    pub fn log(&mut self, msg: impl Into<String>, kind: &str, player: Option<EventPlayer>) {
        if let Some(ref mut ev) = self.events {
            ev.push(GameEvent {
                turn: self.turn,
                player,
                kind: kind.to_string(),
                msg: msg.into(),
            });
        }
    }

    /// The player who must make the next decision.
    pub fn actor(&self) -> usize {
        match self.phase {
            Phase::Discard => {
                for i in 0..self.n {
                    let p = (self.current + i) % self.n;
                    if self.discards.get(&p).copied().unwrap_or(0) > 0 {
                        return p;
                    }
                }
                self.current
            }
            Phase::SetupSettle | Phase::SetupTrail => self.setup_order[self.setup_idx],
            Phase::Special => self.special_queue[0],
            _ => self.current,
        }
    }

    pub fn hand_size(&self, p: usize) -> i32 {
        self.hands[p].iter().sum()
    }

    /// Floating-point hand (uses belief-substituted `sim_hands` when present).
    pub fn hand_f64(&self, p: usize) -> [f64; 5] {
        match self.sim_hands {
            Some(ref sh) => sh[p],
            None => self.hands[p].map(|x| x as f64),
        }
    }

    pub fn hand_size_f64(&self, p: usize) -> f64 {
        self.hand_f64(p).iter().sum()
    }

    pub fn venture_count(&self, p: usize) -> i32 {
        self.ventures[p].iter().sum::<i32>() + self.new_ventures[p].iter().sum::<i32>()
    }

    pub fn landmarks(&self, p: usize) -> i32 {
        self.ventures[p][LANDMARK] + self.new_ventures[p][LANDMARK]
    }

    pub fn dock_points(&self, p: usize) -> usize {
        self.villages[p]
            .iter()
            .filter(|&&v| self.board.vertex_dock[v].is_some())
            .count()
            + 2 * self.towns[p]
                .iter()
                .filter(|&&v| self.board.vertex_dock[v].is_some())
                .count()
    }

    pub fn update_harbormaster(&mut self, p: usize) {
        if !self.harbormaster_on {
            return;
        }
        let dp = self.dock_points(p);
        if dp < 3 {
            return;
        }
        let cur_best = self.harbormaster.map_or(0, |h| self.dock_points(h));
        if self.harbormaster != Some(p) && dp > cur_best {
            self.harbormaster = Some(p);
            let msg = format!("{} takes Harbormaster ({dp} dock pts)", self.names[p]);
            self.log(msg, "award", Some(EventPlayer::Single(p)));
        }
    }

    pub fn public_fame(&self, p: usize) -> i32 {
        let mut fame = (self.villages[p].len() + 2 * self.towns[p].len()) as i32;
        if self.longest == Some(p) {
            fame += 2;
        }
        if self.patrol == Some(p) {
            fame += 2;
        }
        if self.harbormaster == Some(p) {
            fame += 2;
        }
        fame
    }

    pub fn fame(&self, p: usize) -> i32 {
        self.public_fame(p) + self.landmarks(p)
    }

    pub fn round(&self) -> usize {
        if self.turn > 0 {
            (self.turn - 1) / self.n + 1
        } else {
            0
        }
    }

    pub fn can_afford(&self, p: usize, cost: &[i32; 5]) -> bool {
        if let Some(ref sh) = self.sim_hands {
            (0..NUM_RESOURCES).all(|i| sh[p][i] >= cost[i] as f64)
        } else {
            (0..NUM_RESOURCES).all(|i| self.hands[p][i] >= cost[i])
        }
    }

    pub fn pay(&mut self, p: usize, cost: &[i32; 5]) {
        for (i, &c) in cost.iter().enumerate() {
            self.hands[p][i] -= c;
            self.bank[i] += c;
            if let Some(ref mut sh) = self.sim_hands {
                sh[p][i] -= c as f64;
            }
        }
    }

    pub fn trade_ratio(&self, p: usize, r: usize) -> i32 {
        let mut best = 4;
        for &v in self.villages[p].iter().chain(self.towns[p].iter()) {
            match self.board.vertex_dock[v] {
                Some(DockKind::Resource(dr)) if dr == r => return 2,
                Some(DockKind::Any) => best = 3,
                _ => {}
            }
        }
        best
    }

    pub fn ratios(&self, p: usize) -> [i32; 5] {
        [
            self.trade_ratio(p, 0),
            self.trade_ratio(p, 1),
            self.trade_ratio(p, 2),
            self.trade_ratio(p, 3),
            self.trade_ratio(p, 4),
        ]
    }

    // --------------------------------------------------------- placement rules

    /// Unoccupied and satisfies the distance rule.
    pub fn vertex_free(&self, v: usize) -> bool {
        self.v_owner[v].is_none()
            && self.board.vertex_neighbors[v]
                .iter()
                .all(|&w| self.v_owner[w].is_none())
    }

    pub fn touches_own_trail(&self, p: usize, v: usize) -> bool {
        self.board.vertex_edges[v]
            .iter()
            .any(|&e| self.e_owner[e] == Some(p))
    }

    pub fn legal_villages(&self, p: usize, setup: bool) -> Vec<usize> {
        if self.villages[p].len() >= MAX_VILLAGES {
            return Vec::new();
        }
        (0..self.board.vertex_count())
            .filter(|&v| self.vertex_free(v) && (setup || self.touches_own_trail(p, v)))
            .collect()
    }

    pub fn legal_trails(&self, p: usize) -> Vec<usize> {
        if self.trails[p].len() >= MAX_TRAILS {
            return Vec::new();
        }
        let b = &self.board;
        let mut out = Vec::new();
        for e in 0..b.edge_count() {
            if self.e_owner[e].is_some() {
                continue;
            }
            let (va, vb) = b.edge_vertices[e];
            for v in [va, vb] {
                match self.v_owner[v] {
                    Some(o) if o == p => {
                        out.push(e);
                        break;
                    }
                    None => {
                        if b.vertex_edges[v]
                            .iter()
                            .any(|&x| x != e && self.e_owner[x] == Some(p))
                        {
                            out.push(e);
                            break;
                        }
                    }
                    Some(_) => {}
                }
            }
        }
        out
    }

    pub fn legal_setup_trails(&self, _p: usize) -> Vec<usize> {
        let Some(v) = self.last_village else {
            return Vec::new();
        };
        self.board.vertex_edges[v]
            .iter()
            .copied()
            .filter(|&e| self.e_owner[e].is_none())
            .collect()
    }

    pub fn legal_towns(&self, p: usize) -> Vec<usize> {
        if self.towns[p].len() >= MAX_TOWNS {
            return Vec::new();
        }
        self.villages[p].clone()
    }

    pub fn bandit_protected(&self, o: usize) -> bool {
        self.friendly_bandit && self.public_fame(o) <= FRIENDLY_BANDIT_MAX_FAME
    }

    pub fn hex_hits_protected(&self, p: usize, h: usize) -> bool {
        if !self.friendly_bandit {
            return false;
        }
        self.board.hex_vertices[h]
            .iter()
            .any(|&v| self.v_owner[v].is_some_and(|o| o != p && self.bandit_protected(o)))
    }

    /// Hexes the bandit may legally move to (respects Friendly Bandit with deadlock fallback).
    pub fn legal_bandit_hexes(&self, p: usize) -> Vec<usize> {
        let mut hexes: Vec<usize> = (0..self.board.hex_count())
            .filter(|&h| h != self.bandit && !self.hex_hits_protected(p, h))
            .collect();
        if hexes.is_empty() {
            hexes = (0..self.board.hex_count())
                .filter(|&h| h != self.bandit)
                .collect();
        }
        hexes
    }

    pub fn bandit_targets(&self, p: usize, h: usize) -> Vec<usize> {
        let mut vics = BTreeSet::new();
        for &v in &self.board.hex_vertices[h] {
            if let Some(o) = self.v_owner[v]
                && o != p
                && !self.bandit_protected(o)
                && self.hand_size_f64(o) > 0.0
            {
                vics.insert(o);
            }
        }
        vics.into_iter().collect()
    }

    fn bank_has_pair(&self, r1: usize, r2: usize) -> bool {
        if r1 >= NUM_RESOURCES || r2 >= NUM_RESOURCES {
            return false;
        }
        self.bank[r1] > i32::from(r1 == r2) && self.bank[r2] >= 1
    }

    pub fn playable(&self, p: usize, card: usize) -> bool {
        !self.venture_played && card != LANDMARK && card < 5 && self.ventures[p][card] > 0
    }

    // --------------------------------------------------------------- legality

    /// Enumerate legal actions (discards excluded - they are combinatorial).
    pub fn legal_actions(&self, include_trades: bool) -> Vec<Action> {
        let p = self.actor();
        match self.phase {
            Phase::SetupSettle => self
                .legal_villages(p, true)
                .into_iter()
                .map(Action::Settle)
                .collect(),
            Phase::SetupTrail => self
                .legal_setup_trails(p)
                .into_iter()
                .map(Action::Trail)
                .collect(),
            Phase::Bandit => {
                let mut acts = Vec::new();
                for h in self.legal_bandit_hexes(p) {
                    let vics = self.bandit_targets(p, h);
                    if vics.is_empty() {
                        acts.push(Action::Bandit {
                            hex: h,
                            victim: None,
                        });
                    } else {
                        for v in vics {
                            acts.push(Action::Bandit {
                                hex: h,
                                victim: Some(v),
                            });
                        }
                    }
                }
                acts
            }
            Phase::FreeTrails => {
                let acts: Vec<Action> = self
                    .legal_trails(p)
                    .into_iter()
                    .map(Action::Trail)
                    .collect();
                if acts.is_empty() {
                    vec![Action::EndFreeTrails]
                } else {
                    acts
                }
            }
            Phase::Discard | Phase::Over => Vec::new(),
            Phase::PreRoll => {
                let mut acts = self.venture_actions(p);
                acts.push(Action::Roll);
                acts
            }
            Phase::Main | Phase::Special => {
                let mut acts = if self.phase == Phase::Special {
                    Vec::new()
                } else {
                    self.venture_actions(p)
                };
                if self.can_afford(p, &COST_VILLAGE) {
                    acts.extend(
                        self.legal_villages(p, false)
                            .into_iter()
                            .map(Action::Settle),
                    );
                }
                if self.can_afford(p, &COST_TOWN) {
                    acts.extend(self.legal_towns(p).into_iter().map(Action::Town));
                }
                if self.can_afford(p, &COST_TRAIL) {
                    acts.extend(self.legal_trails(p).into_iter().map(Action::Trail));
                }
                if self.can_afford(p, &COST_VENTURE) && self.deck_size() > 0 {
                    acts.push(Action::BuyVenture);
                }
                if include_trades && self.phase == Phase::Main {
                    let h = self.hand_f64(p);
                    for (give, &have) in h.iter().enumerate() {
                        let ratio = self.trade_ratio(p, give);
                        if have >= ratio as f64 {
                            for (get, &avail) in self.bank.iter().enumerate() {
                                if get != give && avail > 0 {
                                    acts.push(Action::Bank { give, get });
                                }
                            }
                        }
                    }
                }
                acts.push(Action::End);
                acts
            }
        }
    }

    fn venture_actions(&self, p: usize) -> Vec<Action> {
        let mut acts = Vec::new();
        if self.venture_played {
            return acts;
        }
        let d = &self.ventures[p];
        if d[RANGER] > 0 {
            acts.push(Action::PlayRanger);
        }
        if d[PATHFINDER] > 0 && !self.legal_trails(p).is_empty() {
            acts.push(Action::PlayPathfinder);
        }
        if d[HOARD] > 0 {
            for r in 0..NUM_RESOURCES {
                acts.push(Action::PlayHoard(r));
            }
        }
        if d[WINDFALL] > 0 {
            for a in 0..NUM_RESOURCES {
                for b in a..NUM_RESOURCES {
                    if self.bank_has_pair(a, b) {
                        acts.push(Action::PlayWindfall(a, b));
                    }
                }
            }
        }
        acts
    }

    // ------------------------------------------------------------------ apply

    pub fn apply(&mut self, action: &Action) -> Result<(), IllegalAction> {
        let p = self.actor();
        if self.sim {
            self.dispatch(p, action)?;
        } else {
            let before = self.hands.clone();
            self.stolen = None;
            self.dispatch(p, action)?;
            self.track_belief(&before);
        }
        if self.phase == Phase::Special && !matches!(action, Action::End) {
            self.special_next();
        }
        if self.phase != Phase::Over && p == self.current && !self.phase.is_setup() {
            self.check_win(p);
        }
        Ok(())
    }

    fn dispatch(&mut self, p: usize, action: &Action) -> Result<(), IllegalAction> {
        match *action {
            Action::Settle(v) => self.do_settle(p, v),
            Action::Trail(e) => self.do_trail(p, e),
            Action::Town(v) => self.do_town(p, v),
            Action::BuyVenture => self.do_buy_venture(p),
            Action::PlayRanger => self.do_play_ranger(p),
            Action::PlayPathfinder => self.do_play_pathfinder(p),
            Action::PlayHoard(r) => self.do_play_hoard(p, r),
            Action::PlayWindfall(r1, r2) => self.do_play_windfall(p, r1, r2),
            Action::Roll => self.do_roll(p, None),
            Action::RollForced(total) => self.do_roll(p, Some(total)),
            Action::Discard(counts) => self.do_discard(p, counts),
            Action::Bandit { hex, victim } => self.do_bandit(p, hex, victim),
            Action::Bank { give, get } => self.do_bank(p, give, get),
            Action::Trade { partner, give, get } => self.do_trade(p, partner, give, get),
            Action::End => self.do_end(p),
            Action::EndFreeTrails => self.do_end_free_trails(p),
        }
    }

    fn track_belief(&mut self, before: &[[i32; 5]]) {
        let Some(ref mut belief) = self.belief else {
            return;
        };
        let n = self.n;
        let mut delta = vec![[0i32; 5]; n];
        for q in 0..n {
            for r in 0..NUM_RESOURCES {
                delta[q][r] = self.hands[q][r] - before[q][r];
            }
        }
        let steal = self.stolen;
        for (v, row) in belief.iter_mut().enumerate().take(n) {
            for q in 0..n {
                if q == v {
                    row[q] = self.hands[q].map(|x| x as f64);
                    continue;
                }
                if let Some((thief, victim)) = steal
                    && v != thief
                    && v != victim
                    && (q == thief || q == victim)
                {
                    continue; // bystander didn't see which card moved
                }
                for r in 0..NUM_RESOURCES {
                    row[q][r] += delta[q][r] as f64;
                }
            }
            if let Some((thief, victim)) = steal
                && v != thief
                && v != victim
            {
                let tot: f64 = row[victim].iter().sum();
                let frac = if tot > 0.0 {
                    row[victim].map(|x| x / tot)
                } else {
                    [0.2; 5]
                };
                for r in 0..NUM_RESOURCES {
                    row[victim][r] -= frac[r];
                    row[thief][r] += frac[r];
                }
            }
            for q in 0..n {
                if q != v {
                    let total = self.hands[q].iter().sum::<i32>();
                    Self::normalise_belief(&mut row[q], total);
                }
            }
        }
    }

    fn normalise_belief(b: &mut [f64; 5], total: i32) {
        for x in b.iter_mut() {
            if *x < 1e-9 {
                *x = 0.0;
            }
        }
        let s: f64 = b.iter().sum();
        let total_f = total as f64;
        if total == 0 {
            *b = [0.0; 5];
        } else if s <= 0.0 {
            *b = [total_f / 5.0; 5];
        } else if (s - total_f).abs() > 1e-9 {
            let k = total_f / s;
            for x in b.iter_mut() {
                *x *= k;
            }
        }
    }

    fn check_win(&mut self, p: usize) {
        if self.fame(p) >= self.win_fame {
            self.winner = Some(p);
            self.phase = Phase::Over;
            let msg = format!("{} WINS with {} fame!", self.names[p], self.fame(p));
            self.log(msg, "win", Some(EventPlayer::Single(p)));
        }
    }

    // ------------------------------------------------------ setup + building

    fn do_settle(&mut self, p: usize, v: usize) -> Result<(), IllegalAction> {
        if v >= self.board.vertex_count() {
            return Err(IllegalAction::new(format!("there is no vertex {v}")));
        }
        let setup = self.phase == Phase::SetupSettle;
        if setup {
            if !self.vertex_free(v) {
                return Err(IllegalAction::new("spot not available (distance rule)"));
            }
        } else {
            if !matches!(self.phase, Phase::Main | Phase::Special) {
                return Err(IllegalAction::new("can only build during your main phase"));
            }
            if !self.legal_villages(p, false).contains(&v) {
                return Err(IllegalAction::new(
                    "not a legal village spot (needs your trail + distance rule)",
                ));
            }
            if !self.can_afford(p, &COST_VILLAGE) {
                return Err(IllegalAction::new(
                    "can't afford a village (timber, clay, wool, grain)",
                ));
            }
            self.pay(p, &COST_VILLAGE);
        }
        self.v_owner[v] = Some(p);
        self.v_level[v] = 1;
        self.villages[p].push(v);
        let msg = format!("{} builds a village at {v}", self.names[p]);
        self.log(msg, "build", Some(EventPlayer::Single(p)));
        if setup {
            self.last_village = Some(v);
            if self.setup_idx >= self.n {
                let mut got = Vec::new();
                for &h in &self.board.vertex_hexes[v] {
                    let r = self.board.hex_resource[h];
                    if r != BADLANDS && self.bank[r] > 0 {
                        self.hands[p][r] += 1;
                        self.bank[r] -= 1;
                        if let Some(ref mut sh) = self.sim_hands {
                            sh[p][r] += 1.0;
                        }
                        got.push(RES_NAMES[r]);
                    }
                }
                if !got.is_empty() {
                    let msg = format!("{} collects {}", self.names[p], got.join(", "));
                    self.log(msg, "produce", Some(EventPlayer::Single(p)));
                }
            }
            self.phase = Phase::SetupTrail;
        } else {
            self.update_longest();
        }
        self.update_harbormaster(p);
        Ok(())
    }

    fn do_trail(&mut self, p: usize, e: usize) -> Result<(), IllegalAction> {
        if e >= self.board.edge_count() {
            return Err(IllegalAction::new(format!("there is no edge {e}")));
        }
        if self.e_owner[e].is_some() {
            return Err(IllegalAction::new("edge already has a trail"));
        }
        match self.phase {
            Phase::SetupTrail => {
                if !self.legal_setup_trails(p).contains(&e) {
                    return Err(IllegalAction::new(
                        "setup trail must touch the village you just placed",
                    ));
                }
            }
            Phase::FreeTrails | Phase::Main | Phase::Special => {
                if !self.legal_trails(p).contains(&e) {
                    return Err(IllegalAction::new("trail must connect to your network"));
                }
                if self.phase != Phase::FreeTrails {
                    if !self.can_afford(p, &COST_TRAIL) {
                        return Err(IllegalAction::new("can't afford a trail (timber, clay)"));
                    }
                    self.pay(p, &COST_TRAIL);
                }
            }
            _ => return Err(IllegalAction::new("can't build a trail now")),
        }
        self.e_owner[e] = Some(p);
        self.trails[p].push(e);
        let msg = format!("{} builds a trail at {e}", self.names[p]);
        self.log(msg, "build", Some(EventPlayer::Single(p)));
        self.update_longest();
        if self.phase == Phase::SetupTrail {
            self.setup_idx += 1;
            if self.setup_idx >= self.setup_order.len() {
                self.phase = Phase::PreRoll;
                self.current = 0;
                self.turn = 1;
                let msg = format!("Setup complete. {} starts.", self.names[0]);
                self.log(msg, "turn", None);
            } else {
                self.phase = Phase::SetupSettle;
            }
        } else if self.phase == Phase::FreeTrails {
            self.free_trails = self.free_trails.saturating_sub(1);
            if self.free_trails == 0 || self.legal_trails(p).is_empty() {
                self.phase = self.bandit_return;
            }
        }
        Ok(())
    }

    fn do_end_free_trails(&mut self, _p: usize) -> Result<(), IllegalAction> {
        if self.phase != Phase::FreeTrails {
            return Err(IllegalAction::new("not building free trails"));
        }
        self.phase = self.bandit_return;
        Ok(())
    }

    fn do_town(&mut self, p: usize, v: usize) -> Result<(), IllegalAction> {
        if !matches!(self.phase, Phase::Main | Phase::Special) {
            return Err(IllegalAction::new("can only build during your main phase"));
        }
        let Some(pos) = self.villages[p].iter().position(|&x| x == v) else {
            return Err(IllegalAction::new("towns upgrade one of your villages"));
        };
        if self.towns[p].len() >= MAX_TOWNS {
            return Err(IllegalAction::new("no towns left"));
        }
        if !self.can_afford(p, &COST_TOWN) {
            return Err(IllegalAction::new("can't afford a town (2 grain, 3 stone)"));
        }
        self.pay(p, &COST_TOWN);
        self.villages[p].remove(pos);
        self.towns[p].push(v);
        self.v_level[v] = 2;
        let msg = format!("{} upgrades {v} to a town", self.names[p]);
        self.log(msg, "build", Some(EventPlayer::Single(p)));
        self.update_harbormaster(p);
        Ok(())
    }

    fn do_buy_venture(&mut self, p: usize) -> Result<(), IllegalAction> {
        if !matches!(self.phase, Phase::Main | Phase::Special) {
            return Err(IllegalAction::new("buy during your main phase"));
        }
        if !self.can_afford(p, &COST_VENTURE) {
            return Err(IllegalAction::new(
                "can't afford a venture (wool, grain, stone)",
            ));
        }
        if self.deck_size() == 0 {
            return Err(IllegalAction::new("venture deck is empty"));
        }
        self.pay(p, &COST_VENTURE);
        if self.sim {
            self.deck_len -= 1;
            self.new_ventures[p][UNKNOWN_VENTURE] += 1;
        } else {
            let card = if self.luck.is_some() {
                let len = self.deck.as_ref().unwrap().len();
                let idx = self.chance(LuckStream::Deck, len);
                self.deck.as_mut().unwrap().remove(idx)
            } else {
                self.deck.as_mut().unwrap().pop().unwrap()
            };
            self.new_ventures[p][card] += 1;
            let msg = format!("{} buys a venture", self.names[p]);
            self.log(msg, "venture", Some(EventPlayer::Single(p)));
            let pmsg = format!("(you drew: {})", VENTURE_NAMES[card]);
            self.log(pmsg, "private", Some(EventPlayer::Single(p)));
        }
        Ok(())
    }

    // ------------------------------------------------------------------- dice

    fn do_roll(&mut self, p: usize, forced: Option<u8>) -> Result<(), IllegalAction> {
        if self.phase != Phase::PreRoll {
            return Err(IllegalAction::new("already rolled"));
        }
        let (d1, d2, total) = if let Some(tot) = forced {
            if !(2..=12).contains(&tot) {
                return Err(IllegalAction::new(format!("invalid roll total {tot}")));
            }
            (None, None, tot)
        } else if self.dice_bag.is_some() && self.luck.is_some() {
            if self.dice_bag.as_ref().unwrap().len() < BALANCED_RESHUFFLE {
                let mut bag = Vec::with_capacity(36);
                for a in 1..=6u8 {
                    for b in 1..=6u8 {
                        bag.push((a, b));
                    }
                }
                self.dice_bag = Some(bag);
            }
            let len = self.dice_bag.as_ref().unwrap().len();
            let idx = self.chance(LuckStream::Dice, len);
            let (a, b) = self.dice_bag.as_mut().unwrap().remove(idx);
            (Some(a), Some(b), a + b)
        } else if self.luck.is_some() {
            let a = (1 + self.chance(LuckStream::Dice, 6)) as u8;
            let b = (1 + self.chance(LuckStream::Dice, 6)) as u8;
            (Some(a), Some(b), a + b)
        } else if let (Some(bag), Some(rng)) = (self.dice_bag.as_mut(), self.dice_rng.as_mut()) {
            if bag.len() < BALANCED_RESHUFFLE {
                bag.clear();
                for a in 1..=6u8 {
                    for b in 1..=6u8 {
                        bag.push((a, b));
                    }
                }
                rng.shuffle(bag);
            }
            let (a, b) = bag.pop().unwrap();
            (Some(a), Some(b), a + b)
        } else {
            let (a, b) = if let Some(ref mut rng) = self.dice_rng {
                (rng.randint(1, 6) as u8, rng.randint(1, 6) as u8)
            } else {
                let mut rng = PyRandom::from_os();
                (rng.randint(1, 6) as u8, rng.randint(1, 6) as u8)
            };
            (Some(a), Some(b), a + b)
        };

        self.last_roll = Some((d1, d2, total));
        self.roll_hist[total as usize] += 1;
        let msg = format!("{} rolls {total}", self.names[p]);
        self.log(msg, "roll", Some(EventPlayer::Single(p)));

        if total == 7 {
            self.discards.clear();
            if self.discard_limit > 0 {
                for q in 0..self.n {
                    let hs = self.hand_size(q);
                    if hs > self.discard_limit {
                        self.discards.insert(q, hs / 2);
                    }
                }
            }
            self.bandit_return = Phase::Main;
            self.phase = if self.discards.is_empty() {
                Phase::Bandit
            } else {
                Phase::Discard
            };
        } else {
            self.produce(total);
            self.phase = Phase::Main;
        }
        Ok(())
    }

    fn produce(&mut self, total: u8) {
        let mut gains = vec![[0i32; 5]; self.n];
        for h in 0..self.board.hex_count() {
            if self.board.hex_number[h] != total || h == self.bandit {
                continue;
            }
            let r = self.board.hex_resource[h];
            if r == BADLANDS {
                continue;
            }
            for &v in &self.board.hex_vertices[h] {
                if let Some(o) = self.v_owner[v] {
                    gains[o][r] += self.v_level[v] as i32;
                }
            }
        }
        for r in 0..NUM_RESOURCES {
            let want: i32 = gains.iter().map(|g| g[r]).sum();
            if want == 0 {
                continue;
            }
            if want > self.bank[r] {
                let takers: Vec<usize> = (0..self.n).filter(|&q| gains[q][r] > 0).collect();
                if takers.len() == 1 {
                    gains[takers[0]][r] = self.bank[r];
                } else {
                    for q in takers {
                        gains[q][r] = 0;
                    }
                    let msg = format!("Bank is short of {} - nobody receives it", RES_NAMES[r]);
                    self.log(msg, "info", None);
                }
            }
            for q in 0..self.n {
                let g = gains[q][r];
                self.hands[q][r] += g;
                self.bank[r] -= g;
                if let Some(ref mut sh) = self.sim_hands {
                    sh[q][r] += g as f64;
                }
            }
        }
        for (q, g) in gains.iter().enumerate() {
            if g.iter().any(|&x| x > 0) {
                let parts: Vec<String> = (0..NUM_RESOURCES)
                    .filter(|&r| g[r] > 0)
                    .map(|r| format!("{} {}", g[r], RES_NAMES[r]))
                    .collect();
                let msg = format!("{} receives {}", self.names[q], parts.join(", "));
                self.log(msg, "produce", Some(EventPlayer::Single(q)));
            }
        }
    }

    fn do_discard(&mut self, p: usize, counts: [i32; 5]) -> Result<(), IllegalAction> {
        let owed = self.discards.get(&p).copied().unwrap_or(0);
        if self.phase != Phase::Discard || owed == 0 {
            return Err(IllegalAction::new("no discard owed"));
        }
        if counts.iter().map(|&c| i64::from(c)).sum::<i64>() != i64::from(owed) {
            return Err(IllegalAction::new(format!(
                "must discard exactly {owed} cards"
            )));
        }
        if (0..NUM_RESOURCES).any(|i| counts[i] < 0 || counts[i] > self.hands[p][i]) {
            return Err(IllegalAction::new("you don't have those cards"));
        }
        self.pay(p, &counts);
        self.discards.remove(&p);
        let parts: Vec<String> = (0..NUM_RESOURCES)
            .filter(|&r| counts[r] > 0)
            .map(|r| format!("{} {}", counts[r], RES_NAMES[r]))
            .collect();
        let msg = format!("{} discards {}", self.names[p], parts.join(", "));
        self.log(msg, "discard", Some(EventPlayer::Single(p)));
        if self.discards.is_empty() {
            self.phase = Phase::Bandit;
        }
        Ok(())
    }

    fn do_bandit(
        &mut self,
        p: usize,
        h: usize,
        victim: Option<usize>,
    ) -> Result<(), IllegalAction> {
        if self.phase != Phase::Bandit {
            return Err(IllegalAction::new("not moving the bandit now"));
        }
        if h >= self.board.hex_count() {
            return Err(IllegalAction::new(format!("there is no hex {h}")));
        }
        if h == self.bandit {
            return Err(IllegalAction::new("bandit must move to a different hex"));
        }
        if !self.legal_bandit_hexes(p).contains(&h) {
            return Err(IllegalAction::new(
                "friendly bandit protects players with 2 or fewer fame",
            ));
        }
        let vics = self.bandit_targets(p, h);
        if vics.is_empty() {
            if victim.is_some() {
                return Err(IllegalAction::new("no player to steal from on that hex"));
            }
        } else if !victim.is_some_and(|v| vics.contains(&v)) {
            return Err(IllegalAction::new(
                "must steal from a player adjacent to that hex",
            ));
        }
        self.bandit = h;
        let msg = format!(
            "{} moves the bandit to {}",
            self.names[p],
            self.board.hex_label(h)
        );
        self.log(msg, "bandit", Some(EventPlayer::Single(p)));
        if let Some(v) = victim {
            self.steal(p, v);
        }
        self.phase = self.bandit_return;
        Ok(())
    }

    /// Steal one random card from `victim` to `p` (public for direct testing).
    pub fn steal(&mut self, p: usize, victim: usize) {
        if self.sim {
            let hand = self.hand_f64(victim);
            let tot: f64 = hand.iter().sum();
            if tot <= 0.0 {
                return;
            }
            // Deterministic expectation proxy: victim's most common card (first on tie).
            let mut best_r = 0;
            for r in 1..NUM_RESOURCES {
                if hand[r] > hand[best_r] {
                    best_r = r;
                }
            }
            self.hands[victim][best_r] -= 1;
            self.hands[p][best_r] += 1;
            if let Some(ref mut sh) = self.sim_hands {
                sh[victim][best_r] -= 1.0;
                sh[p][best_r] += 1.0;
            }
            self.stolen = Some((p, victim));
            return;
        }
        let tot: i32 = self.hands[victim].iter().sum();
        if tot <= 0 {
            return;
        }
        let mut k = if self.luck.is_some() {
            self.chance(LuckStream::Steal, tot as usize) as i32
        } else {
            self.steal_rng
                .as_mut()
                .expect("steal_rng missing")
                .randrange(tot as usize) as i32
        };
        let mut r = 0;
        while k >= self.hands[victim][r] {
            k -= self.hands[victim][r];
            r += 1;
        }
        self.hands[victim][r] -= 1;
        self.hands[p][r] += 1;
        self.stolen = Some((p, victim));
        let msg = format!(
            "{} steals a card from {}",
            self.names[p], self.names[victim]
        );
        self.log(msg, "steal", Some(EventPlayer::Single(p)));
        let pmsg = format!(
            "({} stole {} from {})",
            self.names[p], RES_NAMES[r], self.names[victim]
        );
        self.log(pmsg, "private_steal", Some(EventPlayer::Pair(p, victim)));
    }

    // --------------------------------------------------------------- ventures

    fn start_venture(&mut self, p: usize, card: usize) -> Result<(), IllegalAction> {
        if !matches!(self.phase, Phase::PreRoll | Phase::Main) {
            return Err(IllegalAction::new("can't play ventures now"));
        }
        if self.venture_played {
            return Err(IllegalAction::new("only one venture per turn"));
        }
        if self.ventures[p][card] <= 0 {
            if self.new_ventures[p][card] > 0 {
                return Err(IllegalAction::new(
                    "can't play a card on the turn you bought it",
                ));
            }
            return Err(IllegalAction::new(format!(
                "you have no {} card",
                VENTURE_NAMES[card]
            )));
        }
        self.ventures[p][card] -= 1;
        self.venture_played = true;
        Ok(())
    }

    fn do_play_ranger(&mut self, p: usize) -> Result<(), IllegalAction> {
        self.start_venture(p, RANGER)?;
        self.rangers[p] += 1;
        let msg = format!(
            "{} plays a Ranger ({} total)",
            self.names[p], self.rangers[p]
        );
        self.log(msg, "venture", Some(EventPlayer::Single(p)));
        self.update_patrol();
        self.bandit_return = self.phase;
        self.phase = Phase::Bandit;
        Ok(())
    }

    fn do_play_pathfinder(&mut self, p: usize) -> Result<(), IllegalAction> {
        if self.legal_trails(p).is_empty() {
            return Err(IllegalAction::new("nowhere to build a trail"));
        }
        self.start_venture(p, PATHFINDER)?;
        let msg = format!("{} plays Pathfinder", self.names[p]);
        self.log(msg, "venture", Some(EventPlayer::Single(p)));
        self.bandit_return = self.phase;
        self.free_trails = 2.min(MAX_TRAILS - self.trails[p].len());
        self.phase = Phase::FreeTrails;
        Ok(())
    }

    fn do_play_hoard(&mut self, p: usize, r: usize) -> Result<(), IllegalAction> {
        if r >= NUM_RESOURCES {
            return Err(IllegalAction::new("invalid resource"));
        }
        self.start_venture(p, HOARD)?;
        if let Some(ref mut sh) = self.sim_hands {
            let mut total = 0.0f64;
            for q in 0..self.n {
                if q != p {
                    total += sh[q][r];
                    sh[q][r] = 0.0;
                    self.hands[q][r] = 0;
                }
            }
            // Match Python's round() (round half to even) on fractional simulation hands.
            let gained = total.round_ties_even() as i32;
            self.hands[p][r] += gained;
            sh[p][r] += gained as f64;
            return Ok(());
        }
        let mut total = 0i32;
        let mut took = Vec::new();
        for q in 0..self.n {
            if q != p {
                let c = self.hands[q][r];
                if c != 0 && !self.sim {
                    took.push(format!("{c} from {}", self.names[q]));
                }
                total += c;
                self.hands[q][r] = 0;
            }
        }
        self.hands[p][r] += total;
        let suffix = if took.is_empty() {
            String::new()
        } else {
            format!(" ({})", took.join(", "))
        };
        let msg = format!(
            "{} plays Hoard on {} and takes {total}{suffix}",
            self.names[p], RES_NAMES[r]
        );
        self.log(msg, "venture", Some(EventPlayer::Single(p)));
        Ok(())
    }

    fn do_play_windfall(&mut self, p: usize, r1: usize, r2: usize) -> Result<(), IllegalAction> {
        if !self.bank_has_pair(r1, r2) {
            return Err(IllegalAction::new("bank doesn't have those resources"));
        }
        self.start_venture(p, WINDFALL)?;
        for r in [r1, r2] {
            self.hands[p][r] += 1;
            self.bank[r] -= 1;
            if let Some(ref mut sh) = self.sim_hands {
                sh[p][r] += 1.0;
            }
        }
        let msg = format!(
            "{} plays Windfall: {} + {}",
            self.names[p], RES_NAMES[r1], RES_NAMES[r2]
        );
        self.log(msg, "venture", Some(EventPlayer::Single(p)));
        Ok(())
    }

    // ---------------------------------------------------------------- trading

    fn do_bank(&mut self, p: usize, give: usize, get: usize) -> Result<(), IllegalAction> {
        if self.phase != Phase::Main {
            return Err(IllegalAction::new("trade after rolling"));
        }
        if give >= NUM_RESOURCES || get >= NUM_RESOURCES {
            return Err(IllegalAction::new("invalid resource"));
        }
        let ratio = self.trade_ratio(p, give);
        if self.hand_f64(p)[give] < ratio as f64 {
            return Err(IllegalAction::new(format!(
                "need {ratio} {} to trade",
                RES_NAMES[give]
            )));
        }
        if give == get {
            return Err(IllegalAction::new("pointless trade"));
        }
        if self.bank[get] <= 0 {
            return Err(IllegalAction::new(format!(
                "bank has no {}",
                RES_NAMES[get]
            )));
        }
        self.hands[p][give] -= ratio;
        self.bank[give] += ratio;
        self.hands[p][get] += 1;
        self.bank[get] -= 1;
        if let Some(ref mut sh) = self.sim_hands {
            sh[p][give] -= ratio as f64;
            sh[p][get] += 1.0;
        }
        let msg = format!(
            "{} trades {ratio} {} -> 1 {} with the bank",
            self.names[p], RES_NAMES[give], RES_NAMES[get]
        );
        self.log(msg, "trade", Some(EventPlayer::Single(p)));
        Ok(())
    }

    fn do_trade(
        &mut self,
        p: usize,
        partner: usize,
        give: [i32; 5],
        get: [i32; 5],
    ) -> Result<(), IllegalAction> {
        if self.phase != Phase::Main {
            return Err(IllegalAction::new("trade after rolling"));
        }
        if partner == p || partner >= self.n {
            return Err(IllegalAction::new("pick another player to trade with"));
        }
        if give.iter().chain(get.iter()).any(|&c| c < 0)
            || !give.iter().any(|&c| c > 0)
            || !get.iter().any(|&c| c > 0)
        {
            return Err(IllegalAction::new("a trade needs cards on both sides"));
        }
        if !self.can_afford(p, &give) {
            return Err(IllegalAction::new("you don't have those cards"));
        }
        if !self.can_afford(partner, &get) {
            return Err(IllegalAction::new(format!(
                "{} doesn't have those cards",
                self.names[partner]
            )));
        }
        for i in 0..NUM_RESOURCES {
            let delta = get[i] - give[i];
            self.hands[p][i] += delta;
            self.hands[partner][i] -= delta;
            if let Some(ref mut sh) = self.sim_hands {
                sh[p][i] += delta as f64;
                sh[partner][i] -= delta as f64;
            }
        }
        self.trades_this_turn += 1;
        let msg = format!(
            "{} trades {} for {} with {}",
            self.names[p],
            fmt_cards(&give),
            fmt_cards(&get),
            self.names[partner]
        );
        self.log(msg, "trade", Some(EventPlayer::Single(p)));
        Ok(())
    }

    fn do_end(&mut self, p: usize) -> Result<(), IllegalAction> {
        if self.phase == Phase::Special {
            self.special_queue.remove(0);
            self.special_next();
            return Ok(());
        }
        if self.phase != Phase::Main {
            return Err(IllegalAction::new("roll first"));
        }
        self.age_ventures(p);
        if self.special_build {
            self.special_queue = (1..self.n).map(|i| (p + i) % self.n).collect();
            self.phase = Phase::Special;
            self.special_next();
        } else {
            self.next_turn();
        }
        Ok(())
    }

    fn age_ventures(&mut self, p: usize) {
        for i in 0..6 {
            self.ventures[p][i] += self.new_ventures[p][i];
            self.new_ventures[p][i] = 0;
        }
    }

    /// Does `p` hold the cards for anything it has room to build?
    pub fn can_special_build(&self, p: usize) -> bool {
        (self.can_afford(p, &COST_TRAIL) && !self.legal_trails(p).is_empty())
            || (self.can_afford(p, &COST_VILLAGE) && !self.legal_villages(p, false).is_empty())
            || (self.can_afford(p, &COST_TOWN) && !self.legal_towns(p).is_empty())
            || (self.can_afford(p, &COST_VENTURE) && self.deck_size() > 0)
    }

    fn special_next(&mut self) {
        while let Some(&first) = self.special_queue.first() {
            if self.can_special_build(first) {
                break;
            }
            self.special_queue.remove(0);
        }
        if self.special_queue.is_empty() {
            self.next_turn();
        }
    }

    fn next_turn(&mut self) {
        self.current = (self.current + 1) % self.n;
        self.turn += 1;
        self.phase = Phase::PreRoll;
        self.venture_played = false;
        self.trades_this_turn = 0;
        let cur = self.current;
        self.age_ventures(cur);
        let msg = format!("--- {}'s turn ---", self.names[cur]);
        self.log(msg, "turn", Some(EventPlayer::Single(cur)));
        // A player can only win on their own turn (e.g. Great Trail handed over).
        self.check_win(cur);
    }

    // ----------------------------------------------------------------- awards

    pub fn update_patrol(&mut self) {
        let mut best = self.patrol;
        for q in 0..self.n {
            let k = self.rangers[q];
            if k >= 3 && best.is_none_or(|b| k > self.rangers[b]) {
                best = Some(q);
            }
        }
        if best != self.patrol {
            self.patrol = best;
            if let Some(b) = best {
                let msg = format!("{} takes LARGEST PATROL", self.names[b]);
                self.log(msg, "award", Some(EventPlayer::Single(b)));
            }
        }
    }

    pub fn update_longest(&mut self) {
        for q in 0..self.n {
            self.trail_len[q] = great_trail(self, q);
        }
        let holder = self.longest;
        let mx = self.trail_len.iter().copied().max().unwrap_or(0);
        if let Some(h) = holder
            && self.trail_len[h] >= 5
            && self.trail_len[h] >= mx
        {
            return;
        }
        let cands: Vec<usize> = (0..self.n)
            .filter(|&q| self.trail_len[q] == mx && mx >= 5)
            .collect();
        let new = if cands.len() == 1 {
            Some(cands[0])
        } else {
            None
        };
        if new != holder {
            self.longest = new;
            if let Some(nw) = new {
                let msg = format!("{} takes GREAT TRAIL ({mx})", self.names[nw]);
                self.log(msg, "award", Some(EventPlayer::Single(nw)));
            } else if let Some(h) = holder {
                let msg = format!("{} loses GREAT TRAIL", self.names[h]);
                self.log(msg, "award", Some(EventPlayer::Single(h)));
            }
        }
    }
}

/// Compute player `p`'s longest continuous trail (split by opponent buildings).
pub fn great_trail(s: &GameState, p: usize) -> usize {
    let edges = &s.trails[p];
    if edges.is_empty() {
        return 0;
    }
    let b = &s.board;
    let mut adj: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
    for (i, &e) in edges.iter().enumerate() {
        let (a, c) = b.edge_vertices[e];
        adj.entry(a).or_default().push((i, c));
        adj.entry(c).or_default().push((i, a));
    }
    let owner = &s.v_owner;
    let mut best = 0usize;

    fn dfs(
        v: usize,
        used: u32,
        length: usize,
        p: usize,
        owner: &[Option<usize>],
        adj: &HashMap<usize, Vec<(usize, usize)>>,
        best: &mut usize,
    ) {
        if length > *best {
            *best = length;
        }
        if length > 0 && owner[v].is_some_and(|o| o != p) {
            return;
        }
        if let Some(nbrs) = adj.get(&v) {
            for &(i, w) in nbrs {
                let bit = 1u32 << i;
                if used & bit == 0 {
                    dfs(w, used | bit, length + 1, p, owner, adj, best);
                }
            }
        }
    }

    for &v in adj.keys() {
        dfs(v, 0, 0, p, owner, &adj, &mut best);
        if best == edges.len() {
            break;
        }
    }
    best
}

/// Format a 5-resource array as `"2 timber, 1 stone"` or `"nothing"`.
pub fn fmt_cards(c: &[i32; 5]) -> String {
    let parts: Vec<String> = (0..NUM_RESOURCES)
        .filter(|&i| c[i] != 0)
        .map(|i| format!("{} {}", c[i], RES_NAMES[i]))
        .collect();
    if parts.is_empty() {
        "nothing".to_string()
    } else {
        parts.join(", ")
    }
}
