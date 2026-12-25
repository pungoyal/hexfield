//! Saved games and coach statistics on disk (`$HEXFIELD_HOME/games`).
//!
//! Each game is one JSON file (see [`crate::record`]), written atomically after every
//! decision via a `.tmp` sibling + rename. Statistics are computed directly from the
//! finished solo game files.
//!
//! On a server with accounts each account's games live in `games/users/<account id>`;
//! `owner = ""` is `games/` itself.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use chrono::Local;
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use crate::record::{READABLE_VERSIONS, Record, RecordError, Seat, now_unix_f64};
use crate::rng::{Seed, fill_secure_random};

pub const KEEP: usize = 200;

/// Map a decision phase/kind to its coach statistics group name.
pub fn phase_group(phase_or_kind: &str) -> &'static str {
    match phase_or_kind {
        "setup_village" | "setup_trail" => "opening",
        "main" | "special_build" | "free_trails" => "building and trading",
        "pre_roll" => "rangers",
        "move_bandit" => "bandit",
        "discard" => "discards",
        "offer" => "trade offers",
        _ => "other",
    }
}

/// Validate game id matching `^[0-9]{8}-[0-9]{6}-[0-9a-f]{6}$`.
pub fn is_valid_id(gid: &str) -> bool {
    let b = gid.as_bytes();
    if b.len() != 22 || b[8] != b'-' || b[15] != b'-' {
        return false;
    }
    b[0..8].iter().all(u8::is_ascii_digit)
        && b[9..15].iter().all(u8::is_ascii_digit)
        && b[16..22]
            .iter()
            .all(|&c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// Validate account owner id matching `^[0-9a-f]{32}$`.
pub fn is_valid_owner(owner: &str) -> bool {
    owner.len() == 32
        && owner
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

#[derive(Debug)]
pub enum StoreError {
    BadId(String),
    BadOwner(String),
    Record(RecordError),
    Io(std::io::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::BadId(m) | StoreError::BadOwner(m) => f.write_str(m),
            StoreError::Record(e) => write!(f, "{e}"),
            StoreError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        StoreError::Io(e)
    }
}

impl From<RecordError> for StoreError {
    fn from(e: RecordError) -> Self {
        StoreError::Record(e)
    }
}

/// Default Hexfield data directory (`$HEXFIELD_HOME` or `~/.hexfield`).
pub fn home() -> PathBuf {
    if let Ok(val) = std::env::var("HEXFIELD_HOME")
        && !val.is_empty()
    {
        return PathBuf::from(val);
    }
    let base = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join(".hexfield")
}

/// Ensure and return the games directory for `owner` under `home_dir` (mode `0700` on Unix).
pub fn games_dir_in(home_dir: &Path, owner: &str) -> Result<PathBuf, StoreError> {
    let mut dir = home_dir.join("games");
    if !owner.is_empty() {
        if !is_valid_owner(owner) {
            return Err(StoreError::BadOwner("bad owner".to_string()));
        }
        dir = dir.join("users").join(owner);
    }
    create_dir_0700(&dir)?;
    Ok(dir)
}

pub fn games_dir(owner: &str) -> Result<PathBuf, StoreError> {
    games_dir_in(&home(), owner)
}

fn create_dir_0700(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// Format a new game id matching Python's `YYYYMMDD-HHMMSS-<6 hex>`.
pub fn new_id() -> String {
    let mut bytes = [0u8; 3];
    let _ = fill_secure_random(&mut bytes);
    format!(
        "{}-{:02x}{:02x}{:02x}",
        Local::now().format("%Y%m%d-%H%M%S"),
        bytes[0],
        bytes[1],
        bytes[2]
    )
}

fn game_path_in(home_dir: &Path, gid: &str, owner: &str) -> Result<PathBuf, StoreError> {
    if !is_valid_id(gid) {
        return Err(StoreError::BadId("bad game id".to_string()));
    }
    Ok(games_dir_in(home_dir, owner)?.join(format!("{gid}.json")))
}

/// Atomically save a game record (writes to a `.tmp` sibling and renames into place).
pub fn save_in(
    home_dir: &Path,
    gid: &str,
    record: &mut Record,
    owner: &str,
    live: &Map<String, Value>,
) -> Result<(), StoreError> {
    record
        .meta
        .insert("updated".to_string(), Value::from(now_unix_f64()));
    let path = game_path_in(home_dir, gid, owner)?;
    let parent = path.parent().expect("game path has parent");
    let mut rand_bytes = [0u8; 6];
    let _ = fill_secure_random(&mut rand_bytes);
    let tmp_name = format!(
        ".{gid}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}.tmp",
        rand_bytes[0], rand_bytes[1], rand_bytes[2], rand_bytes[3], rand_bytes[4], rand_bytes[5]
    );
    let tmp_path = parent.join(tmp_name);

    let mut extra = Map::new();
    extra.insert("live".to_string(), Value::Object(live.clone()));
    let payload = record.dumps_with_extra(Some(&extra));

    let write_res = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp_path)?;
        f.write_all(payload.as_bytes())?;
        f.flush()?;
        drop(f);
        fs::rename(&tmp_path, &path)?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(StoreError::Io(e));
    }
    Ok(())
}

pub fn save(
    gid: &str,
    record: &mut Record,
    owner: &str,
    live: &Map<String, Value>,
) -> Result<(), StoreError> {
    save_in(&home(), gid, record, owner, live)
}

/// Load a saved game record and its `live` map.
pub fn load_in(
    home_dir: &Path,
    gid: &str,
    owner: &str,
) -> Result<(Record, Map<String, Value>), StoreError> {
    let path = game_path_in(home_dir, gid, owner)?;
    let text = fs::read_to_string(&path)?;
    Ok(Record::loads_with_live(&text)?)
}

pub fn load(gid: &str, owner: &str) -> Result<(Record, Map<String, Value>), StoreError> {
    load_in(&home(), gid, owner)
}

/// Delete a saved game file. Returns `Ok(true)` if removed, `Ok(false)` if it did not exist.
pub fn delete_in(home_dir: &Path, gid: &str, owner: &str) -> Result<bool, StoreError> {
    let path = game_path_in(home_dir, gid, owner)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(StoreError::Io(e)),
    }
}

pub fn delete(gid: &str, owner: &str) -> Result<bool, StoreError> {
    delete_in(&home(), gid, owner)
}

/// Remove every saved game of an account.
pub fn delete_owner_in(home_dir: &Path, owner: &str) {
    if is_valid_owner(owner) {
        let _ = fs::remove_dir_all(home_dir.join("games").join("users").join(owner));
    }
}

pub fn delete_owner(owner: &str) {
    delete_owner_in(&home(), owner);
}

/// Whose saved online game `gid` is, or `None`.
pub fn online_owner_in(home_dir: &Path, gid: &str) -> Option<String> {
    if !is_valid_id(gid) {
        return None;
    }
    let users_dir = home_dir.join("games").join("users");
    let mut owners = vec![String::new()];
    if let Ok(rd) = fs::read_dir(&users_dir) {
        let mut user_owners: Vec<String> = rd
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| is_valid_owner(name))
            .collect();
        user_owners.sort();
        owners.extend(user_owners);
    }
    for owner in owners {
        let path = match game_path_in(home_dir, gid, &owner) {
            Ok(p) => p,
            Err(_) => continue,
        };
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(header) = serde_json::from_str::<SummaryFile>(&text) else {
            continue;
        };
        if header
            .meta
            .as_ref()
            .and_then(|m| m.get("mode"))
            .and_then(Value::as_str)
            == Some("online")
        {
            return Some(owner);
        }
    }
    None
}

