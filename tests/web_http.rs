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
use flate2::read::GzDecoder;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{DerSignature, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use hexfield::web::passkey::{self, b64u};
use hexfield::web::server::{
    App, BURST, BucketKey, MAX_BODY, RATE, SECURITY_HEADERS, SIGNUP_BURST, ServerConfig,
    client_key, remote_addr, serve_with_shutdown,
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
    for path in ["/../server.py", "/%2e%2e/server.py", "/js/../../server.py"] {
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
