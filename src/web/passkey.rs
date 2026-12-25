//! WebAuthn ES256 (ECDSA P-256 + SHA-256) passkey registration and assertion verification.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use p256::ecdsa::VerifyingKey;

pub const ES256: i32 = -7;
pub const FLAG_UP: u8 = 0x01;
pub const FLAG_UV: u8 = 0x04;
pub const FLAG_AT: u8 = 0x40;

pub fn b64u(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(data)
}

pub fn unb64u(text: &str) -> Result<Vec<u8>, base64::DecodeError> {
    URL_SAFE_NO_PAD.decode(text.trim_end_matches('='))
}

/// Parse an uncompressed 64-byte `(x || y)` P-256 public key into a verifying key.
pub fn verifying_key_from_xy(xy: &[u8; 64]) -> Result<VerifyingKey, p256::ecdsa::Error> {
    let mut sec1 = [0u8; 65];
    sec1[0] = 0x04;
    sec1[1..].copy_from_slice(xy);
    VerifyingKey::from_sec1_bytes(&sec1)
}
