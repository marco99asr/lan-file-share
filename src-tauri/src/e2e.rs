//! End-to-end test: two full nodes in one process talking over loopback.
//! Exercises manual peering, push notifications, index sync, compressed and
//! plain downloads, resume, folder downloads, rename and unshare.

use crate::core::Core;
use crate::model::ItemKind;
use crate::{server, transfer, util};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

async fn wait_for(what: &str, timeout: Duration, mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        if start.elapsed() > timeout {
            panic!("timeout waiting for: {what}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    eprintln!("  ok: {what} ({} ms)", start.elapsed().as_millis());
}

fn start_node(dir: PathBuf, port: u16, name: &str) -> Arc<Core> {
    let core = Core::with_config(dir, port, name.into()).expect("core");
    tokio::spawn(server::run(core.clone()));
    tokio::spawn(core.clone().run_sync_loop());
    crate::sync::start_all(&core);
    core
}

fn file_key(core: &Core, name: &str) -> Option<(String, String, ItemKind)> {
    core.snapshot()
        .files
        .into_iter()
        .find(|f| !f.is_local && f.name == name)
        .map(|f| (f.owner_id, f.id, f.kind))
}

async fn download(b: &Arc<Core>, owner: &str, id: &str, rel: Option<&str>, rel_dir: bool, dest: &Path) -> transfer::TransferInfo {
    let tid = transfer::start(
        b,
        transfer::Request_ {
            owner: owner.into(),
            item: id.into(),
            rel: rel.map(String::from),
            rel_is_dir: rel_dir,
            dest_dir: Some(dest.to_path_buf()),
            open_when_done: false,
        },
    )
    .expect("start transfer");
    let mut info = None;
    wait_for("transfer finished", Duration::from_secs(30), || {
        let t = b.transfers.list().into_iter().find(|t| t.id == tid).unwrap();
        let fin = t.state != "running";
        info = Some(t);
        fin
    })
    .await;
    info.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_nodes_full_flow() {
    let root = std::env::temp_dir().join(format!("lfs-e2e-{}", util::now_ms()));
    std::fs::create_dir_all(&root).unwrap();
    let a = start_node(root.join("a"), 48931, "NODE-A");
    let b = start_node(root.join("b"), 48932, "NODE-B");
    tokio::time::sleep(Duration::from_millis(150)).await;

    // B adds A by address; A must learn B back through the notify push.
    b.add_manual_peer("127.0.0.1:48931").await.expect("manual peer");
    wait_for("A sees B online", Duration::from_secs(3), || {
        a.snapshot().peers.iter().any(|p| p.name == "NODE-B" && p.online)
    })
    .await;

    // ---- compressible file: share on A, B sees it via push (no polling wait)
    let csv = root.join("data.csv");
    let text: String = (0..60_000).map(|i| format!("{i};row;{}\n", i * 7)).collect();
    std::fs::write(&csv, &text).unwrap();
    let bin = root.join("blob.bin");
    let blob: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    std::fs::write(&bin, &blob).unwrap();
    let (added, errs) = a
        .share_paths(vec![csv.display().to_string(), bin.display().to_string()])
        .await;
    assert_eq!((added, errs.len()), (2, 0));
    wait_for("B sees shared files", Duration::from_secs(2), || {
        file_key(&b, "data.csv").is_some() && file_key(&b, "blob.bin").is_some()
    })
    .await;
    assert!(
        b.snapshot().events.iter().any(|e| e.kind == "SHARE" && e.host == "NODE-A"),
        "activity event propagated"
    );

    let dl = root.join("downloads");
    let (owner, id, _) = file_key(&b, "data.csv").unwrap();
    let t = download(&b, &owner, &id, None, false, &dl).await;
    assert_eq!(t.state, "done", "{:?}", t.error);
    assert!(t.compressed, "csv should travel gzip-compressed");
    assert_eq!(std::fs::read_to_string(dl.join("data.csv")).unwrap(), text);

    let (owner, id, _) = file_key(&b, "blob.bin").unwrap();
    let t = download(&b, &owner, &id, None, false, &dl).await;
    assert_eq!(t.state, "done", "{:?}", t.error);
    assert!(!t.compressed);
    assert_eq!(std::fs::read(dl.join("blob.bin")).unwrap(), blob);

    // ---- resume: leave a partial file, re-download must complete it
    let dl2 = root.join("downloads2");
    std::fs::create_dir_all(&dl2).unwrap();
    std::fs::write(dl2.join("blob.bin.lfspart"), &blob[..1_000_000]).unwrap();
    let t = download(&b, &owner, &id, None, false, &dl2).await;
    assert_eq!(t.state, "done", "{:?}", t.error);
    assert_eq!(std::fs::read(dl2.join("blob.bin")).unwrap(), blob);

    // ---- folder share + browse + full and partial download
    let folder = root.join("Progetto");
    std::fs::create_dir_all(folder.join("sub/deep")).unwrap();
    std::fs::write(folder.join("a.txt"), "alpha").unwrap();
    std::fs::write(folder.join("sub/b.log"), "beta".repeat(10_000)).unwrap();
    std::fs::write(folder.join("sub/deep/c.bin"), &blob[..50_000]).unwrap();
    a.share_paths(vec![folder.display().to_string()]).await;
    wait_for("B sees folder", Duration::from_secs(2), || file_key(&b, "Progetto").is_some()).await;
    let (owner, fid, kind) = file_key(&b, "Progetto").unwrap();
    assert_eq!(kind, ItemKind::Dir);
    let item = b.peer_item(&owner, &fid).unwrap();
    assert_eq!(item.files, 3);

    let t = download(&b, &owner, &fid, None, false, &dl).await;
    assert_eq!(t.state, "done", "{:?}", t.error);
    assert_eq!(t.files_done, 3);
    assert_eq!(std::fs::read_to_string(dl.join("Progetto/a.txt")).unwrap(), "alpha");
    assert_eq!(std::fs::read(dl.join("Progetto/sub/deep/c.bin")).unwrap(), &blob[..50_000]);

    let t = download(&b, &owner, &fid, Some("sub/b.log"), false, &dl).await;
    assert_eq!(t.state, "done", "{:?}", t.error);
    assert_eq!(std::fs::read_to_string(dl.join("b.log")).unwrap(), "beta".repeat(10_000));

    // Traversal attempts must fail.
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 48931));
    let r = b
        .http
        .request(addr, "GET", &format!("/api/v1/file/{fid}?p=..%2F..%2Fdata.csv"), &[], None, Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(r.status, 404);

    // ---- rename (physical) and unshare propagate
    let local_id = a.snapshot().files.into_iter().find(|f| f.name == "data.csv").unwrap().id;
    a.rename_share(&local_id, "dati.csv").unwrap();
    assert!(root.join("dati.csv").exists());
    wait_for("B sees rename", Duration::from_secs(2), || file_key(&b, "dati.csv").is_some()).await;
    a.remove_shares(&[local_id]).unwrap();
    wait_for("B sees unshare", Duration::from_secs(2), || file_key(&b, "dati.csv").is_none()).await;
    assert!(root.join("dati.csv").exists(), "unshare must not delete the file");

    let _ = std::fs::remove_dir_all(&root);
}

/// Regression for the v2.0.0 crash: Tauri runs synchronous commands on the
/// main thread, which has no Tokio runtime; a bare `tokio::spawn` there
/// panicked (and `panic = "abort"` killed the app on "Scarica").
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commands_from_thread_without_runtime() {
    let root = std::env::temp_dir().join(format!("lfs-e2e-nort-{}", util::now_ms()));
    std::fs::create_dir_all(&root).unwrap();
    let a = start_node(root.join("a"), 48933, "NODE-NR");
    let f = root.join("x.txt");
    std::fs::write(&f, b"hello").unwrap();
    let (n, errs) = a.share_paths(vec![f.display().to_string()]).await;
    assert_eq!((n, errs.len()), (1, 0));
    let id = a.snapshot().files[0].id.clone();
    let a2 = a.clone();
    let res = std::thread::spawn(move || {
        assert!(tokio::runtime::Handle::try_current().is_err());
        // Download from an unknown peer must return an error, not panic.
        let dl = transfer::start(
            &a2,
            transfer::Request_ {
                owner: "nobody".into(),
                item: "x".into(),
                rel: None,
                rel_is_dir: false,
                dest_dir: None,
                open_when_done: false,
            },
        );
        assert!(dl.is_err());
        a2.rename_share(&id, "y.txt").unwrap();
        a2.remove_shares(&[id]).unwrap();
    })
    .join();
    assert!(res.is_ok(), "command panicked outside a runtime");
    assert!(root.join("y.txt").exists());
}

/// One-sided firewall: the receiver cannot connect back to the sender, but
/// the index pushed inside the notify must still make the files visible.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pushed_index_visible_without_pull() {
    use crate::model::{NodeInfo, NotifyMsg, ShareItem, PROTO};
    let root = std::env::temp_dir().join(format!("lfs-e2e-push-{}", util::now_ms()));
    std::fs::create_dir_all(&root).unwrap();
    let b = start_node(root.join("b"), 48934, "NODE-RX");
    tokio::time::sleep(Duration::from_millis(150)).await;
    let item = |name: &str| ShareItem {
        id: format!("id-{name}"),
        name: name.into(),
        kind: ItemKind::File,
        size: 42,
        mtime: 1,
        shared_at: util::now_ms(),
        files: 0,
        missing: false,
        sync: false,
        members: Vec::new(),
    };
    // Port 9 (discard) is closed: every pull from this "peer" fails.
    let node = NodeInfo { id: "ghost".into(), name: "GHOST".into(), port: 9, version: "test".into() };
    let send = |rev: u64, items: Vec<ShareItem>| {
        let msg = NotifyMsg { proto: PROTO.into(), node: node.clone(), rev, events: vec![], items: Some(items) };
        let body = bytes::Bytes::from(serde_json::to_vec(&msg).unwrap());
        let http = b.http.clone();
        async move {
            crate::net::post_json(&http, "127.0.0.1:48934".parse().unwrap(), "/api/v1/notify", body, Duration::from_secs(3))
                .await
                .unwrap()
        }
    };
    send(10, vec![item("first.pdf")]).await;
    wait_for("first contact index visible", Duration::from_secs(2), || file_key(&b, "first.pdf").is_some()).await;
    send(11, vec![item("first.pdf"), item("second.pdf")]).await;
    wait_for("update visible instantly", Duration::from_secs(2), || file_key(&b, "second.pdf").is_some()).await;
    // A stale (older) push must not roll the index back.
    send(10, vec![]).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(file_key(&b, "second.pdf").is_some());
}

/// Inbound fully blocked on A (no listener at all, e.g. strict firewall
/// or VPN client dropping LAN connections): A dials B, and B must still list and
/// download A's files through the reverse connections A opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reverse_tunnel_when_inbound_blocked() {
    let _ = env_logger::builder().is_test(true).try_init();
    let root = std::env::temp_dir().join(format!("lfs-e2e-tun-{}", util::now_ms()));
    std::fs::create_dir_all(&root).unwrap();
    // A: no server::run, so nothing can connect to 127.0.0.1:48936.
    let a = Core::with_config(root.join("a"), 48936, "NODE-BLOCKED".into()).expect("core");
    tokio::spawn(a.clone().run_sync_loop());
    tokio::spawn(crate::tunnel::run(a.clone()));
    let b = start_node(root.join("b"), 48935, "NODE-OPEN");
    tokio::spawn(crate::tunnel::run(b.clone()));
    tokio::time::sleep(Duration::from_millis(150)).await;

    a.add_manual_peer("127.0.0.1:48935").await.expect("manual peer");
    wait_for("B sees A", Duration::from_secs(3), || b.snapshot().peers.iter().any(|p| p.name == "NODE-BLOCKED" && p.online)).await;

    let src = root.join("report.bin");
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&src, &data).unwrap();
    let dir = root.join("folder");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    for i in 0..6 {
        std::fs::write(dir.join("sub").join(format!("f{i}.txt")), format!("file {i}\n").repeat(5000)).unwrap();
    }
    a.share_paths(vec![src.display().to_string(), dir.display().to_string()]).await;
    wait_for("B lists A's files", Duration::from_secs(3), || file_key(&b, "report.bin").is_some() && file_key(&b, "folder").is_some()).await;

    let dest = root.join("dl");
    let (owner, id, _) = file_key(&b, "report.bin").unwrap();
    let t = download(&b, &owner, &id, None, false, &dest).await;
    assert_eq!(t.state, "done", "{:?}", t.error);
    assert_eq!(std::fs::read(dest.join("report.bin")).unwrap(), data);

    // Folder: 4 parallel requests, more than the idle tunnels at hand.
    let (owner, id, _) = file_key(&b, "folder").unwrap();
    let t = download(&b, &owner, &id, None, false, &dest).await;
    assert_eq!(t.state, "done", "{:?}", t.error);
    assert_eq!(std::fs::read_to_string(dest.join("folder").join("sub").join("f5.txt")).unwrap(), "file 5\n".repeat(5000));

    wait_for("B shows A as reverse, without error", Duration::from_secs(8), || {
        b.snapshot().peers.iter().any(|p| p.name == "NODE-BLOCKED" && p.reverse && p.error.is_none())
    })
    .await;
}

