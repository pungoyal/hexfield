//! Online backup of `$HEXFIELD_HOME` (`games/` + SQLite online backup of `accounts.db`) to `.tar.gz`.
//!
//! Runs before every deploy while the live server may still be writing:
//! - Writes atomically via `<final>.partial` (mode `0600`) + rename, unlinking on any error.
//! - Walks `source` in sorted order, skipping `accounts.db*`, `*.tmp`, and `NotFound` races.
//! - Captures a consistent snapshot of `accounts.db` via SQLite's online backup API.
//! - Prunes archives older than `days` (30) while always keeping at least the newest `keep` (7).

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use flate2::{Compression, write::GzEncoder};
use rusqlite::{Connection, backup::Backup};

pub const ACCOUNTS_DB: &str = "accounts.db";
pub const DEFAULT_KEEP_DAYS: u64 = 30;
pub const DEFAULT_KEEP_MIN: usize = 7;
pub const GZIP_LEVEL: u32 = 6;
pub const NAME_FORMAT: &str = "hexfield-%Y%m%dT%H%M%SZ.tar.gz";

const BACKUP_PAGES_PER_STEP: i32 = 100;
const BACKUP_STEP_PAUSE: Duration = Duration::from_millis(5);
const DB_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Errors returned by backup operations.
#[derive(Debug)]
pub enum BackupError {
    Io(io::Error),
    Db(rusqlite::Error),
    Rng(getrandom::Error),
}

impl fmt::Display for BackupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "backup I/O error: {err}"),
            Self::Db(err) => write!(f, "backup SQLite error: {err}"),
            Self::Rng(err) => write!(f, "random source failed: {err}"),
        }
    }
}

impl std::error::Error for BackupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Db(err) => Some(err),
            Self::Rng(_) => None,
        }
    }
}

impl From<io::Error> for BackupError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<rusqlite::Error> for BackupError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Db(err)
    }
}

impl From<getrandom::Error> for BackupError {
    fn from(err: getrandom::Error) -> Self {
        Self::Rng(err)
    }
}

/// Create a gzip-compressed (level 6) tar archive writer around `writer`.
pub fn new_tar_gz<W: Write>(writer: W) -> tar::Builder<GzEncoder<W>> {
    tar::Builder::new(GzEncoder::new(writer, Compression::new(GZIP_LEVEL)))
}

/// Guard that removes a temporary file when dropped.
struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Guard that removes the `.partial` output archive unless explicitly disarmed after rename.
struct PartialGuard {
    path: PathBuf,
    armed: bool,
}

impl PartialGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PartialGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn open_private_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn temp_db_path() -> Result<PathBuf, BackupError> {
    let mut rand = [0u8; 8];
    getrandom::fill(&mut rand)?;
    let suffix = u64::from_le_bytes(rand);
    Ok(std::env::temp_dir().join(format!(
        "hexfield-backup-{}-{suffix:016x}.db",
        std::process::id()
    )))
}

fn create_private_temp_db() -> Result<PathBuf, BackupError> {
    let path = temp_db_path()?;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    drop(opts.open(&path)?);
    Ok(path)
}

fn should_skip_file(file_name: &str) -> bool {
    file_name.starts_with(ACCOUNTS_DB) || file_name.ends_with(".tmp")
}

fn archive_dir_recursive<W: Write>(
    root: &Path,
    dir: &Path,
    is_root: bool,
    tar: &mut tar::Builder<W>,
) -> Result<(), BackupError> {
    let read_dir = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) if !is_root && err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };

    let mut subdirs = Vec::new();
    let mut files = Vec::new();

    for entry_res in read_dir {
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
        };
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let ftype = match entry.file_type() {
            Ok(t) => t,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
        };
        if ftype.is_dir() {
            subdirs.push((file_name, path));
        } else {
            files.push((file_name, path));
        }
    }

    subdirs.sort_by(|a, b| a.0.cmp(&b.0));
    files.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, path) in files {
        if should_skip_file(&name) {
            continue;
        }
        let mut fh = match File::open(&path) {
            Ok(f) => f,
            // The running server deleted this file between directory listing and open.
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
        };
        let rel = path
            .strip_prefix(root)
            .expect("walked path must be inside source root");
        // Reading metadata and bytes from one open handle keeps a save complete even if
        // the server atomically replaces the file mid-backup.
        tar.append_file(rel, &mut fh)?;
    }

    for (_, subdir) in subdirs {
        archive_dir_recursive(root, &subdir, false, tar)?;
    }

    Ok(())
}

