//! Game records: format 2 (seed-driven dice) and format 3 (`Luck`-driven chance) JSON replay.
//!
//! A [`Record`] is the seed, the table (who sits where, which options), every decision in
//! order, and the game's [`SharedLuck`]: every die rolled, card stolen, and venture drawn.
//! Replaying it on a fresh [`GameState`] gives back the exact game.

use std::fmt;
#[cfg(not(target_arch = "wasm32"))]
use std::time::{SystemTime, UNIX_EPOCH};

use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use crate::constants::{
    DEFAULT_DISCARD_LIMIT, MAX_DISCARD_LIMIT, MAX_WIN_FAME, MIN_WIN_FAME, WIN_FAME,
};
use crate::game::{
    Action, DiceMode, EventPlayer, GameOptions, GameState, IllegalAction, Layout, Luck, SharedLuck,
};
use crate::rng::Seed;

pub const FORMAT_VERSION: u32 = 3;
pub const READABLE_VERSIONS: [u32; 2] = [2, 3];

/// Error returned when parsing or validating a game record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordError(pub String);

impl RecordError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RecordError {}

/// One seat at the table, in turn order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seat {
    pub name: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

impl Seat {
    pub fn human(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind: "human".to_string(),
            level: None,
            style: None,
        }
    }

    pub fn bot(
        name: impl Into<String>,
        level: impl Into<String>,
        style: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            kind: "bot".to_string(),
            level: Some(level.into()),
            style: Some(style.into()),
        }
    }

    pub fn is_human(&self) -> bool {
        self.kind == "human"
    }
}

fn default_win_fame() -> i32 {
    WIN_FAME
}

fn is_default_win_fame(v: &i32) -> bool {
    *v == WIN_FAME
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn default_discard_limit() -> i32 {
    DEFAULT_DISCARD_LIMIT
}

fn is_default_discard_limit(v: &i32) -> bool {
    *v == DEFAULT_DISCARD_LIMIT
}

/// Game options stored in a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordOptions {
    #[serde(default)]
    pub dice: DiceMode,
    #[serde(default)]
    pub layout: Layout,
    #[serde(
        default = "default_win_fame",
        skip_serializing_if = "is_default_win_fame"
    )]
    pub win_fame: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub friendly_bandit: bool,
    #[serde(
        default = "default_discard_limit",
        skip_serializing_if = "is_default_discard_limit"
    )]
    pub discard_limit: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub harbormaster: bool,
}

impl Default for RecordOptions {
    fn default() -> Self {
        Self {
            dice: DiceMode::default(),
            layout: Layout::default(),
            win_fame: WIN_FAME,
            friendly_bandit: false,
            discard_limit: DEFAULT_DISCARD_LIMIT,
            harbormaster: false,
        }
    }
}

/// One entry in a record's `entries` array:
/// - `["a", action, why?]`
/// - `["l", kind, player, msg, why?]`
/// - `["m", seat, label, extra?]`
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Action {
        action: Action,
        why: Option<String>,
    },
    Log {
        kind: String,
        player: Option<EventPlayer>,
        msg: String,
        why: Option<String>,
    },
    Mark {
        seat: usize,
        label: String,
        extra: Option<Value>,
    },
}

impl Entry {
    pub const fn is_action(&self) -> bool {
        matches!(self, Entry::Action { .. })
    }
}

