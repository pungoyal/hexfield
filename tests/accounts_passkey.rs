//! Integration tests for `hexfield::web::accounts` and `hexfield::web::passkey`,
//! porting all crypto, WebAuthn, sign-count, session, and account cases from
//! `tests/test_accounts.py` plus Python SQLite schema interoperability.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

use hexfield::web::accounts::{
    AccountError, Accounts, SESSION_DAYS, SessionUser, generate_user_handle, hash_token,
    is_valid_user_id, normalize_name, validate_name,
};
use hexfield::web::passkey::{
    ChallengeError, ChallengeStore, ES256, FLAG_AT, FLAG_UP, FLAG_UV, MAX_CHALLENGES_EACH,
    PasskeyError, SPKI_PREFIX, assertion, b64u, host_name, is_valid_origin, is_valid_rp_id,
    public_key, registration, rp_id_and_origin, unb64u, verify,
};

// Same OpenSSL P-256 test vector as `tests/test_accounts.py`:
// openssl ecparam -name prime256v1 -genkey | openssl dgst -sha256 -sign
const SPKI_HEX: &str = "3059301306072a8648ce3d020106082a8648ce3d0301070342000496cb6f9dd0fb7c11299cfcca97732b7bcc279cde243f322b7637c95ac93bf2ed83ca0b6d220efef2d57125824f8fcd2becfa24b1b4b41592aeefeb6feadeda7b";
const SIG_HEX: &str = "3045022100f0ecee0b5b9bcb748962f639bca77eee30921c8cf060bb42f12fd3c1cabdb37d022047b21a36a039626ab45e5d951ffce5ae1d58876823bc51170fd43399555e6938";
const MSG: &[u8] = b"hexfield passkey test vector";

