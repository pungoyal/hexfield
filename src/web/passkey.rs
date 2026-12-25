//! WebAuthn ES256 (ECDSA P-256 + SHA-256) passkey registration, assertion verification,
//! origin/RP ID validation, and one-time challenge management.

use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::{
    Engine as _,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub const ES256: i32 = -7;
pub const FLAG_UP: u8 = 0x01;
pub const FLAG_UV: u8 = 0x04;
pub const FLAG_AT: u8 = 0x40;

/// DER SubjectPublicKeyInfo prefix for an uncompressed P-256 public key (26 bytes before `0x04 || x || y`).
pub const SPKI_PREFIX: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];

/// P-256 subgroup order `N` in big-endian bytes.
const P256_ORDER: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63, 0x25, 0x51,
];

/// Default lifetime of a passkey challenge prompt (matches `CHALLENGE_TTL = 300`).
pub const CHALLENGE_TTL: Duration = Duration::from_secs(300);
/// Maximum concurrent challenges server-wide (matches `MAX_CHALLENGES = 10000`).
pub const MAX_CHALLENGES: usize = 10_000;
/// Maximum concurrent challenges per remote client address (matches `MAX_CHALLENGES_EACH = 20`).
pub const MAX_CHALLENGES_EACH: usize = 20;

/// Validation / cryptographic verification errors (mapped to HTTP 400 in `web::server`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasskeyError {
    BadBase64,
    NotP256Key,
    NotOnCurve,
    BadSignature,
    BadClientData,
    WrongType,
    WrongOrigin,
    InvalidOrigin,
    NoChallenge,
    WrongRpId,
    UserNotPresent,
    UnsupportedAlgorithm,
    NoAttestedKey,
    BadCredentialId,
    SignatureMismatch,
}

impl fmt::Display for PasskeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BadBase64 => "bad base64",
            Self::NotP256Key => "not a P-256 public key",
            Self::NotOnCurve => "the public key is not on the curve",
            Self::BadSignature => "bad signature",
            Self::BadClientData => "bad client data",
            Self::WrongType => "wrong kind of passkey response",
            Self::WrongOrigin => "the passkey answered for another site",
            Self::InvalidOrigin => "passkeys require HTTPS or localhost (not an IP address)",
            Self::NoChallenge => "no challenge",
            Self::WrongRpId => "the passkey belongs to another site",
            Self::UserNotPresent => "no one touched the passkey",
            Self::UnsupportedAlgorithm => {
                "this passkey uses an algorithm the server doesn't support"
            }
            Self::NoAttestedKey => "the passkey sent no key",
            Self::BadCredentialId => "bad credential id",
            Self::SignatureMismatch => "the passkey's signature doesn't match",
        })
    }
}

impl std::error::Error for PasskeyError {}

/// Unpadded base64url encoding matching `passkey.b64u`.
pub fn b64u(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(data)
}

/// Base64url decoding (accepts unpadded or properly padded strings, matching `passkey.unb64u`).
pub fn unb64u(text: &str) -> Result<Vec<u8>, PasskeyError> {
    if text.contains('=') {
        URL_SAFE.decode(text).map_err(|_| PasskeyError::BadBase64)
    } else {
        URL_SAFE_NO_PAD
            .decode(text)
            .map_err(|_| PasskeyError::BadBase64)
    }
}

/// Extract the lowercase hostname from a `Host` header or URL authority (`Example.com:8765` -> `example.com`).
pub fn host_name(value: &str) -> String {
    let trimmed = value.trim().to_ascii_lowercase();
    if let Some(rest) = trimmed.strip_prefix('[') {
        return rest
            .find(']')
            .map(|end| rest[..end].to_owned())
            .unwrap_or_default();
    }
    match trimmed.rsplit_once(':') {
        Some((host, _)) => host.to_owned(),
        None => trimmed,
    }
}

