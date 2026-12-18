//! "Share and sync": a shared folder that subscribers download and keep
//! identical. Every participant (owner + subscribers) edits its own copy and
//! the changes flow to all the others.
//!
//! Design:
//! * **pull only**: each node pulls the manifests of the other participants
//!   and downloads newer versions. Nobody can write on a peer's disk, and it
//!   works through reverse tunnels like every other request;
//! * every path carries a **version vector** (node id -> edit counter). A
//!   local edit bumps our counter; a remote entry that dominates ours is
//!   applied; concurrent edits are a conflict: the newest (mtime, then node
//!   id) wins everywhere and the loser node keeps its version as
//!   `name (conflitto PC).ext`, which then syncs like any other file;
//! * deletions are tombstones (they carry a version vector too);
//! * files deleted or overwritten by a remote change are moved to
//!   `<root>/.lfs-sync/cestino/<ms>/` while the sync is in progress; trash
//!   and temp files are emptied as soon as every member is in sync (and
//!   pruned after 30 days if that never happens);
//! * local changes are detected by a periodic scan (size + mtime in ms);
//!   after a download the file mtime is set to the source one;
//! * a node that changed something POSTs `/sync/{sid}/changed` to the others
//!   (instant propagation); the periodic cycle (manifest with ETag) is the
//!   safety net. Changes also flow transitively, so a subscriber that cannot
//!   reach another one still gets its edits through the owner.

use crate::core::Core;
use crate::db::{Db, SyncFolderRow};
use crate::model::*;
use crate::net;
use crate::transfer;
use crate::util;
use bytes::Bytes;
use futures_util::StreamExt;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[cfg(not(test))]
const CYCLE: Duration = Duration::from_secs(4);
#[cfg(test)]
const CYCLE: Duration = Duration::from_millis(400);
const PARALLEL_FILES: usize = 4;
/// After a file-system event, wait for the save to settle (Office writes a
/// temp file, then renames) and coalesce bursts into one scan.
const SETTLE: Duration = Duration::from_millis(300);
/// Hidden working folder inside each sync root (temp downloads, trash).
pub const META_DIR: &str = ".lfs-sync";
const TRASH_DIR: &str = "cestino";
const TMP_DIR: &str = "tmp";
const TRASH_KEEP_MS: i64 = 30 * 24 * 3600 * 1000;
const MAX_MANIFEST: usize = 256 * 1024 * 1024;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

// ================================================================== state

pub struct Folder {
    pub sid: String,
    pub owner: String,
    inner: Mutex<Inner>,
    wake: Notify,
    /// Set by the file-system watcher: something changed under the root.
    touched: Notify,
    stop: CancellationToken,
}

struct Inner {
    name: String,
    root: PathBuf,
    /// Subscribers (owner excluded).
    members: Vec<String>,
    entries: HashMap<String, SyncEntry>,
    rev: u64,
    /// Member id -> manifest revision fully applied (sent as ETag).
    applied: HashMap<String, u64>,
    cache: Option<(u64, Bytes, Bytes)>,
    /// Member id -> last manifest error logged (avoids one line per cycle).
    fetch_errors: HashMap<String, String>,
    state: String,
    error: Option<String>,
    last_sync: Option<i64>,
    conflicts: u64,
    files: u64,
    size: u64,
}

impl Inner {
    fn recount(&mut self) {
        let (mut files, mut size) = (0, 0);
        for e in self.entries.values().filter(|e| !e.deleted && !e.dir) {
            files += 1;
            size += e.size;
        }
        self.files = files;
        self.size = size;
    }
}

impl Folder {
    fn new(row: SyncFolderRow, entries: Vec<SyncEntry>) -> Arc<Self> {
        let mut inner = Inner {
            name: row.name,
            root: row.root,
            members: row.members,
            // Paths ignored since they were recorded are dropped, not
            // tombstoned: the other PCs must keep their own copy.
            entries: entries.into_iter().filter(|e| !ignored_rel(&e.path)).map(|e| (e.path.clone(), e)).collect(),
            rev: util::now_ms() as u64,
            applied: HashMap::new(),
            cache: None,
            fetch_errors: HashMap::new(),
            state: "waiting".into(),
            error: None,
            last_sync: None,
            conflicts: 0,
            files: 0,
            size: 0,
        };
        inner.recount();
        Arc::new(Self {
            sid: row.sid,
            owner: row.owner,
            inner: Mutex::new(inner),
            wake: Notify::new(),
            touched: Notify::new(),
            stop: CancellationToken::new(),
        })
    }

    fn row(&self) -> SyncFolderRow {
        let i = lock(&self.inner);
        SyncFolderRow {
            sid: self.sid.clone(),
            name: i.name.clone(),
            owner: self.owner.clone(),
            root: i.root.clone(),
            members: i.members.clone(),
        }
    }

    pub fn root(&self) -> PathBuf {
        lock(&self.inner).root.clone()
    }

    pub fn name(&self) -> String {
        lock(&self.inner).name.clone()
    }

    pub fn members(&self) -> Vec<String> {
        lock(&self.inner).members.clone()
    }

    /// Everyone taking part except `me` (owner included).
    fn others(&self, me: &str) -> Vec<String> {
        let mut v = vec![self.owner.clone()];
        v.extend(self.members());
        v.retain(|m| m != me);
        v.dedup();
        v
    }

    fn set_status(&self, state: &str, error: Option<String>) -> bool {
        let mut i = lock(&self.inner);
        let changed = i.state != state || i.error != error;
        if changed {
            match &error {
                Some(e) => log::warn!("sync \"{}\": {state}: {e}", i.name),
                None => log::info!("sync \"{}\": {state}", i.name),
            }
        }
        i.state = state.into();
        i.error = error;
        if state == "idle" {
            i.last_sync = Some(util::now_ms());
        }
        changed
    }
}

/// All sync folders of this node, owned and subscribed.
#[derive(Default)]
pub struct Syncs {
    folders: Mutex<HashMap<String, Arc<Folder>>>,
    /// Sync folders downloaded once without subscribing.
    snapshots: Mutex<HashSet<String>>,
}

impl Syncs {
    pub fn load(db: &Db) -> Self {
        let folders = db
            .load_sync_folders()
            .into_iter()
            .map(|row| {
                let entries = db.load_sync_entries(&row.sid);
                (row.sid.clone(), Folder::new(row, entries))
            })
            .collect();
        let snapshots = db.load_sync_snapshots().into_iter().collect();
        Self { folders: Mutex::new(folders), snapshots: Mutex::new(snapshots) }
    }

    pub fn is_snapshot(&self, sid: &str) -> bool {
        lock(&self.snapshots).contains(sid)
    }

    pub fn set_snapshot(&self, db: &Db, sid: &str, owner: &str, on: bool) {
        let changed = if on { lock(&self.snapshots).insert(sid.into()) } else { lock(&self.snapshots).remove(sid) };
        if changed {
            if let Err(e) = db.set_sync_snapshot(sid, owner, on) {
                log::error!("sync {sid}: db: {e}");
            }
        }
    }

    /// A peer became reachable (or published a new index): every folder it
    /// takes part in syncs right away instead of at the next cycle.
    pub fn wake_peer(&self, peer: &str) {
        for f in self.all() {
            if f.owner == peer || f.members().iter().any(|m| m == peer) {
                f.wake.notify_one();
            }
        }
    }

    pub fn get(&self, sid: &str) -> Option<Arc<Folder>> {
        lock(&self.folders).get(sid).cloned()
    }

    pub fn all(&self) -> Vec<Arc<Folder>> {
        lock(&self.folders).values().cloned().collect()
    }

    pub fn contains(&self, sid: &str) -> bool {
        lock(&self.folders).contains_key(sid)
    }

    /// Subscribers of a folder owned by `me` (for the published index).
    pub fn owned_members(&self, sid: &str, me: &str) -> Option<Vec<String>> {
        let f = self.get(sid)?;
        (f.owner == me).then(|| f.members())
    }

    fn insert(&self, f: Arc<Folder>) {
        lock(&self.folders).insert(f.sid.clone(), f);
    }

    fn remove(&self, sid: &str) -> Option<Arc<Folder>> {
        lock(&self.folders).remove(sid)
    }

