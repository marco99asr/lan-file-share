//! LAN File Share — portable P2P file sharing for Windows LANs.
//!
//! Module map:
//! * `core`      shared state, peer sync, change propagation
//! * `discovery` UDP beacons (broadcast per interface + multicast + unicast)
//! * `server`    HTTP API on TCP 48910 (index, notify, tree, file streaming)
//! * `sync`      "share and sync" folders (version vectors, pull-based)
//! * `transfer`  download engine (resume, gzip, parallel folder downloads)
//! * `firewall`  Windows Firewall diagnostics and elevated configuration
//! * `db`        SQLite persistence (zero-copy path references)

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod core;
mod db;
mod discovery;
mod firewall;
mod http;
mod model;
mod net;
mod server;
mod sync;
mod transfer;
mod tunnel;
mod util;

#[cfg(test)]
mod e2e;

use crate::core::Core;
use model::{Diagnostics, ItemKind, Snapshot, TreeEntry};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tauri::{Manager, RunEvent, State};

type Cmd<T> = Result<T, String>;
type CoreState<'a> = State<'a, Arc<Core>>;

// ------------------------------------------------------------------ commands

#[tauri::command]
fn get_snapshot(core: CoreState<'_>) -> Snapshot {
    core.snapshot()
}

#[derive(serde::Serialize)]
struct ShareResult {
    added: usize,
    errors: Vec<String>,
}

#[tauri::command]
async fn share_paths(core: CoreState<'_>, paths: Vec<String>) -> Cmd<ShareResult> {
    let (added, errors) = core.share_paths(paths).await;
    Ok(ShareResult { added, errors })
}

#[tauri::command]
async fn remove_shares(core: CoreState<'_>, ids: Vec<String>) -> Cmd<()> {
    core.remove_shares(&ids)
}

#[tauri::command]
async fn rename_share(core: CoreState<'_>, id: String, new_name: String) -> Cmd<()> {
    core.rename_share(&id, &new_name)
}

/// Recursive listing of a shared folder (local or remote).
#[tauri::command]
async fn browse(core: CoreState<'_>, owner: String, id: String) -> Cmd<Vec<TreeEntry>> {
    if owner == core.node.id {
        let share = core.find_local(&id).ok_or("Elemento non trovato")?;
        if share.item.kind != ItemKind::Dir {
            return Err("Non è una cartella".into());
        }
        return tokio::task::spawn_blocking(move || util::walk_tree(&share.path).0)
            .await
            .map_err(|e| e.to_string());
    }
    let (base, _) = core.peer_base(&owner).ok_or("Il peer non è online")?;
    net::get_json(&core.http, base, &format!("/api/v1/tree/{id}"), Duration::from_secs(120)).await
}

#[tauri::command]
async fn download(
    core: CoreState<'_>,
    owner: String,
    id: String,
    rel: Option<String>,
    rel_is_dir: Option<bool>,
    dest_dir: Option<String>,
    open: Option<bool>,
) -> Cmd<String> {
    transfer::start(
        &core,
        transfer::Request_ {
            owner,
            item: id,
            rel,
            rel_is_dir: rel_is_dir.unwrap_or(false),
            dest_dir: dest_dir.map(PathBuf::from),
            open_when_done: open.unwrap_or(false),
        },
    )
}

#[tauri::command]
async fn share_and_sync(core: CoreState<'_>, path: String) -> Cmd<()> {
    sync::share_and_sync(&core, &path).await
}

#[tauri::command]
async fn sync_enable(core: CoreState<'_>, id: String) -> Cmd<()> {
    sync::enable(&core, &id)
}

/// Subscribes to a remote sync folder; returns the local folder path.
/// `existing`: `dest` is the local copy itself (adopted and merged), not
/// the folder where a new copy is created.
#[tauri::command]
async fn sync_join(core: CoreState<'_>, owner: String, id: String, dest: Option<String>, existing: Option<bool>) -> Cmd<String> {
    sync::join(&core, &owner, &id, dest.map(PathBuf::from), existing.unwrap_or(false)).await
}