fn is_valid_host_chars(host: &str) -> bool {
    !host.is_empty()
        && host.bytes().all(|b| {
            !b.is_ascii_control()
                && !b.is_ascii_whitespace()
                && !matches!(b, b'/' | b'\\' | b'?' | b'#' | b'@' | b':')
        })
}

/// WebAuthn RP IDs must be valid domain names and never bare IP literals.
pub fn is_valid_rp_id(rp_id: &str) -> bool {
    is_valid_host_chars(rp_id) && rp_id.parse::<IpAddr>().is_err()
}

/// WebAuthn origins must be `https://<domain>[:port]` or `http://localhost[:port]` (or `*.localhost`),
/// and never bare IP addresses.
pub fn is_valid_origin(origin: &str) -> bool {
    let (is_https, authority) = if let Some(rest) = origin.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = origin.strip_prefix("http://") {
        (false, rest)
    } else {
        return false;
    };
    if authority.is_empty()
        || authority.bytes().any(|b| {
            b.is_ascii_control()
                || b.is_ascii_whitespace()
                || matches!(b, b'/' | b'\\' | b'?' | b'#' | b'@')
        })
    {
        return false;
    }
    let host = host_name(authority);
    if !is_valid_rp_id(&host) {
        return false;
    }
    if let Some((_, port)) = authority.rsplit_once(':')
        && port.parse::<u16>().ok().filter(|&p| p > 0).is_none()
    {
        return false;
    }
    is_https || host == "localhost" || host.ends_with(".localhost")
}

/// Verify that `(rp_id, origin)` satisfy WebAuthn secure-context & domain rules.
pub fn validate_rp_and_origin(rp_id: &str, origin: &str) -> Result<(), PasskeyError> {
    if !is_valid_rp_id(rp_id) || !is_valid_origin(origin) {
        return Err(PasskeyError::InvalidOrigin);
    }
    let authority = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .unwrap_or("");
    let origin_host = host_name(authority);
    let rp_lower = rp_id.to_ascii_lowercase();
    if origin_host != rp_lower && !origin_host.ends_with(&format!(".{rp_lower}")) {
        return Err(PasskeyError::InvalidOrigin);
    }
    Ok(())
}

/// Derive and validate `(rp_id, origin)` from the HTTP `Host` header and TLS/proxy scheme.
pub fn rp_id_and_origin(host_header: &str, https: bool) -> Result<(String, String), PasskeyError> {
    let raw_host = host_header.trim();
    let rp_id = host_name(raw_host);
    let origin = format!("{}://{raw_host}", if https { "https" } else { "http" });
    validate_rp_and_origin(&rp_id, &origin)?;
    Ok((rp_id, origin))
}

/// Parse an uncompressed 64-byte `(x || y)` P-256 public key into a `p256::ecdsa::VerifyingKey`.
pub fn verifying_key_from_xy(xy: &[u8; 64]) -> Result<VerifyingKey, PasskeyError> {
    let mut sec1 = [0u8; 65];
    sec1[0] = 0x04;
    sec1[1..].copy_from_slice(xy);
    VerifyingKey::from_sec1_bytes(&sec1).map_err(|_| PasskeyError::NotOnCurve)
}

/// Parse a 91-byte DER SubjectPublicKeyInfo holding an uncompressed P-256 key into 64-byte `x || y`.
pub fn public_key(spki: &[u8]) -> Result<[u8; 64], PasskeyError> {
    if spki.len() != 91 || !spki.starts_with(&SPKI_PREFIX) || spki[26] != 0x04 {
        return Err(PasskeyError::NotP256Key);
    }
    let mut xy = [0u8; 64];
    xy.copy_from_slice(&spki[27..91]);
    // Validate point coordinates and curve membership via p256.
    verifying_key_from_xy(&xy)?;
    Ok(xy)
}

