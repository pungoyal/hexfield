//! Hexfield web server binary (plus `--healthcheck` and `--backup` sub-modes for containers).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use serde_json::Value;
use tokio::net::TcpListener;

use hexfield::VERSION;
use hexfield::backup;
use hexfield::store;
use hexfield::web::server::{
    App, DEFAULT_HOST, DEFAULT_PORT, MIN_HOST_KEY, ServerConfig, lan_address, serve_with_shutdown,
    shutdown_signal,
};

#[derive(Debug, Parser)]
#[command(
    name = "hexfield-web",
    about = "Hexfield in the browser",
    disable_version_flag = true
)]
struct Args {
    /// Interface address to bind when `--lan` is not set.
    #[arg(long, default_value = DEFAULT_HOST)]
    host: String,

    /// TCP port to listen on (0 picks an ephemeral port).
    #[arg(long, default_value_t = DEFAULT_PORT)]
    port: u16,

    /// Listen on every interface so other devices on your network can join online games.
    #[arg(long)]
    lan: bool,

    /// Don't open a browser tab on startup.
    #[arg(long = "no-browser")]
    no_browser: bool,

    /// Don't write games to disk.
    #[arg(long = "no-save")]
    no_save: bool,

    /// Host key for a server you can't sit at (defaults to HEXFIELD_HOST_KEY).
    #[arg(long = "host-key", value_name = "KEY")]
    host_key: Option<String>,

    /// Enable passkey player accounts (requires --host-key / HEXFIELD_HOST_KEY).
    #[arg(long)]
    accounts: bool,

    /// Trust X-Forwarded-For / X-Real-IP from any peer (reverse-proxy deployment).
    #[arg(long = "behind-proxy")]
    behind_proxy: bool,

    /// Domain name this server is reached by (repeatable).
    #[arg(long = "allow-host", value_name = "NAME")]
    allow_host: Vec<String>,

    /// Log every request.
    #[arg(short = 'v', long)]
    verbose: bool,

    /// Print version and exit.
    #[arg(long)]
    version: bool,

    /// Check http://127.0.0.1:<port>/healthz (2s timeout); exit 0 iff 200 with {"ok": true}.
    #[arg(long)]
    healthcheck: bool,

    /// Back up SOURCE into DEST/hexfield-<UTC>.tar.gz and prune old archives.
    #[arg(long, num_args = 2, value_names = ["SOURCE", "DEST"])]
    backup: Option<Vec<PathBuf>>,
}