impl Serialize for Entry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        match self {
            Entry::Action { action, why } => {
                let has_why = why.as_deref().is_some_and(|w| !w.is_empty());
                let mut seq = serializer.serialize_seq(Some(if has_why { 3 } else { 2 }))?;
                seq.serialize_element("a")?;
                seq.serialize_element(action)?;
                if has_why {
                    seq.serialize_element(why.as_deref().unwrap())?;
                }
                seq.end()
            }
            Entry::Log {
                kind,
                player,
                msg,
                why,
            } => {
                let has_why = why.as_deref().is_some_and(|w| !w.is_empty());
                let mut seq = serializer.serialize_seq(Some(if has_why { 5 } else { 4 }))?;
                seq.serialize_element("l")?;
                seq.serialize_element(kind)?;
                seq.serialize_element(player)?;
                seq.serialize_element(msg)?;
                if has_why {
                    seq.serialize_element(why.as_deref().unwrap())?;
                }
                seq.end()
            }
            Entry::Mark { seat, label, extra } => {
                let mut seq =
                    serializer.serialize_seq(Some(if extra.is_some() { 4 } else { 3 }))?;
                seq.serialize_element("m")?;
                seq.serialize_element(seat)?;
                seq.serialize_element(label)?;
                if let Some(ex) = extra {
                    seq.serialize_element(ex)?;
                }
                seq.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Entry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let arr = Vec::<Value>::deserialize(deserializer)?;
        if arr.is_empty() {
            return Err(de::Error::custom("empty entry"));
        }
        let tag = arr[0]
            .as_str()
            .ok_or_else(|| de::Error::custom("entry tag must be string"))?;
        match tag {
            "a" => {
                let raw_action = arr
                    .get(1)
                    .ok_or_else(|| de::Error::custom("missing action in entry"))?;
                let action: Action =
                    serde_json::from_value(raw_action.clone()).map_err(de::Error::custom)?;
                let why = arr.get(2).and_then(|v| v.as_str()).map(ToString::to_string);
                Ok(Entry::Action { action, why })
            }
            "l" => {
                let kind = arr
                    .get(1)
                    .and_then(Value::as_str)
                    .ok_or_else(|| de::Error::custom("missing log kind"))?
                    .to_string();
                let player = match arr.get(2) {
                    None | Some(Value::Null) => None,
                    Some(v) => {
                        let p: EventPlayer =
                            serde_json::from_value(v.clone()).map_err(de::Error::custom)?;
                        Some(p)
                    }
                };
                let msg = arr
                    .get(3)
                    .and_then(Value::as_str)
                    .ok_or_else(|| de::Error::custom("missing log msg"))?
                    .to_string();
                let why = arr.get(4).and_then(|v| v.as_str()).map(ToString::to_string);
                Ok(Entry::Log {
                    kind,
                    player,
                    msg,
                    why,
                })
            }
            "m" => {
                let seat = arr
                    .get(1)
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| de::Error::custom("missing mark seat"))?;
                let label = arr
                    .get(2)
                    .and_then(Value::as_str)
                    .ok_or_else(|| de::Error::custom("missing mark label"))?
                    .to_string();
                let extra = arr.get(3).filter(|v| !v.is_null()).cloned();
                Ok(Entry::Mark { seat, label, extra })
            }
            other => Err(de::Error::custom(format!("unknown entry tag: {other}"))),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn now_unix_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "env")]
unsafe extern "C" {
    fn hexfield_now_unix() -> f64;
}

#[cfg(target_arch = "wasm32")]
pub fn now_unix_f64() -> f64 {
    unsafe { hexfield_now_unix() }
}

/// A complete, self-contained game record (format 2 or format 3).
#[derive(Debug, Clone)]
pub struct Record {
    pub seed: Seed,
    pub seats: Vec<Seat>,
    pub options: RecordOptions,
    pub meta: Map<String, Value>,
    pub entries: Vec<Entry>,
    pub reviews: Vec<Value>,
    /// `Some` for format 3 games; `None` for legacy format 2 games.
    pub luck: Option<SharedLuck>,
}

impl Record {
    /// Create a new record (`with_luck = true` creates format 3 with a fresh `SharedLuck`;
    /// `with_luck = false` creates a legacy format 2 record with `luck = None`).
    pub fn new(
        seed: Seed,
        seats: Vec<Seat>,
        options: RecordOptions,
        meta: Map<String, Value>,
        with_luck: bool,
    ) -> Self {
        let luck = with_luck.then(SharedLuck::new);
        Self::with_luck(seed, seats, options, meta, luck)
    }

    pub fn with_luck(
        seed: Seed,
        seats: Vec<Seat>,
        options: RecordOptions,
        mut meta: Map<String, Value>,
        luck: Option<SharedLuck>,
    ) -> Self {
        meta.entry("created".to_string())
            .or_insert_with(|| Value::from(now_unix_f64()));
        Self {
            seed,
            seats,
            options,
            meta,
            entries: Vec::new(),
            reviews: Vec::new(),
            luck,
        }
    }

    pub fn version(&self) -> u32 {
        if self.luck.is_some() {
            FORMAT_VERSION
        } else {
            2
        }
    }

    pub fn names(&self) -> Vec<String> {
        self.seats.iter().map(|s| s.name.clone()).collect()
    }