/// Parse `(r_bytes, s_bytes)` from a strict DER-encoded ECDSA signature (matching `passkey._signature`).
fn parse_der_signature(der: &[u8]) -> Result<(&[u8], &[u8]), PasskeyError> {
    if der.len() < 8 || der[0] != 0x30 || usize::from(der[1]) != der.len() - 2 {
        return Err(PasskeyError::BadSignature);
    }
    let (r, next) = parse_der_integer(der, 2)?;
    let (s, end) = parse_der_integer(der, next)?;
    if end != der.len() {
        return Err(PasskeyError::BadSignature);
    }
    Ok((r, s))
}

fn parse_der_integer(der: &[u8], i: usize) -> Result<(&[u8], usize), PasskeyError> {
    if i + 2 > der.len() || der[i] != 0x02 {
        return Err(PasskeyError::BadSignature);
    }
    let len = usize::from(der[i + 1]);
    if !(1..=33).contains(&len) || i + 2 + len > der.len() {
        return Err(PasskeyError::BadSignature);
    }
    Ok((&der[i + 2..i + 2 + len], i + 2 + len))
}

/// Convert a big-endian DER integer slice into a 32-byte scalar in `1..N`, or `None` if out of range.
fn scalar_in_range(bytes: &[u8]) -> Option<[u8; 32]> {
    let first_nonzero = bytes.iter().position(|&b| b != 0)?;
    let trimmed = &bytes[first_nonzero..];
    if trimmed.len() > 32 {
        return None;
    }
    let mut out = [0u8; 32];
    out[32 - trimmed.len()..].copy_from_slice(trimmed);
    if out < P256_ORDER { Some(out) } else { None }
}

/// Verify an ES256 (ECDSA P-256 + SHA-256) DER signature against a 64-byte `(x || y)` key.
///
/// Returns `Err(PasskeyError::BadSignature)` for structurally malformed DER (matching Python),
/// `Ok(false)` for out-of-range scalars (`r == 0`, `s == 0`, etc.) or signature mismatch, and
/// `Ok(true)` when the signature is valid (accepting both low-S and high-S).
pub fn verify(key: &[u8; 64], message: &[u8], der: &[u8]) -> Result<bool, PasskeyError> {
    let (r_raw, s_raw) = parse_der_signature(der)?;
    let (Some(r), Some(s)) = (scalar_in_range(r_raw), scalar_in_range(s_raw)) else {
        return Ok(false);
    };
    let vk = verifying_key_from_xy(key)?;
    let mut rs = [0u8; 64];
    rs[..32].copy_from_slice(&r);
    rs[32..].copy_from_slice(&s);
    let Ok(sig) = Signature::from_slice(&rs) else {
        return Ok(false);
    };
    Ok(vk.verify(message, &sig).is_ok())
}

fn is_json_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

fn parse_client_data(raw: &[u8], kind: &str, origin: &str) -> Result<String, PasskeyError> {
    let value: Value = serde_json::from_slice(raw).map_err(|_| PasskeyError::BadClientData)?;
    let Some(obj) = value.as_object() else {
        return Err(PasskeyError::WrongType);
    };
    if obj.get("type").and_then(Value::as_str) != Some(kind) {
        return Err(PasskeyError::WrongType);
    }
    if obj.get("origin").and_then(Value::as_str) != Some(origin)
        || obj.get("crossOrigin").is_some_and(is_json_truthy)
    {
        return Err(PasskeyError::WrongOrigin);
    }
    let Some(challenge) = obj.get("challenge").and_then(Value::as_str) else {
        return Err(PasskeyError::NoChallenge);
    };
    Ok(challenge.to_owned())
}

fn parse_auth_data(raw: &[u8], rp_id: &str) -> Result<(u8, u32), PasskeyError> {
    if raw.len() < 37 {
        return Err(PasskeyError::WrongRpId);
    }
    let expected_hash: [u8; 32] = Sha256::digest(rp_id.as_bytes()).into();
    if !bool::from(raw[..32].ct_eq(&expected_hash)) {
        return Err(PasskeyError::WrongRpId);
    }
    let flags = raw[32];
    if flags & FLAG_UP == 0 {
        return Err(PasskeyError::UserNotPresent);
    }
    let sign_count = u32::from_be_bytes([raw[33], raw[34], raw[35], raw[36]]);
    Ok((flags, sign_count))
}

