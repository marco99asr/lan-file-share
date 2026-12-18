//! Shared application state and the peer synchronisation logic.
//!
//! Change propagation (push first, poll as safety net):
//! 1. a local change bumps `rev`, fires an immediate UDP beacon and POSTs a
//!    `/api/v1/notify` to every known peer (works even when UDP is blocked);
//! 2. receivers compare `rev` with the last index they loaded and pull
//!    `/api/v1/index` (gzip + ETag) only when it differs;
//! 3. a 2 s sync loop probes silent peers via `/api/v1/hello`, so a lost
//!    datagram or notify never leaves a stale view for more than a few seconds.

use crate::db::Db;
use crate::model::*;
use crate::net::{self, HttpClient};
use crate::transfer::Transfers;
use crate::util;
use bytes::Bytes;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::sync::Notify;

const PEER_SILENCE_PROBE: Duration = Duration::from_secs(5);
const PEER_OFFLINE_AFTER: Duration = Duration::from_secs(12);
const PEER_FORGET_AFTER: Duration = Duration::from_secs(30 * 60);
const OFFLINE_PROBE_EVERY: Duration = Duration::from_secs(10);
const MAX_EVENTS_MEM: usize = 300;
/// Above this many shares the index is not pushed inside notify (pulled instead).
const PUSH_INDEX_MAX_ITEMS: usize = 2000;

pub struct Peer {
    pub node: NodeInfo,
    pub addr: IpAddr,
    pub announced_rev: u64,
    pub loaded_rev: u64,
    pub items: Arc<Vec<ShareItem>>,
    pub last_seen: Instant,
    pub next_probe: Instant,
    pub online: bool,
    pub fetching: bool,
    pub manual: bool,
    pub error: Option<String>,
}

impl Peer {
    pub fn base(&self) -> SocketAddr {
        SocketAddr::new(self.addr, self.node.port)
    }
}

struct IndexCache {
    rev: u64,
    plain: Bytes,
    gz: Bytes,
}

pub struct Core {
    pub node: NodeInfo,
    pub db: Db,
    pub data_dir: PathBuf,
    pub http: HttpClient,
    pub transfers: Transfers,
    pub sync: crate::sync::Syncs,
    pub diag: Mutex<Diagnostics>,
    shares: RwLock<Vec<LocalShare>>,
    rev: AtomicU64,
    peers: RwLock<HashMap<String, Peer>>,
    manual: RwLock<Vec<String>>,
    events: Mutex<VecDeque<ActivityEvent>>,
    index_cache: Mutex<Option<IndexCache>>,
    app: OnceLock<AppHandle>,
    ui_dirty: Notify,
    pub beacon_kick: Notify,
}