pub fn online_owner(gid: &str) -> Option<String> {
    online_owner_in(&home(), gid)
}

// ------------------------------------------------------------------ listing

#[derive(Debug, Clone, PartialEq, Eq)]
enum CachedVersion {
    Int(i64),
    Other,
}

type CacheKey = (PathBuf, u128, u64);

static VERSION_CACHE: LazyLock<Mutex<HashMap<CacheKey, CachedVersion>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Summary entry returned by [`list_games`] (wire-compatible with `store._summary`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameSummary {
    pub id: String,
    pub seed: Option<String>,
    pub created: Option<f64>,
    pub updated: Option<f64>,
    pub mode: String,
    pub finished: bool,
    pub result: Option<Value>,
    pub coach: Option<Value>,
    pub players: Vec<Seat>,
    pub options: Map<String, Value>,
    pub moves: usize,
    pub round: u64,
}

/// Lightweight parser for game files during listing that keeps `seed` lossless via `RawValue`.
struct SummaryFile {
    version: Option<Value>,
    seed: Option<Box<RawValue>>,
    seats: Option<Vec<Seat>>,
    options: Option<Map<String, Value>>,
    meta: Option<Map<String, Value>>,
    entries: Option<Vec<Value>>,
}

impl<'de> Deserialize<'de> for SummaryFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = SummaryFile;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a game JSON object")
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = SummaryFile {
                    version: None,
                    seed: None,
                    seats: None,
                    options: None,
                    meta: None,
                    entries: None,
                };
                let mut raw_seats: Option<Value> = None;
                let mut raw_options: Option<Value> = None;
                let mut raw_meta: Option<Value> = None;
                let mut raw_entries: Option<Value> = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "version" => out.version = Some(map.next_value()?),
                        "seed" => out.seed = Some(map.next_value::<Box<RawValue>>()?),
                        "seats" => raw_seats = Some(map.next_value()?),
                        "options" => raw_options = Some(map.next_value()?),
                        "meta" => raw_meta = Some(map.next_value()?),
                        "entries" => raw_entries = Some(map.next_value()?),
                        _ => {
                            let _ = map.next_value::<de::IgnoredAny>()?;
                        }
                    }
                }
                let readable = out
                    .version
                    .as_ref()
                    .and_then(|v| if v.is_boolean() { None } else { v.as_i64() })
                    .is_some_and(|v| READABLE_VERSIONS.iter().any(|&r| r as i64 == v));
                out.meta = raw_meta.and_then(|v| match v {
                    Value::Object(m) => Some(m),
                    _ => None,
                });
                if readable {
                    out.seats = raw_seats.and_then(|v| serde_json::from_value(v).ok());
                    out.options = raw_options.and_then(|v| match v {
                        Value::Object(m) => Some(m),
                        _ => None,
                    });
                    out.entries = raw_entries.and_then(|v| match v {
                        Value::Array(a) => Some(a),
                        _ => None,
                    });
                }
                Ok(out)
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

