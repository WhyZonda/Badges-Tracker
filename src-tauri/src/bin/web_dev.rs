use badges_tracker_lib::miner::MinerController;
use badges_tracker_lib::state::{AppStore, SharedStore};
use badges_tracker_lib::{dispatch_http_api, AppCtx};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::RwLock;

const ALLOWED_HOSTS: [&str; 2] = ["127.0.0.1:8765", "localhost:8765"];
const ALLOWED_ORIGINS: [&str; 2] = ["http://127.0.0.1:8765", "http://localhost:8765"];

fn resolve_ui_dir() -> PathBuf {
    for p in ["ui", "../ui"] {
        let pb = PathBuf::from(p);
        if pb.join("index.html").exists() {
            return pb.canonicalize().unwrap_or(pb);
        }
    }
    PathBuf::from("../ui")
}

fn header_value<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    headers.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k.trim().eq_ignore_ascii_case(name) {
            Some(v.trim())
        } else {
            None
        }
    })
}

async fn handle_conn(mut stream: tokio::net::TcpStream, ctx: Arc<AppCtx>, ui_dir: PathBuf) {
    let mut buf = vec![0u8; 65536];
    let Ok(n) = stream.read(&mut buf).await else { return };
    if n == 0 {
        return;
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let (hdr_block, body_str) = match req.split_once("\r\n\r\n") {
        Some((h, b)) => (h, b),
        None => (req.as_ref(), ""),
    };

    // Strict Host check to mitigate DNS rebinding against local dev server
    if let Some(host) = header_value(hdr_block, "host") {
        if !ALLOWED_HOSTS.iter().any(|h| h.eq_ignore_ascii_case(host)) {
            let _ = stream
                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 9\r\nConnection: close\r\n\r\nForbidden")
                .await;
            return;
        }
    }

    let first_line = hdr_block.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let raw_path = parts.next().unwrap_or("/");
    let path = raw_path.split(['?', '#']).next().unwrap_or("/");

    if method == "POST" && path.starts_with("/api/") {
        if let Some(origin) = header_value(hdr_block, "origin") {
            if !ALLOWED_ORIGINS.iter().any(|o| o.eq_ignore_ascii_case(origin)) {
                let _ = stream
                    .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 9\r\nConnection: close\r\n\r\nForbidden")
                    .await;
                return;
            }
        }
        let ctype = header_value(hdr_block, "content-type").unwrap_or("");
        if !ctype.to_ascii_lowercase().starts_with("application/json") {
            let _ = stream
                .write_all(b"HTTP/1.1 415 Unsupported Media Type\r\nContent-Length: 22\r\nConnection: close\r\n\r\nUnsupported Media Type")
                .await;
            return;
        }
        let cmd = path.trim_start_matches("/api/");
        let args: Value = serde_json::from_str(body_str.trim()).unwrap_or_else(|_| json!({}));
        let (status, payload) = match dispatch_http_api(&ctx, cmd, args).await {
            Ok(v) => ("200 OK", json!({ "ok": true, "data": v }).to_string()),
            Err(e) => ("400 Bad Request", json!({ "ok": false, "error": e }).to_string()),
        };
        let resp = format!(
            "HTTP/1.1 {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{}",
            status,
            payload.len(),
            payload
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        return;
    }

    let rel = match path {
        "/" | "/index.html" => "index.html",
        p => p.trim_start_matches('/'),
    };
    let candidate = ui_dir.join(rel);
    let Ok(canonical) = candidate.canonicalize() else {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nNot Found").await;
        return;
    };
    if !canonical.starts_with(&ui_dir) {
        let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 9\r\nConnection: close\r\n\r\nForbidden").await;
        return;
    }

    if let Ok(bytes) = tokio::fs::read(&canonical).await {
        let name = canonical.to_string_lossy();
        let ctype = if name.ends_with(".css") {
            "text/css; charset=utf-8"
        } else if name.ends_with(".js") {
            "application/javascript; charset=utf-8"
        } else if name.ends_with(".png") {
            "image/png"
        } else {
            "text/html; charset=utf-8"
        };
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
            ctype,
            bytes.len()
        );
        let _ = stream.write_all(hdr.as_bytes()).await;
        let _ = stream.write_all(&bytes).await;
    } else {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nNot Found").await;
    }
}

#[tokio::main]
async fn main() {
    let store: SharedStore = Arc::new(RwLock::new(AppStore::load()));
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .expect("reqwest client");
    let miner = MinerController::new(store.clone(), http.clone(), None);
    let badges_cache = Arc::new(RwLock::new(None));
    let drops_cache = Arc::new(RwLock::new(None));
    let ctx = Arc::new(AppCtx { store, miner, http, badges_cache, drops_cache });
    ctx.spawn_prefetch();
    let ui_dir = resolve_ui_dir();

    let addr = "127.0.0.1:8765";
    let listener = TcpListener::bind(addr).await.expect("bind 127.0.0.1:8765");
    println!("Badges Tracker Web Dev server running at http://{}", addr);

    loop {
        if let Ok((stream, _)) = listener.accept().await {
            let c = ctx.clone();
            let u = ui_dir.clone();
            tokio::spawn(async move { handle_conn(stream, c, u).await });
        }
    }
}
