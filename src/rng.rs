//! Python-compatible MT19937 RNG (`random.Random`) and arbitrary-precision integer seeds.
//!
//! Hexfield's saved games and legacy seeds rely on exact bit-for-bit parity with CPython's
//! `random.Random` (MT19937 `init_by_array`, `getrandbits`, `_randbelow_with_getrandbits`,
//! `shuffle`, `sample`, `randrange`, `randint`, `random`, `uniform`).
//!
//! Seeds in JSON records can exceed 64 bits (modern seeds are `WIDE_SEED + randbits(128)`,
//! up to 129 bits, and user-provided `--seed` may be negative or arbitrarily large).

use std::collections::HashSet;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::value::RawValue;

/// Threshold at or above which `Luck`-enabled games use 128-bit board draws and uniform
/// large-board dealing (matches `WIDE_SEED = 1 << 32` in Python).
pub const WIDE_SEED: u64 = 1 << 32;

const N: usize = 624;
const M: usize = 397;
const MATRIX_A: u32 = 0x9908_b0df;
const UPPER_MASK: u32 = 0x8000_0000;
const LOWER_MASK: u32 = 0x7fff_ffff;

/// Arbitrary-precision signed integer seed (compatible with Python `int` and JSON integers).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Seed {
    pub negative: bool,
    /// Little-endian 32-bit magnitude limbs (empty represents 0; no trailing zero limbs).
    pub limbs: Vec<u32>,
}

impl Default for Seed {
    fn default() -> Self {
        Self::zero()
    }
}

impl Seed {
    pub fn zero() -> Self {
        Self {
            negative: false,
            limbs: Vec::new(),
        }
    }

    pub fn from_le_limbs(negative: bool, mut limbs: Vec<u32>) -> Self {
        while limbs.last() == Some(&0) {
            limbs.pop();
        }
        Self {
            negative: negative && !limbs.is_empty(),
            limbs,
        }
    }

    pub fn from_u64(v: u64) -> Self {
        let lo = v as u32;
        let hi = (v >> 32) as u32;
        Self::from_le_limbs(false, vec![lo, hi])
    }

    pub fn from_i64(v: i64) -> Self {
        let neg = v < 0;
        let mag = v.unsigned_abs();
        let lo = mag as u32;
        let hi = (mag >> 32) as u32;
        Self::from_le_limbs(neg, vec![lo, hi])
    }

    pub fn from_u128(v: u128) -> Self {
        Self::from_le_limbs(
            false,
            vec![
                v as u32,
                (v >> 32) as u32,
                (v >> 64) as u32,
                (v >> 96) as u32,
            ],
        )
    }

    pub fn from_i128(v: i128) -> Self {
        let neg = v < 0;
        let mag = v.unsigned_abs();
        Self::from_le_limbs(
            neg,
            vec![
                mag as u32,
                (mag >> 32) as u32,
                (mag >> 64) as u32,
                (mag >> 96) as u32,
            ],
        )
    }

    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    /// True when `abs(self) >= threshold`.
    pub fn abs_ge_u64(&self, threshold: u64) -> bool {
        if self.limbs.len() > 2 {
            return true;
        }
        let lo = self.limbs.first().copied().unwrap_or(0) as u64;
        let hi = self.limbs.get(1).copied().unwrap_or(0) as u64;
        ((hi << 32) | lo) >= threshold
    }

    /// Exact arbitrary-precision `self * mul + add` (handles 0, negative, and 129-bit+ seeds).
    pub fn mul_add(&self, mul: u64, add: i64) -> Self {
        // 1. Multiply magnitude by `mul`.
        let mut prod = Vec::new();
        if mul != 0 && !self.limbs.is_empty() {
            let mul128 = mul as u128;
            let mut carry: u128 = 0;
            prod.reserve(self.limbs.len() + 2);
            for &limb in &self.limbs {
                let acc = (limb as u128) * mul128 + carry;
                prod.push(acc as u32);
                carry = acc >> 32;
            }
            while carry > 0 {
                prod.push(carry as u32);
                carry >>= 32;
            }
        }
        let prod_neg = self.negative && !prod.is_empty();

        // 2. Convert `add` to signed magnitude limbs.
        let add_mag = add.unsigned_abs();
        let mut add_limbs = Vec::new();
        if add_mag != 0 {
            add_limbs.push(add_mag as u32);
            let hi = (add_mag >> 32) as u32;
            if hi != 0 {
                add_limbs.push(hi);
            }
        }
        let add_neg = add < 0;

        // 3. Combine signed magnitudes.
        if prod.is_empty() {
            return Self::from_le_limbs(add_neg, add_limbs);
        }
        if add_limbs.is_empty() {
            return Self::from_le_limbs(prod_neg, prod);
        }
        if prod_neg == add_neg {
            return Self::from_le_limbs(prod_neg, Self::add_limbs(&prod, &add_limbs));
        }
        match Self::cmp_limbs(&prod, &add_limbs) {
            std::cmp::Ordering::Equal => Self::zero(),
            std::cmp::Ordering::Greater => {
                Self::from_le_limbs(prod_neg, Self::sub_limbs(&prod, &add_limbs))
            }
            std::cmp::Ordering::Less => {
                Self::from_le_limbs(add_neg, Self::sub_limbs(&add_limbs, &prod))
            }
        }
    }

