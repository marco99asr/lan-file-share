// Bridge to the Rust backend. In a plain browser (`npm run dev` without
// Tauri) a realistic mock is used so the UI can be designed and previewed.

export const isTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window

let core = null
let eventApi = null
async function tauri() {
  if (!core) {
    core = await import('@tauri-apps/api/core')
    eventApi = await import('@tauri-apps/api/event')
  }
  return { core, eventApi }
}

export async function call(cmd, args = {}) {
  if (!isTauri) return mock(cmd, args)
  const { core } = await tauri()
  return core.invoke(cmd, args)
}

export async function listen(event, handler) {
  if (!isTauri) return () => {}
  const { eventApi } = await tauri()
  return eventApi.listen(event, (e) => handler(e.payload))
}

export async function onFileDrop(handlers) {
  if (!isTauri) return () => {}
  const { getCurrentWebview } = await import('@tauri-apps/api/webview')
  return getCurrentWebview().onDragDropEvent((event) => {
    const p = event.payload
    if (p.type === 'enter' || p.type === 'over') handlers.enter?.()
    else if (p.type === 'leave') handlers.leave?.()
    else if (p.type === 'drop') handlers.drop?.(p.paths || [])
  })
}

export async function pickFiles({ directory = false } = {}) {
  if (!isTauri) return null
  const { open } = await import('@tauri-apps/plugin-dialog')
  const sel = await open({ multiple: !directory, directory, title: directory ? 'Scegli una cartella' : 'Scegli i file da condividere' })
  if (!sel) return null
  return Array.isArray(sel) ? sel : [sel]
}

export async function pickFolder(title = 'Scegli la cartella di destinazione') {
  if (!isTauri) return null
  const { open } = await import('@tauri-apps/plugin-dialog')
  const sel = await open({ directory: true, multiple: false, title })
  return sel || null
}

// --------------------------------------------------------------------- mock

const now = Date.now()
const secs = Math.floor(now / 1000)
const MOCK = {
  node: { id: 'local', name: 'PC-ALFA', port: 48910, version: '2.5.0' },
  rev: 1,
  manual_peers: ['10.0.0.42'],
  local_ips: ['192.168.1.10 (Ethernet)', '172.24.16.1 (vEthernet (WSL))'],
  peers: [
    { id: 'p1', name: 'PC-BETA', addr: '192.168.1.24', port: 48910, online: true, seen_ago_ms: 800, files: 4, manual: false, version: '2.5.0', error: null, reverse: false },
    { id: 'p2', name: 'NB-DEV-03', addr: '192.168.1.57', port: 48910, online: true, seen_ago_ms: 1200, files: 3, manual: false, version: '2.5.0', error: null, reverse: true },
    { id: 'p3', name: 'WS-LAB', addr: '10.0.0.42', port: 48910, online: false, seen_ago_ms: 600000, files: 0, manual: true, version: '2.5.0', error: 'timeout (firewall o host irraggiungibile)' },
  ],
  files: [
    f('local', 'PC-ALFA', true, 'Report trimestrale Q4.pdf', 'file', 4_812_331, 3600),
    { ...f('local', 'PC-ALFA', true, 'Progetto Alpha', 'dir', 1_284_112_000, 7200, 1243), sync: true, synced: true },
    f('local', 'PC-ALFA', true, 'budget-2027.xlsx', 'file', 288_120, 600),
    f('p1', 'PC-BETA', false, 'Presentazione.pptx', 'file', 18_402_000, 300),
    f('p1', 'PC-BETA', false, 'Foto evento', 'dir', 2_402_000_000, 9000, 312),
    { ...f('p1', 'PC-BETA', false, 'Documenti condivisi', 'dir', 48_200_000, 1200, 57), sync: true, synced: true },
    { ...f('p2', 'NB-DEV-03', false, 'Manuali tecnici', 'dir', 310_000_000, 7000, 140), sync: true },
    { ...f('p2', 'NB-DEV-03', false, 'Archivio risorse', 'dir', 12_400_000, 5000, 18), sync: true, snapshot: true },
    f('p1', 'PC-BETA', false, 'note_riunione.docx', 'file', 92_331, 86400),
    f('p1', 'PC-BETA', false, 'demo.mp4', 'file', 734_003_200, 40000),
    f('p2', 'NB-DEV-03', false, 'setup-tool.exe', 'file', 52_428_800, 5000),
    f('p2', 'NB-DEV-03', false, 'export_dati.csv', 'file', 9_812_000, 120),
    f('p2', 'NB-DEV-03', false, 'backup_archivio.zip', 'file', 1_073_741_824, 200000),
  ],
  syncs: [
    {
      sid: 's1', name: 'Documenti condivisi', owner_id: 'p1', owner_name: 'PC-BETA', is_owner: false,
      root: 'C:\\Users\\user\\Downloads\\LAN File Share\\Documenti condivisi',
      members: [{ id: 'p1', name: 'PC-BETA', online: true }, { id: 'p2', name: 'NB-DEV-03', online: true }],
      state: 'idle', error: null, files: 57, size: 48_200_000, last_sync: now - 4000, conflicts: 1,
    },
    {
      sid: 's2', name: 'Progetto Alpha', owner_id: 'local', owner_name: 'PC-ALFA', is_owner: true,
      root: 'C:\\Users\\user\\Documenti\\Progetto Alpha',
      members: [{ id: 'p3', name: 'WS-LAB', online: false }],
      state: 'waiting', error: null, files: 1243, size: 1_284_112_000, last_sync: null, conflicts: 0,
    },
  ],
  events: [
    ev('SYNC', 'PC-ALFA', 'ha ricevuto 3 modifiche di "Documenti condivisi" da PC-BETA', 60),
    ev('CONFLICT', 'PC-ALFA', 'conflitto su "budget.xlsx" (Documenti condivisi): la versione di questo PC è stata salvata come "budget (conflitto PC-ALFA).xlsx"', 90),
    ev('SHARE', 'NB-DEV-03', 'ha condiviso "export_dati.csv"', 120),
    ev('DOWNLOAD', 'PC-ALFA', 'ha scaricato "Presentazione.pptx" da PC-BETA', 240),
    ev('SHARE', 'PC-BETA', 'ha condiviso "Presentazione.pptx"', 300),
    ev('RENAME', 'PC-ALFA', 'ha rinominato "budget.xlsx" in "budget-2027.xlsx"', 600),
    ev('JOIN', 'NB-DEV-03', 'è online (192.168.1.57)', 900),
    ev('UNSHARE', 'PC-BETA', 'ha rimosso dalla condivisione "vecchio.zip"', 1800),
    ev('LEAVE', 'WS-LAB', 'non risponde più', 3600),
  ],
}