/// Downloads the current state of a sync folder without subscribing.
#[tauri::command]
async fn sync_download(core: CoreState<'_>, owner: String, id: String, dest_dir: Option<String>) -> Cmd<String> {
    let tid = transfer::start(
        &core,
        transfer::Request_ {
            owner: owner.clone(),
            item: id.clone(),
            rel: None,
            rel_is_dir: false,
            dest_dir: dest_dir.map(PathBuf::from),
            open_when_done: false,
        },
    )?;
    core.sync.set_snapshot(&core.db, &id, &owner, true);
    core.mark_dirty();
    Ok(tid)
}

#[tauri::command]
async fn sync_stop(core: CoreState<'_>, id: String) -> Cmd<()> {
    sync::stop(&core, &id).await
}

#[tauri::command]
fn sync_open(core: CoreState<'_>, id: String) -> Cmd<()> {
    let f = core.sync.get(&id).ok_or("Cartella non sincronizzata")?;
    open_path_impl(&f.root())
}

#[tauri::command]
fn list_transfers(core: CoreState<'_>) -> Vec<transfer::TransferInfo> {
    core.transfers.list()
}

#[tauri::command]
fn cancel_transfer(core: CoreState<'_>, id: String) {
    core.transfers.cancel(&id);
}

#[tauri::command]
fn clear_transfers(core: CoreState<'_>) {
    core.transfers.clear_finished();
}

/// Opens a local shared item (or a file inside a shared folder).
#[tauri::command]
fn open_local(core: CoreState<'_>, id: String, rel: Option<String>, reveal: Option<bool>) -> Cmd<()> {
    let path = core
        .resolve_local(&id, rel.as_deref())
        .ok_or("Percorso non trovato")?;
    if reveal.unwrap_or(false) {
        reveal_path_impl(&path)
    } else {
        open_path_impl(&path)
    }
}

#[tauri::command]
fn open_path(path: String, reveal: Option<bool>) -> Cmd<()> {
    let p = PathBuf::from(path);
    if reveal.unwrap_or(false) {
        reveal_path_impl(&p)
    } else {
        open_path_impl(&p)
    }
}

#[tauri::command]
fn open_downloads(core: CoreState<'_>) -> Cmd<()> {
    let dir = core.download_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    open_path_impl(&dir)
}

#[tauri::command]
async fn add_peer(core: CoreState<'_>, addr: String) -> Cmd<()> {
    core.add_manual_peer(&addr).await
}

#[tauri::command]
fn remove_peer(core: CoreState<'_>, addr: String) -> Cmd<()> {
    core.remove_manual_peer(&addr)
}

#[tauri::command]
fn rediscover(core: CoreState<'_>) {
    core.beacon_kick.notify_one();
}

#[tauri::command]
fn get_diagnostics(core: CoreState<'_>) -> Diagnostics {
    let mut d = core.diag.lock().unwrap_or_else(|p| p.into_inner()).clone();
    d.download_dir = core.download_dir().display().to_string();
    d
}

#[derive(serde::Serialize)]
struct LogTail {
    path: String,
    text: String,
    /// Older lines were cut (only the last `LOG_TAIL` bytes are returned).
    truncated: bool,
}

const LOG_TAIL: u64 = 1024 * 1024;

/// Last part of `lan-file-share.log` for the "Info > Log" window.
#[tauri::command]
async fn read_log() -> Cmd<LogTail> {
    tokio::task::spawn_blocking(|| {
        use std::io::{Read, Seek, SeekFrom};
        let path = util::data_dir().join("lan-file-share.log");
        let shown = path.display().to_string();
        let mut f = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(LogTail { path: shown, text: String::new(), truncated: false });
            }
            Err(e) => return Err(format!("impossibile leggere il log: {e}")),
        };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let start = len.saturating_sub(LOG_TAIL);
        f.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        let mut text = String::from_utf8_lossy(&buf).into_owned();
        if start > 0 {
            // Drop the partial first line.
            if let Some(i) = text.find('\n') {
                text.drain(..=i);
            }
        }
        Ok(LogTail { path: shown, text, truncated: start > 0 })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// File > Esci (the exit event still sends the "bye" beacon).
#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    app.exit(0);
}