    fn cmp_limbs(a: &[u32], b: &[u32]) -> std::cmp::Ordering {
        a.len().cmp(&b.len()).then_with(|| {
            for (&x, &y) in a.iter().rev().zip(b.iter().rev()) {
                match x.cmp(&y) {
                    std::cmp::Ordering::Equal => continue,
                    ord => return ord,
                }
            }
            std::cmp::Ordering::Equal
        })
    }

    fn add_limbs(a: &[u32], b: &[u32]) -> Vec<u32> {
        let len = a.len().max(b.len());
        let mut out = Vec::with_capacity(len + 1);
        let mut carry: u64 = 0;
        for i in 0..len {
            let av = a.get(i).copied().unwrap_or(0) as u64;
            let bv = b.get(i).copied().unwrap_or(0) as u64;
            let sum = av + bv + carry;
            out.push(sum as u32);
            carry = sum >> 32;
        }
        if carry > 0 {
            out.push(carry as u32);
        }
        out
    }

    /// Subtract `b` from `a` assuming `a >= b`.
    fn sub_limbs(a: &[u32], b: &[u32]) -> Vec<u32> {
        let mut out = Vec::with_capacity(a.len());
        let mut borrow: i64 = 0;
        for (i, &al) in a.iter().enumerate() {
            let av = al as i64;
            let bv = b.get(i).copied().unwrap_or(0) as i64;
            let mut diff = av - bv - borrow;
            if diff < 0 {
                diff += 1i64 << 32;
                borrow = 1;
            } else {
                borrow = 0;
            }
            out.push(diff as u32);
        }
        out
    }

    /// Key slice passed to CPython's MT19937 `init_by_array` (uses `[0]` for seed 0).
    pub fn mt_key(&self) -> &[u32] {
        static ZERO_KEY: [u32; 1] = [0];
        if self.limbs.is_empty() {
            &ZERO_KEY
        } else {
            &self.limbs
        }
    }

    /// Maximum decimal digit count accepted by [`Seed::from_decimal_str`], matching
    /// CPython 3.11+'s default `sys.set_int_max_str_digits`.
    pub const MAX_SEED_DIGITS: usize = 4300;

    /// Parse an exact base-10 signed integer string (optional leading `-` or `+`, ASCII digits).
    pub fn from_decimal_str(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if s.is_empty() {
            return Err("empty seed".to_string());
        }
        let (neg, digits) = if let Some(rest) = s.strip_prefix('-') {
            (true, rest)
        } else if let Some(rest) = s.strip_prefix('+') {
            (false, rest)
        } else {
            (false, s)
        };
        if digits.len() > Self::MAX_SEED_DIGITS {
            return Err(format!(
                "integer seed exceeds {} digits",
                Self::MAX_SEED_DIGITS
            ));
        }
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("invalid integer seed: {s}"));
        }
        let mut limbs: Vec<u32> = Vec::new();
        // Process in chunks of 9 decimal digits (10^9 < 2^32).
        let bytes = digits.as_bytes();
        let mut idx = 0;
        while idx < bytes.len() {
            let end = (idx + 9).min(bytes.len());
            let chunk_len = end - idx;
            let mut chunk_val: u32 = 0;
            let mut mult: u64 = 1;
            for &b in &bytes[idx..end] {
                chunk_val = chunk_val * 10 + (b - b'0') as u32;
                mult *= 10;
            }
            let _ = chunk_len;
            let mut carry: u64 = chunk_val as u64;
            for limb in &mut limbs {
                let prod = (*limb as u64) * mult + carry;
                *limb = prod as u32;
                carry = prod >> 32;
            }
            if carry > 0 {
                limbs.push(carry as u32);
            }
            idx = end;
        }
        Ok(Self::from_le_limbs(neg, limbs))
    }

    /// Exact decimal representation (suitable for display and raw JSON integer serialization).
    pub fn to_decimal_string(&self) -> String {
        if self.limbs.is_empty() {
            return "0".to_string();
        }
        let mut rem = self.limbs.clone();
        let mut chunks: Vec<u32> = Vec::new();
        const BASE: u64 = 1_000_000_000;
        while !rem.is_empty() {
            let mut carry: u64 = 0;
            for limb in rem.iter_mut().rev() {
                let cur = (carry << 32) | (*limb as u64);
                *limb = (cur / BASE) as u32;
                carry = cur % BASE;
            }
            while rem.last() == Some(&0) {
                rem.pop();
            }
            chunks.push(carry as u32);
        }
        let mut out = String::new();
        if self.negative {
            out.push('-');
        }
        if let Some(&top) = chunks.last() {
            out.push_str(&top.to_string());
            for &c in chunks[..chunks.len() - 1].iter().rev() {
                use std::fmt::Write;
                let _ = write!(out, "{c:09}");
            }
        }
        out
    }

    /// Parse a raw JSON integer token (strict: no quotes, no decimals/exponents).
    pub fn from_raw_json(raw: &RawValue) -> Result<Self, String> {
        let tok = raw.get().trim();
        // JSON numbers never have a leading '+', only optional '-'.
        if tok.starts_with('+') {
            return Err(format!("invalid JSON integer seed: {tok}"));
        }
        Self::from_decimal_str(tok)
    }
}

