//! Small, dependency-free helpers.

use crate::model::TreeEntry;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Hard cap on tree listings so a share of `C:\` cannot exhaust memory.
pub const MAX_TREE_ENTRIES: usize = 250_000;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn unix_secs(t: std::io::Result<SystemTime>) -> i64 {
    t.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "PC".to_string())
}

/// Portable data dir: next to the executable when writable, otherwise
/// `%LOCALAPPDATA%\LanFileShare`.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("LFS_DATA_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        let probe = dir.join(".lfs_write_test");
        if std::fs::write(&probe, b"ok").is_ok() {
            let _ = std::fs::remove_file(&probe);
            return dir;
        }
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("LanFileShare");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Only LAN-ish sources may talk to the HTTP API.
pub fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (o[0] == 100 && (o[1] & 0xC0) == 64) // CGNAT 100.64/10
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_lan_ip(IpAddr::V4(v4));
            }
            let seg = v6.segments()[0];
            v6.is_loopback() || (seg & 0xffc0) == 0xfe80 || (seg & 0xfe00) == 0xfc00
        }
    }
}

/// Whether on-the-fly gzip is worth it for this file type.
/// Already-compressed formats (zip, docx, jpg, mp4, ...) are excluded.
pub fn is_compressible(name: &str) -> bool {
    const EXT: &[&str] = &[
        "txt", "log", "csv", "tsv", "json", "xml", "html", "htm", "css", "js", "mjs", "ts",
        "tsx", "jsx", "vue", "md", "sql", "yaml", "yml", "ini", "cfg", "conf", "toml", "bat",
        "cmd", "ps1", "psm1", "sh", "py", "rs", "c", "cc", "cpp", "h", "hpp", "java", "kt",
        "cs", "go", "php", "rb", "svg", "bmp", "wav", "tif", "tiff", "psd", "exe", "dll",
        "sys", "pdb", "obj", "lib", "vhd", "vhdx", "vmdk", "img", "raw", "dat", "db",
        "sqlite", "mdb", "accdb", "doc", "xls", "ppt", "rtf", "eml", "pst", "ost", "stl",
        "ply", "dxf", "wasm", "tar", "mdf", "ldf", "bak", "dmp", "ndjson", "parquet_raw",
        "srt", "vtt", "ics", "vcf", "reg", "inf", "manifest", "resx", "xaml", "sln", "csproj",
    ];
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let e = e.to_ascii_lowercase();
            EXT.contains(&e.as_str())
        })
        .unwrap_or(false)
}

/// Joins an untrusted relative path onto `root`, refusing traversal.
pub fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    let mut out = root.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        let comp = Path::new(part);
        let mut comps = comp.components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(c)), None) => out.push(c),
            _ => return None,
        }
    }
    // Defense in depth against symlink/junction escapes.
    let canon_root = dunce_canonical(root)?;
    let canon = dunce_canonical(&out)?;
    if canon.starts_with(&canon_root) {
        Some(out)
    } else {
        None
    }
}

fn dunce_canonical(p: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(p).ok()
}

/// Validates a file name for rename / local creation.
pub fn valid_file_name(name: &str) -> bool {
    const BAD: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    let n = name.trim();
    if n.is_empty() || n.len() > 255 || n == "." || n == ".." || n.ends_with('.') {
        return false;
    }
    if n.chars().any(|c| BAD.contains(&c) || (c as u32) < 32) {
        return false;
    }
    let stem = n.split('.').next().unwrap_or("").to_ascii_uppercase();
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
        "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    !RESERVED.contains(&stem.as_str())
}

/// Replaces characters that are illegal on Windows (names come from peers).
pub fn sanitize_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 32 => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_end_matches('.').to_string();
    if cleaned.is_empty() || !valid_file_name(&cleaned) {
        format!("_{}", cleaned)
    } else {
        cleaned
    }
}

/// `dir/name`, or `dir/name (n).ext` if taken.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let p = Path::new(name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let ext = p.extension().and_then(|s| s.to_str());
    for i in 1..10_000 {
        let candidate = match ext {
            Some(e) => format!("{stem} ({i}).{e}"),
            None => format!("{stem} ({i})"),
        };
        let path = dir.join(candidate);
        if !path.exists() {
            return path;
        }
    }
    dir.join(format!("{}-{}", now_ms(), name))
}

/// Recursively lists a directory (no symlink following). Returns entries
/// and the total byte size / file count.
pub fn walk_tree(root: &Path) -> (Vec<TreeEntry>, u64, u64) {
    let mut entries = Vec::new();
    let mut total = 0u64;
    let mut files = 0u64;
    for entry in walkdir::WalkDir::new(root)
        .min_depth(1)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
    {
        if entries.len() >= MAX_TREE_ENTRIES {
            break;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let ft = entry.file_type();
        if ft.is_symlink() {
            continue;
        }
        let meta = entry.metadata().ok();
        let mtime = meta.as_ref().map(|m| unix_secs(m.modified())).unwrap_or(0);
        if ft.is_dir() {
            entries.push(TreeEntry { path: rel, size: 0, mtime, dir: true });
        } else {
            let size = meta.map(|m| m.len()).unwrap_or(0);
            total += size;
            files += 1;
            entries.push(TreeEntry { path: rel, size, mtime, dir: false });
        }
    }
    (entries, total, files)
}

/// Size/count only (cheaper than building the entry list).
pub fn dir_stats(root: &Path) -> (u64, u64) {
    let mut total = 0u64;
    let mut files = 0u64;
    for entry in walkdir::WalkDir::new(root)
        .min_depth(1)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
    {
        if entry.file_type().is_file() {
            files += 1;
            total += entry.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    (total, files)
}

/// RFC 5987 encoding for `Content-Disposition: filename*=`.
pub fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// Minimal percent-encoding for URL query/path segments.
pub fn url_encode(s: &str) -> String {
    pct_encode(s)
}

/// Runs a process without flashing a console window (GUI subsystem app).
/// Spawns a future on the current Tokio runtime, or on Tauri's global runtime
/// when called from a thread without one (e.g. a synchronous Tauri command,
/// which runs on the main thread). A bare `tokio::spawn` panics there, and
/// that panic is what crashed v2.0.0 on "Scarica".
pub fn spawn<F>(fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(h) => {
            h.spawn(fut);
        }
        Err(_) => {
            tauri::async_runtime::spawn(fut);
        }
    }
}

pub fn hidden_command(program: &str) -> std::process::Command {
    #[allow(unused_mut)]
    let mut cmd = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(valid_file_name("Report.pdf"));
        assert!(!valid_file_name("a/b"));
        assert!(!valid_file_name("CON.txt"));
        assert!(!valid_file_name(".."));
        assert_eq!(sanitize_file_name("a:b?.txt"), "a_b_.txt");
    }

    #[test]
    fn traversal() {
        let root = std::env::temp_dir();
        assert!(safe_join(&root, "../x").is_none());
        assert!(safe_join(&root, "C:/Windows").is_none());
    }

    #[test]
    fn lan() {
        assert!(is_lan_ip("192.168.1.4".parse().unwrap()));
        assert!(is_lan_ip("10.2.3.4".parse().unwrap()));
        assert!(!is_lan_ip("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn compress() {
        assert!(is_compressible("a.CSV"));
        assert!(!is_compressible("a.zip"));
        assert!(!is_compressible("noext"));
    }
}