fn read<T>(l: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(|p| p.into_inner())
}
fn write<T>(l: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(|p| p.into_inner())
}
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Core {
    /// Production constructor: portable data dir, port 48910 (overridable
    /// with `LFS_PORT` / `LFS_DATA_DIR` for running two nodes on one PC).
    pub fn new() -> Result<Arc<Self>, String> {
        let port = std::env::var("LFS_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(PORT);
        Self::with_config(util::data_dir(), port, util::hostname())
    }

    pub fn with_config(data_dir: PathBuf, port: u16, name: String) -> Result<Arc<Self>, String> {
        std::fs::create_dir_all(&data_dir).map_err(|e| e.to_string())?;
        let db = Db::open(&data_dir)?;
        let id = match db.meta_get("node_id") {
            Some(id) => id,
            None => {
                let id = uuid::Uuid::new_v4().simple().to_string();
                db.meta_set("node_id", &id)?;
                id
            }
        };
        let node = NodeInfo {
            id,
            name,
            port,
            version: APP_VERSION.to_string(),
        };
        let shares = db.load_shares()?;
        let mut events: VecDeque<ActivityEvent> = db.recent_events(MAX_EVENTS_MEM).into();
        events.truncate(MAX_EVENTS_MEM);
        let manual = db.manual_peers();
        let sync = crate::sync::Syncs::load(&db);
        let diag = Diagnostics {
            data_dir: data_dir.display().to_string(),
            ..Default::default()
        };
        Ok(Arc::new(Self {
            node,
            db,
            data_dir,
            http: net::client(),
            transfers: Transfers::default(),
            sync,
            diag: Mutex::new(diag),
            shares: RwLock::new(shares),
            // Wall-clock based start value: monotonic across restarts, so a
            // peer that restarts is always seen as "changed".
            rev: AtomicU64::new(util::now_ms() as u64),
            peers: RwLock::new(HashMap::new()),
            manual: RwLock::new(manual),
            events: Mutex::new(events),
            index_cache: Mutex::new(None),
            app: OnceLock::new(),
            ui_dirty: Notify::new(),
            beacon_kick: Notify::new(),
        }))
    }

    pub fn attach_app(&self, app: AppHandle) {
        let _ = self.app.set(app);
    }

    pub fn app(&self) -> Option<&AppHandle> {
        self.app.get()
    }

    pub fn mark_dirty(&self) {
        self.ui_dirty.notify_one();
    }

    pub fn rev(&self) -> u64 {
        self.rev.load(Ordering::Acquire)
    }

    pub fn beacon(&self, bye: bool) -> Beacon {
        Beacon {
            proto: PROTO.into(),
            node: self.node.clone(),
            rev: self.rev(),
            bye,
        }
    }

    // ------------------------------------------------------------ local index

    pub fn local_items(&self) -> Vec<ShareItem> {
        read(&self.shares)
            .iter()
            .map(|s| {
                let mut item = s.item.clone();
                if let Some(members) = self.sync.owned_members(&item.id, &self.node.id) {
                    item.sync = true;
                    item.members = members;
                }
                item
            })
            .collect()
    }

    pub fn find_local_by_path(&self, path: &Path) -> Option<String> {
        read(&self.shares).iter().find(|s| s.path == path).map(|s| s.item.id.clone())
    }

    pub fn find_local(&self, id: &str) -> Option<LocalShare> {
        read(&self.shares).iter().find(|s| s.item.id == id).cloned()
    }

    /// Absolute path for a shared item (optionally a file inside a shared dir).
    pub fn resolve_local(&self, id: &str, rel: Option<&str>) -> Option<PathBuf> {
        let share = self.find_local(id)?;
        match (share.item.kind, rel.filter(|r| !r.is_empty())) {
            (ItemKind::File, None) => Some(share.path),
            (ItemKind::File, Some(_)) => None,
            (ItemKind::Dir, None) => Some(share.path),
            (ItemKind::Dir, Some(rel)) => util::safe_join(&share.path, rel),
        }
    }

    /// Serialized index, cached per revision (plain, gzip).
    pub fn index_bytes(&self) -> (u64, Bytes, Bytes) {
        let rev = self.rev();
        {
            let cache = lock(&self.index_cache);
            if let Some(c) = cache.as_ref().filter(|c| c.rev == rev) {
                return (c.rev, c.plain.clone(), c.gz.clone());
            }
        }
        let idx = IndexResponse {
            node: self.node.clone(),
            rev,
            items: self.local_items(),
        };
        let plain = Bytes::from(serde_json::to_vec(&idx).unwrap_or_default());
        let gz = Bytes::from(net::gzip(&plain));
        *lock(&self.index_cache) = Some(IndexCache {
            rev,
            plain: plain.clone(),
            gz: gz.clone(),
        });
        (rev, plain, gz)
    }

    pub async fn share_paths(self: &Arc<Self>, paths: Vec<String>) -> (usize, Vec<String>) {
        let mut errors = Vec::new();
        let mut added: Vec<String> = Vec::new();
        for raw in paths {
            let path = PathBuf::from(raw.trim());
            let already = read(&self.shares).iter().any(|s| s.path == path);
            if already {
                continue;
            }
            let p2 = path.clone();
            let built = tokio::task::spawn_blocking(move || build_share(&p2))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
            match built {
                Ok(share) => {
                    if let Err(e) = self.db.upsert_share(&share) {
                        errors.push(format!("{}: {e}", path.display()));
                        continue;
                    }
                    added.push(share.item.name.clone());
                    write(&self.shares).insert(0, share);
                }
                Err(e) => errors.push(e),
            }
        }
        if !added.is_empty() {
            let msg = if added.len() <= 3 {
                format!(
                    "ha condiviso {}",
                    added.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ")
                )
            } else {
                format!("ha condiviso {} elementi", added.len())
            };
            let ev = self.push_event("SHARE", &self.node.name.clone(), msg, true);
            self.local_changed(vec![ev]);
        }
        (added.len(), errors)
    }

    pub fn remove_shares(self: &Arc<Self>, ids: &[String]) -> Result<(), String> {
        let mut removed = Vec::new();
        {
            let mut shares = write(&self.shares);
            for id in ids {
                if let Some(pos) = shares.iter().position(|s| &s.item.id == id) {
                    self.db.delete_share(id)?;
                    removed.push(shares.remove(pos).item.name);
                }
            }
        }
        if removed.is_empty() {
            return Err("Elemento non trovato".into());
        }
        crate::sync::on_shares_removed(self, ids);
        let msg = if removed.len() <= 3 {
            format!(
                "ha rimosso dalla condivisione {}",
                removed.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ")
            )
        } else {
            format!("ha rimosso {} elementi dalla condivisione", removed.len())
        };
        let ev = self.push_event("UNSHARE", &self.node.name.clone(), msg, true);
        self.local_changed(vec![ev]);
        Ok(())
    }

    /// Renames the physical file/folder and updates the index.
    pub fn rename_share(self: &Arc<Self>, id: &str, new_name: &str) -> Result<(), String> {
        let new_name = new_name.trim();
        if !util::valid_file_name(new_name) {
            return Err("Nome non valido (caratteri non ammessi: \\ / : * ? \" < > |)".into());
        }
        let share = self.find_local(id).ok_or("Elemento non trovato")?;
        if share.item.name == new_name {
            return Ok(());
        }
        let parent = share.path.parent().ok_or("Impossibile rinominare la radice di un disco")?;
        let target = parent.join(new_name);
        let case_only = share.item.name.eq_ignore_ascii_case(new_name);
        if target.exists() && !case_only {
            return Err(format!("Esiste già un elemento chiamato \"{new_name}\""));
        }
        std::fs::rename(&share.path, &target).map_err(|e| format!("Rinomina fallita: {e}"))?;
        let old = share.item.name.clone();
        let updated = {
            let mut shares = write(&self.shares);
            let s = shares.iter_mut().find(|s| s.item.id == id).ok_or("Elemento non trovato")?;
            s.item.name = new_name.to_string();
            s.path = target;
            s.clone()
        };
        self.db.upsert_share(&updated)?;
        crate::sync::on_share_renamed(self, id, &updated.path, new_name);
        let ev = self.push_event(
            "RENAME",
            &self.node.name.clone(),
            format!("ha rinominato \"{old}\" in \"{new_name}\""),
            true,
        );
        self.local_changed(vec![ev]);
        Ok(())
    }

    /// Re-stats local shares; propagates size/mtime/missing changes.
    pub async fn rescan(self: &Arc<Self>, include_dirs: bool) {
        let snapshot: Vec<LocalShare> = read(&self.shares).clone();
        let updates = tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            for s in snapshot {
                let mut item = s.item.clone();
                match std::fs::metadata(&s.path) {
                    Ok(m) => {
                        item.missing = false;
                        item.mtime = util::unix_secs(m.modified());
                        if m.is_file() {
                            item.size = m.len();
                        } else if include_dirs {
                            let (size, files) = util::dir_stats(&s.path);
                            item.size = size;
                            item.files = files;
                        }
                    }
                    Err(_) => item.missing = true,
                }
                if item.size != s.item.size
                    || item.mtime != s.item.mtime
                    || item.missing != s.item.missing
                    || item.files != s.item.files
                {
                    out.push(item);
                }
            }
            out
        })
        .await
        .unwrap_or_default();
        if updates.is_empty() {
            return;
        }
        {
            let mut shares = write(&self.shares);
            for item in updates {
                if let Some(s) = shares.iter_mut().find(|s| s.item.id == item.id) {
                    s.item = item;
                    let _ = self.db.upsert_share(s);
                }
            }
        }
        self.local_changed(Vec::new());
    }

    // ---------------------------------------------------------------- events

    /// Records an activity event. `persist=false` for noisy presence events.
    pub fn push_event(&self, kind: &str, host: &str, message: String, persist: bool) -> ActivityEvent {
        let ev = ActivityEvent {
            id: uuid::Uuid::new_v4().simple().to_string(),
            ts: util::now_ms(),
            kind: kind.into(),
            host: host.into(),
            message,
        };
        self.store_event(ev.clone(), persist);
        ev
    }

    fn store_event(&self, ev: ActivityEvent, persist: bool) {
        {
            let mut evs = lock(&self.events);
            if evs.iter().any(|e| e.id == ev.id) {
                return;
            }
            // Keep newest first even if a remote clock is slightly off.
            let pos = evs.iter().position(|e| e.ts <= ev.ts).unwrap_or(evs.len());
            evs.insert(pos, ev.clone());
            evs.truncate(MAX_EVENTS_MEM);
        }
        if persist {
            self.db.add_event(&ev);
        }
        self.mark_dirty();
    }

    pub fn ingest_events(&self, events: Vec<ActivityEvent>) {
        for ev in events.into_iter().take(50) {
            self.store_event(ev, true);
        }
    }

    // ---------------------------------------------------------- propagation

    /// Local index changed: bump revision and push (with the index) to everyone.
    pub fn local_changed(self: &Arc<Self>, events: Vec<ActivityEvent>) {
        self.rev.fetch_add(1, Ordering::AcqRel);
        self.push_notify(events, true);
        self.mark_dirty();
    }

    /// Push a notify (rev + events) to every online peer and fire a beacon.
    pub fn broadcast(self: &Arc<Self>, events: Vec<ActivityEvent>) {
        self.push_notify(events, false);
    }

    fn notify_body(&self, events: Vec<ActivityEvent>, with_index: bool) -> Bytes {
        let mut msg = NotifyMsg {
            proto: PROTO.into(),
            node: self.node.clone(),
            rev: self.rev(),
            events,
            items: None,
        };
        if with_index {
            let items = self.local_items();
            // Keep notify small; huge indexes are pulled (gzip) instead.
            if items.len() <= PUSH_INDEX_MAX_ITEMS {
                msg.items = Some(items);
            }
        }
        Bytes::from(serde_json::to_vec(&msg).unwrap_or_default())
    }

    fn push_notify(self: &Arc<Self>, events: Vec<ActivityEvent>, with_index: bool) {
        self.beacon_kick.notify_one();
        let body = self.notify_body(events, with_index);
        let targets: Vec<(String, SocketAddr)> = read(&self.peers)
            .iter()
            .filter(|(_, p)| p.online)
            .map(|(id, p)| (id.clone(), p.base()))
            .collect();
        for (id, base) in targets {
            let core = self.clone();
            let body = body.clone();
            crate::util::spawn(async move {
                let r = net::post_json(&core.http, base, "/api/v1/notify", body, Duration::from_secs(3)).await;
                core.note_reach(&id, r.err());
            });
        }
    }

    fn notify_one(self: &Arc<Self>, base: SocketAddr) {
        let body = self.notify_body(Vec::new(), true);
        let core = self.clone();
        crate::util::spawn(async move {
            let _ = net::post_json(&core.http, base, "/api/v1/notify", body, Duration::from_secs(3)).await;
        });
    }

    /// Records whether we can open TCP connections to a peer (shown in the UI:
    /// "visible but unreachable" is the classic one-sided firewall problem).
    fn note_reach(&self, id: &str, err: Option<String>) {
        let mut peers = write(&self.peers);
        if let Some(p) = peers.get_mut(id) {
            let new = err.map(|e| format!("Connessione TCP fallita: {e}"));
            if p.error != new {
                p.error = new;
                drop(peers);
                self.mark_dirty();
            }
        }
    }

    /// Index pushed by a peer inside a notify: apply it directly (no round
    /// trip). Gives the items back if the peer is not known yet.
    pub fn apply_pushed_index(&self, node_id: &str, rev: u64, items: Vec<ShareItem>) -> Option<Vec<ShareItem>> {
        let mut peers = write(&self.peers);
        let Some(p) = peers.get_mut(node_id) else {
            return Some(items);
        };
        if rev >= p.loaded_rev {
            p.items = Arc::new(items);
            p.loaded_rev = rev;
            p.announced_rev = p.announced_rev.max(rev);
            drop(peers);
            self.mark_dirty();
        }
        None
    }

    /// A peer manifested itself (UDP beacon, notify or hello probe).
    pub fn observe(self: &Arc<Self>, b: &Beacon, ip: IpAddr, manual: bool) {
        if b.proto != PROTO || b.node.id == self.node.id || b.node.id.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut joined = false;
        let mut left = false;
        let mut fetch = false;
        let mut changed = false;
        let mut base = SocketAddr::new(ip, PORT);
        {
            let mut peers = write(&self.peers);
            if b.bye {
                if let Some(p) = peers.get_mut(&b.node.id) {
                    if p.online {
                        p.online = false;
                        left = true;
                    }
                }
            } else {
                let p = peers.entry(b.node.id.clone()).or_insert_with(|| Peer {
                    node: b.node.clone(),
                    addr: ip,
                    announced_rev: 0,
                    loaded_rev: 0,
                    items: Arc::new(Vec::new()),
                    last_seen: now,
                    next_probe: now,
                    online: false,
                    fetching: false,
                    manual,
                    error: None,
                });
                if !p.online {
                    p.online = true;
                    p.addr = ip;
                    joined = true;
                } else if p.addr != ip && (p.error.is_some() || crate::discovery::addr_rank(ip) < crate::discovery::addr_rank(p.addr)) {
                    // Current address is failing, or this one is on our LAN
                    // (preferred over a VPN path): switch.
                    log::info!("{}: indirizzo {} -> {ip}", b.node.name, p.addr);
                    p.addr = ip;
                    changed = true;
                }
                if p.node.name != b.node.name || p.node.port != b.node.port {
                    changed = true;
                }
                p.node = b.node.clone();
                p.manual |= manual;
                p.last_seen = now;
                p.announced_rev = p.announced_rev.max(b.rev);
                if p.announced_rev != p.loaded_rev && !p.fetching {
                    p.fetching = true;
                    fetch = true;
                }
                base = p.base();
            }
        }
        if joined {
            log::info!("{} è online ({ip})", b.node.name);
            self.push_event("JOIN", &b.node.name, format!("è online ({ip})"), false);
            // Make sure it learns about us too, even if our UDP can't reach it.
            self.notify_one(base);
        }
        if left {
            self.push_event("LEAVE", &b.node.name, "è offline".into(), false);
        }
        if fetch {
            let core = self.clone();
            let id = b.node.id.clone();
            crate::util::spawn(async move { core.fetch_index(id).await });
        }
        if joined || left || changed {
            self.mark_dirty();
        }
    }

    async fn fetch_index(self: Arc<Self>, id: String) {
        loop {
            let Some(base) = read(&self.peers).get(&id).map(Peer::base) else {
                return;
            };
            let res = net::get_json::<IndexResponse>(&self.http, base, "/api/v1/index", Duration::from_secs(15)).await;
            let again = {
                let mut peers = write(&self.peers);
                let Some(p) = peers.get_mut(&id) else { return };
                match res {
                    Ok(idx) if idx.node.id == id => {
                        p.items = Arc::new(idx.items);
                        p.loaded_rev = idx.rev;
                        p.announced_rev = p.announced_rev.max(idx.rev);
                        p.node = idx.node;
                        p.error = None;
                        p.last_seen = Instant::now();
                        p.online = true;
                        let again = p.announced_rev != p.loaded_rev;
                        p.fetching = again;
                        again
                    }
                    Ok(_) => {
                        p.error = Some("risposta da un nodo diverso".into());
                        p.fetching = false;
                        false
                    }
                    Err(e) => {
                        log::warn!("index fetch from {} failed: {e}", p.node.name);
                        p.error = Some(e);
                        p.fetching = false;
                        false
                    }
                }
            };
            self.mark_dirty();
            // Reachable again (or index changed): its sync folders catch up now.
            self.sync.wake_peer(&id);
            if !again {
                return;
            }
        }
    }

    // ----------------------------------------------------------- background

    pub async fn run_ui_loop(self: Arc<Self>) {
        loop {
            self.ui_dirty.notified().await;
            // Coalesce bursts (e.g. 200 files dropped) into one UI refresh.
            tokio::time::sleep(Duration::from_millis(80)).await;
            if let Some(app) = self.app.get() {
                let _ = app.emit("lfs://changed", ());
            }
        }
    }

    pub async fn run_sync_loop(self: Arc<Self>) {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let now = Instant::now();
            let mut probes: Vec<(Option<String>, SocketAddr, bool)> = Vec::new();
            {
                let mut peers = write(&self.peers);
                peers.retain(|_, p| p.online || p.manual || now.duration_since(p.last_seen) < PEER_FORGET_AFTER);
                for (id, p) in peers.iter_mut() {
                    let silent = now.duration_since(p.last_seen);
                    // Peers with a connection error are re-probed every tick, so the
                    // warning disappears as soon as a path (direct or tunnel) works.
                    if p.online && (silent >= PEER_SILENCE_PROBE || p.error.is_some()) {
                        probes.push((Some(id.clone()), SocketAddr::new(p.addr, p.node.port), p.manual));
                    } else if !p.online && now >= p.next_probe {
                        p.next_probe = now + OFFLINE_PROBE_EVERY;
                        probes.push((Some(id.clone()), SocketAddr::new(p.addr, p.node.port), p.manual));
                    }
                }
            }
            // Manual addresses not yet backed by an online peer.
            let manual: Vec<String> = read(&self.manual).clone();
            for m in manual {
                if let Some(sa) = resolve_addr(&m).await {
                    let known = read(&self.peers)
                        .values()
                        .any(|p| p.online && p.addr == sa.ip() && p.node.port == sa.port());
                    if !known {
                        probes.push((None, sa, true));
                    }
                }
            }
            if probes.is_empty() {
                continue;
            }
            let futs = probes.into_iter().map(|(id, sa, manual)| {
                let core = self.clone();
                async move {
                    let res = net::get_json::<Beacon>(&core.http, sa, "/api/v1/hello", Duration::from_secs(3)).await;
                    match res {
                        Ok(b) => {
                            core.observe(&b, sa.ip(), manual);
                            core.note_reach(&b.node.id, None);
                        }
                        Err(e) => {
                            if let Some(id) = id {
                                core.probe_failed(&id, e);
                            }
                        }
                    }
                }
            });
            futures_util::future::join_all(futs).await;
        }
    }

    fn probe_failed(&self, id: &str, err: String) {
        let mut left = None;
        {
            let mut peers = write(&self.peers);
            if let Some(p) = peers.get_mut(id) {
                p.error = Some(err);
                if p.online && p.last_seen.elapsed() >= PEER_OFFLINE_AFTER {
                    p.online = false;
                    left = Some(p.node.name.clone());
                }
            }
        }
        if let Some(name) = left {
            self.push_event("LEAVE", &name, "non risponde più".into(), false);
            self.mark_dirty();
        }
    }

    pub async fn run_rescan_loop(self: Arc<Self>) {
        let mut n: u64 = 0;
        loop {
            tokio::time::sleep(Duration::from_secs(15)).await;
            n += 1;
            self.rescan(n % 8 == 0).await;
        }
    }

    /// Unicast targets for beacons (helps across subnets / blocked broadcast).
    pub fn unicast_targets(&self) -> Vec<SocketAddr> {
        let mut v: Vec<SocketAddr> = read(&self.peers)
            .values()
            .filter(|p| p.online)
            .map(|p| SocketAddr::new(p.addr, PORT))
            .collect();
        for m in read(&self.manual).iter() {
            if let Ok(sa) = m.parse::<SocketAddr>() {
                v.push(SocketAddr::new(sa.ip(), PORT));
            } else if let Ok(ip) = m.parse::<IpAddr>() {
                v.push(SocketAddr::new(ip, PORT));
            }
        }
        v.sort();
        v.dedup();
        v
    }

    // ------------------------------------------------------------- peers API

    /// Online peers and the address we use for them (tunnel manager).
    pub fn online_peer_bases(&self) -> Vec<(String, SocketAddr)> {
        read(&self.peers)
            .iter()
            .filter(|(_, p)| p.online)
            .map(|(id, p)| (id.clone(), p.base()))
            .collect()
    }

    /// Pool key for a tunnel offered by `id`: the address our client uses for
    /// that peer, or the socket's source address if we do not know it yet.
    pub fn tunnel_key(&self, id: &str, remote: IpAddr, port: u16) -> SocketAddr {
        read(&self.peers).get(id).map(Peer::base).unwrap_or(SocketAddr::new(remote, port))
    }

    pub fn peer_base(&self, id: &str) -> Option<(SocketAddr, String)> {
        read(&self.peers)
            .get(id)
            .filter(|p| p.online)
            .map(|p| (p.base(), p.node.name.clone()))
    }

    /// Name and online state of a known peer.
    pub fn peer_info(&self, id: &str) -> Option<(String, bool)> {
        read(&self.peers).get(id).map(|p| (p.node.name.clone(), p.online))
    }

    /// The peer is online and we hold its current index (so an item missing
    /// from it has really been removed).
    pub fn peer_index_loaded(&self, id: &str) -> bool {
        read(&self.peers)
            .get(id)
            .map(|p| p.online && p.loaded_rev > 0 && p.loaded_rev == p.announced_rev && !p.fetching)
            .unwrap_or(false)
    }

    pub fn peer_item(&self, owner: &str, item: &str) -> Option<ShareItem> {
        read(&self.peers)
            .get(owner)
            .and_then(|p| p.items.iter().find(|i| i.id == item).cloned())
    }

    pub async fn add_manual_peer(self: &Arc<Self>, addr: &str) -> Result<(), String> {
        let addr = addr.trim().to_string();
        if addr.is_empty() {
            return Err("Indirizzo vuoto".into());
        }
        let sa = resolve_addr(&addr)
            .await
            .ok_or_else(|| format!("Impossibile risolvere \"{addr}\""))?;
        self.db.add_manual_peer(&addr)?;
        {
            let mut m = write(&self.manual);
            if !m.contains(&addr) {
                m.push(addr.clone());
            }
        }
        // Probe right away for immediate feedback.
        let res = net::get_json::<Beacon>(&self.http, sa, "/api/v1/hello", Duration::from_secs(4)).await;
        self.mark_dirty();
        match res {
            Ok(b) if b.node.id == self.node.id => Err("Questo indirizzo è il PC locale".into()),
            Ok(b) => {
                self.observe(&b, sa.ip(), true);
                Ok(())
            }
            Err(e) => Err(format!(
                "Peer salvato ma non raggiungibile ora ({e}). Verrà ritentato automaticamente."
            )),
        }
    }

    pub fn remove_manual_peer(&self, addr: &str) -> Result<(), String> {
        self.db.remove_manual_peer(addr)?;
        write(&self.manual).retain(|a| a != addr);
        if let Some(ip) = addr.parse::<IpAddr>().ok().or_else(|| addr.parse::<SocketAddr>().ok().map(|s| s.ip())) {
            for p in write(&self.peers).values_mut() {
                if p.addr == ip {
                    p.manual = false;
                }
            }
        }
        self.mark_dirty();
        Ok(())
    }

    // ------------------------------------------------------------- snapshot

    pub fn snapshot(&self) -> Snapshot {
        let mut files: Vec<UiFile> = read(&self.shares)
            .iter()
            .map(|s| (s, self.sync.owned_members(&s.item.id, &self.node.id).is_some()))
            .map(|(s, synced)| UiFile {
                key: format!("{}:{}", self.node.id, s.item.id),
                id: s.item.id.clone(),
                owner_id: self.node.id.clone(),
                owner_name: self.node.name.clone(),
                is_local: true,
                name: s.item.name.clone(),
                kind: s.item.kind,
                size: s.item.size,
                mtime: s.item.mtime,
                shared_at: s.item.shared_at,
                files: s.item.files,
                missing: s.item.missing,
                path: Some(s.path.display().to_string()),
                sync: synced,
                synced,
                snapshot: false,
            })
            .collect();
        let mut peers = Vec::new();
        for (id, p) in read(&self.peers).iter() {
            peers.push(UiPeer {
                id: id.clone(),
                name: p.node.name.clone(),
                addr: p.addr.to_string(),
                port: p.node.port,
                online: p.online,
                seen_ago_ms: p.last_seen.elapsed().as_millis() as u64,
                files: p.items.len(),
                manual: p.manual,
                version: p.node.version.clone(),
                error: p.error.clone(),
                reverse: self.http.reverse_only(p.base()),
            });
            if p.online {
                files.extend(p.items.iter().map(|i| UiFile {
                    key: format!("{}:{}", id, i.id),
                    id: i.id.clone(),
                    owner_id: id.clone(),
                    owner_name: p.node.name.clone(),
                    is_local: false,
                    name: i.name.clone(),
                    kind: i.kind,
                    size: i.size,
                    mtime: i.mtime,
                    shared_at: i.shared_at,
                    files: i.files,
                    missing: i.missing,
                    path: None,
                    sync: i.sync,
                    synced: i.sync && self.sync.contains(&i.id),
                    snapshot: i.sync && !self.sync.contains(&i.id) && self.sync.is_snapshot(&i.id),
                }));
            }
        }
        peers.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Snapshot {
            node: self.node.clone(),
            rev: self.rev(),
            peers,
            files,
            events: lock(&self.events).iter().take(200).cloned().collect(),
            manual_peers: read(&self.manual).clone(),
            syncs: crate::sync::ui(self),
            local_ips: self.diag.lock().map(|d| d.interfaces.clone()).unwrap_or_default(),
        }
    }

    pub fn download_dir(&self) -> PathBuf {
        let base = std::env::var_os("USERPROFILE")
            .map(|p| PathBuf::from(p).join("Downloads"))
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.data_dir.clone());
        base.join("LAN File Share")
    }
}

/// Builds a share from a filesystem path (blocking: may walk directories).
fn build_share(path: &Path) -> Result<LocalShare, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());
    let (kind, size, files) = if meta.is_dir() {
        let (size, files) = util::dir_stats(path);
        (ItemKind::Dir, size, files)
    } else {
        (ItemKind::File, meta.len(), 0)
    };
    Ok(LocalShare {
        item: ShareItem {
            id: uuid::Uuid::new_v4().simple().to_string(),
            name,
            kind,
            size,
            mtime: util::unix_secs(meta.modified()),
            shared_at: util::now_ms(),
            files,
            missing: false,
            sync: false,
            members: Vec::new(),
        },
        path: path.to_path_buf(),
    })
}

/// Accepts `ip`, `ip:port`, `host` or `host:port`.
pub async fn resolve_addr(s: &str) -> Option<SocketAddr> {
    if let Ok(sa) = s.parse::<SocketAddr>() {
        return Some(sa);
    }
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Some(SocketAddr::new(ip, PORT));
    }
    let with_port = if s.contains(':') { s.to_string() } else { format!("{s}:{PORT}") };
    tokio::net::lookup_host(with_port)
        .await
        .ok()?
        .find(|a| a.is_ipv4())
}
