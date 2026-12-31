//! Web game sessions (`WebGame`, `Replay`), board geometry, views, long-poll notifications,
//! and background coach reviews.
//!
//! Direct port of `hexfield/web/session.py`: everything a browser sees goes through `view(seat)`,
//! which exposes only what that player could know at a real table.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Condvar, mpsc};
#[cfg(not(target_arch = "wasm32"))]
use std::time::{Duration, Instant};

use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
#[cfg(not(target_arch = "wasm32"))]
use tokio::sync::watch;

use crate::ai::{
    AIPlayer, AgentSnapshot, Decision, LEVEL_NAMES, PlanStep, STYLE_NAMES, VERDICTS, describe,
    describe_action, verdict_name,
};
use crate::board::Board;
use crate::constants::{
    BADLANDS, DEFAULT_DISCARD_LIMIT, DockKind, MAX_DISCARD_LIMIT, MAX_TOWNS, MAX_TRAILS,
    MAX_VILLAGES, MAX_WIN_FAME, MIN_WIN_FAME, RES_NAMES, WIN_FAME,
};
use crate::game::{
    Action, DiceMode, EventPlayer, GameState, IllegalAction, Layout, Phase, fmt_cards,
};
use crate::match_runner::{
    bot_counters, clean_name, next_bot_names, pick_partner, public_reason, rotate_bot_names,
    seat_plan,
};
use crate::record::{Entry, Record, RecordOptions, Seat, now_unix_f64};
use crate::render::second_person;
use crate::rng::{PyRandom, Seed, fill_secure_random, new_seed};
use crate::store;

pub const MODES: [&str; 3] = ["solo", "hotseat", "online"];
pub const EMOTES: [&str; 6] = ["wave", "gg", "cheer", "sweat", "dice", "clap"];
pub const EMOTE_COOLDOWN: f64 = 1.5;
pub const EMOTE_TTL: f64 = 6.0;
pub const COUNTER_TRIES: usize = 2;
pub const OFFER_SECONDS: f64 = 30.0;
pub const HEX_R: f64 = 60.0;

// ------------------------------------------------------------------ Helpers

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

#[cfg(not(target_arch = "wasm32"))]
type MonotonicMark = Instant;
#[cfg(target_arch = "wasm32")]
type MonotonicMark = f64;

fn monotonic_now() -> MonotonicMark {
    #[cfg(not(target_arch = "wasm32"))]
    {
        Instant::now()
    }
    #[cfg(target_arch = "wasm32")]
    {
        now_unix_f64()
    }
}

fn monotonic_elapsed(t0: MonotonicMark) -> f64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        t0.elapsed().as_secs_f64()
    }
    #[cfg(target_arch = "wasm32")]
    {
        (now_unix_f64() - t0).max(0.0)
    }
}

fn random_token_12() -> String {
    const ALPHA: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut bytes = [0u8; 12];
    let _ = fill_secure_random(&mut bytes);
    let mut out = String::with_capacity(16);
    for chunk in bytes.as_chunks::<3>().0 {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
        out.push(ALPHA[((n >> 18) & 63) as usize] as char);
        out.push(ALPHA[((n >> 12) & 63) as usize] as char);
        out.push(ALPHA[((n >> 6) & 63) as usize] as char);
        out.push(ALPHA[(n & 63) as usize] as char);
    }
    out
}

pub fn dock_name(kind: Option<DockKind>) -> Option<&'static str> {
    match kind {
        None => None,
        Some(DockKind::Any) => Some("any"),
        Some(DockKind::Resource(r)) => Some(RES_NAMES[r]),
    }
}

/// Parse one step of an engine plan (`trade 4 timber -> stone`, `town at 12 [...]`, `trail 30`,
/// `buy venture`) back to an [`Action`], or `None` when not a simple build or bank trade.
pub fn parse_step(text: &str) -> Option<Action> {
    let text = text.trim();
    if text == "buy venture" {
        return Some(Action::BuyVenture);
    }
    if let Some(rest) = text.strip_prefix("trade ") {
        let mut parts = rest.split_whitespace();
        let count = parts.next()?;
        if count.is_empty() || !count.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let give_name = parts.next()?;
        if parts.next()? != "->" {
            return None;
        }
        let get_name = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        let give = RES_NAMES.iter().position(|&r| r == give_name)?;
        let get = RES_NAMES.iter().position(|&r| r == get_name)?;
        return Some(Action::Bank { give, get });
    }
    if let Some(rest) = text.strip_prefix("village at ") {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let next = rest[digits.len()..].chars().next();
        if !digits.is_empty() && next.is_none_or(|c| !c.is_alphanumeric() && c != '_') {
            let v = digits.parse::<usize>().ok()?;
            return Some(Action::Settle(v));
        }
    }
    if let Some(rest) = text.strip_prefix("town at ") {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let next = rest[digits.len()..].chars().next();
        if !digits.is_empty() && next.is_none_or(|c| !c.is_alphanumeric() && c != '_') {
            let v = digits.parse::<usize>().ok()?;
            return Some(Action::Town(v));
        }
    }
    if let Some(rest) = text.strip_prefix("trail ")
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        let e = rest.parse::<usize>().ok()?;
        return Some(Action::Trail(e));
    }
    None
}

/// Pixel layout of a board (pointy-top hexes, radius `HEX_R`).
pub fn board_geometry(b: &Board) -> Value {
    let rt3 = 3.0_f64.sqrt();
    let centers: Vec<(f64, f64)> = b
        .coords
        .iter()
        .map(|&(q, r)| {
            let qf = f64::from(q);
            let rf = f64::from(r);
            (HEX_R * rt3 * (qf + rf / 2.0), HEX_R * 1.5 * rf)
        })
        .collect();
    let corners: Vec<(f64, f64)> = (0..6)
        .map(|i| {
            let angle = (60.0 * f64::from(i) - 90.0).to_radians();
            (angle.cos() * HEX_R, angle.sin() * HEX_R)
        })
        .collect();

    let mut vxy: Vec<Option<(f64, f64)>> = vec![None; b.vertex_count()];
    for (h, vs) in b.hex_vertices.iter().enumerate() {
        let (cx, cy) = centers[h];
        for (i, &v) in vs.iter().enumerate() {
            if vxy[v].is_none() {
                vxy[v] = Some((round2(cx + corners[i].0), round2(cy + corners[i].1)));
            }
        }
    }

    let hexes: Vec<Value> = (0..b.hex_count())
        .map(|h| {
            let r = b.hex_resource[h];
            let res = if r == BADLANDS {
                Value::Null
            } else {
                Value::String(RES_NAMES[r].to_string())
            };
            json!({
                "x": round2(centers[h].0),
                "y": round2(centers[h].1),
                "res": res,
                "num": b.hex_number[h],
                "pips": b.hex_pips[h],
                "label": b.hex_label(h),
            })
        })
        .collect();

    let vertices: Vec<Value> = vxy
        .into_iter()
        .enumerate()
        .map(|(v, xy)| {
            let (x, y) = xy.unwrap_or((0.0, 0.0));
            json!({
                "x": x,
                "y": y,
                "pips": b.vertex_total_pips[v],
                "hexes": b.vertex_hexes[v],
                "dock": dock_name(b.vertex_dock[v]),
            })
        })
        .collect();

    let edges: Vec<[usize; 2]> = b.edge_vertices.iter().map(|&(a, c)| [a, c]).collect();
    let docks: Vec<Value> = b
        .docks
        .iter()
        .map(|&(e, kind)| {
            let (a, c) = b.edge_vertices[e];
            json!({
                "kind": dock_name(Some(kind)),
                "v": [a, c],
            })
        })
        .collect();

    json!({
        "hexes": hexes,
        "vertices": vertices,
        "edges": edges,
        "docks": docks,
        "radius": HEX_R,
    })
}

fn json_int(v: &Value) -> Result<i64, IllegalAction> {
    if v.is_boolean() {
        return Err(IllegalAction::new("malformed action"));
    }
    v.as_i64()
        .ok_or_else(|| IllegalAction::new("malformed action"))
}

fn json_usize(v: &Value) -> Result<usize, IllegalAction> {
    let n = json_int(v)?;
    usize::try_from(n).map_err(|_| IllegalAction::new("malformed action"))
}

/// Parse exactly five non-negative integer card counts.
pub fn cards(raw: Option<&Value>) -> Result<[i32; 5], IllegalAction> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Err(IllegalAction::new("card lists need exactly 5 counts"));
    };
    if arr.len() != 5 {
        return Err(IllegalAction::new("card lists need exactly 5 counts"));
    }
    let mut out = [0i32; 5];
    for (i, item) in arr.iter().enumerate() {
        let n = json_int(item)?;
        if n < 0 {
            return Err(IllegalAction::new("negative card counts"));
        }
        out[i] = i32::try_from(n).map_err(|_| IllegalAction::new("malformed action"))?;
    }
    Ok(out)
}

/// Convert a JSON action array into an engine [`Action`], rejecting anything malformed
/// (including forced rolls `["roll", 7]`, wrong arity, booleans, or non-integers).
pub fn to_action(raw: Option<&Value>) -> Result<Action, IllegalAction> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Err(IllegalAction::new("malformed action"));
    };
    let Some(kind) = arr.first().and_then(Value::as_str) else {
        return Err(IllegalAction::new("malformed action"));
    };
    match (kind, arr.len()) {
        ("settle", 2) => Ok(Action::Settle(json_usize(&arr[1])?)),
        ("trail", 2) => Ok(Action::Trail(json_usize(&arr[1])?)),
        ("town", 2) => Ok(Action::Town(json_usize(&arr[1])?)),
        ("buy_venture", 1) => Ok(Action::BuyVenture),
        ("play_ranger", 1) => Ok(Action::PlayRanger),
        ("play_pathfinder", 1) => Ok(Action::PlayPathfinder),
        ("play_hoard", 2) => Ok(Action::PlayHoard(json_usize(&arr[1])?)),
        ("play_windfall", 3) => Ok(Action::PlayWindfall(
            json_usize(&arr[1])?,
            json_usize(&arr[2])?,
        )),
        ("roll", 1) => Ok(Action::Roll),
        ("bandit", 3) => {
            let hex = json_usize(&arr[1])?;
            let v_raw = json_int(&arr[2])?;
            let victim = if v_raw == -1 {
                None
            } else {
                Some(usize::try_from(v_raw).map_err(|_| IllegalAction::new("malformed action"))?)
            };
            Ok(Action::Bandit { hex, victim })
        }
        ("bank", 3) => Ok(Action::Bank {
            give: json_usize(&arr[1])?,
            get: json_usize(&arr[2])?,
        }),
        ("discard", 2) => Ok(Action::Discard(cards(Some(&arr[1]))?)),
        ("trade", 4) => Ok(Action::Trade {
            partner: json_usize(&arr[1])?,
            give: cards(Some(&arr[2]))?,
            get: cards(Some(&arr[3]))?,
        }),
        ("end", 1) => Ok(Action::End),
        ("end_free_trails", 1) => Ok(Action::EndFreeTrails),
        _ => Err(IllegalAction::new("malformed action")),
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Replace standalone occurrences of `name` matching Python `(?<![\w'])name(?!\w)` with `"You"`.
fn replace_player_name_with_you(msg: &str, name: &str) -> String {
    if name.is_empty() {
        return msg.to_string();
    }
    let mut out = String::with_capacity(msg.len());
    let mut rest = msg;
    let mut prev_char: Option<char> = None;

    while let Some(pos) = rest.find(name) {
        let prefix = &rest[..pos];
        if let Some(last) = prefix.chars().next_back() {
            prev_char = Some(last);
        }
        out.push_str(prefix);

        let after_slice = &rest[pos + name.len()..];
        let next_char = after_slice.chars().next();

        let left_ok = prev_char.is_none_or(|c| !is_word_char(c) && c != '\'');
        let right_ok = next_char.is_none_or(|c| !is_word_char(c));

        if left_ok && right_ok {
            out.push_str("You");
            prev_char = Some('u');
        } else {
            out.push_str(name);
            prev_char = name.chars().next_back();
        }
        rest = after_slice;
    }
    out.push_str(rest);
    out
}

/// Render a log line or decision label in second person for `seat`.
pub fn format_you(names: &[String], msg: &str, seat: usize) -> String {
    let Some(name) = names.get(seat) else {
        return msg.to_string();
    };
    let mut text = if name != "You" && names.iter().filter(|n| n.as_str() == name).count() == 1 {
        replace_player_name_with_you(msg, name)
    } else {
        msg.to_string()
    };
    text = second_person(&text, "You");
    text.replace("You's ", "Your ").replace("you's ", "your ")
}

// ------------------------------------------------------------------ Trade offer & takeback types

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CounterTerms {
    pub give: [i32; 5],
    pub get: [i32; 5],
}

impl CounterTerms {
    fn to_json(&self) -> Value {
        json!({ "give": self.give, "get": self.get })
    }

    fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let give = cards(obj.get("give")).ok()?;
        let get = cards(obj.get("get")).ok()?;
        Some(Self { give, get })
    }
}

#[derive(Debug, Clone)]
pub struct TradeOfferState {
    pub from: usize,
    pub give: [i32; 5],
    pub get: [i32; 5],
    pub answers: BTreeMap<usize, Option<bool>>,
    pub counters: BTreeMap<usize, CounterTerms>,
    pub tries: BTreeMap<usize, usize>,
    pub notes: BTreeMap<usize, String>,
    pub bot: bool,
    pub due: Option<f64>,
}

impl TradeOfferState {
    fn to_json(&self) -> Value {
        let mut answers = Map::new();
        for (&k, &v) in &self.answers {
            answers.insert(
                k.to_string(),
                match v {
                    Some(b) => Value::Bool(b),
                    None => Value::Null,
                },
            );
        }
        let mut counters = Map::new();
        for (&k, v) in &self.counters {
            counters.insert(k.to_string(), v.to_json());
        }
        let mut tries = Map::new();
        for (&k, &v) in &self.tries {
            tries.insert(k.to_string(), json!(v));
        }
        let mut notes = Map::new();
        for (&k, v) in &self.notes {
            notes.insert(k.to_string(), Value::String(v.clone()));
        }
        json!({
            "from": self.from,
            "give": self.give,
            "get": self.get,
            "bot": self.bot,
            "answers": answers,
            "counters": counters,
            "tries": tries,
            "notes": notes,
        })
    }

    fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let from = obj.get("from")?.as_u64()? as usize;
        let give = cards(obj.get("give")).ok()?;
        let get = cards(obj.get("get")).ok()?;
        let bot = obj.get("bot").and_then(Value::as_bool).unwrap_or(false);

        let mut answers = BTreeMap::new();
        if let Some(m) = obj.get("answers").and_then(Value::as_object) {
            for (k, val) in m {
                if let Ok(seat) = k.parse::<usize>() {
                    let ans = match val {
                        Value::Null => None,
                        Value::Bool(b) => Some(*b),
                        _ => None,
                    };
                    answers.insert(seat, ans);
                }
            }
        }
        let mut counters = BTreeMap::new();
        if let Some(m) = obj.get("counters").and_then(Value::as_object) {
            for (k, val) in m {
                if let (Ok(seat), Some(ct)) = (k.parse::<usize>(), CounterTerms::from_json(val)) {
                    counters.insert(seat, ct);
                }
            }
        }
        let mut tries = BTreeMap::new();
        if let Some(m) = obj.get("tries").and_then(Value::as_object) {
            for (k, val) in m {
                if let (Ok(seat), Some(n)) = (k.parse::<usize>(), val.as_u64()) {
                    tries.insert(seat, n as usize);
                }
            }
        }
        let mut notes = BTreeMap::new();
        if let Some(m) = obj.get("notes").and_then(Value::as_object) {
            for (k, val) in m {
                if let (Ok(seat), Some(s)) = (k.parse::<usize>(), val.as_str()) {
                    notes.insert(seat, s.to_string());
                }
            }
        }
        Some(Self {
            from,
            give,
            get,
            answers,
            counters,
            tries,
            notes,
            bot,
            due: None,
        })
    }
}

#[derive(Debug, Clone)]
pub struct TakebackState {
    pub from: usize,
    pub label: String,
    pub answers: BTreeMap<usize, Option<bool>>,
}