    pub fn humans(&self) -> Vec<usize> {
        self.seats
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.is_human().then_some(i))
            .collect()
    }

    /// Build a fresh initial `GameState` sharing this record's `SharedLuck` (if format 3).
    pub fn new_state(&self) -> Result<GameState, String> {
        self.new_state_inner(None)
    }

    /// Build a fresh initial `GameState` reusing an already-generated `Board`.
    pub fn new_state_with_board(
        &self,
        board: std::sync::Arc<crate::board::Board>,
    ) -> Result<GameState, String> {
        self.new_state_inner(Some(board))
    }

    fn new_state_inner(
        &self,
        board: Option<std::sync::Arc<crate::board::Board>>,
    ) -> Result<GameState, String> {
        let mut opts = GameOptions::new(self.seats.len())
            .seed(self.seed.clone())
            .names(self.names())
            .dice(self.options.dice)
            .layout(self.options.layout)
            .win_fame(self.options.win_fame)
            .friendly_bandit(self.options.friendly_bandit)
            .discard_limit(self.options.discard_limit)
            .harbormaster(self.options.harbormaster)
            .maybe_luck(self.luck.clone());
        if let Some(b) = board {
            opts = opts.board(b);
        }
        GameState::with_options(opts)
    }

    /// Apply `action` to `s` and record it. Records nothing if `apply` fails.
    pub fn act(
        &mut self,
        s: &mut GameState,
        action: &Action,
        why: Option<String>,
    ) -> Result<(), IllegalAction> {
        s.apply(action)?;
        let clean_why = why.filter(|w| !w.is_empty());
        self.entries.push(Entry::Action {
            action: action.clone(),
            why: clean_why,
        });
        Ok(())
    }

    /// Append an external log line to `s` and record it.
    pub fn note(
        &mut self,
        s: &mut GameState,
        kind: &str,
        player: Option<EventPlayer>,
        msg: impl Into<String>,
        why: Option<String>,
    ) {
        let msg = msg.into();
        s.log(msg.clone(), kind, player);
        let clean_why = why.filter(|w| !w.is_empty());
        self.entries.push(Entry::Log {
            kind: kind.to_string(),
            player,
            msg,
            why: clean_why,
        });
    }

    /// Record a human decision mark (undo checkpoint).
    pub fn mark(&mut self, seat: usize, label: impl Into<String>, extra: Option<Value>) {
        self.entries.push(Entry::Mark {
            seat,
            label: label.into(),
            extra,
        });
    }

    /// Drop entries from `n` onward and any reviews pointing at or after `n`.
    pub fn truncate(&mut self, n: usize) {
        self.entries.truncate(n);
        self.reviews
            .retain(|r| r.get("at").and_then(Value::as_u64).unwrap_or(0) < n as u64);
    }

    /// Apply one entry to `s`. Returns `Some((event_index, why))` when bot reasoning
    /// attaches to a produced log line.
    pub fn play(
        s: &mut GameState,
        entry: &Entry,
    ) -> Result<Option<(usize, String)>, IllegalAction> {
        match entry {
            Entry::Log {
                kind,
                player,
                msg,
                why,
            } => {
                s.log(msg.clone(), kind, *player);
                if let Some(w) = why.as_deref().filter(|w| !w.is_empty()) {
                    let idx = s.events.as_ref().map_or(0, |ev| ev.len() - 1);
                    return Ok(Some((idx, w.to_string())));
                }
                Ok(None)
            }
            Entry::Mark { .. } => Ok(None),
            Entry::Action { action, why } => {
                let n0 = s.events.as_ref().map_or(0, Vec::len);
                s.apply(action)?;
                if let Some(w) = why.as_deref().filter(|w| !w.is_empty())
                    && let Some(ref ev) = s.events
                {
                    for (i, item) in ev.iter().enumerate().skip(n0) {
                        if item.kind != "private" && item.kind != "private_steal" {
                            return Ok(Some((i, w.to_string())));
                        }
                    }
                }
                Ok(None)
            }
        }
    }

    /// Replay the first `upto` entries (or all entries if `None`) on a fresh `GameState`.
    pub fn replay(&self, upto: Option<usize>) -> Result<GameState, IllegalAction> {
        let mut s = self.new_state().map_err(IllegalAction::new)?;
        let limit = upto.unwrap_or(self.entries.len()).min(self.entries.len());
        for entry in &self.entries[..limit] {
            Self::play(&mut s, entry)?;
        }
        Ok(s)
    }

    /// Indices of action entries (what a replay steps through).
    pub fn steps(&self) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.is_action().then_some(i))
            .collect()
    }

    /// True when the saved metadata records a finished game result.
    pub fn is_finished(&self) -> bool {
        self.meta.get("result").is_some_and(|v| !v.is_null())
    }

    /// An independent copy cut after `upto` entries (for "play on from here").
    pub fn copy(&self, upto: Option<usize>) -> Self {
        let n = upto.unwrap_or(self.entries.len()).min(self.entries.len());
        let luck = self.luck.as_ref().map(SharedLuck::deep_clone);
        let mut rec = Self::with_luck(
            self.seed.clone(),
            self.seats.clone(),
            self.options,
            self.meta.clone(),
            luck,
        );
        rec.entries = self.entries[..n].to_vec();
        rec.reviews = self
            .reviews
            .iter()
            .filter(|r| r.get("at").and_then(Value::as_u64).unwrap_or(0) < n as u64)
            .cloned()
            .collect();
        rec
    }

    /// Branch a new record starting after `upto` entries from `from_gid`.
    pub fn branch(&self, from_gid: &str, upto: usize) -> Self {
        let mut rec = self.copy(Some(upto));
        rec.meta.remove("result");
        rec.meta.remove("coach");
        if rec.meta.get("mode").and_then(Value::as_str) == Some("online") {
            let humans = rec.seats.iter().filter(|s| s.kind == "human").count();
            rec.meta.insert(
                "mode".to_string(),
                Value::String(if humans > 1 { "hotseat" } else { "solo" }.to_string()),
            );
        }
        rec.meta.insert(
            "branched_from".to_string(),
            Value::String(from_gid.to_string()),
        );
        rec.meta
            .insert("created".to_string(), Value::from(now_unix_f64()));
        rec
    }

    // ------------------------------------------------------------------- JSON

    /// Serialize to compact JSON (preserving exact arbitrary-precision integer seeds).
    pub fn dumps(&self) -> String {
        self.dumps_with_extra(None)
    }

    /// Serialize to compact JSON with extra top-level keys (such as `"live"`).
    pub fn dumps_with_extra(&self, extra: Option<&Map<String, Value>>) -> String {
        let ser = SerializedRecord {
            version: self.version(),
            seed: &self.seed,
            seats: &self.seats,
            options: &self.options,
            meta: &self.meta,
            entries: &self.entries,
            reviews: &self.reviews,
            luck: self.luck.as_ref().map(SharedLuck::snapshot),
            extra,
        };
        serde_json::to_string(&ser).expect("Record serialization never fails")
    }

    /// Parse a record from JSON text (lossless for >64-bit integer seeds).
    pub fn loads(text: &str) -> Result<Self, RecordError> {
        let (rec, _) = Self::loads_with_live(text)?;
        Ok(rec)
    }

    /// Parse a record and its optional `"live"` map from JSON text.
    pub fn loads_with_live(text: &str) -> Result<(Self, Map<String, Value>), RecordError> {
        let raw: RawRecordFile = serde_json::from_str(text).map_err(|e| {
            let msg = e.to_string();
            if msg.contains("not a Hexfield game file") {
                RecordError::new("not a Hexfield game file")
            } else {
                RecordError::new(msg)
            }
        })?;
        raw.into_record()
    }
}