fn snapshot_accounts_db(src_path: &Path, dst_path: &Path) -> Result<(), BackupError> {
    let src = Connection::open(src_path)?;
    src.busy_timeout(DB_BUSY_TIMEOUT)?;
    let mut dst = Connection::open(dst_path)?;
    let backup = Backup::new(&src, &mut dst)?;
    backup.run_to_completion(BACKUP_PAGES_PER_STEP, BACKUP_STEP_PAUSE, None)?;
    Ok(())
}

/// Write `DEST/hexfield-<UTC>.tar.gz` using default retention (`days = 30`, `keep = 7`).
pub fn backup_default(source: &Path, dest: &Path) -> Result<PathBuf, BackupError> {
    backup(source, dest, DEFAULT_KEEP_DAYS, DEFAULT_KEEP_MIN)
}

/// Write `DEST/hexfield-<UTC>.tar.gz` and prune old backups. Returns the final archive path.
pub fn backup(source: &Path, dest: &Path, days: u64, keep: usize) -> Result<PathBuf, BackupError> {
    backup_at(source, dest, Utc::now(), days, keep)
}

/// Deterministic clock variant of [`backup`] (matches `hexfield.backup.backup`).
pub fn backup_at(
    source: &Path,
    dest: &Path,
    now: DateTime<Utc>,
    days: u64,
    keep: usize,
) -> Result<PathBuf, BackupError> {
    let final_name = now.format(NAME_FORMAT).to_string();
    let final_path = dest.join(&final_name);
    let partial_path = PathBuf::from(format!("{}.partial", final_path.display()));

    let out = open_private_file(&partial_path)?;
    let mut partial_guard = PartialGuard::new(partial_path.clone());

    {
        let mut tar = new_tar_gz(out);
        archive_dir_recursive(source, source, true, &mut tar)?;

        let db_path = source.join(ACCOUNTS_DB);
        if db_path.try_exists()? {
            let tmp_db = create_private_temp_db()?;
            let _tmp_guard = TempFileGuard(tmp_db.clone());
            snapshot_accounts_db(&db_path, &tmp_db)?;
            let mut db_file = File::open(&tmp_db)?;
            tar.append_file(ACCOUNTS_DB, &mut db_file)?;
        }

        let gz = tar.into_inner()?;
        let mut out = gz.finish()?;
        out.flush()?;
    }

    fs::rename(&partial_path, &final_path)?;
    partial_guard.disarm();

    let _ = prune_backups(dest, now, days, keep)?;
    Ok(final_path)
}

/// Prune `hexfield-*.tar.gz` files in `dest` older than `days`, always keeping at least the newest `keep`.
pub fn prune_backups(
    dest: &Path,
    now: DateTime<Utc>,
    days: u64,
    keep: usize,
) -> Result<Vec<PathBuf>, BackupError> {
    let cutoff_dt = now - chrono::Duration::seconds((days * 86_400) as i64);
    let cutoff = cutoff_dt.format(NAME_FORMAT).to_string();

    let mut names = Vec::new();
    for entry in fs::read_dir(dest)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("hexfield-") && name.ends_with(".tar.gz") {
            names.push(name);
        }
    }
    names.sort();

    let prune_end = names.len().saturating_sub(keep);
    let mut removed = Vec::new();
    for old in &names[..prune_end] {
        if old.as_str() < cutoff.as_str() {
            let path = dest.join(old);
            fs::remove_file(&path)?;
            removed.push(path);
        }
    }
    Ok(removed)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn temp_db_snapshot_is_created_0600() {
        let src_path = create_private_temp_db().unwrap();
        let _src_guard = TempFileGuard(src_path.clone());
        let conn = Connection::open(&src_path).unwrap();
        conn.execute("create table t (x integer)", []).unwrap();
        drop(conn);

        let dst_path = create_private_temp_db().unwrap();
        let _dst_guard = TempFileGuard(dst_path.clone());
        assert_eq!(
            fs::metadata(&dst_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        snapshot_accounts_db(&src_path, &dst_path).unwrap();
        assert_eq!(
            fs::metadata(&dst_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
