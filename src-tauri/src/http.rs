//! Minimal, allocation-conscious HTTP/1.1 server and client on tokio.
//!
//! Why not hyper/axum: in this offline build environment the crates needed by
//! hyper's client (`want`, `try-lock`, `ipnet`) are not available, and our
//! protocol is tiny and fully under our control. Supported subset:
//! * request/response heads, `Content-Length` and `Transfer-Encoding: chunked`;
//! * persistent connections (keep-alive) with a small client pool;
//! * large-buffer file streaming (256 KiB reads written straight to the socket);
//! * reverse connections ("tunnels"): a peer that cannot accept inbound
//!   connections dials us, upgrades the socket and then *serves* HTTP on it;
//!   our client keeps such sockets in the pool and uses them like any other.

use bytes::Bytes;
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::{oneshot, Notify};

pub const CHUNK: usize = 256 * 1024;
const MAX_HEAD: usize = 32 * 1024;
const MAX_REQ_BODY: usize = 4 * 1024 * 1024;
const SERVER_IDLE: Duration = Duration::from_secs(30);
const POOL_IDLE: Duration = Duration::from_secs(20);
/// Idle tunnels are trusted for less time than the opener keeps them open
/// (`tunnel::TUNNEL_IDLE`), so we never write into a socket being closed.
const TUNNEL_POOL_IDLE: Duration = Duration::from_secs(60);
/// After a failed direct connect, go straight to tunnels for this long.
const DIRECT_RETRY: Duration = Duration::from_secs(120);
/// A tunnel adopted this recently means the peer is maintaining them.
const TUNNEL_RECENT: Duration = Duration::from_secs(180);
const TUNNEL_WAIT: Duration = Duration::from_secs(5);

// ===================================================================== shared

#[derive(Debug, Default, Clone)]
pub struct Headers(Vec<(String, String)>);

impl Headers {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn push(&mut self, k: impl Into<String>, v: impl Into<String>) {
        self.0.push((k.into(), v.into()));
    }
    fn has_token(&self, name: &str, token: &str) -> bool {
        self.get(name)
            .map(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case(token)))
            .unwrap_or(false)
    }
}

/// Reads one head block (start line + headers). `Ok(None)` on clean EOF.
async fn read_head<R: AsyncRead + Unpin>(r: &mut BufReader<R>) -> io::Result<Option<(String, Headers)>> {
    let mut line = Vec::with_capacity(256);
    let mut total = 0usize;
    let mut start = String::new();
    let mut headers = Headers::default();
    loop {
        line.clear();
        let n = r.read_until(b'\n', &mut line).await?;
        if n == 0 {
            return if start.is_empty() && total == 0 {
                Ok(None)
            } else {
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "head troncato"))
            };
        }
        total += n;
        if total > MAX_HEAD {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "head troppo grande"));
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\r', '\n']);
        if start.is_empty() {
            if text.is_empty() {
                continue; // tolerate stray CRLF between requests
            }
            start = text.to_string();
            continue;
        }
        if text.is_empty() {
            return Ok(Some((start, headers)));
        }
        if let Some((k, v)) = text.split_once(':') {
            headers.push(k.trim(), v.trim());
        }
    }
}

fn reason(code: u16) -> &'static str {
    match code {
        101 => "Switching Protocols",
        200 => "OK",
        204 => "No Content",
        206 => "Partial Content",
        304 => "Not Modified",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        416 => "Range Not Satisfiable",
        500 => "Internal Server Error",
        _ => "Unknown",
    }
}

// ===================================================================== server

pub struct Req {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: Headers,
    pub body: Vec<u8>,
    pub remote: SocketAddr,
}

pub enum Body {
    Empty,
    Bytes(Bytes),
    /// File region streamed with a known length.
    File(tokio::fs::File, u64),
    /// Unknown length: sent chunked.
    Stream(tokio::sync::mpsc::Receiver<io::Result<Bytes>>),
    /// Protocol switch: after the 101 head the raw socket is handed over.
    Upgrade(oneshot::Sender<RawConn>),
}

/// A connected socket detached from the HTTP machinery (tunnel hand-over).
pub struct RawConn {
    r: BufReader<OwnedReadHalf>,
    w: OwnedWriteHalf,
}

/// Bookkeeping for a tunnel we serve on: `idle` counts sockets waiting for a
/// request, `kick` wakes the tunnel manager when one gets used.
pub struct TunnelHooks {
    pub idle: Arc<AtomicUsize>,
    pub kick: Arc<Notify>,
}