    /// Serialized manifest (plain, gzip), cached per revision.
    pub fn manifest_bytes(&self, sid: &str, me: &str) -> Option<(u64, Bytes, Bytes)> {
        let f = self.get(sid)?;
        let entries = {
            let i = lock(&f.inner);
            if let Some(c) = i.cache.as_ref().filter(|c| c.0 == i.rev) {
                return Some(c.clone());
            }
            SyncManifest {
                sid: sid.into(),
                node: me.into(),
                rev: i.rev,
                // Files of an adopted folder not reconciled yet stay private.
                entries: i.entries.values().filter(|e| !e.vv.is_empty()).cloned().collect(),
            }
        };
        let plain = Bytes::from(serde_json::to_vec(&entries).unwrap_or_default());
        let gz = Bytes::from(net::gzip(&plain));
        let out = (entries.rev, plain, gz);
        lock(&f.inner).cache = Some(out.clone());
        Some(out)
    }

    /// Absolute path of a file inside a sync folder (for `/sync/{sid}/file`).
    pub fn resolve(&self, sid: &str, rel: &str) -> Option<PathBuf> {
        let f = self.get(sid)?;
        if rel.is_empty() || ignored_rel(rel) {
            return None;
        }
        util::safe_join(&f.root(), rel)
    }

    pub fn wake(&self, sid: &str) -> bool {
        match self.get(sid) {
            Some(f) => {
                f.wake.notify_one();
                true
            }
            None => false,
        }
    }
}

// ============================================================ version vectors

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Cmp {
    Equal,
    LocalNewer,
    RemoteNewer,
    Concurrent,
}

pub fn compare(l: &BTreeMap<String, u64>, r: &BTreeMap<String, u64>) -> Cmp {
    let (mut lg, mut rg) = (false, false);
    for k in l.keys().chain(r.keys()) {
        let a = l.get(k).copied().unwrap_or(0);
        let b = r.get(k).copied().unwrap_or(0);
        lg |= a > b;
        rg |= b > a;
    }
    match (lg, rg) {
        (false, false) => Cmp::Equal,
        (true, false) => Cmp::LocalNewer,
        (false, true) => Cmp::RemoteNewer,
        (true, true) => Cmp::Concurrent,
    }
}

pub fn merge(l: &BTreeMap<String, u64>, r: &BTreeMap<String, u64>) -> BTreeMap<String, u64> {
    let mut out = l.clone();
    for (k, v) in r {
        let e = out.entry(k.clone()).or_insert(0);
        *e = (*e).max(*v);
    }
    out
}

// ============================================================== local scan

/// Folders that never sync: version-control metadata and dependency caches.
/// They change in bulk on every PC (git, npm install) and syncing them only
/// produces conflicts and trash; each PC regenerates its own.
const IGNORED_DIRS: &[&str] = &[".git", ".svn", ".hg", "node_modules", "__pycache__", ".venv"];

/// Files that never sync: Office/LibreOffice lock files, Explorer metadata,
/// our partial downloads, our own database and log (the portable app may sit
/// inside a synced folder: its log changes on every line, each change was
/// logged, and the file could never be copied in one piece), plus the
/// folders in `IGNORED_DIRS`.
fn ignored_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    IGNORED_DIRS.contains(&lower.as_str())
        || name.starts_with("~$")
        || name.starts_with(".~lock.")
        || (name.starts_with('~') && lower.ends_with(".tmp"))
        || lower == "thumbs.db"
        || lower == "desktop.ini"
        || lower == ".ds_store"
        || lower.ends_with(".lfspart")
        || lower.starts_with("lan_share.db")
        || lower == "lan-file-share.log"
        || lower == "lan-file-share.old.log"
}

fn ignored_rel(rel: &str) -> bool {
    let mut parts = rel.split('/');
    parts.next().map(|p| p.eq_ignore_ascii_case(META_DIR)).unwrap_or(true) || rel.split('/').any(ignored_name)
}

/// Local path for an untrusted relative path coming from a peer: every
/// component must be a valid Windows name (so no `..`, drive or separator),
/// and no existing ancestor may be a symlink/junction leading elsewhere.
pub fn local_path(root: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || ignored_rel(rel) {
        return None;
    }
    let mut out = root.to_path_buf();
    let parts: Vec<&str> = rel.split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        if !util::valid_file_name(part) || part.trim() != *part {
            return None;
        }
        out.push(part);
        if i + 1 < parts.len() {
            if let Ok(m) = std::fs::symlink_metadata(&out) {
                if m.file_type().is_symlink() {
                    return None;
                }
            }
        }
    }
    Some(out)
}

#[derive(Clone, Copy, Debug)]
pub struct Stat {
    pub dir: bool,
    pub size: u64,
    pub mtime: i64,
}

fn mtime_ms(m: &std::fs::Metadata) -> i64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Walks the sync root. `complete = false` if some directory could not be
/// read: in that case missing paths must not be taken as deletions.
pub fn local_stats(root: &Path) -> (HashMap<String, Stat>, bool) {
    let mut out = HashMap::new();
    let mut complete = true;
    let walker = walkdir::WalkDir::new(root)
        .min_depth(1)
        .follow_links(false)
        .into_iter()
        // Ignored folders are pruned, not just skipped: nothing inside them syncs.
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !(e.depth() == 1 && name.eq_ignore_ascii_case(META_DIR)) && !ignored_name(&name)
        });
    for entry in walker {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => {
                complete = false;
                continue;
            }
        };
        let ft = entry.file_type();
        if ft.is_symlink() || ignored_name(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else { continue };
        let rel = rel.to_string_lossy().replace('\\', "/");
        if ft.is_dir() {
            out.insert(rel, Stat { dir: true, size: 0, mtime: 0 });
        } else if let Ok(m) = entry.metadata() {
            out.insert(rel, Stat { dir: false, size: m.len(), mtime: mtime_ms(&m) });
        } else {
            complete = false;
        }
    }
    (out, complete)
}

fn bump(vv: &mut BTreeMap<String, u64>, me: &str) {
    *vv.entry(me.to_string()).or_insert(0) += 1;
}

/// Turns a scan into versioned entries: new/modified paths and (if the scan
/// is complete) deletions bump our counter. Returns the changed entries.
/// `adopt`: the folder existed before subscribing; new paths get an empty
/// vector (unversioned) until they are reconciled with the others' state.
pub fn diff_local(entries: &mut HashMap<String, SyncEntry>, stats: &HashMap<String, Stat>, complete: bool, me: &str, adopt: bool) -> Vec<SyncEntry> {
    let mut out = Vec::new();
    for (path, st) in stats {
        let prev = entries.get(path);
        if let Some(e) = prev {
            if !e.deleted && e.dir == st.dir && (st.dir || (e.size == st.size && e.mtime == st.mtime)) {
                continue;
            }
        }
        let mut vv = prev.map(|e| e.vv.clone()).unwrap_or_default();
        if !(adopt && vv.is_empty()) {
            bump(&mut vv, me);
        }
        let e = SyncEntry {
            path: path.clone(),
            dir: st.dir,
            size: st.size,
            mtime: st.mtime,
            deleted: false,
            vv,
            by: me.into(),
        };
        entries.insert(path.clone(), e.clone());
        out.push(e);
    }
    if complete {
        for e in entries.values_mut() {
            if !e.deleted && !stats.contains_key(&e.path) {
                e.deleted = true;
                bump(&mut e.vv, me);
                e.by = me.into();
                out.push(e.clone());
            }
        }
    }
    out
}

// ================================================================ planning

#[derive(Debug, Clone)]
pub enum Action {
    /// Store the entry as is (nothing to do on disk).
    Record(SyncEntry),
    /// Bring the remote version on disk. `local` is the entry we had when
    /// planning (the file on disk must still match it); `conflict` = keep the
    /// local version as a conflict copy.
    Take { remote: SyncEntry, local: Option<SyncEntry>, conflict: bool },
}