fn decode_hex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2));
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let mut r = [0u8; 8];
        getrandom::fill(&mut r).unwrap();
        let path = std::env::temp_dir().join(format!(
            "hexfield-test-{prefix}-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(r)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Software authenticator mirroring `Authenticator` in `tests/test_accounts.py`.
struct TestAuthenticator {
    signing_key: SigningKey,
    spki: Vec<u8>,
    cred_id: Vec<u8>,
    rp_id: String,
    count: u32,
}

impl TestAuthenticator {
    fn new(rp_id: &str) -> Self {
        let mut secret = [0u8; 32];
        let signing_key = loop {
            getrandom::fill(&mut secret).unwrap();
            if let Ok(sk) = SigningKey::from_bytes(&secret.into()) {
                break sk;
            }
        };
        let point = signing_key.verifying_key().to_sec1_point(false);
        assert_eq!(point.as_bytes().len(), 65);
        let mut spki = Vec::with_capacity(91);
        spki.extend_from_slice(&SPKI_PREFIX);
        spki.extend_from_slice(point.as_bytes());
        let mut cred_id = vec![0u8; 16];
        getrandom::fill(&mut cred_id).unwrap();
        Self {
            signing_key,
            spki,
            cred_id,
            rp_id: rp_id.to_owned(),
            count: 0,
        }
    }

    fn encode_der_int(bytes: &[u8]) -> Vec<u8> {
        let stripped = match bytes.iter().position(|&b| b != 0) {
            Some(i) => &bytes[i..],
            None => &[0u8][..],
        };
        let needs_pad = stripped[0] & 0x80 != 0;
        let mut out = Vec::with_capacity(2 + stripped.len() + usize::from(needs_pad));
        out.push(0x02);
        out.push((stripped.len() + usize::from(needs_pad)) as u8);
        if needs_pad {
            out.push(0x00);
        }
        out.extend_from_slice(stripped);
        out
    }

    fn encode_der_sig(r: &[u8; 32], s: &[u8; 32]) -> Vec<u8> {
        let mut body = Self::encode_der_int(r);
        body.extend_from_slice(&Self::encode_der_int(s));
        let mut out = Vec::with_capacity(2 + body.len());
        out.push(0x30);
        out.push(body.len() as u8);
        out.extend_from_slice(&body);
        out
    }

    fn sign_der(&self, message: &[u8]) -> Vec<u8> {
        let sig: Signature = self.signing_key.sign(message);
        let bytes = sig.to_bytes();
        let r: [u8; 32] = bytes[..32].try_into().unwrap();
        let s: [u8; 32] = bytes[32..].try_into().unwrap();
        Self::encode_der_sig(&r, &s)
    }

    fn sign_der_flipped_s(&self, message: &[u8]) -> Vec<u8> {
        // Compute (r, N - s) so we exercise both high-S and low-S verification.
        let sig: Signature = self.signing_key.sign(message);
        let bytes = sig.to_bytes();
        let r: [u8; 32] = bytes[..32].try_into().unwrap();
        let s: [u8; 32] = bytes[32..].try_into().unwrap();
        let n: [u8; 32] = [
            0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2,
            0xfc, 0x63, 0x25, 0x51,
        ];
        let mut flipped = [0u8; 32];
        let mut borrow: u16 = 0;
        for i in (0..32).rev() {
            let diff = i32::from(n[i]) - i32::from(s[i]) - i32::from(borrow);
            if diff < 0 {
                flipped[i] = (diff + 256) as u8;
                borrow = 1;
            } else {
                flipped[i] = diff as u8;
                borrow = 0;
            }
        }
        Self::encode_der_sig(&r, &flipped)
    }

    fn auth_data(&mut self, attested: bool, flags_override: Option<u8>) -> Vec<u8> {
        self.count += 1;
        let flags =
            flags_override.unwrap_or(FLAG_UP | FLAG_UV | if attested { FLAG_AT } else { 0 });
        let mut out = Vec::new();
        out.extend_from_slice(&Sha256::digest(self.rp_id.as_bytes()));
        out.push(flags);
        out.extend_from_slice(&self.count.to_be_bytes());
        if attested {
            out.extend_from_slice(&[0u8; 16]); // AAGUID
            out.extend_from_slice(&(self.cred_id.len() as u16).to_be_bytes());
            out.extend_from_slice(&self.cred_id);
            out.extend_from_slice(b"(the COSE key, unread)");
        }
        out
    }

    fn create(&mut self, challenge: &str, origin: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let cd = serde_json::json!({
            "type": "webauthn.create",
            "challenge": challenge,
            "origin": origin,
        })
        .to_string()
        .into_bytes();
        let ad = self.auth_data(true, None);
        (cd, ad, self.spki.clone())
    }

    fn get(&mut self, challenge: &str, origin: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let cd = serde_json::json!({
            "type": "webauthn.get",
            "challenge": challenge,
            "origin": origin,
        })
        .to_string()
        .into_bytes();
        let ad = self.auth_data(false, None);
        let mut payload = ad.clone();
        payload.extend_from_slice(&Sha256::digest(&cd));
        let sig = self.sign_der(&payload);
        (cd, ad, sig)
    }
}

#[test]
fn test_matches_openssl_vector() {
    let spki = decode_hex(SPKI_HEX);
    let sig = decode_hex(SIG_HEX);
    let key = public_key(&spki).unwrap();
    assert!(verify(&key, MSG, &sig).unwrap());

    let mut wrong_msg = MSG.to_vec();
    wrong_msg.push(b'!');
    assert!(!verify(&key, &wrong_msg, &sig).unwrap());

    let other_key = public_key(&TestAuthenticator::new("localhost").spki).unwrap();
    assert!(!verify(&other_key, MSG, &sig).unwrap());

    let mut bent = sig.clone();
    *bent.last_mut().unwrap() ^= 1;
    assert!(!verify(&key, MSG, &bent).unwrap());
}

#[test]
fn test_round_trip_high_and_low_s_and_malformed_inputs() {
    let spki = decode_hex(SPKI_HEX);
    let sig = decode_hex(SIG_HEX);
    let auth = TestAuthenticator::new("localhost");
    let key = public_key(&auth.spki).unwrap();

    for i in 0..5 {
        let msg = format!("m{i}");
        let der = auth.sign_der(msg.as_bytes());
        assert!(verify(&key, msg.as_bytes(), &der).unwrap());
        let der_flipped = auth.sign_der_flipped_s(msg.as_bytes());
        assert!(verify(&key, msg.as_bytes(), &der_flipped).unwrap());
    }

    let openssl_key = public_key(&spki).unwrap();
    let mut sig_plus_zero = sig.clone();
    sig_plus_zero.push(0);
    let mut bad_tag = sig.clone();
    bad_tag[0] = 0x31;

    for bad in [
        &[][..],
        &[0x30, 0x00][..],
        &sig[..sig.len() - 1],
        &sig_plus_zero,
        &bad_tag,
        &[0x30, 0x06, 0x03, 0x01, 0x01, 0x02, 0x01, 0x01], // wrong integer tag
        &[0x30, 0x05, 0x02, 0x00, 0x02, 0x01, 0x01],       // zero-length integer
    ] {
        assert_eq!(
            verify(&openssl_key, MSG, bad),
            Err(PasskeyError::BadSignature)
        );
    }

    // Off-curve and structurally invalid SPKI keys.
    let mut off_curve = spki.clone();
    *off_curve.last_mut().unwrap() ^= 1;
    assert_eq!(public_key(&off_curve), Err(PasskeyError::NotOnCurve));

    let mut bad_prefix = spki.clone();
    bad_prefix[0] = 0;
    let mut compressed = spki.clone();
    compressed[26] = 0x02;
    for bad_spki in [&spki[..spki.len() - 1], &bad_prefix[..], &compressed[..]] {
        assert_eq!(public_key(bad_spki), Err(PasskeyError::NotP256Key));
    }

    // Valid DER structure with r = 0 or s = 0 or r >= N returns Ok(false), not Err.
    assert!(
        !verify(
            &openssl_key,
            MSG,
            &[0x30, 0x06, 0x02, 0x01, 0x00, 0x02, 0x01, 0x01]
        )
        .unwrap()
    );
    assert!(
        !verify(
            &openssl_key,
            MSG,
            &[0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x00]
        )
        .unwrap()
    );

    // 33-byte integer with non-zero leading byte (>= 2^256 > N) returns Ok(false).
    let mut huge_r = vec![0x30, 38, 0x02, 33, 0x01];
    huge_r.extend_from_slice(&[0u8; 32]);
    huge_r.extend_from_slice(&[0x02, 0x01, 0x01]);
    assert!(!verify(&openssl_key, MSG, &huge_r).unwrap());

    // Base64url helpers.
    let raw = b"\x00\xff\xfehello world";
    let encoded = b64u(raw);
    assert!(!encoded.contains('='));
    assert_eq!(unb64u(&encoded).unwrap(), raw);
    assert_eq!(unb64u("aGVsbG8=").unwrap(), b"hello");
    assert_eq!(unb64u("").unwrap(), b"");
    assert_eq!(unb64u("%%"), Err(PasskeyError::BadBase64));
}

#[test]
fn test_webauthn_registration_and_assertion_ceremony() {
    let origin = "http://localhost:8765";
    let rp_id = "localhost";
    let mut auth = TestAuthenticator::new(rp_id);

    // Full registration.
    let (cd, ad, spki) = auth.create("chal-reg-1", origin);
    let reg = registration(&cd, &ad, &spki, ES256, rp_id, origin).unwrap();
    assert_eq!(reg.challenge, "chal-reg-1");
    assert_eq!(reg.credential_id, auth.cred_id);
    assert_eq!(reg.sign_count, 1);

    // Unsupported algorithm.
    assert_eq!(
        registration(&cd, &ad, &spki, -257, rp_id, origin),
        Err(PasskeyError::UnsupportedAlgorithm)
    );

    // Wrong clientDataJSON cases.
    assert_eq!(
        registration(b"not json", &ad, &spki, ES256, rp_id, origin),
        Err(PasskeyError::BadClientData)
    );
    assert_eq!(
        registration(b"[]", &ad, &spki, ES256, rp_id, origin),
        Err(PasskeyError::WrongType)
    );
    let wrong_type = serde_json::json!({
        "type": "webauthn.get",
        "challenge": "c",
        "origin": origin,
    })
    .to_string();
    assert_eq!(
        registration(wrong_type.as_bytes(), &ad, &spki, ES256, rp_id, origin),
        Err(PasskeyError::WrongType)
    );
    let cross_origin = serde_json::json!({
        "type": "webauthn.create",
        "challenge": "c",
        "origin": origin,
        "crossOrigin": true,
    })
    .to_string();
    assert_eq!(
        registration(cross_origin.as_bytes(), &ad, &spki, ES256, rp_id, origin),
        Err(PasskeyError::WrongOrigin)
    );
    let cross_origin_false = serde_json::json!({
        "type": "webauthn.create",
        "challenge": "c",
        "origin": origin,
        "crossOrigin": false,
    })
    .to_string();
    assert!(
        registration(
            cross_origin_false.as_bytes(),
            &ad,
            &spki,
            ES256,
            rp_id,
            origin
        )
        .is_ok()
    );

    let no_chal = serde_json::json!({
        "type": "webauthn.create",
        "origin": origin,
    })
    .to_string();
    assert_eq!(
        registration(no_chal.as_bytes(), &ad, &spki, ES256, rp_id, origin),
        Err(PasskeyError::NoChallenge)
    );

    // AuthData checks: missing UP, missing AT, bad credential id length, wrong RP ID.
    let no_up = auth.auth_data(true, Some(FLAG_AT));
    assert_eq!(
        registration(&cd, &no_up, &spki, ES256, rp_id, origin),
        Err(PasskeyError::UserNotPresent)
    );
    let no_at = auth.auth_data(false, Some(FLAG_UP));
    assert_eq!(
        registration(&cd, &no_at, &spki, ES256, rp_id, origin),
        Err(PasskeyError::NoAttestedKey)
    );
    assert_eq!(
        registration(&cd, &ad[..36], &spki, ES256, rp_id, origin),
        Err(PasskeyError::WrongRpId)
    );
    let mut bad_cred_len = ad.clone();
    bad_cred_len[53] = 0;
    bad_cred_len[54] = 0; // size = 0
    assert_eq!(
        registration(&cd, &bad_cred_len, &spki, ES256, rp_id, origin),
        Err(PasskeyError::BadCredentialId)
    );
    let mut huge_cred_len = ad.clone();
    huge_cred_len[53] = 0x04;
    huge_cred_len[54] = 0x00; // size = 1024 (> 1023)
    assert_eq!(
        registration(&cd, &huge_cred_len, &spki, ES256, rp_id, origin),
        Err(PasskeyError::BadCredentialId)
    );

    // Full assertion.
    let (cd_get, ad_get, sig_get) = auth.get("chal-login-1", origin);
    let got = assertion(&cd_get, &ad_get, &sig_get, &reg.public_key, rp_id, origin).unwrap();
    assert_eq!(got.challenge, "chal-login-1");
    assert_eq!(got.sign_count, auth.count);

    // Wrong origin in assertion.
    let (evil_cd, evil_ad, evil_sig) = auth.get("chal-login-2", "https://evil.example");
    assert_eq!(
        assertion(
            &evil_cd,
            &evil_ad,
            &evil_sig,
            &reg.public_key,
            rp_id,
            origin
        ),
        Err(PasskeyError::WrongOrigin)
    );

    // Wrong RP ID hash in authData.
    let mut other_site = TestAuthenticator::new("evil.example");
    other_site.signing_key = auth.signing_key.clone();
    other_site.cred_id = auth.cred_id.clone();
    let (cd2, ad2, sig2) = other_site.get("chal-login-3", origin);
    assert_eq!(
        assertion(&cd2, &ad2, &sig2, &reg.public_key, rp_id, origin),
        Err(PasskeyError::WrongRpId)
    );

    // Forged signature by a stranger.
    let stranger = TestAuthenticator::new(rp_id);
    let forged_sig = stranger.sign_der(b"something else");
    assert_eq!(
        assertion(
            &cd_get,
            &ad_get,
            &forged_sig,
            &reg.public_key,
            rp_id,
            origin
        ),
        Err(PasskeyError::SignatureMismatch)
    );
}

#[test]
fn test_origin_and_rp_id_rules() {
    assert_eq!(host_name("Example.com:8765"), "example.com");
    assert_eq!(host_name("localhost:8765"), "localhost");
    assert_eq!(host_name("[::1]:8765"), "::1");
    assert_eq!(host_name("[::1"), "");

    assert!(is_valid_rp_id("localhost"));
    assert!(is_valid_rp_id("hex.vaari.dev"));
    assert!(!is_valid_rp_id("127.0.0.1"));
    assert!(!is_valid_rp_id("::1"));
    assert!(!is_valid_rp_id(""));

    assert!(is_valid_origin("https://hex.vaari.dev"));
    assert!(is_valid_origin("https://play.example.com:8443"));
    assert!(is_valid_origin("http://localhost"));
    assert!(is_valid_origin("http://localhost:8765"));
    assert!(is_valid_origin("http://app.localhost:8765"));
    assert!(!is_valid_origin("http://hex.vaari.dev"));
    assert!(!is_valid_origin("http://127.0.0.1:8765"));
    assert!(!is_valid_origin("https://127.0.0.1"));
    assert!(!is_valid_origin("https://[::1]"));
    assert!(!is_valid_origin("https://hex.vaari.dev/path"));
    assert!(!is_valid_origin("http://localhost:notaport"));
    assert!(!is_valid_origin("http://localhost:0"));
    assert!(!is_valid_origin("ftp://hex.vaari.dev"));

    assert_eq!(
        rp_id_and_origin("localhost:8765", false).unwrap(),
        ("localhost".to_owned(), "http://localhost:8765".to_owned())
    );
    assert_eq!(
        rp_id_and_origin("hex.vaari.dev", true).unwrap(),
        (
            "hex.vaari.dev".to_owned(),
            "https://hex.vaari.dev".to_owned()
        )
    );
    assert_eq!(
        rp_id_and_origin("127.0.0.1:8765", false),
        Err(PasskeyError::InvalidOrigin)
    );
    assert_eq!(
        rp_id_and_origin("127.0.0.1:8765", true),
        Err(PasskeyError::InvalidOrigin)
    );
    assert_eq!(
        rp_id_and_origin("[::1]:8765", true),
        Err(PasskeyError::InvalidOrigin)
    );
    assert_eq!(
        rp_id_and_origin("hex.vaari.dev", false),
        Err(PasskeyError::InvalidOrigin)
    );

    // Registration and assertion also reject bare IP / non-HTTPS non-localhost origins.
    let mut auth = TestAuthenticator::new("127.0.0.1");
    let (cd, ad, spki) = auth.create("c", "http://127.0.0.1:8765");
    assert_eq!(
        registration(&cd, &ad, &spki, ES256, "127.0.0.1", "http://127.0.0.1:8765"),
        Err(PasskeyError::InvalidOrigin)
    );
}

#[test]
fn test_challenge_store_ttl_single_use_and_limits() {
    let store = ChallengeStore::new();
    let t0 = Instant::now();

    // Signup issue + single-use consume.
    let c1 = store
        .issue_signup_at("198.51.100.1", "a".repeat(32), "Ada".to_owned(), t0)
        .unwrap();
    assert!(c1.len() >= 40);
    let details = store
        .consume_signup_at(&c1, t0 + Duration::from_secs(10))
        .unwrap();
    assert_eq!(details.name, "Ada");
    assert_eq!(details.user_id, "a".repeat(32));
    assert!(matches!(
        store.consume_signup_at(&c1, t0 + Duration::from_secs(11)),
        Err(ChallengeError::Expired)
    ));

    // Wrong kind consumes & rejects.
    let c_up = store
        .issue_signup_at("198.51.100.1", "b".repeat(32), "Bob".to_owned(), t0)
        .unwrap();
    assert!(matches!(
        store.consume_signin_at(&c_up, t0),
        Err(ChallengeError::Expired)
    ));
    assert!(matches!(
        store.consume_signup_at(&c_up, t0),
        Err(ChallengeError::Expired)
    ));

    // Unknown challenge rejected.
    assert!(matches!(
        store.consume_signin_at("made-up", t0),
        Err(ChallengeError::Expired)
    ));

    // TTL expiration.
    let c_ttl = store.issue_signin_at("198.51.100.1", t0).unwrap();
    assert!(matches!(
        store.consume_signin_at(&c_ttl, t0 + Duration::from_secs(301)),
        Err(ChallengeError::Expired)
    ));

    // Per-client cap (MAX_CHALLENGES_EACH = 20): client A capped while client B still succeeds.
    for _ in 0..MAX_CHALLENGES_EACH {
        store.issue_signin_at("198.51.100.2", t0).unwrap();
    }
    assert!(matches!(
        store.issue_signin_at("198.51.100.2", t0),
        Err(ChallengeError::TooMany)
    ));
    store.issue_signin_at("198.51.100.3", t0).unwrap();
    // After expiry, client A can issue again.
    store
        .issue_signin_at("198.51.100.2", t0 + Duration::from_secs(301))
        .unwrap();

    // Global cap.
    let tiny = ChallengeStore::with_limits(Duration::from_secs(60), 2, 10);
    tiny.issue_signin_at("1.1.1.1", t0).unwrap();
    tiny.issue_signin_at("2.2.2.2", t0).unwrap();
    assert!(matches!(
        tiny.issue_signin_at("3.3.3.3", t0),
        Err(ChallengeError::TooMany)
    ));
}

#[test]
fn test_sign_count_must_advance_unless_zero() {
    let tmp = TempDir::new("signcount");
    let acc = Accounts::open(tmp.path().join("accounts.db")).unwrap();
    let key = [0x11u8; 64];

    acc.create(&"a".repeat(32), "Ada", b"counted", &key, 5)
        .unwrap();
    assert!(!acc.used(b"counted", 0).unwrap());
    assert!(!acc.used(b"counted", 5).unwrap());
    assert!(!acc.used(b"counted", 4).unwrap());
    assert!(acc.used(b"counted", 6).unwrap());
    assert!(!acc.used(b"counted", 0).unwrap());
    assert!(!acc.used(b"counted", 6).unwrap());
    assert!(acc.used(b"counted", 7).unwrap());
    assert!(!acc.used(b"counted", 0).unwrap());

    acc.create(&"b".repeat(32), "Bo", b"uncounted", &key, 0)
        .unwrap();
    assert!(acc.used(b"uncounted", 0).unwrap());
    assert!(acc.used(b"uncounted", 0).unwrap());
    // Once a counter becomes non-zero, rollback to 0 is rejected.
    assert!(acc.used(b"uncounted", 1).unwrap());
    assert!(!acc.used(b"uncounted", 0).unwrap());

    assert!(!acc.used(b"missing", 1).unwrap());
    acc.close().unwrap();
}

#[test]
fn test_accounts_lifecycle_names_sessions_host_and_cascade_delete() {
    // Name normalization & validation.
    assert_eq!(
        normalize_name("  Ada   Lovelace of London "),
        "Ada Lovelace o"
    );
    assert_eq!(normalize_name("  \t\n "), "");
    assert!(matches!(validate_name("   "), Err(AccountError::EmptyName)));
    assert_eq!(
        validate_name("  Ada   Lovelace of London ").unwrap(),
        "Ada Lovelace o"
    );
    // Unicode truncation counts characters, not bytes.
    assert_eq!(normalize_name("ééééééééééééééé"), "éééééééééééééé");

    let (handle, uid) = generate_user_handle().unwrap();
    assert_eq!(handle.len(), 16);
    assert!(is_valid_user_id(&uid));
    assert!(!is_valid_user_id("not-hex"));

    let tmp = TempDir::new("lifecycle");
    let home = tmp.path().join("home");
    let acc = Accounts::open_in_home(&home).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&home).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    let key = public_key(&decode_hex(SPKI_HEX)).unwrap();
    assert_eq!(acc.count().unwrap(), 0);
    assert!(!acc.named("Ada").unwrap());

    acc.create_at(&uid, "Ada", b"cred-ada", &key, 1, 1000.0)
        .unwrap();
    assert_eq!(acc.count().unwrap(), 1);
    assert!(acc.named("Ada").unwrap());
    assert!(acc.named("ADA").unwrap());
    assert!(acc.named("ada").unwrap());

    // Duplicate name (case-insensitive) fails with Duplicate and rolls back cleanly.
    let (_, uid2) = generate_user_handle().unwrap();
    assert!(matches!(
        acc.create(&uid2, "ADA", b"cred-other", &key, 0),
        Err(AccountError::Duplicate)
    ));
    assert_eq!(acc.count().unwrap(), 1);

    // Duplicate credential id fails with Duplicate and rolls back the users insert!
    assert!(matches!(
        acc.create(&uid2, "Bob", b"cred-ada", &key, 0),
        Err(AccountError::Duplicate)
    ));
    assert_eq!(acc.count().unwrap(), 1);
    assert!(!acc.named("Bob").unwrap());

    // Passkey lookup.
    let pk = acc.passkey(b"cred-ada").unwrap().unwrap();
    assert_eq!(pk.user_id, uid);
    assert_eq!(pk.public_key, key);
    assert!(acc.passkey(b"unknown").unwrap().is_none());

    // Sessions: 30-day TTL, SHA-256 hash stored, empty/tampered rejected.
    let t0 = 1_700_000_000.0;
    let token = acc.start_session_at(&uid, t0).unwrap();
    assert!(token.len() >= 40);
    assert_eq!(
        acc.user_at(&token, t0 + 10.0).unwrap(),
        Some(SessionUser {
            id: uid.clone(),
            name: "Ada".to_owned(),
            host: false,
        })
    );
    assert_eq!(acc.user_at("", t0 + 10.0).unwrap(), None);
    let mut tampered = token.clone();
    let replacement = if tampered.ends_with('A') { 'B' } else { 'A' };
    tampered.pop();
    tampered.push(replacement);
    assert_eq!(acc.user_at(&tampered, t0 + 10.0).unwrap(), None);

    // Session expires after SESSION_DAYS.
    let thirty_days = (SESSION_DAYS * 86_400) as f64;
    assert!(
        acc.user_at(&token, t0 + thirty_days - 1.0)
            .unwrap()
            .is_some()
    );
    assert!(
        acc.user_at(&token, t0 + thirty_days + 1.0)
            .unwrap()
            .is_none()
    );

    // Host toggle.
    assert!(!acc.set_host("nobody", true).unwrap());
    assert!(acc.set_host(&uid, true).unwrap());
    assert!(acc.user_at(&token, t0 + 10.0).unwrap().unwrap().host);
    assert!(acc.set_host(&uid, false).unwrap());
    assert!(!acc.user_at(&token, t0 + 10.0).unwrap().unwrap().host);

    // Users listing: newest first, `seen` populated at create and updated by `used`.
    acc.create_at(&uid2, "Bob", b"cred-bob", &key, 0, 2000.0)
        .unwrap();
    let list = acc.users().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].name, "Bob");
    assert_eq!(list[1].name, "Ada");
    assert_eq!(list[1].seen, Some(1000.0));
    assert!(acc.used_at(b"cred-ada", 2, 2500.0).unwrap());
    let list = acc.users().unwrap();
    assert_eq!(list[1].seen, Some(2500.0));

    // Sign out deletes session.
    acc.end_session(&token).unwrap();
    assert!(acc.user_at(&token, t0 + 10.0).unwrap().is_none());

    // Cascade delete removes user, passkeys, and sessions.
    let tok2 = acc.start_session(&uid).unwrap();
    assert!(acc.user(&tok2).unwrap().is_some());
    assert!(acc.delete(&uid).unwrap());
    assert!(!acc.delete(&uid).unwrap());
    assert!(acc.user(&tok2).unwrap().is_none());
    assert!(acc.passkey(b"cred-ada").unwrap().is_none());
    assert_eq!(acc.count().unwrap(), 1);

    // Expired sessions are purged on startup.
    let expired_tok = acc.start_session_at(&uid2, 1.0).unwrap();
    acc.close().unwrap();

    let reopened = Accounts::open(home.join("accounts.db")).unwrap();
    assert!(reopened.user_at(&expired_tok, 2.0).unwrap().is_none());
    reopened.close().unwrap();
}