#[derive(Debug, Clone)]
pub struct TakebackResult {
    pub n: usize,
    pub ok: bool,
    pub from: usize,
    pub by: usize,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct UndoPoint {
    pub state: GameState,
    pub at: usize,
    pub id: u64,
    pub seat: usize,
    pub label: String,
    pub offer: Option<TradeOfferState>,
    pub reasons: HashMap<usize, String>,
    pub agents: Option<Vec<Option<AgentSnapshot>>>,
    pub asked: bool,
}

// ------------------------------------------------------------------ Shared Table core

pub struct TableCore {
    pub live: bool,
    pub rec: Record,
    pub gid: String,
    pub seed: Seed,
    pub s: GameState,
    pub humans: Vec<usize>,
    pub human: usize,
    pub mode: String,
    pub geometry: Value,
    pub coach: AIPlayer,
    pub reasons: HashMap<usize, String>,
    pub offer: Option<TradeOfferState>,
    pub history: Vec<UndoPoint>,
    pub review_on: HashMap<usize, bool>,
    pub muted: BTreeSet<usize>,
    pub open: BTreeSet<usize>,
    pub version: u64,
    pub takeback: Option<TakebackState>,
    pub takeback_result: Option<TakebackResult>,
    pub epoch: usize,
}

impl TableCore {
    fn new(rec: Record, gid: String, live: bool) -> Result<Self, String> {
        let seed = rec.seed.clone();
        let s = rec.new_state()?;
        let humans = rec.humans();
        let human = humans.first().copied().unwrap_or(0);
        let mode = rec
            .meta
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("solo")
            .to_string();
        let geometry = board_geometry(&s.board);
        let coach = AIPlayer::hard(Arc::clone(&s.board), Some(&seed));
        let review_on = humans.iter().map(|&h| (h, true)).collect();
        Ok(Self {
            live,
            rec,
            gid,
            seed,
            s,
            humans,
            human,
            mode,
            geometry,
            coach,
            reasons: HashMap::new(),
            offer: None,
            history: Vec::new(),
            review_on,
            muted: BTreeSet::new(),
            open: BTreeSet::new(),
            version: 0,
            takeback: None,
            takeback_result: None,
            epoch: 0,
        })
    }

    pub fn level(&self) -> &str {
        self.rec
            .seats
            .iter()
            .find(|x| !x.is_human())
            .and_then(|x| x.level.as_deref())
            .unwrap_or("hard")
    }

    pub fn is_bot(&self, p: usize) -> bool {
        !self.rec.seats[p].is_human()
    }

    pub fn you(&self, msg: &str, seat: Option<usize>) -> String {
        let h = seat.unwrap_or(self.human);
        format_you(&self.s.names, msg, h)
    }

    pub fn round(&self) -> usize {
        self.s.round()
    }

    pub fn tracker(&self, h: usize) -> Option<[f64; 5]> {
        let belief = self.s.belief.as_ref()?;
        let mut out = [0.0; 5];
        for (r, slot) in out.iter_mut().enumerate() {
            let sum: f64 = (0..self.s.n)
                .filter(|&q| q != h)
                .map(|q| belief[h][q][r])
                .sum();
            *slot = round1(sum);
        }
        Some(out)
    }

    pub fn can_undo(&self, h: usize) -> bool {
        if !self.live || self.history.is_empty() || !self.open.is_empty() {
            return false;
        }
        if self.humans.len() == 1 {
            return true;
        }
        let last = self.history.last().unwrap();
        self.takeback.is_none() && self.s.phase != Phase::Over && last.seat == h && !last.asked
    }

    pub fn takeback_for(&self, h: usize) -> Option<Value> {
        let t = self.takeback.as_ref()?;
        let waiting: Vec<usize> = t
            .answers
            .iter()
            .filter_map(|(&q, a)| a.is_none().then_some(q))
            .collect();
        let mine = matches!(t.answers.get(&h), Some(None));
        Some(json!({
            "from": t.from,
            "label": self.you(&t.label, Some(h)),
            "mine": mine,
            "waiting": waiting,
        }))
    }

    pub fn waiting_on(&self) -> Vec<usize> {
        if let Some(ref t) = self.takeback {
            return t
                .answers
                .iter()
                .filter_map(|(&q, a)| a.is_none().then_some(q))
                .collect();
        }
        if self.s.phase == Phase::Over || !self.open.is_empty() {
            return Vec::new();
        }
        let mut out = BTreeSet::new();
        if let Some(ref o) = self.offer {
            for (&q, a) in &o.answers {
                if a.is_none() {
                    out.insert(q);
                }
            }
        }
        let bot_offer = self.offer.as_ref().is_some_and(|o| o.bot);
        let actor = self.s.actor();
        if !bot_offer && !self.is_bot(actor) {
            out.insert(actor);
        }
        out.into_iter().collect()
    }

    pub fn pending_for(&self, h: usize) -> Option<Value> {
        let o = self.offer.as_ref()?;
        if !matches!(o.answers.get(&h), Some(None)) {
            return None;
        }
        let counters_left = if o.bot {
            COUNTER_TRIES.saturating_sub(o.tries.get(&h).copied().unwrap_or(0))
        } else {
            1
        };
        Some(json!({
            "from": o.from,
            "give": o.give,
            "get": o.get,
            "counters_left": counters_left,
            "note": o.notes.get(&h),
        }))
    }

    pub fn my_offer_for(&self, h: usize) -> Option<Value> {
        let o = self.offer.as_ref()?;
        if o.bot || o.from != h {
            return None;
        }
        let mut replies = Vec::new();
        let mut accepted = Vec::new();
        for (&q, &ans) in &o.answers {
            if ans == Some(true) {
                accepted.push(q);
            }
            replies.push(json!({
                "p": q,
                "ok": ans,
                "why": o.notes.get(&q),
                "counter": o.counters.get(&q).map(CounterTerms::to_json),
            }));
        }
        Some(json!({
            "give": o.give,
            "get": o.get,
            "replies": replies,
            "accepted": accepted,
        }))
    }

    pub fn legal_for(&self, h: usize) -> Value {
        let s = &self.s;
        if !self.live
            || s.phase == Phase::Over
            || !self.open.is_empty()
            || s.actor() != h
            || self.offer.as_ref().is_some_and(|o| o.bot)
        {
            return json!({});
        }
        let mut settle = Vec::new();
        let mut town = Vec::new();
        let mut trail = Vec::new();
        let mut bandit: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut kinds: Vec<&'static str> = Vec::new();

        for a in s.legal_actions(true) {
            let k = a.kind();
            match a {
                Action::Settle(v) => settle.push(v),
                Action::Town(v) => town.push(v),
                Action::Trail(e) => trail.push(e),
                Action::Bandit { hex, victim } => {
                    let entry = bandit.entry(hex.to_string()).or_default();
                    if let Some(v) = victim {
                        entry.push(v);
                    }
                }
                _ => {}
            }
            if !kinds.contains(&k) {
                kinds.push(k);
            }
        }
        json!({
            "settle": settle,
            "town": town,
            "trail": trail,
            "bandit": bandit,
            "kinds": kinds,
        })
    }

    pub fn summary(&self, h: usize) -> Value {
        let s = &self.s;
        let mut order: Vec<usize> = (0..s.n).collect();
        order.sort_by_key(|&q| -s.fame(q));
        let rows: Vec<Value> = order
            .into_iter()
            .map(|p| {
                json!({
                    "p": p,
                    "fame": s.fame(p),
                    "villages": s.villages[p].len(),
                    "towns": s.towns[p].len(),
                    "longest": s.longest == Some(p),
                    "patrol": s.patrol == Some(p),
                    "harbormaster": s.harbormaster == Some(p),
                    "landmarks": s.landmarks(p),
                })
            })
            .collect();

        let revs: Vec<&Value> = self
            .rec
            .reviews
            .iter()
            .filter(|r| {
                r.get("seat").and_then(Value::as_u64) == Some(h as u64)
                    && !r.get("forced").and_then(Value::as_bool).unwrap_or(false)
            })
            .collect();
        let mut counts = Map::new();
        for &(_, v) in &VERDICTS {
            counts.insert(v.name.to_string(), json!(0));
        }
        let mut good = 0usize;
        let mut lost = 0.0f64;
        for r in &revs {
            let delta = r.get("delta").and_then(Value::as_f64).unwrap_or(0.0);
            lost += delta;
            if delta < 0.2 {
                good += 1;
            }
            if let Some(vn) = r.get("verdict").and_then(Value::as_str) {
                let c = counts.get(vn).and_then(Value::as_u64).unwrap_or(0) + 1;
                counts.insert(vn.to_string(), json!(c));
            }
        }
        let accuracy = (!revs.is_empty()).then(|| 100.0 * good as f64 / revs.len() as f64);
        let mut sorted_revs = revs.clone();
        sorted_revs.sort_by(|a, b| {
            let da = a.get("delta").and_then(Value::as_f64).unwrap_or(0.0);
            let db = b.get("delta").and_then(Value::as_f64).unwrap_or(0.0);
            db.total_cmp(&da)
        });
        let worst: Vec<Value> = sorted_revs
            .into_iter()
            .take(5)
            .filter(|r| r.get("delta").and_then(Value::as_f64).unwrap_or(0.0) >= 0.2)
            .cloned()
            .collect();

        let (fame_history, awards, dice_luck) = self.game_story();

        json!({
            "rows": rows,
            "counts": counts,
            "accuracy": accuracy,
            "lost": lost,
            "worst": worst,
            "turns": s.turn,
            "rounds": self.round(),
            "fame_history": fame_history,
            "awards": awards,
            "dice_luck": dice_luck,
        })
    }

    /// Compute actual vs. mathematically expected cards produced per player across all rolls so far.
    pub fn dice_luck(&self) -> Vec<Value> {
        let (_, _, luck) = self.game_story();
        luck
    }

    /// Compute per-round fame snapshots, lighthearted table awards, and actual-vs-expected dice luck.
    fn game_story(&self) -> (Vec<Vec<i32>>, Vec<Value>, Vec<Value>) {
        let n = self.s.n;
        let Ok(mut sim) = self.rec.new_state() else {
            return (Vec::new(), Vec::new(), Vec::new());
        };
        let mut history: Vec<Vec<i32>> = Vec::new();
        let mut setup_done = false;
        let mut last_round = 0usize;
        let mut builds = vec![0u32; n];
        let mut trades = vec![0u32; n];
        let mut produced = vec![0u32; n];
        let mut expected = vec![0.0f64; n];
        let mut robbed = vec![0u32; n];

        for entry in &self.rec.entries {
            if let Entry::Action { action, .. } = entry {
                let actor = sim.actor();
                match action {
                    Action::Settle(_) | Action::Town(_) | Action::Trail(_)
                        if !sim.phase.is_setup() =>
                    {
                        builds[actor] += 1;
                    }
                    Action::Bank { .. } => {
                        trades[actor] += 1;
                    }
                    Action::Trade { partner, .. } => {
                        trades[actor] += 1;
                        if *partner < n {
                            trades[*partner] += 1;
                        }
                    }
                    Action::Bandit {
                        victim: Some(v), ..
                    } if *v < n => {
                        robbed[*v] += 1;
                    }
                    _ => {}
                }
            }
            let prev_hands = sim.hands.clone();
            let was_pre_roll = sim.phase == Phase::PreRoll;
            let pre_roll_pips: Vec<f64> = if was_pre_roll {
                let mut pips = vec![0.0f64; n];
                for h in 0..sim.board.hex_count() {
                    if h == sim.bandit || sim.board.hex_resource[h] == BADLANDS {
                        continue;
                    }
                    let hp = sim.board.hex_pips[h] as f64;
                    for &v in &sim.board.hex_vertices[h] {
                        if let Some(o) = sim.v_owner[v] {
                            pips[o] += hp * f64::from(sim.v_level[v]);
                        }
                    }
                }
                pips
            } else {
                Vec::new()
            };
            if Record::play(&mut sim, entry).is_err() {
                break;
            }
            if was_pre_roll
                && matches!(
                    entry,
                    Entry::Action {
                        action: Action::Roll,
                        ..
                    }
                )
            {
                for p in 0..n {
                    expected[p] += pre_roll_pips[p] / 36.0;
                    let gain: i32 = (0..5)
                        .map(|r| (sim.hands[p][r] - prev_hands[p][r]).max(0))
                        .sum();
                    produced[p] += gain as u32;
                }
            }
            if !setup_done && !sim.phase.is_setup() {
                setup_done = true;
                history.push((0..n).map(|p| sim.fame(p)).collect());
            } else if setup_done {
                let round = sim.turn / n.max(1);
                if round > last_round {
                    last_round = round;
                    history.push((0..n).map(|p| sim.fame(p)).collect());
                }
            }
        }
        let final_fame: Vec<i32> = (0..n).map(|p| self.s.fame(p)).collect();
        if history.last() != Some(&final_fame) {
            history.push(final_fame);
        }

        let mut awards = Vec::new();
        let mut push_top = |id: &str, title: &str, counts: &[u32], min: u32, unit: &str| {
            let max = counts.iter().copied().max().unwrap_or(0);
            if max < min {
                return;
            }
            let winners: Vec<usize> = counts
                .iter()
                .enumerate()
                .filter_map(|(p, &c)| (c == max).then_some(p))
                .collect();
            if winners.len() == 1 || winners.len() < n {
                awards.push(json!({
                    "id": id,
                    "title": title,
                    "players": winners,
                    "value": max,
                    "unit": unit,
                }));
            }
        };
        push_top("builder", "Master Builder", &builds, 3, "builds");
        push_top("trader", "Trade Mogul", &trades, 2, "trades");
        push_top("producer", "Resource Magnet", &produced, 10, "cards");
        push_top("bandit", "Bandit Magnet", &robbed, 2, "times robbed");

        let luck: Vec<Value> = (0..n)
            .map(|p| {
                let act = produced[p] as f64;
                let exp = expected[p];
                json!({
                    "p": p,
                    "actual": produced[p],
                    "expected": round1(exp),
                    "delta": round1(act - exp),
                })
            })
            .collect();

        (history, awards, luck)
    }

