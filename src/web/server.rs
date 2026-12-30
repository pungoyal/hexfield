//! Axum HTTP server for the Hexfield browser UI, REST/long-poll API, passkeys, and static assets.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::connect_info::Connected;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::header::{HeaderName, HeaderValue};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use flate2::{Compression, GzBuilder};
use serde::Serialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Sleep, sleep};

use crate::VERSION;
use crate::game::IllegalAction;
use crate::record::Record;
use crate::rng::Seed;
use crate::store;
use crate::web::accounts::{self, AccountError, Accounts, SessionUser};
use crate::web::passkey::{self, ChallengeError, ChallengeStore, PasskeyError, host_name};
use crate::web::session::{MODES, NewGameOptions, Replay, WebGame};

pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 8765;
pub const MIN_HOST_KEY: usize = 16;

pub const MAX_BODY: usize = 64 * 1024;
pub const MAX_IMPORT: usize = 4 * 1024 * 1024;
pub const MAX_LIVE: usize = 24;
pub const MAX_LIVE_EACH: usize = 4;
pub const MAX_CONN: usize = 200;
pub const MAX_WAITS_EACH: usize = 8;
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
pub const READ_IDLE_TIMEOUT: Duration = Duration::from_secs(65);
pub const WRITE_IDLE_TIMEOUT: Duration = IDLE_TIMEOUT;
pub const WAIT_TIMEOUT: Duration = Duration::from_secs(25);

pub const RATE: f64 = 100.0;
pub const BURST: f64 = 300.0;
pub const SIGNUP_RATE: f64 = 5.0 / 3600.0;
pub const SIGNUP_BURST: f64 = 5.0;
pub const USER_GAMES: usize = 50;

pub const COOKIE: &str = "hexfield_host";
pub const SESSION: &str = "hexfield_session";
pub const SERVER_HEADER: &str = "Hexfield";

pub const PROXY_HEADERS: [&str; 3] = ["x-forwarded-for", "forwarded", "x-real-ip"];

pub const SECURITY_HEADERS: [(&str, &str); 7] = [
    ("x-content-type-options", "nosniff"),
    ("referrer-policy", "no-referrer"),
    ("x-frame-options", "DENY"),
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-origin"),
    (
        "permissions-policy",
        "camera=(), microphone=(), geolocation=(), payment=()",
    ),
    (
        "content-security-policy",
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
    ),
];

const HOST_ONLY: [&str; 10] = [
    "new",
    "games",
    "resume",
    "delete",
    "stats",
    "replay",
    "replay_hint",
    "export",
    "import",
    "branch",
];

const ACCOUNT_ROUTES: [&str; 7] = [
    "me",
    "signup-options",
    "signup",
    "signin-options",
    "signin",
    "signout",
    "accounts",
];

/// Constant-time equality comparison for host key digests.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

/// Compute lowercase hex SHA-256 of `input`.
pub fn sha256_hex(input: &[u8]) -> String {
    let digest = Sha256::digest(input);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Detect this machine's LAN IPv4 address (UDP connect sends no packet).
pub fn lan_address() -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("10.255.255.255:1").ok()?;
    Some(sock.local_addr().ok()?.ip().to_string())
}

/// Machine hostname lowercased, matching Python's `socket.gethostname().lower()`.
fn system_hostname() -> Option<String> {
    if let Ok(raw) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
        let name = raw.trim().to_ascii_lowercase();
        if !name.is_empty() {
            return Some(name);
        }
    }
    if let Ok(name) = std::env::var("HOSTNAME") {
        let name = name.trim().to_ascii_lowercase();
        if !name.is_empty() {
            return Some(name);
        }
    }
    None
}

/// Locate the static assets directory (`static` in source, or installed layout).
pub fn discover_static_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("HEXFIELD_STATIC_DIR") {
        let p = PathBuf::from(dir);
        if p.is_dir() {
            return p;
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let local = cwd.join("static");
        if local.join("index.html").is_file() {
            return local;
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin_dir) = exe.parent()
    {
        let installed = bin_dir.join("../share/hexfield/static");
        if installed.join("index.html").is_file() {
            return installed;
        }
        let sibling = bin_dir.join("static");
        if sibling.join("index.html").is_file() {
            return sibling;
        }
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("static");
    if manifest.join("index.html").is_file() {
        return manifest;
    }
    PathBuf::from("/usr/local/share/hexfield/static")
}

/// Configuration used to construct an [`App`].
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub persist: bool,
    pub lan: Option<String>,
    pub host_key: Option<String>,
    pub accounts: bool,
    pub behind_proxy: bool,
    pub allow_hosts: Vec<String>,
    pub verbose: bool,
    pub home_dir: PathBuf,
    pub static_dir: Option<PathBuf>,
    pub build: Option<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            persist: true,
            lan: None,
            host_key: None,
            accounts: false,
            behind_proxy: false,
            allow_hosts: Vec::new(),
            verbose: false,
            home_dir: store::home(),
            static_dir: None,
            build: None,
        }
    }
}

/// Key for the token-bucket rate limiter.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BucketKey {
    Request(String),
    Signup(String),
}

impl BucketKey {
    fn ttl_secs(&self) -> f64 {
        match self {
            Self::Request(_) => 60.0,
            Self::Signup(_) => 3600.0,
        }
    }
}

#[derive(Debug, Clone)]
struct Bucket {
    tokens: f64,
    last: f64,
}

#[derive(Debug, Clone)]
struct CachedStatic {
    mtime_nanos: u128,
    size: u64,
    etag: String,
    raw: Bytes,
    gz: Option<Bytes>,
    content_type: String,
}

struct SessionPool {
    games: HashMap<String, Arc<WebGame>>,
    latest: HashMap<String, Arc<WebGame>>,
    replays: HashMap<(String, String), Arc<Replay>>,
}

/// Shared application state for the HTTP server.
pub struct App {
    pub persist: bool,
    pub home_dir: PathBuf,
    pub static_dir: PathBuf,
    static_root: Option<PathBuf>,
    pub build: Option<String>,
    pub verbose: bool,
    pub lan: RwLock<Option<String>>,
    pub host_key_hash: RwLock<Option<String>>,
    pub hosts: RwLock<HashSet<String>>,
    pub behind_proxy: AtomicBool,
    closing: AtomicBool,
    session_lookups: AtomicU64,
    pub accounts: Option<Arc<Accounts>>,
    pub challenges: ChallengeStore,
    sessions: Mutex<SessionPool>,
    loading: Mutex<()>,
    buckets: Mutex<HashMap<BucketKey, Bucket>>,
    waits: Mutex<HashMap<Option<String>, usize>>,
    static_cache: Mutex<HashMap<PathBuf, CachedStatic>>,
    in_flight: Arc<Semaphore>,
    epoch: Instant,
}