impl fmt::Display for Seed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_decimal_string())
    }
}

impl FromStr for Seed {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_decimal_str(s)
    }
}

impl From<i32> for Seed {
    fn from(v: i32) -> Self {
        Self::from_i64(v as i64)
    }
}

impl From<i64> for Seed {
    fn from(v: i64) -> Self {
        Self::from_i64(v)
    }
}

impl From<u64> for Seed {
    fn from(v: u64) -> Self {
        Self::from_u64(v)
    }
}

impl From<usize> for Seed {
    fn from(v: usize) -> Self {
        Self::from_u64(v as u64)
    }
}

impl From<u128> for Seed {
    fn from(v: u128) -> Self {
        Self::from_u128(v)
    }
}

impl From<i128> for Seed {
    fn from(v: i128) -> Self {
        Self::from_i128(v)
    }
}

impl Serialize for Seed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let raw =
            RawValue::from_string(self.to_decimal_string()).map_err(serde::ser::Error::custom)?;
        raw.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Seed {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        Self::from_raw_json(&raw).map_err(de::Error::custom)
    }
}

/// Fill a byte buffer from the OS cryptographic random source.
#[cfg(not(target_arch = "wasm32"))]
pub fn fill_secure_random(buf: &mut [u8]) -> Result<(), getrandom::Error> {
    getrandom::fill(buf)
}

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "env")]
unsafe extern "C" {
    fn hexfield_random_bytes(ptr: *mut u8, len: usize);
}

/// Fill a byte buffer from the browser's `crypto.getRandomValues`.
#[cfg(target_arch = "wasm32")]
pub fn fill_secure_random(buf: &mut [u8]) -> Result<(), std::convert::Infallible> {
    if !buf.is_empty() {
        unsafe {
            hexfield_random_bytes(buf.as_mut_ptr(), buf.len());
        }
    }
    Ok(())
}

/// Draw a cryptographically secure random `u64` from the OS CSPRNG.
pub fn rand_u64() -> u64 {
    let mut buf = [0u8; 8];
    fill_secure_random(&mut buf).expect("OS CSPRNG failed");
    u64::from_le_bytes(buf)
}

/// Draw a cryptographically secure random `u128` from the OS CSPRNG.
pub fn rand_u128() -> u128 {
    let mut buf = [0u8; 16];
    fill_secure_random(&mut buf).expect("OS CSPRNG failed");
    u128::from_le_bytes(buf)
}

/// A fresh 128-bit seed for the board and table (`WIDE_SEED + randbits(128)`).
pub fn new_seed() -> Seed {
    let mut buf = [0u8; 16];
    fill_secure_random(&mut buf).expect("OS CSPRNG failed");
    let mut limbs = vec![
        u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
        u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
        u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
        u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
    ];
    // Add WIDE_SEED = 1 << 32 (i.e. +1 to limb 1) with carry propagation.
    let mut carry: u64 = 1;
    for limb in &mut limbs[1..] {
        let sum = (*limb as u64) + carry;
        *limb = sum as u32;
        carry = sum >> 32;
        if carry == 0 {
            break;
        }
    }
    if carry > 0 {
        limbs.push(carry as u32);
    }
    Seed::from_le_limbs(false, limbs)
}