struct SerializedRecord<'a> {
    version: u32,
    seed: &'a Seed,
    seats: &'a [Seat],
    options: &'a RecordOptions,
    meta: &'a Map<String, Value>,
    entries: &'a [Entry],
    reviews: &'a [Value],
    luck: Option<Luck>,
    extra: Option<&'a Map<String, Value>>,
}

impl Serialize for SerializedRecord<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &self.version)?;
        map.serialize_entry("seed", self.seed)?;
        map.serialize_entry("seats", self.seats)?;
        map.serialize_entry("options", self.options)?;
        map.serialize_entry("meta", self.meta)?;
        map.serialize_entry("entries", self.entries)?;
        map.serialize_entry("reviews", self.reviews)?;
        if let Some(ref luck) = self.luck {
            map.serialize_entry("luck", luck)?;
        }
        if let Some(extra) = self.extra {
            for (k, v) in extra {
                map.serialize_entry(k, v)?;
            }
        }
        map.end()
    }
}

/// Lossless top-level JSON decoder that captures `"seed"` as a `RawValue` so 129-bit+
/// integers never pass through `serde_json::Value`.
struct RawRecordFile {
    version: Option<Value>,
    seed: Option<Box<RawValue>>,
    seats: Option<Value>,
    options: Option<Value>,
    meta: Option<Value>,
    entries: Option<Value>,
    reviews: Option<Value>,
    luck: Option<Value>,
    live: Option<Value>,
}

