//! Python-compatible MT19937 RNG (`random.Random`) and arbitrary-precision integer seeds.
//!
//! Hexfield's saved games and legacy seeds rely on exact bit-for-bit parity with CPython's
//! `random.Random` (MT19937 `init_by_array`, `getrandbits`, `_randbelow_with_getrandbits`,
//! `shuffle`, `sample`, `randrange`, `randint`, `random`, `uniform`).
//!
//! Seeds in JSON records can exceed 64 bits (modern seeds are `WIDE_SEED + randbits(128)`,
//! up to 129 bits, and user-provided `--seed` may be negative or arbitrarily large).

/// Threshold at or above which `Luck`-enabled games use 128-bit board draws and uniform
/// large-board dealing (matches `WIDE_SEED = 1 << 32` in Python).
pub const WIDE_SEED: u64 = 1 << 32;

/// Arbitrary-precision signed integer seed (compatible with Python `int` and JSON numbers).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Seed {
    pub negative: bool,
    /// Little-endian 32-bit magnitude limbs (empty or `[0]` represents 0).
    pub limbs: Vec<u32>,
}

/// Fill a byte buffer from the OS cryptographic random source.
pub fn fill_secure_random(buf: &mut [u8]) -> Result<(), getrandom::Error> {
    getrandom::fill(buf)
}

/// CPython-compatible MT19937 generator.
#[derive(Debug, Clone)]
pub struct PyRandom {
    pub mt: [u32; 624],
    pub index: usize,
}