pub struct Resp {
    pub status: u16,
    pub headers: Headers,
    pub body: Body,
}

impl Resp {
    pub fn status(status: u16) -> Self {
        Self { status, headers: Headers::default(), body: Body::Empty }
    }
    pub fn bytes(status: u16, content_type: &str, data: impl Into<Bytes>) -> Self {
        let mut r = Self::status(status);
        r.headers.push("Content-Type", content_type);
        r.body = Body::Bytes(data.into());
        r
    }
    pub fn header(mut self, k: &str, v: impl Into<String>) -> Self {
        self.headers.push(k, v);
        self
    }
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
                if let Some(v) = hex {
                    out.push(v);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_target(target: &str) -> (String, HashMap<String, String>) {
    let (path, q) = target.split_once('?').unwrap_or((target, ""));
    let mut query = HashMap::new();
    for pair in q.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        query.insert(percent_decode(k), percent_decode(v));
    }
    (percent_decode(path), query)
}

pub fn bind_listener(addr: SocketAddr) -> io::Result<TcpListener> {
    let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, Some(socket2::Protocol::TCP))?;
    // No SO_REUSEADDR on Windows: it would let a second instance steal the port.
    s.set_tcp_nodelay(true)?;
    s.set_send_buffer_size(1 << 20).ok();
    s.bind(&addr.into())?;
    s.listen(512)?;
    s.set_nonblocking(true)?;
    TcpListener::from_std(s.into())
}

pub async fn serve<F, Fut>(listener: TcpListener, handler: F)
where
    F: Fn(Req) -> Fut + Clone + Send + Sync + 'static,
    Fut: std::future::Future<Output = Resp> + Send,
{
    loop {
        let (stream, remote) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                log::debug!("accept: {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let h = handler.clone();
        tokio::spawn(async move {
            if let Err(e) = serve_conn(stream, remote, h).await {
                log::debug!("conn {remote}: {e}");
            }
        });
    }
}

async fn serve_conn<F, Fut>(stream: TcpStream, remote: SocketAddr, handler: F) -> io::Result<()>
where
    F: Fn(Req) -> Fut,
    Fut: std::future::Future<Output = Resp>,
{
    let _ = stream.set_nodelay(true);
    let (r, w) = stream.into_split();
    let reader = BufReader::with_capacity(16 * 1024, r);
    serve_stream(reader, w, remote, handler, None, SERVER_IDLE).await
}

/// Serves HTTP on a tunnel we opened towards `remote` (see `tunnel.rs`).
pub async fn serve_tunnel<F, Fut>(raw: RawConn, remote: SocketAddr, handler: F, hooks: TunnelHooks, idle: Duration) -> io::Result<()>
where
    F: Fn(Req) -> Fut,
    Fut: std::future::Future<Output = Resp>,
{
    serve_stream(raw.r, raw.w, remote, handler, Some(&hooks), idle).await
}

async fn serve_stream<F, Fut>(
    mut reader: BufReader<OwnedReadHalf>,
    mut w: OwnedWriteHalf,
    remote: SocketAddr,
    handler: F,
    hooks: Option<&TunnelHooks>,
    idle: Duration,
) -> io::Result<()>
where
    F: Fn(Req) -> Fut,
    Fut: std::future::Future<Output = Resp>,
{
    loop {
        if let Some(t) = hooks {
            t.idle.fetch_add(1, Ordering::AcqRel);
        }
        let head = tokio::time::timeout(idle, read_head(&mut reader)).await;
        if let Some(t) = hooks {
            t.idle.fetch_sub(1, Ordering::AcqRel);
            if matches!(head, Ok(Ok(Some(_)))) {
                t.kick.notify_one(); // in use: the manager opens a spare one
            }
        }
        let head = match head {
            Err(_) | Ok(Ok(None)) => return Ok(()),
            Ok(Err(e)) => return Err(e),
            Ok(Ok(Some(h))) => h,
        };
        let (start, headers) = head;
        let mut parts = start.split_whitespace();
        let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next()) else {
            write_resp(&mut w, Resp::status(400), false, false).await?;
            return Ok(());
        };
        let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        if len > MAX_REQ_BODY || headers.has_token("transfer-encoding", "chunked") {
            write_resp(&mut w, Resp::status(413), false, false).await?;
            return Ok(());
        }
        let mut body = vec![0u8; len];
        if len > 0 {
            tokio::time::timeout(SERVER_IDLE, reader.read_exact(&mut body))
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "body timeout"))??;
        }
        let keep = version == "HTTP/1.1" && !headers.has_token("connection", "close");
        let is_head = method == "HEAD";
        let (path, query) = parse_target(target);
        let req = Req {
            method: method.to_string(),
            path,
            query,
            headers,
            body,
            remote,
        };
        let mut resp = handler(req).await;
        if matches!(resp.body, Body::Upgrade(_)) {
            let Body::Upgrade(tx) = std::mem::replace(&mut resp.body, Body::Empty) else { unreachable!() };
            w.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: lfs-tunnel\r\n\r\n").await?;
            w.flush().await?;
            let _ = tx.send(RawConn { r: reader, w });
            return Ok(());
        }
        write_resp(&mut w, resp, keep, is_head).await?;
        if !keep {
            let _ = w.shutdown().await;
            return Ok(());
        }
    }
}