impl<'de> Deserialize<'de> for RawRecordFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RecordFileVisitor;
        impl<'de> de::Visitor<'de> for RecordFileVisitor {
            type Value = RawRecordFile;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a Hexfield game file JSON object")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = RawRecordFile {
                    version: None,
                    seed: None,
                    seats: None,
                    options: None,
                    meta: None,
                    entries: None,
                    reviews: None,
                    luck: None,
                    live: None,
                };
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "version" => out.version = Some(map.next_value()?),
                        "seed" => out.seed = Some(map.next_value::<Box<RawValue>>()?),
                        "seats" => out.seats = Some(map.next_value()?),
                        "options" => out.options = Some(map.next_value()?),
                        "meta" => out.meta = Some(map.next_value()?),
                        "entries" => out.entries = Some(map.next_value()?),
                        "reviews" => out.reviews = Some(map.next_value()?),
                        "luck" => out.luck = Some(map.next_value()?),
                        "live" => out.live = Some(map.next_value()?),
                        _ => {
                            let _ = map.next_value::<de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(out)
            }

            fn visit_seq<A: de::SeqAccess<'de>>(self, _seq: A) -> Result<Self::Value, A::Error> {
                Err(de::Error::custom("not a Hexfield game file"))
            }

            fn visit_bool<E: de::Error>(self, _v: bool) -> Result<Self::Value, E> {
                Err(de::Error::custom("not a Hexfield game file"))
            }

            fn visit_i64<E: de::Error>(self, _v: i64) -> Result<Self::Value, E> {
                Err(de::Error::custom("not a Hexfield game file"))
            }

            fn visit_u64<E: de::Error>(self, _v: u64) -> Result<Self::Value, E> {
                Err(de::Error::custom("not a Hexfield game file"))
            }

            fn visit_f64<E: de::Error>(self, _v: f64) -> Result<Self::Value, E> {
                Err(de::Error::custom("not a Hexfield game file"))
            }

            fn visit_str<E: de::Error>(self, _v: &str) -> Result<Self::Value, E> {
                Err(de::Error::custom("not a Hexfield game file"))
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Err(de::Error::custom("not a Hexfield game file"))
            }
        }
        deserializer.deserialize_any(RecordFileVisitor)
    }
}

