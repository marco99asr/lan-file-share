//! Download engine.
//!
//! * network I/O on the async runtime, disk writes + gzip decoding on a
//!   blocking thread (bounded channel = natural back-pressure);
//! * writes to `<name>.lfspart`, renamed atomically when complete;
//! * automatic resume (HTTP Range) on retry and across app restarts;
//! * folders: recursive tree, 4 files in parallel, structure preserved;
//! * progress pushed to the UI at ~7 Hz, never polled.

use crate::core::Core;
use crate::model::{ItemKind, TreeEntry};
use crate::net;
use crate::util;
use bytes::Bytes;
use futures_util::StreamExt;
use serde::Serialize;
use std::net::SocketAddr;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::Emitter;
use tokio_util::sync::CancellationToken;

const PARALLEL_FILES: usize = 4;
const MAX_ATTEMPTS: u32 = 4;
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Serialize)]
pub struct TransferInfo {
    pub id: String,
    pub name: String,
    pub peer: String,
    pub kind: ItemKind,
    pub total: u64,
    pub done: u64,
    pub files_total: u64,
    pub files_done: u64,
    /// queued | running | done | error | canceled
    pub state: String,
    /// bytes/s (smoothed)
    pub speed: f64,
    pub error: Option<String>,
    pub dest: Option<String>,
    pub started: i64,
    pub finished: Option<i64>,
    pub compressed: bool,
}

struct Entry {
    info: TransferInfo,
    cancel: CancellationToken,
}

#[derive(Default)]
pub struct Transfers {
    map: Mutex<HashMap<String, Entry>>,
}

impl Transfers {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
        self.map.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn list(&self) -> Vec<TransferInfo> {
        let mut v: Vec<TransferInfo> = self.lock().values().map(|e| e.info.clone()).collect();
        v.sort_by(|a, b| b.started.cmp(&a.started));
        v
    }

    pub fn cancel(&self, id: &str) {
        if let Some(e) = self.lock().get(id) {
            e.cancel.cancel();
        }
    }

    pub fn clear_finished(&self) {
        self.lock().retain(|_, e| e.info.state == "running" || e.info.state == "queued");
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut TransferInfo)) -> Option<TransferInfo> {
        let mut map = self.lock();
        let e = map.get_mut(id)?;
        f(&mut e.info);
        Some(e.info.clone())
    }
}

/// Shared progress counters for one transfer.
#[derive(Default)]
pub(crate) struct Progress {
    done: AtomicU64,
    total: AtomicU64,
    files_done: AtomicU64,
    compressed: AtomicBool,
}

pub struct Request_ {
    pub owner: String,
    pub item: String,
    /// Path inside a shared folder (file or sub-folder).
    pub rel: Option<String>,
    pub rel_is_dir: bool,
    pub dest_dir: Option<PathBuf>,
    pub open_when_done: bool,
}