/// Decides what to do with a remote manifest. Pure (unit-tested).
pub fn plan(entries: &HashMap<String, SyncEntry>, remote: Vec<SyncEntry>, me: &str) -> Vec<Action> {
    let mut out = Vec::new();
    for r in remote {
        if r.path.is_empty() || ignored_rel(&r.path) {
            continue;
        }
        let l = entries.get(&r.path);
        // Adopted folder, file not reconciled yet: the most recent edit wins
        // (same size and mtime = same file, nothing to download).
        if let Some(l) = l.filter(|l| l.vv.is_empty() && !l.deleted) {
            match (l.dir, r.dir, r.deleted) {
                // Deleted elsewhere: ours is kept and versioned as new.
                (_, _, true) => {}
                (true, true, false) => out.push(Action::Record(SyncEntry { vv: r.vv, by: r.by, ..l.clone() })),
                (false, false, false) if l.size == r.size && (l.mtime - r.mtime).abs() < 2000 => {
                    out.push(Action::Record(SyncEntry { vv: r.vv, by: r.by, ..l.clone() }))
                }
                (false, false, false) if l.mtime > r.mtime => {
                    let mut vv = r.vv;
                    bump(&mut vv, me);
                    out.push(Action::Record(SyncEntry { vv, by: me.into(), ..l.clone() }));
                }
                // Older or different kind: theirs replaces it (ours to the trash).
                _ => out.push(Action::Take { remote: r, local: Some(l.clone()), conflict: false }),
            }
            continue;
        }
        let cmp = l.map(|l| compare(&l.vv, &r.vv)).unwrap_or(Cmp::RemoteNewer);
        match cmp {
            Cmp::Equal | Cmp::LocalNewer => {}
            Cmp::RemoteNewer => match l {
                None if r.deleted => out.push(Action::Record(r)),
                Some(l) if l.deleted && r.deleted => out.push(Action::Record(r)),
                Some(l) if !l.deleted && l.dir && r.dir && !r.deleted => out.push(Action::Record(SyncEntry { vv: r.vv, by: r.by, ..l.clone() })),
                // Same version under a newer vector (a merge after a conflict
                // we won): no download, and no copy of it in the trash.
                Some(l) if !l.deleted && !r.deleted && !l.dir && !r.dir && (l.by.as_str(), l.size, l.mtime) == (r.by.as_str(), r.size, r.mtime) => {
                    out.push(Action::Record(SyncEntry { vv: r.vv, ..l.clone() }))
                }
                _ => out.push(Action::Take { remote: r, local: l.cloned(), conflict: false }),
            },
            Cmp::Concurrent => {
                let l = l.expect("concurrent implies a local entry");
                let vv = merge(&l.vv, &r.vv);
                let remote_wins = match (l.deleted, r.deleted) {
                    (true, true) => {
                        out.push(Action::Record(SyncEntry { vv, ..l.clone() }));
                        continue;
                    }
                    // An edit always beats a deletion.
                    (true, false) => true,
                    (false, true) => false,
                    (false, false) if l.dir && r.dir => {
                        out.push(Action::Record(SyncEntry { vv, ..l.clone() }));
                        continue;
                    }
                    (false, false) if (r.mtime, &r.by) > (l.mtime, &l.by) => true,
                    // Our edit wins: change nothing. Recording the merged
                    // vector here would make it dominate the loser's, which
                    // would then see "remote newer" and overwrite its edit
                    // without a conflict copy. Left concurrent, the loser
                    // keeps its version as a copy and spreads the merge.
                    (false, false) => continue,
                };
                if remote_wins {
                    out.push(Action::Take { conflict: !l.deleted, remote: SyncEntry { vv, ..r }, local: Some(l.clone()) });
                } else {
                    // Our edit beats a remote deletion: the merged vector
                    // brings the file back on the deleting side.
                    out.push(Action::Record(SyncEntry { vv, ..l.clone() }));
                }
            }
        }
    }
    out
}

// =============================================================== applying

enum Outcome {
    Done(SyncEntry),
    /// The local file changed after the last scan (or the source changed
    /// during the download): retry after a rescan. Holds the reason.
    Skipped(String),
}

fn unchanged(m: &std::fs::Metadata, l: &SyncEntry) -> bool {
    if l.dir {
        return m.is_dir();
    }
    m.is_file() && m.len() == l.size && mtime_ms(m) == l.mtime
}

/// What is at `path` matches what we last recorded (so we may replace it).
fn disk_matches(path: &Path, l: Option<&SyncEntry>) -> std::io::Result<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(m) => match l.filter(|l| !l.deleted) {
            Some(l) if !m.file_type().is_symlink() && unchanged(&m, l) => Ok(Some(m)),
            Some(l) => Err(std::io::Error::other(format!(
                "sul disco {} byte, mtime {} (registrato {} byte, mtime {})",
                m.len(),
                mtime_ms(&m),
                l.size,
                l.mtime
            ))),
            None => Err(std::io::Error::other("presente sul disco ma non ancora registrato")),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if l.map(|l| l.deleted).unwrap_or(true) {
                Ok(None)
            } else {
                Err(std::io::Error::other("non più presente sul disco"))
            }
        }
        Err(e) => Err(e),
    }
}

/// Moves a file/folder into `<root>/.lfs-sync/cestino/<ms>/<rel>`.
fn to_trash(root: &Path, rel: &str, path: &Path) -> Result<(), String> {
    let mut dest = root.join(META_DIR).join(TRASH_DIR).join(util::now_ms().to_string());
    for part in rel.split('/') {
        dest.push(part);
    }
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("cestino: {e}"))?;
    }
    std::fs::rename(path, &dest).map_err(|e| format!("impossibile spostare \"{rel}\" nel cestino: {e}"))
}

/// `name (conflitto PC).ext`, unique in the same folder.
pub fn conflict_path(path: &Path, node_name: &str) -> PathBuf {
    let parent = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let p = Path::new(&name);
    let (stem, ext) = match (p.file_stem(), p.extension()) {
        (Some(s), Some(e)) if !name.starts_with('.') => (s.to_string_lossy().to_string(), Some(e.to_string_lossy().to_string())),
        _ => (name.clone(), None),
    };
    let tag = util::sanitize_file_name(node_name);
    let candidate = match ext {
        Some(e) => format!("{stem} (conflitto {tag}).{e}"),
        None => format!("{stem} (conflitto {tag})"),
    };
    util::unique_path(parent, &candidate)
}