    pub fn view(&self, seat: Option<usize>, since: usize, reveal: bool, reviewing: usize) -> Value {
        let s = &self.s;
        let h = seat.unwrap_or(self.human);

        let mut players = Vec::with_capacity(s.n);
        for p in 0..s.n {
            let shown = p == h || s.phase == Phase::Over || reveal;
            let info = &self.rec.seats[p];
            let mut pl = json!({
                "name": s.names[p],
                "fame": if shown { s.fame(p) } else { s.public_fame(p) },
                "hidden_fame": if shown { s.landmarks(p) } else { 0 },
                "cards": s.hand_size(p),
                "ventures": s.venture_count(p),
                "rangers": s.rangers[p],
                "trail": s.trail_len[p],
                "left": {
                    "trail": MAX_TRAILS - s.trails[p].len(),
                    "village": MAX_VILLAGES - s.villages[p].len(),
                    "town": MAX_TOWNS - s.towns[p].len(),
                },
                "bot": !info.is_human(),
                "level": info.level,
                "style": info.style,
                "open": self.open.contains(&p),
            });
            if reveal && let Some(obj) = pl.as_object_mut() {
                obj.insert("hand".to_string(), json!(s.hands[p]));
                let vc: [i32; 5] = std::array::from_fn(|k| s.ventures[p][k] + s.new_ventures[p][k]);
                obj.insert("venture_cards".to_string(), json!(vc));
            }
            players.push(pl);
        }

        let events_slice = s.events.as_deref().unwrap_or(&[]);
        let mut evs = Vec::new();
        for (i, ev) in events_slice.iter().enumerate().skip(since) {
            if ev.kind == "private" && ev.player != Some(EventPlayer::Single(h)) && !reveal {
                continue;
            }
            if ev.kind == "private_steal"
                && !reveal
                && !matches!(ev.player, Some(EventPlayer::Pair(t, v)) if t == h || v == h)
            {
                continue;
            }
            let p_val = match ev.player {
                Some(EventPlayer::Single(q)) => json!(q),
                _ => Value::Null,
            };
            let mut item = json!({
                "i": i,
                "turn": ev.turn,
                "p": p_val,
                "kind": ev.kind,
                "msg": self.you(&ev.msg, Some(h)),
            });
            if ev.kind == "private_steal"
                && let Some(EventPlayer::Pair(thief, victim)) = ev.player
                && let Some(obj) = item.as_object_mut()
            {
                obj.insert("thief".to_string(), json!(thief));
                obj.insert("victim".to_string(), json!(victim));
            }
            if let Some(why) = self.reasons.get(&i)
                && let Some(obj) = item.as_object_mut()
            {
                obj.insert("why".to_string(), Value::String(self.you(why, Some(h))));
            }
            evs.push(item);
        }

        let po = self.pending_for(h);
        let mut revs: Vec<Value> = self
            .rec
            .reviews
            .iter()
            .filter(|r| r.get("seat").and_then(Value::as_u64) == Some(h as u64))
            .cloned()
            .collect();
        revs.sort_by_key(|r| r.get("token").and_then(Value::as_u64).unwrap_or(0));

        let discards_pending: BTreeMap<String, i32> = s
            .discards
            .iter()
            .map(|(&q, &k)| (q.to_string(), k))
            .collect();

        let takeback_result = self.takeback_result.as_ref().map(|tr| {
            json!({
                "n": tr.n,
                "ok": tr.ok,
                "from": tr.from,
                "by": tr.by,
                "label": self.you(&tr.label, Some(h)),
            })
        });

        let mut out = Map::with_capacity(48);
        out.insert("gid".to_string(), json!(self.gid));
        out.insert(
            "seed".to_string(),
            json!(if s.phase == Phase::Over {
                Some(self.seed.to_decimal_string())
            } else {
                None
            }),
        );
        out.insert("level".to_string(), json!(self.level()));
        out.insert("human".to_string(), json!(h));
        out.insert("n".to_string(), json!(s.n));
        out.insert("mode".to_string(), json!(self.mode));
        out.insert("options".to_string(), json!(self.rec.options));
        out.insert("win_fame".to_string(), json!(s.win_fame));
        out.insert("friendly_bandit".to_string(), json!(s.friendly_bandit));
        out.insert("discard_limit".to_string(), json!(s.discard_limit));
        out.insert("harbormaster_on".to_string(), json!(s.harbormaster_on));
        out.insert("large".to_string(), json!(s.board.large));
        out.insert("special_build".to_string(), json!(s.special_build));
        out.insert("version".to_string(), json!(self.version));
        out.insert("phase".to_string(), json!(s.phase));
        out.insert(
            "actor".to_string(),
            json!(if s.phase != Phase::Over {
                s.actor()
            } else {
                s.current
            }),
        );
        out.insert("current".to_string(), json!(s.current));
        out.insert("turn".to_string(), json!(s.turn));
        out.insert("round".to_string(), json!(self.round()));
        out.insert("last_roll".to_string(), json!(s.last_roll));
        out.insert("bandit".to_string(), json!(s.bandit));
        let v_owner: Vec<i64> = s
            .v_owner
            .iter()
            .map(|o| o.map_or(-1, |p| p as i64))
            .collect();
        let e_owner: Vec<i64> = s
            .e_owner
            .iter()
            .map(|o| o.map_or(-1, |p| p as i64))
            .collect();
        out.insert("v_owner".to_string(), json!(v_owner));
        out.insert("v_level".to_string(), json!(s.v_level));
        out.insert("e_owner".to_string(), json!(e_owner));
        out.insert("players".to_string(), Value::Array(players));
        out.insert(
            "longest".to_string(),
            json!(s.longest.map_or(-1, |p| p as i64)),
        );
        out.insert(
            "patrol".to_string(),
            json!(s.patrol.map_or(-1, |p| p as i64)),
        );
        out.insert(
            "harbormaster".to_string(),
            json!(s.harbormaster.map_or(-1, |p| p as i64)),
        );
        out.insert("hand".to_string(), json!(s.hands[h]));
        out.insert("ventures".to_string(), json!(&s.ventures[h][..5]));
        out.insert("new_ventures".to_string(), json!(&s.new_ventures[h][..5]));
        out.insert("bank".to_string(), json!(s.bank));
        out.insert("deck".to_string(), json!(s.deck_size()));
        out.insert("venture_played".to_string(), json!(s.venture_played));
        out.insert("free_trails".to_string(), json!(s.free_trails));
        out.insert(
            "discard_owed".to_string(),
            json!(s.discards.get(&h).copied().unwrap_or(0)),
        );
        out.insert("discards_pending".to_string(), json!(discards_pending));
        out.insert("ratios".to_string(), json!(s.ratios(h)));
        out.insert("roll_hist".to_string(), json!(s.roll_hist));
        out.insert("setup_idx".to_string(), json!(s.setup_idx));
        out.insert("tracker".to_string(), json!(self.tracker(h)));
        out.insert("legal".to_string(), self.legal_for(h));
        out.insert("events".to_string(), Value::Array(evs));
        out.insert("ev_total".to_string(), json!(events_slice.len()));
        out.insert("reviews".to_string(), Value::Array(revs));
        out.insert(
            "review_on".to_string(),
            json!(self.review_on.get(&h).copied().unwrap_or(false)),
        );
        out.insert("mute_offers".to_string(), json!(self.muted.contains(&h)));
        out.insert("pending_offer".to_string(), json!(po));
        out.insert("my_offer".to_string(), json!(self.my_offer_for(h)));
        out.insert("waiting_on".to_string(), json!(self.waiting_on()));
        out.insert("lobby".to_string(), json!(!self.open.is_empty()));
        out.insert("can_undo".to_string(), json!(self.can_undo(h)));
        out.insert(
            "winner".to_string(),
            json!(s.winner.map_or(-1, |p| p as i64)),
        );
        out.insert("epoch".to_string(), json!(self.epoch));
        out.insert("takeback".to_string(), json!(self.takeback_for(h)));
        out.insert("takeback_result".to_string(), json!(takeback_result));
        out.insert("reviewing".to_string(), json!(reviewing));
        if s.phase == Phase::Over {
            out.insert("summary".to_string(), self.summary(h));
        }
        Value::Object(out)
    }

    /// Read-only spectator view: exposes only public board state and public events (never private hands or hidden landmarks until game over).
    pub fn spectator_view(&self, since: usize) -> Value {
        let s = &self.s;
        let reveal_end = s.phase == Phase::Over;

        let mut players = Vec::with_capacity(s.n);
        for p in 0..s.n {
            let info = &self.rec.seats[p];
            players.push(json!({
                "name": s.names[p],
                "fame": if reveal_end { s.fame(p) } else { s.public_fame(p) },
                "hidden_fame": if reveal_end { s.landmarks(p) } else { 0 },
                "cards": s.hand_size(p),
                "ventures": s.venture_count(p),
                "rangers": s.rangers[p],
                "trail": s.trail_len[p],
                "left": {
                    "trail": MAX_TRAILS - s.trails[p].len(),
                    "village": MAX_VILLAGES - s.villages[p].len(),
                    "town": MAX_TOWNS - s.towns[p].len(),
                },
                "bot": !info.is_human(),
                "level": info.level,
                "style": info.style,
                "open": self.open.contains(&p),
            }));
        }

        let events_slice = s.events.as_deref().unwrap_or(&[]);
        let mut evs = Vec::new();
        for (i, ev) in events_slice.iter().enumerate().skip(since) {
            if ev.kind == "private" || ev.kind == "private_steal" {
                continue;
            }
            let p_val = match ev.player {
                Some(EventPlayer::Single(q)) => json!(q),
                _ => Value::Null,
            };
            let mut item = json!({
                "i": i,
                "turn": ev.turn,
                "p": p_val,
                "kind": ev.kind,
                "msg": ev.msg,
            });
            if let Some(why) = self.reasons.get(&i)
                && let Some(obj) = item.as_object_mut()
            {
                obj.insert("why".to_string(), Value::String(why.clone()));
            }
            evs.push(item);
        }

        let discards_pending: BTreeMap<String, i32> = s
            .discards
            .iter()
            .map(|(&q, &k)| (q.to_string(), k))
            .collect();

        let mut out = Map::with_capacity(48);
        out.insert("gid".to_string(), json!(self.gid));
        out.insert(
            "seed".to_string(),
            json!(if reveal_end {
                Some(self.seed.to_decimal_string())
            } else {
                None
            }),
        );
        out.insert("level".to_string(), json!(self.level()));
        out.insert("human".to_string(), json!(-1));
        out.insert("spectator".to_string(), json!(true));
        out.insert("n".to_string(), json!(s.n));
        out.insert("mode".to_string(), json!(self.mode));
        out.insert("options".to_string(), json!(self.rec.options));
        out.insert("win_fame".to_string(), json!(s.win_fame));
        out.insert("friendly_bandit".to_string(), json!(s.friendly_bandit));
        out.insert("discard_limit".to_string(), json!(s.discard_limit));
        out.insert("harbormaster_on".to_string(), json!(s.harbormaster_on));
        out.insert("large".to_string(), json!(s.board.large));
        out.insert("special_build".to_string(), json!(s.special_build));
        out.insert("version".to_string(), json!(self.version));
        out.insert("phase".to_string(), json!(s.phase));
        out.insert(
            "actor".to_string(),
            json!(if reveal_end { s.current } else { s.actor() }),
        );
        out.insert("current".to_string(), json!(s.current));
        out.insert("turn".to_string(), json!(s.turn));
        out.insert("round".to_string(), json!(self.round()));
        out.insert("last_roll".to_string(), json!(s.last_roll));
        out.insert("bandit".to_string(), json!(s.bandit));
        let v_owner: Vec<i64> = s
            .v_owner
            .iter()
            .map(|o| o.map_or(-1, |p| p as i64))
            .collect();
        let e_owner: Vec<i64> = s
            .e_owner
            .iter()
            .map(|o| o.map_or(-1, |p| p as i64))
            .collect();
        out.insert("v_owner".to_string(), json!(v_owner));
        out.insert("v_level".to_string(), json!(s.v_level));
        out.insert("e_owner".to_string(), json!(e_owner));
        out.insert("players".to_string(), Value::Array(players));
        out.insert(
            "longest".to_string(),
            json!(s.longest.map_or(-1, |p| p as i64)),
        );
        out.insert(
            "patrol".to_string(),
            json!(s.patrol.map_or(-1, |p| p as i64)),
        );
        out.insert(
            "harbormaster".to_string(),
            json!(s.harbormaster.map_or(-1, |p| p as i64)),
        );
        out.insert("hand".to_string(), json!([0, 0, 0, 0, 0]));
        out.insert("ventures".to_string(), json!([0, 0, 0, 0, 0]));
        out.insert("new_ventures".to_string(), json!([0, 0, 0, 0, 0]));
        out.insert("bank".to_string(), json!(s.bank));
        out.insert("deck".to_string(), json!(s.deck_size()));
        out.insert("venture_played".to_string(), json!(s.venture_played));
        out.insert("free_trails".to_string(), json!(s.free_trails));
        out.insert("discard_owed".to_string(), json!(0));
        out.insert("discards_pending".to_string(), json!(discards_pending));
        out.insert("ratios".to_string(), json!([4, 4, 4, 4, 4]));
        out.insert("roll_hist".to_string(), json!(s.roll_hist));
        out.insert("setup_idx".to_string(), json!(s.setup_idx));
        out.insert("tracker".to_string(), json!({}));
        out.insert("legal".to_string(), json!({}));
        out.insert("events".to_string(), Value::Array(evs));
        out.insert("ev_total".to_string(), json!(events_slice.len()));
        out.insert("reviews".to_string(), json!([]));
        out.insert("review_on".to_string(), json!(false));
        out.insert("mute_offers".to_string(), json!(false));
        out.insert("pending_offer".to_string(), Value::Null);
        out.insert("my_offer".to_string(), Value::Null);
        out.insert("waiting_on".to_string(), json!(self.waiting_on()));
        out.insert("lobby".to_string(), json!(!self.open.is_empty()));
        out.insert("can_undo".to_string(), json!(false));
        out.insert(
            "winner".to_string(),
            json!(s.winner.map_or(-1, |p| p as i64)),
        );
        out.insert("epoch".to_string(), json!(self.epoch));
        out.insert("takeback".to_string(), Value::Null);
        out.insert("takeback_result".to_string(), Value::Null);
        out.insert("reviewing".to_string(), json!(0));
        if reveal_end {
            out.insert("summary".to_string(), self.summary(0));
        }
        Value::Object(out)
    }

    pub fn lobby(&self) -> Value {
        let players: Vec<Value> = (0..self.s.n)
            .map(|p| {
                json!({
                    "name": self.s.names[p],
                    "bot": self.is_bot(p),
                    "open": self.open.contains(&p),
                })
            })
            .collect();
        json!({
            "gid": self.gid,
            "join": true,
            "full": self.open.is_empty(),
            "mode": self.mode,
            "players": players,
        })
    }

    pub fn hint(&mut self, seat: Option<usize>) -> Result<Value, IllegalAction> {
        let h = seat.unwrap_or(self.human);
        let po = self.pending_for(h);
        if self.s.phase == Phase::Over || (self.s.actor() != h && po.is_none()) {
            return Err(IllegalAction::new("wait for your turn"));
        }
        let t0 = monotonic_now();
        if let Some(po_val) = po {
            let from = po_val["from"].as_u64().unwrap_or(0) as usize;
            let give = cards(po_val.get("give"))?;
            let get = cards(po_val.get("get"))?;
            let (ok, gain) = self.coach.evaluate_offer(&self.s, h, from, give, get);
            return Ok(json!({
                "accept": ok,
                "gain": gain,
                "secs": monotonic_elapsed(t0),
            }));
        }
        let ranked = self.coach.analyze(&self.s, 6);
        if ranked.is_empty() {
            return Ok(json!({
                "options": [],
                "secs": monotonic_elapsed(t0),
            }));
        }
        let best = ranked[0].score;
        let mut opts = Vec::new();
        let mut seen = HashSet::new();
        for item in ranked {
            let (steps, text, more) = if matches!(self.s.phase, Phase::Main | Phase::Special) {
                self.playable_steps(&item.step, &item.why, h)
            } else {
                (
                    vec![item.step.first_action()],
                    format!("{} — {}", describe(&self.s, &item.step), item.why),
                    false,
                )
            };
            if !seen.insert(text.clone()) {
                continue;
            }
            let steps_json: Vec<Value> = steps.iter().map(Action::to_json_value).collect();
            opts.push(json!({
                "loss": best - item.score,
                "action": item.step.to_json_value(),
                "steps": steps_json,
                "more": more,
                "text": text,
            }));
            if opts.len() == 5 {
                break;
            }
        }
        Ok(json!({
            "options": opts,
            "secs": monotonic_elapsed(t0),
        }))
    }

    fn playable_steps(&self, step: &PlanStep, plan: &str, h: usize) -> (Vec<Action>, String, bool) {
        let s = &self.s;
        let raw_parts: Vec<&str> = plan.split(" -> ").collect();
        let (mut steps, parts, mut used) = match step {
            PlanStep::Macro { .. } => {
                let expanded = self.coach.expand_macro(s, step, h);
                let mut t = AIPlayer::view(s, h);
                let mut desc_parts = Vec::with_capacity(expanded.len() + raw_parts.len());
                for st in &expanded {
                    if matches!(st, Action::Bank { .. }) {
                        desc_parts.push(describe_action(s, st));
                        let _ = t.apply(st);
                    } else {
                        desc_parts.push(describe_action(&t, st));
                    }
                }
                for p in raw_parts.iter().skip(1) {
                    desc_parts.push((*p).to_string());
                }
                let u = expanded.len();
                (expanded, desc_parts, u)
            }
            PlanStep::Action(a) => {
                let mut steps = vec![a.clone()];
                let mut used = 1usize;
                if matches!(a, Action::Bank { .. }) {
                    for part in raw_parts.iter().skip(1) {
                        let Some(st) = parse_step(part) else {
                            break;
                        };
                        let is_bank = matches!(st, Action::Bank { .. });
                        steps.push(st);
                        used += 1;
                        if !is_bank {
                            break;
                        }
                    }
                    if matches!(steps.last(), Some(Action::Bank { .. })) {
                        steps.truncate(1);
                        used = 1;
                    }
                }
                let parts: Vec<String> = raw_parts.into_iter().map(str::to_string).collect();
                (steps, parts, used)
            }
        };

        // Keep only the prefix legal outside simulation.
        let mut t = s.clone_full();
        let mut ok = 0usize;
        for st in &steps {
            if t.apply(st).is_err() {
                break;
            }
            ok += 1;
        }
        if ok < steps.len() {
            let keep = ok.max(1);
            steps.truncate(keep);
            used = keep;
        }
        (steps, parts.join(" -> "), used < parts.len())
    }