/// Text files of a sync root (temp/trash folder excluded), path -> content.
fn sync_files(root: &Path) -> std::collections::BTreeMap<String, String> {
    walkdir::WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .filter_entry(|e| e.file_name() != crate::sync::META_DIR)
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| {
            let rel = e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            (rel, std::fs::read_to_string(e.path()).unwrap_or_default())
        })
        .collect()
}

/// Share and sync with three nodes: B and C subscribe to A's folder and only
/// know A (C gets B's edits transitively through A). Covers the initial copy,
/// edits and new files from a subscriber, deletions, a concurrent edit
/// (conflict copy), leaving, and the owner disabling sync.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn share_and_sync_three_nodes() {
    let _ = env_logger::builder().is_test(true).try_init();
    let root = std::env::temp_dir().join(format!("lfs-e2e-sync-{}", util::now_ms()));
    std::fs::create_dir_all(&root).unwrap();
    let a = start_node(root.join("a"), 48937, "NODE-OWNER");
    let b = start_node(root.join("b"), 48938, "NODE-SUB1");
    let c = start_node(root.join("c"), 48939, "NODE-SUB2");
    tokio::time::sleep(Duration::from_millis(150)).await;
    b.add_manual_peer("127.0.0.1:48937").await.expect("b->a");
    c.add_manual_peer("127.0.0.1:48937").await.expect("c->a");

    let src = root.join("Progetto");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::create_dir_all(src.join("vuota")).unwrap();
    std::fs::write(src.join("a.txt"), "alpha").unwrap();
    std::fs::write(src.join("sub/b.txt"), "beta".repeat(20_000)).unwrap();
    crate::sync::share_and_sync(&a, &src.display().to_string()).await.expect("share and sync");

    wait_for("subscribers see a sync folder", Duration::from_secs(5), || {
        [&b, &c].iter().all(|n| n.snapshot().files.iter().any(|f| f.name == "Progetto" && f.sync && !f.synced))
    })
    .await;
    let (owner, sid, _) = file_key(&b, "Progetto").unwrap();
    let rb = PathBuf::from(crate::sync::join(&b, &owner, &sid, Some(root.join("b-sync")), false).await.expect("b joins"));
    let rc = PathBuf::from(crate::sync::join(&c, &owner, &sid, Some(root.join("c-sync")), false).await.expect("c joins"));
    assert!(rb.ends_with("Progetto") && rc.ends_with("Progetto"));

    let expected = sync_files(&src);
    assert_eq!(expected.len(), 2);
    wait_for("initial copy on both subscribers", Duration::from_secs(10), || {
        sync_files(&rb) == expected && sync_files(&rc) == expected && rb.join("vuota").is_dir() && rc.join("vuota").is_dir()
    })
    .await;
    wait_for("owner lists both members", Duration::from_secs(5), || {
        a.snapshot().syncs.first().map(|s| s.members.len() == 2).unwrap_or(false)
    })
    .await;

    // ---- edits from a subscriber reach the owner and (through it) C
    std::fs::write(rb.join("a.txt"), "alpha modificato da B").unwrap();
    std::fs::create_dir_all(rb.join("nuova")).unwrap();
    std::fs::write(rb.join("nuova/n.txt"), "nuovo file").unwrap();
    wait_for("B's edits on A and C", Duration::from_secs(10), || {
        [&src, &rc].iter().all(|r| {
            std::fs::read_to_string(r.join("a.txt")).ok().as_deref() == Some("alpha modificato da B")
                && std::fs::read_to_string(r.join("nuova/n.txt")).ok().as_deref() == Some("nuovo file")
        })
    })
    .await;

    // ---- deletion from C propagates; once all are in sync the trash and
    // the temp downloads are emptied on every node
    std::fs::remove_file(rc.join("sub/b.txt")).unwrap();
    wait_for("deletion on A and B", Duration::from_secs(10), || {
        !src.join("sub/b.txt").exists() && !rb.join("sub/b.txt").exists()
    })
    .await;
    wait_for("trash and tmp emptied after the sync", Duration::from_secs(15), || {
        [&src, &rb, &rc].iter().all(|r| {
            let meta = r.join(crate::sync::META_DIR);
            !meta.join("cestino").exists() && !meta.join("tmp").exists()
        })
    })
    .await;

    // ---- concurrent edit: one version wins everywhere, the other survives
    // as a conflict copy, and all three copies converge.
    std::fs::write(src.join("a.txt"), "versione A").unwrap();
    std::fs::write(rb.join("a.txt"), "versione B!!").unwrap();
    wait_for("conflict resolved identically on all nodes", Duration::from_secs(15), || {
        let fa = sync_files(&src);
        let ok = [&rb, &rc].iter().all(|r| sync_files(r) == fa);
        let mut versions: Vec<String> = fa
            .iter()
            .filter(|(k, _)| k.as_str() == "a.txt" || k.contains("(conflitto "))
            .map(|(_, v)| v.clone())
            .collect();
        versions.sort();
        ok && versions == ["versione A", "versione B!!"]
    })
    .await;

    // ---- B leaves: the owner drops it, B's files stay
    crate::sync::stop(&b, &sid).await.expect("b leaves");
    wait_for("owner sees one member", Duration::from_secs(5), || {
        a.snapshot().syncs.first().map(|s| s.members.len() == 1).unwrap_or(false)
    })
    .await;
    assert!(rb.join("nuova/n.txt").exists());

    // ---- owner disables sync: C stops by itself, files stay
    crate::sync::stop(&a, &sid).await.expect("owner disables");
    wait_for("C stops syncing", Duration::from_secs(10), || c.snapshot().syncs.is_empty()).await;
    assert!(rc.join("nuova/n.txt").exists());
    assert!(file_key(&c, "Progetto").map(|_| true).unwrap_or(false), "folder still shared without sync");

    let _ = std::fs::remove_dir_all(&root);
}