impl App {
    /// Build application state from `config` (opening `accounts.db` when `config.accounts` is set).
    pub fn new(config: ServerConfig) -> Result<Self, AccountError> {
        let mut hosts = HashSet::new();
        hosts.insert("localhost".to_string());
        if let Some(h) = system_hostname() {
            hosts.insert(h);
        }
        for h in config.allow_hosts {
            let trimmed = h.trim().to_ascii_lowercase();
            if !trimmed.is_empty() {
                hosts.insert(trimmed);
            }
        }

        let accounts = if config.accounts {
            Some(Arc::new(Accounts::open_in_home(&config.home_dir)?))
        } else {
            None
        };

        let host_key_hash = config
            .host_key
            .filter(|k| !k.is_empty())
            .map(|k| sha256_hex(k.as_bytes()));

        let static_dir = config.static_dir.unwrap_or_else(discover_static_dir);
        let static_root = std::fs::canonicalize(&static_dir).ok();
        let build = config
            .build
            .or_else(|| std::env::var("HEXFIELD_BUILD").ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        Ok(Self {
            persist: config.persist,
            home_dir: config.home_dir,
            static_dir,
            static_root,
            build,
            verbose: config.verbose,
            lan: RwLock::new(config.lan),
            host_key_hash: RwLock::new(host_key_hash),
            hosts: RwLock::new(hosts),
            behind_proxy: AtomicBool::new(config.behind_proxy),
            closing: AtomicBool::new(false),
            session_lookups: AtomicU64::new(0),
            accounts,
            challenges: ChallengeStore::new(),
            sessions: Mutex::new(SessionPool {
                games: HashMap::new(),
                latest: HashMap::new(),
                replays: HashMap::new(),
            }),
            loading: Mutex::new(()),
            buckets: Mutex::new(HashMap::new()),
            waits: Mutex::new(HashMap::new()),
            static_cache: Mutex::new(HashMap::new()),
            in_flight: Arc::new(Semaphore::new(MAX_CONN)),
            epoch: Instant::now(),
        })
    }

    fn lock_sessions(&self) -> std::sync::MutexGuard<'_, SessionPool> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Set or clear the host key (stored as its lowercase SHA-256 hex digest).
    pub fn set_host_key(&self, key: Option<&str>) {
        let digest = key
            .filter(|k| !k.is_empty())
            .map(|k| sha256_hex(k.as_bytes()));
        *self
            .host_key_hash
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = digest;
    }

    pub fn host_key_hash(&self) -> Option<String> {
        self.host_key_hash
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn add_host(&self, host: &str) {
        self.hosts
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(host.trim().to_ascii_lowercase());
    }

    pub fn set_behind_proxy(&self, on: bool) {
        self.behind_proxy.store(on, Ordering::Relaxed);
    }

    pub fn behind_proxy(&self) -> bool {
        self.behind_proxy.load(Ordering::Relaxed)
    }

    pub fn lan(&self) -> Option<String> {
        self.lan
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Monotonic seconds elapsed since server start.
    pub fn monotonic_secs(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }

    /// Spend one token from `key`'s allowance; returns `false` when depleted.
    pub fn allow(&self, key: BucketKey, rate: f64, burst: f64) -> bool {
        self.allow_at(key, self.monotonic_secs(), rate, burst)
    }

    /// Deterministic clock variant of [`Self::allow`] for testing refill & pruning.
    pub fn allow_at(&self, key: BucketKey, now: f64, rate: f64, burst: f64) -> bool {
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if buckets.len() > 4096 {
            buckets.retain(|k, b| now - b.last < k.ttl_secs());
        }
        let b = buckets.entry(key).or_insert(Bucket {
            tokens: burst,
            last: now,
        });
        b.tokens = (b.tokens + (now - b.last) * rate).min(burst) - 1.0;
        b.last = now;
        if b.tokens < 0.0 {
            b.tokens = 0.0;
            false
        } else {
            true
        }
    }

    /// Inspect whether a rate-limit bucket key exists (useful for IPv6 `/64` tests).
    pub fn has_bucket(&self, key: &BucketKey) -> bool {
        self.buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(key)
    }

    /// Clear all rate-limit buckets.
    pub fn clear_buckets(&self) {
        self.buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Set a bucket's token balance directly (for deterministic rate-limit testing).
    pub fn set_bucket_tokens(&self, key: BucketKey, tokens: f64) {
        let now = self.monotonic_secs();
        self.buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, Bucket { tokens, last: now });
    }

    /// Count of open long-polls currently tracked for `client`.
    pub fn active_waits(&self, client: &str) -> usize {
        self.waits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&Some(client.to_string()))
            .copied()
            .unwrap_or(0)
    }

    /// Total number of tracked wait entries (should be 0 once all long-polls end).
    pub fn wait_map_len(&self) -> usize {
        self.waits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    // ------------------------------------------------------------ Live sessions & LRU

    /// The newest live game of the local host (`owner == ""`).
    pub fn game(&self) -> Option<Arc<WebGame>> {
        self.lock_sessions().latest.get("").cloned()
    }

    /// Lookup an already-loaded live game by id without reading from disk.
    pub fn live_game(&self, gid: &str) -> Option<Arc<WebGame>> {
        self.lock_sessions().games.get(gid).cloned()
    }

    /// List all currently loaded live game ids.
    pub fn live_game_ids(&self) -> Vec<String> {
        self.lock_sessions().games.keys().cloned().collect()
    }

    /// Remove a live game from memory (saving and closing it) without deleting it from disk.
    pub fn evict_live_game(&self, gid: &str) -> Option<Arc<WebGame>> {
        let g = {
            let mut pool = self.lock_sessions();
            let g = pool.games.remove(gid)?;
            if pool
                .latest
                .get(&g.owner)
                .is_some_and(|cur| Arc::ptr_eq(cur, &g))
            {
                pool.latest.remove(&g.owner);
            }
            g
        };
        g.close();
        Some(g)
    }

    /// Register `game` in the live pool, evicting oldest games over `MAX_LIVE_EACH` / `MAX_LIVE`.
    pub fn add(&self, game: Arc<WebGame>) -> Arc<WebGame> {
        let dropped: Vec<Arc<WebGame>> = {
            let mut pool = self.lock_sessions();
            pool.games.insert(game.gid.clone(), Arc::clone(&game));
            pool.latest.insert(game.owner.clone(), Arc::clone(&game));

            let mut entries: Vec<(f64, Arc<WebGame>)> = pool
                .games
                .values()
                .map(|g| (g.touched(), Arc::clone(g)))
                .collect();
            entries.sort_by(|a, b| a.0.total_cmp(&b.0));

            let mut drop_ids: HashSet<String> = HashSet::new();
            let mut drop_games: Vec<Arc<WebGame>> = Vec::new();

            if !game.owner.is_empty() {
                let mine: Vec<&Arc<WebGame>> = entries
                    .iter()
                    .filter(|(_, g)| g.owner == game.owner)
                    .map(|(_, g)| g)
                    .collect();
                let extra = mine.len().saturating_sub(MAX_LIVE_EACH);
                for g in mine.into_iter().take(extra) {
                    drop_ids.insert(g.gid.clone());
                    drop_games.push(Arc::clone(g));
                }
            }

            let remaining: Vec<&Arc<WebGame>> = entries
                .iter()
                .filter(|(_, g)| !drop_ids.contains(&g.gid))
                .map(|(_, g)| g)
                .collect();
            let extra_all = remaining.len().saturating_sub(MAX_LIVE);
            for g in remaining.into_iter().take(extra_all) {
                drop_ids.insert(g.gid.clone());
                drop_games.push(Arc::clone(g));
            }

            for g in &drop_games {
                pool.games.remove(&g.gid);
                if pool
                    .latest
                    .get(&g.owner)
                    .is_some_and(|cur| Arc::ptr_eq(cur, g))
                {
                    pool.latest.remove(&g.owner);
                }
            }
            drop_games
        };

        for g in dropped {
            g.close();
        }
        game
    }

    /// Retrieve a live game by id (or the owner's latest game when `gid` is empty),
    /// loading from disk if persisted (including online games owned by another host).
    pub fn get(&self, gid: Option<&str>, owner: Option<&str>) -> Option<Arc<WebGame>> {
        let Some(gid) = gid.filter(|s| !s.is_empty()) else {
            let o = owner?;
            return self.lock_sessions().latest.get(o).cloned();
        };
        if let Some(g) = self.lock_sessions().games.get(gid).cloned() {
            return Some(g);
        }
        if !self.persist {
            return None;
        }
        let _load_guard = self
            .loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(g) = self.lock_sessions().games.get(gid).cloned() {
            return Some(g);
        }
        let mut loaded =
            owner.and_then(|o| WebGame::resume_in(&self.home_dir, gid, None, self.persist, o).ok());
        if loaded.is_none()
            && let Some(other) = store::online_owner_in(&self.home_dir, gid)
            && Some(other.as_str()) != owner
        {
            loaded = WebGame::resume_in(&self.home_dir, gid, None, self.persist, &other).ok();
        }
        loaded.map(|g| self.add(g))
    }

    /// Retrieve one of `owner`'s own games, or `None`.
    pub fn own(&self, gid: &str, owner: &str) -> Option<Arc<WebGame>> {
        let g = self.get(Some(gid), Some(owner))?;
        (g.owner == owner).then_some(g)
    }

    /// Create and register a new live game from a parsed request body.
    pub fn new_game(
        &self,
        body: &JsonBody,
        owner: &str,
        forced_name: Option<&str>,
    ) -> Result<Arc<WebGame>, IllegalAction> {
        let opp = body.get_num("opponents", Some(3))?.unwrap_or(3);
        let seed = body.get_seed("seed")?;
        let mut seat = body.get_num("seat", None)?;

        let mode = body.get_str("mode").unwrap_or_else(|| "solo".to_string());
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

        let review = match body.get_value("review") {
            None => true,
            Some(_) => body.get_truthy("review"),
        };
        let level = body.get_str("level").unwrap_or_else(|| "hard".to_string());
        let styles = body
            .get_str("styles")
            .unwrap_or_else(|| "mixed".to_string());
        let dice = body.get_str("dice").unwrap_or_else(|| "random".to_string());
        let layout = body
            .get_str("layout")
            .unwrap_or_else(|| "random".to_string());

        let is_online = mode == "online";
        let game = WebGame::new(NewGameOptions {
            opponents: opp as usize,
            level,
            seed,
            seat: seat_opt,
            name,
            review,
            styles,
            dice,
            layout,
            humans,
            mode,
            persist: self.persist,
            owner: owner.to_string(),
            home_dir: self.home_dir.clone(),
        })?;

        if !owner.is_empty() && self.persist {
            let _ = store::prune_in(&self.home_dir, USER_GAMES, owner);
        }
        if is_online {
            game.lock().save(true);
        }
        Ok(self.add(game))
    }

    /// Open or return a cached [`Replay`] for `(owner, gid)` (LRU cap of 8).
    pub fn replay(&self, gid: &str, owner: &str) -> Result<Arc<Replay>, String> {
        let live = self
            .lock_sessions()
            .games
            .get(gid)
            .filter(|g| g.owner == owner)
            .cloned();
        let live_entries_len = if let Some(ref g) = live {
            let mut guard = g.lock();
            guard.save(true);
            Some(guard.table.rec.entries.len())
        } else {
            None
        };

        let key = (owner.to_string(), gid.to_string());
        if let Some(cached) = self.lock_sessions().replays.get(&key).cloned() {
            let stale =
                live_entries_len.is_some_and(|n| cached.lock().table.rec.entries.len() != n);
            if !stale {
                return Ok(cached);
            }
        }

        let r = Replay::open_in(&self.home_dir, gid, owner)?;
        let mut pool = self.lock_sessions();
        pool.replays.insert(key, Arc::clone(&r));
        if pool.replays.len() > 8 {
            let mut items: Vec<(f64, (String, String))> = pool
                .replays
                .iter()
                .map(|(k, v)| (v.touched(), k.clone()))
                .collect();
            items.sort_by(|a, b| a.0.total_cmp(&b.0));
            let drop_n = items.len().saturating_sub(8);
            for (_, old_key) in items.into_iter().take(drop_n) {
                pool.replays.remove(&old_key);
            }
        }
        Ok(r)
    }

    /// Remove all live and saved games belonging to a deleted account.
    pub fn forget(&self, owner: &str) {
        let gone: Vec<Arc<WebGame>> = {
            let mut pool = self.lock_sessions();
            let ids: Vec<String> = pool
                .games
                .iter()
                .filter(|(_, g)| g.owner == owner)
                .map(|(id, _)| id.clone())
                .collect();
            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                if let Some(g) = pool.games.remove(&id) {
                    out.push(g);
                }
            }
            pool.latest.remove(owner);
            pool.replays.retain(|(o, _), _| o != owner);
            out
        };
        for g in gone {
            g.lock().persist = false;
            g.close();
        }
        store::delete_owner_in(&self.home_dir, owner);
    }

    /// Graceful shutdown: save and close every live game (idempotent).
    pub fn close(&self) {
        self.closing.store(true, Ordering::Release);
        let live: Vec<Arc<WebGame>> = self.lock_sessions().games.values().cloned().collect();
        for g in live {
            g.close();
        }
        self.waits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    pub fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }

    pub fn session_lookups(&self) -> u64 {
        self.session_lookups.load(Ordering::Relaxed)
    }

    fn is_known_host(&self, name: &str) -> bool {
        if name.parse::<IpAddr>().is_ok() {
            return true;
        }
        if name.ends_with(".local") {
            return true;
        }
        self.hosts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(name)
    }

    fn host_in_allowlist(&self, name: &str) -> bool {
        self.hosts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(name)
    }
}

/// RAII guard tracking open long-polls per remote client network.
struct WaitGuard {
    app: Arc<App>,
    who: Option<String>,
}

impl WaitGuard {
    fn acquire(app: Arc<App>, who: Option<String>) -> Result<Self, ()> {
        let mut waits = app
            .waits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = waits.entry(who.clone()).or_insert(0);
        if who.is_some() && *entry >= MAX_WAITS_EACH {
            return Err(());
        }
        *entry += 1;
        drop(waits);
        Ok(Self { app, who })
    }
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        let mut waits = self
            .app
            .waits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = waits.get_mut(&self.who) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                waits.remove(&self.who);
            }
        }
    }
}