/// Byte-for-byte comparison of two files (sizes already known to match).
fn same_content(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let (Ok(fa), Ok(fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    let (mut ra, mut rb) = (std::io::BufReader::with_capacity(1 << 16, fa), std::io::BufReader::with_capacity(1 << 16, fb));
    let (mut ba, mut bb) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let n = match ra.read(&mut ba) {
            Ok(n) => n,
            Err(_) => return false,
        };
        if n == 0 {
            // `a` is over: equal only if `b` is over too.
            return matches!(rb.read(&mut bb[..1]), Ok(0));
        }
        if rb.read_exact(&mut bb[..n]).is_err() || ba[..n] != bb[..n] {
            return false;
        }
    }
}

fn set_mtime(path: &Path, mtime: i64) {
    let when = std::time::UNIX_EPOCH + Duration::from_millis(mtime.max(0) as u64);
    if let Ok(f) = std::fs::File::options().write(true).open(path) {
        let _ = f.set_modified(when);
    }
}

/// Makes room at `path` for the incoming version.
fn clear_target(root: &Path, rel: &str, path: &Path, existing: Option<std::fs::Metadata>, conflict: bool, node_name: &str) -> Result<Option<String>, String> {
    let Some(m) = existing else { return Ok(None) };
    if conflict {
        let copy = conflict_path(path, node_name);
        std::fs::rename(path, &copy).map_err(|e| format!("copia di conflitto di \"{rel}\": {e}"))?;
        return Ok(Some(copy.file_name().unwrap_or_default().to_string_lossy().to_string()));
    }
    if m.is_dir() {
        // A folder replaced by a file: its content was deleted by the same
        // manifest. If something is left, keep it aside instead of losing it.
        if std::fs::remove_dir(path).is_err() {
            let copy = conflict_path(path, node_name);
            std::fs::rename(path, &copy).map_err(|e| e.to_string())?;
        }
        return Ok(None);
    }
    to_trash(root, rel, path)?;
    Ok(None)
}

/// Deletion or folder creation (no network).
fn apply_local(root: &Path, r: &SyncEntry, l: Option<&SyncEntry>, conflict: bool, node_name: &str) -> Result<(Outcome, Option<String>), String> {
    let Some(path) = local_path(root, &r.path) else {
        return Ok((Outcome::Done(r.clone()), None));
    };
    let existing = match disk_matches(&path, l) {
        Ok(m) => m,
        Err(e) => return Ok((Outcome::Skipped(e.to_string()), None)),
    };
    if r.deleted {
        if let Some(m) = existing {
            if m.is_dir() {
                // Only if empty: anything left inside is newer than the deletion.
                let _ = std::fs::remove_dir(&path);
            } else {
                to_trash(root, &r.path, &path)?;
            }
        }
        return Ok((Outcome::Done(r.clone()), None));
    }
    // Folder.
    let mut copy = None;
    if existing.as_ref().map(|m| !m.is_dir()).unwrap_or(false) {
        copy = clear_target(root, &r.path, &path, existing, conflict, node_name)?;
    }
    std::fs::create_dir_all(&path).map_err(|e| format!("cartella \"{}\": {e}", r.path))?;
    Ok((Outcome::Done(SyncEntry { size: 0, mtime: 0, ..r.clone() }), copy))
}

/// Downloads a file version into the temp folder, then swaps it in place.
#[allow(clippy::too_many_arguments)]
async fn apply_file(
    core: &Core,
    base: SocketAddr,
    sid: &str,
    root: &Path,
    r: &SyncEntry,
    l: Option<&SyncEntry>,
    conflict: bool,
    cancel: &CancellationToken,
) -> Result<(Outcome, Option<String>), String> {
    let Some(path) = local_path(root, &r.path) else {
        return Ok((Outcome::Done(r.clone()), None));
    };
    let tmp_dir = root.join(META_DIR).join(TMP_DIR);
    tokio::fs::create_dir_all(&tmp_dir).await.map_err(|e| e.to_string())?;
    let tmp = tmp_dir.join(uuid::Uuid::new_v4().simple().to_string());
    let url = format!("/api/v1/sync/{sid}/file?p={}", util::url_encode(&r.path));
    let progress = transfer::Progress::default();
    let got = transfer::fetch_file(core, base, &url, &tmp, &progress, cancel, false).await?;
    let size = tokio::fs::metadata(&got).await.map(|m| m.len()).unwrap_or(0);
    if size != r.size {
        // Edited again on the source while we were downloading.
        let _ = tokio::fs::remove_file(&got).await;
        return Ok((Outcome::Skipped(format!("ricevuti {size} byte invece di {} (modificato all'origine)", r.size)), None));
    }
    let root = root.to_path_buf();
    let r = r.clone();
    let l = l.cloned();
    let node_name = core.node.name.clone();
    tokio::task::spawn_blocking(move || {
        let fail = |e: String| {
            let _ = std::fs::remove_file(&got);
            Err(e)
        };
        let existing = match disk_matches(&path, l.as_ref()) {
            Ok(m) => m,
            Err(e) => {
                let _ = std::fs::remove_file(&got);
                return Ok((Outcome::Skipped(e.to_string()), None));
            }
        };
        // Same bytes already here (a copy made at another time, or the same
        // edit on both sides): only the version changes. No conflict copy,
        // nothing in the trash; the mtime follows the source as usual.
        if existing.as_ref().map(|m| m.is_file() && m.len() == r.size).unwrap_or(false) && same_content(&got, &path) {
            let _ = std::fs::remove_file(&got);
            set_mtime(&path, r.mtime);
            log::info!("sync: {} identical content, version updated only", r.path);
            let m = std::fs::metadata(&path).map_err(|e| e.to_string())?;
            return Ok((Outcome::Done(SyncEntry { size: m.len(), mtime: mtime_ms(&m), ..r }), None));
        }
        let copy = match clear_target(&root, &r.path, &path, existing, conflict, &node_name) {
            Ok(c) => c,
            Err(e) => return fail(e),
        };
        if let Some(parent) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                return fail(format!("cartella di \"{}\": {e}", r.path));
            }
        }
        if let Err(e) = std::fs::rename(&got, &path) {
            return fail(format!("impossibile scrivere \"{}\": {e}", r.path));
        }
        // Same mtime as the source: the file looks right in Explorer and the
        // next scan does not mistake it for a local edit.
        set_mtime(&path, r.mtime);
        let m = std::fs::metadata(&path).map_err(|e| e.to_string())?;
        Ok((Outcome::Done(SyncEntry { size: m.len(), mtime: mtime_ms(&m), ..r }), copy))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn depth(p: &str) -> usize {
    p.matches('/').count()
}

/// Applies a member's manifest. Returns the entries that changed and whether
/// everything was applied (if not, the manifest is fetched again).
async fn apply_manifest(core: &Arc<Core>, f: &Arc<Folder>, base: SocketAddr, member_name: &str, remote: Vec<SyncEntry>) -> (Vec<SyncEntry>, bool, Option<String>) {
    let (root, actions) = {
        let i = lock(&f.inner);
        (i.root.clone(), plan(&i.entries, remote, &core.node.id))
    };
    if actions.is_empty() {
        return (Vec::new(), true, None);
    }
    let mut changed = Vec::new();
    let mut complete = true;
    let mut error = None;
    let mut received = 0usize;
    let mut conflicts: Vec<(String, String)> = Vec::new();

    let record = |f: &Folder, e: SyncEntry, changed: &mut Vec<SyncEntry>| {
        lock(&f.inner).entries.insert(e.path.clone(), e.clone());
        changed.push(e);
    };

    let mut deletions = Vec::new();
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for a in actions {
        match &a {
            Action::Record(e) => log::debug!("sync {}: {} from {member_name}: record vv={:?}", f.sid, e.path, e.vv),
            Action::Take { remote, conflict, .. } => log::info!(
                "sync {}: {} from {member_name}: {}{} vv={:?} size={}",
                f.sid,
                remote.path,
                if remote.deleted { "delete" } else { "take" },
                if *conflict { " (conflict)" } else { "" },
                remote.vv,
                remote.size
            ),
        }
        match a {
            Action::Record(e) => record(f, e, &mut changed),
            Action::Take { remote, local, conflict } => {
                if remote.deleted {
                    deletions.push((remote, local, conflict));
                } else if remote.dir {
                    dirs.push((remote, local, conflict));
                } else {
                    files.push((remote, local, conflict));
                }
            }
        }
    }
    // Deepest first (files before their folders), then folders top-down.
    deletions.sort_by(|a, b| depth(&b.0.path).cmp(&depth(&a.0.path)).then(a.0.dir.cmp(&b.0.dir)));
    dirs.sort_by_key(|a| depth(&a.0.path));

    let node_name = core.node.name.clone();
    for (r, l, conflict) in deletions.into_iter().chain(dirs) {
        let root2 = root.clone();
        let nn = node_name.clone();
        let res = tokio::task::spawn_blocking(move || {
            let out = apply_local(&root2, &r, l.as_ref(), conflict, &nn);
            (r, out)
        })
        .await;
        match res {
            Ok((_, Ok((Outcome::Done(e), copy)))) => {
                if let Some(c) = copy {
                    conflicts.push((e.path.clone(), c));
                }
                received += 1;
                record(f, e, &mut changed);
            }
            Ok((r, Ok((Outcome::Skipped(why), _)))) => {
                log::info!("sync {}: {} skipped, retry: {why}", f.sid, r.path);
                complete = false
            }
            Ok((r, Err(e))) => {
                log::warn!("sync {}: {}: {e}", f.sid, r.path);
                complete = false;
                error = Some(e);
            }
            Err(e) => {
                complete = false;
                error = Some(e.to_string());
            }
        }
    }

    let sid = f.sid.clone();
    let results: Vec<_> = futures_util::stream::iter(files.into_iter().map(|(r, l, conflict)| {
        let root = root.clone();
        let sid = sid.clone();
        async move {
            let out = apply_file(core, base, &sid, &root, &r, l.as_ref(), conflict, &f.stop).await;
            (r, out)
        }
    }))
    .buffer_unordered(PARALLEL_FILES)
    .collect()
    .await;
    for (r, res) in results {
        match res {
            Ok((Outcome::Done(e), copy)) => {
                if let Some(c) = copy {
                    conflicts.push((e.path.clone(), c));
                }
                received += 1;
                record(f, e, &mut changed);
            }
            Ok((Outcome::Skipped(why), _)) => {
                log::info!("sync {}: {} skipped, retry: {why}", f.sid, r.path);
                complete = false
            }
            Err(e) => {
                if !f.stop.is_cancelled() {
                    log::warn!("sync {}: {}: {e}", f.sid, r.path);
                    error = Some(format!("{}: {e}", r.path));
                }
                complete = false;
            }
        }
    }

    let name = f.name();
    if received > 0 {
        let msg = if received == 1 {
            format!("ha ricevuto 1 modifica di \"{name}\" da {member_name}")
        } else {
            format!("ha ricevuto {received} modifiche di \"{name}\" da {member_name}")
        };
        core.push_event("SYNC", &node_name, msg, true);
    }
    if !conflicts.is_empty() {
        lock(&f.inner).conflicts += conflicts.len() as u64;
        for (path, copy) in conflicts {
            core.push_event(
                "CONFLICT",
                &node_name,
                format!("conflitto su \"{path}\" ({name}): la versione di questo PC è stata salvata come \"{copy}\""),
                true,
            );
        }
    }
    (changed, complete, error)
}

// ================================================================= network

async fn fetch_manifest(core: &Core, base: SocketAddr, sid: &str, last: Option<u64>) -> Result<Option<SyncManifest>, String> {
    let etag = last.map(|r| format!("\"{r}\""));
    let mut headers: Vec<(&str, &str)> = vec![("Accept-Encoding", "gzip")];
    if let Some(e) = etag.as_deref() {
        headers.push(("If-None-Match", e));
    }
    let url = format!("/api/v1/sync/{sid}/manifest");
    let timeout = Duration::from_secs(30);
    let fut = async {
        let resp = core.http.request(base, "GET", &url, &headers, None, timeout).await?;
        let status = resp.status;
        let gz = resp.header("content-encoding").map(|v| v.eq_ignore_ascii_case("gzip")).unwrap_or(false);
        let body = resp.bytes(MAX_MANIFEST).await.map_err(crate::http::describe_io)?;
        Ok::<_, String>((status, gz, body))
    };
    let (status, gz, body) = tokio::time::timeout(timeout, fut).await.map_err(|_| "timeout".to_string())??;
    match status {
        304 => return Ok(None),
        200 => {}
        404 => return Err("cartella non sincronizzata su quel PC".into()),
        s => return Err(format!("HTTP {s}")),
    }
    let man = tokio::task::spawn_blocking(move || {
        let raw = if gz { net::gunzip(&body)? } else { body };
        serde_json::from_slice::<SyncManifest>(&raw).map_err(|e| format!("manifest non valido: {e}"))
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(Some(man))
}

fn post(core: &Arc<Core>, base: SocketAddr, sid: &str, action: &str, rev: u64) -> impl std::future::Future<Output = Result<(), String>> {
    let body = Bytes::from(serde_json::to_vec(&SyncMsg { node: core.node.clone(), rev }).unwrap_or_default());
    let url = format!("/api/v1/sync/{sid}/{action}");
    let http = core.http.clone();
    async move { net::post_json(&http, base, &url, body, Duration::from_secs(5)).await }
}

fn notify_changed(core: &Arc<Core>, f: &Folder, rev: u64) {
    for m in f.others(&core.node.id) {
        if let Some((base, _)) = core.peer_base(&m) {
            let fut = post(core, base, &f.sid, "changed", rev);
            util::spawn(async move {
                let _ = fut.await;
            });
        }
    }
}

// ================================================================== worker

fn prune_trash(root: &Path) {
    let dir = root.join(META_DIR).join(TRASH_DIR);
    let Ok(rd) = std::fs::read_dir(&dir) else { return };
    let limit = util::now_ms() - TRASH_KEEP_MS;
    for e in rd.flatten() {
        let old = e.file_name().to_string_lossy().parse::<i64>().map(|ts| ts < limit).unwrap_or(false);
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn spawn_worker(core: &Arc<Core>, f: Arc<Folder>) {
    let core = core.clone();
    util::spawn(async move {
        let root = f.root();
        let _ = tokio::task::spawn_blocking(move || {
            // Leftovers of interrupted downloads.
            let _ = std::fs::remove_dir_all(root.join(META_DIR).join(TMP_DIR));
            prune_trash(&root);
        })
        .await;
        // Kept alive for the worker's lifetime (dropping it stops watching).
        let _watcher = watch(&f);
        {
            // One lock for everything: the format arguments live until the
            // end of the statement, so separate locks would deadlock.
            let i = lock(&f.inner);
            log::info!(
                "sync {} \"{}\": start, root {}, {}, {} entries, members {:?}, watcher {}",
                f.sid,
                i.name,
                i.root.display(),
                if f.owner == core.node.id { "owner".to_string() } else { format!("owner {}", f.owner) },
                i.entries.len(),
                i.members,
                if _watcher.is_some() { "on" } else { "OFF" }
            );
        }
        let mut n: u64 = 0;
        loop {
            if f.stop.is_cancelled() {
                return;
            }
            cycle(&core, &f).await;
            n += 1;
            if n % 900 == 0 {
                let root = f.root();
                let _ = tokio::task::spawn_blocking(move || prune_trash(&root)).await;
            }
            tokio::select! {
                _ = f.wake.notified() => {}
                _ = f.touched.notified() => tokio::time::sleep(SETTLE).await,
                _ = tokio::time::sleep(CYCLE) => {}
                _ = f.stop.cancelled() => return,
            }
        }
    });
}

/// Wakes the worker as soon as something changes under the root, so a saved
/// file is sent right away. The periodic scan stays as a fallback (network
/// drives and some file systems do not report changes).
fn watch(f: &Arc<Folder>) -> Option<notify::RecommendedWatcher> {
    use notify::Watcher;
    let root = f.root();
    let meta = root.join(META_DIR);
    let root_w = root.clone();
    let weak = Arc::downgrade(f);
    let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(ev) = res else { return };
        // Our own temp/trash traffic is not an edit.
        // Same for ignored folders (a build or npm install fires thousands).
        let quiet = |p: &PathBuf| {
            p.starts_with(&meta) || p.strip_prefix(&root_w).map(|r| r.components().any(|c| ignored_name(&c.as_os_str().to_string_lossy()))).unwrap_or(false)
        };
        if !ev.paths.is_empty() && ev.paths.iter().all(quiet) {
            return;
        }
        if let Some(f) = weak.upgrade() {
            f.touched.notify_one();
        }
    })
    .map_err(|e| log::warn!("sync {}: watcher: {e}", f.sid))
    .ok()?;
    if let Err(e) = w.watch(&root, notify::RecursiveMode::Recursive) {
        log::warn!("sync {}: cannot watch {}: {e}", f.sid, root.display());
        return None;
    }
    Some(w)
}

pub fn start_all(core: &Arc<Core>) {
    for f in core.sync.all() {
        spawn_worker(core, f);
    }
}

async fn cycle(core: &Arc<Core>, f: &Arc<Folder>) {
    let me = core.node.id.clone();

    // Subscriber: follow the owner's published item (members, stop).
    if f.owner != me {
        match core.peer_item(&f.owner, &f.sid) {
            Some(item) if item.sync => {
                let mut members = item.members.clone();
                if !members.contains(&me) {
                    members.push(me.clone());
                }
                let changed = {
                    let mut i = lock(&f.inner);
                    let changed = i.members != members;
                    i.members = members;
                    changed
                };
                if changed {
                    let _ = core.db.save_sync_folder(&f.row());
                    core.mark_dirty();
                }
            }
            _ if core.peer_index_loaded(&f.owner) => {
                let name = f.name();
                let owner = core.peer_base(&f.owner).map(|(_, n)| n).unwrap_or_default();
                forget(core, &f.sid);
                core.push_event(
                    "SYNC",
                    &core.node.name.clone(),
                    format!("sincronizzazione di \"{name}\" interrotta: {owner} non la condivide più (i file restano sul disco)"),
                    true,
                );
                return;
            }
            _ => {}
        }
    }

    let root = f.root();
    if !root.is_dir() {
        if f.set_status("error", Some(format!("Cartella non trovata: {}", root.display()))) {
            core.mark_dirty();
        }
        return;
    }

    // 1) Local edits.
    let scan_root = root.clone();
    let Ok((stats, complete)) = tokio::task::spawn_blocking(move || local_stats(&scan_root)).await else {
        return;
    };
    let mut changed = {
        let mut i = lock(&f.inner);
        // A subscriber with nothing versioned yet is adopting the folder.
        let adopt = f.owner != me && i.entries.values().all(|e| e.vv.is_empty());
        diff_local(&mut i.entries, &stats, complete, &me, adopt)
    };
    for e in &changed {
        log::info!(
            "sync {}: local {} {} size={} mtime={} vv={:?}",
            f.sid,
            if e.deleted { "delete" } else { "change" },
            e.path,
            e.size,
            e.mtime,
            e.vv
        );
    }

    // 2) Remote edits, from every reachable participant.
    let mut any_online = false;
    let mut reconciled = false;
    // Paths some member has (not deleted), from the manifests fetched now.
    let mut fetched = false;
    let mut remote_paths: HashSet<String> = HashSet::new();
    // Every reachable member answered and its manifest was fully applied.
    let mut all_done = true;
    let mut error = None;
    for m in f.others(&me) {
        if f.stop.is_cancelled() {
            return;
        }
        let Some((base, name)) = core.peer_base(&m) else { continue };
        any_online = true;
        let last = lock(&f.inner).applied.get(&m).copied();
        let res = fetch_manifest(core, base, &f.sid, last).await;
        {
            let mut i = lock(&f.inner);
            match &res {
                Err(e) if i.fetch_errors.get(&m) != Some(e) => {
                    log::warn!("sync {}: manifest from {name}: {e}", f.sid);
                    i.fetch_errors.insert(m.clone(), e.clone());
                }
                Ok(_) if i.fetch_errors.remove(&m).is_some() => log::info!("sync {}: manifest from {name}: ok again", f.sid),
                _ => {}
            }
        }
        match res {
            Ok(None) => reconciled = true,
            Ok(Some(man)) => {
                fetched = true;
                remote_paths.extend(man.entries.iter().filter(|e| !e.deleted).map(|e| e.path.clone()));
                let (got, complete, err) = apply_manifest(core, f, base, &name, man.entries).await;
                changed.extend(got);
                let mut i = lock(&f.inner);
                reconciled |= complete;
                all_done &= complete;
                if complete {
                    i.applied.insert(m.clone(), man.rev);
                } else {
                    i.applied.remove(&m);
                }
                if let Some(e) = err {
                    error = Some(e);
                }
            }
            // Logged above; a member that does not answer is retried next cycle.
            Err(_) => all_done = false,
        }
    }
    if f.stop.is_cancelled() {
        return;
    }

    // Adoption: what is left unversioned exists only here, so it is new.
    // Decided per file: a path no member has can be published as soon as a
    // manifest arrived, even if other files of that manifest failed (a file
    // still being written on the other side used to keep the whole folder
    // "not reconciled" forever, so these new files never left this PC).
    if reconciled || fetched {
        let mut i = lock(&f.inner);
        for e in i
            .entries
            .values_mut()
            .filter(|e| e.vv.is_empty() && !e.deleted && (reconciled || !remote_paths.contains(&e.path)))
        {
            bump(&mut e.vv, &me);
            e.by = me.clone();
            changed.push(e.clone());
        }
    }

    // 3) Commit and tell the others.
    if !changed.is_empty() {
        if let Err(e) = core.db.save_sync_entries(&f.sid, &changed) {
            log::error!("sync {}: db: {e}", f.sid);
        }
        let rev = {
            let mut i = lock(&f.inner);
            i.rev += 1;
            i.cache = None;
            i.recount();
            i.rev
        };
        notify_changed(core, f, rev);
        core.mark_dirty();
    }
    let state = if error.is_some() {
        "error"
    } else if any_online {
        "idle"
    } else {
        "waiting"
    };
    // All in sync: the trash (versions replaced or deleted by the others)
    // and the temp downloads are not needed any more. They used to pile up
    // for 30 days and take as much space as the folder itself.
    if state == "idle" && all_done {
        let meta = root.join(META_DIR);
        let _ = tokio::task::spawn_blocking(move || empty_meta(&meta)).await;
    }
    if f.set_status(state, error) || !changed.is_empty() {
        core.mark_dirty();
    }
}

/// Empties `.lfs-sync/cestino` and `.lfs-sync/tmp` (cheap when already empty).
fn empty_meta(meta: &Path) {
    for sub in [TRASH_DIR, TMP_DIR] {
        let dir = meta.join(sub);
        if dir.exists() {
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => log::info!("sync: emptied {}", dir.display()),
                Err(e) => log::warn!("sync: cannot empty {}: {e}", dir.display()),
            }
        }
    }
}

/// Stops a folder and drops its state (files stay on disk).
fn forget(core: &Arc<Core>, sid: &str) -> Option<Arc<Folder>> {
    let f = core.sync.remove(sid)?;
    f.stop.cancel();
    if let Err(e) = core.db.delete_sync_folder(sid) {
        log::error!("sync {sid}: db: {e}");
    }
    core.mark_dirty();
    Some(f)
}

// ================================================================ commands

/// Owner: turns an existing shared folder into a sync folder.
pub fn enable(core: &Arc<Core>, id: &str) -> Result<(), String> {
    let share = core.find_local(id).ok_or("Elemento non trovato")?;
    if share.item.kind != ItemKind::Dir {
        return Err("Si possono sincronizzare solo le cartelle".into());
    }
    if core.sync.contains(id) {
        return Ok(());
    }
    let row = SyncFolderRow {
        sid: id.into(),
        name: share.item.name.clone(),
        owner: core.node.id.clone(),
        root: share.path.clone(),
        members: Vec::new(),
    };
    core.db.save_sync_folder(&row)?;
    let f = Folder::new(row, Vec::new());
    core.sync.insert(f.clone());
    spawn_worker(core, f);
    let ev = core.push_event(
        "SYNC",
        &core.node.name.clone(),
        format!("ha attivato la sincronizzazione di \"{}\"", share.item.name),
        true,
    );
    core.local_changed(vec![ev]);
    Ok(())
}

/// Owner: shares a folder (if not shared yet) and enables sync on it.
pub async fn share_and_sync(core: &Arc<Core>, path: &str) -> Result<(), String> {
    let path = PathBuf::from(path.trim());
    if !path.is_dir() {
        return Err("Si possono sincronizzare solo le cartelle".into());
    }
    let (_, errors) = core.share_paths(vec![path.display().to_string()]).await;
    let id = core.find_local_by_path(&path).ok_or_else(|| errors.join("; "))?;
    enable(core, &id)
}

/// Subscriber: starts syncing a remote folder into a new local folder
/// created under `parent` (default: the downloads folder).
/// Subscribes to a remote sync folder. `existing = false`: the copy is
/// `dest`/name (default: the download folder), reused if a past sync left it
/// there. `existing = true`: `dest` is the copy itself. In both cases files
/// already on disk are merged (the most recent edit wins), not re-downloaded.
pub async fn join(core: &Arc<Core>, owner: &str, sid: &str, dest: Option<PathBuf>, existing: bool) -> Result<String, String> {
    if core.sync.contains(sid) {
        return Err("Questa cartella è già sincronizzata su questo PC".into());
    }
    let (base, owner_name) = core.peer_base(owner).ok_or("Il proprietario non è online")?;
    let item = core.peer_item(owner, sid).ok_or("La cartella non è più condivisa")?;
    if !item.sync {
        return Err("Questa cartella è condivisa senza sincronizzazione".into());
    }
    let (root, created) = if existing {
        let root = dest.ok_or("Scegli la cartella da sincronizzare")?;
        if !root.is_dir() {
            return Err(format!("Cartella non trovata: {}", root.display()));
        }
        (root, false)
    } else {
        let parent = dest.unwrap_or_else(|| core.download_dir());
        std::fs::create_dir_all(&parent).map_err(|e| format!("Impossibile creare {}: {e}", parent.display()))?;
        let name = util::sanitize_file_name(&item.name);
        let mut root = parent.join(&name);
        if root.exists() && !root.is_dir() {
            root = util::unique_path(&parent, &name);
        }
        let created = !root.exists();
        std::fs::create_dir_all(&root).map_err(|e| format!("Impossibile creare {}: {e}", root.display()))?;
        (root, created)
    };
    let undo = |root: &Path| {
        if created {
            let _ = std::fs::remove_dir(root);
        }
    };
    if let Some(other) = core.sync.all().into_iter().find(|o| {
        let r = o.root();
        root.starts_with(&r) || r.starts_with(&root)
    }) {
        undo(&root);
        return Err(format!("La cartella si sovrappone a \"{}\", già sincronizzata su questo PC", other.name()));
    }
    if let Err(e) = post(core, base, sid, "join", 0).await {
        undo(&root);
        return Err(format!("{owner_name} non ha accettato la richiesta: {e}"));
    }
    core.sync.set_snapshot(&core.db, sid, owner, false);
    let mut members = item.members.clone();
    if !members.contains(&core.node.id) {
        members.push(core.node.id.clone());
    }
    let row = SyncFolderRow {
        sid: sid.into(),
        name: item.name.clone(),
        owner: owner.into(),
        root: root.clone(),
        members,
    };
    core.db.save_sync_folder(&row)?;
    let f = Folder::new(row, Vec::new());
    core.sync.insert(f.clone());
    spawn_worker(core, f);
    let ev = core.push_event(
        "SYNC",
        &core.node.name.clone(),
        format!("sincronizza \"{}\" di {owner_name}", item.name),
        true,
    );
    core.broadcast(vec![ev]);
    core.mark_dirty();
    Ok(root.display().to_string())
}

/// Stops syncing. Owner: the folder stays shared without sync and the
/// subscribers stop too. Subscriber: leaves. Files always stay on disk.
pub async fn stop(core: &Arc<Core>, sid: &str) -> Result<(), String> {
    let f = forget(core, sid).ok_or("Cartella non sincronizzata")?;
    let name = f.name();
    if f.owner == core.node.id {
        let ev = core.push_event(
            "SYNC",
            &core.node.name.clone(),
            format!("ha disattivato la sincronizzazione di \"{name}\""),
            true,
        );
        core.local_changed(vec![ev]);
    } else {
        if let Some((base, _)) = core.peer_base(&f.owner) {
            let _ = post(core, base, sid, "leave", 0).await;
        }
        let ev = core.push_event(
            "SYNC",
            &core.node.name.clone(),
            format!("non sincronizza più \"{name}\""),
            true,
        );
        core.broadcast(vec![ev]);
    }
    Ok(())
}

/// Owner removed shares from the index: their sync stops as well.
pub fn on_shares_removed(core: &Arc<Core>, ids: &[String]) {
    for id in ids {
        forget(core, id);
    }
}

/// Owner renamed the shared folder on disk.
pub fn on_share_renamed(core: &Arc<Core>, sid: &str, root: &Path, name: &str) {
    if let Some(f) = core.sync.get(sid) {
        {
            let mut i = lock(&f.inner);
            i.root = root.to_path_buf();
            i.name = name.to_string();
        }
        let _ = core.db.save_sync_folder(&f.row());
    }
}

// ============================================================ HTTP handlers

/// Owner side of `join` / `leave`. Returns the HTTP status.
pub fn on_membership(core: &Arc<Core>, sid: &str, msg: SyncMsg, join: bool) -> u16 {
    let Some(f) = core.sync.get(sid) else { return 404 };
    if f.owner != core.node.id || msg.node.id == core.node.id || msg.node.id.is_empty() {
        return 404;
    }
    let changed = {
        let mut i = lock(&f.inner);
        let had = i.members.contains(&msg.node.id);
        if join && !had {
            i.members.push(msg.node.id.clone());
        } else if !join && had {
            i.members.retain(|m| m != &msg.node.id);
            i.applied.remove(&msg.node.id);
        }
        had != join
    };
    if changed {
        let _ = core.db.save_sync_folder(&f.row());
        let name = f.name();
        let text = if join {
            format!("ha iniziato a sincronizzare \"{name}\"")
        } else {
            format!("ha smesso di sincronizzare \"{name}\"")
        };
        let ev = core.push_event("SYNC", &msg.node.name, text, true);
        // New member list goes out with the index.
        core.local_changed(vec![ev]);
        f.wake.notify_one();
    }
    204
}

// ===================================================================== UI

pub fn ui(core: &Core) -> Vec<UiSync> {
    let me = &core.node.id;
    let mut out: Vec<UiSync> = core
        .sync
        .all()
        .into_iter()
        .map(|f| {
            let i = lock(&f.inner);
            let name_of = |id: &str| -> (String, bool) {
                if id == me {
                    (core.node.name.clone(), true)
                } else {
                    core.peer_info(id).unwrap_or_else(|| (format!("PC {}", &id[..id.len().min(6)]), false))
                }
            };
            let mut ids = vec![f.owner.clone()];
            ids.extend(i.members.iter().cloned());
            ids.dedup();
            let members = ids
                .iter()
                .filter(|id| *id != me)
                .map(|id| {
                    let (name, online) = name_of(id);
                    UiSyncMember { id: id.clone(), name, online }
                })
                .collect();
            UiSync {
                sid: f.sid.clone(),
                name: i.name.clone(),
                owner_id: f.owner.clone(),
                owner_name: name_of(&f.owner).0,
                is_owner: &f.owner == me,
                root: i.root.display().to_string(),
                members,
                state: i.state.clone(),
                error: i.error.clone(),
                files: i.files,
                size: i.size,
                last_sync: i.last_sync,
                conflicts: i.conflicts,
            }
        })
        .collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

// =================================================================== tests

#[cfg(test)]
mod tests {
    use super::*;

    fn vv(pairs: &[(&str, u64)]) -> BTreeMap<String, u64> {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    fn entry(path: &str, v: &[(&str, u64)], mtime: i64, by: &str) -> SyncEntry {
        SyncEntry { path: path.into(), dir: false, size: 3, mtime, deleted: false, vv: vv(v), by: by.into() }
    }

    #[test]
    fn version_vectors() {
        assert_eq!(compare(&vv(&[("a", 1)]), &vv(&[("a", 1)])), Cmp::Equal);
        assert_eq!(compare(&vv(&[("a", 2)]), &vv(&[("a", 1)])), Cmp::LocalNewer);
        assert_eq!(compare(&vv(&[("a", 1)]), &vv(&[("a", 1), ("b", 1)])), Cmp::RemoteNewer);
        assert_eq!(compare(&vv(&[("a", 2)]), &vv(&[("a", 1), ("b", 1)])), Cmp::Concurrent);
        assert_eq!(merge(&vv(&[("a", 2)]), &vv(&[("a", 1), ("b", 1)])), vv(&[("a", 2), ("b", 1)]));
    }

    #[test]
    fn plan_takes_newer_and_resolves_conflicts() {
        let mut local = HashMap::new();
        local.insert("same.txt".to_string(), entry("same.txt", &[("a", 1)], 10, "a"));
        local.insert("old.txt".to_string(), entry("old.txt", &[("a", 1)], 10, "a"));
        local.insert("mine.txt".to_string(), entry("mine.txt", &[("a", 2)], 50, "a"));
        local.insert("theirs.txt".to_string(), entry("theirs.txt", &[("a", 2)], 10, "a"));
        let remote = vec![
            entry("same.txt", &[("a", 1)], 10, "a"),
            entry("old.txt", &[("a", 1), ("b", 1)], 20, "b"),
            entry("mine.txt", &[("a", 1), ("b", 1)], 40, "b"),
            entry("theirs.txt", &[("a", 1), ("b", 1)], 40, "b"),
            entry("new.txt", &[("b", 1)], 40, "b"),
        ];
        let actions = plan(&local, remote, "a");
        let find = |p: &str| actions.iter().find(|a| match a {
            Action::Record(e) => e.path == p,
            Action::Take { remote, .. } => remote.path == p,
        });
        assert!(find("same.txt").is_none());
        assert!(matches!(find("old.txt"), Some(Action::Take { conflict: false, .. })));
        assert!(matches!(find("new.txt"), Some(Action::Take { local: None, .. })));
        // Concurrent, local newer by mtime: nothing to do, the other side
        // must still see the conflict.
        assert!(find("mine.txt").is_none());
        // Concurrent, remote newer: take theirs, keep ours as conflict copy.
        match find("theirs.txt") {
            Some(Action::Take { remote, conflict: true, .. }) => assert_eq!(remote.vv, vv(&[("a", 2), ("b", 1)])),
            other => panic!("{other:?}"),
        }
    }

    /// Regression: both sides of a concurrent edit, applied in either order,
    /// must end with the same content and the loser's version kept as a copy.
    #[test]
    fn concurrent_edit_converges_with_conflict_copy() {
        let mut on_a = HashMap::new();
        on_a.insert("f.txt".to_string(), entry("f.txt", &[("a", 2), ("b", 1)], 50, "a"));
        let mut on_b = HashMap::new();
        on_b.insert("f.txt".to_string(), entry("f.txt", &[("a", 1), ("b", 2)], 50, "b"));
        // Same mtime: "b" > "a", so B's edit wins. A takes it with a copy...
        let a_acts = plan(&on_a, vec![on_b["f.txt"].clone()], "a");
        let merged = match &a_acts[..] {
            [Action::Take { remote, conflict: true, .. }] => remote.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(merged.vv, vv(&[("a", 2), ("b", 2)]));
        // ...and B, the winner, does nothing with A's version.
        assert!(plan(&on_b, vec![on_a["f.txt"].clone()], "b").is_empty());
        // Then B gets the merged vector of its own content: just record it.
        match &plan(&on_b, vec![merged], "b")[..] {
            [Action::Record(e)] => assert_eq!(e.vv, vv(&[("a", 2), ("b", 2)])),
            other => panic!("{other:?}"),
        }
    }

    /// Joining with a folder that already has files: newest edit wins,
    /// identical files are not downloaded, local-only files become new.
    #[test]
    fn adopt_existing_folder() {
        let mut entries = HashMap::new();
        let mut stats = HashMap::new();
        stats.insert("same.txt".to_string(), Stat { dir: false, size: 3, mtime: 1_000_500 });
        stats.insert("mine.txt".to_string(), Stat { dir: false, size: 3, mtime: 9_000_000 });
        stats.insert("old.txt".to_string(), Stat { dir: false, size: 3, mtime: 1_000 });
        stats.insert("only-here.txt".to_string(), Stat { dir: false, size: 3, mtime: 1_000 });
        diff_local(&mut entries, &stats, true, "me", true);
        assert!(entries.values().all(|e| e.vv.is_empty()), "unversioned while adopting");
        let remote = vec![
            entry("same.txt", &[("o", 2)], 1_000_000, "o"),
            entry("mine.txt", &[("o", 2)], 5_000_000, "o"),
            entry("old.txt", &[("o", 2)], 5_000_000, "o"),
            entry("new.txt", &[("o", 1)], 5_000_000, "o"),
        ];
        let actions = plan(&entries, remote, "me");
        let find = |p: &str| actions.iter().find(|a| match a {
            Action::Record(e) => e.path == p,
            Action::Take { remote, .. } => remote.path == p,
        }).cloned();
        assert!(matches!(find("same.txt"), Some(Action::Record(e)) if e.vv == vv(&[("o", 2)])));
        assert!(matches!(find("mine.txt"), Some(Action::Record(e)) if e.vv == vv(&[("me", 1), ("o", 2)]) && e.mtime == 9_000_000));
        assert!(matches!(find("old.txt"), Some(Action::Take { conflict: false, .. })));
        assert!(matches!(find("new.txt"), Some(Action::Take { local: None, .. })));
        assert!(find("only-here.txt").is_none());
    }

    #[test]
    fn dev_folders_are_ignored() {
        for p in ["node_modules/a/index.js", ".git/HEAD", "src/.git/config", "x/__pycache__/m.pyc", "Node_Modules"] {
            assert!(ignored_rel(p), "{p}");
        }
        // Our own database and log, wherever the portable app sits.
        for p in ["dist/LanFileShare/lan-file-share.log", "lan-file-share.old.log", "x/lan_share.db", "x/lan_share.db-wal", "x/LAN_SHARE.DB-SHM"] {
            assert!(ignored_rel(p), "{p}");
        }
        for p in ["src/main.js", "dist/app.js", "git/notes.txt", "my_node_modules.txt", "lan-file-share.md", "logs/lan-file-share-2.log"] {
            assert!(!ignored_rel(p), "{p}");
        }
        let root = std::env::temp_dir().join(format!("lfs-ign-{}", util::now_ms()));
        std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join("node_modules/pkg/i.js"), "x").unwrap();
        std::fs::write(root.join(".git/HEAD"), "x").unwrap();
        std::fs::write(root.join("a.txt"), "x").unwrap();
        let (stats, complete) = local_stats(&root);
        assert!(complete);
        assert_eq!(stats.keys().cloned().collect::<Vec<_>>(), ["a.txt"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn same_content_compares_bytes() {
        let root = std::env::temp_dir().join(format!("lfs-same-{}", util::now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let mut other = big.clone();
        other[150_000] ^= 1;
        std::fs::write(root.join("a"), &big).unwrap();
        std::fs::write(root.join("b"), &big).unwrap();
        std::fs::write(root.join("c"), &other).unwrap();
        std::fs::write(root.join("d"), &big[..1000]).unwrap();
        assert!(same_content(&root.join("a"), &root.join("b")));
        assert!(!same_content(&root.join("a"), &root.join("c")));
        assert!(!same_content(&root.join("a"), &root.join("d")));
        assert!(!same_content(&root.join("d"), &root.join("a")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn edit_beats_concurrent_delete() {
        let mut local = HashMap::new();
        let mut del = entry("x.txt", &[("a", 2)], 10, "a");
        del.deleted = true;
        local.insert("x.txt".to_string(), del);
        let actions = plan(&local, vec![entry("x.txt", &[("a", 1), ("b", 1)], 5, "b")], "a");
        assert!(matches!(&actions[0], Action::Take { conflict: false, .. }));
    }

    #[test]
    fn scan_diff_bumps_and_tombstones() {
        let mut entries = HashMap::new();
        let mut stats = HashMap::new();
        stats.insert("a.txt".to_string(), Stat { dir: false, size: 3, mtime: 100 });
        stats.insert("d".to_string(), Stat { dir: true, size: 0, mtime: 0 });
        let ch = diff_local(&mut entries, &stats, true, "me", false);
        assert_eq!(ch.len(), 2);
        assert!(diff_local(&mut entries, &stats, true, "me", false).is_empty(), "stable when nothing changes");
        stats.get_mut("a.txt").unwrap().mtime = 200;
        let ch = diff_local(&mut entries, &stats, true, "me", false);
        assert_eq!(ch[0].vv, vv(&[("me", 2)]));
        stats.remove("a.txt");
        // Incomplete scan: no deletions.
        assert!(diff_local(&mut entries, &stats, false, "me", false).is_empty());
        let ch = diff_local(&mut entries, &stats, true, "me", false);
        assert!(ch[0].deleted && ch[0].vv == vv(&[("me", 3)]));
    }

    #[test]
    fn untrusted_paths() {
        let root = std::env::temp_dir();
        assert!(local_path(&root, "a/b.txt").is_some());
        assert!(local_path(&root, "../x").is_none());
        assert!(local_path(&root, "a/../../x").is_none());
        assert!(local_path(&root, "C:/Windows/x").is_none());
        assert!(local_path(&root, ".lfs-sync/cestino/x").is_none());
        assert!(local_path(&root, "a/~$doc.docx").is_none());
        assert!(local_path(&root, "a/CON").is_none());
        assert!(local_path(&root, "").is_none());
    }

    #[test]
    fn conflict_names() {
        let dir = std::env::temp_dir();
        let p = conflict_path(&dir.join("Relazione.docx"), "PC-A");
        assert!(p.file_name().unwrap().to_string_lossy().starts_with("Relazione (conflitto PC-A)"));
        assert!(p.to_string_lossy().ends_with(".docx"));
    }
}