pub fn start(core: &Arc<Core>, req: Request_) -> Result<String, String> {
    let (base, peer) = core
        .peer_base(&req.owner)
        .ok_or("Il peer proprietario non è online")?;
    let item = core
        .peer_item(&req.owner, &req.item)
        .ok_or("Elemento non più condiviso dal peer")?;
    let dest_dir = req.dest_dir.clone().unwrap_or_else(|| core.download_dir());
    std::fs::create_dir_all(&dest_dir)
        .map_err(|e| format!("Impossibile creare {}: {e}", dest_dir.display()))?;

    let rel = req.rel.clone().filter(|r| !r.is_empty());
    let (name, kind) = match (&rel, item.kind) {
        (None, k) => (item.name.clone(), k),
        (Some(r), _) => (
            r.rsplit('/').next().unwrap_or(r).to_string(),
            if req.rel_is_dir { ItemKind::Dir } else { ItemKind::File },
        ),
    };
    let id = uuid::Uuid::new_v4().simple().to_string();
    let info = TransferInfo {
        id: id.clone(),
        name: name.clone(),
        peer: peer.clone(),
        kind,
        total: if rel.is_none() { item.size } else { 0 },
        done: 0,
        files_total: if kind == ItemKind::File { 1 } else { 0 },
        files_done: 0,
        state: "running".into(),
        speed: 0.0,
        error: None,
        dest: None,
        started: util::now_ms(),
        finished: None,
        compressed: false,
    };
    let cancel = CancellationToken::new();
    core.transfers.lock().insert(id.clone(), Entry { info: info.clone(), cancel: cancel.clone() });
    emit(core, &info);

    let ev = core.push_event(
        "DOWNLOAD",
        &core.node.name.clone(),
        format!("sta scaricando \"{name}\" da {peer}"),
        true,
    );
    core.broadcast(vec![ev]);

    let core2 = core.clone();
    let id2 = id.clone();
    crate::util::spawn(async move {
        let progress = Arc::new(Progress::default());
        progress.total.store(info.total, Ordering::Relaxed);
        let work = run(&core2, &id2, base, &req.item, rel, kind, &name, &dest_dir, progress.clone(), cancel.clone());
        tokio::pin!(work);
        let mut tick = tokio::time::interval(Duration::from_millis(150));
        let mut last = (Instant::now(), 0u64);
        let mut speed = 0.0f64;
        let result = loop {
            tokio::select! {
                r = &mut work => break r,
                _ = tick.tick() => {
                    let done = progress.done.load(Ordering::Relaxed);
                    let dt = last.0.elapsed().as_secs_f64().max(1e-3);
                    let inst = done.saturating_sub(last.1) as f64 / dt;
                    speed = if speed == 0.0 { inst } else { speed * 0.75 + inst * 0.25 };
                    last = (Instant::now(), done);
                    let p = progress.clone();
                    if let Some(info) = core2.transfers.update(&id2, |i| {
                        i.done = done;
                        i.total = p.total.load(Ordering::Relaxed).max(done);
                        i.files_done = p.files_done.load(Ordering::Relaxed);
                        i.compressed = p.compressed.load(Ordering::Relaxed);
                        i.speed = speed;
                    }) {
                        emit(&core2, &info);
                    }
                }
            }
        };
        finish(&core2, &id2, &peer, &progress, result, req.open_when_done);
    });
    Ok(id)
}

fn finish(core: &Arc<Core>, id: &str, peer: &str, p: &Progress, result: Result<PathBuf, String>, open: bool) {
    let done = p.done.load(Ordering::Relaxed);
    let info = core.transfers.update(id, |i| {
        i.done = done;
        i.files_done = p.files_done.load(Ordering::Relaxed);
        i.compressed = p.compressed.load(Ordering::Relaxed);
        i.total = p.total.load(Ordering::Relaxed).max(i.total);
        i.finished = Some(util::now_ms());
        i.speed = 0.0;
        match &result {
            Ok(path) => {
                i.state = "done".into();
                i.total = i.total.max(done);
                i.dest = Some(path.display().to_string());
            }
            Err(e) if e == "annullato" => i.state = "canceled".into(),
            Err(e) => {
                i.state = "error".into();
                i.error = Some(e.clone());
            }
        }
    });
    let Some(info) = info else { return };
    emit(core, &info);
    match &result {
        Ok(path) => {
            let ev = core.push_event(
                "DOWNLOAD",
                &core.node.name.clone(),
                format!("ha scaricato \"{}\" da {peer}", info.name),
                true,
            );
            core.broadcast(vec![ev]);
            if open {
                let _ = util_open(path);
            }
        }
        Err(e) if e != "annullato" => {
            core.push_event("ERROR", &core.node.name.clone(), format!("download di \"{}\" fallito: {e}", info.name), true);
        }
        _ => {}
    }
}

fn util_open(path: &Path) -> Result<(), String> {
    crate::open_path_impl(path)
}

