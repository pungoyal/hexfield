//! Integration tests for `hexfield::backup`, porting all test cases from `tests/test_backup.py`.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use chrono::{TimeZone, Utc};
use flate2::read::GzDecoder;
use rusqlite::Connection;
use tar::Archive;

use hexfield::backup::{BackupError, backup_at, backup_default};
use hexfield::web::accounts::Accounts;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let mut r = [0u8; 8];
        getrandom::fill(&mut r).unwrap();
        let path = std::env::temp_dir().join(format!(
            "hexfield-backup-test-{prefix}-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(r)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn setup_fixture(root: &Path) -> (PathBuf, PathBuf) {
    let home = root.join("home");
    let dest = root.join("backups");
    let user_dir = home.join("games").join("users").join("a".repeat(32));
    fs::create_dir_all(&user_dir).unwrap();
    fs::create_dir_all(&dest).unwrap();

    for rel in [
        "games/1.json".to_owned(),
        format!("games/users/{}/2.json", "a".repeat(32)),
        "games/half.tmp".to_owned(),
    ] {
        fs::write(home.join(rel), "{}").unwrap();
    }
    (home, dest)
}

fn tar_entry_names(archive_path: &Path) -> Vec<String> {
    let file = File::open(archive_path).unwrap();
    let gz = GzDecoder::new(file);
    let mut tar = Archive::new(gz);
    tar.entries()
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            entry.path().unwrap().to_string_lossy().into_owned()
        })
        .collect()
}

fn extract_entry(archive_path: &Path, target: &str) -> Vec<u8> {
    let file = File::open(archive_path).unwrap();
    let gz = GzDecoder::new(file);
    let mut tar = Archive::new(gz);
    for entry in tar.entries().unwrap() {
        let mut entry = entry.unwrap();
        if entry.path().unwrap().to_string_lossy() == target {
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf).unwrap();
            return buf;
        }
    }
    panic!("entry {target} not found in archive");
}

#[test]
fn test_takes_games_and_a_live_accounts_db() {
    let tmp = TempDir::new("live-db");
    let (home, dest) = setup_fixture(tmp.path());

    // Open in WAL mode and keep open during backup, exactly as on the live server.
    let acc = Accounts::open(home.join("accounts.db")).unwrap();
    acc.create(&"b".repeat(32), "Ada", b"cred", &[0x22; 64], 0)
        .unwrap();

    let archive = backup_default(&home, &dest).unwrap();
    let file_name = archive.file_name().unwrap().to_string_lossy();
    assert!(file_name.starts_with("hexfield-"));
    assert!(file_name.ends_with("Z.tar.gz"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&archive).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        // The temporary SQLite snapshot is created 0o600 before SQLite opens it, which is
        // preserved in the tar entry header as well.
        let file = File::open(&archive).unwrap();
        let mut tar = Archive::new(GzDecoder::new(file));
        let mut db_mode = None;
        for entry in tar.entries().unwrap() {
            let entry = entry.unwrap();
            if entry.path().unwrap().to_string_lossy() == "accounts.db" {
                db_mode = Some(entry.header().mode().unwrap() & 0o777);
                break;
            }
        }
        assert_eq!(db_mode, Some(0o600));
    }

    let raw_names = tar_entry_names(&archive);
    // No leading `./`, no `accounts.db-wal` / `accounts.db-shm`, no `.tmp`.
    assert!(raw_names.iter().all(|n| !n.starts_with("./")));
    let mut sorted = raw_names.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        vec![
            "accounts.db".to_owned(),
            "games/1.json".to_owned(),
            format!("games/users/{}/2.json", "a".repeat(32)),
        ]
    );

    // Verify extracted SQLite snapshot contains committed WAL data.
    let extracted = tmp.path().join("extracted-accounts.db");
    fs::write(&extracted, extract_entry(&archive, "accounts.db")).unwrap();
    let db = Connection::open(&extracted).unwrap();
    let names: Vec<String> = db
        .prepare("select name from users")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(names, vec!["Ada".to_owned()]);

    acc.close().unwrap();
}

#[test]
fn test_keeps_30_days_and_never_fewer_than_7() {
    let tmp = TempDir::new("retention");
    let (home, dest) = setup_fixture(tmp.path());

    let day: i64 = 86_400;
    let start: i64 = 1_767_225_600; // 2026-01-01T00:00:00Z
    for n in [0, 1, 2, 40, 41, 50, 51, 52, 53, 54, 55] {
        let ts = Utc.timestamp_opt(start + n * day, 0).unwrap();
        backup_at(&home, &dest, ts, 30, 7).unwrap();
    }

    let mut kept: Vec<String> = fs::read_dir(&dest)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    kept.sort();

    // At day 55, days 25 onwards are within 30 days: 40, 41, and 50..=55 (8 backups).
    assert_eq!(kept.len(), 8);
    assert_eq!(kept[0], "hexfield-20260210T000000Z.tar.gz");

    // At day 200, everything older than day 170 is outside 30 days, but at least 7 remain.
    let day_200 = Utc.timestamp_opt(start + 200 * day, 0).unwrap();
    backup_at(&home, &dest, day_200, 30, 7).unwrap();
    let remaining = fs::read_dir(&dest).unwrap().count();
    assert_eq!(remaining, 7);
}

#[test]
fn test_a_file_deleted_mid_backup_is_skipped() {
    let tmp = TempDir::new("race-notfound");
    let (home, dest) = setup_fixture(tmp.path());

    // A broken symlink simulates a directory entry whose file vanished before open() (NotFound).
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            tmp.path().join("does-not-exist.json"),
            home.join("games").join("gone.json"),
        )
        .unwrap();
    }

    let archive = backup_default(&home, &dest).unwrap();
    let names = tar_entry_names(&archive);
    assert!(!names.contains(&"games/gone.json".to_owned()));
    assert!(names.contains(&"games/1.json".to_owned()));
}

#[test]
fn test_a_failed_backup_leaves_nothing() {
    let tmp = TempDir::new("failure");
    let (home, dest) = setup_fixture(tmp.path());

    // Corrupt accounts.db causes SQLite online backup to fail.
    fs::write(home.join("accounts.db"), b"not a valid sqlite database").unwrap();

    let err = backup_default(&home, &dest).unwrap_err();
    assert!(matches!(err, BackupError::Db(_)));
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
}

#[test]
fn test_backup_without_accounts_db_and_sorted_order() {
    let tmp = TempDir::new("no-db");
    let (home, dest) = setup_fixture(tmp.path());
    fs::write(home.join("games/0.json"), "{}").unwrap();
    fs::write(home.join("games/9.json"), "{}").unwrap();
    // Unrelated file in dest should never be pruned.
    fs::write(dest.join("README.txt"), "keep me").unwrap();

    let archive = backup_default(&home, &dest).unwrap();
    let names = tar_entry_names(&archive);
    assert_eq!(
        names,
        vec![
            "games/0.json".to_owned(),
            "games/1.json".to_owned(),
            "games/9.json".to_owned(),
            format!("games/users/{}/2.json", "a".repeat(32)),
        ]
    );
    assert!(dest.join("README.txt").exists());
}