async fn write_resp<W: AsyncWrite + Unpin>(w: &mut W, resp: Resp, keep: bool, is_head: bool) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {} {}\r\n", resp.status, reason(resp.status));
    for (k, v) in &resp.headers.0 {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    let chunked = matches!(resp.body, Body::Stream(_));
    match &resp.body {
        Body::Empty if resp.status != 204 && resp.status != 304 => head.push_str("Content-Length: 0\r\n"),
        Body::Empty => {}
        Body::Bytes(b) => head.push_str(&format!("Content-Length: {}\r\n", b.len())),
        Body::File(_, len) => head.push_str(&format!("Content-Length: {len}\r\n")),
        Body::Stream(_) => head.push_str("Transfer-Encoding: chunked\r\n"),
        Body::Upgrade(_) => head.push_str("Content-Length: 0\r\n"),
    }
    head.push_str(if keep { "Connection: keep-alive\r\n\r\n" } else { "Connection: close\r\n\r\n" });

    if is_head {
        w.write_all(head.as_bytes()).await?;
        return w.flush().await;
    }
    match resp.body {
        Body::Empty | Body::Upgrade(_) => w.write_all(head.as_bytes()).await?,
        Body::Bytes(b) => {
            // Small bodies: one write (single TCP segment where possible).
            if b.len() <= 64 * 1024 {
                let mut buf = Vec::with_capacity(head.len() + b.len());
                buf.extend_from_slice(head.as_bytes());
                buf.extend_from_slice(&b);
                w.write_all(&buf).await?;
            } else {
                w.write_all(head.as_bytes()).await?;
                w.write_all(&b).await?;
            }
        }
        Body::File(mut f, len) => {
            w.write_all(head.as_bytes()).await?;
            let mut remaining = len;
            let mut buf = vec![0u8; CHUNK];
            while remaining > 0 {
                let want = remaining.min(CHUNK as u64) as usize;
                let n = f.read(&mut buf[..want]).await?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "file accorciato durante l'invio"));
                }
                w.write_all(&buf[..n]).await?;
                remaining -= n as u64;
            }
        }
        Body::Stream(mut rx) => {
            debug_assert!(chunked);
            w.write_all(head.as_bytes()).await?;
            while let Some(item) = rx.recv().await {
                let data = item?;
                if data.is_empty() {
                    continue;
                }
                w.write_all(format!("{:X}\r\n", data.len()).as_bytes()).await?;
                w.write_all(&data).await?;
                w.write_all(b"\r\n").await?;
            }
            w.write_all(b"0\r\n\r\n").await?;
        }
    }
    w.flush().await
}

// ===================================================================== client

struct Conn {
    r: BufReader<OwnedReadHalf>,
    w: OwnedWriteHalf,
    idle_since: Instant,
    /// Reverse connection opened by the peer (see module docs).
    tunnel: bool,
}

#[derive(Default)]
struct Pool {
    idle: Mutex<HashMap<SocketAddr, Vec<Conn>>>,
    /// Signalled when a tunnel is adopted (wakes `wait_tunnel`).
    adopted: Notify,
    tunnel_seen: Mutex<HashMap<SocketAddr, Instant>>,
    direct_failed: Mutex<HashMap<SocketAddr, Instant>>,
}