/// Probe `http://127.0.0.1:<port>/healthz` using plain `TcpStream` (2s timeout).
fn run_healthcheck(port: u16) -> ExitCode {
    let timeout = Duration::from_secs(2);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, timeout) else {
        return ExitCode::FAILURE;
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let req =
        format!("GET /healthz HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(req.as_bytes()).is_err() {
        return ExitCode::FAILURE;
    }

    let mut resp = Vec::new();
    if stream.read_to_end(&mut resp).is_err() {
        return ExitCode::FAILURE;
    }
    let Some(header_end) = resp.windows(4).position(|w| w == b"\r\n\r\n") else {
        return ExitCode::FAILURE;
    };
    let head = String::from_utf8_lossy(&resp[..header_end]);
    let mut lines = head.lines();
    let Some(status_line) = lines.next() else {
        return ExitCode::FAILURE;
    };
    let mut parts = status_line.split_whitespace();
    let _http = parts.next();
    if parts.next() != Some("200") {
        return ExitCode::FAILURE;
    }

    let is_chunked = lines.any(|l| {
        let low = l.to_ascii_lowercase();
        low.starts_with("transfer-encoding:") && low.contains("chunked")
    });
    let raw_body = &resp[header_end + 4..];
    let body_bytes = if is_chunked {
        let Some(decoded) = decode_chunked(raw_body) else {
            return ExitCode::FAILURE;
        };
        decoded
    } else {
        raw_body.to_vec()
    };

    let Ok(val) = serde_json::from_slice::<Value>(&body_bytes) else {
        return ExitCode::FAILURE;
    };
    if val.get("ok").and_then(Value::as_bool) == Some(true) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn decode_chunked(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let crlf = data.windows(2).position(|w| w == b"\r\n")?;
        let size_line = std::str::from_utf8(&data[..crlf]).ok()?.trim();
        let size_hex = size_line.split(';').next()?.trim();
        let size = usize::from_str_radix(size_hex, 16).ok()?;
        data = &data[crlf + 2..];
        if size == 0 {
            return Some(out);
        }
        if data.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

fn percent_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn open_browser(url: String) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        #[cfg(target_os = "macos")]
        let cmd = "open";
        #[cfg(not(target_os = "macos"))]
        let cmd = "xdg-open";
        let _ = Command::new(cmd)
            .arg(&url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    });
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();

    if args.version {
        println!("hexfield {VERSION}");
        return ExitCode::SUCCESS;
    }

    if args.healthcheck {
        return run_healthcheck(args.port);
    }

    if let Some(paths) = args.backup {
        let source = &paths[0];
        let dest = &paths[1];
        return match backup::backup_default(source, dest) {
            Ok(path) => {
                println!("backed up to {}", path.display());
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("hexfield-web: backup failed: {err}");
                ExitCode::FAILURE
            }
        };
    }

    let host_key = args
        .host_key
        .or_else(|| std::env::var("HEXFIELD_HOST_KEY").ok())
        .filter(|k| !k.is_empty());

    if let Some(ref key) = host_key
        && key.len() < MIN_HOST_KEY
    {
        eprintln!(
            "hexfield-web: error: the host key must be at least {MIN_HOST_KEY} characters; make one with:  openssl rand -base64 24"
        );
        return ExitCode::from(2);
    }

    if args.accounts && host_key.is_none() {
        eprintln!(
            "hexfield-web: error: --accounts needs a host key: whoever holds it is the admin"
        );
        return ExitCode::from(2);
    }

    let bind_host = if args.lan {
        "0.0.0.0".to_string()
    } else {
        args.host.clone()
    };

    let listener = match TcpListener::bind((bind_host.as_str(), args.port)).await {
        Ok(l) => l,
        Err(err) => {
            eprintln!(
                "hexfield-web: can't listen on {bind_host}:{}: {err}\n  (is another copy running? try --port)",
                args.port
            );
            return ExitCode::FAILURE;
        }
    };

    let actual_port = listener.local_addr().map_or(args.port, |a| a.port());
    let lan_ip = if args.lan { lan_address() } else { None };
    let home_dir = store::home();

    let config = ServerConfig {
        persist: !args.no_save,
        lan: lan_ip.clone(),
        host_key: host_key.clone(),
        accounts: args.accounts,
        behind_proxy: args.behind_proxy,
        allow_hosts: args.allow_host,
        verbose: args.verbose,
        home_dir: home_dir.clone(),
        static_dir: None,
        build: None,
    };

    let app = match App::new(config) {
        Ok(a) => Arc::new(a),
        Err(err) => {
            eprintln!("hexfield-web: failed to initialize server: {err}");
            return ExitCode::FAILURE;
        }
    };

    if app.persist {
        let _ = store::prune_in(&home_dir, store::KEEP, "");
    }

    let display_host = if args.lan { "127.0.0.1" } else { &args.host };
    let mut url = format!("http://{display_host}:{actual_port}/");
    println!("  Hexfield web UI running at {url}  (Ctrl+C to stop)");
    if args.lan {
        let addr_display = lan_ip.as_deref().unwrap_or("<this machine>");
        println!(
            "  Others on your network can join an online game at http://{addr_display}:{actual_port}/  (they need the invite link from the game)"
        );
    }
    if let Some(ref key) = host_key {
        url.push_str("#host=");
        url.push_str(&percent_encode_component(key));
        println!(
            "  Host key set: open  /#host=<your key>  once in the browser that runs the games"
        );
    }
    if app.persist
        && let Ok(dir) = store::games_dir_in(&home_dir, "")
    {
        println!("  Games are saved in {}", dir.display());
    }
    let _ = std::io::stdout().flush();

    if !args.no_browser {
        open_browser(url);
    }

    let res = serve_with_shutdown(listener, Arc::clone(&app), shutdown_signal()).await;
    println!("\n  bye");
    app.close();

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("hexfield-web: server error: {err}");
            ExitCode::FAILURE
        }
    }
}
