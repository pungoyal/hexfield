//! HTTP integration tests for `hexfield::web::server` and the `hexfield-web` binary.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::http::{HeaderMap, HeaderValue};
use axum::serve::Listener as _;
use flate2::read::GzDecoder;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{DerSignature, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWrite;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use hexfield::web::passkey::{self, b64u};
use hexfield::web::server::{
    App, BURST, BucketKey, CappedListener, MAX_BODY, RATE, SECURITY_HEADERS, SIGNUP_BURST,
    ServerConfig, client_key, remote_addr, serve_with_shutdown,
};

const HOST_KEY: &str = "hhhhhhhhhhhhhhhhhhhhhhhh";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let mut rand = [0u8; 6];
        getrandom::fill(&mut rand).expect("getrandom");
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "hexfield-{prefix}-{ts}-{:02x}{:02x}{:02x}",
            rand[0], rand[1], rand[2]
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct TestServer {
    port: u16,
    app: Arc<App>,
    _tmp: TempDir,
    shutdown: Option<oneshot::Sender<()>>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl TestServer {
    async fn start(mut config: ServerConfig) -> Self {
        let tmp = TempDir::new("web-http");
        config.home_dir = tmp.path.clone();
        let app = Arc::new(App::new(config).expect("init App"));
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let port = listener.local_addr().expect("local_addr").port();
        let (tx, rx) = oneshot::channel::<()>();
        let app_clone = Arc::clone(&app);
        let handle = tokio::spawn(async move {
            let _ = serve_with_shutdown(listener, app_clone, async move {
                let _ = rx.await;
            })
            .await;
        });
        Self {
            port,
            app,
            _tmp: tmp,
            shutdown: Some(tx),
            handle: Some(handle),
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(h) = self.handle.take() {
            h.abort();
        }
    }
}

struct HttpResp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResp {
    fn header(&self, name: &str) -> Option<&str> {
        let target = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase() == target)
            .map(|(_, v)| v.as_str())
    }

    fn all_headers(&self, name: &str) -> Vec<&str> {
        let target = name.to_ascii_lowercase();
        self.headers
            .iter()
            .filter(|(k, _)| k.to_ascii_lowercase() == target)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("valid JSON response body")
    }
}

/// Minimal raw HTTP/1.1 client over `TcpStream` so tests can send exact headers, invalid
/// Content-Length, HEAD requests, custom Host/Origin, and inspect raw response bytes.
fn raw_http(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> HttpResp {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");

    let has_host = headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host"));
    let has_cl = headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-length"));
    let has_conn = headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("connection"));

    let mut wire = format!("{method} {path} HTTP/1.1\r\n");
    if !has_host {
        wire.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (k, v) in headers {
        wire.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() && !has_cl {
        wire.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    if !has_conn {
        wire.push_str("Connection: close\r\n");
    }
    wire.push_str("\r\n");

    stream.write_all(wire.as_bytes()).expect("write headers");
    if !body.is_empty() {
        stream.write_all(body).expect("write body");
    }
    stream.flush().expect("flush");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");

    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP header separator");
    let head_str = String::from_utf8_lossy(&raw[..sep]);
    let mut lines = head_str.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse::<u16>()
        .expect("numeric status");

    let mut resp_headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            resp_headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }

    let body_bytes = raw[sep + 4..].to_vec();
    HttpResp {
        status,
        headers: resp_headers,
        body: body_bytes,
    }
}

async fn send_http(
    port: u16,
    method: &'static str,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
) -> HttpResp {
    tokio::task::spawn_blocking(move || {
        let refs: Vec<(&str, &str)> = headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        raw_http(port, method, &path, &refs, &body)
    })
    .await
    .expect("join blocking http")
}

/// Software P-256 passkey authenticator matching `tests/test_accounts.py`.
struct TestAuthenticator {
    sk: SigningKey,
    spki: Vec<u8>,
    cred_id: Vec<u8>,
    rp: String,
    count: u32,
}

impl TestAuthenticator {
    fn new(rp: &str) -> Self {
        let mut seed = [0u8; 32];
        let sk = loop {
            getrandom::fill(&mut seed).expect("getrandom");
            if let Ok(key) = SigningKey::from_bytes(&seed.into()) {
                break key;
            }
        };
        let point = sk.verifying_key().to_sec1_point(false);
        let mut spki = Vec::with_capacity(91);
        spki.extend_from_slice(&passkey::SPKI_PREFIX);
        spki.extend_from_slice(point.as_bytes());
        assert_eq!(spki.len(), 91);
        let mut cred_id = vec![0u8; 16];
        getrandom::fill(&mut cred_id).expect("getrandom");
        Self {
            sk,
            spki,
            cred_id,
            rp: rp.to_string(),
            count: 0,
        }
    }

    fn auth_data(&mut self, attested: bool) -> Vec<u8> {
        self.count += 1;
        let flags =
            passkey::FLAG_UP | passkey::FLAG_UV | if attested { passkey::FLAG_AT } else { 0 };
        let mut out = Vec::new();
        out.extend_from_slice(&Sha256::digest(self.rp.as_bytes()));
        out.push(flags);
        out.extend_from_slice(&self.count.to_be_bytes());
        if attested {
            out.extend_from_slice(&[0u8; 16]); // AAGUID
            out.extend_from_slice(&(self.cred_id.len() as u16).to_be_bytes());
            out.extend_from_slice(&self.cred_id);
            out.extend_from_slice(b"(COSE key, unread)");
        }
        out
    }

    fn sign(&self, msg: &[u8]) -> Vec<u8> {
        let sig: DerSignature = self.sk.sign(msg);
        sig.as_bytes().to_vec()
    }

    fn create(&mut self, challenge: &str, origin: &str) -> Value {
        let cd = serde_json::to_vec(&json!({
            "type": "webauthn.create",
            "challenge": challenge,
            "origin": origin,
        }))
        .unwrap();
        json!({
            "clientData": b64u(&cd),
            "authData": b64u(&self.auth_data(true)),
            "publicKey": b64u(&self.spki),
            "alg": -7,
        })
    }

    fn get(&mut self, challenge: &str, origin: &str) -> Value {
        let cd = serde_json::to_vec(&json!({
            "type": "webauthn.get",
            "challenge": challenge,
            "origin": origin,
        }))
        .unwrap();
        let ad = self.auth_data(false);
        let mut signed = ad.clone();
        signed.extend_from_slice(&Sha256::digest(&cd));
        json!({
            "id": b64u(&self.cred_id),
            "clientData": b64u(&cd),
            "authData": b64u(&ad),
            "signature": b64u(&self.sign(&signed)),
        })
    }
}

/// Stateful browser helper storing cookies and talking to `localhost:<port>`.
struct TestBrowser {
    port: u16,
    origin: String,
    cookies: HashMap<String, String>,
}

impl TestBrowser {
    fn new(port: u16) -> Self {
        Self {
            port,
            origin: format!("http://localhost:{port}"),
            cookies: HashMap::new(),
        }
    }

    async fn call(
        &mut self,
        route: &str,
        body: Option<Value>,
        extra_headers: &[(&str, &str)],
    ) -> HttpResp {
        let mut headers = vec![("Host".to_string(), format!("localhost:{}", self.port))];
        if !self.cookies.is_empty() {
            let cookie_str = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; ");
            headers.push(("Cookie".to_string(), cookie_str));
        }
        let (method, raw_body) = match body {
            Some(v) => {
                headers.push(("Content-Type".to_string(), "application/json".to_string()));
                ("POST", serde_json::to_vec(&v).unwrap())
            }
            None => ("GET", Vec::new()),
        };
        for (k, v) in extra_headers {
            headers.push(((*k).to_string(), (*v).to_string()));
        }
        let resp = send_http(
            self.port,
            method,
            format!("/api/{route}"),
            headers,
            raw_body,
        )
        .await;
        for sc in resp.all_headers("set-cookie") {
            let first = sc.split(';').next().unwrap_or("");
            if let Some((k, v)) = first.split_once('=') {
                if v.is_empty() {
                    self.cookies.remove(k);
                } else {
                    self.cookies.insert(k.to_string(), v.to_string());
                }
            }
        }
        resp
    }

    async fn sign_up(&mut self, name: &str, auth: &mut TestAuthenticator) -> HttpResp {
        let opts = self
            .call("signup-options", Some(json!({ "name": name })), &[])
            .await;
        assert_eq!(opts.status, 200, "signup-options failed: {}", opts.json());
        let challenge = opts.json()["challenge"].as_str().unwrap().to_string();
        let payload = auth.create(&challenge, &self.origin);
        self.call("signup", Some(payload), &[]).await
    }

    async fn sign_in(&mut self, auth: &mut TestAuthenticator) -> HttpResp {
        let opts = self.call("signin-options", Some(json!({})), &[]).await;
        assert_eq!(opts.status, 200, "signin-options failed: {}", opts.json());
        let challenge = opts.json()["challenge"].as_str().unwrap().to_string();
        let payload = auth.get(&challenge, &self.origin);
        self.call("signin", Some(payload), &[]).await
    }
}

// ------------------------------------------------------------------ Security, Guard, Static, Health

#[tokio::test]
async fn security_headers_host_allowlist_and_cross_site_posts() {
    let srv = TestServer::start(ServerConfig::default()).await;

    // Security headers on static page, API, and 404.
    for path in ["/", "/api/games", "/nope"] {
        let resp = send_http(srv.port, "GET", path.to_string(), vec![], vec![]).await;
        assert_eq!(resp.header("server"), Some("Hexfield"), "path {path}");
        for (k, v) in SECURITY_HEADERS {
            assert_eq!(resp.header(k), Some(v), "header {k} on {path}");
        }
        if path == "/" {
            assert_eq!(resp.header("cache-control"), Some("no-cache"));
        } else {
            assert_eq!(resp.header("cache-control"), Some("no-store"));
        }
    }

    // Host allowlist (DNS rebinding protection).
    let bad = send_http(
        srv.port,
        "GET",
        "/api/games".to_string(),
        vec![("Host".into(), "evil.example:8765".into())],
        vec![],
    )
    .await;
    assert_eq!(bad.status, 403);
    assert_eq!(
        bad.json()["error"],
        "this server doesn't answer to 'evil.example': start it with --allow-host evil.example"
    );

    let bad_root = send_http(
        srv.port,
        "GET",
        "/".to_string(),
        vec![("Host".into(), "evil.example".into())],
        vec![],
    )
    .await;
    assert_eq!(bad_root.status, 403);

    for ok in [
        "localhost:8765",
        "127.0.0.1",
        "[::1]:8765",
        "192.168.1.20:8765",
        "den.local:8765",
    ] {
        let r = send_http(
            srv.port,
            "GET",
            "/healthz".to_string(),
            vec![("Host".into(), ok.into())],
            vec![],
        )
        .await;
        assert_eq!(r.status, 200, "host {ok}");
    }

    srv.app.add_host("play.example.com");
    let allowed = send_http(
        srv.port,
        "GET",
        "/healthz".to_string(),
        vec![("Host".into(), "Play.Example.com".into())],
        vec![],
    )
    .await;
    assert_eq!(allowed.status, 200);

    // Cross-site POSTs refused.
    for origin in ["https://evil.example", "null"] {
        let r = send_http(
            srv.port,
            "POST",
            "/api/games".to_string(),
            vec![
                ("Origin".into(), origin.into()),
                ("Content-Type".into(), "application/json".into()),
            ],
            b"{}".to_vec(),
        )
        .await;
        assert_eq!(r.status, 403, "origin {origin}");
        assert_eq!(r.json()["error"], "cross-site request refused");
    }

    let same_origin = send_http(
        srv.port,
        "POST",
        "/api/state".to_string(),
        vec![
            ("Origin".into(), format!("http://127.0.0.1:{}", srv.port)),
            ("Content-Type".into(), "application/json".into()),
        ],
        b"{}".to_vec(),
    )
    .await;
    assert_ne!(same_origin.status, 403);
}

#[tokio::test]
async fn static_files_etag_304_gzip_head_webp_and_traversal() {
    let srv = TestServer::start(ServerConfig::default()).await;

    let css = send_http(srv.port, "GET", "/app.css".to_string(), vec![], vec![]).await;
    assert_eq!(css.status, 200);
    assert_eq!(css.header("cache-control"), Some("no-cache"));
    assert_eq!(css.header("content-type"), Some("text/css; charset=utf-8"));
    assert_eq!(css.header("vary"), Some("Accept-Encoding"));
    assert_eq!(css.header("content-encoding"), None);
    let etag = css.header("etag").expect("ETag").to_string();
    assert!(etag.starts_with('"') && etag.ends_with('"') && etag.len() == 26);

    // Gzip response decompresses to exact original bytes.
    let css_gz = send_http(
        srv.port,
        "GET",
        "/app.css".to_string(),
        vec![("Accept-Encoding".into(), "gzip, br".into())],
        vec![],
    )
    .await;
    assert_eq!(css_gz.status, 200);
    assert_eq!(css_gz.header("content-encoding"), Some("gzip"));
    assert!(css_gz.body.len() < css.body.len() / 2);
    let mut dec = GzDecoder::new(&css_gz.body[..]);
    let mut unpacked = Vec::new();
    dec.read_to_end(&mut unpacked).expect("gunzip");
    assert_eq!(unpacked, css.body);

    // 304 Not Modified omits Content-Type and Content-Length and sends empty body.
    let not_mod = send_http(
        srv.port,
        "GET",
        "/app.css".to_string(),
        vec![("If-None-Match".into(), etag.clone())],
        vec![],
    )
    .await;
    assert_eq!(not_mod.status, 304);
    assert!(not_mod.body.is_empty());
    assert_eq!(not_mod.header("content-type"), None);
    assert_eq!(not_mod.header("content-length"), None);
    assert_eq!(not_mod.header("etag"), Some(etag.as_str()));
    assert_eq!(not_mod.header("server"), Some("Hexfield"));

    // HEAD on static file returns Content-Length and empty body.
    let head_js = send_http(srv.port, "HEAD", "/js/app.js".to_string(), vec![], vec![]).await;
    assert_eq!(head_js.status, 200);
    assert!(head_js.body.is_empty());
    let cl: usize = head_js
        .header("content-length")
        .expect("Content-Length")
        .parse()
        .unwrap();
    assert!(cl > 1000);

    // HEAD on /api/* returns 405 with Allow: GET, POST.
    let head_api = send_http(srv.port, "HEAD", "/api/state".to_string(), vec![], vec![]).await;
    assert_eq!(head_api.status, 405);
    assert_eq!(head_api.header("allow"), Some("GET, POST"));

    // WebP image is served as image/webp and NEVER gzipped.
    let webp = send_http(
        srv.port,
        "GET",
        "/art/tile-timber-1.webp".to_string(),
        vec![("Accept-Encoding".into(), "gzip".into())],
        vec![],
    )
    .await;
    assert_eq!(webp.status, 200);
    assert_eq!(webp.header("content-type"), Some("image/webp"));
    assert_eq!(webp.header("content-encoding"), None);
    assert!(webp.body.starts_with(b"RIFF") && &webp.body[8..12] == b"WEBP");

    // Directory traversal attempts return 404.
    for path in [
        "/../Cargo.toml",
        "/%2e%2e/Cargo.toml",
        "/js/../../Cargo.toml",
    ] {
        let r = send_http(srv.port, "GET", path.to_string(), vec![], vec![]).await;
        assert_eq!(r.status, 404, "traversal {path}");
    }
}

#[tokio::test]
async fn rate_limiting_proxy_detection_and_ipv6_masking() {
    // Unit-level ProxyTests parity.
    let make_headers = |pairs: &[(&str, &str)]| {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                axum::http::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    };
    let docker_peer = IpAddr::V4(Ipv4Addr::new(172, 18, 0, 2));
    let local_peer = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let fwd = make_headers(&[("x-forwarded-for", "198.51.100.4")]);
    assert_eq!(remote_addr(docker_peer, &fwd, false), "172.18.0.2");
    assert_eq!(remote_addr(local_peer, &fwd, false), "198.51.100.4");
    assert_eq!(remote_addr(docker_peer, &fwd, true), "198.51.100.4");
    let chain = make_headers(&[("x-forwarded-for", "6.6.6.6, 198.51.100.4")]);
    assert_eq!(remote_addr(docker_peer, &chain, true), "198.51.100.4");
    assert_eq!(
        remote_addr(docker_peer, &HeaderMap::new(), true),
        "172.18.0.2"
    );
    let v6 = make_headers(&[("x-forwarded-for", "2001:db8:1:2:3:4:5:6")]);
    assert_eq!(client_key(docker_peer, &v6, true), "2001:db8:1:2::/64");

    // HTTP rate limit & refill + IPv6 /64 bucketing.
    let srv = TestServer::start(ServerConfig::default()).await;

    let ok = send_http(
        srv.port,
        "GET",
        "/healthz".to_string(),
        vec![("X-Forwarded-For".into(), "203.0.113.7".into())],
        vec![],
    )
    .await;
    assert_eq!(ok.status, 200);

    // Put 203.0.113.7 in debt.
    srv.app
        .set_bucket_tokens(BucketKey::Request("203.0.113.7".into()), -60.0 * RATE);
    let limited = send_http(
        srv.port,
        "GET",
        "/healthz".to_string(),
        vec![("X-Forwarded-For".into(), "203.0.113.7".into())],
        vec![],
    )
    .await;
    assert_eq!(limited.status, 429);
    assert_eq!(limited.header("retry-after"), Some("1"));
    assert_eq!(limited.json()["error"], "too many requests, slow down");

    // Other remote IPs and localhost remain unaffected.
    let other = send_http(
        srv.port,
        "GET",
        "/healthz".to_string(),
        vec![("X-Forwarded-For".into(), "203.0.113.8".into())],
        vec![],
    )
    .await;
    assert_eq!(other.status, 200);

    for _ in 0..20 {
        let r = send_http(srv.port, "GET", "/healthz".to_string(), vec![], vec![]).await;
        assert_eq!(r.status, 200);
    }

    // Deterministic refill check.
    for _ in 0..(BURST as usize) {
        assert!(
            srv.app
                .allow_at(BucketKey::Request("a".into()), 0.0, RATE, BURST)
        );
    }
    assert!(
        !srv.app
            .allow_at(BucketKey::Request("a".into()), 0.0, RATE, BURST)
    );
    assert!(
        srv.app
            .allow_at(BucketKey::Request("a".into()), 1.0, RATE, BURST)
    );

    // IPv6 /64 sharing over HTTP.
    for suffix in ["1", "2", "beef"] {
        let r = send_http(
            srv.port,
            "GET",
            "/healthz".to_string(),
            vec![("X-Forwarded-For".into(), format!("2001:db8::{suffix}"))],
            vec![],
        )
        .await;
        assert_eq!(r.status, 200);
    }
    assert!(
        srv.app
            .has_bucket(&BucketKey::Request("2001:db8::/64".into()))
    );
    assert!(
        !srv.app
            .has_bucket(&BucketKey::Request("2001:db8::1".into()))
    );

    // Proxied request is not the host.
    assert_eq!(
        send_http(srv.port, "GET", "/api/games".to_string(), vec![], vec![])
            .await
            .status,
        200
    );
    assert_eq!(
        send_http(
            srv.port,
            "GET",
            "/api/games".to_string(),
            vec![("X-Forwarded-For".into(), "203.0.113.9".into())],
            vec![],
        )
        .await
        .status,
        403
    );
    assert_eq!(
        send_http(
            srv.port,
            "POST",
            "/api/new".to_string(),
            vec![
                ("X-Real-IP".into(), "203.0.113.9".into()),
                ("Content-Type".into(), "application/json".into()),
            ],
            br#"{"seed":1}"#.to_vec(),
        )
        .await
        .status,
        403
    );
}

#[tokio::test]
async fn body_parsing_limits_and_129bit_seed_import_export() {
    let srv = TestServer::start(ServerConfig::default()).await;

    // Non-JSON Content-Type rejected (even with declared Content-Length and no bytes sent).
    let form = send_http(
        srv.port,
        "POST",
        "/api/new".to_string(),
        vec![(
            "Content-Type".into(),
            "application/x-www-form-urlencoded".into(),
        )],
        b"opponents=2".to_vec(),
    )
    .await;
    assert_eq!(form.status, 400);

    let bad_ct_no_body = send_http(
        srv.port,
        "POST",
        "/api/act".to_string(),
        vec![
            ("Content-Type".into(), "text/plain".into()),
            ("Content-Length".into(), "2".into()),
        ],
        vec![],
    )
    .await;
    assert_eq!(bad_ct_no_body.status, 400);

    // Negative Content-Length rejected cleanly with 400.
    let neg_cl = send_http(
        srv.port,
        "POST",
        "/api/act".to_string(),
        vec![("Content-Length".into(), "-5".into())],
        vec![],
    )
    .await;
    assert_eq!(neg_cl.status, 400);

    // Non-object JSON body rejected.
    let arr = send_http(
        srv.port,
        "POST",
        "/api/act".to_string(),
        vec![("Content-Type".into(), "application/json".into())],
        b"[1,2,3]".to_vec(),
    )
    .await;
    assert_eq!(arr.status, 400);

    // Only the host may send >64 KiB to /api/import.
    let big_body = serde_json::to_vec(&json!({ "record": "x".repeat(MAX_BODY + 1) })).unwrap();
    let remote_big = send_http(
        srv.port,
        "POST",
        "/api/import".to_string(),
        vec![
            ("Content-Type".into(), "application/json".into()),
            ("X-Forwarded-For".into(), "203.0.113.8".into()),
        ],
        big_body.clone(),
    )
    .await;
    assert_eq!(remote_big.status, 400);
    assert!(
        remote_big.json()["error"]
            .as_str()
            .unwrap()
            .contains("Content-Length")
    );

    let host_big = send_http(
        srv.port,
        "POST",
        "/api/import".to_string(),
        vec![("Content-Type".into(), "application/json".into())],
        big_body,
    )
    .await;
    assert_eq!(host_big.status, 400);
    assert!(
        !host_big.json()["error"]
            .as_str()
            .unwrap()
            .contains("Content-Length")
    );

    // 129-bit integer seed survives POST /api/import -> GET /api/export losslessly!
    let huge_seed = "340282366920938463463374607431772506455";
    let import_payload = format!(
        r#"{{"record":{{"version":3,"seed":{huge_seed},"seats":[{{"name":"You","kind":"human"}},{{"name":"B1","kind":"bot","level":"easy","style":"balanced"}},{{"name":"B2","kind":"bot","level":"easy","style":"balanced"}}],"options":{{"dice":"random","layout":"random"}},"meta":{{"mode":"solo","created":1700000000.0}},"entries":[],"reviews":[],"luck":{{"dice":[],"steal":[],"deck":[]}}}}}}"#
    );
    let imp = send_http(
        srv.port,
        "POST",
        "/api/import".to_string(),
        vec![("Content-Type".into(), "application/json".into())],
        import_payload.into_bytes(),
    )
    .await;
    assert_eq!(imp.status, 200, "import failed: {}", imp.json());
    let gid = imp.json()["id"].as_str().unwrap().to_string();

    let exp = send_http(
        srv.port,
        "GET",
        format!("/api/export?id={gid}"),
        vec![],
        vec![],
    )
    .await;
    assert_eq!(exp.status, 200);
    assert_eq!(
        exp.header("content-disposition"),
        Some(format!("attachment; filename=\"hexfield-{gid}.json\"").as_str())
    );
    let exp_text = String::from_utf8(exp.body).unwrap();
    assert!(
        exp_text.contains(&format!("\"seed\":{huge_seed}")),
        "129-bit seed corrupted: {exp_text}"
    );
}

#[tokio::test]
async fn host_key_cookie_and_me_route() {
    let srv = TestServer::start(ServerConfig::default()).await;

    // Without host key, loopback is host.
    let me = send_http(srv.port, "GET", "/api/me".to_string(), vec![], vec![]).await;
    assert_eq!(me.status, 200);
    assert_eq!(
        me.json(),
        json!({"accounts": false, "admin": false, "lan": null, "host": true, "user": null})
    );

    // Set host key: loopback is no longer special.
    srv.app.set_host_key(Some(HOST_KEY));
    assert_eq!(
        send_http(srv.port, "GET", "/api/games".to_string(), vec![], vec![])
            .await
            .status,
        403
    );
    assert_eq!(
        send_http(
            srv.port,
            "POST",
            "/api/host".to_string(),
            vec![("Content-Type".into(), "application/json".into())],
            br#"{"key":"wrong"}"#.to_vec(),
        )
        .await
        .status,
        403
    );
    assert_eq!(
        send_http(
            srv.port,
            "POST",
            "/api/host".to_string(),
            vec![("Content-Type".into(), "application/json".into())],
            br#"{"key":7}"#.to_vec(),
        )
        .await
        .status,
        403
    );

    // Valid host key sets HttpOnly + SameSite=Strict + Secure (when X-Forwarded-Proto: https),
    // and never leaks plaintext key.
    let login = send_http(
        srv.port,
        "POST",
        "/api/host".to_string(),
        vec![
            ("Content-Type".into(), "application/json".into()),
            ("X-Forwarded-Proto".into(), "https".into()),
        ],
        serde_json::to_vec(&json!({ "key": HOST_KEY })).unwrap(),
    )
    .await;
    assert_eq!(login.status, 200);
    assert_eq!(login.json(), json!({ "ok": true }));
    let set_cookie = login.header("set-cookie").expect("Set-Cookie");
    for flag in ["HttpOnly", "SameSite=Strict", "Secure"] {
        assert!(set_cookie.contains(flag), "missing {flag} in {set_cookie}");
    }
    assert!(!set_cookie.contains(HOST_KEY));
    let cookie_pair = set_cookie.split(';').next().unwrap().to_string();

    // Cookie authorizes even through a proxy.
    assert_eq!(
        send_http(
            srv.port,
            "GET",
            "/api/games".to_string(),
            vec![
                ("Cookie".into(), cookie_pair),
                ("X-Forwarded-For".into(), "203.0.113.9".into()),
            ],
            vec![],
        )
        .await
        .status,
        200
    );

    // Bad cookie rejected.
    assert_eq!(
        send_http(
            srv.port,
            "GET",
            "/api/games".to_string(),
            vec![("Cookie".into(), "hexfield_host=nope".into())],
            vec![],
        )
        .await
        .status,
        403
    );

    // Key in query string sets no cookie.
    let qs = send_http(
        srv.port,
        "GET",
        format!("/?host={HOST_KEY}"),
        vec![],
        vec![],
    )
    .await;
    assert_eq!(qs.status, 200);
    assert_eq!(qs.header("set-cookie"), None);

    // Cross-site POST /api/host refused.
    assert_eq!(
        send_http(
            srv.port,
            "POST",
            "/api/host".to_string(),
            vec![
                ("Content-Type".into(), "application/json".into()),
                ("Origin".into(), "https://evil.example".into()),
            ],
            serde_json::to_vec(&json!({ "key": HOST_KEY })).unwrap(),
        )
        .await
        .status,
        403
    );

    // Accounts disabled -> 404 on account routes.
    assert_eq!(
        send_http(srv.port, "GET", "/api/accounts".to_string(), vec![], vec![])
            .await
            .status,
        404
    );

    // Clearing host key disables /api/host login.
    srv.app.set_host_key(None);
    assert_eq!(
        send_http(
            srv.port,
            "POST",
            "/api/host".to_string(),
            vec![("Content-Type".into(), "application/json".into())],
            serde_json::to_vec(&json!({ "key": HOST_KEY })).unwrap(),
        )
        .await
        .status,
        403
    );
}

// ------------------------------------------------------------------ Passkey Accounts & Admin HTTP Lifecycle

#[tokio::test]
async fn accounts_passkey_signup_signin_signout_and_admin_lifecycle() {
    let srv = TestServer::start(ServerConfig {
        accounts: true,
        host_key: Some(HOST_KEY.to_string()),
        ..ServerConfig::default()
    })
    .await;

    let mut admin = TestBrowser::new(srv.port);
    let r = admin
        .call("host", Some(json!({ "key": HOST_KEY })), &[])
        .await;
    assert_eq!(r.status, 200);
    let admin_me = admin.call("me", None, &[]).await.json();
    assert_eq!(admin_me["accounts"], true);
    assert_eq!(admin_me["admin"], true);
    assert_eq!(admin_me["host"], true);

    // Sign up, name normalization, sign out, sign in.
    let mut b = TestBrowser::new(srv.port);
    let mut a = TestAuthenticator::new("localhost");
    assert_eq!(b.call("me", None, &[]).await.json()["user"], Value::Null);
    assert_eq!(
        b.call("new", Some(json!({ "seed": 1 })), &[]).await.json()["error"],
        "sign in to host games"
    );
    assert_eq!(
        b.call("signup-options", Some(json!({ "name": "   " })), &[])
            .await
            .status,
        400
    );
    assert_eq!(b.call("signup-options", None, &[]).await.status, 405);

    let up = b.sign_up("  Ada   Lovelace of London ", &mut a).await;
    assert_eq!(up.status, 200);
    let me = b.call("me", None, &[]).await.json();
    assert_eq!(
        me["user"],
        json!({ "name": "Ada Lovelace o", "host": false })
    );
    assert_eq!(me["host"], false);
    assert_eq!(me["admin"], false);
    assert_eq!(
        b.call("new", Some(json!({ "seed": 1 })), &[]).await.json()["error"],
        "hosting games needs the admin's approval"
    );

    // Duplicate case-insensitive name refused.
    assert_eq!(
        TestBrowser::new(srv.port)
            .call(
                "signup-options",
                Some(json!({ "name": "ADA LOVELACE O" })),
                &[]
            )
            .await
            .status,
        400
    );

    // Same passkey cannot register a second account.
    assert_eq!(
        TestBrowser::new(srv.port)
            .sign_up("Ada again", &mut a)
            .await
            .status,
        400
    );

    // Session cookie tampering logs user out.
    let real_cookie = b.cookies.get("hexfield_session").unwrap().clone();
    assert!(real_cookie.len() >= 40);
    let mut tampered = real_cookie.clone();
    let last = tampered.pop().unwrap();
    tampered.push(if last == 'A' { 'B' } else { 'A' });
    b.cookies.insert("hexfield_session".into(), tampered);
    assert_eq!(b.call("me", None, &[]).await.json()["user"], Value::Null);
    b.cookies.insert("hexfield_session".into(), real_cookie);
    assert_eq!(
        b.call("me", None, &[]).await.json()["user"]["name"],
        "Ada Lovelace o"
    );

    // Sign out & sign back in.
    assert_eq!(b.call("signout", Some(json!({})), &[]).await.status, 200);
    assert_eq!(b.call("me", None, &[]).await.json()["user"], Value::Null);
    assert_eq!(b.sign_in(&mut a).await.status, 200);
    assert_eq!(
        b.call("me", None, &[]).await.json()["user"]["name"],
        "Ada Lovelace o"
    );

    // Security checks on sign-in assertion.
    let opts = b.call("signin-options", Some(json!({})), &[]).await.json();
    let body = a.get(opts["challenge"].as_str().unwrap(), &b.origin);
    assert_eq!(b.call("signin", Some(body.clone()), &[]).await.status, 200);
    // Challenge is single-use.
    assert_eq!(b.call("signin", Some(body), &[]).await.status, 403);
    // Wrong origin -> 400.
    let opts2 = b.call("signin-options", Some(json!({})), &[]).await.json();
    let bad_origin = a.get(opts2["challenge"].as_str().unwrap(), "https://evil.example");
    assert_eq!(b.call("signin", Some(bad_origin), &[]).await.status, 400);
    // Made-up challenge -> 403.
    let fake_ch = a.get(&b64u(b"made up"), &b.origin);
    assert_eq!(b.call("signin", Some(fake_ch), &[]).await.status, 403);
    // Unknown passkey -> 403.
    let opts3 = b.call("signin-options", Some(json!({})), &[]).await.json();
    let mut stranger = TestAuthenticator::new("localhost");
    let unknown = stranger.get(opts3["challenge"].as_str().unwrap(), &b.origin);
    assert_eq!(b.call("signin", Some(unknown), &[]).await.status, 403);
    // Wrong RP ID -> 400.
    let opts4 = b.call("signin-options", Some(json!({})), &[]).await.json();
    let mut other_rp = TestAuthenticator::new("evil.example");
    other_rp.cred_id = a.cred_id.clone();
    other_rp.sk = a.sk.clone();
    let wrong_rp = other_rp.get(opts4["challenge"].as_str().unwrap(), &b.origin);
    assert_eq!(b.call("signin", Some(wrong_rp), &[]).await.status, 400);
    // Forged signature -> 400.
    let opts5 = b.call("signin-options", Some(json!({})), &[]).await.json();
    let mut forged = a.get(opts5["challenge"].as_str().unwrap(), &b.origin);
    forged["signature"] = Value::String(b64u(&stranger.sign(b"something else")));
    assert_eq!(b.call("signin", Some(forged), &[]).await.status, 400);
    // Cloned sign_count -> 403.
    a.count = 1;
    let opts6 = b.call("signin-options", Some(json!({})), &[]).await.json();
    let cloned = a.get(opts6["challenge"].as_str().unwrap(), &b.origin);
    assert_eq!(b.call("signin", Some(cloned), &[]).await.status, 403);
    // Invalid base64 -> 400.
    assert_eq!(
        b.call(
            "signin",
            Some(json!({ "id": "%%", "clientData": "", "authData": "" })),
            &[]
        )
        .await
        .status,
        400
    );

    // Admin list, toggle host, delete account.
    assert_eq!(b.call("accounts", None, &[]).await.status, 403);
    assert_eq!(
        TestBrowser::new(srv.port)
            .call("accounts", None, &[])
            .await
            .status,
        403
    );
    let users = admin.call("accounts", None, &[]).await.json()["users"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(users.len(), 1);
    assert_eq!(users[0]["name"], "Ada Lovelace o");
    assert_eq!(users[0]["host"], false);
    assert!(!users[0]["seen"].is_null());
    let uid = users[0]["id"].as_str().unwrap().to_string();

    assert_eq!(
        admin
            .call(
                "accounts",
                Some(json!({ "id": "nobody", "host": true })),
                &[]
            )
            .await
            .status,
        400
    );
    let toggled = admin
        .call("accounts", Some(json!({ "id": uid, "host": true })), &[])
        .await;
    assert_eq!(toggled.status, 200);
    assert_eq!(toggled.json()["users"][0]["host"], true);
    assert_eq!(b.call("me", None, &[]).await.json()["host"], true);
    assert_eq!(b.call("games", None, &[]).await.status, 200);

    // Revoking host blocks /api/games.
    admin
        .call("accounts", Some(json!({ "id": uid, "host": false })), &[])
        .await;
    assert_eq!(b.call("games", None, &[]).await.status, 403);

    // Create a file in user's games directory to confirm delete cleans disk too.
    let user_games_dir = srv.app.home_dir.join("games").join("users").join(&uid);
    fs::create_dir_all(&user_games_dir).unwrap();
    fs::write(user_games_dir.join("dummy.txt"), b"x").unwrap();

    let deleted = admin
        .call("accounts", Some(json!({ "id": uid, "delete": true })), &[])
        .await;
    assert_eq!(deleted.status, 200);
    assert_eq!(deleted.json()["users"], json!([]));
    assert!(!user_games_dir.exists());
    assert_eq!(b.call("me", None, &[]).await.json()["user"], Value::Null);
    assert_eq!(b.sign_in(&mut a).await.status, 403);
    assert_eq!(
        admin
            .call("accounts", Some(json!({ "id": uid, "delete": true })), &[])
            .await
            .status,
        400
    );
}

#[tokio::test]
async fn signup_rate_limit_failed_attempts_free_and_challenge_cap() {
    let srv = TestServer::start(ServerConfig {
        accounts: true,
        host_key: Some(HOST_KEY.to_string()),
        ..ServerConfig::default()
    })
    .await;

    // Failed signups spend no signup allowance.
    let mut b = TestBrowser::new(srv.port);
    let mut a = TestAuthenticator::new("localhost");
    for _ in 0..(SIGNUP_BURST as usize + 2) {
        let opts = b
            .call("signup-options", Some(json!({ "name": "Ada" })), &[])
            .await
            .json();
        let bad = a.create(opts["challenge"].as_str().unwrap(), "https://evil.example");
        assert_eq!(b.call("signup", Some(bad), &[]).await.status, 400);
    }
    assert_eq!(b.sign_up("Ada", &mut a).await.status, 200);

    // Remaining SIGNUP_BURST - 1 succeed, next gets 429.
    for i in 1..(SIGNUP_BURST as usize) {
        let mut bx = TestBrowser::new(srv.port);
        let mut ax = TestAuthenticator::new("localhost");
        assert_eq!(bx.sign_up(&format!("P{i}"), &mut ax).await.status, 200);
    }
    let mut over = TestBrowser::new(srv.port);
    let mut over_a = TestAuthenticator::new("localhost");
    assert_eq!(over.sign_up("TooMany", &mut over_a).await.status, 429);

    // Per-IP challenge cap (MAX_CHALLENGES_EACH = 20).
    srv.app.challenges.clear();
    let mut c = TestBrowser::new(srv.port);
    for _ in 0..passkey::MAX_CHALLENGES_EACH {
        assert_eq!(
            c.call("signin-options", Some(json!({})), &[]).await.status,
            200
        );
    }
    assert_eq!(
        c.call("signin-options", Some(json!({})), &[]).await.status,
        403
    );
    // A different client IP can still obtain a challenge.
    assert_eq!(
        c.call(
            "signin-options",
            Some(json!({})),
            &[("X-Forwarded-For", "198.51.100.1")]
        )
        .await
        .status,
        200
    );
}

// ------------------------------------------------------------------ Binary CLI, --healthcheck, --backup

#[tokio::test]
async fn binary_version_healthcheck_backup_and_cli_guards() {
    let bin = env!("CARGO_BIN_EXE_hexfield-web");

    // --version
    let ver = Command::new(bin)
        .arg("--version")
        .output()
        .expect("version");
    assert!(ver.status.success());
    assert_eq!(
        String::from_utf8_lossy(&ver.stdout).trim(),
        format!("hexfield {}", hexfield::VERSION)
    );

    // --healthcheck against live server (exits 0) and closed port (exits 1).
    let srv = TestServer::start(ServerConfig::default()).await;
    let hc_ok = tokio::task::spawn_blocking({
        let port = srv.port;
        move || {
            Command::new(bin)
                .args(["--healthcheck", "--port", &port.to_string()])
                .output()
                .expect("healthcheck")
        }
    })
    .await
    .unwrap();
    assert!(hc_ok.status.success(), "healthcheck should exit 0");

    // Pick an unused port by binding and immediately dropping a listener.
    let closed_port = {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        l.local_addr().unwrap().port()
    };
    let hc_fail = Command::new(bin)
        .args(["--healthcheck", "--port", &closed_port.to_string()])
        .output()
        .expect("healthcheck fail");
    assert!(!hc_fail.status.success(), "healthcheck should exit 1");

    // --backup SOURCE DEST
    let src = TempDir::new("backup-src");
    let dst = TempDir::new("backup-dst");
    fs::write(src.path.join("sample.json"), b"{}").unwrap();
    let bk = Command::new(bin)
        .arg("--backup")
        .arg(&src.path)
        .arg(&dst.path)
        .output()
        .expect("backup");
    assert!(
        bk.status.success(),
        "backup stderr: {}",
        String::from_utf8_lossy(&bk.stderr)
    );
    let out = String::from_utf8_lossy(&bk.stdout);
    assert!(out.starts_with("backed up to "), "stdout: {out}");
    let created = PathBuf::from(out.trim_start_matches("backed up to ").trim());
    assert!(created.is_file());

    // CLI guard: short --host-key rejected.
    let short_key = Command::new(bin)
        .env_remove("HEXFIELD_HOST_KEY")
        .args(["--host-key", "short", "--no-browser", "--no-save"])
        .output()
        .expect("short key");
    assert!(!short_key.status.success());
    assert!(String::from_utf8_lossy(&short_key.stderr).contains("at least"));

    // CLI guard: --accounts without host key rejected.
    let no_key = Command::new(bin)
        .env_remove("HEXFIELD_HOST_KEY")
        .args(["--accounts", "--no-browser", "--no-save", "--port", "0"])
        .output()
        .expect("accounts without key");
    assert!(!no_key.status.success());

    // CLI guard: port already taken exits 1 with "can't listen".
    let taken = Command::new(bin)
        .env_remove("HEXFIELD_HOST_KEY")
        .args(["--port", &srv.port.to_string(), "--no-browser", "--no-save"])
        .output()
        .expect("port taken");
    assert_eq!(taken.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&taken.stderr).contains("can't listen"));
}

// ================================================================== Part 2: Game Sessions & Full API Parity

use hexfield::ai::AIPlayer;
use hexfield::game::{Action, Phase};
use hexfield::match_runner::public_reason;
use hexfield::rng::{PyRandom, Seed};
use hexfield::store;
use hexfield::web::server::{MAX_LIVE_EACH, MAX_WAITS_EACH};
use hexfield::web::session::{
    NewGameOptions, OFFER_SECONDS, Replay, TakebackState, TradeOfferState, WebGame,
};
use std::collections::BTreeMap;

async fn api_call(
    port: u16,
    route: &str,
    body: Option<Value>,
    seat_token: Option<&str>,
    extra: &[(&str, &str)],
) -> (u16, Value) {
    let mut headers: Vec<(String, String)> = extra
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    if let Some(tok) = seat_token {
        headers.push(("Authorization".to_string(), format!("Bearer {tok}")));
    }
    let (method, raw_body) = match body {
        Some(v) => {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
            ("POST", serde_json::to_vec(&v).unwrap())
        }
        None => ("GET", Vec::new()),
    };
    let resp = send_http(port, method, format!("/api/{route}"), headers, raw_body).await;
    (resp.status, resp.json())
}

fn play_until_sync<F>(g: &WebGame, mut stop: F, limit: usize)
where
    F: FnMut(&hexfield::web::session::WebGameInner) -> bool,
{
    let mut rng = {
        let guard = g.lock();
        PyRandom::from_seed(&guard.table.seed)
    };
    for _ in 0..limit {
        let mut guard = g.lock();
        if stop(&guard) || guard.table.s.phase == Phase::Over {
            return;
        }
        let waiting = guard.table.waiting_on();
        let pending_human = guard.table.offer.as_ref().and_then(|o| {
            guard
                .table
                .humans
                .iter()
                .copied()
                .find(|h| matches!(o.answers.get(h), Some(None)))
        });
        if let Some(h) = pending_human {
            let accept = rng.random() < 0.5;
            guard.respond(accept, Some(h), None).expect("respond");
            continue;
        }
        if waiting.is_empty() {
            guard.step(None);
            continue;
        }
        let h = waiting[0];
        if guard.table.s.phase == Phase::Discard {
            let mut k = guard.table.s.discards[&h];
            let mut c = [0i32; 5];
            for r in 0..5 {
                let t = k.min(guard.table.s.hands[h][r]);
                c[r] = t;
                k -= t;
            }
            guard
                .act(Some(&json!(["discard", c])), Some(h))
                .expect("discard");
            continue;
        }
        let acts = guard.table.s.legal_actions(true);
        let a = if acts.contains(&Action::End) && rng.random() < 0.5 {
            Action::End
        } else {
            rng.choice(&acts).clone()
        };
        guard.act(Some(&a.to_json_value()), Some(h)).expect("act");
    }
    panic!("game did not reach stop condition within {limit} steps");
}

async fn play_full_game_http(srv: &TestServer, seed: u64, opponents: usize) {
    let (code, mut st) = api_call(
        srv.port,
        "new",
        Some(json!({ "opponents": opponents, "level": "medium", "seed": seed })),
        None,
        &[],
    )
    .await;
    assert_eq!(code, 200);
    assert!(st.get("board").is_some());
    assert_eq!(st["board"]["vertices"].as_array().unwrap().len(), 54);

    let game = srv.app.game().expect("active game");
    let mut pilot = {
        let guard = game.lock();
        AIPlayer::new(
            Arc::clone(&guard.table.s.board),
            "medium",
            Some(&Seed::from_u64(seed)),
            "balanced",
            None,
        )
        .unwrap()
    };
    let mut rnd = PyRandom::from_seed(&Seed::from_u64(seed));
    let mut undos = 0usize;

    for _ in 0..6000 {
        if st["phase"] == "game_over" {
            break;
        }
        if !st["pending_offer"].is_null() {
            let accept = rnd.random() < 0.5;
            let (c, next) = api_call(
                srv.port,
                "respond",
                Some(json!({ "accept": accept })),
                None,
                &[],
            )
            .await;
            assert_eq!(c, 200);
            st = next;
            continue;
        }
        if st["actor"] != st["human"] {
            let (c, next) = api_call(srv.port, "step", Some(json!({})), None, &[]).await;
            assert_eq!(c, 200);
            st = next;
            continue;
        }
        let x = rnd.random();
        if x < 0.02 {
            let (c, h) = api_call(srv.port, "hint", None, None, &[]).await;
            assert_eq!(c, 200);
            assert!(h["hint"].get("options").is_some());
            continue;
        }
        if x < 0.03 && undos < 5 && st["can_undo"].as_bool().unwrap_or(false) {
            undos += 1;
            let (c, next) = api_call(srv.port, "undo", Some(json!({})), None, &[]).await;
            assert_eq!(c, 200);
            st = next;
            continue;
        }
        if x < 0.04 && st["phase"] == "main" && st["hand"][0].as_i64().unwrap_or(0) > 0 {
            let (c, res) = api_call(
                srv.port,
                "offer",
                Some(json!({ "give": [1, 0, 0, 0, 0], "get": [0, 0, 0, 0, 1] })),
                None,
                &[],
            )
            .await;
            assert_eq!(c, 200);
            if let Some(q) = res["my_offer"]["accepted"]
                .as_array()
                .and_then(|a| a.first())
                .and_then(Value::as_u64)
            {
                let (c2, next) = api_call(
                    srv.port,
                    "act",
                    Some(json!({ "action": ["trade", q, [1, 0, 0, 0, 0], [0, 0, 0, 0, 1]] })),
                    None,
                    &[],
                )
                .await;
                assert_eq!(c2, 200, "trade failed: {next}");
                st = next;
            }
            continue;
        }
        let action_json = {
            let guard = game.lock();
            let (dec, _) = pilot.decide(&guard.table.s);
            match dec {
                hexfield::ai::Decision::Propose { .. } => Action::End.to_json_value(),
                hexfield::ai::Decision::Action(a) => a.to_json_value(),
            }
        };
        let (c, next) = api_call(
            srv.port,
            "act",
            Some(json!({ "action": action_json })),
            None,
            &[],
        )
        .await;
        assert_eq!(c, 200, "act {action_json} failed: {next}");
        st = next;
    }

    assert_eq!(st["phase"], "game_over");
    let sm = st.get("summary").expect("summary on game_over");
    let hist = sm["fame_history"].as_array().expect("fame_history array");
    assert!(hist.len() >= 2, "expected multi-point fame_history");
    assert_eq!(
        hist[0].as_array().unwrap().len(),
        st["n"].as_u64().unwrap() as usize
    );
    assert!(sm["awards"].is_array());
    assert_eq!(
        sm["dice_luck"].as_array().unwrap().len(),
        st["n"].as_u64().unwrap() as usize
    );
    let (dc, dst) = api_call(srv.port, "dice", None, None, &[]).await;
    assert_eq!(dc, 200);
    assert_eq!(
        dst["dice_luck"].as_array().unwrap().len(),
        st["n"].as_u64().unwrap() as usize
    );
    assert!(st.get("hands").is_none());

    let game_clone = Arc::clone(&game);
    tokio::task::spawn_blocking(move || game_clone.join_reviews())
        .await
        .unwrap();
    let (_, final_st) = api_call(srv.port, "state", None, None, &[]).await;
    assert!(!final_st["reviews"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn full_games_over_http_and_malformed_inputs() {
    let srv = TestServer::start(ServerConfig::default()).await;

    play_full_game_http(&srv, 3, 2).await;
    play_full_game_http(&srv, 4, 3).await;

    // Illegal action and hidden opponent hands.
    let (c, st) = api_call(
        srv.port,
        "new",
        Some(json!({ "opponents": 2, "seed": 9, "seat": 1 })),
        None,
        &[],
    )
    .await;
    assert_eq!(c, 200);
    assert_eq!(st["human"], 0);
    let (bad_c, _) = api_call(
        srv.port,
        "act",
        Some(json!({ "action": ["town", 0] })),
        None,
        &[],
    )
    .await;
    assert_eq!(bad_c, 400);
    for p in st["players"].as_array().unwrap() {
        assert!(p.get("hand").is_none());
    }

    // Malformed actions, offers, new, and query params rejected cleanly with 400.
    let (_, st2) = api_call(
        srv.port,
        "new",
        Some(json!({ "opponents": 2, "seed": 5, "seat": 1 })),
        None,
        &[],
    )
    .await;
    for action in [
        json!(["end", 1]),
        json!(["settle"]),
        json!(["discard"]),
        json!(["trade", 1]),
        json!(["trail", "x"]),
        json!(["discard", 5]),
        json!(["discard", [0, 0, 0, 0, 0, 4]]),
        json!(["roll", 7]),
        json!("x"),
        Value::Null,
    ] {
        let (code, _) = api_call(
            srv.port,
            "act",
            Some(json!({ "action": action })),
            None,
            &[],
        )
        .await;
        assert_eq!(code, 400, "malformed action {action}");
    }
    for (give, get) in [
        (json!([1]), json!([0, 0, 0, 0, 1])),
        (json!(5), json!(5)),
        (json!([1, 0, 0, 0, 0]), json!([0, 0, 0, 0, 0, 1])),
    ] {
        let (code, _) = api_call(
            srv.port,
            "offer",
            Some(json!({ "give": give, "get": get })),
            None,
            &[],
        )
        .await;
        assert_eq!(code, 400);
    }
    assert_eq!(
        api_call(
            srv.port,
            "new",
            Some(json!({ "opponents": "x" })),
            None,
            &[]
        )
        .await
        .0,
        400
    );
    assert_eq!(
        api_call(srv.port, "state?since=abc", None, None, &[])
            .await
            .0,
        400
    );
    assert_eq!(st2["phase"], "setup_village");
}

#[test]
fn session_rules_reviews_offers_counters_mute_takeback_replay_and_six_players() {
    let tmp = TempDir::new("session-unit");

    // 1. Discard needs 5 counts.
    {
        let g = WebGame::new(NewGameOptions {
            opponents: 2,
            level: "easy".into(),
            seed: Some(Seed::from_u64(11)),
            seat: Some(1),
            persist: false,
            home_dir: tmp.path.clone(),
            ..Default::default()
        })
        .unwrap();
        {
            let mut guard = g.lock();
            guard.table.s.phase = Phase::Discard;
            guard.table.s.hands[0] = [2, 2, 2, 2, 0];
            guard.table.s.discards.insert(0, 4);
            assert!(
                guard
                    .act(Some(&json!(["discard", [0, 0, 0, 0, 0, 4]])), None)
                    .is_err()
            );
            guard
                .act(Some(&json!(["discard", [1, 1, 1, 1, 0]])), None)
                .unwrap();
            assert_eq!(guard.table.s.hands[0], [1, 1, 1, 1, 0]);
        }
        g.close();
    }

    // 2. Undo keeps earlier reviews.
    {
        let g = WebGame::new(NewGameOptions {
            opponents: 2,
            level: "easy".into(),
            seed: Some(Seed::from_u64(12)),
            seat: Some(1),
            persist: false,
            home_dir: tmp.path.clone(),
            ..Default::default()
        })
        .unwrap();
        for _ in 0..4 {
            loop {
                let mut guard = g.lock();
                if guard.table.s.actor() == guard.table.human {
                    let first = guard.table.s.legal_actions(true)[0].to_json_value();
                    guard.act(Some(&first), None).unwrap();
                    break;
                }
                guard.step(None);
            }
        }
        g.join_reviews();
        assert_eq!(g.lock().table.rec.reviews.len(), 4);
        g.lock().undo(None).unwrap();
        g.join_reviews();
        assert_eq!(g.lock().table.rec.reviews.len(), 3);
        g.close();
    }

    // 3. Bot answers and plans stay hidden.
    {
        let g = WebGame::new(NewGameOptions {
            opponents: 2,
            level: "easy".into(),
            seed: Some(Seed::from_u64(13)),
            seat: Some(1),
            persist: false,
            home_dir: tmp.path.clone(),
            ..Default::default()
        })
        .unwrap();
        {
            let mut guard = g.lock();
            let mut answers = BTreeMap::new();
            answers.insert(0, None);
            answers.insert(2, Some(true));
            guard.table.offer = Some(TradeOfferState {
                from: 1,
                give: [1, 0, 0, 0, 0],
                get: [0, 1, 0, 0, 0],
                answers,
                counters: BTreeMap::new(),
                tries: BTreeMap::new(),
                notes: BTreeMap::new(),
                bot: true,
                due: None,
            });
            let v = guard.view(None, 0, false);
            assert!(v["pending_offer"].get("answers").is_none());
        }
        assert_eq!(
            public_reason("plan: buy venture -> play Ranger  (eval +0.40)"),
            "plan: buy venture  (eval +0.40)"
        );
        g.close();
    }

    // 4. Playtest view details, hints, offer refusal reasons, undo label, and geometry.
    {
        let g = WebGame::new(NewGameOptions {
            opponents: 3,
            level: "medium".into(),
            seed: Some(Seed::from_u64(31)),
            seat: Some(1),
            name: "Tester".into(),
            persist: false,
            home_dir: tmp.path.clone(),
            ..Default::default()
        })
        .unwrap();
        {
            let mut guard = g.lock();
            let geo = &guard.table.geometry;
            let radius = geo["radius"].as_f64().unwrap();
            let verts = geo["vertices"].as_array().unwrap();
            for e in geo["edges"].as_array().unwrap() {
                let a = e[0].as_u64().unwrap() as usize;
                let b = e[1].as_u64().unwrap() as usize;
                let dx = verts[a]["x"].as_f64().unwrap() - verts[b]["x"].as_f64().unwrap();
                let dy = verts[a]["y"].as_f64().unwrap() - verts[b]["y"].as_f64().unwrap();
                let d = (dx * dx + dy * dy).sqrt();
                assert!((d - radius).abs() < 0.1, "edge distance {d} vs {radius}");
            }
            while guard.table.s.phase.is_setup() {
                if guard.table.s.actor() == guard.table.human {
                    let first = guard.table.s.legal_actions(true)[0].to_json_value();
                    guard.act(Some(&first), None).unwrap();
                } else {
                    guard.step(None);
                }
            }
            let v = guard.view(None, 0, false);
            assert_eq!(v["round"], 1);
            assert_eq!(v["tracker"].as_array().unwrap().len(), 5);
            let msgs: Vec<&str> = v["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["msg"].as_str().unwrap())
                .collect();
            assert!(!msgs.iter().any(|m| m.contains("Tester")));
            assert!(msgs.iter().any(|m| m.starts_with("You build")));

            guard.table.s.phase = Phase::Main;
            guard.table.s.hands[0] = [4, 1, 0, 2, 2];
            let hint = guard.table.hint(None).unwrap();
            let opts = hint["options"].as_array().unwrap();
            let texts: Vec<&str> = opts.iter().map(|o| o["text"].as_str().unwrap()).collect();
            let unique: std::collections::HashSet<&str> = texts.iter().copied().collect();
            assert_eq!(texts.len(), unique.len());
            let multi: Vec<&Value> = opts
                .iter()
                .filter(|o| o["steps"].as_array().unwrap().len() > 1)
                .collect();
            assert!(!multi.is_empty());
            assert_eq!(multi[0]["steps"][0][0], "bank");
            let last_step = multi[0]["steps"].as_array().unwrap().last().unwrap()[0]
                .as_str()
                .unwrap();
            assert!(["town", "settle", "trail", "buy_venture"].contains(&last_step));

            guard.table.s.hands[1] = [0, 0, 0, 0, 0];
            let my_offer = guard
                .make_offer(
                    Some(&json!([1, 0, 0, 0, 0])),
                    Some(&json!([0, 0, 0, 0, 1])),
                    None,
                )
                .unwrap();
            let replies = my_offer["replies"].as_array().unwrap();
            assert!(
                replies
                    .iter()
                    .filter(|r| r["ok"] == false)
                    .all(|r| r["why"].as_str().is_some_and(|w| !w.is_empty()))
            );
            let r1 = replies.iter().find(|r| r["p"] == 1).unwrap();
            assert_eq!(r1["why"], "not interested");

            guard.act(Some(&json!(["end"])), None).unwrap();
            assert_eq!(guard.undo(None).unwrap().as_deref(), Some("end turn"));

            // Forced roll without a playable Ranger does not push an undo checkpoint: Undo
            // rewinds past bot turns and the roll straight back to the human's last real action.
            let hist_before = guard.table.history.len();
            guard.act(Some(&json!(["end"])), None).unwrap();
            assert_eq!(guard.table.history.len(), hist_before + 1);
        }
        play_until_sync(
            &g,
            |inner| {
                inner.table.s.actor() == inner.table.human && inner.table.s.phase == Phase::PreRoll
            },
            500,
        );
        {
            let mut guard = g.lock();
            assert_eq!(guard.table.s.phase, Phase::PreRoll);
            let hist_pre_roll = guard.table.history.len();
            let last_label = guard.table.history.last().unwrap().label.clone();
            guard.act(Some(&json!(["roll"])), None).unwrap();
            assert_eq!(
                guard.table.history.len(),
                hist_pre_roll,
                "a forced roll without a playable ranger must not create a fake undo checkpoint"
            );
            assert_eq!(
                guard.undo(None).unwrap().as_deref(),
                Some(last_label.as_str())
            );
        }
        g.close();
    }

    // 5. Saved game resumes with undo history & branching & Replay steps both ways.
    {
        let g = WebGame::new(NewGameOptions {
            opponents: 2,
            level: "easy".into(),
            seed: Some(Seed::from_u64(21)),
            seat: Some(1),
            persist: true,
            home_dir: tmp.path.clone(),
            ..Default::default()
        })
        .unwrap();
        play_until_sync(&g, |inner| inner.table.s.turn >= 6, 4000);
        g.join_reviews();
        g.lock().save(true);

        let before = g.lock().view(None, 0, false);
        let orig_tokens = g.lock().tokens.clone();
        let orig_hist_len = g.lock().table.history.len();
        let gid = g.gid.clone();

        let r = WebGame::resume_in(&tmp.path, &gid, None, true, "").unwrap();
        let after = r.lock().view(None, 0, false);
        for key in [
            "phase", "turn", "hand", "v_owner", "e_owner", "bank", "bandit", "ev_total", "can_undo",
        ] {
            assert_eq!(before[key], after[key], "mismatch on {key}");
        }
        assert_eq!(r.lock().tokens, orig_tokens);
        assert_eq!(r.lock().table.history.len(), orig_hist_len);
        let entries_before = r.lock().table.rec.entries.len();
        r.lock().undo(None).unwrap();
        assert!(r.lock().table.rec.entries.len() < entries_before);
        // Re-save `g` so the branch/replay checks below operate on `g`'s intact saved record.
        g.lock().save(true);

        // Branching.
        let steps = g.lock().table.rec.steps();
        let cut = steps[steps.len() / 2];
        let b = WebGame::resume_in(&tmp.path, &gid, Some(cut), true, "").unwrap();
        assert_ne!(b.gid, gid);
        assert_eq!(b.lock().table.rec.entries.len(), cut);
        assert_eq!(b.lock().table.rec.meta["branched_from"], gid);
        let orig_turn = g.lock().table.s.turn;
        play_until_sync(&b, |inner| inner.table.s.turn > orig_turn, 4000);
        assert_eq!(
            store::load_in(&tmp.path, &gid, "").unwrap().0.entries.len(),
            g.lock().table.rec.entries.len()
        );

        // Replay steps both ways.
        let rp = Replay::open_in(&tmp.path, &gid, "").unwrap();
        let total = rp.lock().total;
        assert_eq!(total, steps.len());
        let rec_clone = g.lock().table.rec.clone();
        for k_raw in [0, 1, 7, total, 3, total.saturating_sub(1), 45, 2] {
            let k = k_raw.min(total);
            let mut rguard = rp.lock();
            rguard.seek(k as i64);
            let cut_idx = if k < steps.len() {
                steps[k]
            } else {
                rec_clone.entries.len()
            };
            let ref_s = rec_clone.replay(Some(cut_idx)).unwrap();
            assert_eq!(rguard.table.s.phase, ref_s.phase);
            assert_eq!(rguard.table.s.turn, ref_s.turn);
            assert_eq!(rguard.table.s.v_owner, ref_s.v_owner);
            assert_eq!(rguard.table.s.e_owner, ref_s.e_owner);
            assert_eq!(rguard.table.s.hands, ref_s.hands);
            assert_eq!(rguard.table.s.bandit, ref_s.bandit);
        }
        {
            let mut rguard = rp.lock();
            let v = rguard.view(None, 0, false);
            assert_eq!(v["legal"], json!({}));
            assert_eq!(v["can_undo"], false);
            let marks = v["replay"]["marks"].as_array().unwrap();
            assert!(!marks.is_empty());
            assert!(marks.iter().any(|m| !m["verdict"].is_null()));
            assert!(v["players"][1].get("hand").is_none());
            let rev_v = rguard.view(None, 0, true);
            assert_eq!(rev_v["players"][1]["hand"], json!(rguard.table.s.hands[1]));
            let first_k = marks[0]["k"].as_i64().unwrap();
            rguard.seek(first_k);
            assert!(
                !rguard.hint_here(None).unwrap()["options"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
        }

        g.close();
        r.close();
        b.close();
    }

    // 6. Hotseat privacy & undo without vote.
    {
        let g = WebGame::new(NewGameOptions {
            opponents: 1,
            level: "easy".into(),
            seed: Some(Seed::from_u64(24)),
            humans: Some(vec!["Ann".into(), "Bo".into()]),
            mode: "hotseat".into(),
            persist: false,
            home_dir: tmp.path.clone(),
            ..Default::default()
        })
        .unwrap();
        let (a, b) = {
            let guard = g.lock();
            assert_eq!(guard.table.humans.len(), 2);
            assert_eq!(guard.tokens.len(), 2);
            (guard.table.humans[0], guard.table.humans[1])
        };
        play_until_sync(
            &g,
            |inner| {
                inner.table.s.turn >= 3
                    && inner.table.s.phase == Phase::Main
                    && inner.table.humans.contains(&inner.table.s.actor())
            },
            4000,
        );
        {
            let mut guard = g.lock();
            let va = guard.view(Some(a), 0, false);
            let vb = guard.view(Some(b), 0, false);
            assert_eq!(va["hand"], json!(guard.table.s.hands[a]));
            assert_eq!(vb["hand"], json!(guard.table.s.hands[b]));
            let me = guard.table.s.actor();
            let other = if me == a { b } else { a };
            let first_a = guard.table.s.legal_actions(true)[0].to_json_value();
            assert!(guard.act(Some(&first_a), Some(other)).is_err());

            let before_turn = guard.table.s.turn;
            guard.act(Some(&json!(["end"])), Some(me)).unwrap();
            assert_eq!(guard.view(Some(me), 0, false)["can_undo"], true);
            assert_eq!(guard.view(Some(other), 0, false)["can_undo"], false);
            assert!(guard.undo(Some(other)).is_err());
            assert_eq!(guard.undo(Some(me)).unwrap().as_deref(), Some("end turn"));
            assert!(guard.table.takeback.is_none());
            assert_eq!(guard.table.s.turn, before_turn);
            assert_eq!(guard.table.epoch, 1);
        }
        g.close();
    }

    // 7. Online take-back needs everyone + persistence across restart + second-person label.
    {
        let g = WebGame::new(NewGameOptions {
            opponents: 1,
            level: "easy".into(),
            seed: Some(Seed::from_u64(26)),
            humans: Some(vec!["Ann".into(), "Bo".into(), "Cy".into()]),
            mode: "online".into(),
            persist: false,
            home_dir: tmp.path.clone(),
            ..Default::default()
        })
        .unwrap();
        g.lock().table.open.clear();
        play_until_sync(
            &g,
            |inner| {
                inner.table.s.turn >= 4
                    && inner.table.s.phase == Phase::Main
                    && inner.table.humans.contains(&inner.table.s.actor())
            },
            4000,
        );
        {
            let mut guard = g.lock();
            let me = guard.table.s.actor();
            let others: Vec<usize> = guard
                .table
                .humans
                .iter()
                .copied()
                .filter(|&q| q != me)
                .collect();
            let (x, y) = (others[0], others[1]);
            guard.act(Some(&json!(["end"])), Some(me)).unwrap();
            let after_turn = guard.table.s.turn;
            assert_eq!(guard.undo(Some(me)).unwrap(), None);
            assert_eq!(guard.table.s.turn, after_turn);
            assert_eq!(guard.view(Some(x), 0, false)["takeback"]["mine"], true);
            assert_eq!(guard.view(Some(me), 0, false)["takeback"]["mine"], false);
            assert_eq!(guard.view(Some(me), 0, false)["can_undo"], false);
            let v0 = guard.table.version;
            guard.step(None);
            assert_eq!(guard.table.version, v0);
            assert!(guard.answer_takeback(true, Some(me)).is_err());
            guard.answer_takeback(true, Some(x)).unwrap();
            assert!(guard.answer_takeback(true, Some(x)).is_err());
            guard.answer_takeback(false, Some(y)).unwrap();
            assert!(guard.table.takeback.is_none());
            assert_eq!(
                guard.view(Some(me), 0, false)["takeback_result"]["ok"],
                false
            );
            assert_eq!(guard.view(Some(me), 0, false)["can_undo"], false);
            assert!(guard.undo(Some(me)).is_err());
        }
        play_until_sync(
            &g,
            |inner| {
                inner.table.s.phase == Phase::Main
                    && inner.table.humans.contains(&inner.table.s.actor())
            },
            4000,
        );
        {
            let mut guard = g.lock();
            let me = guard.table.s.actor();
            let others: Vec<usize> = guard
                .table
                .humans
                .iter()
                .copied()
                .filter(|&q| q != me)
                .collect();
            let (x, y) = (others[0], others[1]);
            let before_turn = guard.table.s.turn;
            guard.act(Some(&json!(["end"])), Some(me)).unwrap();
            guard.undo(Some(me)).unwrap();
            guard.answer_takeback(true, Some(x)).unwrap();
            guard.answer_takeback(true, Some(y)).unwrap();
            assert!(guard.table.takeback.is_none());
            assert_eq!(guard.table.s.turn, before_turn);
            assert_eq!(guard.table.s.actor(), me);
            // Withdrawal by asker.
            guard.act(Some(&json!(["end"])), Some(me)).unwrap();
            guard.undo(Some(me)).unwrap();
            guard.answer_takeback(false, Some(me)).unwrap();
            assert!(guard.table.takeback.is_none());
            assert_eq!(guard.view(Some(x), 0, false)["takeback_result"]["by"], me);
        }
        g.close();

        // Persist mute + pending takeback across restart.
        let g2 = WebGame::new(NewGameOptions {
            opponents: 1,
            level: "easy".into(),
            seed: Some(Seed::from_u64(26)),
            humans: Some(vec!["Ann".into(), "Bo".into()]),
            mode: "online".into(),
            persist: true,
            home_dir: tmp.path.clone(),
            ..Default::default()
        })
        .unwrap();
        g2.lock().table.open.clear();
        play_until_sync(
            &g2,
            |inner| {
                inner.table.s.turn >= 4
                    && inner.table.s.phase == Phase::Main
                    && inner.table.humans.contains(&inner.table.s.actor())
            },
            4000,
        );
        let (me, other, gid2) = {
            let mut guard = g2.lock();
            let me = guard.table.s.actor();
            let other = guard
                .table
                .humans
                .iter()
                .copied()
                .find(|&q| q != me)
                .unwrap();
            guard.mute_offers(other, true);
            guard.act(Some(&json!(["end"])), Some(me)).unwrap();
            guard.undo(Some(me)).unwrap();
            (me, other, g2.gid.clone())
        };
        g2.close();
        let r2 = WebGame::resume_in(&tmp.path, &gid2, None, true, "").unwrap();
        {
            let mut guard = r2.lock();
            assert_eq!(guard.view(Some(other), 0, false)["mute_offers"], true);
            assert_eq!(guard.view(Some(me), 0, false)["mute_offers"], false);
            assert_eq!(guard.view(Some(other), 0, false)["takeback"]["mine"], true);
            guard.answer_takeback(true, Some(other)).unwrap();
            assert!(guard.table.takeback.is_none());
            assert_eq!(guard.table.s.actor(), me);
        }
        r2.close();
    }

    // 8. Human-to-human offers + counters, online offer expiry, muting bot offers, redo review id, second-person takeback label.
    {
        for (mode, lapses) in [("online", true), ("hotseat", false)] {
            let g = WebGame::new(NewGameOptions {
                opponents: 1,
                level: "easy".into(),
                seed: Some(Seed::from_u64(25)),
                humans: Some(vec!["Ann".into(), "Bo".into()]),
                mode: mode.into(),
                persist: false,
                home_dir: tmp.path.clone(),
                ..Default::default()
            })
            .unwrap();
            {
                let mut guard = g.lock();
                guard.table.open.clear();
                let (a, b) = (guard.table.humans[0], guard.table.humans[1]);
                guard.table.s.phase = Phase::Main;
                guard.table.s.current = a;
                guard.table.s.turn = 3;
                guard.table.s.hands[a] = [2, 0, 0, 0, 0];
                guard.table.s.hands[b] = [0, 0, 0, 0, 2];
                guard
                    .make_offer(
                        Some(&json!([1, 0, 0, 0, 0])),
                        Some(&json!([0, 0, 0, 0, 1])),
                        Some(a),
                    )
                    .unwrap();
                assert!(!guard.expire_offer(None));
                let future = guard
                    .table
                    .offer
                    .as_ref()
                    .and_then(|o| o.due)
                    .unwrap_or(0.0)
                    + OFFER_SECONDS
                    + 1.0;
                assert_eq!(guard.expire_offer(Some(future)), lapses, "mode {mode}");
            }
            g.close();
        }

        // Human-to-human counter-offer.
        let g = WebGame::new(NewGameOptions {
            opponents: 1,
            level: "easy".into(),
            seed: Some(Seed::from_u64(25)),
            humans: Some(vec!["Ann".into(), "Bo".into()]),
            mode: "hotseat".into(),
            persist: false,
            home_dir: tmp.path.clone(),
            ..Default::default()
        })
        .unwrap();
        {
            let mut guard = g.lock();
            let (a, b) = (guard.table.humans[0], guard.table.humans[1]);
            guard.table.s.phase = Phase::Main;
            guard.table.s.current = a;
            guard.table.s.turn = 3;
            guard.table.s.hands[a] = [2, 0, 0, 0, 0];
            guard.table.s.hands[b] = [0, 0, 0, 0, 2];
            guard
                .make_offer(
                    Some(&json!([1, 0, 0, 0, 0])),
                    Some(&json!([0, 0, 0, 0, 1])),
                    Some(a),
                )
                .unwrap();
            assert!(
                guard
                    .act(
                        Some(&json!(["trade", b, [1, 0, 0, 0, 0], [0, 0, 0, 0, 1]])),
                        Some(a)
                    )
                    .is_err()
            );
            guard
                .respond(
                    false,
                    Some(b),
                    Some(&json!({ "give": [2, 0, 0, 0, 0], "get": [0, 0, 0, 0, 1] })),
                )
                .unwrap();
            guard
                .act(
                    Some(&json!(["trade", b, [2, 0, 0, 0, 0], [0, 0, 0, 0, 1]])),
                    Some(a),
                )
                .unwrap();
            assert_eq!(guard.table.s.hands[a], [0, 0, 0, 0, 1]);
            assert_eq!(guard.table.s.hands[b], [2, 0, 0, 0, 1]);
            assert!(guard.table.offer.is_none());
        }
        g.close();

        // Muting bot offers + redone move id + second-person takeback label.
        let g = WebGame::new(NewGameOptions {
            opponents: 2,
            level: "easy".into(),
            seed: Some(Seed::from_u64(27)),
            persist: false,
            home_dir: tmp.path.clone(),
            ..Default::default()
        })
        .unwrap();
        {
            let mut guard = g.lock();
            let h = guard.table.human;
            let bot = (0..guard.table.s.n).find(|&p| p != h).unwrap();
            guard.table.s.phase = Phase::Main;
            guard.table.s.current = bot;
            guard.table.s.turn = 5;
            for p in 0..guard.table.s.n {
                guard.table.s.hands[p] = [2, 2, 2, 2, 2];
            }
            guard.bot_propose(bot, [1, 0, 0, 0, 0], [0, 0, 0, 0, 1], "offers");
            assert_eq!(guard.table.pending_for(h).unwrap()["from"], bot);
            let marks = guard.table.history.len();
            guard.mute_offers(h, true);
            assert!(guard.table.offer.is_none());
            assert_eq!(guard.table.history.len(), marks);
            assert_eq!(guard.view(Some(h), 0, false)["mute_offers"], true);
            for p in 0..guard.table.s.n {
                guard.table.s.hands[p] = [2, 2, 2, 2, 2];
            }
            guard.bot_propose(bot, [1, 0, 0, 0, 0], [0, 0, 0, 0, 1], "offers");
            assert!(guard.table.pending_for(h).is_none());
            guard.mute_offers(h, false);
            for p in 0..guard.table.s.n {
                guard.table.s.hands[p] = [2, 2, 2, 2, 2];
            }
            guard.bot_propose(bot, [1, 0, 0, 0, 0], [0, 0, 0, 0, 1], "offers");
            assert_eq!(guard.table.pending_for(h).unwrap()["from"], bot);

            // Redone move has a different decision id.
            guard.snapshot("first try", h);
            let old_id = guard.table.history.last().unwrap().id;
            guard.do_undo();
            guard.snapshot("second try", h);
            assert!(!guard.is_live(old_id));
            assert!(guard.is_live(guard.table.history.last().unwrap().id));
        }
        g.close();

        // Take-back wording in second person.
        let g = WebGame::new(NewGameOptions {
            opponents: 1,
            level: "easy".into(),
            seed: Some(Seed::from_u64(27)),
            humans: Some(vec!["Ann".into(), "Bo".into()]),
            mode: "online".into(),
            persist: false,
            home_dir: tmp.path.clone(),
            ..Default::default()
        })
        .unwrap();
        {
            let mut guard = g.lock();
            let (ann, bo) = (guard.table.humans[0], guard.table.humans[1]);
            guard.snapshot("accept Ann's offer", bo);
            let mut answers = BTreeMap::new();
            answers.insert(ann, None);
            guard.table.takeback = Some(TakebackState {
                from: bo,
                label: "accept Ann's offer".to_string(),
                answers,
            });
            assert_eq!(
                guard.view(Some(ann), 0, false)["takeback"]["label"],
                "accept your offer"
            );
            guard.answer_takeback(true, Some(ann)).unwrap();
            assert_eq!(
                guard.view(Some(ann), 0, false)["takeback_result"]["label"],
                "accept your offer"
            );
            assert_eq!(
                guard.view(Some(bo), 0, false)["takeback_result"]["label"],
                "accept Ann's offer"
            );
        }
        g.close();
    }

    // 9. Countering a bot's offer + bots naming their price + 6 players special building phase.
    {
        let g = WebGame::new(NewGameOptions {
            opponents: 2,
            level: "hard".into(),
            seed: Some(Seed::from_u64(26)),
            seat: Some(1),
            persist: false,
            home_dir: tmp.path.clone(),
            ..Default::default()
        })
        .unwrap();
        {
            let mut guard = g.lock();
            let (h, bot) = (0, 1);
            guard.table.s.phase = Phase::Main;
            guard.table.s.current = bot;
            guard.table.s.turn = 3;
            guard.table.s.hands[h] = [0, 0, 0, 0, 3];
            guard.table.s.hands[bot] = [4, 0, 0, 0, 0];
            guard.bot_propose(bot, [1, 0, 0, 0, 0], [0, 0, 0, 0, 1], "offers");
            assert_eq!(
                guard.view(None, 0, false)["pending_offer"]["counters_left"],
                2
            );
            for bad in [
                json!({ "give": [1, 0, 0, 0, 0], "get": [0, 0, 0, 0, 1] }),
                json!({ "give": [1, 0, 0, 0, 0], "get": [0, 0, 0, 0, 9] }),
                json!({ "give": [1, 0, 0, 0, 0], "get": [1, 0, 0, 0, 0] }),
                json!({ "give": [0, 0, 0, 0, 0], "get": [0, 0, 0, 0, 1] }),
                json!("x"),
                json!({ "give": [1], "get": [1] }),
            ] {
                assert!(guard.respond(false, None, Some(&bad)).is_err());
            }
            assert!(guard.table.offer.is_some());
            guard
                .respond(
                    false,
                    None,
                    Some(&json!({ "give": [4, 0, 0, 0, 0], "get": [0, 0, 0, 0, 1] })),
                )
                .unwrap();
            let po = guard.view(None, 0, false)["pending_offer"].clone();
            if !po.is_null() {
                assert_eq!(po["counters_left"], 1);
                assert!(po["note"].as_str().unwrap().contains("turned"));
                guard.respond(true, None, None).unwrap();
                assert_eq!(guard.table.s.hands[h], [1, 0, 0, 0, 2]);
            } else {
                assert_eq!(guard.table.s.hands[h], [4, 0, 0, 0, 2]);
            }
            assert!(guard.table.offer.is_none());
        }
        g.close();

        // Bots make legal counter-offers.
        let mut hits = 0usize;
        for seed in 30..42u64 {
            let g = WebGame::new(NewGameOptions {
                opponents: 2,
                level: "hard".into(),
                seed: Some(Seed::from_u64(seed)),
                seat: Some(1),
                persist: false,
                home_dir: tmp.path.clone(),
                ..Default::default()
            })
            .unwrap();
            play_until_sync(
                &g,
                |inner| {
                    inner.table.s.turn >= 1
                        && inner.table.s.actor() == inner.table.human
                        && inner.table.s.phase == Phase::Main
                },
                300,
            );
            {
                let mut guard = g.lock();
                if guard.table.s.phase == Phase::Main {
                    guard.table.s.hands[0] = [3, 3, 2, 0, 0];
                    guard.table.s.hands[1] = [0, 0, 0, 3, 3];
                    guard.table.s.hands[2] = [0, 0, 0, 3, 3];
                    let hands_copy = guard.table.s.hands.clone();
                    if let Some(ref mut belief) = guard.table.s.belief {
                        for viewer_belief in belief.iter_mut().take(3) {
                            for (q, slot) in viewer_belief.iter_mut().enumerate().take(3) {
                                *slot = std::array::from_fn(|r| f64::from(hands_copy[q][r]));
                            }
                        }
                    }
                    let my_offer = guard
                        .make_offer(
                            Some(&json!([1, 0, 0, 0, 0])),
                            Some(&json!([0, 0, 0, 0, 1])),
                            None,
                        )
                        .unwrap();
                    for r in my_offer["replies"].as_array().unwrap() {
                        if let Some(c) = r["counter"].as_object() {
                            let give: Vec<i32> = c["give"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|x| x.as_i64().unwrap() as i32)
                                .collect();
                            if give
                                .iter()
                                .enumerate()
                                .all(|(i, &n)| n <= guard.table.s.hands[0][i])
                            {
                                hits += 1;
                                assert_eq!(r["ok"], false);
                                let p = r["p"].as_u64().unwrap();
                                guard
                                    .act(Some(&json!(["trade", p, c["give"], c["get"]])), None)
                                    .unwrap();
                                break;
                            }
                        }
                    }
                }
            }
            g.close();
        }
        assert!(hits > 0, "no bot ever made a counter-offer");

        // 6 players with large board & special_build phase.
        let g6 = WebGame::new(NewGameOptions {
            opponents: 5,
            level: "easy".into(),
            seed: Some(Seed::from_u64(27)),
            seat: Some(1),
            persist: false,
            home_dir: tmp.path.clone(),
            ..Default::default()
        })
        .unwrap();
        let mut seen_special = false;
        play_until_sync(
            &g6,
            |inner| {
                if inner.table.s.phase == Phase::Special {
                    seen_special = true;
                }
                inner.table.s.turn >= 14
            },
            4000,
        );
        {
            let guard = g6.lock();
            let v = guard.view(None, 0, false);
            assert_eq!(v["n"], 6);
            assert_eq!(v["large"], true);
            assert_eq!(v["special_build"], true);
            assert_eq!(guard.table.geometry["hexes"].as_array().unwrap().len(), 30);
            assert!(seen_special);
        }
        g6.close();
    }
}

#[tokio::test]
async fn online_lobby_seat_keys_takeback_long_poll_and_host_routes() {
    let srv = TestServer::start(ServerConfig::default()).await;

    // 1. Lobby, join, seat keys, and header-only auth.
    let (c, st) = api_call(
        srv.port,
        "new",
        Some(json!({ "mode": "online", "humans": 2, "opponents": 1, "seed": 51, "name": "Host" })),
        None,
        &[],
    )
    .await;
    assert_eq!(c, 200);
    let gid = st["gid"].as_str().unwrap().to_string();
    assert_eq!(st["lobby"], true);
    assert!(st["seed"].is_null());
    let (host_seat, host_key) = st["tokens"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.parse::<usize>().unwrap(), v.as_str().unwrap().to_string()))
        .next()
        .unwrap();

    // Nothing moves until everyone is in.
    assert_eq!(
        api_call(
            srv.port,
            &format!("act?g={gid}"),
            Some(json!({ "action": ["end"] })),
            Some(&host_key),
            &[],
        )
        .await
        .0,
        400
    );
    api_call(
        srv.port,
        &format!("step?g={gid}"),
        Some(json!({})),
        Some(&host_key),
        &[],
    )
    .await;
    assert_eq!(
        api_call(
            srv.port,
            &format!("state?g={gid}"),
            None,
            Some(&host_key),
            &[]
        )
        .await
        .1["ev_total"],
        0
    );

    // Remote visitor without invite gets nogame; with invite gets lobby; ?t= ignored; Basic ignored; wrong Bearer -> 403.
    let away = [("X-Forwarded-For", "203.0.113.9")];
    assert_eq!(
        api_call(srv.port, "board", None, None, &away).await.1,
        json!({ "nogame": true })
    );
    assert_eq!(
        api_call(srv.port, &format!("board?g={gid}"), None, None, &away)
            .await
            .1["join"],
        true
    );
    assert_eq!(
        api_call(
            srv.port,
            &format!("state?g={gid}&t={host_key}"),
            None,
            None,
            &away
        )
        .await
        .1["join"],
        true
    );
    assert_eq!(
        api_call(
            srv.port,
            &format!("state?g={gid}"),
            None,
            None,
            &[
                ("X-Forwarded-For", "203.0.113.9"),
                ("Authorization", &format!("Basic {host_key}"))
            ],
        )
        .await
        .1["join"],
        true
    );
    assert_eq!(
        api_call(
            srv.port,
            &format!("state?g={gid}"),
            None,
            Some("wrong"),
            &away
        )
        .await
        .0,
        403
    );

    // Guest joins.
    let (jc, joined) = api_call(
        srv.port,
        &format!("join?g={gid}"),
        Some(json!({ "name": "Guest" })),
        None,
        &away,
    )
    .await;
    assert_eq!(jc, 200);
    assert_eq!(joined["lobby"], false);
    assert!(joined.get("board").is_some());
    let (guest_seat, guest_key) = joined["tokens"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.parse::<usize>().unwrap(), v.as_str().unwrap().to_string()))
        .next()
        .unwrap();
    assert_ne!(guest_seat, host_seat);
    assert_eq!(joined["players"][guest_seat]["name"], "Guest");
    assert_eq!(
        api_call(
            srv.port,
            &format!("join?g={gid}"),
            Some(json!({ "name": "Late" })),
            None,
            &[]
        )
        .await
        .0,
        400
    );

    // Resume returns only host key; mid-game replay/export/branch hide opponent hands.
    let (_, resumed) = api_call(srv.port, "resume", Some(json!({ "id": gid })), None, &[]).await;
    assert_eq!(resumed["tokens"].as_object().unwrap().len(), 1);
    assert!(resumed["tokens"].get(host_seat.to_string()).is_some());
    assert_eq!(
        api_call(srv.port, &format!("replay?id={gid}&k=0"), None, None, &[])
            .await
            .0,
        200
    );
    assert_eq!(
        api_call(
            srv.port,
            &format!("replay?id={gid}&k=0&reveal=1"),
            None,
            None,
            &[]
        )
        .await
        .0,
        403
    );
    assert_eq!(
        api_call(
            srv.port,
            &format!("replay?id={gid}&k=0&seat={guest_seat}"),
            None,
            None,
            &[]
        )
        .await
        .0,
        403
    );
    assert_eq!(
        api_call(
            srv.port,
            &format!("replay_hint?id={gid}&k=0&seat={guest_seat}"),
            None,
            None,
            &[]
        )
        .await
        .0,
        403
    );
    assert_eq!(
        api_call(srv.port, &format!("export?id={gid}"), None, None, &[])
            .await
            .0,
        403
    );
    assert_eq!(
        api_call(
            srv.port,
            "branch",
            Some(json!({ "id": gid, "entry": 0 })),
            None,
            &[]
        )
        .await
        .0,
        403
    );

    // Evict from memory (simulate restart): guest rejoins with their seat key (even if owner is different).
    srv.app.evict_live_game(&gid);
    let (rc, back) = api_call(
        srv.port,
        &format!("state?g={gid}"),
        None,
        Some(&guest_key),
        &away,
    )
    .await;
    assert_eq!(rc, 200);
    assert_eq!(back["human"], guest_seat);
    srv.app.evict_live_game(&gid);
    assert_eq!(
        srv.app.get(Some(&gid), Some(&"0".repeat(32))).unwrap().gid,
        gid
    );

    // 2. Online take-back over HTTP + ?ep= reset_log.
    let g = srv.app.live_game(&gid).unwrap();
    let g_for_play = Arc::clone(&g);
    tokio::task::spawn_blocking(move || {
        play_until_sync(
            &g_for_play,
            |inner| {
                inner.table.s.turn >= 3
                    && inner.table.s.phase == Phase::Main
                    && inner.table.humans.contains(&inner.table.s.actor())
            },
            4000,
        );
    })
    .await
    .unwrap();
    let me = g.lock().table.s.actor();
    let other = if me == host_seat {
        guest_seat
    } else {
        host_seat
    };
    let me_key = if me == host_seat {
        &host_key
    } else {
        &guest_key
    };
    let other_key = if other == host_seat {
        &host_key
    } else {
        &guest_key
    };
    let n0 = api_call(srv.port, &format!("state?g={gid}"), None, Some(me_key), &[])
        .await
        .1["ev_total"]
        .as_u64()
        .unwrap();
    api_call(
        srv.port,
        &format!("act?g={gid}"),
        Some(json!({ "action": ["end"] })),
        Some(me_key),
        &[],
    )
    .await;
    let (_, asked) = api_call(
        srv.port,
        &format!("undo?g={gid}"),
        Some(json!({})),
        Some(me_key),
        &[],
    )
    .await;
    assert!(asked["undone"].is_null());
    assert_eq!(asked["takeback"]["waiting"], json!([other]));
    assert_eq!(
        api_call(
            srv.port,
            &format!("takeback?g={gid}"),
            Some(json!({ "ok": true })),
            Some(me_key),
            &[]
        )
        .await
        .0,
        400
    );
    let (_, done) = api_call(
        srv.port,
        &format!("takeback?g={gid}&since={n0}&ep=0"),
        Some(json!({ "ok": true })),
        Some(other_key),
        &[],
    )
    .await;
    assert!(done["takeback"].is_null());
    assert_eq!(done["takeback_result"]["ok"], true);
    assert_eq!(done["epoch"], 1);
    assert_eq!(done["ev_total"], n0);
    assert_eq!(done["reset_log"], true);
    assert_eq!(done["events"][0]["i"], 0);
    let (_, fresh) = api_call(
        srv.port,
        &format!("state?g={gid}&since={n0}&ep=1"),
        None,
        Some(me_key),
        &[],
    )
    .await;
    assert!(fresh.get("reset_log").is_none());
    assert_eq!(fresh["events"], json!([]));

    // 3. Long-poll wait cap (MAX_WAITS_EACH = 8) & instant wakeup on bump.
    // Drain background reviews so a late review completion can't bump version while waits spawn.
    tokio::task::spawn_blocking({
        let g = Arc::clone(&g);
        move || g.join_reviews()
    })
    .await
    .unwrap();
    let v_now = g.lock().table.version;
    let mut handles = Vec::new();
    for _ in 0..MAX_WAITS_EACH {
        let port = srv.port;
        let path = format!("wait?g={gid}&v={v_now}");
        handles.push(tokio::spawn(async move {
            api_call(
                port,
                &path,
                None,
                None,
                &[("X-Forwarded-For", "203.0.113.7")],
            )
            .await
        }));
    }
    for _ in 0..200 {
        if srv.app.active_waits("203.0.113.7") == MAX_WAITS_EACH {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(srv.app.active_waits("203.0.113.7"), MAX_WAITS_EACH);
    let (over_c, _) = api_call(
        srv.port,
        &format!("wait?g={gid}&v={v_now}"),
        None,
        None,
        &[("X-Forwarded-For", "203.0.113.7")],
    )
    .await;
    assert_eq!(over_c, 429);
    let (other_ip_c, _) = api_call(
        srv.port,
        &format!("wait?g={gid}&v={}", v_now.saturating_sub(1)),
        None,
        None,
        &[("X-Forwarded-For", "203.0.113.99")],
    )
    .await;
    assert_eq!(other_ip_c, 200);
    g.lock().bump();
    for h in handles {
        assert_eq!(h.await.unwrap().0, 200);
    }
    assert_eq!(srv.app.wait_map_len(), 0);
    api_call(srv.port, "delete", Some(json!({ "id": gid })), None, &[]).await;

    // 4. Stale steps do nothing, start with bots, and host routes (games/export/import/replay/stats/branch/delete).
    let (_, solo) = api_call(
        srv.port,
        "new",
        Some(json!({ "opponents": 2, "seed": 52, "seat": 3, "level": "easy" })),
        None,
        &[],
    )
    .await;
    let v0 = solo["version"].as_u64().unwrap();
    let (_, a) = api_call(srv.port, "step", Some(json!({ "v": v0 })), None, &[]).await;
    assert!(a["version"].as_u64().unwrap() > v0);
    let (_, b) = api_call(srv.port, "step", Some(json!({ "v": v0 })), None, &[]).await;
    assert_eq!(b["version"], a["version"]);

    let (_, onl) = api_call(
        srv.port,
        "new",
        Some(json!({ "mode": "online", "humans": 3, "opponents": 0, "seed": 53 })),
        None,
        &[],
    )
    .await;
    let ogid = onl["gid"].as_str().unwrap().to_string();
    let okey = onl["tokens"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();
    let (_, started) = api_call(
        srv.port,
        &format!("start?g={ogid}"),
        Some(json!({})),
        Some(&okey),
        &[],
    )
    .await;
    assert_eq!(started["lobby"], false);
    assert_eq!(
        started["players"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["bot"] == true)
            .count(),
        2
    );

    let (_, hot) = api_call(
        srv.port,
        "new",
        Some(json!({ "mode": "hotseat", "humans": 2, "opponents": 1, "seed": 53 })),
        None,
        &[],
    )
    .await;
    let hgid = hot["gid"].as_str().unwrap().to_string();
    let hg = srv.app.live_game(&hgid).unwrap();
    let hg_clone = Arc::clone(&hg);
    tokio::task::spawn_blocking(move || {
        play_until_sync(&hg_clone, |inner| inner.table.s.turn >= 2, 4000);
        hg_clone.lock().save(true);
    })
    .await
    .unwrap();

    let (_, games_list) = api_call(srv.port, "games", None, None, &[]).await;
    assert!(
        games_list["games"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["id"] == hgid && g["live"] == true)
    );
    let (_, raw) = api_call(srv.port, &format!("export?id={hgid}"), None, None, &[]).await;
    assert_eq!(raw["seed"], 53);
    let (_, imported) = api_call(
        srv.port,
        "import",
        Some(json!({ "record": raw })),
        None,
        &[],
    )
    .await;
    let new_id = imported["id"].as_str().unwrap().to_string();
    let (_, rp) = api_call(
        srv.port,
        &format!("replay?id={new_id}&k=5"),
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(rp["replay"]["k"], 5);
    assert!(rp.get("board").is_some());
    assert_eq!(
        api_call(
            srv.port,
            "import",
            Some(json!({ "record": { "version": 1 } })),
            None,
            &[]
        )
        .await
        .0,
        400
    );
    assert_eq!(
        api_call(srv.port, "replay?id=nope", None, None, &[])
            .await
            .0,
        400
    );
    assert!(
        api_call(srv.port, "stats", None, None, &[])
            .await
            .1
            .get("games")
            .is_some()
    );
    let (_, branch) = api_call(
        srv.port,
        "branch",
        Some(json!({ "id": new_id, "entry": 6 })),
        None,
        &[],
    )
    .await;
    assert_ne!(branch["gid"], hgid);
    assert_ne!(branch["gid"], new_id);
    assert_eq!(
        api_call(srv.port, "delete", Some(json!({ "id": new_id })), None, &[])
            .await
            .1["deleted"],
        true
    );
}

#[tokio::test]
async fn account_game_isolation_joining_forced_names_and_per_host_live_cap() {
    let srv = TestServer::start(ServerConfig {
        accounts: true,
        host_key: Some(HOST_KEY.to_string()),
        ..ServerConfig::default()
    })
    .await;

    let mut admin = TestBrowser::new(srv.port);
    assert_eq!(
        admin
            .call("host", Some(json!({ "key": HOST_KEY })), &[])
            .await
            .status,
        200
    );

    let mut ada = TestBrowser::new(srv.port);
    let mut ada_a = TestAuthenticator::new("localhost");
    assert_eq!(ada.sign_up("Ada", &mut ada_a).await.status, 200);

    let mut bob = TestBrowser::new(srv.port);
    let mut bob_a = TestAuthenticator::new("localhost");
    assert_eq!(bob.sign_up("Bob", &mut bob_a).await.status, 200);

    let users = admin.call("accounts", None, &[]).await.json()["users"]
        .as_array()
        .unwrap()
        .clone();
    let ada_id = users.iter().find(|u| u["name"] == "Ada").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let bob_id = users.iter().find(|u| u["name"] == "Bob").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    admin
        .call("accounts", Some(json!({ "id": ada_id, "host": true })), &[])
        .await;

    // Host plays under account name (solo + online), non-host joins under account name, anonymous join -> 403.
    let solo = ada
        .call(
            "new",
            Some(json!({ "opponents": 2, "seed": 3, "name": "Mallory" })),
            &[],
        )
        .await
        .json();
    assert_eq!(
        solo["players"][solo["human"].as_u64().unwrap() as usize]["name"],
        "Ada"
    );
    let online = ada
        .call(
            "new",
            Some(json!({ "mode": "online", "humans": 2, "opponents": 1, "names": ["Mallory", "Eve"] })),
            &[],
        )
        .await
        .json();
    let ogid = online["gid"].as_str().unwrap().to_string();
    assert_eq!(
        online["players"][online["human"].as_u64().unwrap() as usize]["name"],
        "Ada"
    );
    assert_eq!(
        TestBrowser::new(srv.port)
            .call(
                &format!("join?g={ogid}"),
                Some(json!({ "name": "Eve" })),
                &[]
            )
            .await
            .status,
        403
    );
    let joined = bob
        .call(
            &format!("join?g={ogid}"),
            Some(json!({ "name": "Not Bob" })),
            &[],
        )
        .await
        .json();
    assert_eq!(
        joined["players"][joined["human"].as_u64().unwrap() as usize]["name"],
        "Bob"
    );
    ada.call("delete", Some(json!({ "id": ogid })), &[]).await;

    // Isolation between Ada and Bob.
    admin
        .call("accounts", Some(json!({ "id": bob_id, "host": true })), &[])
        .await;
    let sgid = solo["gid"].as_str().unwrap().to_string();
    srv.app.live_game(&sgid).unwrap().lock().save(true);
    assert_eq!(
        ada.call("games", None, &[]).await.json()["games"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        bob.call("games", None, &[]).await.json()["games"],
        json!([])
    );
    assert!(
        bob.call("state", None, &[])
            .await
            .json()
            .get("gid")
            .is_none()
    );
    assert_eq!(
        bob.call(&format!("state?g={sgid}"), None, &[]).await.json()["join"],
        true
    );
    assert_eq!(
        bob.call("resume", Some(json!({ "id": sgid })), &[])
            .await
            .status,
        400
    );
    assert_eq!(
        bob.call("delete", Some(json!({ "id": sgid })), &[])
            .await
            .json()["deleted"],
        false
    );
    assert_eq!(
        bob.call(&format!("export?id={sgid}"), None, &[])
            .await
            .status,
        400
    );
    assert_eq!(
        bob.call(&format!("replay?id={sgid}"), None, &[])
            .await
            .status,
        400
    );
    srv.app.evict_live_game(&sgid);
    assert_eq!(
        bob.call(&format!("state?g={sgid}"), None, &[]).await.json(),
        json!({ "nogame": true })
    );
    assert_eq!(
        ada.call(&format!("state?g={sgid}"), None, &[]).await.json()["gid"],
        sgid
    );

    // One host can't push the other's live games out (MAX_LIVE_EACH = 4).
    let bob_game = bob
        .call("new", Some(json!({ "opponents": 2, "seed": 1 })), &[])
        .await
        .json();
    assert_eq!(bob_game["own"], true);
    let bgid = bob_game["gid"].as_str().unwrap().to_string();
    let mut made = Vec::new();
    for i in 0..(MAX_LIVE_EACH + 3) {
        let r = ada
            .call("new", Some(json!({ "opponents": 2, "seed": i })), &[])
            .await
            .json();
        made.push(r["gid"].as_str().unwrap().to_string());
    }
    assert!(srv.app.live_game(&bgid).is_some());
    let ada_live_count = srv
        .app
        .live_game_ids()
        .iter()
        .filter(|id| made.contains(id))
        .count();
    assert_eq!(ada_live_count, MAX_LIVE_EACH);
    assert_ne!(
        bob.call(&format!("state?g={}", made.last().unwrap()), None, &[])
            .await
            .json()["own"],
        true
    );
}

#[tokio::test]
async fn graceful_shutdown_wakes_active_long_poll_immediately() {
    let mut srv = TestServer::start(ServerConfig::default()).await;

    let (c, st) = api_call(
        srv.port,
        "new",
        Some(json!({ "mode": "online", "humans": 2, "opponents": 1, "seed": 77, "name": "Host" })),
        None,
        &[],
    )
    .await;
    assert_eq!(c, 200);
    let gid = st["gid"].as_str().unwrap().to_string();
    let v_now = st["version"].as_u64().unwrap();

    let port = srv.port;
    let wait_path = format!("wait?g={gid}&v={v_now}");
    let wait_task = tokio::spawn(async move {
        api_call(
            port,
            &wait_path,
            None,
            None,
            &[("X-Forwarded-For", "203.0.113.42")],
        )
        .await
    });

    for _ in 0..200 {
        if srv.app.active_waits("203.0.113.42") == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(srv.app.active_waits("203.0.113.42"), 1);

    // Trigger graceful shutdown while /api/wait is open; both the long-poll and the server must finish fast (<2s).
    let t0 = std::time::Instant::now();
    srv.shutdown.take().unwrap().send(()).unwrap();
    let server_handle = srv.handle.take().unwrap();
    let (wait_res, srv_res) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(wait_task, server_handle)
    })
    .await
    .expect("graceful shutdown stalled on open /api/wait");

    assert_eq!(wait_res.unwrap().0, 200);
    srv_res.unwrap();
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "shutdown took {:?}",
        t0.elapsed()
    );
    assert_eq!(srv.app.wait_map_len(), 0);
}

#[tokio::test]
async fn idle_timeout_stream_times_out_stalled_writes() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut capped = CappedListener::with_limits(listener, 1, Duration::from_millis(120));

    // Peer connects and never reads, letting the TCP send/recv buffers fill up.
    let _stalled_peer = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (mut stream, _) = capped.accept().await;

    let chunk = vec![b'x'; 256 * 1024];
    let t0 = std::time::Instant::now();
    let err = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let res =
                std::future::poll_fn(|cx| std::pin::Pin::new(&mut stream).poll_write(cx, &chunk))
                    .await;
            match res {
                Ok(n) if n > 0 => {}
                Ok(_) => break std::io::Error::new(std::io::ErrorKind::WriteZero, "write zero"),
                Err(e) => break e,
            }
        }
    })
    .await
    .expect("stalled write never timed out");

    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "write timeout took {:?}",
        t0.elapsed()
    );
}

#[tokio::test]
async fn six_player_fill_with_bots_handles_colliding_ai_names() {
    let srv = TestServer::start(ServerConfig::default()).await;

    let (c, st) = api_call(
        srv.port,
        "new",
        Some(json!({
            "mode": "online",
            "humans": 6,
            "opponents": 0,
            "seed": 88,
            "names": ["Host", "Aarav", "Ananya", "Arjun", "Diya", "Kabir"]
        })),
        None,
        &[],
    )
    .await;
    assert_eq!(c, 200);
    let gid = st["gid"].as_str().unwrap().to_string();
    let host_key = st["tokens"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();

    let (sc, started) = api_call(
        srv.port,
        &format!("start?g={gid}"),
        Some(json!({})),
        Some(&host_key),
        &[],
    )
    .await;
    assert_eq!(sc, 200, "start failed: {started}");
    assert_eq!(started["lobby"], false);
    let players = started["players"].as_array().unwrap();
    assert_eq!(players.len(), 6);
    assert_eq!(players.iter().filter(|p| p["bot"] == true).count(), 5);
    let names: std::collections::HashSet<&str> = players
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names.len(),
        6,
        "expected 6 unique player names: {players:?}"
    );
}

#[tokio::test]
async fn zero_human_imported_record_does_not_panic_on_resume_branch_or_state() {
    let srv = TestServer::start(ServerConfig::default()).await;

    let all_bot_record = json!({
        "version": 3,
        "seed": 42,
        "seats": [
            { "name": "Vera", "kind": "bot", "level": "easy", "style": "balanced" },
            { "name": "Magnus", "kind": "bot", "level": "easy", "style": "balanced" },
            { "name": "Kasimir", "kind": "bot", "level": "easy", "style": "balanced" }
        ],
        "options": { "dice": "random", "layout": "random" },
        "meta": { "mode": "solo", "created": 1700000000.0 },
        "entries": [],
        "reviews": [],
        "luck": { "dice": [], "steal": [], "deck": [] }
    });

    let (ic, imp) = api_call(
        srv.port,
        "import",
        Some(json!({ "record": all_bot_record })),
        None,
        &[],
    )
    .await;
    assert_eq!(ic, 200, "import failed: {imp}");
    let gid = imp["id"].as_str().unwrap().to_string();

    // Replay works cleanly for all-bot records.
    let (rc, rp) = api_call(srv.port, &format!("replay?id={gid}&k=0"), None, None, &[]).await;
    assert_eq!(rc, 200, "replay failed: {rp}");

    // Live-game routes reject 0-human records safely instead of panicking on humans[0].
    let (res_c, _) = api_call(srv.port, "resume", Some(json!({ "id": gid })), None, &[]).await;
    assert_eq!(res_c, 400);
    let (br_c, _) = api_call(
        srv.port,
        "branch",
        Some(json!({ "id": gid, "entry": 0 })),
        None,
        &[],
    )
    .await;
    assert_eq!(br_c, 400);
    let (st_c, st) = api_call(srv.port, &format!("state?g={gid}"), None, None, &[]).await;
    assert_eq!(st_c, 200);
    assert_eq!(st, json!({ "nogame": true }));
}

#[tokio::test]
async fn malformed_host_headers_rejected_with_403() {
    let srv = TestServer::start(ServerConfig::default()).await;

    for bad_host in ["[foo", ":8765", "[]"] {
        let resp = send_http(
            srv.port,
            "GET",
            "/healthz".to_string(),
            vec![("Host".into(), bad_host.into())],
            vec![],
        )
        .await;
        assert_eq!(resp.status, 403, "expected 403 for Host: {bad_host}");
    }
}

#[tokio::test]
async fn lazy_session_lookup_skipped_on_static_healthz_auth_and_rejected_requests() {
    let cfg = ServerConfig {
        accounts: true,
        host_key: Some("0123456789abcdef".to_string()),
        ..Default::default()
    };
    let srv = TestServer::start(cfg).await;

    let acc = srv.app.accounts.as_ref().expect("accounts enabled");
    let uid = "a".repeat(32);
    acc.create(&uid, "Ada", b"cred-lazy", &[0x11; 64], 0)
        .unwrap();
    acc.set_host(&uid, true).unwrap();
    let token = acc.start_session(&uid).unwrap();
    let cookie = format!("{}={token}", hexfield::web::server::SESSION);

    // Static asset and /healthz must not touch SQLite.
    let r = send_http(
        srv.port,
        "GET",
        "/".to_string(),
        vec![("Cookie".into(), cookie.clone())],
        vec![],
    )
    .await;
    assert_eq!(r.status, 200);

    let r = send_http(
        srv.port,
        "GET",
        "/healthz".to_string(),
        vec![("Cookie".into(), cookie.clone())],
        vec![],
    )
    .await;
    assert_eq!(r.status, 200);

    // Pre-guard rejections (bad Host 403, cross-site Origin 403, rate limit 429, bad method 405).
    let r = send_http(
        srv.port,
        "GET",
        "/api/me".to_string(),
        vec![
            ("Host".into(), "evil.example".into()),
            ("Cookie".into(), cookie.clone()),
        ],
        vec![],
    )
    .await;
    assert_eq!(r.status, 403);

    let r = send_http(
        srv.port,
        "POST",
        "/api/me".to_string(),
        vec![
            ("Origin".into(), "https://evil.example".into()),
            ("Cookie".into(), cookie.clone()),
        ],
        vec![],
    )
    .await;
    assert_eq!(r.status, 403);

    srv.app.set_behind_proxy(true);
    srv.app
        .set_bucket_tokens(BucketKey::Request("203.0.113.9".to_string()), 0.0);
    let r = send_http(
        srv.port,
        "GET",
        "/api/me".to_string(),
        vec![
            ("X-Forwarded-For".into(), "203.0.113.9".into()),
            ("Cookie".into(), cookie.clone()),
        ],
        vec![],
    )
    .await;
    assert_eq!(r.status, 429);
    srv.app.set_behind_proxy(false);

    let r = send_http(
        srv.port,
        "PUT",
        "/api/me".to_string(),
        vec![("Cookie".into(), cookie.clone())],
        vec![],
    )
    .await;
    assert_eq!(r.status, 405);

    // Non-me auth routes and /api/host must not resolve ctx.account.
    let r = send_http(
        srv.port,
        "POST",
        "/api/host".to_string(),
        vec![
            ("Content-Type".into(), "application/json".into()),
            ("Cookie".into(), cookie.clone()),
        ],
        br#"{"key":"wrong"}"#.to_vec(),
    )
    .await;
    assert_eq!(r.status, 403);

    let r = send_http(
        srv.port,
        "POST",
        "/api/signin-options".to_string(),
        vec![
            ("Content-Type".into(), "application/json".into()),
            ("Cookie".into(), cookie.clone()),
        ],
        b"{}".to_vec(),
    )
    .await;
    assert_eq!(r.status, 200);

    assert_eq!(
        srv.app.session_lookups(),
        0,
        "SQLite session lookup ran on non-account/rejected route"
    );

    // /api/me and game/host /api/* routes resolve the session lazily.
    let r = send_http(
        srv.port,
        "GET",
        "/api/me".to_string(),
        vec![("Cookie".into(), cookie.clone())],
        vec![],
    )
    .await;
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["user"]["name"], "Ada");
    assert_eq!(srv.app.session_lookups(), 1);

    let r = send_http(
        srv.port,
        "GET",
        "/api/games".to_string(),
        vec![("Cookie".into(), cookie.clone())],
        vec![],
    )
    .await;
    assert_eq!(r.status, 200);
    assert_eq!(srv.app.session_lookups(), 2);

    // /api/signout ends the session directly without pre-loading ctx.account.
    let r = send_http(
        srv.port,
        "POST",
        "/api/signout".to_string(),
        vec![
            ("Content-Type".into(), "application/json".into()),
            ("Cookie".into(), cookie),
        ],
        b"{}".to_vec(),
    )
    .await;
    assert_eq!(r.status, 200);
    assert_eq!(srv.app.session_lookups(), 2);
}

#[tokio::test]
async fn non_ascii_origin_rejected_with_403() {
    let srv = TestServer::start(ServerConfig::default()).await;
    let port = srv.port;

    let raw = tokio::task::spawn_blocking(move || {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut req = format!(
            "POST /api/new HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:"
        )
        .into_bytes();
        req.push(0xff);
        req.extend_from_slice(
            b"\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        );
        s.write_all(&req).unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        String::from_utf8_lossy(&out).into_owned()
    })
    .await
    .unwrap();

    assert!(
        raw.starts_with("HTTP/1.1 403 "),
        "unexpected response: {raw}"
    );
    assert!(raw.contains("cross-site request refused"), "{raw}");
}

#[tokio::test]
async fn idle_timeout_stream_separates_read_and_write_timeouts() {
    use tokio::io::AsyncRead;

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut capped = CappedListener::with_timeouts(
        listener,
        1,
        Duration::from_millis(450),
        Duration::from_millis(120),
    );

    let _stalled_peer = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (mut stream, _) = capped.accept().await;

    // Polling read for 220ms (> write_timeout of 120ms, < read_timeout of 450ms) must NOT trip
    // the stream's idle timeout (models Hyper's mid_message_detect_eof during /api/wait).
    let read_wait = tokio::time::timeout(Duration::from_millis(220), async {
        let mut buf = [0u8; 16];
        std::future::poll_fn(|cx| {
            let mut rb = tokio::io::ReadBuf::new(&mut buf);
            std::pin::Pin::new(&mut stream).poll_read(cx, &mut rb)
        })
        .await
    })
    .await;
    assert!(
        read_wait.is_err(),
        "poll_read unexpectedly finished before read_timeout: {read_wait:?}"
    );

    // After that slow handler period, a stalled write must still get its full write_timeout
    // (120ms) and then fail with TimedOut.
    let chunk = vec![b'x'; 256 * 1024];
    let t0 = std::time::Instant::now();
    let err = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let res =
                std::future::poll_fn(|cx| std::pin::Pin::new(&mut stream).poll_write(cx, &chunk))
                    .await;
            match res {
                Ok(n) if n > 0 => {}
                Ok(_) => break std::io::Error::new(std::io::ErrorKind::WriteZero, "write zero"),
                Err(e) => break e,
            }
        }
    })
    .await
    .expect("stalled write never timed out");

    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    assert!(
        t0.elapsed() >= Duration::from_millis(80) && t0.elapsed() < Duration::from_secs(2),
        "unexpected write timeout duration: {:?}",
        t0.elapsed()
    );
}

#[tokio::test]
async fn server_emits_build_header_and_healthz_build_when_configured() {
    let srv = TestServer::start(ServerConfig {
        build: Some("abc1234deadbeef".to_string()),
        ..Default::default()
    })
    .await;

    for path in ["/healthz", "/api/me", "/"] {
        let r = send_http(srv.port, "GET", path.to_string(), vec![], vec![]).await;
        assert_eq!(r.status, 200, "path {path}");
        assert_eq!(
            r.header("x-hexfield-build"),
            Some("abc1234deadbeef"),
            "missing x-hexfield-build header on {path}"
        );
        if path == "/healthz" {
            assert_eq!(r.json()["build"], "abc1234deadbeef");
        }
    }
}

#[tokio::test]
async fn new_game_supports_custom_win_fame_and_friendly_bandit() {
    let srv = TestServer::start(ServerConfig::default()).await;

    // Out-of-range win_fame is rejected cleanly.
    let (bad_code, _) = api_call(
        srv.port,
        "new",
        Some(json!({ "opponents": 3, "win_fame": 25 })),
        None,
        &[],
    )
    .await;
    assert_eq!(bad_code, 400);

    // Valid custom options appear in view and persist across reload.
    let (code, st) = api_call(
        srv.port,
        "new",
        Some(json!({ "opponents": 3, "win_fame": 8, "friendly_bandit": true, "discard_limit": 9, "harbormaster": true })),
        None,
        &[],
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(st["win_fame"], 8);
    assert_eq!(st["friendly_bandit"], true);
    assert_eq!(st["discard_limit"], 9);
    assert_eq!(st["harbormaster_on"], true);
    assert_eq!(st["options"]["win_fame"], 8);
    assert_eq!(st["options"]["friendly_bandit"], true);
    assert_eq!(st["options"]["discard_limit"], 9);
    assert_eq!(st["options"]["harbormaster"], true);
}

#[tokio::test]
async fn online_spectator_emotes_and_rematch_preserve_keys_and_privacy() {
    let srv = TestServer::start(ServerConfig::default()).await;

    // 1. Create a 2-human + 1-bot online game and seat both players.
    let (c, st) = api_call(
        srv.port,
        "new",
        Some(json!({ "mode": "online", "humans": 2, "opponents": 1, "seed": 77, "name": "Host", "win_fame": 6 })),
        None,
        &[],
    )
    .await;
    assert_eq!(c, 200);
    let gid = st["gid"].as_str().unwrap().to_string();
    let (host_seat, host_key) = st["tokens"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.parse::<usize>().unwrap(), v.as_str().unwrap().to_string()))
        .next()
        .unwrap();

    let (jc, jst) = api_call(
        srv.port,
        &format!("join?g={gid}"),
        Some(json!({ "name": "Guest" })),
        None,
        &[],
    )
    .await;
    assert_eq!(jc, 200);
    let (guest_seat, guest_key) = jst["tokens"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.parse::<usize>().unwrap(), v.as_str().unwrap().to_string()))
        .next()
        .unwrap();
    assert_ne!(host_seat, guest_seat);

    // 2. Spectator mode (?watch=1) exposes public board without leaking hands/legal/tokens,
    // and rejects POST mutations.
    let (wc, wst) = api_call(srv.port, &format!("board?g={gid}&watch=1"), None, None, &[]).await;
    assert_eq!(wc, 200);
    assert_eq!(wst["spectator"], true);
    assert_eq!(wst["human"], -1);
    assert_eq!(wst["hand"], json!([0, 0, 0, 0, 0]));
    assert_eq!(wst["legal"], json!({}));
    assert!(wst.get("tokens").is_none());
    let (bad_post, _) = api_call(
        srv.port,
        &format!("act?g={gid}&watch=1"),
        Some(json!({ "action": ["end"] })),
        None,
        &[],
    )
    .await;
    assert_eq!(bad_post, 403);

    // 3. Preset emotes broadcast to players & spectators and enforce allowlist + cooldown.
    let (bad_em, _) = api_call(
        srv.port,
        &format!("emote?g={gid}"),
        Some(json!({ "kind": "invalid_script" })),
        Some(&guest_key),
        &[],
    )
    .await;
    assert_eq!(bad_em, 400);

    let (ec, est) = api_call(
        srv.port,
        &format!("emote?g={gid}"),
        Some(json!({ "kind": "wave" })),
        Some(&guest_key),
        &[],
    )
    .await;
    assert_eq!(ec, 200);
    assert_eq!(est["emote"]["kind"], "wave");
    assert_eq!(est["emote"]["seat"], guest_seat);

    let (cd_code, _) = api_call(
        srv.port,
        &format!("emote?g={gid}"),
        Some(json!({ "kind": "gg" })),
        Some(&guest_key),
        &[],
    )
    .await;
    assert_eq!(
        cd_code, 400,
        "cooldown should reject immediate second emote"
    );

    let (_, wst2) = api_call(srv.port, &format!("state?g={gid}&watch=1"), None, None, &[]).await;
    assert_eq!(wst2["emote"]["kind"], "wave");

    // 4. Rematch is rejected before game over, and rejected for non-hosts.
    let (early_rm, _) = api_call(
        srv.port,
        &format!("rematch?g={gid}"),
        Some(json!({})),
        Some(&host_key),
        &[],
    )
    .await;
    assert_eq!(early_rm, 400);

    // Finish the game quickly by muting bot offers and advancing via AI hints for both humans + step for bot.
    for key in [&host_key, &guest_key] {
        let _ = api_call(
            srv.port,
            &format!("settings?g={gid}"),
            Some(json!({ "mute_offers": true, "review": false })),
            Some(key),
            &[],
        )
        .await;
    }
    let game = srv.app.get(Some(&gid), Some("")).unwrap();
    let mut pilot = hexfield::ai::AIPlayer::new(
        Arc::clone(&game.lock().table.s.board),
        "medium",
        Some(&hexfield::rng::Seed::from_u64(1)),
        "balanced",
        None,
    )
    .unwrap();
    for _ in 0..800 {
        let (phase, actor, action_opt) = {
            let g = game.lock();
            let ph = g.table.s.phase;
            let ac = g.table.s.actor();
            if ph == hexfield::game::Phase::Over {
                (ph, ac, None)
            } else if ac == host_seat || ac == guest_seat {
                let (dec, _) = pilot.decide(&g.table.s);
                let act = match dec {
                    hexfield::ai::Decision::Propose { .. } => {
                        hexfield::game::Action::End.to_json_value()
                    }
                    hexfield::ai::Decision::Action(a) => a.to_json_value(),
                };
                (ph, ac, Some(act))
            } else {
                (ph, ac, None)
            }
        };
        if phase == hexfield::game::Phase::Over {
            break;
        }
        if let Some(act) = action_opt {
            let key = if actor == host_seat {
                &host_key
            } else {
                &guest_key
            };
            let (ac, resp) = api_call(
                srv.port,
                &format!("act?g={gid}"),
                Some(json!({ "action": act })),
                Some(key),
                &[],
            )
            .await;
            assert_eq!(ac, 200, "act {act} failed: {resp}");
        } else {
            let _ = api_call(
                srv.port,
                &format!("step?g={gid}"),
                Some(json!({})),
                Some(&host_key),
                &[],
            )
            .await;
        }
    }
    assert_eq!(game.lock().table.s.phase, hexfield::game::Phase::Over);

    // Non-host guest cannot start a rematch.
    let (guest_rm, _) = api_call(
        srv.port,
        &format!("rematch?g={gid}"),
        Some(json!({})),
        Some(&guest_key),
        &[],
    )
    .await;
    assert_eq!(guest_rm, 403, "non-host must not start a rematch");

    // Host starts rematch -> returns fresh game gid, sets rematch_gid on old game,
    // and preserves guest's existing bearer token without re-joining!
    let (rmc, rmst) = api_call(
        srv.port,
        &format!("rematch?g={gid}"),
        Some(json!({})),
        Some(&host_key),
        &[],
    )
    .await;
    assert_eq!(rmc, 200);
    let new_gid = rmst["gid"].as_str().unwrap().to_string();
    assert_ne!(new_gid, gid);
    assert_eq!(rmst["lobby"], false);
    assert_eq!(rmst["win_fame"], 6);

    let (_, old_guest_view) = api_call(
        srv.port,
        &format!("state?g={gid}"),
        None,
        Some(&guest_key),
        &[],
    )
    .await;
    assert_eq!(old_guest_view["rematch_gid"], new_gid);

    let (gc, new_guest_view) = api_call(
        srv.port,
        &format!("board?g={new_gid}"),
        None,
        Some(&guest_key),
        &[],
    )
    .await;
    assert_eq!(gc, 200);
    assert_eq!(new_guest_view["human"], guest_seat);
    assert_eq!(new_guest_view["lobby"], false);
}

#[tokio::test]
async fn online_turn_timer_and_midgame_bot_takeover() {
    let srv = TestServer::start(ServerConfig::default()).await;

    // Invalid turn timer rejected cleanly.
    let (bad_t, _) = api_call(
        srv.port,
        "new",
        Some(json!({ "mode": "online", "humans": 2, "opponents": 1, "turn_seconds": 45 })),
        None,
        &[],
    )
    .await;
    assert_eq!(bad_t, 400);

    // Valid 90s turn timer appears in view once lobby fills, and host can replace absent guest with a bot.
    let (c, st) = api_call(
        srv.port,
        "new",
        Some(json!({ "mode": "online", "humans": 2, "opponents": 1, "seed": 88, "name": "Host", "turn_seconds": 90 })),
        None,
        &[],
    )
    .await;
    assert_eq!(c, 200);
    let gid = st["gid"].as_str().unwrap().to_string();
    assert_eq!(st["turn_seconds"], 90);
    let (host_seat, host_key) = st["tokens"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.parse::<usize>().unwrap(), v.as_str().unwrap().to_string()))
        .next()
        .unwrap();
    assert_eq!(st["host_seat"], host_seat);

    // Cannot replace an unjoined seat while the lobby is still open.
    let other_seat = (host_seat + 1) % 3;
    let (early_rep, _) = api_call(
        srv.port,
        &format!("replace_bot?g={gid}"),
        Some(json!({ "seat": other_seat })),
        Some(&host_key),
        &[],
    )
    .await;
    assert_eq!(early_rep, 400);

    let (jc, jst) = api_call(
        srv.port,
        &format!("join?g={gid}"),
        Some(json!({ "name": "Guest" })),
        None,
        &[],
    )
    .await;
    assert_eq!(jc, 200);
    let (guest_seat, guest_key) = jst["tokens"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.parse::<usize>().unwrap(), v.as_str().unwrap().to_string()))
        .next()
        .unwrap();
    assert_eq!(jst["host_seat"], host_seat);
    assert!(jst["turn_left"].as_u64().unwrap() > 0 && jst["turn_left"].as_u64().unwrap() <= 90);

    // Play until at least one human decision has been recorded in undo history.
    for _ in 0..8 {
        let (_, cur) = api_call(
            srv.port,
            &format!("state?g={gid}"),
            None,
            Some(&host_key),
            &[],
        )
        .await;
        let actor = cur["actor"].as_u64().unwrap() as usize;
        if actor == host_seat {
            let v = cur["legal"]["settle"][0].as_u64().unwrap();
            let (ac, _) = api_call(
                srv.port,
                &format!("act?g={gid}"),
                Some(json!({ "action": ["settle", v] })),
                Some(&host_key),
                &[],
            )
            .await;
            assert_eq!(ac, 200);
            break;
        } else if actor == guest_seat {
            let (_, gcur) = api_call(
                srv.port,
                &format!("state?g={gid}"),
                None,
                Some(&guest_key),
                &[],
            )
            .await;
            let v = gcur["legal"]["settle"][0].as_u64().unwrap();
            let (ac, _) = api_call(
                srv.port,
                &format!("act?g={gid}"),
                Some(json!({ "action": ["settle", v] })),
                Some(&guest_key),
                &[],
            )
            .await;
            assert_eq!(ac, 200);
            break;
        } else {
            let (sc, _) = api_call(
                srv.port,
                &format!("step?g={gid}"),
                Some(json!({})),
                Some(&host_key),
                &[],
            )
            .await;
            assert_eq!(sc, 200);
        }
    }

    // Non-host cannot replace anyone; host cannot replace themselves.
    let (forb, _) = api_call(
        srv.port,
        &format!("replace_bot?g={gid}"),
        Some(json!({ "seat": host_seat })),
        Some(&guest_key),
        &[],
    )
    .await;
    assert_eq!(forb, 403);
    let (self_rep, _) = api_call(
        srv.port,
        &format!("replace_bot?g={gid}"),
        Some(json!({ "seat": host_seat })),
        Some(&host_key),
        &[],
    )
    .await;
    assert_eq!(self_rep, 400);

    // Host replaces guest mid-game -> seat becomes bot, pre-takeover history cleared, old guest key revoked.
    let (rc, rst) = api_call(
        srv.port,
        &format!("replace_bot?g={gid}"),
        Some(json!({ "seat": guest_seat })),
        Some(&host_key),
        &[],
    )
    .await;
    assert_eq!(rc, 200);
    assert_eq!(rst["players"][guest_seat]["bot"], true);
    assert_eq!(rst["can_undo"], false);
    let (revoked, _) = api_call(
        srv.port,
        &format!("state?g={gid}"),
        None,
        Some(&guest_key),
        &[],
    )
    .await;
    assert_eq!(revoked, 403);
}

