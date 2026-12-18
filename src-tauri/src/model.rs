//! Wire-protocol and UI data types.
//!
//! Everything that crosses the network is versioned through [`PROTO`]; peers
//! speaking a different protocol string are ignored.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Protocol identifier carried in every beacon / hello.
pub const PROTO: &str = "lfs1";
/// TCP (HTTP API + transfers) and UDP (discovery) port.
pub const PORT: u16 = 48910;
/// Multicast group used alongside broadcast for discovery.
pub const MCAST_GROUP: [u8; 4] = [239, 255, 77, 77];
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    File,
    Dir,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemKind::File => "file",
            ItemKind::Dir => "dir",
        }
    }
    pub fn parse(s: &str) -> Self {
        if s == "dir" {
            ItemKind::Dir
        } else {
            ItemKind::File
        }
    }
}

/// A shared item as exposed to the network. Never contains absolute paths.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShareItem {
    pub id: String,
    pub name: String,
    pub kind: ItemKind,
    pub size: u64,
    /// Last modification, unix seconds.
    pub mtime: i64,
    /// When it was shared, unix milliseconds.
    pub shared_at: i64,
    /// Number of files contained (directories only).
    #[serde(default)]
    pub files: u64,
    /// The original path vanished from disk.
    #[serde(default)]
    pub missing: bool,
    /// "Share and sync" folder: other nodes may subscribe and edit it.
    #[serde(default)]
    pub sync: bool,
    /// Node ids subscribed to a sync folder (owner excluded).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
}

/// A local share: the public item plus the absolute path (zero-copy reference).
#[derive(Clone, Debug)]
pub struct LocalShare {
    pub item: ShareItem,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeInfo {
    pub id: String,
    pub name: String,
    pub port: u16,
    pub version: String,
}

/// UDP beacon and HTTP `/hello` payload.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Beacon {
    pub proto: String,
    pub node: NodeInfo,
    /// Index revision: changes every time the node's share list changes.
    pub rev: u64,
    #[serde(default)]
    pub bye: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexResponse {
    pub node: NodeInfo,
    pub rev: u64,
    pub items: Vec<ShareItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActivityEvent {
    pub id: String,
    /// unix milliseconds
    pub ts: i64,
    /// SHARE | UNSHARE | RENAME | DOWNLOAD | JOIN | LEAVE | INFO | ERROR
    pub kind: String,
    pub host: String,
    pub message: String,
}

/// Push notification sent over TCP to every known peer on change.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NotifyMsg {
    pub proto: String,
    pub node: NodeInfo,
    pub rev: u64,
    #[serde(default)]
    pub events: Vec<ActivityEvent>,
    /// Full index at `rev`, pushed with local changes so the receiver updates
    /// instantly and even when it cannot open a connection back to us
    /// (asymmetric firewall). Omitted for large indexes (receiver pulls).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<ShareItem>>,
}

/// One entry of a shared directory tree. `path` is relative, `/`-separated.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TreeEntry {
    pub path: String,
    pub size: u64,
    pub mtime: i64,
    pub dir: bool,
}

/// One path of a sync folder with its version vector.
/// `size`/`mtime` (ms) are the local stat of the content, used to detect edits.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SyncEntry {
    pub path: String,
    #[serde(default)]
    pub dir: bool,
    pub size: u64,
    pub mtime: i64,
    #[serde(default)]
    pub deleted: bool,
    /// node id -> edit counter.
    pub vv: std::collections::BTreeMap<String, u64>,
    /// Node that made the last edit (deterministic conflict tie-break).
    pub by: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncManifest {
    pub sid: String,
    pub node: String,
    pub rev: u64,
    pub entries: Vec<SyncEntry>,
}

/// Body of `POST /api/v1/sync/{sid}/join|leave|changed`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncMsg {
    pub node: NodeInfo,
    #[serde(default)]
    pub rev: u64,
}

// ---------------------------------------------------------------- UI types

#[derive(Clone, Debug, Serialize)]
pub struct UiFile {
    pub key: String,
    pub id: String,
    pub owner_id: String,
    pub owner_name: String,
    pub is_local: bool,
    pub name: String,
    pub kind: ItemKind,
    pub size: u64,
    pub mtime: i64,
    pub shared_at: i64,
    pub files: u64,
    pub missing: bool,
    /// Absolute path, only for local items.
    pub path: Option<String>,
    pub sync: bool,
    /// This node takes part in the sync folder (owner or subscriber).
    pub synced: bool,
    /// Sync folder downloaded once ("scarica soltanto"): no updates.
    pub snapshot: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct UiPeer {
    pub id: String,
    pub name: String,
    pub addr: String,
    pub port: u16,
    pub online: bool,
    pub seen_ago_ms: u64,
    pub files: usize,
    pub manual: bool,
    pub version: String,
    pub error: Option<String>,
    /// Reachable only through reverse connections it opens to us.
    pub reverse: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub node: NodeInfo,
    pub rev: u64,
    pub peers: Vec<UiPeer>,
    pub files: Vec<UiFile>,
    pub events: Vec<ActivityEvent>,
    pub manual_peers: Vec<String>,
    pub syncs: Vec<UiSync>,
    /// IPv4 addresses of this PC ("192.168.1.10 (Ethernet)").
    pub local_ips: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct UiSyncMember {
    pub id: String,
    pub name: String,
    pub online: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct UiSync {
    pub sid: String,
    pub name: String,
    pub owner_id: String,
    pub owner_name: String,
    pub is_owner: bool,
    pub root: String,
    pub members: Vec<UiSyncMember>,
    /// idle | syncing | waiting | error
    pub state: String,
    pub error: Option<String>,
    pub files: u64,
    pub size: u64,
    pub last_sync: Option<i64>,
    pub conflicts: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Diagnostics {
    pub tcp_listening: bool,
    pub tcp_error: Option<String>,
    pub udp_listening: bool,
    pub udp_error: Option<String>,
    pub interfaces: Vec<String>,
    pub beacons_sent: u64,
    pub beacons_received: u64,
    pub last_beacon_from: Option<String>,
    pub data_dir: String,
    pub download_dir: String,
}
