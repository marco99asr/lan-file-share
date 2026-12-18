//! SQLite persistence: node identity, local share references (zero-copy:
//! only absolute paths are stored), activity log and manual peers.
//!
//! A single connection guarded by a mutex: all queries are tiny and the hot
//! paths (snapshot, index, downloads) are served from memory.

use crate::model::{ActivityEvent, ItemKind, LocalShare, ShareItem, SyncEntry};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct Db {
    conn: Mutex<Connection>,
}

type R<T> = Result<T, String>;

fn e(err: rusqlite::Error) -> String {
    err.to_string()
}

impl Db {
    pub fn open(dir: &Path) -> R<Self> {
        let path = dir.join("lan_share.db");
        let conn = Connection::open(&path)
            .map_err(|err| format!("Impossibile aprire il database {}: {err}", path.display()))?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 3000;
            CREATE TABLE IF NOT EXISTS meta (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS shares (
                id        TEXT PRIMARY KEY,
                path      TEXT NOT NULL UNIQUE,
                name      TEXT NOT NULL,
                kind      TEXT NOT NULL,
                size      INTEGER NOT NULL,
                mtime     INTEGER NOT NULL,
                shared_at INTEGER NOT NULL,
                files     INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS activity (
                id      TEXT PRIMARY KEY,
                ts      INTEGER NOT NULL,
                kind    TEXT NOT NULL,
                host    TEXT NOT NULL,
                message TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS activity_ts ON activity(ts);
            CREATE TABLE IF NOT EXISTS manual_peers (
                addr TEXT PRIMARY KEY
            );
            CREATE TABLE IF NOT EXISTS sync_folders (
                sid     TEXT PRIMARY KEY,
                name    TEXT NOT NULL,
                owner   TEXT NOT NULL,
                root    TEXT NOT NULL,
                members TEXT NOT NULL DEFAULT '[]'
            );
            CREATE TABLE IF NOT EXISTS sync_entries (
                sid     TEXT NOT NULL,
                path    TEXT NOT NULL,
                dir     INTEGER NOT NULL,
                size    INTEGER NOT NULL,
                mtime   INTEGER NOT NULL,
                deleted INTEGER NOT NULL,
                vv      TEXT NOT NULL,
                by      TEXT NOT NULL,
                PRIMARY KEY (sid, path)
            );
            CREATE TABLE IF NOT EXISTS sync_snapshots (
                sid   TEXT PRIMARY KEY,
                owner TEXT NOT NULL
            );
            "#,
        )
        .map_err(e)?;
        migrate_v1(&conn)?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn meta_get(&self, key: &str) -> Option<String> {
        self.lock()
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn meta_set(&self, key: &str, value: &str) -> R<()> {
        self.lock()
            .execute(
                "INSERT INTO meta(key, value) VALUES(?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map(|_| ())
            .map_err(e)
    }

    pub fn load_shares(&self) -> R<Vec<LocalShare>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT id, path, name, kind, size, mtime, shared_at, files
                 FROM shares ORDER BY shared_at DESC",
            )
            .map_err(e)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(LocalShare {
                    item: ShareItem {
                        id: r.get(0)?,
                        name: r.get(2)?,
                        kind: ItemKind::parse(&r.get::<_, String>(3)?),
                        size: r.get::<_, i64>(4)?.max(0) as u64,
                        mtime: r.get(5)?,
                        shared_at: r.get(6)?,
                        files: r.get::<_, i64>(7)?.max(0) as u64,
                        missing: false,
                        sync: false,
                        members: Vec::new(),
                    },
                    path: PathBuf::from(r.get::<_, String>(1)?),
                })
            })
            .map_err(e)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(e)
    }

    pub fn upsert_share(&self, s: &LocalShare) -> R<()> {
        self.lock()
            .execute(
                "INSERT INTO shares (id, path, name, kind, size, mtime, shared_at, files)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET
                    path = excluded.path, name = excluded.name, kind = excluded.kind,
                    size = excluded.size, mtime = excluded.mtime,
                    shared_at = excluded.shared_at, files = excluded.files",
                params![
                    s.item.id,
                    s.path.to_string_lossy(),
                    s.item.name,
                    s.item.kind.as_str(),
                    s.item.size as i64,
                    s.item.mtime,
                    s.item.shared_at,
                    s.item.files as i64
                ],
            )
            .map(|_| ())
            .map_err(e)
    }

    pub fn delete_share(&self, id: &str) -> R<()> {
        self.lock()
            .execute("DELETE FROM shares WHERE id = ?1", params![id])
            .map(|_| ())
            .map_err(e)
    }

    // ------------------------------------------------------------ sync

    pub fn load_sync_folders(&self) -> Vec<SyncFolderRow> {
        let conn = self.lock();
        let Ok(mut stmt) = conn.prepare("SELECT sid, name, owner, root, members FROM sync_folders") else {
            return Vec::new();
        };
        stmt.query_map([], |r| {
            Ok(SyncFolderRow {
                sid: r.get(0)?,
                name: r.get(1)?,
                owner: r.get(2)?,
                root: PathBuf::from(r.get::<_, String>(3)?),
                members: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn save_sync_folder(&self, f: &SyncFolderRow) -> R<()> {
        self.lock()
            .execute(
                "INSERT INTO sync_folders (sid, name, owner, root, members) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(sid) DO UPDATE SET name = excluded.name, owner = excluded.owner,
                    root = excluded.root, members = excluded.members",
                params![
                    f.sid,
                    f.name,
                    f.owner,
                    f.root.to_string_lossy(),
                    serde_json::to_string(&f.members).unwrap_or_else(|_| "[]".into())
                ],
            )
            .map(|_| ())
            .map_err(e)
    }

    /// Sync folders downloaded once without subscribing ("scarica soltanto").
    pub fn load_sync_snapshots(&self) -> Vec<String> {
        let conn = self.lock();
        let Ok(mut stmt) = conn.prepare("SELECT sid FROM sync_snapshots") else {
            return Vec::new();
        };
        stmt.query_map([], |r| r.get::<_, String>(0))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn set_sync_snapshot(&self, sid: &str, owner: &str, on: bool) -> R<()> {
        let conn = self.lock();
        if on {
            conn.execute(
                "INSERT INTO sync_snapshots (sid, owner) VALUES (?1, ?2) ON CONFLICT(sid) DO NOTHING",
                params![sid, owner],
            )
        } else {
            conn.execute("DELETE FROM sync_snapshots WHERE sid = ?1", params![sid])
        }
        .map(|_| ())
        .map_err(e)
    }

    pub fn delete_sync_folder(&self, sid: &str) -> R<()> {
        let conn = self.lock();
        conn.execute("DELETE FROM sync_entries WHERE sid = ?1", params![sid]).map_err(e)?;
        conn.execute("DELETE FROM sync_folders WHERE sid = ?1", params![sid]).map_err(e)?;
        Ok(())
    }

    pub fn load_sync_entries(&self, sid: &str) -> Vec<SyncEntry> {
        let conn = self.lock();
        let Ok(mut stmt) = conn.prepare(
            "SELECT path, dir, size, mtime, deleted, vv, by FROM sync_entries WHERE sid = ?1",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![sid], |r| {
            Ok(SyncEntry {
                path: r.get(0)?,
                dir: r.get::<_, i64>(1)? != 0,
                size: r.get::<_, i64>(2)?.max(0) as u64,
                mtime: r.get(3)?,
                deleted: r.get::<_, i64>(4)? != 0,
                vv: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
                by: r.get(6)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    /// Upserts changed entries in one transaction (scans may touch thousands).
    pub fn save_sync_entries(&self, sid: &str, entries: &[SyncEntry]) -> R<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(e)?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO sync_entries (sid, path, dir, size, mtime, deleted, vv, by)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT(sid, path) DO UPDATE SET dir = excluded.dir, size = excluded.size,
                        mtime = excluded.mtime, deleted = excluded.deleted, vv = excluded.vv, by = excluded.by",
                )
                .map_err(e)?;
            for en in entries {
                stmt.execute(params![
                    sid,
                    en.path,
                    en.dir as i64,
                    en.size as i64,
                    en.mtime,
                    en.deleted as i64,
                    serde_json::to_string(&en.vv).unwrap_or_else(|_| "{}".into()),
                    en.by
                ])
                .map_err(e)?;
            }
        }
        tx.commit().map_err(e)
    }

    pub fn add_event(&self, ev: &ActivityEvent) {
        let conn = self.lock();
        let inserted = conn
            .execute(
                "INSERT OR IGNORE INTO activity (id, ts, kind, host, message)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![ev.id, ev.ts, ev.kind, ev.host, ev.message],
            )
            .unwrap_or(0);
        if inserted > 0 {
            // Keep the log bounded.
            let _ = conn.execute(
                "DELETE FROM activity WHERE ts < (
                    SELECT ts FROM activity ORDER BY ts DESC LIMIT 1 OFFSET 999)",
                [],
            );
        }
    }

    pub fn recent_events(&self, limit: usize) -> Vec<ActivityEvent> {
        let conn = self.lock();
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, ts, kind, host, message FROM activity ORDER BY ts DESC LIMIT ?1",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![limit as i64], |r| {
            Ok(ActivityEvent {
                id: r.get(0)?,
                ts: r.get(1)?,
                kind: r.get(2)?,
                host: r.get(3)?,
                message: r.get(4)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn manual_peers(&self) -> Vec<String> {
        let conn = self.lock();
        let Ok(mut stmt) = conn.prepare("SELECT addr FROM manual_peers ORDER BY addr") else {
            return Vec::new();
        };
        stmt.query_map([], |r| r.get(0))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn add_manual_peer(&self, addr: &str) -> R<()> {
        self.lock()
            .execute("INSERT OR IGNORE INTO manual_peers(addr) VALUES (?1)", params![addr])
            .map(|_| ())
            .map_err(e)
    }

    pub fn remove_manual_peer(&self, addr: &str) -> R<()> {
        self.lock()
            .execute("DELETE FROM manual_peers WHERE addr = ?1", params![addr])
            .map(|_| ())
            .map_err(e)
    }
}

/// Persisted sync folder (owned or subscribed).
#[derive(Clone, Debug)]
pub struct SyncFolderRow {
    pub sid: String,
    pub name: String,
    /// Owner node id (equals the local node id for owned folders).
    pub owner: String,
    pub root: PathBuf,
    /// Subscribed node ids (owner excluded).
    pub members: Vec<String>,
}

/// Imports local shares from the 1.0 schema (`files` table) and drops the
/// obsolete tables.
fn migrate_v1(conn: &Connection) -> R<()> {
    let has_old: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'files'",
            [],
            |r| r.get(0),
        )
        .map_err(e)?;
    if has_old == 0 {
        return Ok(());
    }
    conn.execute_batch(
        r#"
        INSERT OR IGNORE INTO shares (id, path, name, kind, size, mtime, shared_at, files)
            SELECT substr(id, 1, 32), path, name, 'file', size, mtime, shared_at * 1000, 0
            FROM files WHERE is_local = 1;
        DROP TABLE IF EXISTS files;
        DROP TABLE IF EXISTS events;
        DROP TABLE IF EXISTS peers;
        "#,
    )
    .map_err(e)
}