#[tokio::test]
async fn account_prefs_roundtrip_over_http() {
    let srv = TestServer::start(ServerConfig {
        accounts: true,
        host_key: Some("prefs-secret-host-key-0123456789".into()),
        ..Default::default()
    })
    .await;

    // Unauthenticated POST /api/prefs is rejected with 401.
    let (unauth, _) = api_call(
        srv.port,
        "prefs",
        Some(json!({ "kidProfile": true })),
        None,
        &[],
    )
    .await;
    assert_eq!(unauth, 401);

    // Seed an account + session cookie directly via the server's Accounts store.
    let acc = srv.app.accounts.as_ref().unwrap();
    let (_, uid) = hexfield::web::accounts::generate_user_handle().unwrap();
    acc.create(&uid, "Amaira", b"cred-http-prefs", &[9u8; 64], 0)
        .unwrap();
    let tok = acc.start_session(&uid).unwrap();
    let cookie = format!("hexfield_session={tok}");

    let (c_me0, me0) = api_call(srv.port, "me", None, None, &[("Cookie", &cookie)]).await;
    assert_eq!(c_me0, 200);
    assert_eq!(me0["user"]["name"], "Amaira");
    assert_eq!(me0["prefs"], json!({}));

    let saved = json!({
        "kidProfile": true,
        "kidCoach": true,
        "voice": true,
        "voiceStyle": "captain",
        "color": 3,
        "emblem": "🚀",
        "newgame": { "win_fame": "8", "level": "easy" }
    });
    let (c_save, _) = api_call(
        srv.port,
        "prefs",
        Some(saved.clone()),
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(c_save, 200);

    let (c_me1, me1) = api_call(srv.port, "me", None, None, &[("Cookie", &cookie)]).await;
    assert_eq!(c_me1, 200);
    assert_eq!(me1["prefs"], saved);

    // Oversized preferences payload rejected with 400.
    let (c_big, _) = api_call(
        srv.port,
        "prefs",
        Some(json!({ "pad": "a".repeat(9000) })),
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(c_big, 400);
}

#[tokio::test]
async fn admin_plays_as_regular_account_and_spectator_summary_privacy() {
    let srv = TestServer::start(ServerConfig {
        accounts: true,
        host_key: Some(HOST_KEY.to_string()),
        ..ServerConfig::default()
    })
    .await;

    // Admin authenticates with host key AND signs up for their own passkey account:
    // auto-approved to host, games live in their passkey account across all devices!
    let mut admin = TestBrowser::new(srv.port);
    assert_eq!(
        admin
            .call("host", Some(json!({ "key": HOST_KEY })), &[])
            .await
            .status,
        200
    );
    let mut admin_auth = TestAuthenticator::new("localhost");
    assert_eq!(admin.sign_up("Puneet", &mut admin_auth).await.status, 200);
    let me = admin.call("me", None, &[]).await.json();
    assert_eq!(me["admin"], true);
    assert_eq!(me["host"], true);
    assert_eq!(me["user"]["name"], "Puneet");
    assert_eq!(me["user"]["host"], true);

    // GET /api/new returns 405 Method Not Allowed.
    let get_new = admin.call("new", None, &[]).await;
    assert_eq!(get_new.status, 405);

    // Admin creates a game -> uses account name ("Puneet") and account bucket.
    let created = admin
        .call(
            "new",
            Some(json!({ "opponents": 2, "seed": 11, "name": "Ignored" })),
            &[],
        )
        .await
        .json();
    let gid = created["gid"].as_str().unwrap().to_string();
    assert_eq!(
        created["players"][created["human"].as_u64().unwrap() as usize]["name"],
        "Puneet"
    );
    srv.app.live_game(&gid).unwrap().lock().save(true);

    // A second device signed in ONLY with the same passkey (no host cookie!) sees the exact same game!
    let mut ipad = TestBrowser::new(srv.port);
    assert_eq!(ipad.sign_in(&mut admin_auth).await.status, 200);
    let ipad_games = ipad.call("games", None, &[]).await.json()["games"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(ipad_games.len(), 1);
    assert_eq!(ipad_games[0]["id"], gid);

    // Resume returns own=true.
    let resumed = ipad
        .call("resume", Some(json!({ "id": gid })), &[])
        .await
        .json();
    assert_eq!(resumed["own"], true);

    // Spectator view emits tracker=null and never leaks seat-0 reviews at game over.
    let g = srv.app.live_game(&gid).unwrap();
    {
        let mut guard = g.lock();
        guard.table.rec.reviews.push(json!({
            "seat": 0, "at": 0, "delta": 1.2, "verdict": "blunder", "forced": false, "label": "settle 0", "best": "settle 1"
        }));
        guard.table.s.phase = hexfield::game::Phase::Over;
        guard.table.s.winner = Some(0);
    }
    let spec = g.lock().table.spectator_view(0);
    assert!(spec["tracker"].is_null(), "spectator tracker must be null");
    assert!(
        spec["summary"]["accuracy"].is_null(),
        "spectator summary must not leak seat-0 review accuracy"
    );
    assert_eq!(spec["summary"]["worst"], json!([]));
}
