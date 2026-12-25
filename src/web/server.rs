//! Axum HTTP server for the Hexfield browser UI, REST/long-poll API, passkeys, and static assets.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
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
use crate::record::Record;
use crate::store;
use crate::web::accounts::{self, AccountError, Accounts, SessionUser};
use crate::web::passkey::{self, ChallengeError, ChallengeStore, PasskeyError, host_name};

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

/// Locate the static assets directory (`hexfield/web/static` in source, or installed layout).
pub fn discover_static_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("HEXFIELD_STATIC_DIR") {
        let p = PathBuf::from(dir);
        if p.is_dir() {
            return p;
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin_dir) = exe.parent()
    {
        let installed = bin_dir.join("../share/hexfield/static");
        if installed.is_dir() {
            return installed;
        }
        let sibling = bin_dir.join("static");
        if sibling.is_dir() {
            return sibling;
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let local = cwd.join("hexfield/web/static");
        if local.is_dir() {
            return local;
        }
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("hexfield/web/static");
    if manifest.is_dir() {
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

/// Shared application state for the HTTP server.
pub struct App {
    pub persist: bool,
    pub home_dir: PathBuf,
    pub static_dir: PathBuf,
    pub verbose: bool,
    pub lan: RwLock<Option<String>>,
    pub host_key_hash: RwLock<Option<String>>,
    pub hosts: RwLock<HashSet<String>>,
    pub behind_proxy: AtomicBool,
    pub accounts: Option<Arc<Accounts>>,
    pub challenges: ChallengeStore,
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

        Ok(Self {
            persist: config.persist,
            home_dir: config.home_dir,
            static_dir,
            verbose: config.verbose,
            lan: RwLock::new(config.lan),
            host_key_hash: RwLock::new(host_key_hash),
            hosts: RwLock::new(hosts),
            behind_proxy: AtomicBool::new(config.behind_proxy),
            accounts,
            challenges: ChallengeStore::new(),
            buckets: Mutex::new(HashMap::new()),
            waits: Mutex::new(HashMap::new()),
            static_cache: Mutex::new(HashMap::new()),
            in_flight: Arc::new(Semaphore::new(MAX_CONN)),
            epoch: Instant::now(),
        })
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

    /// Remove all saved (and, in Part 2, live) games belonging to a deleted account.
    pub fn forget(&self, owner: &str) {
        store::delete_owner_in(&self.home_dir, owner);
    }

    /// Graceful shutdown hook (closes any live sessions in Part 2).
    pub fn close(&self) {
        self.waits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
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
        let val: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if !val.is_object() {
            return Err("body must be a JSON object".to_string());
        }
        let fields: BTreeMap<String, Box<RawValue>> =
            serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        Ok(Self { fields })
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

struct ReqCtx<'a> {
    app: &'a App,
    method: Method,
    peer: IpAddr,
    headers: HeaderMap,
    proxied: bool,
    remote: String,
    client: String,
    raw_host: String,
    host: String,
    https: bool,
    account: Option<SessionUser>,
}

impl<'a> ReqCtx<'a> {
    fn new(app: &'a App, method: Method, peer: IpAddr, headers: HeaderMap) -> Self {
        let proxied = has_proxy_headers(&headers);
        let behind_proxy = app.behind_proxy();
        let remote = remote_addr(peer, &headers, behind_proxy);
        let client = client_key(peer, &headers, behind_proxy);
        let raw_host = header_str(&headers, "host")
            .unwrap_or("")
            .trim()
            .to_string();
        let host = host_name(&raw_host);
        let https = is_https(&headers);
        let account = app.accounts.as_ref().and_then(|acc| {
            let token = cookie_value(&headers, SESSION)?;
            acc.user(token).ok().flatten()
        });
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
            https,
            account,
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
            self.raw_host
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

fn resolve_static_path(static_dir: &Path, url_path: &str) -> Option<PathBuf> {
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

    let root = std::fs::canonicalize(static_dir).ok()?;
    let full = std::fs::canonicalize(root.join(&clean)).ok()?;
    if !full.starts_with(&root) || !full.is_file() {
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

fn serve_static(ctx: &ReqCtx<'_>, url_path: &str) -> Response {
    let Some(full) = resolve_static_path(&ctx.app.static_dir, url_path) else {
        return send_error(&ctx.method, StatusCode::NOT_FOUND, "not found", &[]);
    };
    let Ok(asset) = load_static(ctx.app, &full) else {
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

fn check_guard(ctx: &ReqCtx<'_>) -> Option<Response> {
    if !ctx.host.is_empty() && !ctx.app.is_known_host(&ctx.host) {
        return Some(send_error(
            &ctx.method,
            StatusCode::FORBIDDEN,
            format!(
                "this server doesn't answer to {}: start it with --allow-host {}",
                py_repr(&ctx.host),
                ctx.host
            ),
            &[],
        ));
    }

    if ctx.method == Method::POST
        && let Some(origin) = header_str(&ctx.headers, "origin")
    {
        let o = origin_host(origin);
        if o.is_empty() || (o != ctx.host && !ctx.app.host_in_allowlist(&o)) {
            return Some(send_error(
                &ctx.method,
                StatusCode::FORBIDDEN,
                "cross-site request refused",
                &[],
            ));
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

fn handle_healthz(ctx: &ReqCtx<'_>) -> Response {
    let build = std::env::var("HEXFIELD_BUILD").ok();
    send_json(
        &ctx.method,
        StatusCode::OK,
        &json!({
            "ok": true,
            "version": VERSION,
            "build": build,
        }),
        &[],
    )
}

fn handle_host_login(ctx: &ReqCtx<'_>, body: &JsonBody) -> Response {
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

fn handle_me(ctx: &ReqCtx<'_>) -> Response {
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

fn handle_auth(ctx: &ReqCtx<'_>, route: &str, body: &JsonBody) -> Response {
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
    ctx: &ReqCtx<'_>,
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
            let games = match store::list_games_in(&ctx.app.home_dir, 60, owner) {
                Ok(g) => g,
                Err(e) => return cant_open(&e),
            };
            let other_versions = store::other_versions_in(&ctx.app.home_dir, owner).unwrap_or(0);
            let out: Vec<Value> = games
                .into_iter()
                .map(|g| {
                    let mut v = serde_json::to_value(g).expect("GameSummary serializes");
                    if let Some(obj) = v.as_object_mut() {
                        // Part 2 checks live session map for this owner.
                        obj.insert("live".to_string(), Value::Bool(false));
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
        "delete" if post => match store::delete_in(&ctx.app.home_dir, &gid, owner) {
            Ok(deleted) => send_json(
                &ctx.method,
                StatusCode::OK,
                &json!({ "deleted": deleted }),
                &[],
            ),
            Err(e) => cant_open(&e),
        },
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
            // Extension point for Part 2 (`session.rs` live games).
            send_error(
                &ctx.method,
                StatusCode::NOT_IMPLEMENTED,
                "game sessions not yet wired",
                &[],
            )
        }
        "replay" | "replay_hint" => {
            // Extension point for Part 2 (`session.rs` replay).
            send_error(
                &ctx.method,
                StatusCode::NOT_IMPLEMENTED,
                "game sessions not yet wired",
                &[],
            )
        }
        _ => send_error(&ctx.method, StatusCode::NOT_FOUND, "unknown route", &[]),
    }
}

fn handle_api(
    ctx: &ReqCtx<'_>,
    route: &str,
    query: &HashMap<String, Vec<String>>,
    body: &JsonBody,
) -> Response {
    if let Some(since_str) = query_first(query, "since")
        && since_str.parse::<i64>().is_err()
    {
        return send_error(
            &ctx.method,
            StatusCode::BAD_REQUEST,
            "since must be a number",
            &[],
        );
    }

    let owner = ctx.owner();
    if HOST_ONLY.contains(&route) {
        let Some(owner) = owner else {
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
            return handle_host_routes(ctx, route, query, body, &owner);
        }
        if ctx.method == Method::POST {
            // Extension point for Part 2 (`session.rs` new game creation).
            return send_error(
                &ctx.method,
                StatusCode::NOT_IMPLEMENTED,
                "game sessions not yet wired",
                &[],
            );
        }
    }

    // Part 2 looks up the live/disk game session here; when none is active, Python returns `{"nogame": true}`.
    send_json(&ctx.method, StatusCode::OK, &json!({ "nogame": true }), &[])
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

    let ctx = ReqCtx::new(&app, method.clone(), peer.ip(), headers);

    let resp = match method {
        Method::GET | Method::HEAD | Method::POST => {
            if let Some(blocked) = check_guard(&ctx) {
                blocked
            } else {
                dispatch_request(&ctx, &uri, body).await
            }
        }
        _ => send_error(
            &ctx.method,
            StatusCode::METHOD_NOT_ALLOWED,
            "method not allowed",
            &[("allow".to_string(), "GET, HEAD, POST".to_string())],
        ),
    };

    if app.verbose {
        let path_and_query = uri.path_and_query().map_or(uri.path(), |pq| pq.as_str());
        eprintln!(
            "{} {} {} {}",
            ctx.remote,
            ctx.method,
            path_and_query,
            resp.status().as_u16()
        );
    }

    resp
}

async fn dispatch_request(ctx: &ReqCtx<'_>, uri: &axum::http::Uri, body: Body) -> Response {
    let path = uri.path();
    let query = parse_query(uri.query());

    if ctx.method == Method::POST {
        let Some(route) = path.strip_prefix("/api/") else {
            return send_error(&ctx.method, StatusCode::NOT_FOUND, "not found", &[]);
        };
        // Only the host may import, so only the host may send a 4 MiB body.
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
            return handle_host_login(ctx, &parsed);
        }
        if ACCOUNT_ROUTES.contains(&route) {
            return handle_auth(ctx, route, &parsed);
        }
        return handle_api(ctx, route, &query, &parsed);
    }

    // GET or HEAD
    if path == "/healthz" {
        return handle_healthz(ctx);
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
            return handle_auth(ctx, route, &empty);
        }
        return handle_api(ctx, route, &query, &empty);
    }

    serve_static(ctx, path)
}

/// Build the Axum router backed by `app`.
pub fn router(app: Arc<App>) -> Router {
    Router::new().fallback(handle_request).with_state(app)
}

// ------------------------------------------------------------------ Capped listener with idle timeout

/// `TcpStream` wrapper that releases a connection permit on drop and enforces an idle timeout.
pub struct IdleTimeoutStream {
    inner: TcpStream,
    idle: Pin<Box<Sleep>>,
    timeout: Duration,
    _permit: OwnedSemaphorePermit,
}

impl IdleTimeoutStream {
    fn new(inner: TcpStream, timeout: Duration, permit: OwnedSemaphorePermit) -> Self {
        Self {
            inner,
            idle: Box::pin(sleep(timeout)),
            timeout,
            _permit: permit,
        }
    }

    fn reset_timer(&mut self) {
        self.idle
            .as_mut()
            .reset(tokio::time::Instant::now() + self.timeout);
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
                    self.reset_timer();
                }
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => {
                if self.idle.as_mut().poll(cx).is_ready() {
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
                    self.reset_timer();
                }
                Poll::Ready(Ok(n))
            }
            other => other,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// `axum::serve::Listener` capping concurrent sockets at `MAX_CONN` with a 30s idle timeout.
pub struct CappedListener {
    inner: TcpListener,
    slots: Arc<Semaphore>,
    idle_timeout: Duration,
}

impl CappedListener {
    pub fn new(inner: TcpListener) -> Self {
        Self::with_limits(inner, MAX_CONN, IDLE_TIMEOUT)
    }

    pub fn with_limits(inner: TcpListener, max_conn: usize, idle_timeout: Duration) -> Self {
        Self {
            inner,
            slots: Arc::new(Semaphore::new(max_conn)),
            idle_timeout,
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
                                IdleTimeoutStream::new(stream, self.idle_timeout, permit),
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
    let make_svc = router(app).into_make_service_with_connect_info::<PeerAddr>();
    axum::serve(capped, make_svc)
        .with_graceful_shutdown(shutdown)
        .await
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