// ------------------------------------------------------------------ JSON body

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

    /// Match Python's `body.get(key, "")` where a missing/null field is `""` and non-string errors.
    pub fn get_b64_field(&self, key: &str) -> Result<String, PasskeyError> {
        match self.get_value(key) {
            None => Ok(String::new()),
            Some(Value::String(s)) => Ok(s),
            Some(_) => Err(PasskeyError::BadBase64),
        }
    }

    pub fn get_i32(&self, key: &str) -> Option<i32> {
        self.get_value(key)
            .and_then(|v| if v.is_boolean() { None } else { v.as_i64() })
            .and_then(|n| i32::try_from(n).ok())
    }

    pub fn get_i64_strict(&self, key: &str) -> Option<i64> {
        self.get_value(key)
            .and_then(|v| if v.is_boolean() { None } else { v.as_i64() })
    }

    pub fn get_u64_strict(&self, key: &str) -> Option<u64> {
        self.get_value(key)
            .and_then(|v| if v.is_boolean() { None } else { v.as_u64() })
    }

    /// Parse an optional integer field (matching Python's `num(key, default)` in `App.new`).
    pub fn get_num(&self, key: &str, default: Option<i64>) -> Result<Option<i64>, IllegalAction> {
        let Some(v) = self.get_value(key) else {
            return Ok(default);
        };
        match v {
            Value::Null => Ok(default),
            Value::String(ref s) if s.is_empty() => Ok(default),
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
            if s.is_empty() {
                return Ok(None);
            }
            return Seed::from_decimal_str(&s)
                .map(Some)
                .map_err(|_| IllegalAction::new(format!("{key} must be a number")));
        }
        Seed::from_raw_json(raw)
            .map(Some)
            .map_err(|_| IllegalAction::new(format!("{key} must be a number")))
    }

    pub fn get_truthy(&self, key: &str) -> bool {
        match self.get_value(key) {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => b,
            Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
            Some(Value::String(s)) => !s.is_empty(),
            Some(Value::Array(a)) => !a.is_empty(),
            Some(Value::Object(m)) => !m.is_empty(),
        }
    }
}

// ------------------------------------------------------------------ Network / request helpers

/// True for `127.0.0.1`, `::1`, and IPv4-mapped `::ffff:127.0.0.1`.
pub fn is_local_addr(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4 == Ipv4Addr::LOCALHOST,
        IpAddr::V6(v6) => {
            v6 == Ipv6Addr::LOCALHOST || v6.to_ipv4_mapped() == Some(Ipv4Addr::LOCALHOST)
        }
    }
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

fn has_proxy_headers(headers: &HeaderMap) -> bool {
    PROXY_HEADERS
        .iter()
        .any(|h| header_str(headers, h).is_some_and(|v| !v.is_empty()))
}

/// Extract the client address, trusting `X-Forwarded-For`/`X-Real-IP` only from loopback or `--behind-proxy`.
pub fn remote_addr(peer: IpAddr, headers: &HeaderMap, behind_proxy: bool) -> String {
    let peer_str = peer.to_string();
    let fwd = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .rfind(|s| !s.is_empty())
        .or_else(|| header_str(headers, "x-real-ip").filter(|s| !s.is_empty()));
    if let Some(fwd) = fwd
        && (is_local_addr(peer) || behind_proxy)
    {
        let last = fwd.rsplit(',').next().unwrap_or("").trim();
        let truncated: String = last.chars().take(64).collect();
        if !truncated.is_empty() {
            return truncated;
        }
    }
    peer_str
}

/// Compute the rate-limit client key: `remote_addr` with IPv6 addresses masked to `/64`.
pub fn client_key(peer: IpAddr, headers: &HeaderMap, behind_proxy: bool) -> String {
    let addr = remote_addr(peer, headers, behind_proxy);
    match addr.parse::<IpAddr>() {
        Ok(IpAddr::V6(v6)) => {
            let s = v6.segments();
            let net = Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0);
            format!("{net}/64")
        }
        _ => addr,
    }
}

/// Extract the lowercase hostname from an `Origin` URL (`https://Example.com:443` -> `example.com`).
pub fn origin_host(origin: &str) -> String {
    let Some((_, rest)) = origin.split_once("://") else {
        return String::new();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    host_name(host_port)
}

/// Parse a named cookie from all `Cookie` request headers.
pub fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    for val in headers.get_all("cookie") {
        let Ok(s) = val.to_str() else { continue };
        for part in s.split(';') {
            let trimmed = part.trim();
            if let Some((k, v)) = trimmed.split_once('=')
                && k == name
            {
                return Some(v);
            }
        }
    }
    None
}

/// Parse `Authorization: Bearer <token>` (case-insensitive scheme; ignores other schemes).
pub fn seat_key(headers: &HeaderMap) -> Option<String> {
    let auth = header_str(headers, "authorization")?;
    let (scheme, rest) = auth.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let key = rest.trim();
    if key.is_empty() {
        None
    } else {
        Some(key.to_owned())
    }
}

fn is_https(headers: &HeaderMap) -> bool {
    header_str(headers, "x-forwarded-proto").is_some_and(|v| v.eq_ignore_ascii_case("https"))
}

fn set_cookie_header(name: &str, value: &str, days: u64, https: bool) -> (String, String) {
    let secure = if https { "; Secure" } else { "" };
    (
        "set-cookie".to_string(),
        format!(
            "{name}={value}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict{secure}",
            days * 86_400
        ),
    )
}

fn parse_query(query: Option<&str>) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    let Some(q) = query else { return map };
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k_raw, v_raw) = pair.split_once('=').unwrap_or((pair, ""));
        let k = percent_decode(k_raw, true).unwrap_or_else(|| k_raw.to_string());
        let v = percent_decode(v_raw, true).unwrap_or_else(|| v_raw.to_string());
        map.entry(k).or_default().push(v);
    }
    map
}

fn query_first<'a>(query: &'a HashMap<String, Vec<String>>, key: &str) -> Option<&'a str> {
    query.get(key).and_then(|v| v.first()).map(String::as_str)
}

fn percent_decode(input: &str, plus_as_space: bool) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' if plus_as_space => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = from_hex(bytes[i + 1])?;
                let lo = from_hex(bytes[i + 2])?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'%' => return None,
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn from_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn py_repr(s: &str) -> String {
    if s.contains('\'') && !s.contains('"') {
        format!("\"{s}\"")
    } else {
        format!("'{}'", s.replace('\'', "\\'"))
    }
}

// ------------------------------------------------------------------ Request context

#[derive(Clone)]
struct ReqCtx {
    app: Arc<App>,
    method: Method,
    peer: IpAddr,
    headers: HeaderMap,
    proxied: bool,
    remote: String,
    client: String,
    raw_host: String,
    host: String,
    malformed_host: bool,
    https: bool,
    account: Option<SessionUser>,
}

impl ReqCtx {
    fn new(app: Arc<App>, method: Method, peer: IpAddr, headers: HeaderMap) -> Self {
        let proxied = has_proxy_headers(&headers);
        let behind_proxy = app.behind_proxy();
        let remote = remote_addr(peer, &headers, behind_proxy);
        let client = client_key(peer, &headers, behind_proxy);
        let malformed_host = headers.get("host").is_some_and(|v| v.to_str().is_err());
        let raw_host = header_str(&headers, "host")
            .unwrap_or("")
            .trim()
            .to_string();
        let host = host_name(&raw_host);
        let https = is_https(&headers);
        Self {
            app,
            method,
            peer,
            headers,
            proxied,
            remote,
            client,
            raw_host,
            host,
            malformed_host,
            https,
            account: None,
        }
    }

    async fn load_account(&mut self) {
        if let Some(acc) = self.app.accounts.as_ref().map(Arc::clone)
            && let Some(token) = cookie_value(&self.headers, SESSION)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
        {
            self.app.session_lookups.fetch_add(1, Ordering::Relaxed);
            self.account = tokio::task::spawn_blocking(move || acc.user(&token).ok().flatten())
                .await
                .ok()
                .flatten();
        }
    }

    fn remote_peer(&self) -> bool {
        !is_local_addr(self.peer) || self.proxied
    }

    fn has_host_key(&self) -> bool {
        let Some(expected) = self.app.host_key_hash() else {
            return false;
        };
        let got = cookie_value(&self.headers, COOKIE).unwrap_or("");
        constant_time_eq(got.as_bytes(), expected.as_bytes())
    }

    fn local(&self) -> bool {
        if self.app.host_key_hash().is_some() {
            self.has_host_key()
        } else {
            is_local_addr(self.peer) && !self.proxied
        }
    }

    fn owner(&self) -> Option<String> {
        if self.local() {
            return Some(String::new());
        }
        self.account
            .as_ref()
            .filter(|u| u.host)
            .map(|u| u.id.clone())
    }

    fn cookie_header(&self, name: &str, value: &str, days: u64) -> (String, String) {
        set_cookie_header(name, value, days, self.https)
    }

    fn origin(&self) -> String {
        format!(
            "{}://{}",
            if self.https { "https" } else { "http" },
            self.raw_host.to_ascii_lowercase()
        )
    }
}