    pub fn evaluate(&self, seat: Option<usize>) -> Value {
        let h = seat.unwrap_or(self.human);
        let rows: Vec<Value> = self
            .coach
            .evaluate_players(&self.s, h)
            .into_iter()
            .map(|r| {
                let pips: [f64; 5] = std::array::from_fn(|i| round1(r.pips[i]));
                json!({
                    "p": r.player,
                    "value": r.value,
                    "pips": pips,
                })
            })
            .collect();
        json!({ "rows": rows })
    }
}

// ------------------------------------------------------------------ WebGame

/// Parsed JSON object body that keeps every value as a raw JSON slice (`RawValue`),
/// preserving arbitrary-precision >64-bit integer seeds without `f64` rounding.
#[derive(Debug, Default)]
pub struct JsonBody {
    fields: BTreeMap<String, Box<RawValue>>,
}

impl JsonBody {
    pub fn empty() -> Self {
        Self {
            fields: BTreeMap::new(),
        }
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.is_empty() {
            return Ok(Self::empty());
        }
        let fields: BTreeMap<String, Box<RawValue>> =
            serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        Ok(Self { fields })
    }

    pub fn from_raw(raw: Option<&RawValue>) -> Result<Self, String> {
        let Some(raw) = raw else {
            return Ok(Self::empty());
        };
        let text = raw.get().trim();
        if text.is_empty() || text == "null" {
            return Ok(Self::empty());
        }
        Self::from_bytes(text.as_bytes())
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.fields.contains_key(key)
    }

    pub fn get_raw(&self, key: &str) -> Option<&RawValue> {
        self.fields.get(key).map(Box::as_ref)
    }

    pub fn get_value(&self, key: &str) -> Option<Value> {
        self.get_raw(key)
            .and_then(|raw| serde_json::from_str::<Value>(raw.get()).ok())
    }

    pub fn to_value(&self) -> Value {
        let mut out = Map::with_capacity(self.fields.len());
        for (k, raw) in &self.fields {
            if let Ok(v) = serde_json::from_str::<Value>(raw.get()) {
                out.insert(k.clone(), v);
            }
        }
        Value::Object(out)
    }

    pub fn get_str(&self, key: &str) -> Option<String> {
        self.get_value(key)
            .and_then(|v| v.as_str().map(str::to_owned))
    }

    /// Match Python's `str(body.get(key) or "")` for name fields.
    pub fn get_name_string(&self, key: &str) -> String {
        match self.get_value(key) {
            None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
            Some(Value::String(s)) => s,
            Some(Value::Bool(true)) => "True".to_string(),
            Some(other) => other.to_string(),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn get_b64_bytes(&self, key: &str) -> Result<Vec<u8>, crate::web::passkey::PasskeyError> {
        let s = match self.get_value(key) {
            None => String::new(),
            Some(Value::String(s)) => s,
            Some(_) => return Err(crate::web::passkey::PasskeyError::BadBase64),
        };
        crate::web::passkey::unb64u(&s)
    }

    pub fn get_i32(&self, key: &str) -> Option<i32> {
        self.get_i64_strict(key).and_then(|n| i32::try_from(n).ok())
    }

    pub fn get_i64_strict(&self, key: &str) -> Option<i64> {
        self.get_value(key)
            .and_then(|v| (!v.is_boolean()).then(|| v.as_i64()).flatten())
    }

    pub fn get_u64_strict(&self, key: &str) -> Option<u64> {
        self.get_value(key)
            .and_then(|v| (!v.is_boolean()).then(|| v.as_u64()).flatten())
    }

    /// Parse an optional integer field (matching Python's `num(key, default)` in `App.new`).
    pub fn get_num(&self, key: &str, default: Option<i64>) -> Result<Option<i64>, IllegalAction> {
        let Some(v) = self.get_value(key) else {
            return Ok(default);
        };
        match v {
            Value::Null => Ok(default),
            Value::String(ref s) if s.trim().is_empty() => Ok(default),
            Value::String(ref s) => s
                .trim()
                .parse::<i64>()
                .map(Some)
                .map_err(|_| IllegalAction::new(format!("{key} must be a number"))),
            Value::Number(ref n) => n
                .as_i64()
                .map(Some)
                .ok_or_else(|| IllegalAction::new(format!("{key} must be a number"))),
            _ => Err(IllegalAction::new(format!("{key} must be a number"))),
        }
    }

    /// Parse an optional arbitrary-precision integer seed without `f64` rounding.
    pub fn get_seed(&self, key: &str) -> Result<Option<Seed>, IllegalAction> {
        let Some(raw) = self.get_raw(key) else {
            return Ok(None);
        };
        let text = raw.get().trim();
        if text == "null" || text == "\"\"" {
            return Ok(None);
        }
        if let Ok(s) = serde_json::from_str::<String>(text) {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            return Seed::from_decimal_str(trimmed)
                .map(Some)
                .map_err(|_| IllegalAction::new(format!("{key} must be a number")));
        }
        Seed::from_raw_json(raw)
            .map(Some)
            .map_err(|_| IllegalAction::new(format!("{key} must be a number")))
    }

    pub fn get_truthy(&self, key: &str) -> bool {
        self.get_value(key)
            .as_ref()
            .is_some_and(store::is_json_truthy)
    }
}

/// HTTP-status-bearing error shared by both HTTP (`server.rs`) and local (`local.rs`) routes.
#[derive(Debug, Clone)]
pub struct RouteError {
    pub status: u16,
    pub message: String,
}

impl RouteError {
    pub fn bad(msg: impl Into<String>) -> Self {
        Self {
            status: 400,
            message: msg.into(),
        }
    }

    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self {
            status: 403,
            message: msg.into(),
        }
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self {
            status: 404,
            message: msg.into(),
        }
    }
}

impl From<IllegalAction> for RouteError {
    fn from(e: IllegalAction) -> Self {
        Self::bad(e.to_string())
    }
}

/// Options for creating a new live game.
#[derive(Debug, Clone)]
pub struct NewGameOptions {
    pub opponents: usize,
    pub level: String,
    pub seed: Option<Seed>,
    pub seat: Option<usize>,
    pub name: String,
    pub review: bool,
    pub styles: String,
    pub dice: String,
    pub layout: String,
    pub win_fame: i32,
    pub friendly_bandit: bool,
    pub discard_limit: i32,
    pub harbormaster: bool,
    pub turn_seconds: u64,
    pub humans: Option<Vec<String>>,
    pub mode: String,
    pub persist: bool,
    pub owner: String,
    #[cfg(not(target_arch = "wasm32"))]
    pub home_dir: PathBuf,
}

impl Default for NewGameOptions {
    fn default() -> Self {
        Self {
            opponents: 3,
            level: "hard".to_string(),
            seed: None,
            seat: None,
            name: "You".to_string(),
            review: true,
            styles: "mixed".to_string(),
            dice: "random".to_string(),
            layout: "random".to_string(),
            win_fame: WIN_FAME,
            friendly_bandit: false,
            discard_limit: DEFAULT_DISCARD_LIMIT,
            harbormaster: false,
            turn_seconds: 0,
            humans: None,
            mode: "solo".to_string(),
            persist: true,
            owner: String::new(),
            #[cfg(not(target_arch = "wasm32"))]
            home_dir: store::home(),
        }
    }
}

impl NewGameOptions {
    /// Parse and validate `POST /api/new` options identically for server and offline play.
    pub fn from_json(
        body: &JsonBody,
        allow_online: bool,
        forced_name: Option<&str>,
    ) -> Result<Self, IllegalAction> {
        let opp = body.get_num("opponents", Some(3))?.unwrap_or(3);
        let seed = body.get_seed("seed")?;
        let mut seat = body.get_num("seat", None)?;

        let mode = body.get_str("mode").unwrap_or_else(|| "solo".to_string());
        if !allow_online && mode == "online" {
            return Err(IllegalAction::new(
                "online multiplayer requires a server connection",
            ));
        }
        if !MODES.contains(&mode.as_str()) {
            return Err(IllegalAction::new("unknown mode"));
        }

        let name = forced_name
            .map(str::to_owned)
            .or_else(|| body.get_str("name").filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "You".to_string());

        let mut humans: Option<Vec<String>> = None;
        if mode != "solo" {
            let mut raw_names: Vec<Option<String>> = body
                .get_value("names")
                .and_then(|v| v.as_array().cloned())
                .map(|arr| {
                    arr.into_iter()
                        .map(|item| match item {
                            Value::Null => None,
                            Value::String(s) if !s.is_empty() => Some(s),
                            Value::String(_) => None,
                            other => Some(other.to_string()),
                        })
                        .collect()
                })
                .unwrap_or_default();
            if let Some(fnm) = forced_name
                && !raw_names.is_empty()
            {
                raw_names[0] = Some(fnm.to_string());
            }
            let default_count = if body.get_value("names").is_some_and(|v| v.is_array()) {
                raw_names.len() as i64
            } else {
                2
            };
            let count = body
                .get_num("humans", Some(default_count))?
                .unwrap_or(default_count);
            if !(2..=6).contains(&count) {
                return Err(IllegalAction::new("2 to 6 human players"));
            }
            let host_fallback = forced_name
                .map(str::to_owned)
                .or_else(|| body.get_str("name").filter(|s| !s.is_empty()))
                .unwrap_or_else(|| "Host".to_string());
            let mut list = Vec::with_capacity(count as usize);
            for i in 0..(count as usize) {
                let nm = raw_names.get(i).and_then(|x| x.clone()).unwrap_or_else(|| {
                    if i == 0 {
                        host_fallback.clone()
                    } else {
                        format!("Player {}", i + 1)
                    }
                });
                list.push(nm);
            }
            humans = Some(list);
            seat = None;
        }

        let human_count = humans.as_ref().map_or(1, Vec::len) as i64;
        if !(0..=5).contains(&opp) || !(3..=6).contains(&(opp + human_count)) {
            return Err(IllegalAction::new("a game has 3 to 6 players"));
        }
        let seat_opt = match seat {
            Some(0) | None => None,
            Some(s) if (1..=(opp + 1)).contains(&s) => Some(s as usize),
            Some(_) => return Err(IllegalAction::new("seat out of range")),
        };

        let review = !body.contains_key("review") || body.get_truthy("review");
        let level = body.get_str("level").unwrap_or_else(|| "hard".to_string());
        let styles = body
            .get_str("styles")
            .unwrap_or_else(|| "mixed".to_string());
        let dice = body.get_str("dice").unwrap_or_else(|| "random".to_string());
        let layout = body
            .get_str("layout")
            .unwrap_or_else(|| "random".to_string());
        let win_fame = body
            .get_num("win_fame", Some(WIN_FAME as i64))?
            .unwrap_or(WIN_FAME as i64) as i32;
        if !(MIN_WIN_FAME..=MAX_WIN_FAME).contains(&win_fame) {
            return Err(IllegalAction::new(format!(
                "victory target must be {MIN_WIN_FAME} to {MAX_WIN_FAME} fame"
            )));
        }
        let friendly_bandit = body.get_truthy("friendly_bandit");
        let discard_limit = body
            .get_num("discard_limit", Some(DEFAULT_DISCARD_LIMIT as i64))?
            .unwrap_or(DEFAULT_DISCARD_LIMIT as i64) as i32;
        if discard_limit != 0 && !(5..=MAX_DISCARD_LIMIT).contains(&discard_limit) {
            return Err(IllegalAction::new(format!(
                "discard limit must be 0 (off) or 5 to {MAX_DISCARD_LIMIT}"
            )));
        }
        let harbormaster = body.get_truthy("harbormaster");
        let turn_seconds = body.get_num("turn_seconds", Some(0))?.unwrap_or(0) as u64;
        if !matches!(turn_seconds, 0 | 60 | 90 | 120) {
            return Err(IllegalAction::new(
                "turn timer must be 0, 60, 90, or 120 seconds",
            ));
        }

        Ok(Self {
            opponents: opp as usize,
            level,
            seed,
            seat: seat_opt,
            name,
            review,
            styles,
            dice,
            layout,
            win_fame,
            friendly_bandit,
            discard_limit,
            harbormaster,
            turn_seconds,
            humans,
            mode,
            ..Self::default()
        })
    }
}

pub(crate) fn build_new_record(opts: &NewGameOptions) -> Result<Record, IllegalAction> {
    if !LEVEL_NAMES.contains(&opts.level.as_str())
        || (opts.styles != "mixed" && !STYLE_NAMES.contains(&opts.styles.as_str()))
    {
        return Err(IllegalAction::new("unknown level or style"));
    }
    if !MODES.contains(&opts.mode.as_str()) {
        return Err(IllegalAction::new("unknown game option"));
    }
    let dice = opts
        .dice
        .parse::<DiceMode>()
        .map_err(|_| IllegalAction::new("unknown game option"))?;
    let mut layout = opts
        .layout
        .parse::<Layout>()
        .map_err(|_| IllegalAction::new("unknown game option"))?;

    let human_count = opts.humans.as_ref().map_or(1, Vec::len);
    if opts.opponents + human_count >= 5 {
        layout = Layout::Random;
    }
    let seed = opts.seed.clone().unwrap_or_else(new_seed);
    let mut seats = seat_plan(
        opts.opponents,
        &opts.level,
        &seed,
        opts.seat,
        Some(&opts.name),
        opts.humans.as_deref(),
        &opts.styles,
    )?;
    rotate_bot_names(&mut seats);
    let mut meta = Map::new();
    meta.insert("mode".to_string(), Value::String(opts.mode.clone()));
    if opts.turn_seconds > 0 && opts.mode == "online" {
        meta.insert("turn_seconds".to_string(), json!(opts.turn_seconds));
    }
    if !(MIN_WIN_FAME..=MAX_WIN_FAME).contains(&opts.win_fame)
        || (opts.discard_limit != 0 && !(5..=MAX_DISCARD_LIMIT).contains(&opts.discard_limit))
    {
        return Err(IllegalAction::new("unknown game option"));
    }
    Ok(Record::new(
        seed,
        seats,
        RecordOptions {
            dice,
            layout,
            win_fame: opts.win_fame,
            friendly_bandit: opts.friendly_bandit,
            discard_limit: opts.discard_limit,
            harbormaster: opts.harbormaster,
        },
        meta,
        true,
    ))
}

enum ReviewKind {
    Action(Action),
    Discard([i32; 5]),
    Offer {
        from: usize,
        give: [i32; 5],
        get: [i32; 5],
        accept: bool,
    },
}

struct ReviewJob {
    uid: u64,
    at: usize,
    kind: ReviewKind,
    state: GameState,
    seat: usize,
}

#[cfg(not(target_arch = "wasm32"))]
struct PendingTracker {
    count: Mutex<usize>,
    zero: Condvar,
}

#[cfg(not(target_arch = "wasm32"))]
impl PendingTracker {
    fn new() -> Self {
        Self {
            count: Mutex::new(0),
            zero: Condvar::new(),
        }
    }

    fn inc(&self) {
        let mut c = self
            .count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *c += 1;
    }

    fn dec(&self) {
        let mut c = self
            .count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *c = c.saturating_sub(1);
        if *c == 0 {
            self.zero.notify_all();
        }
    }

