<div align="center">

# LAN File Share

**Peer-to-peer file sharing and folder synchronization for Windows local networks.**  
*Zero servers. Zero installation. Zero unnecessary copies. A single portable package ready in 5 seconds.*

[![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11-0078D4?logo=windows&logoColor=white)](#quick-start)
[![Built with Rust](https://img.shields.io/badge/backend-Rust%20%2B%20Tauri%202-DEA584?logo=rust&logoColor=white)](#architecture)
[![Frontend Vue 3](https://img.shields.io/badge/frontend-Vue%203%20%2B%20Vite-4FC08D?logo=vuedotjs&logoColor=white)](#architecture)
[![Version](https://img.shields.io/badge/version-2.5.0-blue)](PROGRESS.md)
[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)

</div>

---

## Why LAN File Share?

Transferring large files or keeping a working folder in sync between PCs on the same network shouldn't require USB drives, third-party cloud services, or clunky SMB/Samba setups.

**LAN File Share** is a native desktop app (Rust + Tauri 2 + Vue 3) built to work out of the box on any Windows local network — from home setups to restrictive networks:

- **100% portable**: copy the folder, double-click `lan-file-share.exe`, and PCs discover each other automatically.
- **Zero-copy sharing**: when you share a 50 GB file or folder, the app duplicates nothing on disk — it only stores a reference to the original path.
- **Full LAN speed**: hand-crafted HTTP/1.1 engine in Rust with 256 KiB chunked streaming, keep-alive connection pooling, parallel folder downloads, and selective on-the-fly gzip compression.
- **Resilient on tricky networks**: automatically handles multiple network adapters (Wi-Fi, Ethernet, VPN, WSL, Hyper-V), one-click Windows Firewall setup, and **reverse tunnels** when a PC cannot accept inbound connections.

---

## Key Features

| Area | What it does |
|---|---|
| **LAN-first discovery** | Automatically finds other PCs in seconds via multi-interface UDP beacons + multicast, prioritizing physical adapters (Wi-Fi/Ethernet) over VPN and virtual adapters. Falls back to a targeted TCP `/24` sweep when UDP is blocked, or manual peer addition by IP/hostname. |
| **Real-time updates** | Whenever someone shares, renames, or removes an item, other PCs see it in **~30 ms** via push (`/api/v1/notify`) — no manual refresh needed. |
| **Share & Sync (P2P)** | Serverless bidirectional folder sync across multiple PCs using *version vectors*, a filesystem watcher (~300 ms), byte-for-byte comparison (no false conflicts), adoption of existing local folders, safe conflict copies (`name (conflict PC).ext`), and a local trash folder with automatic cleanup. |
| **Automatic reverse tunnels** | If a PC blocks all inbound connections (restrictive firewall, VPN, or network policy), it automatically opens outbound connections to online peers and serves the HTTP protocol over them at full direct-connection speed. |
| **Fast, resumable downloads** | 256 KiB chunked streaming to `.lfspart` files, automatic HTTP `Range` resume, retries with backoff, on-the-fly gzip for compressible file types only, and folder downloads with **4 files in parallel**. |
| **Explorer-style UI** | Smooth virtualized list even with tens of thousands of files, grid view, remote folder browsing, instant search, sorting, multi-select, drag & drop, full desktop menu bar, live **Log viewer** (`Ctrl+L`), and automatic light/dark theme. |
| **1-click Firewall & Diagnostics** | Detects missing or blocking Windows Firewall rules and configures them automatically (with UAC elevation), or via `setup_firewall.bat` / `.ps1`. Includes a diagnostics panel showing network interfaces, beacon stats, and actionable hints. |
| **LAN-only security** | Accepts connections strictly from private, link-local, and loopback addresses; never exposes absolute disk paths; validates all relative paths against traversal (`safe_join`); scopes firewall rules to `localsubnet`. |

---

## Quick Start

1. Download (or build) the portable `LanFileShare` package containing `lan-file-share.exe` **and** `WebView2Loader.dll` (both must stay in the same folder).
2. Copy the folder to each PC on the same local network and launch `lan-file-share.exe`.
3. If the firewall banner appears, click **Configure firewall** and confirm the UAC prompt (or run `setup_firewall.bat` as administrator).
4. **Drag & drop files or folders** into the window (or use **File › Share…** / **Share & sync folder…**).
5. Shared items appear immediately on the other PCs:
   - **Double-click / Enter** to open a file (downloads and opens it) or browse into a folder.
   - **Right-click** to download, sync, rename, or stop sharing.

> Downloaded files are saved by default to `%USERPROFILE%\Downloads\LAN File Share`.  
> The database (`lan_share.db`) and log (`lan-file-share.log`) are stored next to the executable if the folder is writable, otherwise in `%LOCALAPPDATA%\LanFileShare`.

### How "Share & Sync" Works

When a folder is shared in **Sync** mode:
- Each other PC can choose **Sync**, **Sync with an existing folder** (reusing files already on disk without re-downloading them), or **Download only** (a one-time snapshot, highlighted in light red).
- Changes are detected in real time (~0.3 s after saving) and propagated to all members.
- If the same file is edited simultaneously on two PCs, the newer edit wins and the other version is preserved safely as `name (conflict PC).ext`.
- Development folders (`.git`, `.svn`, `.hg`, `node_modules`, `__pycache__`, `.venv`) and internal app files (`lan_share.db*`, `lan-file-share*.log`) are excluded automatically.
- Overwritten files are parked in `.lfs-sync/cestino` and automatically purged as soon as all reachable members are in sync.

---

## Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `Enter` / Double-click | Open (download and open if remote; enter folder) |
| `Backspace` | Go to parent folder |
| `F2` | Rename (local shares only; also renames on disk) |
| `Delete` | Remove from sharing (leaves the file untouched on disk) |
| `Ctrl+A` / `Esc` | Select all / Clear selection or close dialogs |
| `Ctrl+F` | Search in list |
| `Ctrl+L` | Open live log viewer |
| `F5` | Refresh view |
| `↑` `↓` (`+Shift`) | Move or extend selection |
| `Alt+F / M / V / R / I` | Open top menu bar items |

---

## Architecture

```mermaid
flowchart LR
    subgraph PCA["PC A"]
        UI_A["Vue 3 UI"] <-->|"Tauri IPC + events"| CORE_A["Core + SQLite WAL"]
        CORE_A <--> DISC_A["UDP Discovery<br/>(LAN-first + /24 sweep)"]
        CORE_A <--> SRV_A["HTTP/1.1 Server<br/>+ Reverse Tunnels"]
        CORE_A <--> SYNC_A["Sync Engine<br/>(Version Vectors + Watcher)"]
    end

    subgraph PCB["PC B"]
        DISC_B["UDP Discovery"] <--> CORE_B["Core + SQLite WAL"]
        SRV_B["HTTP/1.1 Server<br/>+ Reverse Tunnels"] <--> CORE_B
        SYNC_B["Sync Engine"] <--> CORE_B
        CORE_B <--> UI_B["Vue 3 UI"]
    end

    DISC_A <-->|"UDP 48910<br/>Broadcast / Multicast"| DISC_B
    SRV_A <-->|"TCP 48910<br/>API / Range / gzip / 101 Tunnel"| SRV_B
    SYNC_A <-->|"Manifest + Pull"| SYNC_B
```

### Network Protocol (port `48910`)

| Channel / Endpoint | Purpose |
|---|---|
| `UDP 48910` (broadcast / multicast `239.255.77.77` / unicast) | JSON beacon `{proto:"lfs1", node:{id,name,port,version}, rev, bye?}` every 3 s and on every change |
| `GET /api/v1/hello` | Reachability probe and quick handshake |
| `GET /api/v1/index` | Node share listing (gzip + `ETag` / `304`) |
| `POST /api/v1/notify` | Immediate push of updates, share index, and activity events to online peers |
| `GET /api/v1/tree/{id}` | Recursive directory listing of a shared folder |
| `GET /api/v1/file/{id}?p=<rel>` | File download with `Range` (`206 Partial Content`) and selective gzip |
| `GET /api/v1/tunnel?id=<node>` | `101 Switching Protocols` upgrade to a reverse tunnel for peers with blocked inbound traffic |
| `GET/POST /api/v1/sync/{sid}/*` | Manifest exchange, file pull, join/leave, and notifications for synced folders |

For deeper technical details (currently documented in Italian):
- [ARCHITECTURE.md](ARCHITECTURE.md) — backend/frontend modules, reverse tunnels, and sync engine
- [SPEC.md](SPEC.md) — functional specs, parameters, and security requirements
- [PROGRESS.md](PROGRESS.md) — version history and backlog
- [MISTAKES.md](MISTAKES.md) — real-world issues solved and lessons learned

---

## Troubleshooting ("PCs don't see each other")

1. **Check the firewall** on *both* PCs under **Network › PCs & Diagnostics… → Firewall**: the status should be green / properly configured.
2. **Inspect diagnostics** (**Network › PCs & Diagnostics…**): verify that both PCs are on the same LAN subnet and that beacons are being sent/received.
3. **Add the PC by IP**: if the router or Wi-Fi blocks UDP broadcast, enter the other PC's IP in **Add a PC manually** (one side is enough; if one PC blocks inbound connections, add the other PC *from the blocked PC* so it can open a reverse tunnel).
4. **Active VPN clients**: some VPN clients drop all local LAN traffic while connected. Disconnect the VPN temporarily or enable local LAN access / split tunneling in the VPN settings.
5. **Managed networks (GPO)**: if Group Policy prevents creating local Windows Firewall rules, a network administrator must allow port `48910` (TCP/UDP) on the local subnet.

---

## Development & Building

### Prerequisites

- **Windows 10 / 11** with **Microsoft Edge WebView2 Runtime** (preinstalled on Windows 11 and up-to-date Windows 10)
- **Node.js 18+**
- **Rust** (`x86_64-pc-windows-gnu` or `x86_64-pc-windows-msvc` toolchain)

### Main Commands

```bash
# Install frontend dependencies
npm install

# Preview UI in browser with mock data (http://localhost:1420)
npm run dev

# Run the full desktop app in dev mode
npm run app:dev

# Run the Rust test suite (unit tests + real two-node e2e tests)
npm test

# Build release executable and assemble portable package + zip in dist-portable/
npm run app:build
```

> **Note (Windows GNU / cloud-synced folders):** if you clone the repository inside a cloud-synced folder or a path containing spaces/dashes, set `CARGO_TARGET_DIR` to a short local directory (e.g. `C:\cargo-target\lan-file-share`) before building.

### Optional Environment Variables

See also [.env.example](.env.example) (useful for development or running multiple nodes on the same PC):

| Variable | Description | Default |
|---|---|---|
| `LFS_PORT` | HTTP API TCP port (UDP discovery always uses `48910`) | `48910` |
| `LFS_DATA_DIR` | Directory for SQLite database and log files | Next to the exe (or `%LOCALAPPDATA%\LanFileShare`) |
| `RUST_LOG` | Backend log level (`debug`, `info`, `warn`, `error`) | `info` |

---

## Contributing

Issues, bug reports, and Pull Requests are welcome!  
Before opening a PR, please make sure:
- `npm test` passes completely (including end-to-end tests);
- `npm run build` succeeds without errors.

## License

Distributed under the **MIT** License. See [LICENSE](LICENSE) for details.