// ------------------------------------------------------------------ Response builder

fn send_bytes(
    method: &Method,
    status: StatusCode,
    data: Bytes,
    content_type: &str,
    extra_headers: &[(String, String)],
    cache: &str,
) -> Response {
    let mut builder = Response::builder()
        .status(status)
        .header("server", SERVER_HEADER)
        .header("cache-control", cache);

    if status != StatusCode::NOT_MODIFIED {
        builder = builder
            .header("content-type", content_type)
            .header("content-length", data.len().to_string());
    }
    for (k, v) in SECURITY_HEADERS {
        builder = builder.header(k, v);
    }
    for (k, v) in extra_headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            builder = builder.header(name, val);
        }
    }

    let body = if *method == Method::HEAD || status == StatusCode::NOT_MODIFIED {
        Body::empty()
    } else {
        Body::from(data)
    };
    builder.body(body).expect("valid HTTP response")
}

fn send_json<T: Serialize>(
    method: &Method,
    status: StatusCode,
    payload: &T,
    extra_headers: &[(String, String)],
) -> Response {
    let raw = serde_json::to_vec(payload).expect("JSON serialization never fails");
    send_bytes(
        method,
        status,
        Bytes::from(raw),
        "application/json; charset=utf-8",
        extra_headers,
        "no-store",
    )
}

fn send_error(
    method: &Method,
    status: StatusCode,
    message: impl Into<String>,
    extra_headers: &[(String, String)],
) -> Response {
    send_json(
        method,
        status,
        &json!({ "error": message.into() }),
        extra_headers,
    )
}

fn blocking_join_error(method: &Method, local: bool, err: tokio::task::JoinError) -> Response {
    let msg = if local {
        format!("JoinError: {err}")
    } else {
        "internal error".to_string()
    };
    send_error(method, StatusCode::INTERNAL_SERVER_ERROR, msg, &[])
}

// ------------------------------------------------------------------ Static assets

fn guess_mime(path: &Path) -> (&'static str, bool) {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("html" | "htm") => ("text/html", true),
        Some("css") => ("text/css", true),
        Some("js" | "mjs") => ("text/javascript", true),
        Some("json") => ("application/json", true),
        Some("xml") => ("application/xml", true),
        Some("svg") => ("image/svg+xml", true),
        Some("txt") => ("text/plain", true),
        Some("webp") => ("image/webp", false),
        Some("png") => ("image/png", false),
        Some("jpg" | "jpeg") => ("image/jpeg", false),
        Some("gif") => ("image/gif", false),
        Some("ico") => ("image/x-icon", false),
        Some("woff2") => ("font/woff2", false),
        _ => ("application/octet-stream", false),
    }
}

fn resolve_static_path(
    static_root: Option<&Path>,
    static_dir: &Path,
    url_path: &str,
) -> Option<PathBuf> {
    let raw_rel = if url_path.is_empty() || url_path == "/" {
        "index.html".to_string()
    } else {
        let stripped = url_path.trim_start_matches('/');
        percent_decode(stripped, false)?
    };
    if raw_rel.contains('\0') || raw_rel.contains('\\') {
        return None;
    }

    let mut clean = PathBuf::new();
    for comp in Path::new(&raw_rel).components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        clean.push("index.html");
    }

    let owned_root;
    let root = match static_root {
        Some(r) => r,
        None => {
            owned_root = std::fs::canonicalize(static_dir).ok()?;
            &owned_root
        }
    };
    let full = std::fs::canonicalize(root.join(&clean)).ok()?;
    if !full.starts_with(root) || !full.is_file() {
        return None;
    }
    Some(full)
}

fn load_static(app: &App, full: &Path) -> io::Result<CachedStatic> {
    let meta = std::fs::metadata(full)?;
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let size = meta.len();

    {
        let cache = app
            .static_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(hit) = cache.get(full)
            && hit.mtime_nanos == mtime_nanos
            && hit.size == size
        {
            return Ok(hit.clone());
        }
    }

    let raw = std::fs::read(full)?;
    let (mime, is_text) = guess_mime(full);
    let content_type = if is_text {
        format!("{mime}; charset=utf-8")
    } else {
        mime.to_string()
    };
    let gz = if is_text && raw.len() > 1024 {
        let mut enc = GzBuilder::new()
            .mtime(0)
            .write(Vec::new(), Compression::new(6));
        enc.write_all(&raw)?;
        Some(Bytes::from(enc.finish()?))
    } else {
        None
    };
    let digest = sha256_hex(&raw);
    let etag = format!("\"{}\"", &digest[..24]);

    let entry = CachedStatic {
        mtime_nanos,
        size,
        etag,
        raw: Bytes::from(raw),
        gz,
        content_type,
    };

    let mut cache = app
        .static_cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.insert(full.to_path_buf(), entry.clone());
    Ok(entry)
}

fn serve_static(ctx: &ReqCtx, url_path: &str) -> Response {
    let Some(full) = resolve_static_path(
        ctx.app.static_root.as_deref(),
        &ctx.app.static_dir,
        url_path,
    ) else {
        return send_error(&ctx.method, StatusCode::NOT_FOUND, "not found", &[]);
    };
    let Ok(asset) = load_static(&ctx.app, &full) else {
        return send_error(&ctx.method, StatusCode::NOT_FOUND, "not found", &[]);
    };

    let base_headers = vec![
        ("etag".to_string(), asset.etag.clone()),
        ("vary".to_string(), "Accept-Encoding".to_string()),
    ];
    if let Some(inm) = header_str(&ctx.headers, "if-none-match")
        && inm.contains(&asset.etag)
    {
        return send_bytes(
            &ctx.method,
            StatusCode::NOT_MODIFIED,
            Bytes::new(),
            &asset.content_type,
            &base_headers,
            "no-cache",
        );
    }

    let accepts_gzip = header_str(&ctx.headers, "accept-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("gzip"));
    if accepts_gzip && let Some(gz) = asset.gz {
        let mut headers = base_headers;
        headers.push(("content-encoding".to_string(), "gzip".to_string()));
        return send_bytes(
            &ctx.method,
            StatusCode::OK,
            gz,
            &asset.content_type,
            &headers,
            "no-cache",
        );
    }

    send_bytes(
        &ctx.method,
        StatusCode::OK,
        asset.raw,
        &asset.content_type,
        &base_headers,
        "no-cache",
    )
}

// ------------------------------------------------------------------ Request guard & body reading

fn check_guard(ctx: &ReqCtx) -> Option<Response> {
    if ctx.malformed_host
        || (!ctx.raw_host.is_empty() && (ctx.host.is_empty() || !ctx.app.is_known_host(&ctx.host)))
    {
        let shown = if ctx.host.is_empty() {
            &ctx.raw_host
        } else {
            &ctx.host
        };
        return Some(send_error(
            &ctx.method,
            StatusCode::FORBIDDEN,
            format!(
                "this server doesn't answer to {}: start it with --allow-host {}",
                py_repr(shown),
                shown
            ),
            &[],
        ));
    }

    if ctx.method == Method::POST {
        for raw_origin in ctx.headers.get_all("origin") {
            let o = raw_origin.to_str().map(origin_host).unwrap_or_default();
            if o.is_empty() || (o != ctx.host && !ctx.app.host_in_allowlist(&o)) {
                return Some(send_error(
                    &ctx.method,
                    StatusCode::FORBIDDEN,
                    "cross-site request refused",
                    &[],
                ));
            }
        }
    }

    if ctx.remote_peer()
        && !ctx
            .app
            .allow(BucketKey::Request(ctx.client.clone()), RATE, BURST)
    {
        return Some(send_error(
            &ctx.method,
            StatusCode::TOO_MANY_REQUESTS,
            "too many requests, slow down",
            &[("retry-after".to_string(), "1".to_string())],
        ));
    }

    None
}

async fn read_json_body(headers: &HeaderMap, body: Body, limit: usize) -> Result<JsonBody, String> {
    let declared_len = if let Some(raw) = headers.get("content-length") {
        let s = raw
            .to_str()
            .map_err(|_| "bad Content-Length".to_string())?
            .trim();
        let n = s
            .parse::<usize>()
            .map_err(|_| "bad Content-Length".to_string())?;
        if n > limit {
            return Err("bad Content-Length".to_string());
        }
        Some(n)
    } else {
        None
    };

    if declared_len == Some(0) {
        return Ok(JsonBody::empty());
    }

    let has_json_ct = header_str(headers, "content-type")
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("json"));

    if declared_len.is_some() && !has_json_ct {
        // Validate Content-Type before reading so bad requests with Content-Length don't stall.
        return Err("send JSON".to_string());
    }

    let bytes = tokio::time::timeout(IDLE_TIMEOUT, axum::body::to_bytes(body, limit))
        .await
        .map_err(|_| "request timed out".to_string())?
        .map_err(|_| "bad Content-Length".to_string())?;

    if bytes.is_empty() {
        return Ok(JsonBody::empty());
    }
    if !has_json_ct {
        return Err("send JSON".to_string());
    }

    JsonBody::from_bytes(&bytes)
}

// ------------------------------------------------------------------ Route handlers

fn handle_healthz(ctx: &ReqCtx) -> Response {
    send_json(
        &ctx.method,
        StatusCode::OK,
        &json!({
            "ok": true,
            "version": VERSION,
            "build": ctx.app.build.as_deref(),
        }),
        &[],
    )
}

fn handle_host_login(ctx: &ReqCtx, body: &JsonBody) -> Response {
    let Some(expected) = ctx.app.host_key_hash() else {
        return send_error(&ctx.method, StatusCode::FORBIDDEN, "wrong host key", &[]);
    };
    let Some(key) = body.get_str("key") else {
        return send_error(&ctx.method, StatusCode::FORBIDDEN, "wrong host key", &[]);
    };
    let got = sha256_hex(key.as_bytes());
    if !constant_time_eq(got.as_bytes(), expected.as_bytes()) {
        return send_error(&ctx.method, StatusCode::FORBIDDEN, "wrong host key", &[]);
    }
    send_json(
        &ctx.method,
        StatusCode::OK,
        &json!({ "ok": true }),
        &[ctx.cookie_header(COOKIE, &expected, 30)],
    )
}