fn is_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
    }
}

fn scan_files(
    home_dir: &Path,
    owner: &str,
) -> Result<Vec<(u128, String, PathBuf, u64)>, StoreError> {
    let dir = games_dir_in(home_dir, owner)?;
    let mut files = Vec::new();
    for entry in fs::read_dir(&dir)?.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(gid) = name.strip_suffix(".json") else {
            continue;
        };
        if !is_valid_id(gid) {
            continue;
        }
        let path = dir.join(&name);
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        files.push((mtime, gid.to_string(), path, meta.len()));
    }
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    Ok(files)
}

fn read_and_cache(key: &CacheKey) -> Option<SummaryFile> {
    let parsed = fs::read_to_string(&key.0)
        .ok()
        .and_then(|text| serde_json::from_str::<SummaryFile>(&text).ok());
    let cached = match parsed
        .as_ref()
        .and_then(|d| d.version.as_ref())
        .and_then(|v| if v.is_boolean() { None } else { v.as_i64() })
    {
        Some(v) => CachedVersion::Int(v),
        None => CachedVersion::Other,
    };
    let mut cache = VERSION_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() > 5000 {
        cache.clear();
    }
    cache.insert(key.clone(), cached);
    parsed
}

fn is_readable_version(v: &CachedVersion) -> bool {
    match *v {
        CachedVersion::Int(n) => READABLE_VERSIONS.iter().any(|&r| r as i64 == n),
        CachedVersion::Other => false,
    }
}

fn build_summary(gid: String, data: SummaryFile) -> GameSummary {
    let meta = data.meta.unwrap_or_default();
    let finished = is_truthy(meta.get("result"));
    let seed = if finished {
        data.seed.and_then(|raw| {
            Seed::from_raw_json(&raw)
                .ok()
                .map(|s| s.to_decimal_string())
        })
    } else {
        None
    };
    let moves = data
        .entries
        .unwrap_or_default()
        .iter()
        .filter(|e| e.as_array().and_then(|a| a.first()).and_then(Value::as_str) == Some("a"))
        .count();
    GameSummary {
        id: gid,
        seed,
        created: meta.get("created").and_then(Value::as_f64),
        updated: meta.get("updated").and_then(Value::as_f64),
        mode: meta
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("solo")
            .to_string(),
        finished,
        result: meta.get("result").filter(|v| !v.is_null()).cloned(),
        coach: meta.get("coach").filter(|v| !v.is_null()).cloned(),
        players: data.seats.unwrap_or_default(),
        options: data.options.unwrap_or_default(),
        moves,
        round: meta.get("round").and_then(Value::as_u64).unwrap_or(0),
    }
}