#[tauri::command]
async fn firewall_status() -> Cmd<firewall::FirewallStatus> {
    tokio::task::spawn_blocking(firewall::status)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn firewall_configure() -> Cmd<firewall::FirewallStatus> {
    tokio::task::spawn_blocking(|| firewall::configure().map(|_| firewall::status()))
        .await
        .map_err(|e| e.to_string())?
}

// ------------------------------------------------------------------ helpers

pub(crate) fn open_path_impl(path: &Path) -> Cmd<()> {
    if !path.exists() {
        return Err(format!("Non trovato: {}", path.display()));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer.exe")
            .raw_arg(format!("\"{}\"", path.display()))
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

fn reveal_path_impl(path: &Path) -> Cmd<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        open_path_impl(path.parent().unwrap_or(path))
    }
}

// --------------------------------------------------------------------- main

/// Logs to `<data dir>/lan-file-share.log` (a GUI exe has no console) and
/// records panics with location + backtrace in `crash.log`.
fn init_logging() {
    let dir = util::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let mut b = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if !cfg!(debug_assertions) {
        let path = dir.join("lan-file-share.log");
        if std::fs::metadata(&path).map(|m| m.len() > 2 * 1024 * 1024).unwrap_or(false) {
            let _ = std::fs::rename(&path, dir.join("lan-file-share.old.log"));
        }
        if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            b.target(env_logger::Target::Pipe(Box::new(f)));
        }
    }
    b.init();
    let crash = dir.join("crash.log");
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("?").to_string();
        let msg = format!(
            "[{}] v{} PANIC in thread '{thread}': {info}
{}
",
            util::now_ms(),
            model::APP_VERSION,
            std::backtrace::Backtrace::force_capture()
        );
        log::error!("{msg}");
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&crash) {
            let _ = f.write_all(msg.as_bytes());
        }
    }));
}

fn main() {
    init_logging();

    let core = match Core::new() {
        Ok(c) => c,
        Err(e) => {
            log::error!("Startup failed: {e}");
            std::process::exit(1);
        }
    };
    log::info!("LAN File Share {} — node {} ({})", model::APP_VERSION, core.node.name, core.node.id);

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(core.clone())
        .setup(|app| {
            let core = app.state::<Arc<Core>>().inner().clone();
            core.attach_app(app.handle().clone());
            tauri::async_runtime::spawn(async move {
                tokio::spawn(server::run(core.clone()));
                discovery::spawn(core.clone());
                tokio::spawn(core.clone().run_ui_loop());
                tokio::spawn(core.clone().run_sync_loop());
                tokio::spawn(tunnel::run(core.clone()));
                tokio::spawn(core.clone().run_rescan_loop());
                sync::start_all(&core);
                // Initial full rescan (sizes of shared folders may have changed).
                core.rescan(true).await;
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_snapshot,
            share_paths,
            remove_shares,
            rename_share,
            browse,
            download,
            share_and_sync,
            sync_enable,
            sync_join,
            sync_download,
            sync_stop,
            sync_open,
            list_transfers,
            cancel_transfer,
            clear_transfers,
            open_local,
            open_path,
            open_downloads,
            add_peer,
            remove_peer,
            rediscover,
            get_diagnostics,
            firewall_status,
            firewall_configure,
            read_log,
            quit_app,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(move |_handle, event| {
        if let RunEvent::Exit = event {
            // Tell peers we are leaving so they drop our files immediately.
            discovery::send_all(&core, &discovery::local_ipv4s(), true);
        }
    });
}