fn handle_me(ctx: &ReqCtx) -> Response {
    let accounts_enabled = ctx.app.accounts.is_some();
    let user = ctx
        .account
        .as_ref()
        .map(|u| json!({ "name": u.name, "host": u.host }));
    send_json(
        &ctx.method,
        StatusCode::OK,
        &json!({
            "accounts": accounts_enabled,
            "admin": accounts_enabled && ctx.local(),
            "lan": ctx.app.lan(),
            "host": ctx.owner().is_some(),
            "user": user,
        }),
        &[],
    )
}

fn handle_auth(ctx: &ReqCtx, route: &str, body: &JsonBody) -> Response {
    if route == "me" {
        return handle_me(ctx);
    }
    let Some(acc) = ctx.app.accounts.as_deref() else {
        return send_error(
            &ctx.method,
            StatusCode::NOT_FOUND,
            "this server has no accounts",
            &[],
        );
    };

    let internal_err = |err: &dyn std::fmt::Display| {
        let msg = if ctx.local() {
            err.to_string()
        } else {
            "internal error".to_string()
        };
        send_error(&ctx.method, StatusCode::INTERNAL_SERVER_ERROR, msg, &[])
    };

    if route == "accounts" {
        if !ctx.local() {
            return send_error(
                &ctx.method,
                StatusCode::FORBIDDEN,
                "only the admin can do that",
                &[],
            );
        }
        if ctx.method == Method::POST {
            let uid = body.get_str("id").unwrap_or_default();
            if body.get_truthy("delete") {
                match acc.delete(&uid) {
                    Ok(true) => ctx.app.forget(&uid),
                    Ok(false) => {
                        return send_error(
                            &ctx.method,
                            StatusCode::BAD_REQUEST,
                            "no such account",
                            &[],
                        );
                    }
                    Err(e) => return internal_err(&e),
                }
            } else {
                let host_on = body.get_truthy("host");
                match acc.set_host(&uid, host_on) {
                    Ok(true) => {}
                    Ok(false) => {
                        return send_error(
                            &ctx.method,
                            StatusCode::BAD_REQUEST,
                            "no such account",
                            &[],
                        );
                    }
                    Err(e) => return internal_err(&e),
                }
            }
        }
        return match acc.users() {
            Ok(users) => send_json(&ctx.method, StatusCode::OK, &json!({ "users": users }), &[]),
            Err(e) => internal_err(&e),
        };
    }

    if ctx.method != Method::POST {
        return send_error(
            &ctx.method,
            StatusCode::METHOD_NOT_ALLOWED,
            "use POST",
            &[("allow".to_string(), "POST".to_string())],
        );
    }

    let rp = ctx.host.clone();
    let origin = ctx.origin();

    match route {
        "signup-options" => {
            let raw_name = body.get_name_string("name");
            let name = accounts::normalize_name(&raw_name);
            if name.is_empty() {
                return send_error(&ctx.method, StatusCode::BAD_REQUEST, "choose a name", &[]);
            }
            match acc.named(&name) {
                Ok(true) => {
                    return send_error(
                        &ctx.method,
                        StatusCode::BAD_REQUEST,
                        format!("someone is already called {name}"),
                        &[],
                    );
                }
                Ok(false) => {}
                Err(e) => return internal_err(&e),
            }
            match acc.count() {
                Ok(n) if n >= accounts::MAX_USERS => {
                    return send_error(
                        &ctx.method,
                        StatusCode::FORBIDDEN,
                        "this server isn't taking new accounts",
                        &[],
                    );
                }
                Ok(_) => {}
                Err(e) => return internal_err(&e),
            }
            let (handle, user_id) = match accounts::generate_user_handle() {
                Ok(pair) => pair,
                Err(e) => return internal_err(&e),
            };
            let challenge =
                match ctx
                    .app
                    .challenges
                    .issue_signup(&ctx.client, user_id, name.clone())
                {
                    Ok(c) => c,
                    Err(ChallengeError::TooMany) => {
                        return send_error(
                            &ctx.method,
                            StatusCode::FORBIDDEN,
                            ChallengeError::TooMany.to_string(),
                            &[],
                        );
                    }
                    Err(e) => return internal_err(&e),
                };
            send_json(
                &ctx.method,
                StatusCode::OK,
                &json!({
                    "challenge": challenge,
                    "rp": { "id": rp, "name": "Hexfield" },
                    "user": { "id": passkey::b64u(&handle), "name": name, "displayName": name },
                    "pubKeyCredParams": [{ "type": "public-key", "alg": passkey::ES256 }],
                    "authenticatorSelection": { "residentKey": "required", "userVerification": "preferred" },
                    "attestation": "none",
                    "timeout": passkey::CHALLENGE_TTL.as_millis() as u64,
                }),
                &[],
            )
        }
        "signin-options" => {
            let challenge = match ctx.app.challenges.issue_signin(&ctx.client) {
                Ok(c) => c,
                Err(ChallengeError::TooMany) => {
                    return send_error(
                        &ctx.method,
                        StatusCode::FORBIDDEN,
                        ChallengeError::TooMany.to_string(),
                        &[],
                    );
                }
                Err(e) => return internal_err(&e),
            };
            send_json(
                &ctx.method,
                StatusCode::OK,
                &json!({
                    "challenge": challenge,
                    "rpId": rp,
                    "userVerification": "preferred",
                    "timeout": passkey::CHALLENGE_TTL.as_millis() as u64,
                }),
                &[],
            )
        }
        "signout" => {
            if let Some(token) = cookie_value(&ctx.headers, SESSION)
                && let Err(e) = acc.end_session(token)
            {
                return internal_err(&e);
            }
            send_json(
                &ctx.method,
                StatusCode::OK,
                &json!({ "ok": true }),
                &[ctx.cookie_header(SESSION, "", 0)],
            )
        }
        "signup" => {
            let client_data = match body
                .get_b64_field("clientData")
                .and_then(|s| passkey::unb64u(&s))
            {
                Ok(v) => v,
                Err(e) => {
                    return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
                }
            };
            let auth_data = match body
                .get_b64_field("authData")
                .and_then(|s| passkey::unb64u(&s))
            {
                Ok(v) => v,
                Err(e) => {
                    return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
                }
            };
            let spki = match body
                .get_b64_field("publicKey")
                .and_then(|s| passkey::unb64u(&s))
            {
                Ok(v) => v,
                Err(e) => {
                    return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
                }
            };
            let alg = body.get_i32("alg").unwrap_or(0);
            let reg =
                match passkey::registration(&client_data, &auth_data, &spki, alg, &rp, &origin) {
                    Ok(r) => r,
                    Err(e) => {
                        return send_error(
                            &ctx.method,
                            StatusCode::BAD_REQUEST,
                            e.to_string(),
                            &[],
                        );
                    }
                };
            let want = match ctx.app.challenges.consume_signup(&reg.challenge) {
                Ok(w) => w,
                Err(e) => {
                    return send_error(&ctx.method, StatusCode::FORBIDDEN, e.to_string(), &[]);
                }
            };
            // Spent only by a sign-up that passed verification, so failed prompts cost no allowance.
            if !ctx.app.allow(
                BucketKey::Signup(ctx.client.clone()),
                SIGNUP_RATE,
                SIGNUP_BURST,
            ) {
                return send_error(
                    &ctx.method,
                    StatusCode::TOO_MANY_REQUESTS,
                    "too many new accounts from your address, try again later",
                    &[],
                );
            }
            match acc.create(
                &want.user_id,
                &want.name,
                &reg.credential_id,
                &reg.public_key,
                reg.sign_count,
            ) {
                Ok(()) => {}
                Err(AccountError::Duplicate) => {
                    return send_error(
                        &ctx.method,
                        StatusCode::BAD_REQUEST,
                        AccountError::Duplicate.to_string(),
                        &[],
                    );
                }
                Err(e) => return internal_err(&e),
            }
            let token = match acc.start_session(&want.user_id) {
                Ok(t) => t,
                Err(e) => return internal_err(&e),
            };
            send_json(
                &ctx.method,
                StatusCode::OK,
                &json!({ "ok": true }),
                &[ctx.cookie_header(SESSION, &token, accounts::SESSION_DAYS)],
            )
        }
        "signin" => {
            let client_data = match body
                .get_b64_field("clientData")
                .and_then(|s| passkey::unb64u(&s))
            {
                Ok(v) => v,
                Err(e) => {
                    return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
                }
            };
            let auth_data = match body
                .get_b64_field("authData")
                .and_then(|s| passkey::unb64u(&s))
            {
                Ok(v) => v,
                Err(e) => {
                    return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
                }
            };
            let cred = match body.get_b64_field("id").and_then(|s| passkey::unb64u(&s)) {
                Ok(v) => v,
                Err(e) => {
                    return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
                }
            };
            let known = match acc.passkey(&cred) {
                Ok(Some(rec)) => rec,
                Ok(None) => {
                    return send_error(
                        &ctx.method,
                        StatusCode::FORBIDDEN,
                        "this server doesn't know that passkey (was its account deleted?)",
                        &[],
                    );
                }
                Err(e) => return internal_err(&e),
            };
            let sig = match body
                .get_b64_field("signature")
                .and_then(|s| passkey::unb64u(&s))
            {
                Ok(v) => v,
                Err(e) => {
                    return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
                }
            };
            let got = match passkey::assertion(
                &client_data,
                &auth_data,
                &sig,
                &known.public_key,
                &rp,
                &origin,
            ) {
                Ok(a) => a,
                Err(e) => {
                    return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
                }
            };
            if let Err(e) = ctx.app.challenges.consume_signin(&got.challenge) {
                return send_error(&ctx.method, StatusCode::FORBIDDEN, e.to_string(), &[]);
            }
            match acc.used(&cred, got.sign_count) {
                Ok(true) => {}
                Ok(false) => {
                    return send_error(
                        &ctx.method,
                        StatusCode::FORBIDDEN,
                        "that passkey looks copied; sign in with another",
                        &[],
                    );
                }
                Err(e) => return internal_err(&e),
            }
            let token = match acc.start_session(&known.user_id) {
                Ok(t) => t,
                Err(e) => return internal_err(&e),
            };
            send_json(
                &ctx.method,
                StatusCode::OK,
                &json!({ "ok": true }),
                &[ctx.cookie_header(SESSION, &token, accounts::SESSION_DAYS)],
            )
        }
        _ => send_error(&ctx.method, StatusCode::NOT_FOUND, "unknown route", &[]),
    }
}