/// List the newest `limit` games this version can open (skips unreadable files).
pub fn list_games_in(
    home_dir: &Path,
    limit: usize,
    owner: &str,
) -> Result<Vec<GameSummary>, StoreError> {
    let mut out = Vec::new();
    for (mtime, gid, path, size) in scan_files(home_dir, owner)? {
        if out.len() >= limit {
            break;
        }
        let key = (path, mtime, size);
        let skip = {
            let cache = VERSION_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            cache.get(&key).is_some_and(|v| !is_readable_version(v))
        };
        if skip {
            continue;
        }
        let Some(data) = read_and_cache(&key) else {
            continue;
        };
        let readable = data
            .version
            .as_ref()
            .and_then(|v| if v.is_boolean() { None } else { v.as_i64() })
            .is_some_and(|v| READABLE_VERSIONS.iter().any(|&r| r as i64 == v));
        if readable {
            out.push(build_summary(gid, data));
        }
    }
    Ok(out)
}

pub fn list_games(limit: usize, owner: &str) -> Result<Vec<GameSummary>, StoreError> {
    list_games_in(&home(), limit, owner)
}

/// Count saved games in `owner`'s folder written in another integer save format.
pub fn other_versions_in(home_dir: &Path, owner: &str) -> Result<usize, StoreError> {
    let mut n = 0usize;
    for (mtime, _gid, path, size) in scan_files(home_dir, owner)? {
        let key = (path, mtime, size);
        let cached = {
            let cache = VERSION_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            cache.get(&key).cloned()
        };
        let v = match cached {
            Some(v) => v,
            None => {
                let _ = read_and_cache(&key);
                let cache = VERSION_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                cache.get(&key).cloned().unwrap_or(CachedVersion::Other)
            }
        };
        if let CachedVersion::Int(ver) = v
            && !READABLE_VERSIONS.iter().any(|&r| r as i64 == ver)
        {
            n += 1;
        }
    }
    Ok(n)
}

pub fn other_versions(owner: &str) -> Result<usize, StoreError> {
    other_versions_in(&home(), owner)
}

/// Drop the oldest games beyond `keep` (finished games before unfinished ones).
pub fn prune_in(home_dir: &Path, keep: usize, owner: &str) -> Result<usize, StoreError> {
    let mut games = list_games_in(home_dir, 1_000_000, owner)?;
    if games.len() <= keep {
        return Ok(0);
    }
    let extra = games.len() - keep;
    games.sort_by(|a, b| {
        (!a.finished).cmp(&(!b.finished)).then_with(|| {
            a.updated
                .unwrap_or(0.0)
                .total_cmp(&b.updated.unwrap_or(0.0))
        })
    });
    for g in games.iter().take(extra) {
        let _ = delete_in(home_dir, &g.id, owner);
    }
    Ok(extra)
}

pub fn prune(keep: usize, owner: &str) -> Result<usize, StoreError> {
    prune_in(&home(), keep, owner)
}