impl RawRecordFile {
    fn into_record(self) -> Result<(Record, Map<String, Value>), RecordError> {
        let (Some(raw_seed), Some(raw_seats)) = (self.seed, self.seats) else {
            return Err(RecordError::new("not a Hexfield game file"));
        };
        let version_int = self
            .version
            .as_ref()
            .and_then(|v| if v.is_boolean() { None } else { v.as_i64() });
        let version = match version_int {
            Some(v) if READABLE_VERSIONS.iter().any(|&r| r as i64 == v) => v as u32,
            _ => {
                let older = version_int.is_some_and(|v| v < FORMAT_VERSION as i64);
                let v_disp = match &self.version {
                    None | Some(Value::Null) => "None".to_string(),
                    Some(v) => v.to_string(),
                };
                return Err(RecordError::new(format!(
                    "this game was saved by {} version of Hexfield (save format {v_disp}; this version reads formats {} to {FORMAT_VERSION}), so it can't be opened here",
                    if older { "an older" } else { "a newer" },
                    READABLE_VERSIONS[0],
                )));
            }
        };

        let seats_arr = raw_seats
            .as_array()
            .ok_or_else(|| RecordError::new("bad seat list"))?;
        if !(2..=6).contains(&seats_arr.len()) {
            return Err(RecordError::new("bad seat list"));
        }
        let seats: Vec<Seat> = seats_arr
            .iter()
            .map(|v| {
                serde_json::from_value(v.clone()).map_err(|_| RecordError::new("bad seat list"))
            })
            .collect::<Result<_, _>>()?;

        let luck = if version >= 3 {
            let Some(ref raw_luck) = self.luck else {
                return Err(RecordError::new("this game file has lost its dice"));
            };
            if !raw_luck.is_object() {
                return Err(RecordError::new("this game file has lost its dice"));
            }
            let parsed = Luck::from_json_value(raw_luck).map_err(RecordError::new)?;
            Some(SharedLuck::from_luck(parsed))
        } else {
            None
        };

        let seed = Seed::from_raw_json(&raw_seed)
            .map_err(|_| RecordError::new("bad seed in this game file"))?;

        let options = match self.options {
            None | Some(Value::Null) => RecordOptions::default(),
            Some(v) => {
                let obj = v
                    .as_object()
                    .ok_or_else(|| RecordError::new("unknown game option"))?;
                let dice = match obj.get("dice") {
                    None | Some(Value::Null) => DiceMode::Random,
                    Some(Value::String(s)) => s
                        .parse::<DiceMode>()
                        .map_err(|_| RecordError::new("unknown game option"))?,
                    _ => return Err(RecordError::new("unknown game option")),
                };
                let layout = match obj.get("layout") {
                    None | Some(Value::Null) => Layout::Random,
                    Some(Value::String(s)) => s
                        .parse::<Layout>()
                        .map_err(|_| RecordError::new("unknown game option"))?,
                    _ => return Err(RecordError::new("unknown game option")),
                };
                let win_fame = match obj.get("win_fame") {
                    None | Some(Value::Null) => WIN_FAME,
                    Some(Value::Number(n)) => {
                        let w = n
                            .as_i64()
                            .and_then(|x| i32::try_from(x).ok())
                            .ok_or_else(|| RecordError::new("unknown game option"))?;
                        if !(MIN_WIN_FAME..=MAX_WIN_FAME).contains(&w) {
                            return Err(RecordError::new("unknown game option"));
                        }
                        w
                    }
                    _ => return Err(RecordError::new("unknown game option")),
                };
                let friendly_bandit = match obj.get("friendly_bandit") {
                    None | Some(Value::Null) => false,
                    Some(Value::Bool(b)) => *b,
                    _ => return Err(RecordError::new("unknown game option")),
                };
                let discard_limit = match obj.get("discard_limit") {
                    None | Some(Value::Null) => DEFAULT_DISCARD_LIMIT,
                    Some(Value::Number(n)) => {
                        let d = n
                            .as_i64()
                            .and_then(|x| i32::try_from(x).ok())
                            .ok_or_else(|| RecordError::new("unknown game option"))?;
                        if d != 0 && !(5..=MAX_DISCARD_LIMIT).contains(&d) {
                            return Err(RecordError::new("unknown game option"));
                        }
                        d
                    }
                    _ => return Err(RecordError::new("unknown game option")),
                };
                let harbormaster = match obj.get("harbormaster") {
                    None | Some(Value::Null) => false,
                    Some(Value::Bool(b)) => *b,
                    _ => return Err(RecordError::new("unknown game option")),
                };
                RecordOptions {
                    dice,
                    layout,
                    win_fame,
                    friendly_bandit,
                    discard_limit,
                    harbormaster,
                }
            }
        };

        let meta = match self.meta {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(m)) => m,
            Some(_) => return Err(RecordError::new("bad meta in this game file")),
        };

        let entries: Vec<Entry> = match self.entries {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(arr)) => arr
                .into_iter()
                .map(|v| serde_json::from_value(v).map_err(|e| RecordError::new(e.to_string())))
                .collect::<Result<_, _>>()?,
            Some(_) => return Err(RecordError::new("bad entries in this game file")),
        };
        for entry in &entries {
            if let Entry::Mark { seat, .. } = entry
                && *seat >= seats.len()
            {
                return Err(RecordError::new(format!(
                    "mark seat {seat} out of range (table has {} seats)",
                    seats.len()
                )));
            }
        }

        let reviews: Vec<Value> = match self.reviews {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(arr)) => arr,
            Some(_) => return Err(RecordError::new("bad reviews in this game file")),
        };

        let live = match self.live {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };

        let mut rec = Record::with_luck(seed, seats, options, meta, luck);
        rec.entries = entries;
        rec.reviews = reviews;
        Ok((rec, live))
    }
}
