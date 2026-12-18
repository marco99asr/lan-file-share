//! HTTP API on TCP 48910.
//!
//! | Method | Path                    | Purpose                                   |
//! |--------|-------------------------|-------------------------------------------|
//! | GET    | `/`                     | Minimal HTML listing (browser / phones)   |
//! | GET    | `/api/v1/hello`         | Liveness + identity + index revision      |
//! | GET    | `/api/v1/index`         | Shared items (gzip, ETag = revision)      |
//! | POST   | `/api/v1/notify`        | Push: "my rev changed" + activity events  |
//! | GET    | `/api/v1/tree/{id}`     | Recursive listing of a shared folder      |
//! | GET    | `/api/v1/file/{id}?p=`  | Download (Range/resume, optional gzip)    |
//! | GET    | `/api/v1/tunnel?id=`    | Upgrade to a reverse connection (tunnel)  |
//! | GET    | `/api/v1/sync/{sid}/manifest` | Sync folder manifest (gzip, ETag)   |
//! | GET    | `/api/v1/sync/{sid}/file?p=`  | File of a sync folder               |
//! | POST   | `/api/v1/sync/{sid}/join`     | Subscribe (owner only)              |
//! | POST   | `/api/v1/sync/{sid}/leave`    | Unsubscribe (owner only)            |
//! | POST   | `/api/v1/sync/{sid}/changed`  | "My copy changed": sync now         |

use crate::core::Core;
use crate::http::{self, Body, Headers, Req, Resp, CHUNK};
use crate::model::{Beacon, ItemKind, NotifyMsg, SyncMsg, PROTO};
use crate::util;
use bytes::Bytes;
use std::io::{Read, SeekFrom};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::io::AsyncSeekExt;

pub async fn run(core: Arc<Core>) {
    let addr = SocketAddr::from(([0, 0, 0, 0], core.node.port));
    let listener = match http::bind_listener(addr) {
        Ok(l) => l,
        Err(e) => {
            let msg = format!("Porta TCP {} non disponibile: {e}. Un'altra istanza è già in esecuzione?", core.node.port);
            log::error!("{msg}");
            core.diag.lock().unwrap_or_else(|p| p.into_inner()).tcp_error = Some(msg);
            core.mark_dirty();
            return;
        }
    };
    core.diag.lock().unwrap_or_else(|p| p.into_inner()).tcp_listening = true;
    log::info!("HTTP API listening on {addr}");
    http::serve(listener, move |req| {
        let core = core.clone();
        async move { route(core, req).await }
    })
    .await;
}

pub(crate) async fn route(core: Arc<Core>, req: Req) -> Resp {
    // Defense in depth on top of the firewall rule scoped to LocalSubnet.
    if !util::is_lan_ip(req.remote.ip()) {
        return Resp::status(403);
    }
    let path = req.path.as_str();
    match (req.method.as_str(), path) {
        ("GET" | "HEAD", "/") => home(&core),
        ("GET", "/api/v1/hello") => json(&core.beacon(false)),
        ("GET", "/api/v1/index") => index(&core, &req.headers),
        ("POST", "/api/v1/notify") => notify(&core, &req),
        ("GET", "/api/v1/tunnel") => tunnel(&core, &req),
        ("GET", p) if p.starts_with("/api/v1/tree/") => tree(&core, &p[13..], &req.headers).await,
        ("GET" | "HEAD", p) if p.starts_with("/api/v1/file/") => {
            let path = core.resolve_local(&p[13..], req.query.get("p").map(String::as_str));
            file(path, &req.headers).await
        }
        (m, p) if p.starts_with("/api/v1/sync/") => sync_route(&core, m, &p[13..], &req).await,
        _ => Resp::status(404),
    }
}

fn json<T: serde::Serialize>(v: &T) -> Resp {
    Resp::bytes(200, "application/json", serde_json::to_vec(v).unwrap_or_default())
}

fn accepts_gzip(h: &Headers) -> bool {
    h.get("accept-encoding")
        .map(|v| v.split(',').any(|t| t.trim().starts_with("gzip")))
        .unwrap_or(false)
}

fn json_bytes(h: &Headers, plain: Bytes, gz: Bytes) -> Resp {
    let r = if accepts_gzip(h) && !gz.is_empty() {
        Resp::bytes(200, "application/json", gz).header("Content-Encoding", "gzip")
    } else {
        Resp::bytes(200, "application/json", plain)
    };
    r.header("Vary", "Accept-Encoding")
}

fn index(core: &Core, h: &Headers) -> Resp {
    let (rev, plain, gz) = core.index_bytes();
    let etag = format!("\"{rev}\"");
    if h.get("if-none-match") == Some(etag.as_str()) {
        return Resp::status(304).header("ETag", etag);
    }
    json_bytes(h, plain, gz).header("ETag", etag)
}