fn check_unfinished_online(rec: &Record) -> Result<(), &'static str> {
    let is_online = rec.meta.get("mode").and_then(Value::as_str) == Some("online");
    let finished = rec.meta.get("result").is_some_and(|v| !v.is_null());
    if is_online && !finished {
        Err("an online game can be exported or played on once it is over")
    } else {
        Ok(())
    }
}

fn handle_host_routes(
    ctx: &ReqCtx,
    route: &str,
    query: &HashMap<String, Vec<String>>,
    body: &JsonBody,
    owner: &str,
) -> Response {
    let post = ctx.method == Method::POST;
    let gid = body
        .get_str("id")
        .or_else(|| query_first(query, "id").map(str::to_owned))
        .unwrap_or_default();

    let cant_open = |ex: &dyn std::fmt::Display| {
        send_error(
            &ctx.method,
            StatusCode::BAD_REQUEST,
            format!("can't open that game: {ex}"),
            &[],
        )
    };

    match route {
        "games" => {
            let live_ids: HashSet<String> = ctx
                .app
                .lock_sessions()
                .games
                .values()
                .filter(|g| g.owner == owner)
                .map(|g| g.gid.clone())
                .collect();
            let games = match store::list_games_in(&ctx.app.home_dir, 60, owner) {
                Ok(g) => g,
                Err(e) => return cant_open(&e),
            };
            let other_versions = store::other_versions_in(&ctx.app.home_dir, owner).unwrap_or(0);
            let out: Vec<Value> = games
                .into_iter()
                .map(|g| {
                    let is_live = live_ids.contains(&g.id);
                    let mut v = serde_json::to_value(g).expect("GameSummary serializes");
                    if let Some(obj) = v.as_object_mut() {
                        obj.insert("live".to_string(), Value::Bool(is_live));
                    }
                    v
                })
                .collect();
            send_json(
                &ctx.method,
                StatusCode::OK,
                &json!({ "games": out, "other_versions": other_versions }),
                &[],
            )
        }
        "stats" => match store::stats_in(&ctx.app.home_dir, 200, owner) {
            Ok(stats) => send_json(&ctx.method, StatusCode::OK, &stats, &[]),
            Err(e) => cant_open(&e),
        },
        "delete" if post => {
            let removed = {
                let mut pool = ctx.app.lock_sessions();
                let g = pool.games.get(&gid).filter(|g| g.owner == owner).cloned();
                if let Some(ref game) = g {
                    pool.games.remove(&gid);
                    if pool
                        .latest
                        .get(owner)
                        .is_some_and(|cur| Arc::ptr_eq(cur, game))
                    {
                        pool.latest.remove(owner);
                    }
                }
                pool.replays.remove(&(owner.to_string(), gid.clone()));
                g
            };
            if let Some(g) = removed {
                g.lock().persist = false;
                g.close();
            }
            match store::delete_in(&ctx.app.home_dir, &gid, owner) {
                Ok(deleted) => send_json(
                    &ctx.method,
                    StatusCode::OK,
                    &json!({ "deleted": deleted }),
                    &[],
                ),
                Err(e) => cant_open(&e),
            }
        }
        "import" if post => {
            let Some(raw_rec) = body.get_raw("record") else {
                return cant_open(&"not a Hexfield game file");
            };
            let mut rec = match Record::loads(raw_rec.get()) {
                Ok(r) => r,
                Err(e) => return cant_open(&e),
            };
            if let Err(e) = rec.replay(None) {
                return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
            }
            let new_gid = store::new_id();
            let empty_live = Map::new();
            if let Err(e) =
                store::save_in(&ctx.app.home_dir, &new_gid, &mut rec, owner, &empty_live)
            {
                return cant_open(&e);
            }
            if !owner.is_empty() {
                let _ = store::prune_in(&ctx.app.home_dir, USER_GAMES, owner);
            }
            send_json(&ctx.method, StatusCode::OK, &json!({ "id": new_gid }), &[])
        }
        "export" => {
            let (rec, _) = match store::load_in(&ctx.app.home_dir, &gid, owner) {
                Ok(pair) => pair,
                Err(e) => return cant_open(&e),
            };
            if let Err(msg) = check_unfinished_online(&rec) {
                return send_error(&ctx.method, StatusCode::FORBIDDEN, msg, &[]);
            }
            let payload = rec.dumps();
            send_bytes(
                &ctx.method,
                StatusCode::OK,
                Bytes::from(payload),
                "application/json; charset=utf-8",
                &[(
                    "content-disposition".to_string(),
                    format!("attachment; filename=\"hexfield-{gid}.json\""),
                )],
                "no-store",
            )
        }
        "resume" | "branch" if post => {
            let g = if route == "branch" {
                let Some(entry) = body.get_i64_strict("entry").filter(|&n| n >= 0) else {
                    return send_error(
                        &ctx.method,
                        StatusCode::BAD_REQUEST,
                        "entry must be a number",
                        &[],
                    );
                };
                let (rec, _) = match store::load_in(&ctx.app.home_dir, &gid, owner) {
                    Ok(pair) => pair,
                    Err(e) => return cant_open(&e),
                };
                if let Err(msg) = check_unfinished_online(&rec) {
                    return send_error(&ctx.method, StatusCode::FORBIDDEN, msg, &[]);
                }
                let g = match WebGame::resume_in(
                    &ctx.app.home_dir,
                    &gid,
                    Some(entry as usize),
                    ctx.app.persist,
                    owner,
                ) {
                    Ok(g) => ctx.app.add(g),
                    Err(e) => return cant_open(&e),
                };
                g.lock().save(true);
                g
            } else {
                let Some(g) = ctx.app.own(&gid, owner) else {
                    return send_error(
                        &ctx.method,
                        StatusCode::BAD_REQUEST,
                        "no such saved game",
                        &[],
                    );
                };
                ctx.app
                    .lock_sessions()
                    .latest
                    .insert(owner.to_string(), Arc::clone(&g));
                g
            };

            let guard = g.lock();
            let Some(&seat) = guard.table.humans.first() else {
                return send_error(
                    &ctx.method,
                    StatusCode::BAD_REQUEST,
                    "this game has no human players",
                    &[],
                );
            };
            let mine: &[usize] = if guard.table.mode == "online" && route == "resume" {
                &guard.table.humans[..1]
            } else {
                &guard.table.humans
            };
            let mut out = guard.view(Some(seat), 0, false);
            if let Some(obj) = out.as_object_mut() {
                obj.insert("board".to_string(), guard.table.geometry.clone());
                obj.insert("tokens".to_string(), Value::Object(guard.tokens_of(mine)));
            }
            send_json(&ctx.method, StatusCode::OK, &out, &[])
        }
        "replay" | "replay_hint" => {
            let r = match ctx.app.replay(&gid, owner) {
                Ok(r) => r,
                Err(e) => return cant_open(&e),
            };
            let mut guard = r.lock();
            let k = match query_first(query, "k").unwrap_or("0").parse::<i64>() {
                Ok(v) => v,
                Err(_) => {
                    return send_error(
                        &ctx.method,
                        StatusCode::BAD_REQUEST,
                        "k and seat must be numbers",
                        &[],
                    );
                }
            };
            let default_seat = guard.table.human.to_string();
            let seat_i64 = match query_first(query, "seat")
                .unwrap_or(&default_seat)
                .parse::<i64>()
            {
                Ok(v) => v,
                Err(_) => {
                    return send_error(
                        &ctx.method,
                        StatusCode::BAD_REQUEST,
                        "k and seat must be numbers",
                        &[],
                    );
                }
            };
            if seat_i64 < 0 || (seat_i64 as usize) >= guard.table.s.n {
                return send_error(&ctx.method, StatusCode::BAD_REQUEST, "no such seat", &[]);
            }
            let seat = seat_i64 as usize;
            let reveal = query_first(query, "reveal") == Some("1");
            if !guard.finished() && (seat != guard.table.human || reveal) {
                return send_error(
                    &ctx.method,
                    StatusCode::FORBIDDEN,
                    "the other hands show once the game is over",
                    &[],
                );
            }
            guard.seek(k);
            if route == "replay_hint" {
                return match guard.hint_here(Some(seat)) {
                    Ok(hint) => {
                        send_json(&ctx.method, StatusCode::OK, &json!({ "hint": hint }), &[])
                    }
                    Err(e) => send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]),
                };
            }
            let mut out = guard.view(Some(seat), 0, reveal);
            if let Some(obj) = out.as_object_mut() {
                obj.insert("board".to_string(), guard.table.geometry.clone());
            }
            send_json(&ctx.method, StatusCode::OK, &out, &[])
        }
        _ => send_error(&ctx.method, StatusCode::NOT_FOUND, "unknown route", &[]),
    }
}

