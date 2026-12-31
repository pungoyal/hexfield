//! Player accounts, passkeys, and sessions stored in `$HEXFIELD_HOME/accounts.db`.
//!
//! Preserves exact schema and SQL compatibility with the Python release so rolling
//! deploys and rollbacks share the same SQLite database without migrations.

use std::fmt;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::record::now_unix_f64;
use crate::store;
use crate::web::passkey::b64u;

pub const SESSION_DAYS: u64 = 30;
pub const MAX_NAME_LEN: usize = 14;
pub const MAX_USERS: usize = 5000;
pub const MAX_PREFS_BYTES: usize = 8192;
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Exact SQLite schema shared with the Python release (compatible across rolling deploys/rollbacks).
pub const SCHEMA: &str = "
create table if not exists users (
  id text primary key,
  name text not null,
  host integer not null default 0,
  created real not null
);
create table if not exists passkeys (
  id blob primary key,
  user_id text not null references users(id) on delete cascade,
  public_key blob not null,
  sign_count integer not null,
  created real not null,
  used real
);
create unique index if not exists users_name on users (name collate nocase);
create table if not exists sessions (
  token_hash blob primary key,
  user_id text not null references users(id) on delete cascade,
  expires real not null
);
create table if not exists user_prefs (
  user_id text primary key references users(id) on delete cascade,
  prefs text not null,
  updated real not null
);
";

/// Errors returned by account storage operations.
#[derive(Debug)]
pub enum AccountError {
    EmptyName,
    Duplicate,
    CorruptKey,
    Rng(getrandom::Error),
    Db(rusqlite::Error),
    Io(std::io::Error),
}

impl fmt::Display for AccountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => f.write_str("choose a name"),
            Self::Duplicate => f.write_str("that name or passkey already has an account"),
            Self::CorruptKey => f.write_str("corrupt passkey public key in database"),
            Self::Rng(err) => write!(f, "random source failed: {err}"),
            Self::Db(err) => write!(f, "database error: {err}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for AccountError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Db(err) => Some(err),
            Self::Io(err) => Some(err),
            Self::EmptyName | Self::Duplicate | Self::CorruptKey | Self::Rng(_) => None,
        }
    }
}

impl From<rusqlite::Error> for AccountError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Db(err)
    }
}

impl From<std::io::Error> for AccountError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<getrandom::Error> for AccountError {
    fn from(err: getrandom::Error) -> Self {
        Self::Rng(err)
    }
}

/// The signed-in user resolved from a session cookie.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionUser {
    pub id: String,
    pub name: String,
    pub host: bool,
}

/// Summary row returned to the admin (`GET /api/accounts` and `POST /api/accounts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserSummary {
    pub id: String,
    pub name: String,
    pub host: bool,
    pub created: f64,
    pub seen: Option<f64>,
}

/// Credential lookup result: account id and 64-byte `(x || y)` P-256 public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyRecord {
    pub user_id: String,
    pub public_key: [u8; 64],
}