fn notify(core: &Arc<Core>, req: &Req) -> Resp {
    let Ok(msg) = serde_json::from_slice::<NotifyMsg>(&req.body) else {
        return Resp::status(400);
    };
    if msg.proto != PROTO {
        return Resp::status(400);
    }
    // Apply a pushed index first, so `observe` sees the revision as loaded and
    // does not schedule a redundant pull.
    let leftover = msg.items.and_then(|items| core.apply_pushed_index(&msg.node.id, msg.rev, items));
    let beacon = Beacon {
        proto: msg.proto,
        node: msg.node,
        rev: msg.rev,
        bye: false,
    };
    core.observe(&beacon, req.remote.ip().to_canonical(), false);
    if let Some(items) = leftover {
        // First contact: the peer now exists. Applying the index here makes it
        // visible even if the pull scheduled by `observe` cannot connect back.
        core.apply_pushed_index(&beacon.node.id, beacon.rev, items);
    }
    if !msg.events.is_empty() {
        core.ingest_events(msg.events);
    }
    Resp::status(204)
}

/// A peer that cannot accept inbound connections offers us this socket:
/// after the 101 it serves HTTP on it and our client uses it for that peer.
fn tunnel(core: &Arc<Core>, req: &Req) -> Resp {
    let Some(id) = req.query.get("id").filter(|i| !i.is_empty() && **i != core.node.id) else {
        return Resp::status(400);
    };
    let port = req.query.get("port").and_then(|p| p.parse().ok()).unwrap_or(crate::model::PORT);
    let key = core.tunnel_key(id, req.remote.ip().to_canonical(), port);
    let (tx, rx) = tokio::sync::oneshot::channel();
    let core = core.clone();
    crate::util::spawn(async move {
        if let Ok(raw) = rx.await {
            core.http.adopt_tunnel(key, raw);
        }
    });
    let mut r = Resp::status(101);
    r.body = Body::Upgrade(tx);
    r
}

async fn sync_route(core: &Arc<Core>, method: &str, rest: &str, req: &Req) -> Resp {
    let Some((sid, action)) = rest.split_once('/') else {
        return Resp::status(404);
    };
    match (method, action) {
        ("GET", "manifest") => {
            let Some((rev, plain, gz)) = core.sync.manifest_bytes(sid, &core.node.id) else {
                return Resp::status(404);
            };
            let etag = format!("\"{rev}\"");
            if req.headers.get("if-none-match") == Some(etag.as_str()) {
                return Resp::status(304).header("ETag", etag);
            }
            json_bytes(&req.headers, plain, gz).header("ETag", etag)
        }
        ("GET" | "HEAD", "file") => {
            let rel = req.query.get("p").map(String::as_str).unwrap_or("");
            file(core.sync.resolve(sid, rel), &req.headers).await
        }
        ("POST", "join" | "leave" | "changed") => {
            let Ok(msg) = serde_json::from_slice::<SyncMsg>(&req.body) else {
                return Resp::status(400);
            };
            if action == "changed" {
                return Resp::status(if core.sync.wake(sid) { 204 } else { 404 });
            }
            Resp::status(crate::sync::on_membership(core, sid, msg, action == "join"))
        }
        _ => Resp::status(404),
    }
}

async fn tree(core: &Core, id: &str, h: &Headers) -> Resp {
    let Some(share) = core.find_local(id) else {
        return Resp::status(404);
    };
    if share.item.kind != ItemKind::Dir {
        return Resp::status(400);
    }
    let gz = accepts_gzip(h);
    let built = tokio::task::spawn_blocking(move || {
        let (entries, _, _) = util::walk_tree(&share.path);
        let plain = serde_json::to_vec(&entries).unwrap_or_default();
        let packed = if gz { crate::net::gzip(&plain) } else { Vec::new() };
        (Bytes::from(plain), Bytes::from(packed))
    })
    .await;
    match built {
        Ok((plain, packed)) => json_bytes(h, plain, packed),
        Err(_) => Resp::status(500),
    }
}

/// Parses `bytes=start-[end]` / `bytes=-suffix` (single range only).
fn parse_range(v: &str, len: u64) -> Option<(u64, u64)> {
    let spec = v.trim().strip_prefix("bytes=")?;
    if spec.contains(',') || len == 0 {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (start, end) = if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        (len.saturating_sub(n), len - 1)
    } else {
        let s: u64 = a.parse().ok()?;
        let e: u64 = if b.is_empty() { len - 1 } else { b.parse().ok()? };
        (s, e.min(len - 1))
    };
    (start <= end && start < len).then_some((start, end))
}