async fn handle_api(
    ctx: ReqCtx,
    route: String,
    query: HashMap<String, Vec<String>>,
    body: JsonBody,
) -> Response {
    let since_raw = match query_first(&query, "since").unwrap_or("0").parse::<i64>() {
        Ok(n) => n.max(0) as usize,
        Err(_) => {
            return send_error(
                &ctx.method,
                StatusCode::BAD_REQUEST,
                "since must be a number",
                &[],
            );
        }
    };

    let owner = ctx.owner();
    if HOST_ONLY.contains(&route.as_str()) {
        let Some(owner_str) = owner.clone() else {
            let msg = if ctx.app.accounts.is_none() {
                "only the host can do that"
            } else if ctx.account.is_some() {
                "hosting games needs the admin's approval"
            } else {
                "sign in to host games"
            };
            return send_error(&ctx.method, StatusCode::FORBIDDEN, msg, &[]);
        };
        if route != "new" {
            let route_owned = route;
            let method_for_err = ctx.method.clone();
            let local_for_err = ctx.local();
            return tokio::task::spawn_blocking(move || {
                handle_host_routes(&ctx, &route_owned, &query, &body, &owner_str)
            })
            .await
            .unwrap_or_else(|e| blocking_join_error(&method_for_err, local_for_err, e));
        }
    }

    let post = ctx.method == Method::POST;
    if route == "new" && post {
        let method_for_err = ctx.method.clone();
        let local_for_err = ctx.local();
        let owner_str = owner.clone().unwrap_or_default();
        let forced_name = if !ctx.local() {
            ctx.account.as_ref().map(|u| u.name.clone())
        } else {
            None
        };
        return tokio::task::spawn_blocking(move || {
            match ctx.app.new_game(&body, &owner_str, forced_name.as_deref()) {
                Ok(g) => {
                    let guard = g.lock();
                    let Some(&seat) = guard.table.humans.first() else {
                        return send_error(
                            &ctx.method,
                            StatusCode::BAD_REQUEST,
                            "this game has no human players",
                            &[],
                        );
                    };
                    let mine: &[usize] = if guard.table.mode == "online" {
                        &guard.table.humans[..1]
                    } else {
                        &guard.table.humans
                    };
                    let mut out = guard.view(Some(seat), since_raw, false);
                    if let Some(obj) = out.as_object_mut() {
                        obj.insert("board".to_string(), guard.table.geometry.clone());
                        obj.insert("tokens".to_string(), Value::Object(guard.tokens_of(mine)));
                        if let Some(lan) = ctx.app.lan() {
                            obj.insert("lan".to_string(), Value::String(lan));
                        }
                        obj.insert(
                            "own".to_string(),
                            Value::Bool(owner.as_deref() == Some(g.owner.as_str())),
                        );
                    }
                    send_json(&ctx.method, StatusCode::OK, &out, &[])
                }
                Err(e) => send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]),
            }
        })
        .await
        .unwrap_or_else(|e| blocking_join_error(&method_for_err, local_for_err, e));
    }

    let gid = query_first(&query, "g").map(str::to_owned);
    let app = Arc::clone(&ctx.app);
    let owner_clone = owner.clone();
    let method_for_err = ctx.method.clone();
    let local_for_err = ctx.local();
    let game =
        match tokio::task::spawn_blocking(move || app.get(gid.as_deref(), owner_clone.as_deref()))
            .await
        {
            Ok(Some(g)) => g,
            Ok(None) => {
                return send_json(&ctx.method, StatusCode::OK, &json!({ "nogame": true }), &[]);
            }
            Err(e) => return blocking_join_error(&method_for_err, local_for_err, e),
        };

    // Long poll: wait asynchronously until version moves past `v` (25s timeout).
    if route == "wait" {
        let v = match query_first(&query, "v").unwrap_or("-1").parse::<i64>() {
            Ok(n) => n,
            Err(_) => {
                return send_error(
                    &ctx.method,
                    StatusCode::BAD_REQUEST,
                    "v must be a number",
                    &[],
                );
            }
        };
        let who = ctx.remote_peer().then(|| ctx.client.clone());
        let Ok(_wait_guard) = WaitGuard::acquire(Arc::clone(&ctx.app), who) else {
            return send_error(
                &ctx.method,
                StatusCode::TOO_MANY_REQUESTS,
                "too many open waits",
                &[("retry-after".to_string(), "2".to_string())],
            );
        };
        if v >= 0 && !ctx.app.is_closing() {
            game.wait(v as u64, WAIT_TIMEOUT).await;
        }
    }

    tokio::task::spawn_blocking(move || {
        execute_game_route(
            &ctx,
            &game,
            &route,
            &query,
            &body,
            owner.as_deref(),
            since_raw,
        )
    })
    .await
    .unwrap_or_else(|e| blocking_join_error(&method_for_err, local_for_err, e))
}

fn execute_game_route(
    ctx: &ReqCtx,
    g: &Arc<WebGame>,
    route: &str,
    query: &HashMap<String, Vec<String>>,
    body: &JsonBody,
    owner: Option<&str>,
    mut since: usize,
) -> Response {
    let post = ctx.method == Method::POST;
    let mut guard = g.lock();
    guard.expire_offer(None);

    let mut extra = Map::new();
    let seat: usize;

    if route == "join" && post {
        let name = if ctx.app.accounts.is_some() && !ctx.local() {
            let Some(ref acc_user) = ctx.account else {
                return send_error(
                    &ctx.method,
                    StatusCode::FORBIDDEN,
                    "sign in to join a game",
                    &[],
                );
            };
            Some(acc_user.name.clone())
        } else {
            body.get_str("name")
        };
        let (joined_seat, token) = match guard.join(name.as_deref()) {
            Ok(pair) => pair,
            Err(e) => return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]),
        };
        seat = joined_seat;
        extra.insert("board".to_string(), guard.table.geometry.clone());
        let mut toks = Map::new();
        toks.insert(seat.to_string(), Value::String(token));
        extra.insert("tokens".to_string(), Value::Object(toks));
    } else {
        let key = seat_key(&ctx.headers);
        let found = guard.seat_of(key.as_deref());
        if found.is_none() && key.is_some() {
            return send_error(
                &ctx.method,
                StatusCode::FORBIDDEN,
                "that seat key doesn't belong to this game",
                &[],
            );
        }
        seat = match found {
            Some(s) => s,
            None => {
                if owner != Some(g.owner.as_str()) || guard.table.mode == "online" {
                    return send_json(&ctx.method, StatusCode::OK, &guard.lobby(), &[]);
                }
                match guard.table.humans.first().copied() {
                    Some(h) => h,
                    None => {
                        return send_error(
                            &ctx.method,
                            StatusCode::BAD_REQUEST,
                            "this game has no human players",
                            &[],
                        );
                    }
                }
            }
        };

        match route {
            "board" => {
                extra.insert("board".to_string(), guard.table.geometry.clone());
            }
            "state" | "wait" => {}
            "step" if post => {
                guard.step(body.get_u64_strict("v"));
            }
            "act" if post => {
                let raw_action = body.get_value("action");
                if let Err(e) = guard.act(raw_action.as_ref(), Some(seat)) {
                    return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
                }
            }
            "respond" if post => {
                let accept = body.get_truthy("accept");
                let counter = body.get_value("counter");
                if let Err(e) = guard.respond(accept, Some(seat), counter.as_ref()) {
                    return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
                }
            }
            "offer" if post => {
                let give = body.get_value("give");
                let get = body.get_value("get");
                if let Err(e) = guard.make_offer(give.as_ref(), get.as_ref(), Some(seat)) {
                    return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
                }
            }
            "undo" if post => match guard.undo(Some(seat)) {
                Ok(undone) => {
                    let did_undo = undone.is_some();
                    extra.insert(
                        "undone".to_string(),
                        undone.map_or(Value::Null, Value::String),
                    );
                    if did_undo {
                        since = 0;
                        extra.insert("reset_log".to_string(), Value::Bool(true));
                    }
                }
                Err(e) => {
                    return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
                }
            },
            "takeback" if post => {
                if let Err(e) = guard.answer_takeback(body.get_truthy("ok"), Some(seat)) {
                    return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
                }
            }
            "start" if post => {
                if guard.table.humans.first().copied() != Some(seat) {
                    return send_error(
                        &ctx.method,
                        StatusCode::FORBIDDEN,
                        "only the host can start the game",
                        &[],
                    );
                }
                guard.fill_with_bots(None);
            }
            "hint" => match guard.table.hint(Some(seat)) {
                Ok(h) => {
                    extra.insert("hint".to_string(), h);
                }
                Err(e) => {
                    return send_error(&ctx.method, StatusCode::BAD_REQUEST, e.to_string(), &[]);
                }
            },
            "eval" => {
                let ev = guard.table.evaluate(Some(seat));
                extra.insert("eval".to_string(), ev);
            }
            "settings" if post => {
                if body.contains_key("review") {
                    guard
                        .table
                        .review_on
                        .insert(seat, body.get_truthy("review"));
                }
                if body.contains_key("mute_offers") {
                    guard.mute_offers(seat, body.get_truthy("mute_offers"));
                }
            }
            _ => {
                return send_error(&ctx.method, StatusCode::NOT_FOUND, "unknown route", &[]);
            }
        }
    }

    if let Some(ep) = query_first(query, "ep")
        && ep != guard.table.epoch.to_string()
    {
        since = 0;
        extra.insert("reset_log".to_string(), Value::Bool(true));
    }
    if let Some(lan) = ctx.app.lan() {
        extra.insert("lan".to_string(), Value::String(lan));
    }
    extra.insert(
        "own".to_string(),
        Value::Bool(owner.is_some_and(|o| o == g.owner)),
    );

    let mut out = guard.view(Some(seat), since, false);
    if let Some(obj) = out.as_object_mut() {
        for (k, v) in extra {
            obj.insert(k, v);
        }
    }
    send_json(&ctx.method, StatusCode::OK, &out, &[])
}

// ------------------------------------------------------------------ Top-level Axum handler