fn write_at(path: &Path, text: &str, mtime_ms: i64) {
    std::fs::write(path, text).unwrap();
    let f = std::fs::File::options().write(true).open(path).unwrap();
    f.set_modified(std::time::UNIX_EPOCH + Duration::from_millis(mtime_ms as u64)).unwrap();
}

/// Subscribing with a folder that already holds files (a past sync, or a
/// copy made by hand): identical files are kept, the most recent edit wins
/// on both sides, files present on one side only reach the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sync_adopts_existing_folder() {
    let root = std::env::temp_dir().join(format!("lfs-e2e-adopt-{}", util::now_ms()));
    std::fs::create_dir_all(&root).unwrap();
    let a = start_node(root.join("a"), 48940, "NODE-OWNER");
    let d = start_node(root.join("d"), 48941, "NODE-ADOPT");
    tokio::time::sleep(Duration::from_millis(150)).await;
    d.add_manual_peer("127.0.0.1:48940").await.expect("d->a");

    let now = util::now_ms();
    let src = root.join("Offerta");
    std::fs::create_dir_all(&src).unwrap();
    write_at(&src.join("uguale.txt"), "stesso contenuto", now - 3_600_000);
    write_at(&src.join("vecchio-qui.txt"), "versione owner (vecchia)", now - 3_600_000);
    write_at(&src.join("nuovo-qui.txt"), "versione owner (nuova)", now - 60_000);
    write_at(&src.join("solo-owner.txt"), "solo sull'owner", now - 60_000);
    // Same bytes, copied at different times: no download into the trash.
    write_at(&src.join("copiato.txt"), "copia identica", now - 60_000);
    // Dev folders never travel.
    std::fs::create_dir_all(src.join("node_modules/pkg")).unwrap();
    std::fs::create_dir_all(src.join(".git")).unwrap();
    write_at(&src.join("node_modules/pkg/index.js"), "dipendenza", now - 60_000);
    write_at(&src.join(".git/HEAD"), "ref: refs/heads/main", now - 60_000);
    crate::sync::share_and_sync(&a, &src.display().to_string()).await.expect("share and sync");

    let mine = root.join("copia-esistente");
    std::fs::create_dir_all(&mine).unwrap();
    write_at(&mine.join("uguale.txt"), "stesso contenuto", now - 3_600_000);
    write_at(&mine.join("vecchio-qui.txt"), "versione locale (nuova)", now - 60_000);
    write_at(&mine.join("nuovo-qui.txt"), "versione locale (vecchia)", now - 3_600_000);
    write_at(&mine.join("solo-qui.txt"), "solo sul client", now - 60_000);
    write_at(&mine.join("copiato.txt"), "copia identica", now - 3_600_000);
    std::fs::create_dir_all(mine.join(".git")).unwrap();
    write_at(&mine.join(".git/HEAD"), "ref: refs/heads/altro", now - 30_000);

    wait_for("D sees the sync folder", Duration::from_secs(5), || file_key(&d, "Offerta").is_some()).await;
    let (owner, sid, _) = file_key(&d, "Offerta").unwrap();
    let got = crate::sync::join(&d, &owner, &sid, Some(mine.clone()), true).await.expect("join existing");
    assert_eq!(PathBuf::from(got), mine);

    let expected: std::collections::BTreeMap<String, String> = [
        ("copiato.txt", "copia identica"),
        ("nuovo-qui.txt", "versione owner (nuova)"),
        ("solo-owner.txt", "solo sull'owner"),
        ("solo-qui.txt", "solo sul client"),
        ("uguale.txt", "stesso contenuto"),
        ("vecchio-qui.txt", "versione locale (nuova)"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let synced = |root: &Path| {
        let mut m = sync_files(root);
        m.retain(|k, _| !k.starts_with(".git/") && !k.starts_with("node_modules/"));
        m
    };
    wait_for("both copies merged on the newest versions", Duration::from_secs(10), || {
        synced(&src) == expected && synced(&mine) == expected
    })
    .await;
    // Ignored folders stayed as they were on each side.
    assert!(!mine.join("node_modules").exists());
    assert_eq!(std::fs::read_to_string(mine.join(".git/HEAD")).unwrap(), "ref: refs/heads/altro");
    assert_eq!(std::fs::read_to_string(src.join(".git/HEAD")).unwrap(), "ref: refs/heads/main");
    // In sync: nothing left in the trash or among the temp downloads.
    wait_for("meta folder emptied", Duration::from_secs(15), || {
        walkdir::WalkDir::new(mine.join(crate::sync::META_DIR)).into_iter().filter_map(Result::ok).all(|e| !e.file_type().is_file())
    })
    .await;

    let _ = std::fs::remove_dir_all(&root);
}

/// Subscribing with an existing folder while one of the owner's files can't
/// be downloaded (held open with an exclusive lock, like a file still being
/// written): the files that exist only on the subscriber must still reach
/// the owner. Before, one failing file kept the whole folder "not
/// reconciled" and the subscriber's new files never left it.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn adopted_files_reach_owner_despite_a_failing_file() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = std::env::temp_dir().join(format!("lfs-e2e-adopt-lock-{}", util::now_ms()));
    std::fs::create_dir_all(&root).unwrap();
    let a = start_node(root.join("a"), 48942, "NODE-OWNER");
    let d = start_node(root.join("d"), 48943, "NODE-ADOPT");
    tokio::time::sleep(Duration::from_millis(150)).await;
    d.add_manual_peer("127.0.0.1:48942").await.expect("d->a");

    let src = root.join("Cartella");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("comune.txt"), "dell'owner").unwrap();
    std::fs::write(src.join("bloccato.txt"), "in uso sull'owner").unwrap();
    // The app's own log inside the folder must never travel.
    std::fs::write(src.join("lan-file-share.log"), "log dell'owner").unwrap();
    crate::sync::share_and_sync(&a, &src.display().to_string()).await.expect("share and sync");
    // Exclusive handle: every read of this file on the owner fails.
    let lock = std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(src.join("bloccato.txt")).unwrap();

    let mine = root.join("esistente");
    std::fs::create_dir_all(mine.join("nuova")).unwrap();
    std::fs::write(mine.join("solo-qui.txt"), "nuovo sul client").unwrap();
    std::fs::write(mine.join("nuova/n.txt"), "anche questo").unwrap();
    std::fs::write(mine.join("lan-file-share.log"), "log del client").unwrap();

    wait_for("D sees the sync folder", Duration::from_secs(5), || file_key(&d, "Cartella").is_some()).await;
    let (owner, sid, _) = file_key(&d, "Cartella").unwrap();
    crate::sync::join(&d, &owner, &sid, Some(mine.clone()), true).await.expect("join existing");

    wait_for("D's new files on the owner", Duration::from_secs(15), || {
        std::fs::read_to_string(src.join("solo-qui.txt")).ok().as_deref() == Some("nuovo sul client")
            && std::fs::read_to_string(src.join("nuova/n.txt")).ok().as_deref() == Some("anche questo")
            && std::fs::read_to_string(mine.join("comune.txt")).ok().as_deref() == Some("dell'owner")
    })
    .await;
    assert!(!mine.join("bloccato.txt").exists(), "the locked file can't have been copied");
    assert_eq!(std::fs::read_to_string(src.join("lan-file-share.log")).unwrap(), "log dell'owner");
    assert_eq!(std::fs::read_to_string(mine.join("lan-file-share.log")).unwrap(), "log del client");

    // Once the lock is gone the last file arrives too.
    drop(lock);
    wait_for("locked file after release", Duration::from_secs(40), || {
        std::fs::read_to_string(mine.join("bloccato.txt")).ok().as_deref() == Some("in uso sull'owner")
    })
    .await;

    let _ = std::fs::remove_dir_all(&root);
}