    fn get(&self) -> usize {
        *self
            .count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn join(&self) {
        let mut c = self
            .count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *c > 0 {
            c = self
                .zero
                .wait(c)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

struct EmoteEvent {
    id: u64,
    seat: usize,
    kind: String,
    at: MonotonicMark,
}

/// Mutable state of a live game protected by [`WebGame::inner`] (or owned by `LocalSession`).
pub struct WebGameInner {
    pub table: TableCore,
    pub persist: bool,
    pub owner: String,
    #[cfg(not(target_arch = "wasm32"))]
    pub home_dir: PathBuf,
    pub agents: Vec<Option<AIPlayer>>,
    pub tokens: HashMap<String, usize>,
    touched: Arc<AtomicU64>,
    saved_at: f64,
    dirty: bool,
    local_save_pending: bool,
    serial: u64,
    monotonic_epoch: MonotonicMark,
    emote_seq: u64,
    emote: Option<EmoteEvent>,
    last_emote: HashMap<usize, MonotonicMark>,
    turn_clock_key: (bool, usize, usize, usize),
    turn_started: MonotonicMark,
    pub rematch_gid: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    version_tx: Option<watch::Sender<u64>>,
    #[cfg(not(target_arch = "wasm32"))]
    review_tx: Option<mpsc::Sender<Option<ReviewJob>>>,
    #[cfg(not(target_arch = "wasm32"))]
    pending: Arc<PendingTracker>,
    queued_reviews: VecDeque<ReviewJob>,
}

impl WebGameInner {
    fn monotonic_secs(&self) -> f64 {
        monotonic_elapsed(self.monotonic_epoch)
    }

    /// Create an in-memory local game session (no background threads or disk I/O).
    pub fn new_local(opts: NewGameOptions) -> Result<Self, IllegalAction> {
        let rec = build_new_record(&opts)?;
        Self::from_local_record(rec, None, None, opts.review)
    }

    /// Restore or branch an in-memory local game session from a parsed record.
    pub fn from_local_record(
        rec: Record,
        saved: Option<Map<String, Value>>,
        gid: Option<String>,
        review: bool,
    ) -> Result<Self, IllegalAction> {
        Self::from_record(
            rec,
            saved,
            gid,
            review,
            true,
            String::new(),
            #[cfg(not(target_arch = "wasm32"))]
            PathBuf::new(),
            #[cfg(not(target_arch = "wasm32"))]
            None,
            #[cfg(not(target_arch = "wasm32"))]
            None,
            #[cfg(not(target_arch = "wasm32"))]
            Arc::new(PendingTracker::new()),
            Arc::new(AtomicU64::new(now_unix_f64().to_bits())),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn from_record(
        rec: Record,
        saved: Option<Map<String, Value>>,
        gid: Option<String>,
        review: bool,
        persist: bool,
        owner: String,
        #[cfg(not(target_arch = "wasm32"))] home_dir: PathBuf,
        #[cfg(not(target_arch = "wasm32"))] version_tx: Option<watch::Sender<u64>>,
        #[cfg(not(target_arch = "wasm32"))] review_tx: Option<mpsc::Sender<Option<ReviewJob>>>,
        #[cfg(not(target_arch = "wasm32"))] pending: Arc<PendingTracker>,
        touched: Arc<AtomicU64>,
    ) -> Result<Self, IllegalAction> {
        let gid = gid.unwrap_or_else(store::new_id);
        let mut table = TableCore::new(rec, gid, true).map_err(IllegalAction::new)?;
        if table.humans.is_empty() {
            return Err(IllegalAction::new("a game needs at least one human player"));
        }
        for h in &table.humans {
            table.review_on.insert(*h, review);
        }
        let agents: Vec<Option<AIPlayer>> = (0..table.s.n)
            .map(|p| Self::make_agent(&table.s.board, &table.seed, &table.rec.seats[p], p))
            .collect();
        let mut inner = Self {
            table,
            persist,
            owner,
            #[cfg(not(target_arch = "wasm32"))]
            home_dir,
            agents,
            tokens: HashMap::new(),
            touched,
            saved_at: 0.0,
            dirty: false,
            local_save_pending: false,
            serial: 0,
            monotonic_epoch: monotonic_now(),
            emote_seq: 0,
            emote: None,
            last_emote: HashMap::new(),
            turn_clock_key: (false, 0, 0, 0),
            turn_started: monotonic_now(),
            rematch_gid: None,
            #[cfg(not(target_arch = "wasm32"))]
            version_tx,
            #[cfg(not(target_arch = "wasm32"))]
            review_tx,
            #[cfg(not(target_arch = "wasm32"))]
            pending,
            queued_reviews: VecDeque::new(),
        };
        if saved.is_some() || !inner.table.rec.entries.is_empty() {
            restore_inner(&mut inner, saved.as_ref().unwrap_or(&Map::new()))?;
        } else {
            for &h in &inner.table.humans {
                inner.tokens.insert(random_token_12(), h);
            }
            if inner.table.mode == "online" {
                for &h in inner.table.humans.iter().skip(1) {
                    inner.table.open.insert(h);
                }
            }
        }
        inner.turn_clock_key = inner.current_clock_key();
        inner.turn_started = monotonic_now();
        Ok(inner)
    }

    /// Initial view with `"board"` and seat `"tokens"` attached (for `new`, `resume`, `branch`).
    pub fn open_view(&self, only_host_token: bool, since: usize) -> Result<Value, IllegalAction> {
        let Some(&seat) = self.table.humans.first() else {
            return Err(IllegalAction::new("this game has no human players"));
        };
        let mine: &[usize] = if only_host_token {
            &self.table.humans[..1]
        } else {
            &self.table.humans
        };
        let mut out = self.view(Some(seat), since, false);
        if let Some(obj) = out.as_object_mut() {
            obj.insert("board".to_string(), self.table.geometry.clone());
            obj.insert("tokens".to_string(), Value::Object(self.tokens_of(mine)));
        }
        Ok(out)
    }

    /// Execute a live game route shared by both HTTP (`server.rs`) and offline (`local.rs`).
    #[allow(clippy::too_many_arguments)]
    pub fn execute_route(
        &mut self,
        route: &str,
        post: bool,
        body: &JsonBody,
        seat: usize,
        since: &mut usize,
        ep: Option<&str>,
        extra: &mut Map<String, Value>,
    ) -> Result<(), RouteError> {
        match route {
            "board" => {
                extra.insert("board".to_string(), self.table.geometry.clone());
            }
            "state" | "wait" => {}
            "step" if post => {
                self.step(body.get_u64_strict("v"));
            }
            "act" if post => {
                let raw_action = body.get_value("action");
                self.act(raw_action.as_ref(), Some(seat))?;
            }
            "respond" if post => {
                let accept = body.get_truthy("accept");
                let counter = body.get_value("counter");
                self.respond(accept, Some(seat), counter.as_ref())?;
            }
            "offer" if post => {
                let give = body.get_value("give");
                let get = body.get_value("get");
                self.make_offer(give.as_ref(), get.as_ref(), Some(seat))?;
            }
            "undo" if post => {
                let undone = self.undo(Some(seat))?;
                let did_undo = undone.is_some();
                extra.insert(
                    "undone".to_string(),
                    undone.map_or(Value::Null, Value::String),
                );
                if did_undo {
                    *since = 0;
                    extra.insert("reset_log".to_string(), Value::Bool(true));
                }
            }
            "takeback" if post => {
                self.answer_takeback(body.get_truthy("ok"), Some(seat))?;
            }
            "start" if post => {
                if self.table.humans.first().copied() != Some(seat) {
                    return Err(RouteError::forbidden("only the host can start the game"));
                }
                self.fill_with_bots(None);
            }
            "hint" => {
                let h = self.table.hint(Some(seat))?;
                extra.insert("hint".to_string(), h);
            }
            "eval" => {
                extra.insert("eval".to_string(), self.table.evaluate(Some(seat)));
            }
            "dice" => {
                extra.insert("dice_luck".to_string(), json!(self.table.dice_luck()));
            }
            "settings" if post => {
                if body.contains_key("review") {
                    self.table.review_on.insert(seat, body.get_truthy("review"));
                }
                if body.contains_key("mute_offers") {
                    self.mute_offers(seat, body.get_truthy("mute_offers"));
                }
            }
            "emote" if post => {
                let kind = body
                    .get_str("kind")
                    .ok_or_else(|| RouteError::bad("missing emote kind"))?;
                self.send_emote(seat, &kind)?;
            }
            "replace_bot" if post => {
                if self.table.humans.first().copied() != Some(seat) {
                    return Err(RouteError::forbidden(
                        "only the host can replace a player with a bot",
                    ));
                }
                let target = body
                    .get_num("seat", None)?
                    .ok_or_else(|| RouteError::bad("missing seat"))?;
                if target < 0 {
                    return Err(RouteError::bad("invalid seat"));
                }
                self.replace_with_bot(target as usize)?;
            }
            _ => return Err(RouteError::not_found("unknown route")),
        }
        if let Some(ep) = ep
            && ep != self.table.epoch.to_string()
        {
            *since = 0;
            extra.insert("reset_log".to_string(), Value::Bool(true));
        }
        Ok(())
    }

    fn make_agent(board: &Arc<Board>, seed: &Seed, seat: &Seat, p: usize) -> Option<AIPlayer> {
        if seat.is_human() {
            return None;
        }
        let level = seat.level.as_deref().unwrap_or("hard");
        let style = seat.style.as_deref().unwrap_or("balanced");
        let bot_seed = seed.mul_add(7, p as i64);
        AIPlayer::new(Arc::clone(board), level, Some(&bot_seed), style, None).ok()
    }

    fn current_clock_key(&self) -> (bool, usize, usize, usize) {
        (
            self.table.open.is_empty(),
            self.table.s.turn,
            self.table.s.actor(),
            self.table.s.setup_idx,
        )
    }

    pub fn bump(&mut self) {
        self.table.version += 1;
        self.dirty = true;
        let key = self.current_clock_key();
        if key != self.turn_clock_key {
            self.turn_clock_key = key;
            self.turn_started = monotonic_now();
        }
        self.touched
            .store(now_unix_f64().to_bits(), Ordering::Relaxed);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(ref tx) = self.version_tx {
            tx.send_replace(self.table.version);
        }
    }

    pub fn reviewing(&self) -> usize {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.pending.get() + self.queued_reviews.len()
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.queued_reviews.len()
        }
    }

    /// Process one queued local coach review (used by `LocalSession` / WASM worker).
    pub fn drain_one_review(&mut self, reviewer: &mut AIPlayer) -> bool {
        while let Some(job) = self.queued_reviews.pop_front() {
            if !self.is_live(job.uid) {
                continue;
            }
            if let Some(rev) = compute_review(reviewer, job.at, job.kind, job.state, job.seat) {
                self.table.rec.reviews.push(rev);
                self.bump();
                self.save(true);
            }
            return true;
        }
        false
    }

    /// Build the exact lossless JSON save payload (`record + live`) and clear the pending flag.
    pub fn prepare_save_payload(&mut self) -> String {
        let live = self.update_save_meta_and_live();
        self.table
            .rec
            .meta
            .insert("updated".to_string(), Value::from(now_unix_f64()));
        let mut extra = Map::new();
        extra.insert("live".to_string(), Value::Object(live));
        let payload = self.table.rec.dumps_with_extra(Some(&extra));
        self.saved_at = now_unix_f64();
        self.dirty = false;
        self.local_save_pending = false;
        payload
    }

    /// If a local save was requested since the last call, build and return its JSON payload.
    pub fn take_local_save(&mut self) -> Option<String> {
        if !self.local_save_pending {
            return None;
        }
        Some(self.prepare_save_payload())
    }

    pub fn send_emote(&mut self, seat: usize, kind: &str) -> Result<(), IllegalAction> {
        if !EMOTES.contains(&kind) {
            return Err(IllegalAction::new("unknown reaction"));
        }
        let now = monotonic_now();
        if let Some(&prev) = self.last_emote.get(&seat)
            && monotonic_elapsed(prev) < EMOTE_COOLDOWN
        {
            return Err(IllegalAction::new("wait a moment before reacting again"));
        }
        self.last_emote.insert(seat, now);
        self.emote_seq += 1;
        self.emote = Some(EmoteEvent {
            id: self.emote_seq,
            seat,
            kind: kind.to_string(),
            at: now,
        });
        self.bump();
        Ok(())
    }

    fn attach_live_meta(&self, out: &mut Value) {
        let Some(obj) = out.as_object_mut() else {
            return;
        };
        if let Some(ref em) = self.emote
            && monotonic_elapsed(em.at) < EMOTE_TTL
        {
            obj.insert(
                "emote".to_string(),
                json!({ "id": em.id, "seat": em.seat, "kind": em.kind }),
            );
        }
        if let Some(ref next_gid) = self.rematch_gid {
            obj.insert("rematch_gid".to_string(), Value::String(next_gid.clone()));
        }
        if self.table.mode == "online"
            && let Some(&host) = self.table.humans.first()
        {
            obj.insert("host_seat".to_string(), json!(host));
        }
        let ts = self
            .table
            .rec
            .meta
            .get("turn_seconds")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if ts > 0 {
            obj.insert("turn_seconds".to_string(), json!(ts));
            if self.table.s.phase != Phase::Over && self.table.open.is_empty() {
                let left = (ts as f64 - monotonic_elapsed(self.turn_started))
                    .max(0.0)
                    .ceil() as u64;
                obj.insert("turn_left".to_string(), json!(left));
            }
        }
    }

    pub fn view(&self, seat: Option<usize>, since: usize, reveal: bool) -> Value {
        let mut out = self.table.view(seat, since, reveal, self.reviewing());
        self.attach_live_meta(&mut out);
        out
    }

    pub fn spectator_view(&self, since: usize) -> Value {
        let mut out = self.table.spectator_view(since);
        self.attach_live_meta(&mut out);
        out
    }

    pub fn lobby(&self) -> Value {
        self.table.lobby()
    }

    pub fn seat_of(&self, token: Option<&str>) -> Option<usize> {
        let t = token?;
        self.tokens.get(t).copied()
    }

    pub fn tokens_of(&self, seats: &[usize]) -> Map<String, Value> {
        let mut out = Map::new();
        for (t, &q) in &self.tokens {
            if seats.contains(&q) {
                out.insert(q.to_string(), Value::String(t.clone()));
            }
        }
        out
    }

    fn update_save_meta_and_live(&mut self) -> Map<String, Value> {
        store::update_record_meta(&mut self.table.rec, &self.table.s, self.table.human);

        let mut live = Map::new();
        live.insert(
            "offer".to_string(),
            self.table
                .offer
                .as_ref()
                .map_or(Value::Null, TradeOfferState::to_json),
        );
        let mut tok_map = Map::new();
        for (t, &q) in &self.tokens {
            tok_map.insert(t.clone(), json!(q));
        }
        live.insert("tokens".to_string(), Value::Object(tok_map));
        live.insert(
            "open".to_string(),
            json!(self.table.open.iter().copied().collect::<Vec<_>>()),
        );
        live.insert(
            "muted".to_string(),
            json!(self.table.muted.iter().copied().collect::<Vec<_>>()),
        );
        live.insert("epoch".to_string(), json!(self.table.epoch));
        let tb_val = match self.table.takeback {
            Some(ref tb) => {
                let mut ans = Map::new();
                for (&q, &v) in &tb.answers {
                    ans.insert(
                        q.to_string(),
                        match v {
                            Some(b) => Value::Bool(b),
                            None => Value::Null,
                        },
                    );
                }
                json!({ "from": tb.from, "answers": ans })
            }
            None => Value::Null,
        };
        live.insert("takeback".to_string(), tb_val);
        live
    }

    pub fn save(&mut self, force: bool) {
        let now = now_unix_f64();
        if !self.persist || (!force && now - self.saved_at < 3.0) {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !self.home_dir.as_os_str().is_empty() {
            let live = self.update_save_meta_and_live();
            if store::save_in(
                &self.home_dir,
                &self.table.gid,
                &mut self.table.rec,
                &self.owner,
                &live,
            )
            .is_ok()
            {
                self.saved_at = now;
                self.dirty = false;
            }
            return;
        }
        self.local_save_pending = true;
    }

    pub fn join(&mut self, name: Option<&str>) -> Result<(usize, String), IllegalAction> {
        let Some(&seat) = self.table.open.iter().next() else {
            return Err(IllegalAction::new("this game is full"));
        };
        let fallback = format!("Player {}", seat + 1);
        let mut clean = clean_name(name, &fallback);
        if self.table.s.names.iter().any(|n| n == &clean) {
            let prefix: String = clean.chars().take(12).collect();
            clean = clean_name(Some(&format!("{prefix} {}", seat + 1)), &clean);
        }
        self.table.open.remove(&seat);
        self.table.rec.seats[seat].name = clean.clone();
        self.table.s.names[seat] = clean;
        let token = self
            .tokens
            .iter()
            .find_map(|(t, &q)| (q == seat).then(|| t.clone()))
            .unwrap_or_else(|| {
                let t = random_token_12();
                self.tokens.insert(t.clone(), seat);
                t
            });
        self.bump();
        self.save(true);
        Ok((seat, token))
    }

    pub fn fill_with_bots(&mut self, level: Option<&str>) {
        let lvl = level.unwrap_or_else(|| self.table.level()).to_string();
        let mut used: HashSet<String> = self
            .table
            .s
            .names
            .iter()
            .enumerate()
            .filter(|(p, _)| !self.table.open.contains(p))
            .map(|(_, n)| n.clone())
            .collect();
        let used_vec: Vec<String> = used.iter().cloned().collect();
        let open_seats: Vec<usize> = self.table.open.iter().copied().collect();
        let mut fresh = next_bot_names(open_seats.len(), &used_vec).into_iter();
        let mut styles_sorted: Vec<&str> = STYLE_NAMES.to_vec();
        styles_sorted.sort_unstable();
        for seat in open_seats {
            let bot_name = fresh.next().unwrap_or_else(|| format!("Bot {}", seat + 1));
            used.insert(bot_name.clone());
            let mut rng = PyRandom::from_seed(&self.table.seed.mul_add(13, seat as i64));
            let style = *rng.choice(&styles_sorted);
            self.table.rec.seats[seat] = Seat::bot(&bot_name, &lvl, style);
            self.table.s.names[seat] = bot_name;
            self.agents[seat] = Self::make_agent(
                &self.table.s.board,
                &self.table.seed,
                &self.table.rec.seats[seat],
                seat,
            );
            self.tokens.retain(|_, &mut q| q != seat);
        }
        self.table.open.clear();
        self.table.humans = self.table.rec.humans();
        let old_review = self.table.review_on.clone();
        self.table.review_on = self
            .table
            .humans
            .iter()
            .map(|&h| (h, old_review.get(&h).copied().unwrap_or(true)))
            .collect();
        self.bump();
        self.save(true);
    }

    /// Host-only online resilience: convert a disconnected or absent human seat into a bot mid-game.
    pub fn replace_with_bot(&mut self, seat: usize) -> Result<(), IllegalAction> {
        if self.table.mode != "online" {
            return Err(IllegalAction::new(
                "bot takeover is only available in online games",
            ));
        }
        if !self.table.open.is_empty() {
            return Err(IllegalAction::new(
                "wait until the lobby starts (or fill open seats with bots)",
            ));
        }
        if self.table.s.phase == Phase::Over {
            return Err(IllegalAction::new("the game is already over"));
        }
        if seat >= self.table.s.n || self.table.is_bot(seat) {
            return Err(IllegalAction::new("that seat is not a human player"));
        }
        if self.table.humans.first().copied() == Some(seat) {
            return Err(IllegalAction::new("the host cannot replace themselves"));
        }
        let old_name = self.table.s.names[seat].clone();
        let bot_name = if old_name.ends_with(" (bot)") {
            old_name.clone()
        } else {
            format!("{old_name} (bot)")
        };
        let lvl = self.table.level().to_string();
        self.table.rec.seats[seat] = Seat::bot(&bot_name, &lvl, "balanced");
        self.table.s.names[seat] = bot_name;
        self.agents[seat] = Self::make_agent(
            &self.table.s.board,
            &self.table.seed,
            &self.table.rec.seats[seat],
            seat,
        );
        self.tokens.retain(|_, &mut q| q != seat);
        self.table.open.remove(&seat);
        self.table.humans = self.table.rec.humans();
        self.table.review_on.remove(&seat);
        self.table.muted.remove(&seat);
        if self
            .table
            .offer
            .as_ref()
            .is_some_and(|o| o.from == seat || o.answers.contains_key(&seat))
        {
            self.table.offer = None;
        }
        if self.table.takeback.is_some() {
            self.table.takeback = None;
        }
        self.table.history.clear();
        self.note(
            "info",
            Some(seat),
            format!("{old_name} stepped away — bot takes over"),
            None,
        );
        self.bump();
        self.save(true);
        Ok(())
    }

    fn apply_action(&mut self, a: &Action, why: Option<String>) -> Result<(), IllegalAction> {
        self.table.rec.act(&mut self.table.s, a, why)
    }

    fn note(&mut self, kind: &str, p: Option<usize>, msg: impl Into<String>, why: Option<String>) {
        let player = p.map(EventPlayer::Single);
        self.table
            .rec
            .note(&mut self.table.s, kind, player, msg, why.clone());
        if let Some(w) = why.filter(|w| !w.is_empty()) {
            let idx = self.table.s.events.as_ref().map_or(0, |e| e.len() - 1);
            self.table.reasons.insert(idx, w);
        }
    }

    pub fn step(&mut self, version: Option<u64>) {
        if let Some(v) = version
            && v != self.table.version
        {
            return;
        }
        if self.table.s.phase == Phase::Over
            || !self.table.open.is_empty()
            || self.table.takeback.is_some()
            || self.table.offer.as_ref().is_some_and(|o| o.bot)
        {
            return;
        }
        let p = self.table.s.actor();
        let Some(mut agent) = self.agents[p].take() else {
            return;
        };
        self.table.offer = None;
        let (decision, why) = agent.decide(&self.table.s);
        self.agents[p] = Some(agent);

        match decision {
            Decision::Propose { give, get } => {
                self.bot_propose(p, give, get, &why);
            }
            Decision::Action(a) => {
                let n0 = self.table.s.events.as_ref().map_or(0, Vec::len);
                let pub_why = if matches!(a, Action::Roll | Action::End) {
                    None
                } else {
                    let w = public_reason(&why);
                    (!w.is_empty()).then_some(w)
                };
                if self.apply_action(&a, pub_why.clone()).is_ok()
                    && let Some(w) = pub_why
                    && let Some(ref evs) = self.table.s.events
                {
                    for (i, item) in evs.iter().enumerate().skip(n0) {
                        if item.kind != "private" && item.kind != "private_steal" {
                            self.table.reasons.insert(i, w);
                            break;
                        }
                    }
                }
            }
        }
        self.bump();
        let over = self.table.s.phase == Phase::Over;
        self.save(over);
    }

    pub fn bot_propose(&mut self, p: usize, give: [i32; 5], get: [i32; 5], why: &str) {
        let pub_why = public_reason(why);
        let msg = format!(
            "{} offers {} for {}",
            self.table.s.names[p],
            fmt_cards(&give),
            fmt_cards(&get)
        );
        self.note(
            "offer",
            Some(p),
            msg,
            (!pub_why.is_empty()).then_some(pub_why),
        );

        let mut answers = BTreeMap::new();
        for q in 0..self.table.s.n {
            if q == p {
                continue;
            }
            if let Some(agent) = self.agents[q].as_mut() {
                let ok = self.table.s.can_afford(q, &get)
                    && agent.evaluate_offer(&self.table.s, q, p, give, get).0;
                answers.insert(q, Some(ok));
            } else if self.table.s.can_afford(q, &get) && !self.table.muted.contains(&q) {
                answers.insert(q, None);
            }
        }

        let all_answered = !answers.values().any(Option::is_none);
        self.table.offer = Some(TradeOfferState {
            from: p,
            give,
            get,
            answers,
            counters: BTreeMap::new(),
            tries: BTreeMap::new(),
            notes: BTreeMap::new(),
            bot: true,
            due: None,
        });
        if all_answered {
            self.finish_offer();
        }
        self.arm_offer();
    }

    fn arm_offer(&mut self) {
        let due = if self.table.mode == "online" {
            Some(self.monotonic_secs() + OFFER_SECONDS)
        } else {
            None
        };
        if let Some(ref mut o) = self.table.offer {
            o.due = due;
        }
    }

    pub fn expire_offer(&mut self, now_override: Option<f64>) -> bool {
        let now = now_override.unwrap_or_else(|| self.monotonic_secs());
        let Some(ref mut o) = self.table.offer else {
            return false;
        };
        let Some(due) = o.due else {
            return false;
        };
        if now < due {
            return false;
        }
        if self.table.takeback.is_some() {
            o.due = Some(now + OFFER_SECONDS);
            return false;
        }
        o.due = None;
        let late: Vec<usize> = o
            .answers
            .iter()
            .filter_map(|(&q, a)| a.is_none().then_some(q))
            .collect();
        if late.is_empty() {
            return false;
        }
        let is_bot = o.bot;
        for &q in &late {
            let msg = format!("{} doesn't answer in time", self.table.s.names[q]);
            self.note("reply", Some(q), msg, None);
            if let Some(ref mut o) = self.table.offer {
                if is_bot {
                    o.answers.remove(&q);
                } else {
                    o.answers.insert(q, Some(false));
                    o.notes.insert(q, "no answer in time".to_string());
                }
            }
        }
        if is_bot {
            self.finish_offer();
        }
        self.bump();
        self.save(true);
        true
    }

    pub fn mute_offers(&mut self, seat: usize, on: bool) {
        if !on {
            self.table.muted.remove(&seat);
            self.save(true);
            return;
        }
        self.table.muted.insert(seat);
        if self.table.takeback.is_none() {
            self.drop_muted();
        }
        self.save(true);
    }

    fn drop_muted(&mut self) {
        let gone: Vec<usize> = match self.table.offer {
            Some(ref o) if o.bot => o
                .answers
                .iter()
                .filter_map(|(&q, a)| (a.is_none() && self.table.muted.contains(&q)).then_some(q))
                .collect(),
            _ => return,
        };
        if gone.is_empty() {
            return;
        }
        let finish = if let Some(ref mut o) = self.table.offer {
            for q in gone {
                o.answers.remove(&q);
            }
            !o.answers.values().any(Option::is_none)
        } else {
            false
        };
        if finish {
            self.finish_offer();
        }
        self.bump();
        self.save(true);
    }

    fn finish_offer(&mut self) {
        let Some(o) = self.table.offer.take() else {
            return;
        };
        let (p, give, get) = (o.from, o.give, o.get);
        let mut accepters = Vec::new();
        let mut declined = Vec::new();
        for (&q, &ans) in &o.answers {
            let ok = ans == Some(true);
            let msg = format!(
                "{} {}",
                self.table.s.names[q],
                if ok { "accepts" } else { "declines" }
            );
            self.note("reply", Some(q), msg, None);
            if ok {
                accepters.push(q);
            } else if self.agents[q].is_some() && self.table.s.can_afford(q, &get) {
                declined.push(q);
            }
        }
        if !accepters.is_empty() {
            let partner = pick_partner(&self.table.s, &accepters).unwrap();
            let _ = self.apply_action(&Action::Trade { partner, give, get }, None);
            return;
        }
        let counters = bot_counters(&self.table.s, &mut self.agents, p, give, get, &declined);
        let mut best: Option<(f64, usize, [i32; 5], [i32; 5])> = None;
        for (q, g2, t2, _) in counters {
            let (ok, gain) = self.agents[p]
                .as_mut()
                .expect("proposer is bot")
                .accepts_counter(&self.table.s, p, g2, t2);
            self.note(
                "offer",
                Some(q),
                format!(
                    "{} counters: {} for {}",
                    self.table.s.names[q],
                    fmt_cards(&t2),
                    fmt_cards(&g2)
                ),
                None,
            );
            self.note(
                "reply",
                Some(p),
                format!(
                    "{} {}",
                    self.table.s.names[p],
                    if ok { "accepts" } else { "declines" }
                ),
                None,
            );
            if ok && best.is_none_or(|(bg, _, _, _)| gain > bg) {
                best = Some((gain, q, g2, t2));
            }
            if ok {
                break;
            }
        }
        if let Some((_, partner, g2, t2)) = best {
            let _ = self.apply_action(
                &Action::Trade {
                    partner,
                    give: g2,
                    get: t2,
                },
                None,
            );
        }
    }

    fn no_takeback(&self) -> Result<(), IllegalAction> {
        if self.table.takeback.is_some() {
            Err(IllegalAction::new("a take-back is being decided first"))
        } else {
            Ok(())
        }
    }

    fn check_counter(
        &self,
        o: &TradeOfferState,
        h: usize,
        counter: &Value,
    ) -> Result<([i32; 5], [i32; 5]), IllegalAction> {
        let Some(obj) = counter.as_object() else {
            return Err(IllegalAction::new("malformed counter-offer"));
        };
        let give2 = cards(obj.get("give"))?;
        let get2 = cards(obj.get("get"))?;
        let any_give = give2.iter().any(|&x| x > 0);
        let any_get = get2.iter().any(|&x| x > 0);
        let overlap = give2.iter().zip(get2.iter()).any(|(&a, &b)| a > 0 && b > 0);
        if !any_give || !any_get || overlap {
            return Err(IllegalAction::new(
                "a counter-offer needs different cards on each side",
            ));
        }
        if give2 == o.give && get2 == o.get {
            return Err(IllegalAction::new("that is the offer you were made"));
        }
        if !self.table.s.can_afford(h, &get2) {
            return Err(IllegalAction::new("you don't have those cards"));
        }
        if o.bot && o.tries.get(&h).copied().unwrap_or(0) >= COUNTER_TRIES {
            return Err(IllegalAction::new(
                "no more counter-offers: accept or decline",
            ));
        }
        Ok((give2, get2))
    }

    pub fn respond(
        &mut self,
        accept: bool,
        seat: Option<usize>,
        counter: Option<&Value>,
    ) -> Result<(), IllegalAction> {
        let h = seat.unwrap_or(self.table.human);
        self.no_takeback()?;
        let (p, is_bot, orig_give, orig_get, counter_terms) = {
            let Some(ref o) = self.table.offer else {
                return Err(IllegalAction::new("no offer to answer"));
            };
            if !matches!(o.answers.get(&h), Some(None)) {
                return Err(IllegalAction::new("no offer to answer"));
            }
            let ct = match counter {
                Some(c) if !c.is_null() => Some(self.check_counter(o, h, c)?),
                _ => None,
            };
            (o.from, o.bot, o.give, o.get, ct)
        };

        let label = match counter_terms {
            Some((give2, get2)) => format!(
                "counter {}'s offer: {} for {}",
                self.table.s.names[p],
                fmt_cards(&get2),
                fmt_cards(&give2)
            ),
            None => format!(
                "{} {}'s offer",
                if accept { "accept" } else { "decline" },
                self.table.s.names[p]
            ),
        };
        self.snapshot(&label, h);

        match counter_terms {
            Some((give2, get2)) if !is_bot => {
                if let Some(ref mut o) = self.table.offer {
                    o.answers.insert(h, Some(false));
                    o.counters.insert(
                        h,
                        CounterTerms {
                            give: give2,
                            get: get2,
                        },
                    );
                    o.notes.insert(h, "counter-offer".to_string());
                }
            }
            Some((give2, get2)) => {
                let ok = self.table.s.can_afford(p, &give2)
                    && self.agents[p]
                        .as_mut()
                        .expect("proposer is bot")
                        .accepts_counter(&self.table.s, p, give2, get2)
                        .0;
                self.note(
                    "offer",
                    Some(h),
                    format!(
                        "{} counters: {} for {}",
                        self.table.s.names[h],
                        fmt_cards(&get2),
                        fmt_cards(&give2)
                    ),
                    None,
                );
                self.note(
                    "reply",
                    Some(p),
                    format!(
                        "{} {}",
                        self.table.s.names[p],
                        if ok { "accepts" } else { "declines" }
                    ),
                    None,
                );
                if ok {
                    if self.table.review_on.get(&h).copied().unwrap_or(false) {
                        self.queue_review(
                            ReviewKind::Offer {
                                from: p,
                                give: give2,
                                get: get2,
                                accept: true,
                            },
                            h,
                        );
                    }
                    self.table.offer = None;
                    let _ = self.apply_action(
                        &Action::Trade {
                            partner: h,
                            give: give2,
                            get: get2,
                        },
                        None,
                    );
                } else {
                    let pname = self.table.s.names[p].clone();
                    if let Some(ref mut o) = self.table.offer {
                        *o.tries.entry(h).or_insert(0) += 1;
                        o.notes
                            .insert(h, format!("{pname} turned your counter-offer down"));
                    }
                    self.arm_offer();
                }
            }
            None => {
                if self.table.review_on.get(&h).copied().unwrap_or(false) {
                    self.queue_review(
                        ReviewKind::Offer {
                            from: p,
                            give: orig_give,
                            get: orig_get,
                            accept,
                        },
                        h,
                    );
                }
                let finish = if let Some(ref mut o) = self.table.offer {
                    o.answers.insert(h, Some(accept));
                    o.bot && !o.answers.values().any(Option::is_none)
                } else {
                    false
                };
                if finish {
                    self.finish_offer();
                }
            }
        }
        self.bump();
        self.save(true);
        Ok(())
    }

    pub fn act(&mut self, raw: Option<&Value>, seat: Option<usize>) -> Result<(), IllegalAction> {
        let h = seat.unwrap_or(self.table.human);
        if self.table.s.phase == Phase::Over {
            return Err(IllegalAction::new("the game is over"));
        }
        if !self.table.open.is_empty() {
            return Err(IllegalAction::new("waiting for players to join"));
        }
        self.no_takeback()?;
        if self.table.s.actor() != h || self.table.offer.as_ref().is_some_and(|o| o.bot) {
            return Err(IllegalAction::new("not your decision right now"));
        }
        let a = to_action(raw)?;
        if let Action::Trade { partner, give, get } = a {
            let terms = CounterTerms { give, get };
            let agreed = self.table.offer.as_ref().is_some_and(|o| {
                !o.bot
                    && o.from == h
                    && ((o.answers.get(&partner) == Some(&Some(true))
                        && o.give == give
                        && o.get == get)
                        || o.counters.get(&partner) == Some(&terms))
            });
            if !agreed {
                return Err(IllegalAction::new("that player hasn't accepted this trade"));
            }
        }
        if matches!(a, Action::Discard(_) | Action::Trade { .. }) {
            self.table.s.clone_full().apply(&a)?;
        } else if !self.table.s.legal_actions(true).contains(&a) {
            self.table.s.clone_full().apply(&a)?;
            return Err(IllegalAction::new("not a legal move right now"));
        }

        let forced = self.trivial(&a);
        // Rolling when no Ranger can be played has no alternative choice (and dice stay fixed
        // across undo), so skip pushing a checkpoint — Undo rewinds straight to the user's last
        // real decision, matching the CLI's auto-roll behavior for both auto and manual rolls.
        let skip_checkpoint = forced && matches!(a, Action::Roll);
        if !skip_checkpoint {
            let label = match &a {
                Action::Trade { partner, give, get } => format!(
                    "trade {} for {} with {}",
                    fmt_cards(give),
                    fmt_cards(get),
                    self.table.s.names[*partner]
                ),
                Action::Discard(c) => format!("discard {}", fmt_cards(c)),
                _ => describe_action(&self.table.s, &a),
            };
            let at = self.snapshot(&label, h);
            if self.table.review_on.get(&h).copied().unwrap_or(false) {
                if forced {
                    let a_val = a.to_json_value();
                    self.table.rec.reviews.push(json!({
                        "token": at,
                        "at": at,
                        "seat": h,
                        "turn": self.table.s.turn,
                        "phase": self.table.s.phase,
                        "label": label,
                        "best": "only sensible move",
                        "delta": 0.0,
                        "verdict": "forced",
                        "forced": true,
                        "action": a_val,
                        "best_action": a_val,
                    }));
                } else if let Action::Discard(c) = a {
                    self.queue_review(ReviewKind::Discard(c), h);
                } else {
                    self.queue_review(ReviewKind::Action(a.clone()), h);
                }
            }
        }
        self.table.offer = None;
        self.apply_action(&a, None)?;
        self.bump();
        self.save(true);
        Ok(())
    }

    pub fn make_offer(
        &mut self,
        give_raw: Option<&Value>,
        get_raw: Option<&Value>,
        seat: Option<usize>,
    ) -> Result<Value, IllegalAction> {
        let h = seat.unwrap_or(self.table.human);
        self.no_takeback()?;
        if self.table.s.phase != Phase::Main
            || self.table.s.actor() != h
            || !self.table.open.is_empty()
        {
            return Err(IllegalAction::new(
                "you can only offer trades after rolling, on your turn",
            ));
        }
        let give = cards(give_raw)?;
        let get = cards(get_raw)?;
        if !give.iter().any(|&x| x > 0) || !get.iter().any(|&x| x > 0) {
            return Err(IllegalAction::new("pick cards on both sides"));
        }
        if give.iter().zip(get.iter()).any(|(&a, &b)| a > 0 && b > 0) {
            return Err(IllegalAction::new(
                "don't give and ask for the same resource",
            ));
        }
        if give
            .iter()
            .zip(self.table.s.hands[h].iter())
            .any(|(&g, &have)| g > have)
        {
            return Err(IllegalAction::new("you don't have those cards"));
        }

        let mut answers = BTreeMap::new();
        let mut counters = BTreeMap::new();
        let mut notes = BTreeMap::new();
        for q in 0..self.table.s.n {
            if q == h {
                continue;
            }
            let Some(agent) = self.agents[q].as_mut() else {
                if self.table.s.can_afford(q, &get) {
                    answers.insert(q, None);
                } else {
                    answers.insert(q, Some(false));
                    notes.insert(q, "not interested".to_string());
                }
                continue;
            };
            let (ok, gain) = agent.evaluate_offer(&self.table.s, q, h, give, get);
            answers.insert(q, Some(ok));
            let mut why = Self::reply_reason(&self.table.s, q, h, &get, ok, gain);
            if !ok && let Some(c) = agent.counter_offer(&self.table.s, q, h, give, get) {
                counters.insert(
                    q,
                    CounterTerms {
                        give: c.give,
                        get: c.get,
                    },
                );
                why = Some("would do it for more");
            }
            if let Some(w) = why {
                notes.insert(q, w.to_string());
            }
        }
        self.table.offer = Some(TradeOfferState {
            from: h,
            give,
            get,
            answers,
            counters,
            tries: BTreeMap::new(),
            notes,
            bot: false,
            due: None,
        });
        self.arm_offer();
        self.bump();
        Ok(self.table.my_offer_for(h).unwrap_or(Value::Null))
    }

    fn reply_reason(
        s: &GameState,
        q: usize,
        h: usize,
        get: &[i32; 5],
        ok: bool,
        gain: f64,
    ) -> Option<&'static str> {
        if !s.can_afford(q, get) {
            return Some("not interested");
        }
        if ok {
            return None;
        }
        if gain > 0.05 && s.public_fame(h) >= 8 {
            return Some("won't trade with the leader");
        }
        if gain < -0.05 {
            return Some("helps you more than them");
        }
        Some("not worth it to them")
    }

    fn trivial(&self, a: &Action) -> bool {
        let s = &self.table.s;
        if matches!(
            s.phase,
            Phase::PreRoll | Phase::SetupTrail | Phase::FreeTrails
        ) {
            return s.legal_actions(true).len() <= 1;
        }
        if matches!(s.phase, Phase::Main | Phase::Special) && matches!(a, Action::End) {
            return s
                .legal_actions(true)
                .iter()
                .all(|x| matches!(x, Action::End));
        }
        false
    }

    pub fn snapshot(&mut self, label: &str, seat: usize) -> usize {
        let at = self.table.rec.entries.len();
        let agents: Vec<Option<AgentSnapshot>> = self
            .agents
            .iter()
            .map(|a| a.as_ref().map(AIPlayer::save_state))
            .collect();
        self.serial += 1;
        self.table.history.push(UndoPoint {
            state: self.table.s.clone_full(),
            at,
            id: self.serial,
            seat,
            label: label.to_string(),
            offer: self.table.offer.clone(),
            reasons: self.table.reasons.clone(),
            agents: Some(agents),
            asked: false,
        });
        let offer_json = self.table.offer.as_ref().map(TradeOfferState::to_json);
        self.table.rec.mark(seat, label, offer_json);
        at
    }

    pub fn undo(&mut self, seat: Option<usize>) -> Result<Option<String>, IllegalAction> {
        if self.table.history.is_empty() {
            return Err(IllegalAction::new("nothing to undo"));
        }
        if self.table.humans.len() == 1 {
            return Ok(Some(self.do_undo()));
        }
        let seat = seat.unwrap_or(self.table.human);
        self.no_takeback()?;
        if self.table.s.phase == Phase::Over {
            return Err(IllegalAction::new("the game is over"));
        }
        let last = self.table.history.last_mut().unwrap();
        if last.seat != seat {
            return Err(IllegalAction::new(
                "you can only take back your own last decision, before anyone else decides",
            ));
        }
        let others: Vec<usize> = self
            .table
            .humans
            .iter()
            .copied()
            .filter(|&q| q != seat)
            .collect();
        if self.table.mode != "online" || others.is_empty() {
            return Ok(Some(self.do_undo()));
        }
        if last.asked {
            return Err(IllegalAction::new(
                "you already asked to take this one back",
            ));
        }
        last.asked = true;
        let label = last.label.clone();
        let answers = others.into_iter().map(|q| (q, None)).collect();
        self.table.takeback = Some(TakebackState {
            from: seat,
            label,
            answers,
        });
        self.bump();
        self.save(true);
        Ok(None)
    }

    pub fn answer_takeback(&mut self, ok: bool, seat: Option<usize>) -> Result<(), IllegalAction> {
        let seat = seat.unwrap_or(self.table.human);
        let Some(ref tb) = self.table.takeback else {
            return Err(IllegalAction::new(
                "there is no take-back for you to answer",
            ));
        };
        let invalid = (seat != tb.from && !matches!(tb.answers.get(&seat), Some(None)))
            || (seat == tb.from && ok);
        if invalid {
            return Err(IllegalAction::new(
                "there is no take-back for you to answer",
            ));
        }
        let n = self.table.takeback_result.as_ref().map_or(0, |r| r.n) + 1;
        if !ok {
            let tb = self.table.takeback.take().unwrap();
            self.table.takeback_result = Some(TakebackResult {
                n,
                ok: false,
                from: tb.from,
                by: seat,
                label: tb.label,
            });
            self.drop_muted();
            self.bump();
            self.save(true);
            return Ok(());
        }
        let all_yes = if let Some(ref mut tb) = self.table.takeback {
            tb.answers.insert(seat, Some(true));
            tb.answers.values().all(|&a| a == Some(true))
        } else {
            false
        };
        if all_yes {
            let tb = self.table.takeback.take().unwrap();
            self.table.takeback_result = Some(TakebackResult {
                n,
                ok: true,
                from: tb.from,
                by: seat,
                label: tb.label,
            });
            let _ = self.do_undo();
        } else {
            self.bump();
        }
        Ok(())
    }

    pub fn do_undo(&mut self) -> String {
        let h = self.table.history.pop().expect("history non-empty");
        self.table.epoch += 1;
        self.table.s = h.state;
        if let Some(saved_agents) = h.agents {
            for (agent_slot, saved) in self.agents.iter_mut().zip(saved_agents) {
                if let (Some(a), Some(st)) = (agent_slot.as_mut(), saved) {
                    a.restore_state(st);
                }
            }
        }
        self.table.rec.truncate(h.at);
        self.table.offer = h.offer;
        self.arm_offer();
        self.table.reasons = h.reasons;
        self.drop_muted();
        self.bump();
        self.save(true);
        self.table.you(&h.label, Some(h.seat))
    }

    pub fn is_live(&self, uid: u64) -> bool {
        self.table.history.iter().any(|h| h.id == uid)
    }

    fn queue_review(&mut self, kind: ReviewKind, seat: usize) {
        let Some(last) = self.table.history.last() else {
            return;
        };
        let job = ReviewJob {
            uid: last.id,
            at: last.at,
            kind,
            state: self.table.s.clone_full(),
            seat,
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(ref tx) = self.review_tx {
            self.pending.inc();
            if tx.send(Some(job)).is_err() {
                self.pending.dec();
            }
            return;
        }
        self.queued_reviews.push_back(job);
    }
}

/// Thread-safe handle to a live game with async long-poll wakeup and background coach reviews.
#[cfg(not(target_arch = "wasm32"))]
pub struct WebGame {
    pub gid: String,
    pub owner: String,
    inner: Mutex<WebGameInner>,
    touched: Arc<AtomicU64>,
    version_rx: watch::Receiver<u64>,
    alive: Arc<AtomicBool>,
    pending: Arc<PendingTracker>,
}

#[cfg(not(target_arch = "wasm32"))]
impl WebGame {
    pub fn new(opts: NewGameOptions) -> Result<Arc<Self>, IllegalAction> {
        let rec = build_new_record(&opts)?;
        Self::from_parts(
            rec,
            None,
            None,
            opts.review,
            opts.persist,
            opts.owner,
            opts.home_dir,
        )
    }

    /// Deal a fresh board for the exact same table (keeping seated human names and bearer keys).
    pub fn rematch(&self) -> Result<Arc<Self>, IllegalAction> {
        let (rec, saved, review, persist, owner, home_dir) = {
            let guard = self.lock();
            if guard.table.s.phase != Phase::Over {
                return Err(IllegalAction::new("finish the game before a rematch"));
            }
            if let Some(ref existing) = guard.rematch_gid {
                return Err(IllegalAction::new(format!(
                    "rematch already started ({existing})"
                )));
            }
            let mut seats = guard.table.rec.seats.clone();
            rotate_bot_names(&mut seats);
            let mut meta = Map::new();
            meta.insert("mode".to_string(), Value::String(guard.table.mode.clone()));
            if let Some(ts) = guard.table.rec.meta.get("turn_seconds").cloned() {
                meta.insert("turn_seconds".to_string(), ts);
            }
            let rec = Record::new(new_seed(), seats, guard.table.rec.options, meta, true);

            let mut saved = Map::new();
            let mut tok_map = Map::new();
            for (t, &q) in &guard.tokens {
                tok_map.insert(t.clone(), json!(q));
            }
            saved.insert("tokens".to_string(), Value::Object(tok_map));
            saved.insert("open".to_string(), json!([]));
            let review = guard
                .table
                .review_on
                .get(&guard.table.human)
                .copied()
                .unwrap_or(true);
            (
                rec,
                saved,
                review,
                guard.persist,
                guard.owner.clone(),
                guard.home_dir.clone(),
            )
        };
        let next = Self::from_parts(rec, Some(saved), None, review, persist, owner, home_dir)?;
        next.lock().save(true);
        {
            let mut guard = self.lock();
            guard.rematch_gid = Some(next.gid.clone());
            guard.bump();
        }
        Ok(next)
    }

    pub fn resume_in(
        home_dir: &Path,
        gid: &str,
        upto: Option<usize>,
        persist: bool,
        owner: &str,
    ) -> Result<Arc<Self>, String> {
        let (rec, saved) = store::load_in(home_dir, gid, owner).map_err(|e| e.to_string())?;
        if let Some(cut) = upto {
            return Self::from_parts(
                rec.branch(gid, cut),
                Some(Map::new()),
                None,
                true,
                persist,
                owner.to_string(),
                home_dir.to_path_buf(),
            )
            .map_err(|e| e.to_string());
        }
        Self::from_parts(
            rec,
            Some(saved),
            Some(gid.to_string()),
            true,
            persist,
            owner.to_string(),
            home_dir.to_path_buf(),
        )
        .map_err(|e| e.to_string())
    }

    fn from_parts(
        rec: Record,
        saved: Option<Map<String, Value>>,
        gid: Option<String>,
        review: bool,
        persist: bool,
        owner: String,
        home_dir: PathBuf,
    ) -> Result<Arc<Self>, IllegalAction> {
        let (version_tx, version_rx) = watch::channel(0u64);
        let (review_tx, review_rx) = mpsc::channel::<Option<ReviewJob>>();
        let alive = Arc::new(AtomicBool::new(true));
        let pending = Arc::new(PendingTracker::new());
        let touched = Arc::new(AtomicU64::new(now_unix_f64().to_bits()));

        let inner = WebGameInner::from_record(
            rec,
            saved,
            gid,
            review,
            persist,
            owner.clone(),
            home_dir,
            Some(version_tx),
            Some(review_tx),
            Arc::clone(&pending),
            Arc::clone(&touched),
        )?;
        let gid = inner.table.gid.clone();
        let board_for_worker = Arc::clone(&inner.table.s.board);
        let seed_for_worker = inner.table.seed.clone();

        let game = Arc::new(Self {
            gid,
            owner,
            inner: Mutex::new(inner),
            touched,
            version_rx,
            alive: Arc::clone(&alive),
            pending: Arc::clone(&pending),
        });

        let weak = Arc::downgrade(&game);
        let _ = std::thread::Builder::new()
            .name("hexfield-review".to_string())
            .spawn(move || {
                let mut reviewer = AIPlayer::hard(board_for_worker, Some(&seed_for_worker));
                while let Ok(Some(job)) = review_rx.recv() {
                    let result = (|| {
                        let g = weak.upgrade()?;
                        if !g.alive.load(Ordering::Acquire) {
                            return None;
                        }
                        let still_live = {
                            let guard = g.lock();
                            guard.is_live(job.uid)
                        };
                        if !still_live {
                            return None;
                        }
                        let rev =
                            compute_review(&mut reviewer, job.at, job.kind, job.state, job.seat)?;
                        let mut guard = g.lock();
                        if g.alive.load(Ordering::Acquire) && guard.is_live(job.uid) {
                            guard.table.rec.reviews.push(rev);
                            guard.bump();
                            if guard.table.s.phase == Phase::Over {
                                guard.save(true);
                            }
                        }
                        Some(())
                    })();
                    let _ = result;
                    pending.dec();
                }
            });

        Ok(game)
    }

    pub fn lock(&self) -> MutexGuard<'_, WebGameInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn touched(&self) -> f64 {
        f64::from_bits(self.touched.load(Ordering::Relaxed))
    }

    pub fn close(&self) {
        let was_alive = self.alive.swap(false, Ordering::AcqRel);
        let mut guard = self.lock();
        if was_alive || guard.dirty {
            guard.save(true);
        }
        if was_alive {
            // Wake any open long-polls cleanly.
            let v = guard.table.version;
            if let Some(ref tx) = guard.version_tx {
                tx.send_replace(v);
            }
            if let Some(ref tx) = guard.review_tx {
                let _ = tx.send(None);
            }
        }
    }

    /// Wait asynchronously until `version != self.version` (or timeout / close).
    pub async fn wait(&self, version: u64, timeout: Duration) {
        if !self.alive.load(Ordering::Acquire) {
            return;
        }
        let mut rx = self.version_rx.clone();
        if *rx.borrow_and_update() != version {
            return;
        }
        let alive = Arc::clone(&self.alive);
        let _ = tokio::time::timeout(timeout, async move {
            let _ = rx
                .wait_for(|&v| v != version || !alive.load(Ordering::Acquire))
                .await;
        })
        .await;
    }

    /// Block until all queued background reviews have completed (for tests).
    pub fn join_reviews(&self) {
        self.pending.join();
    }
}

fn restore_inner(
    inner: &mut WebGameInner,
    saved: &Map<String, Value>,
) -> Result<(), IllegalAction> {
    let entries = inner.table.rec.entries.clone();
    for (i, entry) in entries.iter().enumerate() {
        if let Entry::Mark { seat, label, extra } = entry {
            if *seat >= inner.table.s.n {
                return Err(IllegalAction::new("mark seat out of range"));
            }
            let offer = extra.as_ref().and_then(TradeOfferState::from_json);
            inner.serial += 1;
            inner.table.history.push(UndoPoint {
                state: inner.table.s.clone_full(),
                at: i,
                id: inner.serial,
                seat: *seat,
                label: label.clone(),
                offer,
                reasons: inner.table.reasons.clone(),
                agents: None,
                asked: false,
            });
            continue;
        }
        if let Some((ev_idx, why)) = Record::play(&mut inner.table.s, entry)? {
            inner.table.reasons.insert(ev_idx, why);
        }
    }

    inner.table.offer = saved.get("offer").and_then(TradeOfferState::from_json);
    inner.arm_offer();

    if let Some(tok_obj) = saved.get("tokens").and_then(Value::as_object) {
        for (t, v) in tok_obj {
            if let Some(q) = v.as_u64().map(|x| x as usize)
                && inner.table.humans.contains(&q)
            {
                inner.tokens.insert(t.clone(), q);
            }
        }
    }
    let humans = inner.table.humans.clone();
    for h in humans {
        if !inner.tokens.values().any(|&q| q == h) {
            inner.tokens.insert(random_token_12(), h);
        }
    }

    if let Some(open_arr) = saved.get("open").and_then(Value::as_array) {
        for v in open_arr {
            if let Some(q) = v.as_u64().map(|x| x as usize)
                && inner.table.humans.contains(&q)
            {
                inner.table.open.insert(q);
            }
        }
    }
    if let Some(muted_arr) = saved.get("muted").and_then(Value::as_array) {
        for v in muted_arr {
            if let Some(q) = v.as_u64().map(|x| x as usize)
                && inner.table.humans.contains(&q)
            {
                inner.table.muted.insert(q);
            }
        }
    }
    if let Some(ep) = saved.get("epoch").and_then(Value::as_u64) {
        inner.table.epoch = ep as usize;
    }
    if let Some(tb) = saved.get("takeback").and_then(Value::as_object)
        && let Some(from) = tb.get("from").and_then(Value::as_u64).map(|x| x as usize)
        && let Some(last) = inner.table.history.last_mut()
        && last.seat == from
    {
        last.asked = true;
        let label = last.label.clone();
        let mut answers = BTreeMap::new();
        if let Some(ans_obj) = tb.get("answers").and_then(Value::as_object) {
            for (k, v) in ans_obj {
                if let Ok(q) = k.parse::<usize>()
                    && inner.table.humans.contains(&q)
                {
                    let val = match v {
                        Value::Null => None,
                        Value::Bool(b) => Some(*b),
                        _ => None,
                    };
                    answers.insert(q, val);
                }
            }
        }
        inner.table.takeback = Some(TakebackState {
            from,
            label,
            answers,
        });
    }
    Ok(())
}

fn compute_review(
    coach: &mut AIPlayer,
    at: usize,
    kind: ReviewKind,
    s: GameState,
    h: usize,
) -> Option<Value> {
    let (delta, best_desc, label, mine_a, best_a, kind_str) = match kind {
        ReviewKind::Offer {
            from,
            give,
            get,
            accept,
        } => {
            let (_, _, rev) = coach.review_offer(&s, h, from, give, get, accept);
            let label = format!(
                "{} {}'s offer",
                if accept { "accept" } else { "decline" },
                s.names[from]
            );
            (
                rev.delta,
                rev.best_why,
                label,
                Value::Null,
                Value::Null,
                "offer",
            )
        }
        ReviewKind::Discard(counts) => {
            let rev = coach.review_discard(&s, h, counts);
            let label = format!("discard {}", fmt_cards(&counts));
            (
                rev.delta,
                rev.best_why,
                label,
                Value::Null,
                Value::Null,
                s.phase.as_str(),
            )
        }
        ReviewKind::Action(a) => {
            let rev = coach.review_move(&s, &a, 1)?;
            let best_step = rev.best_step?;
            let mut best_desc = describe(&s, &best_step);
            if matches!(s.phase, Phase::Main | Phase::Special)
                && let Some(rest) = rev.best_why.strip_prefix("plan:")
            {
                best_desc = rest.trim_start().to_string();
            } else if !rev.best_why.is_empty()
                && matches!(
                    s.phase,
                    Phase::SetupSettle | Phase::SetupTrail | Phase::Bandit
                )
            {
                best_desc = format!("{best_desc} — {}", rev.best_why);
            }
            let label = match &a {
                Action::Trade { partner, give, get } => format!(
                    "trade {} for {} with {}",
                    fmt_cards(give),
                    fmt_cards(get),
                    s.names[*partner]
                ),
                _ => describe_action(&s, &a),
            };
            (
                rev.delta,
                best_desc,
                label,
                a.to_json_value(),
                best_step.to_json_value(),
                s.phase.as_str(),
            )
        }
    };

    Some(json!({
        "token": at,
        "at": at,
        "seat": h,
        "action": mine_a,
        "best_action": best_a,
        "turn": s.turn,
        "phase": s.phase,
        "kind": kind_str,
        "label": label,
        "best": best_desc,
        "delta": round3(delta),
        "verdict": verdict_name(delta),
        "forced": false,
    }))
}

// ------------------------------------------------------------------ Replay

#[derive(Debug, Clone)]
struct ReplayMark {
    k: usize,
    at: usize,
    seat: usize,
    label: String,
    review: Option<Value>,
}

impl ReplayMark {
    fn to_json(&self) -> Value {
        json!({
            "k": self.k,
            "at": self.at,
            "seat": self.seat,
            "label": self.label,
            "review": self.review,
        })
    }
}

pub struct ReplayInner {
    pub table: TableCore,
    touched: Arc<AtomicU64>,
    pub total: usize,
    pub k: usize,
    cuts: Vec<usize>,
    marks: Vec<ReplayMark>,
    check: BTreeMap<usize, (GameState, HashMap<usize, String>)>,
    at: usize,
}

impl ReplayInner {
    const EVERY: usize = 40;

    pub(crate) fn new(gid: String, rec: Record, touched: Arc<AtomicU64>) -> Result<Self, String> {
        let entries = rec.entries.clone();
        let mut cuts = Vec::new();
        let mut i = 0usize;
        while i <= entries.len() {
            let mut j = i;
            while j < entries.len() && !entries[j].is_action() {
                j += 1;
            }
            cuts.push(j);
            i = j + 1;
        }
        if cuts.len() > 1 {
            *cuts.last_mut().unwrap() = entries.len();
        }
        let total = cuts.len().saturating_sub(1);

        let by_at: HashMap<usize, Value> = rec
            .reviews
            .iter()
            .filter_map(|r| {
                r.get("at")
                    .and_then(Value::as_u64)
                    .map(|at| (at as usize, r.clone()))
            })
            .collect();
        let mut marks = Vec::new();
        let mut k = 0usize;
        for (idx, e) in entries.iter().enumerate() {
            match e {
                Entry::Action { .. } => k += 1,
                Entry::Mark { seat, label, .. } => {
                    marks.push(ReplayMark {
                        k,
                        at: idx,
                        seat: *seat,
                        label: label.clone(),
                        review: by_at.get(&idx).cloned(),
                    });
                }
                Entry::Log { .. } => {}
            }
        }

        let table = TableCore::new(rec, gid, false)?;
        let mut inner = Self {
            table,
            touched,
            total,
            k: 0,
            cuts,
            marks,
            check: BTreeMap::new(),
            at: 0,
        };
        inner.save_check();
        inner.seek(0);
        Ok(inner)
    }

    fn save_check(&mut self) {
        self.check.insert(
            self.at,
            (self.table.s.clone_full(), self.table.reasons.clone()),
        );
    }

    pub fn seek(&mut self, k_raw: i64) -> usize {
        let k = k_raw.clamp(0, self.total as i64) as usize;
        let target = self.cuts[k];
        if target < self.at
            && let Some((&base, (st, reasons))) = self.check.range(..=target).next_back()
        {
            self.table.s = st.clone_full();
            self.table.reasons = reasons.clone();
            self.at = base;
        }
        while self.at < target {
            let e = &self.table.rec.entries[self.at];
            if let Ok(Some((ev_idx, why))) = Record::play(&mut self.table.s, e) {
                self.table.reasons.insert(ev_idx, why);
            }
            self.at += 1;
            if self.at.is_multiple_of(Self::EVERY) && !self.check.contains_key(&self.at) {
                self.save_check();
            }
        }
        self.k = k;
        self.touched
            .store(now_unix_f64().to_bits(), Ordering::Relaxed);
        k
    }

    pub fn view(&self, seat: Option<usize>, since: usize, reveal: bool) -> Value {
        let mut out = self.table.view(seat, since, reveal, 0);
        let h = out["human"].as_u64().unwrap_or(0) as usize;
        let decision = self
            .marks
            .iter()
            .rfind(|m| m.k == self.k && m.seat == h)
            .map(ReplayMark::to_json);
        let marks: Vec<Value> = self
            .marks
            .iter()
            .filter(|m| m.seat == h)
            .map(|m| {
                let verdict = m
                    .review
                    .as_ref()
                    .and_then(|r| r.get("verdict"))
                    .cloned()
                    .unwrap_or(Value::Null);
                let delta = m
                    .review
                    .as_ref()
                    .and_then(|r| r.get("delta"))
                    .cloned()
                    .unwrap_or_else(|| json!(0));
                json!({
                    "k": m.k,
                    "verdict": verdict,
                    "delta": delta,
                })
            })
            .collect();
        let finished = self.finished();
        if let Some(obj) = out.as_object_mut() {
            obj.insert(
                "replay".to_string(),
                json!({
                    "k": self.k,
                    "total": self.total,
                    "reveal": reveal,
                    "decision": decision,
                    "marks": marks,
                    "finished": finished,
                    "seats": self.table.humans,
                    "entry": self.cuts[self.k],
                }),
            );
        }
        out
    }

    pub fn hint_here(&mut self, seat: Option<usize>) -> Result<Value, IllegalAction> {
        let h = seat.unwrap_or(self.table.human);
        if self.table.s.phase == Phase::Over || self.table.s.actor() != h {
            return Err(IllegalAction::new("it isn't this player's decision here"));
        }
        self.table.hint(Some(h))
    }

    pub fn finished(&self) -> bool {
        self.table.rec.is_finished()
    }

    /// Execute `replay` or `replay_hint` query handling identically for HTTP and offline play.
    pub fn handle_query(
        &mut self,
        is_hint: bool,
        k_str: Option<&str>,
        seat_str: Option<&str>,
        reveal: bool,
        since: usize,
    ) -> Result<Value, RouteError> {
        let k: i64 = k_str
            .unwrap_or("0")
            .parse()
            .map_err(|_| RouteError::bad("k and seat must be numbers"))?;
        let seat_i64: i64 = match seat_str {
            Some(s) => s
                .parse()
                .map_err(|_| RouteError::bad("k and seat must be numbers"))?,
            None => self.table.human as i64,
        };
        if seat_i64 < 0 || (seat_i64 as usize) >= self.table.s.n {
            return Err(RouteError::bad("no such seat"));
        }
        let seat = seat_i64 as usize;
        if !self.finished() && (seat != self.table.human || reveal) {
            return Err(RouteError::forbidden(
                "the other hands show once the game is over",
            ));
        }
        self.seek(k);
        if is_hint {
            let hint = self.hint_here(Some(seat))?;
            return Ok(json!({ "hint": hint }));
        }
        let mut out = self.view(Some(seat), since, reveal);
        if let Some(obj) = out.as_object_mut() {
            obj.insert("board".to_string(), self.table.geometry.clone());
        }
        Ok(out)
    }
}

/// Thread-safe handle to a saved-game [`Replay`].
pub struct Replay {
    pub gid: String,
    inner: Mutex<ReplayInner>,
    touched: Arc<AtomicU64>,
}

impl Replay {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_in(home_dir: &Path, gid: &str, owner: &str) -> Result<Arc<Self>, String> {
        let (rec, _) = store::load_in(home_dir, gid, owner).map_err(|e| e.to_string())?;
        Self::from_record(gid.to_string(), rec)
    }

    pub fn from_record(gid: String, rec: Record) -> Result<Arc<Self>, String> {
        let touched = Arc::new(AtomicU64::new(now_unix_f64().to_bits()));
        let inner = ReplayInner::new(gid.clone(), rec, Arc::clone(&touched))?;
        Ok(Arc::new(Self {
            gid,
            inner: Mutex::new(inner),
            touched,
        }))
    }

    pub fn touched(&self) -> f64 {
        f64::from_bits(self.touched.load(Ordering::Relaxed))
    }

    pub fn lock(&self) -> MutexGuard<'_, ReplayInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