fn guard<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Pool {
    fn take(&self, addr: SocketAddr) -> Option<Conn> {
        let mut idle = self.idle.lock().unwrap_or_else(|p| p.into_inner());
        let list = idle.get_mut(&addr)?;
        while let Some(c) = list.pop() {
            let max = if c.tunnel { TUNNEL_POOL_IDLE } else { POOL_IDLE };
            if c.idle_since.elapsed() < max {
                return Some(c);
            }
        }
        None
    }
    fn tunnel_recent(&self, addr: SocketAddr) -> bool {
        guard(&self.tunnel_seen).get(&addr).is_some_and(|t| t.elapsed() < TUNNEL_RECENT)
    }
    fn direct_blocked(&self, addr: SocketAddr) -> bool {
        guard(&self.direct_failed).get(&addr).is_some_and(|t| t.elapsed() < DIRECT_RETRY)
    }
    fn set_direct(&self, addr: SocketAddr, ok: bool) {
        let mut m = guard(&self.direct_failed);
        if ok {
            m.remove(&addr);
        } else {
            m.insert(addr, Instant::now());
        }
    }
    async fn wait_tunnel(&self, addr: SocketAddr, max: Duration) -> Option<Conn> {
        let deadline = Instant::now() + max;
        loop {
            // Register interest before checking, so an adoption in between is not missed.
            let notified = self.adopted.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(c) = self.take(addr) {
                return Some(c);
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            if tokio::time::timeout(left, notified).await.is_err() {
                return self.take(addr);
            }
        }
    }
    fn put(&self, addr: SocketAddr, mut c: Conn) {
        c.idle_since = Instant::now();
        let mut idle = self.idle.lock().unwrap_or_else(|p| p.into_inner());
        let list = idle.entry(addr).or_default();
        if list.len() < 8 {
            list.push(c);
        }
    }
}

#[derive(Clone, Default)]
pub struct Client {
    pool: Arc<Pool>,
}

enum BodyKind {
    Length(u64),
    Chunked { left_in_chunk: u64, done: bool },
    UntilClose,
}

pub struct Response {
    pub status: u16,
    pub headers: Headers,
    conn: Option<Conn>,
    kind: BodyKind,
    reusable: bool,
    addr: SocketAddr,
    pool: Arc<Pool>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)
    }

    /// Next body chunk (`None` at end). Returns the connection to the pool
    /// when the body has been fully consumed.
    pub async fn chunk(&mut self) -> io::Result<Option<Bytes>> {
        let Some(conn) = self.conn.as_mut() else {
            return Ok(None);
        };
        let r = &mut conn.r;
        let out = match &mut self.kind {
            BodyKind::Length(left) => {
                if *left == 0 {
                    None
                } else {
                    let data = read_some(r, (*left).min(CHUNK as u64) as usize).await?;
                    if data.is_empty() {
                        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connessione chiusa dal peer"));
                    }
                    *left -= data.len() as u64;
                    Some(data)
                }
            }
            BodyKind::Chunked { left_in_chunk, done } => {
                if *done {
                    None
                } else {
                    if *left_in_chunk == 0 {
                        let mut line = String::new();
                        r.read_line(&mut line).await?;
                        let size_str = line.trim().split(';').next().unwrap_or("");
                        let size = u64::from_str_radix(size_str, 16)
                            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "chunk non valido"))?;
                        if size == 0 {
                            // trailers until empty line
                            loop {
                                let mut t = String::new();
                                if r.read_line(&mut t).await? == 0 || t.trim().is_empty() {
                                    break;
                                }
                            }
                            *done = true;
                        }
                        *left_in_chunk = size;
                    }
                    if *done {
                        None
                    } else {
                        let data = read_some(r, (*left_in_chunk).min(CHUNK as u64) as usize).await?;
                        if data.is_empty() {
                            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connessione chiusa dal peer"));
                        }
                        *left_in_chunk -= data.len() as u64;
                        if *left_in_chunk == 0 {
                            let mut crlf = [0u8; 2];
                            r.read_exact(&mut crlf).await?;
                        }
                        Some(data)
                    }
                }
            }
            BodyKind::UntilClose => {
                let data = read_some(r, CHUNK).await?;
                if data.is_empty() {
                    self.reusable = false;
                    None
                } else {
                    Some(data)
                }
            }
        };
        if out.is_none() {
            if let Some(c) = self.conn.take() {
                if self.reusable {
                    self.pool.put(self.addr, c);
                }
            }
        }
        Ok(out)
    }

    pub async fn bytes(mut self, limit: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        while let Some(c) = self.chunk().await? {
            out.extend_from_slice(&c);
            if out.len() > limit {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "risposta troppo grande"));
            }
        }
        Ok(out)
    }
}