/// Verified WebAuthn registration result (from `navigator.credentials.create`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration {
    pub challenge: String,
    pub credential_id: Vec<u8>,
    pub public_key: [u8; 64],
    pub sign_count: u32,
}

/// Verified WebAuthn assertion result (from `navigator.credentials.get`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assertion {
    pub challenge: String,
    pub sign_count: u32,
}

/// Verify a new passkey registration ceremony.
pub fn registration(
    client_data: &[u8],
    auth_data: &[u8],
    spki: &[u8],
    alg: i32,
    rp_id: &str,
    origin: &str,
) -> Result<Registration, PasskeyError> {
    if alg != ES256 {
        return Err(PasskeyError::UnsupportedAlgorithm);
    }
    validate_rp_and_origin(rp_id, origin)?;
    let challenge = parse_client_data(client_data, "webauthn.create", origin)?;
    let (flags, sign_count) = parse_auth_data(auth_data, rp_id)?;
    if flags & FLAG_AT == 0 || auth_data.len() < 55 {
        return Err(PasskeyError::NoAttestedKey);
    }
    let size = usize::from(u16::from_be_bytes([auth_data[53], auth_data[54]]));
    if !(1..=1023).contains(&size) || auth_data.len() < 55 + size {
        return Err(PasskeyError::BadCredentialId);
    }
    let credential_id = auth_data[55..55 + size].to_vec();
    let public_key = public_key(spki)?;
    Ok(Registration {
        challenge,
        credential_id,
        public_key,
        sign_count,
    })
}

/// Verify a passkey sign-in assertion ceremony.
pub fn assertion(
    client_data: &[u8],
    auth_data: &[u8],
    signature: &[u8],
    key: &[u8; 64],
    rp_id: &str,
    origin: &str,
) -> Result<Assertion, PasskeyError> {
    validate_rp_and_origin(rp_id, origin)?;
    let challenge = parse_client_data(client_data, "webauthn.get", origin)?;
    let (_, sign_count) = parse_auth_data(auth_data, rp_id)?;
    let client_hash: [u8; 32] = Sha256::digest(client_data).into();
    let mut signed_payload = Vec::with_capacity(auth_data.len() + 32);
    signed_payload.extend_from_slice(auth_data);
    signed_payload.extend_from_slice(&client_hash);
    if !verify(key, &signed_payload, signature)? {
        return Err(PasskeyError::SignatureMismatch);
    }
    Ok(Assertion {
        challenge,
        sign_count,
    })
}

/// Details attached to a pending signup challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignupChallenge {
    pub user_id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
enum PendingPayload {
    Signup(SignupChallenge),
    Signin,
}

#[derive(Debug, Clone)]
struct PendingChallenge {
    payload: PendingPayload,
    expires_at: Instant,
    client: String,
}

/// Errors returned by [`ChallengeStore`] (mapped to HTTP 403 in `web::server`).
#[derive(Debug)]
pub enum ChallengeError {
    TooMany,
    Expired,
    Rng(getrandom::Error),
}

impl fmt::Display for ChallengeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooMany => f.write_str("too many sign-ins at once, try again in a few minutes"),
            Self::Expired => f.write_str("that passkey prompt has expired, try again"),
            Self::Rng(err) => write!(f, "random source failed: {err}"),
        }
    }
}

impl std::error::Error for ChallengeError {}

impl From<getrandom::Error> for ChallengeError {
    fn from(err: getrandom::Error) -> Self {
        Self::Rng(err)
    }
}

/// Thread-safe, single-use WebAuthn challenge store with TTL and per-client/global caps.
pub struct ChallengeStore {
    ttl: Duration,
    max_total: usize,
    max_per_client: usize,
    entries: Mutex<HashMap<String, PendingChallenge>>,
}