#[test]
fn test_python_accounts_db_schema_and_data_compatibility() {
    let tmp = TempDir::new("py-compat");
    let db_path = tmp.path().join("accounts.db");

    // Populate a SQLite database using the exact Python `hexfield/web/accounts.py` DDL & row format.
    let py_token = "python-session-token-0123456789abcdef0123456789";
    let py_token_hash = hash_token(py_token);
    let spki = decode_hex(SPKI_HEX);
    let expected_xy: [u8; 64] = spki[27..91].try_into().unwrap();
    let py_uid = "0123456789abcdef0123456789abcdef";
    let py_cred = b"python-cred-id";
    let future_expiry = 4_102_444_800.0_f64; // 2100-01-01T00:00:00Z

    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "pragma journal_mode = wal;
             pragma foreign_keys = on;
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
             );",
        )
        .unwrap();
        conn.execute(
            "insert into users (id, name, host, created) values (?1, ?2, ?3, ?4)",
            params![py_uid, "PyAda", 1i64, 1_700_000_000.0_f64],
        )
        .unwrap();
        conn.execute(
            "insert into passkeys (id, user_id, public_key, sign_count, created, used) \
             values (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                py_cred.as_slice(),
                py_uid,
                expected_xy.as_slice(),
                10i64,
                1_700_000_000.0_f64,
                1_700_000_100.0_f64,
            ],
        )
        .unwrap();
        conn.execute(
            "insert into sessions (token_hash, user_id, expires) values (?1, ?2, ?3)",
            params![py_token_hash.as_slice(), py_uid, future_expiry],
        )
        .unwrap();
    }

    // Open with Rust `Accounts` and verify full interoperability.
    let acc = Accounts::open(&db_path).unwrap();
    assert!(acc.named("pyada").unwrap());
    assert_eq!(acc.count().unwrap(), 1);

    let session_user = acc.user(py_token).unwrap().unwrap();
    assert_eq!(
        session_user,
        SessionUser {
            id: py_uid.to_owned(),
            name: "PyAda".to_owned(),
            host: true,
        }
    );

    let pk = acc.passkey(py_cred).unwrap().unwrap();
    assert_eq!(pk.user_id, py_uid);
    assert_eq!(pk.public_key, expected_xy);
    assert!(verify(&pk.public_key, MSG, &decode_hex(SIG_HEX)).unwrap());

    // Atomic sign_count update works on Python-created row.
    assert!(!acc.used(py_cred, 10).unwrap());
    assert!(acc.used(py_cred, 11).unwrap());

    // Rust-created user + session can be inspected via raw SQLite queries matching Python's SQL.
    let (_, rust_uid) = generate_user_handle().unwrap();
    acc.create(&rust_uid, "RustBob", b"rust-cred", &expected_xy, 3)
        .unwrap();
    let rust_tok = acc.start_session(&rust_uid).unwrap();
    acc.close().unwrap();

    let raw = Connection::open(&db_path).unwrap();
    let mode: String = raw
        .query_row("pragma journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode.to_ascii_lowercase(), "wal");

    let stored_count: i64 = raw
        .query_row(
            "select sign_count from passkeys where id = ?1",
            [py_cred.as_slice()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored_count, 11);

    let stored_key: Vec<u8> = raw
        .query_row(
            "select public_key from passkeys where id = ?1",
            [b"rust-cred".as_slice()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored_key.len(), 64);
    assert_eq!(stored_key.as_slice(), &expected_xy);

    let rust_hash = hash_token(&rust_tok);
    let session_uid: String = raw
        .query_row(
            "select user_id from sessions where token_hash = ?1",
            [rust_hash.as_slice()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(session_uid, rust_uid);
}

#[test]
fn test_user_prefs_persistence_limits_and_cascade_delete() {
    let dir = TempDir::new("prefs");
    let acc = Accounts::open_in_home(dir.path()).unwrap();
    let (_, uid) = generate_user_handle().unwrap();
    acc.create(&uid, "Amaira", b"cred-pref", &[7u8; 64], 0)
        .unwrap();

    assert_eq!(acc.get_prefs(&uid).unwrap(), None);

    let p1 = serde_json::json!({
        "kidProfile": true,
        "kidCoach": true,
        "voice": true,
        "voiceStyle": "captain",
        "color": 3,
        "emblem": "🚀",
        "newgame": { "mode": "solo", "win_fame": "8" }
    });
    assert!(acc.set_prefs(&uid, &p1).unwrap());
    assert_eq!(acc.get_prefs(&uid).unwrap(), Some(p1));

    // Upsert overwrites cleanly; non-objects and oversized payloads are rejected.
    let p2 = serde_json::json!({ "kidProfile": false, "voiceStyle": "robot" });
    assert!(acc.set_prefs(&uid, &p2).unwrap());
    assert_eq!(acc.get_prefs(&uid).unwrap(), Some(p2.clone()));

    assert!(!acc.set_prefs(&uid, &serde_json::json!([1, 2, 3])).unwrap());
    let huge = serde_json::json!({ "pad": "x".repeat(9000) });
    assert!(!acc.set_prefs(&uid, &huge).unwrap());
    assert_eq!(acc.get_prefs(&uid).unwrap(), Some(p2));

    // Deleting the user cascades to user_prefs.
    assert!(acc.delete(&uid).unwrap());
    assert_eq!(acc.get_prefs(&uid).unwrap(), None);
}