async fn handle_request(
    State(app): State<Arc<App>>,
    ConnectInfo(PeerAddr(peer)): ConnectInfo<PeerAddr>,
    req: Request,
) -> Response {
    let (parts, body) = req.into_parts();
    let method = parts.method;
    let uri = parts.uri;
    let headers = parts.headers;

    let Ok(_in_flight_permit) = app.in_flight.clone().try_acquire_owned() else {
        return send_error(
            &method,
            StatusCode::SERVICE_UNAVAILABLE,
            "server busy, try again",
            &[("retry-after".to_string(), "1".to_string())],
        );
    };

    let verbose = app.verbose;
    let build_hdr = app.build.clone();
    let ctx = ReqCtx::new(app, method.clone(), peer.ip(), headers);
    let remote_for_log = ctx.remote.clone();
    let method_for_log = ctx.method.clone();

    let mut resp = match method {
        Method::GET | Method::HEAD | Method::POST => {
            if let Some(blocked) = check_guard(&ctx) {
                blocked
            } else {
                dispatch_request(ctx, &uri, body).await
            }
        }
        _ => send_error(
            &ctx.method,
            StatusCode::METHOD_NOT_ALLOWED,
            "method not allowed",
            &[("allow".to_string(), "GET, HEAD, POST".to_string())],
        ),
    };

    if let Some(ref b) = build_hdr
        && let Ok(val) = HeaderValue::from_str(b)
    {
        resp.headers_mut()
            .insert(HeaderName::from_static("x-hexfield-build"), val);
    }

    if verbose {
        let path_and_query = uri.path_and_query().map_or(uri.path(), |pq| pq.as_str());
        eprintln!(
            "{} {} {} {}",
            remote_for_log,
            method_for_log,
            path_and_query,
            resp.status().as_u16()
        );
    }

    resp
}

async fn dispatch_request(mut ctx: ReqCtx, uri: &axum::http::Uri, body: Body) -> Response {
    let path = uri.path();
    let query = parse_query(uri.query());

    if ctx.method == Method::POST {
        let Some(route) = path.strip_prefix("/api/") else {
            return send_error(&ctx.method, StatusCode::NOT_FOUND, "not found", &[]);
        };
        // Only the host may import, so only the host may send a 4 MiB body.
        if route == "import" {
            ctx.load_account().await;
        }
        let limit = if route == "import" && ctx.owner().is_some() {
            MAX_IMPORT
        } else {
            MAX_BODY
        };
        let parsed = match read_json_body(&ctx.headers, body, limit).await {
            Ok(b) => b,
            Err(msg) => {
                return send_error(
                    &ctx.method,
                    StatusCode::BAD_REQUEST,
                    format!("bad request body: {msg}"),
                    &[],
                );
            }
        };
        if route == "host" {
            return handle_host_login(&ctx, &parsed);
        }
        if ACCOUNT_ROUTES.contains(&route) {
            if route == "me" {
                ctx.load_account().await;
                return handle_me(&ctx);
            }
            let route_owned = route.to_string();
            let method_for_err = ctx.method.clone();
            let local_for_err = ctx.local();
            return tokio::task::spawn_blocking(move || handle_auth(&ctx, &route_owned, &parsed))
                .await
                .unwrap_or_else(|e| blocking_join_error(&method_for_err, local_for_err, e));
        }
        if route != "import" {
            ctx.load_account().await;
        }
        return handle_api(ctx, route.to_string(), query, parsed).await;
    }

    // GET or HEAD
    if path == "/healthz" {
        return handle_healthz(&ctx);
    }
    if let Some(route) = path.strip_prefix("/api/") {
        if ctx.method == Method::HEAD {
            return send_error(
                &ctx.method,
                StatusCode::METHOD_NOT_ALLOWED,
                "use GET",
                &[("allow".to_string(), "GET, POST".to_string())],
            );
        }
        let empty = JsonBody::empty();
        if ACCOUNT_ROUTES.contains(&route) {
            if route == "me" {
                ctx.load_account().await;
                return handle_me(&ctx);
            }
            let route_owned = route.to_string();
            let method_for_err = ctx.method.clone();
            let local_for_err = ctx.local();
            return tokio::task::spawn_blocking(move || handle_auth(&ctx, &route_owned, &empty))
                .await
                .unwrap_or_else(|e| blocking_join_error(&method_for_err, local_for_err, e));
        }
        ctx.load_account().await;
        return handle_api(ctx, route.to_string(), query, empty).await;
    }

    let path_owned = path.to_string();
    let method_for_err = ctx.method.clone();
    let local_for_err = ctx.local();
    tokio::task::spawn_blocking(move || serve_static(&ctx, &path_owned))
        .await
        .unwrap_or_else(|e| blocking_join_error(&method_for_err, local_for_err, e))
}

/// Build the Axum router backed by `app`.
pub fn router(app: Arc<App>) -> Router {
    Router::new().fallback(handle_request).with_state(app)
}

// ------------------------------------------------------------------ Capped listener with idle timeout

/// `TcpStream` wrapper that releases a connection permit on drop and enforces separate read and
/// write idle timeouts.
///
/// Hyper polls `poll_read` concurrently while a response future is running to detect peer EOF,
/// so `read_timeout` (`READ_IDLE_TIMEOUT = 65s`) gives ample headroom above `WAIT_TIMEOUT` (25s)
/// and slow `/api/import` replays, while `write_timeout` (`WRITE_IDLE_TIMEOUT = 30s`) is armed
/// only when writes/flushes stall so slow readers are still cut off promptly.
pub struct IdleTimeoutStream {
    inner: TcpStream,
    read_idle: Pin<Box<Sleep>>,
    write_idle: Pin<Box<Sleep>>,
    read_timeout: Duration,
    write_timeout: Duration,
    write_pending: bool,
    _permit: OwnedSemaphorePermit,
}

impl IdleTimeoutStream {
    fn new(
        inner: TcpStream,
        read_timeout: Duration,
        write_timeout: Duration,
        permit: OwnedSemaphorePermit,
    ) -> Self {
        Self {
            inner,
            read_idle: Box::pin(sleep(read_timeout)),
            write_idle: Box::pin(sleep(write_timeout)),
            read_timeout,
            write_timeout,
            write_pending: false,
            _permit: permit,
        }
    }

    fn reset_read_timer(&mut self) {
        self.read_idle
            .as_mut()
            .reset(tokio::time::Instant::now() + self.read_timeout);
    }

    fn poll_write_timeout(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.write_pending {
            self.write_pending = true;
            self.write_idle
                .as_mut()
                .reset(tokio::time::Instant::now() + self.write_timeout);
        }
        if self.write_idle.as_mut().poll(cx).is_ready() {
            Poll::Ready(Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "connection idle timeout",
            )))
        } else {
            Poll::Pending
        }
    }
}

impl AsyncRead for IdleTimeoutStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        match Pin::new(&mut self.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                if buf.filled().len() > before {
                    self.reset_read_timer();
                }
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => {
                if self.read_idle.as_mut().poll(cx).is_ready() {
                    Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "connection idle timeout",
                    )))
                } else {
                    Poll::Pending
                }
            }
        }
    }
}

impl AsyncWrite for IdleTimeoutStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match Pin::new(&mut self.inner).poll_write(cx, buf) {
            Poll::Ready(Ok(n)) => {
                if n > 0 {
                    self.write_pending = false;
                    self.reset_read_timer();
                }
                Poll::Ready(Ok(n))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => match self.poll_write_timeout(cx) {
                Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
                _ => Poll::Pending,
            },
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match Pin::new(&mut self.inner).poll_flush(cx) {
            Poll::Ready(Ok(())) => {
                self.write_pending = false;
                self.reset_read_timer();
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => self.poll_write_timeout(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// `axum::serve::Listener` capping concurrent sockets at `MAX_CONN` with read/write idle timeouts.
pub struct CappedListener {
    inner: TcpListener,
    slots: Arc<Semaphore>,
    read_timeout: Duration,
    write_timeout: Duration,
}

impl CappedListener {
    pub fn new(inner: TcpListener) -> Self {
        Self::with_timeouts(inner, MAX_CONN, READ_IDLE_TIMEOUT, WRITE_IDLE_TIMEOUT)
    }

    pub fn with_limits(inner: TcpListener, max_conn: usize, idle_timeout: Duration) -> Self {
        Self::with_timeouts(inner, max_conn, idle_timeout, idle_timeout)
    }

    pub fn with_timeouts(
        inner: TcpListener,
        max_conn: usize,
        read_timeout: Duration,
        write_timeout: Duration,
    ) -> Self {
        Self {
            inner,
            slots: Arc::new(Semaphore::new(max_conn)),
            read_timeout,
            write_timeout,
        }
    }
}

impl axum::serve::Listener for CappedListener {
    type Io = IdleTimeoutStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.inner.accept().await {
                Ok((stream, addr)) => {
                    let _ = stream.set_nodelay(true);
                    match self.slots.clone().try_acquire_owned() {
                        Ok(permit) => {
                            return (
                                IdleTimeoutStream::new(
                                    stream,
                                    self.read_timeout,
                                    self.write_timeout,
                                    permit,
                                ),
                                addr,
                            );
                        }
                        Err(_) => {
                            // At capacity: drop the socket immediately instead of piling up tasks.
                            drop(stream);
                        }
                    }
                }
                Err(_) => {
                    sleep(Duration::from_millis(20)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

/// Wrapper around `SocketAddr` so `ConnectInfo<PeerAddr>` works with [`CappedListener`].
#[derive(Debug, Clone, Copy)]
pub struct PeerAddr(pub SocketAddr);

impl Connected<axum::serve::IncomingStream<'_, CappedListener>> for PeerAddr {
    fn connect_info(stream: axum::serve::IncomingStream<'_, CappedListener>) -> Self {
        Self(*stream.remote_addr())
    }
}

/// Serve `app` on an already-bound `TcpListener` until `shutdown` resolves.
pub async fn serve_with_shutdown<F>(
    listener: TcpListener,
    app: Arc<App>,
    shutdown: F,
) -> io::Result<()>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let capped = CappedListener::new(listener);
    let app_on_shutdown = Arc::clone(&app);
    let app_after_drain = Arc::clone(&app);
    let make_svc = router(app).into_make_service_with_connect_info::<PeerAddr>();
    let res = axum::serve(capped, make_svc)
        .with_graceful_shutdown(async move {
            shutdown.await;
            // Wake active /api/wait long-polls immediately so graceful drain finishes well within
            // container stop_grace_period instead of waiting for WAIT_TIMEOUT.
            let _ = tokio::task::spawn_blocking(move || app_on_shutdown.close()).await;
        })
        .await;
    // Flush any final mutations from requests that completed during drain (idempotent).
    let _ = tokio::task::spawn_blocking(move || app_after_drain.close()).await;
    res
}

/// Wait for SIGINT (Ctrl+C) or SIGTERM (on Unix).
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