impl Default for ChallengeStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ChallengeStore {
    pub fn new() -> Self {
        Self::with_limits(CHALLENGE_TTL, MAX_CHALLENGES, MAX_CHALLENGES_EACH)
    }

    pub fn with_limits(ttl: Duration, max_total: usize, max_per_client: usize) -> Self {
        Self {
            ttl,
            max_total,
            max_per_client,
            entries: Mutex::new(HashMap::new()),
        }
    }

    fn lock_entries(&self) -> std::sync::MutexGuard<'_, HashMap<String, PendingChallenge>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn issue(
        &self,
        client: &str,
        payload: PendingPayload,
        now: Instant,
    ) -> Result<String, ChallengeError> {
        let mut entries = self.lock_entries();
        entries.retain(|_, v| v.expires_at > now);
        let client_count = entries.values().filter(|v| v.client == client).count();
        if entries.len() >= self.max_total || client_count >= self.max_per_client {
            return Err(ChallengeError::TooMany);
        }
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes)?;
        let token = b64u(&bytes);
        entries.insert(
            token.clone(),
            PendingChallenge {
                payload,
                expires_at: now + self.ttl,
                client: client.to_owned(),
            },
        );
        Ok(token)
    }

    /// Issue a fresh single-use signup challenge bound to `(user_id, name)`.
    pub fn issue_signup(
        &self,
        client: &str,
        user_id: String,
        name: String,
    ) -> Result<String, ChallengeError> {
        self.issue_signup_at(client, user_id, name, Instant::now())
    }

    /// Deterministic clock variant of [`Self::issue_signup`].
    pub fn issue_signup_at(
        &self,
        client: &str,
        user_id: String,
        name: String,
        now: Instant,
    ) -> Result<String, ChallengeError> {
        self.issue(
            client,
            PendingPayload::Signup(SignupChallenge { user_id, name }),
            now,
        )
    }

    /// Issue a fresh single-use sign-in challenge.
    pub fn issue_signin(&self, client: &str) -> Result<String, ChallengeError> {
        self.issue_signin_at(client, Instant::now())
    }

    /// Deterministic clock variant of [`Self::issue_signin`].
    pub fn issue_signin_at(&self, client: &str, now: Instant) -> Result<String, ChallengeError> {
        self.issue(client, PendingPayload::Signin, now)
    }

    /// Consume a pending signup challenge (single-use, fails if missing, expired, or wrong kind).
    pub fn consume_signup(&self, challenge: &str) -> Result<SignupChallenge, ChallengeError> {
        self.consume_signup_at(challenge, Instant::now())
    }

    /// Deterministic clock variant of [`Self::consume_signup`].
    pub fn consume_signup_at(
        &self,
        challenge: &str,
        now: Instant,
    ) -> Result<SignupChallenge, ChallengeError> {
        let entry = self.lock_entries().remove(challenge);
        match entry {
            Some(PendingChallenge {
                payload: PendingPayload::Signup(details),
                expires_at,
                ..
            }) if expires_at >= now => Ok(details),
            _ => Err(ChallengeError::Expired),
        }
    }

    /// Consume a pending sign-in challenge (single-use, fails if missing, expired, or wrong kind).
    pub fn consume_signin(&self, challenge: &str) -> Result<(), ChallengeError> {
        self.consume_signin_at(challenge, Instant::now())
    }

    /// Deterministic clock variant of [`Self::consume_signin`].
    pub fn consume_signin_at(&self, challenge: &str, now: Instant) -> Result<(), ChallengeError> {
        let entry = self.lock_entries().remove(challenge);
        match entry {
            Some(PendingChallenge {
                payload: PendingPayload::Signin,
                expires_at,
                ..
            }) if expires_at >= now => Ok(()),
            _ => Err(ChallengeError::Expired),
        }
    }

    pub fn clear(&self) {
        self.lock_entries().clear();
    }

    pub fn len(&self) -> usize {
        self.lock_entries().len()
    }

    pub fn is_empty(&self) -> bool {
        self.lock_entries().is_empty()
    }
}