async fn file(path: Option<std::path::PathBuf>, h: &Headers) -> Resp {
    let Some(path) = path else {
        return Resp::status(404);
    };
    let Ok(meta) = tokio::fs::metadata(&path).await else {
        return Resp::status(404);
    };
    if !meta.is_file() {
        return Resp::status(400);
    }
    let len = meta.len();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let Ok(mut f) = tokio::fs::File::open(&path).await else {
        return Resp::status(404);
    };
    let base = |status: u16| {
        Resp::status(status)
            .header("Content-Type", "application/octet-stream")
            .header("Accept-Ranges", "bytes")
            .header("X-Lfs-Size", len.to_string())
            .header("Content-Disposition", format!("attachment; filename*=UTF-8''{}", util::pct_encode(&name)))
    };

    // 1) Range request (resume): raw bytes.
    if let Some(range) = h.get("range") {
        let Some((start, end)) = parse_range(range, len) else {
            return Resp::status(416).header("Content-Range", format!("bytes */{len}"));
        };
        if f.seek(SeekFrom::Start(start)).await.is_err() {
            return Resp::status(500);
        }
        let count = end - start + 1;
        let mut r = base(206).header("Content-Range", format!("bytes {start}-{end}/{len}"));
        r.body = Body::File(f, count);
        return r;
    }

    // 2) Compressible type and the client accepts gzip: compress on the fly
    //    in a blocking thread, streamed chunked through a bounded channel.
    if len > 16 * 1024 && accepts_gzip(h) && util::is_compressible(&name) {
        drop(f);
        let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Bytes>>(8);
        tokio::task::spawn_blocking(move || gzip_stream(path, tx));
        let mut r = base(200).header("Content-Encoding", "gzip");
        r.body = Body::Stream(rx);
        return r;
    }

    // 3) Plain stream with known length.
    let mut r = base(200);
    r.body = Body::File(f, len);
    r
}

fn gzip_stream(path: std::path::PathBuf, tx: tokio::sync::mpsc::Sender<std::io::Result<Bytes>>) {
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;
    let mut file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) => {
            let _ = tx.blocking_send(Err(e));
            return;
        }
    };
    // Level 1: on a LAN throughput matters more than ratio.
    let mut enc = GzEncoder::new(Vec::with_capacity(CHUNK), Compression::fast());
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                let _ = tx.blocking_send(Err(e));
                return;
            }
        };
        if enc.write_all(&buf[..n]).is_err() {
            return;
        }
        let out = enc.get_mut();
        if out.len() >= CHUNK / 2 {
            let chunk = Bytes::from(std::mem::replace(out, Vec::with_capacity(CHUNK)));
            if tx.blocking_send(Ok(chunk)).is_err() {
                return; // client went away
            }
        }
    }
    match enc.finish() {
        Ok(rest) if !rest.is_empty() => {
            let _ = tx.blocking_send(Ok(Bytes::from(rest)));
        }
        Ok(_) => {}
        Err(e) => {
            let _ = tx.blocking_send(Err(e));
        }
    }
}

fn home(core: &Core) -> Resp {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let mut rows = String::new();
    for item in core.local_items() {
        let size = human(item.size);
        if item.kind == ItemKind::File {
            rows.push_str(&format!(
                "<tr><td><a href=\"/api/v1/file/{}\">{}</a></td><td>{}</td></tr>",
                item.id,
                esc(&item.name),
                size
            ));
        } else {
            rows.push_str(&format!(
                "<tr><td>&#128193; {} <small>({} file &mdash; scaricabile dall'app)</small></td><td>{}</td></tr>",
                esc(&item.name),
                item.files,
                size
            ));
        }
    }
    let html = format!(
        r#"<!doctype html><html lang="it"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>{name} - LAN File Share</title>
<style>body{{font-family:Segoe UI,system-ui,sans-serif;background:#0d1117;color:#e6edf3;margin:0;padding:32px}}
h1{{font-weight:600;font-size:20px}}table{{border-collapse:collapse;width:100%;max-width:900px}}
td{{padding:10px 12px;border-bottom:1px solid #30363d}}a{{color:#7aa2ff;text-decoration:none}}small{{color:#8b949e}}</style>
</head><body><h1>&#128225; {name} &mdash; LAN File Share</h1><p><small>Il nodo &egrave; raggiungibile: rete e firewall OK.</small></p>
<table>{rows}</table></body></html>"#,
        name = esc(&core.node.name),
        rows = rows
    );
    Resp::bytes(200, "text/html; charset=utf-8", html)
}

fn human(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

#[cfg(test)]
mod tests {
    use super::parse_range;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-", 10), Some((0, 9)));
        assert_eq!(parse_range("bytes=5-7", 10), Some((5, 7)));
        assert_eq!(parse_range("bytes=-3", 10), Some((7, 9)));
        assert_eq!(parse_range("bytes=10-", 10), None);
        assert_eq!(parse_range("bytes=0-1,3-4", 10), None);
    }
}