/// CPython-compatible MT19937 generator (`random.Random`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PyRandom {
    pub mt: [u32; N],
    pub index: usize,
}

impl PyRandom {
    /// Seed from a `Seed` (bit-for-bit identical to CPython `random.Random(seed)`).
    pub fn from_seed(seed: &Seed) -> Self {
        let mut rng = Self {
            mt: [0u32; N],
            index: N,
        };
        rng.init_by_array(seed.mt_key());
        rng
    }

    pub fn from_u64(seed: u64) -> Self {
        Self::from_seed(&Seed::from_u64(seed))
    }

    pub fn from_i64(seed: i64) -> Self {
        Self::from_seed(&Seed::from_i64(seed))
    }

    /// Seed from OS randomness (analogous to Python `random.Random(None)`).
    pub fn from_os() -> Self {
        let mut buf = [0u8; 32];
        fill_secure_random(&mut buf).expect("OS CSPRNG failed");
        let limbs: Vec<u32> = buf
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| u32::from_le_bytes(c))
            .collect();
        let mut rng = Self {
            mt: [0u32; N],
            index: N,
        };
        rng.init_by_array(&limbs);
        rng
    }

    fn init_genrand(&mut self, s: u32) {
        self.mt[0] = s;
        for mti in 1..N {
            self.mt[mti] = 1_812_433_253u32
                .wrapping_mul(self.mt[mti - 1] ^ (self.mt[mti - 1] >> 30))
                .wrapping_add(mti as u32);
        }
        self.index = N;
    }

    fn init_by_array(&mut self, init_key: &[u32]) {
        self.init_genrand(19_650_218);
        let mut i: usize = 1;
        let mut j: usize = 0;
        let key_len = init_key.len();
        let mut k = N.max(key_len);
        while k > 0 {
            self.mt[i] = (self.mt[i]
                ^ ((self.mt[i - 1] ^ (self.mt[i - 1] >> 30)).wrapping_mul(1_664_525)))
            .wrapping_add(init_key[j])
            .wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= N {
                self.mt[0] = self.mt[N - 1];
                i = 1;
            }
            if j >= key_len {
                j = 0;
            }
            k -= 1;
        }
        for _ in 0..(N - 1) {
            self.mt[i] = (self.mt[i]
                ^ ((self.mt[i - 1] ^ (self.mt[i - 1] >> 30)).wrapping_mul(1_566_083_941)))
            .wrapping_sub(i as u32);
            i += 1;
            if i >= N {
                self.mt[0] = self.mt[N - 1];
                i = 1;
            }
        }
        self.mt[0] = 0x8000_0000;
        self.index = N;
    }

    /// Generate a 32-bit unsigned integer (CPython `genrand_uint32`).
    pub fn genrand_uint32(&mut self) -> u32 {
        const MAG01: [u32; 2] = [0x0, MATRIX_A];
        if self.index >= N {
            for kk in 0..(N - M) {
                let y = (self.mt[kk] & UPPER_MASK) | (self.mt[kk + 1] & LOWER_MASK);
                self.mt[kk] = self.mt[kk + M] ^ (y >> 1) ^ MAG01[(y & 0x1) as usize];
            }
            for kk in (N - M)..(N - 1) {
                let y = (self.mt[kk] & UPPER_MASK) | (self.mt[kk + 1] & LOWER_MASK);
                self.mt[kk] = self.mt[kk + M - N] ^ (y >> 1) ^ MAG01[(y & 0x1) as usize];
            }
            let y = (self.mt[N - 1] & UPPER_MASK) | (self.mt[0] & LOWER_MASK);
            self.mt[N - 1] = self.mt[M - 1] ^ (y >> 1) ^ MAG01[(y & 0x1) as usize];
            self.index = 0;
        }
        let mut y = self.mt[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^= y >> 18;
        y
    }

    /// CPython `getrandbits(k)` for `0 <= k <= 32`.
    pub fn getrandbits_u32(&mut self, k: u32) -> u32 {
        assert!(k <= 32, "k must be <= 32");
        if k == 0 {
            return 0;
        }
        self.genrand_uint32() >> (32 - k)
    }

    /// CPython `getrandbits(k)` for `0 <= k <= 64`.
    pub fn getrandbits_u64(&mut self, k: u32) -> u64 {
        assert!(k <= 64, "k must be <= 64");
        if k == 0 {
            return 0;
        }
        if k <= 32 {
            return self.getrandbits_u32(k) as u64;
        }
        let lo = self.genrand_uint32() as u64;
        let hi = (self.genrand_uint32() >> (64 - k)) as u64;
        lo | (hi << 32)
    }

    /// CPython `getrandbits(k)` for `0 <= k <= 128`.
    pub fn getrandbits_u128(&mut self, k: u32) -> u128 {
        assert!(k <= 128, "k must be <= 128");
        if k == 0 {
            return 0;
        }
        let words = k.div_ceil(32);
        let mut rem = k;
        let mut acc: u128 = 0;
        for i in 0..words {
            let mut r = self.genrand_uint32();
            if rem < 32 {
                r >>= 32 - rem;
            }
            acc |= (r as u128) << (32 * i);
            rem = rem.saturating_sub(32);
        }
        acc
    }

    /// CPython `getrandbits(k)` returning an arbitrary-precision `Seed`.
    pub fn getrandbits_seed(&mut self, k: u32) -> Seed {
        if k == 0 {
            return Seed::zero();
        }
        let words = k.div_ceil(32) as usize;
        let mut rem = k;
        let mut limbs = Vec::with_capacity(words);
        for _ in 0..words {
            let mut r = self.genrand_uint32();
            if rem < 32 {
                r >>= 32 - rem;
            }
            limbs.push(r);
            rem = rem.saturating_sub(32);
        }
        Seed::from_le_limbs(false, limbs)
    }

    /// CPython `_randbelow_with_getrandbits(n)`.
    pub fn randbelow(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let k = usize::BITS - n.leading_zeros();
        loop {
            let r = self.getrandbits_u64(k) as usize;
            if r < n {
                return r;
            }
        }
    }

    /// CPython `randrange(stop)` for `stop > 0`.
    pub fn randrange(&mut self, stop: usize) -> usize {
        assert!(stop > 0, "empty range for randrange()");
        self.randbelow(stop)
    }

    /// CPython `randrange(start, stop)` for `start < stop`.
    pub fn randrange_range(&mut self, start: i64, stop: i64) -> i64 {
        let width = stop.checked_sub(start).expect("randrange overflow");
        assert!(width > 0, "empty range for randrange()");
        start + self.randbelow(width as usize) as i64
    }

    /// CPython `randint(a, b)` (inclusive of both endpoints).
    pub fn randint(&mut self, a: i64, b: i64) -> i64 {
        self.randrange_range(a, b + 1)
    }

    /// CPython `random()` (53-bit IEEE 754 float in `[0.0, 1.0)`).
    pub fn random(&mut self) -> f64 {
        let a = (self.genrand_uint32() >> 5) as f64;
        let b = (self.genrand_uint32() >> 6) as f64;
        (a * 67_108_864.0 + b) * (1.0 / 9_007_199_254_740_992.0)
    }

    /// CPython `uniform(a, b)`.
    pub fn uniform(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.random()
    }

    /// CPython `shuffle(x)` (in-place Fisher-Yates from end to start).
    pub fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = self.randbelow(i + 1);
            slice.swap(i, j);
        }
    }

    /// CPython `sample(population, k)` (matches both pool-swap and selected-set paths).
    pub fn sample<T: Clone>(&mut self, population: &[T], k: usize) -> Vec<T> {
        let n = population.len();
        assert!(k <= n, "Sample larger than population");
        let mut result = Vec::with_capacity(k);
        let mut setsize: usize = 21;
        if k > 5 {
            // setsize += 4 ** ceil(log(k * 3, 4))
            let target = k * 3;
            let mut pow4: usize = 1;
            while pow4 < target {
                pow4 *= 4;
            }
            setsize += pow4;
        }
        if n <= setsize {
            let mut pool: Vec<T> = population.to_vec();
            for i in 0..k {
                let j = self.randbelow(n - i);
                result.push(pool[j].clone());
                pool[j] = pool[n - i - 1].clone();
            }
        } else {
            let mut selected = HashSet::with_capacity(k);
            for _ in 0..k {
                let mut j = self.randbelow(n);
                while !selected.insert(j) {
                    j = self.randbelow(n);
                }
                result.push(population[j].clone());
            }
        }
        result
    }

    /// CPython `choice(seq)`.
    pub fn choice<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        assert!(!slice.is_empty(), "Cannot choose from an empty sequence");
        let idx = self.randbelow(slice.len());
        &slice[idx]
    }
}