// ---------------------------------------------------------------- statistics

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupSummary {
    pub n: usize,
    pub lost: f64,
    pub good: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewSummary {
    pub decisions: usize,
    pub accuracy: f64,
    pub lost: f64,
    pub groups: HashMap<String, GroupSummary>,
}

/// Accuracy of one player's reviewed decisions, overall and by decision group.
pub fn review_summary(reviews: &[Value], seat: usize) -> Option<ReviewSummary> {
    let revs: Vec<&Value> = reviews
        .iter()
        .filter(|r| {
            r.get("seat").and_then(Value::as_u64) == Some(seat as u64)
                && !is_truthy(r.get("forced"))
        })
        .collect();
    if revs.is_empty() {
        return None;
    }
    let mut groups: HashMap<String, (usize, f64, usize)> = HashMap::new();
    let mut total_good = 0usize;
    let mut total_lost = 0.0f64;
    for r in &revs {
        let delta = r.get("delta").and_then(Value::as_f64).unwrap_or(0.0);
        let good = usize::from(delta < 0.2);
        total_good += good;
        total_lost += delta;
        let kind_or_phase = r
            .get("kind")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| r.get("phase").and_then(Value::as_str))
            .unwrap_or("");
        let grp = phase_group(kind_or_phase).to_string();
        let entry = groups.entry(grp).or_insert((0, 0.0, 0));
        entry.0 += 1;
        entry.1 += delta;
        entry.2 += good;
    }
    let out_groups = groups
        .into_iter()
        .map(|(k, (n, lost, good))| {
            let rounded = (lost * 1000.0).round_ties_even() / 1000.0;
            (
                k,
                GroupSummary {
                    n,
                    lost: rounded,
                    good,
                },
            )
        })
        .collect();
    Some(ReviewSummary {
        decisions: revs.len(),
        accuracy: 100.0 * total_good as f64 / revs.len() as f64,
        lost: total_lost,
        groups: out_groups,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatsRow {
    pub id: String,
    pub when: Option<f64>,
    pub won: bool,
    pub fame: Option<i64>,
    pub rounds: Option<u64>,
    pub level: Option<String>,
    pub players: usize,
    pub accuracy: Option<f64>,
    pub lost: Option<f64>,
    pub decisions: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatsGroup {
    pub n: usize,
    pub lost: f64,
    pub good: usize,
    pub per: f64,
    pub accuracy: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatsResult {
    pub games: Vec<StatsRow>,
    pub won: usize,
    pub groups: HashMap<String, StatsGroup>,
}

/// Coach statistics across finished solo games, oldest first.
pub fn stats_in(home_dir: &Path, limit: usize, owner: &str) -> Result<StatsResult, StoreError> {
    let mut rows = Vec::new();
    let mut groups: HashMap<String, (usize, f64, usize)> = HashMap::new();
    let mut won = 0usize;

    let games = list_games_in(home_dir, limit, owner)?;
    for g in games.into_iter().rev() {
        let Some(ref res) = g.result else {
            continue;
        };
        if !g.finished || g.mode != "solo" || !res.is_object() {
            continue;
        }
        let me = res.get("human").and_then(Value::as_u64).map(|x| x as usize);
        let winner = res
            .get("winner")
            .and_then(Value::as_u64)
            .map(|x| x as usize);
        let row_won = me.is_some() && winner == me;
        let fame = me.and_then(|idx| {
            res.get("fame")
                .and_then(Value::as_array)
                .and_then(|arr| arr.get(idx))
                .and_then(Value::as_i64)
        });
        let rounds = res.get("rounds").and_then(Value::as_u64);
        let level = g
            .players
            .iter()
            .find(|p| p.kind == "bot")
            .and_then(|p| p.level.clone());
        let coach = g.coach.as_ref().and_then(Value::as_object);
        let accuracy = coach
            .and_then(|c| c.get("accuracy"))
            .and_then(Value::as_f64);
        let lost = coach.and_then(|c| c.get("lost")).and_then(Value::as_f64);
        let decisions = coach
            .and_then(|c| c.get("decisions"))
            .and_then(Value::as_u64);

        if row_won {
            won += 1;
        }
        rows.push(StatsRow {
            id: g.id,
            when: g.updated,
            won: row_won,
            fame,
            rounds,
            level,
            players: g.players.len(),
            accuracy,
            lost,
            decisions,
        });

        if let Some(grps) = coach
            .and_then(|c| c.get("groups"))
            .and_then(Value::as_object)
        {
            for (k, v) in grps {
                let n = v.get("n").and_then(Value::as_u64).unwrap_or(0) as usize;
                let l = v.get("lost").and_then(Value::as_f64).unwrap_or(0.0);
                let good = v.get("good").and_then(Value::as_u64).unwrap_or(0) as usize;
                let entry = groups.entry(k.clone()).or_insert((0, 0.0, 0));
                entry.0 += n;
                entry.1 += l;
                entry.2 += good;
            }
        }
    }

    let out_groups = groups
        .into_iter()
        .map(|(k, (n, lost, good))| {
            let per = if n > 0 { lost / n as f64 } else { 0.0 };
            let accuracy = (n > 0).then(|| 100.0 * good as f64 / n as f64);
            (
                k,
                StatsGroup {
                    n,
                    lost,
                    good,
                    per,
                    accuracy,
                },
            )
        })
        .collect();

    Ok(StatsResult {
        games: rows,
        won,
        groups: out_groups,
    })
}

pub fn stats(limit: usize, owner: &str) -> Result<StatsResult, StoreError> {
    stats_in(&home(), limit, owner)
}