fn emit(core: &Core, info: &TransferInfo) {
    if let Some(app) = core.app() {
        let _ = app.emit("lfs://transfer", info);
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    core: &Arc<Core>,
    tid: &str,
    base: SocketAddr,
    item_id: &str,
    rel: Option<String>,
    kind: ItemKind,
    name: &str,
    dest_dir: &Path,
    progress: Arc<Progress>,
    cancel: CancellationToken,
) -> Result<PathBuf, String> {
    let safe_name = util::sanitize_file_name(name);
    match kind {
        ItemKind::File => {
            let mut url = format!("/api/v1/file/{item_id}");
            if let Some(r) = &rel {
                url.push_str(&format!("?p={}", util::url_encode(r)));
            }
            let dest = pick_dest(dest_dir, &safe_name);
            let path = fetch_file(core, base, &url, &dest, &progress, &cancel, true).await?;
            progress.files_done.fetch_add(1, Ordering::Relaxed);
            Ok(path)
        }
        ItemKind::Dir => {
            let tree: Vec<TreeEntry> =
                net::get_json(&core.http, base, &format!("/api/v1/tree/{item_id}"), Duration::from_secs(120)).await?;
            let prefix = rel.as_ref().map(|r| format!("{}/", r.trim_end_matches('/')));
            let entries: Vec<(String, TreeEntry)> = tree
                .into_iter()
                .filter_map(|e| match &prefix {
                    None => Some((e.path.clone(), e)),
                    Some(p) => e.path.strip_prefix(p.as_str()).map(|s| (s.to_string(), e.clone())),
                })
                .collect();
            let root = util::unique_path(dest_dir, &safe_name);
            tokio::fs::create_dir_all(&root).await.map_err(|e| e.to_string())?;
            let mut files = Vec::new();
            let mut total = 0u64;
            for (local_rel, e) in entries {
                let local = local_rel
                    .split('/')
                    .filter(|s| !s.is_empty())
                    .fold(root.clone(), |acc, part| acc.join(util::sanitize_file_name(part)));
                if e.dir {
                    let _ = tokio::fs::create_dir_all(&local).await;
                } else {
                    total += e.size;
                    files.push((e.path, local));
                }
            }
            progress.total.store(total, Ordering::Relaxed);
            let _ = core.transfers.update(tid, |i| i.files_total = files.len() as u64);
            let mut errors = Vec::new();
            let mut stream = futures_util::stream::iter(files.into_iter().map(|(remote_rel, local)| {
                let progress = progress.clone();
                let cancel = cancel.clone();
                async move {
                    if let Some(parent) = local.parent() {
                        let _ = tokio::fs::create_dir_all(parent).await;
                    }
                    let url = format!("/api/v1/file/{item_id}?p={}", util::url_encode(&remote_rel));
                    let r = fetch_file(core, base, &url, &local, &progress, &cancel, false).await;
                    if r.is_ok() {
                        progress.files_done.fetch_add(1, Ordering::Relaxed);
                    }
                    r.map_err(|e| format!("{remote_rel}: {e}"))
                }
            }))
            .buffer_unordered(PARALLEL_FILES);
            while let Some(r) = stream.next().await {
                if let Err(e) = r {
                    if cancel.is_cancelled() {
                        return Err("annullato".into());
                    }
                    errors.push(e);
                }
            }
            if errors.is_empty() {
                Ok(root)
            } else {
                Err(format!("{} file non scaricati (es. {})", errors.len(), errors[0]))
            }
        }
    }
}

/// Destination for a single file: resume an existing `.lfspart` if present.
fn pick_dest(dir: &Path, name: &str) -> PathBuf {
    let direct = dir.join(name);
    if part_path(&direct).exists() {
        return direct;
    }
    util::unique_path(dir, name)
}

fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(".lfspart");
    PathBuf::from(s)
}

/// Downloads one file with retries and resume. `single` = progress total
/// comes from the response header (single-file transfers).
pub(crate) async fn fetch_file(
    core: &Core,
    base: SocketAddr,
    url: &str,
    dest: &Path,
    progress: &Progress,
    cancel: &CancellationToken,
    single: bool,
) -> Result<PathBuf, String> {
    let part = part_path(dest);
    let mut last_err = String::new();
    for attempt in 0..MAX_ATTEMPTS {
        if cancel.is_cancelled() {
            return Err("annullato".into());
        }
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(500 * (1 << attempt))).await;
        }
        let resume_from = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
        let counted = Arc::new(AtomicU64::new(0));
        match fetch_once(core, base, url, &part, resume_from, progress, &counted, cancel, single).await {
            Ok(()) => {
                let final_dest = if dest.exists() {
                    util::unique_path(dest.parent().unwrap_or(Path::new(".")), &dest.file_name().unwrap_or_default().to_string_lossy())
                } else {
                    dest.to_path_buf()
                };
                tokio::fs::rename(&part, &final_dest).await.map_err(|e| e.to_string())?;
                return Ok(final_dest);
            }
            Err(e) => {
                // Roll back this attempt's contribution; the retry re-adds
                // whatever is on disk via `resume_from`.
                progress.done.fetch_sub(counted.load(Ordering::Relaxed), Ordering::Relaxed);
                if e == "annullato" {
                    return Err(e);
                }
                log::warn!("download {url} attempt {attempt} failed: {e}");
                last_err = e;
            }
        }
    }
    Err(last_err)
}