function f(owner, ownerName, local, name, kind, size, ago, files = 0) {
  const id = Math.random().toString(16).slice(2)
  return {
    key: `${owner}:${id}`, id, owner_id: owner, owner_name: ownerName, is_local: local, name, kind, size,
    mtime: secs - ago - 5000, shared_at: now - ago * 1000, files, missing: false, sync: false, synced: false, snapshot: false,
    path: local ? `C:\\Users\\user\\Documenti\\${name}` : null,
  }
}
function ev(kind, host, message, ago) {
  return { id: Math.random().toString(16).slice(2), ts: now - ago * 1000, kind, host, message }
}

const MOCK_TRANSFERS = [
  { id: 't1', name: 'demo.mp4', peer: 'PC-BETA', kind: 'file', total: 734_003_200, done: 412_000_000, files_total: 1, files_done: 0, state: 'running', speed: 96_000_000, error: null, dest: null, started: now - 5000, finished: null, compressed: false },
  { id: 't2', name: 'export_dati.csv', peer: 'NB-DEV-03', kind: 'file', total: 9_812_000, done: 9_812_000, files_total: 1, files_done: 1, state: 'done', speed: 0, error: null, dest: 'C:\\Users\\user\\Downloads\\LAN File Share\\export_dati.csv', started: now - 60000, finished: now - 58000, compressed: true },
]

function mockTree() {
  const out = [
    { path: 'docs', size: 0, mtime: secs - 9000, dir: true },
    { path: 'docs/specifiche.pdf', size: 1_200_000, mtime: secs - 9000, dir: false },
    { path: 'docs/note.md', size: 12_000, mtime: secs - 8000, dir: false },
    { path: 'src', size: 0, mtime: secs - 7000, dir: true },
  ]
  for (let i = 0; i < 40; i++) out.push({ path: `src/modulo_${i}.rs`, size: 4000 + i * 311, mtime: secs - i * 60, dir: false })
  out.push({ path: 'README.txt', size: 2048, mtime: secs - 100, dir: false })
  return out
}

async function mock(cmd) {
  await new Promise((r) => setTimeout(r, 60))
  switch (cmd) {
    case 'get_snapshot':
      return structuredClone(MOCK)
    case 'list_transfers':
      return structuredClone(MOCK_TRANSFERS)
    case 'browse':
      return mockTree()
    case 'get_diagnostics':
      return {
        tcp_listening: true, tcp_error: null, udp_listening: true, udp_error: null,
        interfaces: ['192.168.1.10 (Ethernet)', '172.24.16.1 (vEthernet (WSL))'],
        beacons_sent: 1284, beacons_received: 803, last_beacon_from: 'PC-BETA (192.168.1.24)',
        data_dir: 'C:\\Tools\\LanFileShare', download_dir: 'C:\\Users\\user\\Downloads\\LAN File Share',
      }
    case 'firewall_status':
      return {
        supported: true, tcp: false, udp: false, app: false, block: 1, ok: false, error: null,
        profiles: [{ name: 'Rete locale', alias: 'Ethernet', category: 'Public' }], enabled: ['Domain', 'Private', 'Public'],
      }
    case 'read_log':
      return {
        path: 'C:\\Tools\\LanFileShare\\lan-file-share.log',
        truncated: false,
        text: [
          '[2026-12-15T20:06:43Z INFO  lan_file_share] LAN File Share 2.5.0 — node PC-ALFA (00000001)',
          '[2026-12-15T20:06:44Z INFO  lan_file_share::server] HTTP API listening on 0.0.0.0:48910',
          '[2026-12-15T20:06:44Z INFO  lan_file_share::discovery] interfacce: 192.168.1.10/24 Ethernet (LAN); 10.200.0.2/32 wg0 (VPN, non usata per la ricerca)',
          '[2026-12-15T20:06:47Z INFO  lan_file_share::core] PC-BETA è online (192.168.1.24)',
          '[2026-12-15T20:07:02Z WARN  lan_file_share::sync] sync "Documenti condivisi": errore: PC-BETA non raggiungibile',
          '[2026-12-15T20:07:09Z INFO  lan_file_share::sync] sync ab12: Documenti condivisi/dati.xlsx from PC-BETA: take vv={"b": 3} size=48211',
          '[2026-12-15T20:07:10Z ERROR lan_file_share::transfer] download interrotto: connessione chiusa',
        ].join('\n') + '\n',
      }
    case 'share_paths':
      return { added: 0, errors: [] }
    case 'download':
      return 'mock'
    case 'add_peer':
      throw 'Anteprima browser: funzione disponibile solo nell\'app desktop'
    case 'firewall_configure':
      throw 'Anteprima browser: funzione disponibile solo nell\'app desktop'
    default:
      return null
  }
}