async fn read_some<R: AsyncRead + Unpin>(r: &mut BufReader<R>, max: usize) -> io::Result<Bytes> {
    // Serve whatever is buffered first, otherwise read directly in big blocks.
    let buffered = r.buffer().len();
    if buffered > 0 {
        let n = buffered.min(max);
        let data = Bytes::copy_from_slice(&r.buffer()[..n]);
        std::pin::Pin::new(&mut *r).consume(n);
        return Ok(data);
    }
    let mut buf = vec![0u8; max];
    let n = r.get_mut().read(&mut buf).await?;
    buf.truncate(n);
    Ok(Bytes::from(buf))
}

impl Client {
    async fn connect(addr: SocketAddr) -> io::Result<Conn> {
        let sock = if addr.is_ipv4() { TcpSocket::new_v4()? } else { TcpSocket::new_v6()? };
        let _ = sock.set_recv_buffer_size(1 << 20);
        let _ = sock.set_send_buffer_size(1 << 20);
        let stream = tokio::time::timeout(Duration::from_millis(2500), sock.connect(addr))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "timeout di connessione"))??;
        let _ = stream.set_nodelay(true);
        let (r, w) = stream.into_split();
        Ok(Conn { r: BufReader::with_capacity(64 * 1024, r), w, idle_since: Instant::now(), tunnel: false })
    }

    /// Registers a reverse connection: requests to `addr` may now use it.
    pub fn adopt_tunnel(&self, addr: SocketAddr, raw: RawConn) {
        guard(&self.pool.tunnel_seen).insert(addr, Instant::now());
        self.pool.put(addr, Conn { r: raw.r, w: raw.w, idle_since: Instant::now(), tunnel: true });
        self.pool.adopted.notify_waiters();
    }

    /// True when `addr` is reachable only through tunnels it opens to us.
    pub fn reverse_only(&self, addr: SocketAddr) -> bool {
        self.pool.direct_blocked(addr) && self.pool.tunnel_recent(addr)
    }

    /// Pooled connection (direct or tunnel), else a new direct one; if the
    /// peer does not accept inbound connections, wait for one of its tunnels.
    /// The flag tells whether the connection may be stale (retry on failure).
    async fn obtain(&self, addr: SocketAddr, allow_pooled: bool) -> Result<(Conn, bool), String> {
        if allow_pooled {
            if let Some(c) = self.pool.take(addr) {
                return Ok((c, true));
            }
        }
        if self.pool.tunnel_recent(addr) && self.pool.direct_blocked(addr) {
            return match self.pool.wait_tunnel(addr, TUNNEL_WAIT).await {
                Some(c) => Ok((c, true)),
                None => Err("connessione inversa non disponibile".into()),
            };
        }
        match Self::connect(addr).await {
            Ok(c) => {
                self.pool.set_direct(addr, true);
                Ok((c, false))
            }
            Err(e) => {
                self.pool.set_direct(addr, false);
                // Checked after the attempt: a failing connect can take seconds
                // (timeout, or ~2 s for a refused one on Windows) and the peer
                // may have offered its tunnels meanwhile.
                if self.pool.tunnel_recent(addr) {
                    if let Some(c) = self.pool.wait_tunnel(addr, TUNNEL_WAIT).await {
                        return Ok((c, true));
                    }
                }
                Err(describe_io(e))
            }
        }
    }

    /// Sends a request and returns once the response head is received.
    pub async fn request(
        &self,
        addr: SocketAddr,
        method: &str,
        target: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<Response, String> {
        let mut head = format!("{method} {target} HTTP/1.1\r\nHost: {addr}\r\nUser-Agent: LanFileShare/2\r\n");
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        if let Some(b) = body {
            head.push_str(&format!("Content-Length: {}\r\n", b.len()));
        }
        head.push_str("\r\n");
        let mut wire = head.into_bytes();
        if let Some(b) = body {
            wire.extend_from_slice(b);
        }

        // A pooled connection (or tunnel) may have been closed by the other
        // side: retry on the next one, finally on a fresh connection.
        let mut last_err = String::new();
        for attempt in 0..6 {
            let (mut conn, was_pooled) = self.obtain(addr, attempt < 4).await?;
            let res = tokio::time::timeout(timeout, async {
                conn.w.write_all(&wire).await?;
                conn.w.flush().await?;
                read_head(&mut conn.r).await
            })
            .await;
            let (start, headers) = match res {
                Err(_) => return Err("timeout".into()),
                Ok(Ok(Some(h))) => h,
                Ok(Ok(None)) | Ok(Err(_)) if was_pooled => {
                    last_err = "connessione riutilizzata chiusa".into();
                    continue;
                }
                Ok(Ok(None)) => return Err("connessione chiusa dal peer".into()),
                Ok(Err(e)) => return Err(describe_io(e)),
            };
            let status: u16 = start
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| format!("risposta HTTP non valida: {start}"))?;
            let reusable = !headers.has_token("connection", "close") && start.starts_with("HTTP/1.1");
            let kind = if method == "HEAD" || status == 204 || status == 304 {
                BodyKind::Length(0)
            } else if headers.has_token("transfer-encoding", "chunked") {
                BodyKind::Chunked { left_in_chunk: 0, done: false }
            } else if let Some(len) = headers.get("content-length").and_then(|v| v.parse().ok()) {
                BodyKind::Length(len)
            } else {
                BodyKind::UntilClose
            };
            return Ok(Response {
                status,
                headers,
                conn: Some(conn),
                kind,
                reusable,
                addr,
                pool: self.pool.clone(),
            });
        }
        Err(last_err)
    }
}

