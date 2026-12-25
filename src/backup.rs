//! Online backup of `$HEXFIELD_HOME` (`games/` + SQLite online backup of `accounts.db`) to `.tar.gz`.

use std::io::Write;

use flate2::{Compression, write::GzEncoder};

pub const ACCOUNTS_DB: &str = "accounts.db";
pub const DEFAULT_KEEP_DAYS: u64 = 30;
pub const DEFAULT_KEEP_MIN: usize = 7;

/// Create a gzip-compressed tar archive writer around `writer`.
pub fn new_tar_gz<W: Write>(writer: W) -> tar::Builder<GzEncoder<W>> {
    tar::Builder::new(GzEncoder::new(writer, Compression::default()))
}