#[allow(clippy::too_many_arguments)]
async fn fetch_once(
    core: &Core,
    base: SocketAddr,
    url: &str,
    part: &Path,
    resume_from: u64,
    progress: &Progress,
    counted: &Arc<AtomicU64>,
    cancel: &CancellationToken,
    single: bool,
) -> Result<(), String> {
    let range;
    let headers: Vec<(&str, &str)> = if resume_from > 0 {
        range = format!("bytes={resume_from}-");
        vec![("Range", range.as_str())]
    } else {
        vec![("Accept-Encoding", "gzip")]
    };
    let mut resp = tokio::select! {
        r = core.http.request(base, "GET", url, &headers, None, Duration::from_secs(15)) => r?,
        _ = cancel.cancelled() => return Err("annullato".into()),
    };
    let append = match resp.status {
        206 => true,
        200 => false,
        416 => {
            // Stale partial file (source changed): start over.
            let _ = tokio::fs::remove_file(part).await;
            return Err("file sorgente modificato, riavvio".into());
        }
        404 => return Err("file non più disponibile sul peer".into()),
        s => return Err(format!("HTTP {s}")),
    };
    let size: Option<u64> = resp.header("x-lfs-size").and_then(|v| v.parse().ok());
    let gz = resp
        .header("content-encoding")
        .map(|v| v.eq_ignore_ascii_case("gzip"))
        .unwrap_or(false);
    if gz {
        progress.compressed.store(true, Ordering::Relaxed);
    }
    if single {
        if let Some(s) = size {
            progress.total.store(s, Ordering::Relaxed);
        }
    }
    let base_offset = if append { resume_from } else { 0 };
    progress.done.fetch_add(base_offset, Ordering::Relaxed);
    counted.fetch_add(base_offset, Ordering::Relaxed);

    let (tx, rx) = tokio::sync::mpsc::channel::<Bytes>(16);
    let writer = {
        let part = part.to_path_buf();
        let counted = counted.clone();
        // The writer only owns its per-attempt counter; the async side mirrors
        // it into the shared `progress.done`.
        tokio::task::spawn_blocking(move || write_part(&part, append, gz, rx, counted))
    };

    let mut last_counted = counted.load(Ordering::Relaxed);
    let net_result: Result<(), String> = loop {
        let chunk = tokio::select! {
            c = tokio::time::timeout(IDLE_TIMEOUT, resp.chunk()) => c,
            _ = cancel.cancelled() => break Err("annullato".into()),
        };
        match chunk {
            Err(_) => break Err("nessun dato ricevuto per 30 s".into()),
            Ok(Ok(None)) => break Ok(()),
            Ok(Err(e)) => break Err(format!("connessione interrotta: {}", crate::http::describe_io(e))),
            Ok(Ok(Some(data))) => {
                if tx.send(data).await.is_err() {
                    break Err("errore di scrittura su disco".into());
                }
            }
        }
        // Mirror the writer's decoded-byte counter into the shared progress.
        let now = counted.load(Ordering::Relaxed);
        if now > last_counted {
            progress.done.fetch_add(now - last_counted, Ordering::Relaxed);
            last_counted = now;
        }
    };
    drop(tx);
    let write_result = writer.await.map_err(|e| e.to_string())?;
    let now = counted.load(Ordering::Relaxed);
    if now > last_counted {
        progress.done.fetch_add(now - last_counted, Ordering::Relaxed);
    }
    net_result?;
    let written = write_result.map_err(|e| format!("scrittura fallita: {e}"))?;
    if let Some(expected) = size {
        if written != expected {
            return Err(format!("file incompleto ({written}/{expected} byte)"));
        }
    }
    Ok(())
}

/// Counts bytes reaching the disk (post-decompression).
struct Counting<W: Write> {
    inner: W,
    counter: Arc<AtomicU64>,
}

impl<W: Write> Write for Counting<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.counter.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Blocking writer. Returns the final size of the part file.
fn write_part(
    part: &Path,
    append: bool,
    gz: bool,
    mut rx: tokio::sync::mpsc::Receiver<Bytes>,
    counter: Arc<AtomicU64>,
) -> std::io::Result<u64> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .open(part)?;
    let buffered = std::io::BufWriter::with_capacity(1 << 20, file);
    let counting = Counting { inner: buffered, counter };
    let mut counting = if gz {
        let mut dec = flate2::write::GzDecoder::new(counting);
        while let Some(chunk) = rx.blocking_recv() {
            dec.write_all(&chunk)?;
        }
        dec.finish()?
    } else {
        let mut w = counting;
        while let Some(chunk) = rx.blocking_recv() {
            w.write_all(&chunk)?;
        }
        w
    };
    counting.flush()?;
    let file = counting
        .inner
        .into_inner()
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(file.metadata()?.len())
}
