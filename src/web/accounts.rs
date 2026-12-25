//! Player accounts, passkeys, and sessions stored in `$HEXFIELD_HOME/accounts.db`.

use std::path::Path;

use rusqlite::Connection;
use sha2::{Digest, Sha256};

pub const SESSION_DAYS: u64 = 30;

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
";

/// Hash a session token with SHA-256 (matching `accounts.py`).
pub fn hash_token(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Open and initialize an `accounts.db` connection with WAL and foreign keys enabled.
pub fn open_db(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch("pragma journal_mode = wal; pragma foreign_keys = on;")?;
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}