/// Hash a session token with SHA-256 (matching `accounts.py`).
pub fn hash_token(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Collapse whitespace and truncate to 14 Unicode characters (matching `server.py`).
pub fn normalize_name(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(MAX_NAME_LEN).collect()
}

/// Normalize and validate an account display name.
pub fn validate_name(raw: &str) -> Result<String, AccountError> {
    let name = normalize_name(raw);
    if name.is_empty() {
        return Err(AccountError::EmptyName);
    }
    Ok(name)
}

/// Check whether `id` is a valid 32-lowercase-hex-digit account id.
pub fn is_valid_user_id(id: &str) -> bool {
    store::is_valid_owner(id)
}

/// Generate a fresh 16-byte WebAuthn user handle and its 32-char lowercase hex account id.
pub fn generate_user_handle() -> Result<([u8; 16], String), AccountError> {
    let mut handle = [0u8; 16];
    getrandom::fill(&mut handle)?;
    let mut hex = String::with_capacity(32);
    for byte in handle {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok((handle, hex))
}

/// Open and initialize an `accounts.db` connection with WAL, foreign keys, and busy timeout.
pub fn open_db(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.execute_batch("pragma journal_mode = wal; pragma foreign_keys = on;")?;
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}

fn is_constraint_violation(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(e, _) if e.code == ErrorCode::ConstraintViolation
    )
}

/// Thread-safe SQLite store for player accounts, passkeys, and sessions.
pub struct Accounts {
    db: Mutex<Connection>,
}

impl Accounts {
    /// Open `accounts.db` at an explicit file path, initializing schema and purging expired sessions.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, AccountError> {
        let conn = open_db(path.as_ref())?;
        conn.execute("delete from sessions where expires < ?1", [now_unix_f64()])?;
        Ok(Self {
            db: Mutex::new(conn),
        })
    }

    /// Create `home` with mode `0700` (on Unix) and open `<home>/accounts.db`.
    pub fn open_in_home(home: impl AsRef<Path>) -> Result<Self, AccountError> {
        let home = home.as_ref();
        store::create_dir_0700(home)?;
        Self::open(home.join("accounts.db"))
    }

    fn lock_db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether an account with `name` already exists (case-insensitive).
    pub fn named(&self, name: &str) -> Result<bool, AccountError> {
        let conn = self.lock_db();
        let found: Option<i64> = conn
            .query_row(
                "select 1 from users where name = ?1 collate nocase limit 1",
                [name],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Remove an account along with its passkeys and sessions (`ON DELETE CASCADE`).
    /// Returns `false` when no account has `user_id`.
    pub fn delete(&self, user_id: &str) -> Result<bool, AccountError> {
        let conn = self.lock_db();
        let changed = conn.execute("delete from users where id = ?1", [user_id])?;
        Ok(changed == 1)
    }

    /// Total number of registered accounts.
    pub fn count(&self) -> Result<usize, AccountError> {
        let conn = self.lock_db();
        let n: i64 = conn.query_row("select count(*) from users", [], |row| row.get(0))?;
        Ok(usize::try_from(n).unwrap_or(0))
    }

    /// Create a new account together with its first passkey in one atomic transaction.
    pub fn create(
        &self,
        user_id: &str,
        name: &str,
        cred_id: &[u8],
        public_key: &[u8; 64],
        sign_count: u32,
    ) -> Result<(), AccountError> {
        self.create_at(
            user_id,
            name,
            cred_id,
            public_key,
            sign_count,
            now_unix_f64(),
        )
    }

    /// Deterministic timestamp variant of [`Self::create`].
    pub fn create_at(
        &self,
        user_id: &str,
        name: &str,
        cred_id: &[u8],
        public_key: &[u8; 64],
        sign_count: u32,
        now_secs: f64,
    ) -> Result<(), AccountError> {
        let mut conn = self.lock_db();
        let tx = conn.transaction()?;
        let map_err = |err: rusqlite::Error| {
            if is_constraint_violation(&err) {
                AccountError::Duplicate
            } else {
                AccountError::Db(err)
            }
        };
        tx.execute(
            "insert into users (id, name, created) values (?1, ?2, ?3)",
            params![user_id, name, now_secs],
        )
        .map_err(map_err)?;
        tx.execute(
            "insert into passkeys (id, user_id, public_key, sign_count, created, used) values (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                cred_id,
                user_id,
                public_key.as_slice(),
                i64::from(sign_count),
                now_secs,
                now_secs
            ],
        )
        .map_err(map_err)?;
        tx.commit().map_err(map_err)?;
        Ok(())
    }

    /// Look up a passkey by credential id.
    pub fn passkey(&self, cred_id: &[u8]) -> Result<Option<PasskeyRecord>, AccountError> {
        let conn = self.lock_db();
        let row: Option<(String, Vec<u8>)> = conn
            .query_row(
                "select user_id, public_key from passkeys where id = ?1",
                [cred_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((user_id, raw)) => {
                let public_key: [u8; 64] = raw.try_into().map_err(|_| AccountError::CorruptKey)?;
                Ok(Some(PasskeyRecord {
                    user_id,
                    public_key,
                }))
            }
        }
    }

    /// Record a sign-in atomically. Returns `false` when `sign_count` did not advance
    /// (a cloned passkey). A `sign_count` of `0` is allowed only when the stored counter
    /// is also `0` (for authenticators that do not maintain a counter).
    pub fn used(&self, cred_id: &[u8], sign_count: u32) -> Result<bool, AccountError> {
        self.used_at(cred_id, sign_count, now_unix_f64())
    }

    /// Deterministic timestamp variant of [`Self::used`].
    pub fn used_at(
        &self,
        cred_id: &[u8],
        sign_count: u32,
        now_secs: f64,
    ) -> Result<bool, AccountError> {
        let conn = self.lock_db();
        let count = i64::from(sign_count);
        let changed = conn.execute(
            "update passkeys set sign_count = ?1, used = ?2 where id = ?3 and ((sign_count = 0 and ?4 = 0) or sign_count < ?5)",
            params![count, now_secs, cred_id, count, count],
        )?;
        Ok(changed == 1)
    }

    /// Create a new 30-day session for `user_id` and return the unpadded base64url cookie token.
    pub fn start_session(&self, user_id: &str) -> Result<String, AccountError> {
        self.start_session_at(user_id, now_unix_f64())
    }

    /// Deterministic timestamp variant of [`Self::start_session`].
    pub fn start_session_at(&self, user_id: &str, now_secs: f64) -> Result<String, AccountError> {
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw)?;
        let token = b64u(&raw);
        let digest = hash_token(&token);
        let expires = now_secs + (SESSION_DAYS * 86_400) as f64;
        let conn = self.lock_db();
        conn.execute(
            "insert into sessions (token_hash, user_id, expires) values (?1, ?2, ?3)",
            params![digest.as_slice(), user_id, expires],
        )?;
        Ok(token)
    }

    /// Delete the session corresponding to `token` (no-op if absent).
    pub fn end_session(&self, token: &str) -> Result<(), AccountError> {
        let digest = hash_token(token);
        let conn = self.lock_db();
        conn.execute(
            "delete from sessions where token_hash = ?1",
            [digest.as_slice()],
        )?;
        Ok(())
    }

    /// Resolve the signed-in account for a session cookie token, or `None` if missing/expired.
    pub fn user(&self, token: &str) -> Result<Option<SessionUser>, AccountError> {
        self.user_at(token, now_unix_f64())
    }

    /// Deterministic timestamp variant of [`Self::user`].
    pub fn user_at(&self, token: &str, now_secs: f64) -> Result<Option<SessionUser>, AccountError> {
        if token.is_empty() {
            return Ok(None);
        }
        let digest = hash_token(token);
        let conn = self.lock_db();
        let row = conn
            .query_row(
                "select u.id, u.name, u.host from sessions s \
                 join users u on u.id = s.user_id \
                 where s.token_hash = ?1 and s.expires > ?2",
                params![digest.as_slice(), now_secs],
                |row| {
                    let host: i64 = row.get(2)?;
                    Ok(SessionUser {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        host: host != 0,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// List all accounts ordered newest-first, including their most recent passkey use timestamp.
    pub fn users(&self) -> Result<Vec<UserSummary>, AccountError> {
        let conn = self.lock_db();
        let mut stmt = conn.prepare(
            "select u.id, u.name, u.host, u.created, max(p.used) from users u \
             left join passkeys p on p.user_id = u.id \
             group by u.id order by u.created desc",
        )?;
        let rows = stmt.query_map([], |row| {
            let host: i64 = row.get(2)?;
            Ok(UserSummary {
                id: row.get(0)?,
                name: row.get(1)?,
                host: host != 0,
                created: row.get(3)?,
                seen: row.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Grant or revoke an account's ability to host games. Returns `false` when no such account exists.
    pub fn set_host(&self, user_id: &str, on: bool) -> Result<bool, AccountError> {
        let conn = self.lock_db();
        let changed = conn.execute(
            "update users set host = ?1 where id = ?2",
            params![i64::from(on), user_id],
        )?;
        Ok(changed == 1)
    }

    /// Read saved JSON preferences for an account (or `None` if never saved).
    pub fn get_prefs(&self, user_id: &str) -> Result<Option<serde_json::Value>, AccountError> {
        let conn = self.lock_db();
        let raw: Option<String> = conn
            .query_row(
                "select prefs from user_prefs where user_id = ?1",
                [user_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(raw
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .filter(serde_json::Value::is_object))
    }

    /// Atomically upsert JSON object preferences for an account (bounded to `MAX_PREFS_BYTES`).
    /// Returns `Ok(false)` when `prefs` is not a JSON object, exceeds the byte cap, or the user does not exist.
    pub fn set_prefs(
        &self,
        user_id: &str,
        prefs: &serde_json::Value,
    ) -> Result<bool, AccountError> {
        if !prefs.is_object() {
            return Ok(false);
        }
        let Ok(encoded) = serde_json::to_string(prefs) else {
            return Ok(false);
        };
        if encoded.len() > MAX_PREFS_BYTES {
            return Ok(false);
        }
        let conn = self.lock_db();
        match conn.execute(
            "insert into user_prefs (user_id, prefs, updated) values (?1, ?2, ?3) \
             on conflict(user_id) do update set prefs = excluded.prefs, updated = excluded.updated",
            params![user_id, encoded, now_unix_f64()],
        ) {
            Ok(_) => Ok(true),
            Err(err) if is_constraint_violation(&err) => Ok(false),
            Err(err) => Err(err.into()),
        }
    }

    /// Explicitly close the underlying SQLite connection.
    pub fn close(self) -> Result<(), AccountError> {
        let conn = self
            .db
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.close().map_err(|(_, err)| AccountError::Db(err))
    }
}