/// Dials `addr` and upgrades the connection to a tunnel (`target` carries our
/// identity). On success the caller serves HTTP on it with [`serve_tunnel`].
pub async fn open_tunnel(addr: SocketAddr, target: &str) -> io::Result<RawConn> {
    let mut c = Client::connect(addr).await?;
    let head = format!(
        "GET {target} HTTP/1.1\r\nHost: {addr}\r\nUser-Agent: LanFileShare/2\r\nConnection: Upgrade\r\nUpgrade: lfs-tunnel\r\n\r\n"
    );
    let res = tokio::time::timeout(Duration::from_secs(5), async {
        c.w.write_all(head.as_bytes()).await?;
        c.w.flush().await?;
        read_head(&mut c.r).await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "timeout handshake tunnel"))??;
    match res {
        Some((start, _)) if start.split_whitespace().nth(1) == Some("101") => Ok(RawConn { r: c.r, w: c.w }),
        Some((start, _)) => Err(io::Error::new(io::ErrorKind::Other, format!("tunnel rifiutato: {start}"))),
        None => Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tunnel chiuso dal peer")),
    }
}

pub fn describe_io(e: io::Error) -> String {
    match e.kind() {
        io::ErrorKind::ConnectionRefused => "connessione rifiutata (app non avviata o porta bloccata)".into(),
        io::ErrorKind::TimedOut => "timeout (firewall o host irraggiungibile)".into(),
        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted => "connessione interrotta".into(),
        _ => {
            let s = e.to_string();
            if s.contains("10065") || s.contains("10051") {
                "host/rete irraggiungibile".into()
            } else {
                s
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode() {
        assert_eq!(percent_decode("a%20b%2Fc"), "a b/c");
        assert_eq!(percent_decode("100%"), "100%");
        let (p, q) = parse_target("/api/v1/file/x?p=dir%2Fa%20b.txt");
        assert_eq!(p, "/api/v1/file/x");
        assert_eq!(q.get("p").unwrap(), "dir/a b.txt");
    }

    #[tokio::test]
    async fn roundtrip() {
        let listener = bind_listener("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, |req: Req| async move {
            if req.path == "/stream" {
                let (tx, rx) = tokio::sync::mpsc::channel(4);
                tokio::spawn(async move {
                    for i in 0..3 {
                        let _ = tx.send(Ok(Bytes::from(vec![b'a' + i; 100_000]))).await;
                    }
                });
                let mut r = Resp::status(200);
                r.body = Body::Stream(rx);
                r
            } else {
                Resp::bytes(200, "text/plain", format!("{} {}", req.method, req.body.len()))
            }
        }));
        let c = Client::default();
        for _ in 0..3 {
            let r = c.request(addr, "POST", "/x", &[], Some(b"hello"), Duration::from_secs(2)).await.unwrap();
            assert_eq!(r.status, 200);
            assert_eq!(r.bytes(1 << 20).await.unwrap(), b"POST 5");
        }
        let r = c.request(addr, "GET", "/stream", &[], None, Duration::from_secs(2)).await.unwrap();
        let body = r.bytes(1 << 22).await.unwrap();
        assert_eq!(body.len(), 300_000);
        assert_eq!(body[150_000], b'b');
    }
}
