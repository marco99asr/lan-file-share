// Single reactive store. The backend pushes `lfs://changed` (debounced) and
// `lfs://transfer` events; the UI never busy-polls. A slow safety refresh
// (15 s) covers the theoretical case of a missed event.

import { reactive, computed, shallowRef } from 'vue'
import { call, listen, onFileDrop, pickFiles, pickFolder, isTauri } from './api'
import { compareNames, formatSize } from './format'
import { fileType } from './fileTypes'

export const state = reactive({
  ready: false,
  node: null,
  peers: [],
  manualPeers: [],
  events: [],
  syncs: [],
  localIps: [],
  transfers: {},
  firewall: null,
  diag: null,
  now: Date.now(),
  dragging: false,

  view: {
    mode: localStorage.getItem('lfs.view') || 'list',
    sort: { key: 'name', dir: 1 },
    search: '',
    host: 'all', // 'all' | node id
    location: null, // { owner, id, name, path, isLocal, ownerName }
  },
  selection: new Set(),
  anchor: null,
  tree: { key: null, loading: false, error: null },
  toasts: [],
  dialog: null, // { kind: 'prompt'|'confirm', ... , resolve }
  networkOpen: false,
  logOpen: false,
  aboutOpen: false,
  transfersOpen: true,
})

// Large arrays live in shallow refs: replaced wholesale on every snapshot,
// so Vue does not deep-proxy thousands of rows.
export const files = shallowRef([])
export const treeEntries = shallowRef([])

// ------------------------------------------------------------------ toasts

let toastSeq = 0
export function toast(message, kind = 'info', timeout = 4200) {
  const id = ++toastSeq
  state.toasts.push({ id, message: String(message), kind })
  if (timeout) setTimeout(() => dismissToast(id), timeout)
}
export function dismissToast(id) {
  const i = state.toasts.findIndex((t) => t.id === id)
  if (i >= 0) state.toasts.splice(i, 1)
}

async function guarded(fn, okMsg) {
  try {
    const r = await fn()
    if (okMsg) toast(okMsg, 'ok')
    return r
  } catch (e) {
    toast(e?.message || e, 'error', 7000)
    return undefined
  }
}

// ----------------------------------------------------------------- dialogs

export function askText({ title, label, value = '', confirm = 'OK', select }) {
  return new Promise((resolve) => {
    state.dialog = { kind: 'prompt', title, label, value, confirm, select, resolve }
  })
}
/** Several options, each with a short explanation. Resolves to the chosen value or null. */
export function askChoice({ title, message, choices }) {
  return new Promise((resolve) => {
    state.dialog = { kind: 'choice', title, message, choices, resolve }
  })
}
export function askConfirm({ title, message, confirm = 'Conferma', danger = false }) {
  return new Promise((resolve) => {
    state.dialog = { kind: 'confirm', title, message, confirm, danger, resolve }
  })
}
export function closeDialog(result) {
  const d = state.dialog
  state.dialog = null
  d?.resolve(result)
}

// ---------------------------------------------------------------- refresh

let refreshing = false
let pending = false
export async function refresh() {
  if (refreshing) {
    pending = true
    return
  }
  refreshing = true
  try {
    const snap = await call('get_snapshot')
    state.node = snap.node
    state.peers = snap.peers
    state.manualPeers = snap.manual_peers
    state.events = snap.events
    state.syncs = snap.syncs || []
    state.localIps = snap.local_ips || []
    files.value = snap.files
    pruneSelection()
    // Leave a folder whose owner went away.
    const loc = state.view.location
    if (loc) {
      const share = snap.files.find((f) => f.owner_id === loc.owner && f.id === loc.id)
      if (!share) {
        state.view.location = null
        toast(`"${loc.name}" non è più disponibile`, 'warn')
      } else {
        // Folder content changed on the owner side → reload the open tree.
        const sig = `${share.size}:${share.mtime}:${share.files}`
        if (loc.sig && loc.sig !== sig) loadTree(true)
        loc.sig = sig
      }
    }
    state.ready = true
  } catch (e) {
    console.error(e)
  } finally {
    refreshing = false
    if (pending) {
      pending = false
      refresh()
    }
  }
}

export async function refreshDiagnostics() {
  state.diag = await call('get_diagnostics').catch(() => null)
}

export async function refreshFirewall() {
  state.firewall = await call('firewall_status').catch(() => null)
}

export async function init() {
  await refresh()
  const list = await call('list_transfers').catch(() => [])
  for (const t of list) state.transfers[t.id] = t
  await listen('lfs://changed', () => refresh())
  await listen('lfs://transfer', (t) => {
    const prev = state.transfers[t.id]
    state.transfers[t.id] = t
    if (prev?.state === 'running' && t.state === 'done') toast(`Download completato: ${t.name}`, 'ok')
    if (prev?.state === 'running' && t.state === 'error') toast(`Download fallito: ${t.name} — ${t.error}`, 'error', 9000)
  })
  await onFileDrop({
    enter: () => (state.dragging = true),
    leave: () => (state.dragging = false),
    drop: (paths) => {
      state.dragging = false
      sharePaths(paths)
    },
  })
  setInterval(() => (state.now = Date.now()), 20_000)
  setInterval(refresh, 15_000)
  refreshDiagnostics()
  refreshFirewall()
}

// --------------------------------------------------------------- derived

export const onlinePeers = computed(() => state.peers.filter((p) => p.online))

export const hosts = computed(() => {
  const counts = new Map()
  for (const f of files.value) counts.set(f.owner_id, (counts.get(f.owner_id) || 0) + 1)
  const list = []
  if (state.node) list.push({ id: state.node.id, name: state.node.name, local: true, online: true, count: counts.get(state.node.id) || 0 })
  for (const p of state.peers) list.push({ id: p.id, name: p.name, local: false, online: p.online, count: counts.get(p.id) || 0, peer: p })
  return list
})

export const recentFiles = computed(() =>
  [...files.value].sort((a, b) => b.shared_at - a.shared_at).slice(0, 40),
)

/** Row colour: sync folder, sync folder downloaded once, plain share. */
function tintOf(f) {
  if (f.sync && f.snapshot && !f.synced) return 'snap'
  return f.sync ? 'sync' : 'share'
}

/** Rows shown in the main view (root shares or folder contents). */
export const rows = computed(() => {
  const v = state.view
  const q = v.search.trim().toLowerCase()
  let list
  if (!v.location) {
    list = files.value
      .filter((f) => v.host === 'all' || f.owner_id === v.host)
      .map((f) => ({
        key: f.key,
        name: f.name,
        kind: f.kind,
        size: f.size,
        mtime: f.mtime,
        owner: f.owner_id,
        ownerName: f.owner_name,
        isLocal: f.is_local,
        missing: f.missing,
        files: f.files,
        id: f.id,
        rel: null,
        root: true,
        path: f.path,
        sync: f.sync,
        synced: f.synced,
        snapshot: f.snapshot,
        tint: tintOf(f),
      }))
  } else {
    const loc = v.location
    const prefix = loc.path ? loc.path + '/' : ''
    // Folder contents take the colour of the shared folder they belong to.
    const share = files.value.find((f) => f.owner_id === loc.owner && f.id === loc.id)
    const tint = share ? tintOf(share) : 'share'
    list = []
    for (const e of treeEntries.value) {
      if (!e.path.startsWith(prefix)) continue
      const rest = e.path.slice(prefix.length)
      // Searching inside a folder looks recursively; otherwise direct children.
      if (!q && rest.includes('/')) continue
      const name = q ? rest : rest
      list.push({
        key: `${loc.owner}:${loc.id}:${e.path}`,
        name,
        kind: e.dir ? 'dir' : 'file',
        size: e.dir ? null : e.size,
        mtime: e.mtime,
        owner: loc.owner,
        ownerName: loc.ownerName,
        isLocal: loc.isLocal,
        missing: false,
        files: 0,
        id: loc.id,
        rel: e.path,
        root: false,
        tint,
      })
    }
  }
  if (q) list = list.filter((r) => r.name.toLowerCase().includes(q))
  for (const r of list) r.type = fileType(r.name, r.kind)
  const { key, dir } = v.sort
  const cmp = {
    name: (a, b) => compareNames(a.name, b.name),
    owner: (a, b) => compareNames(a.ownerName, b.ownerName) || compareNames(a.name, b.name),
    size: (a, b) => (a.size ?? -1) - (b.size ?? -1),
    mtime: (a, b) => a.mtime - b.mtime,
    type: (a, b) => compareNames(a.type.label, b.type.label) || compareNames(a.name, b.name),
  }[key]
  list.sort((a, b) => {
    if (a.kind !== b.kind) return a.kind === 'dir' ? -1 : 1 // folders first, always
    return cmp(a, b) * dir
  })
  return list
})

export const selectedRows = computed(() => rows.value.filter((r) => state.selection.has(r.key)))

export const transfersList = computed(() =>
  Object.values(state.transfers).sort((a, b) => b.started - a.started),
)
export const activeTransfers = computed(() => transfersList.value.filter((t) => t.state === 'running'))

export const stats = computed(() => {
  let size = 0
  for (const r of rows.value) size += r.size || 0
  return { count: rows.value.length, size: formatSize(size) }
})

// -------------------------------------------------------------- selection

function pruneSelection() {
  if (!state.selection.size) return
  const keys = new Set(rows.value.map((r) => r.key))
  for (const k of [...state.selection]) if (!keys.has(k)) state.selection.delete(k)
}

export function select(row, e) {
  const sel = state.selection
  if (e?.shiftKey && state.anchor) {
    const list = rows.value
    const a = list.findIndex((r) => r.key === state.anchor)
    const b = list.findIndex((r) => r.key === row.key)
    if (a >= 0 && b >= 0) {
      if (!e.ctrlKey) sel.clear()
      const [from, to] = a < b ? [a, b] : [b, a]
      for (let i = from; i <= to; i++) sel.add(list[i].key)
      return
    }
  }
  if (e?.ctrlKey || e?.metaKey) {
    sel.has(row.key) ? sel.delete(row.key) : sel.add(row.key)
  } else {
    sel.clear()
    sel.add(row.key)
  }
  state.anchor = row.key
}

export function selectAll() {
  for (const r of rows.value) state.selection.add(r.key)
}

export function clearSelection() {
  state.selection.clear()
}

// ------------------------------------------------------------- navigation

export function setHost(id) {
  state.view.host = id
  state.view.location = null
  clearSelection()
}

export async function enterFolder(row) {
  const v = state.view
  if (row.root) {
    v.location = { owner: row.owner, id: row.id, name: row.name, path: '', isLocal: row.isLocal, ownerName: row.ownerName }
    clearSelection()
    v.search = ''
    await loadTree()
  } else {
    v.location = { ...v.location, path: row.rel }
    clearSelection()
    v.search = ''
  }
}

export async function loadTree(force = false) {
  const loc = state.view.location
  if (!loc) return
  const key = `${loc.owner}:${loc.id}`
  if (!force && state.tree.key === key) return
  state.tree.loading = true
  state.tree.error = null
  state.tree.key = key
  treeEntries.value = []
  try {
    treeEntries.value = await call('browse', { owner: loc.owner, id: loc.id })
  } catch (e) {
    state.tree.error = String(e)
    state.tree.key = null
  } finally {
    state.tree.loading = false
  }
}

export function goTo(depth) {
  // depth: -1 = root, 0 = share root, n = n-th sub-folder
  const v = state.view
  clearSelection()
  if (depth < 0 || !v.location) {
    v.location = null
    return
  }
  const parts = v.location.path ? v.location.path.split('/') : []
  v.location = { ...v.location, path: parts.slice(0, depth).join('/') }
}

export function goUp() {
  const loc = state.view.location
  if (!loc) return
  if (!loc.path) return goTo(-1)
  goTo(loc.path.split('/').length - 1)
}

export const breadcrumb = computed(() => {
  const loc = state.view.location
  if (!loc) return []
  const parts = loc.path ? loc.path.split('/') : []
  return [{ name: loc.name, depth: 0 }, ...parts.map((name, i) => ({ name, depth: i + 1 }))]
})

// ---------------------------------------------------------------- actions

export async function sharePaths(paths) {
  if (!paths?.length) return
  const r = await guarded(() => call('share_paths', { paths }))
  if (!r) return
  if (r.added) toast(r.added === 1 ? 'Elemento condiviso sulla rete' : `${r.added} elementi condivisi sulla rete`, 'ok')
  for (const e of r.errors.slice(0, 3)) toast(e, 'error', 8000)
  if (!r.added && !r.errors.length) toast('Già condiviso', 'info')
}

export async function shareFiles() {
  if (!isTauri) return toast('Il selettore file richiede l\'app desktop', 'warn')
  sharePaths(await pickFiles())
}

export async function shareFolder() {
  if (!isTauri) return toast('Il selettore cartelle richiede l\'app desktop', 'warn')
  sharePaths(await pickFiles({ directory: true }))
}

export async function openRow(row) {
  if (row.kind === 'dir') return enterFolder(row)
  if (row.isLocal) {
    return guarded(() => call('open_local', { id: row.id, rel: row.rel }))
  }
  return download(row, { open: true })
}

/** A remote sync folder this PC does not sync: downloading it means choosing. */
const isSyncOffer = (row) => row.root && !row.isLocal && row.kind === 'dir' && row.sync && !row.synced

export async function download(row, { open = false, ask = false } = {}) {
  if (row.isLocal) return reveal(row)
  if (isSyncOffer(row)) return syncOrDownload(row, { ask })
  let destDir = null
  if (ask) {
    destDir = await pickFolder()
    if (!destDir) return
  }
  const id = await guarded(() =>
    call('download', {
      owner: row.owner,
      id: row.id,
      rel: row.rel,
      relIsDir: !!row.rel && row.kind === 'dir',
      destDir,
      open,
    }),
  )
  if (id) state.transfersOpen = true
}

export async function downloadSelected(ask = false) {
  const list = selectedRows.value.filter((r) => !r.isLocal)
  if (!list.length) return
  let destDir = null
  if (ask) {
    destDir = await pickFolder()
    if (!destDir) return
  }
  for (const row of list) {
    if (isSyncOffer(row)) {
      await syncOrDownload(row, { destDir })
      continue
    }
    await guarded(() =>
      call('download', { owner: row.owner, id: row.id, rel: row.rel, relIsDir: !!row.rel && row.kind === 'dir', destDir, open: false }),
    )
  }
  state.transfersOpen = true
}

export function reveal(row) {
  return guarded(() => call('open_local', { id: row.id, rel: row.rel, reveal: true }))
}

export async function renameRow(row) {
  if (!row.isLocal || !row.root) return
  const dot = row.kind === 'file' ? row.name.lastIndexOf('.') : -1
  const name = await askText({
    title: 'Rinomina',
    label: 'Il file verrà rinominato anche sul disco.',
    value: row.name,
    confirm: 'Rinomina',
    select: dot > 0 ? [0, dot] : null,
  })
  if (!name || name === row.name) return
  await guarded(() => call('rename_share', { id: row.id, newName: name }), 'Rinominato')
}

export async function unshareRows(list) {
  const own = list.filter((r) => r.isLocal && r.root)
  if (!own.length) return
  const ok = await askConfirm({
    title: 'Rimuovi dalla condivisione',
    message:
      own.length === 1
        ? `"${own[0].name}" non sarà più visibile agli altri PC. Il file originale resta sul disco.`
        : `${own.length} elementi non saranno più visibili agli altri PC. I file originali restano sul disco.`,
    confirm: 'Rimuovi',
    danger: true,
  })
  if (!ok) return
  await guarded(() => call('remove_shares', { ids: own.map((r) => r.id) }), 'Rimosso dalla condivisione')
  clearSelection()
}

// ------------------------------------------------------------ share & sync

export async function shareAndSync() {
  if (!isTauri) return toast('Il selettore cartelle richiede l\'app desktop', 'warn')
  const dir = await pickFolder('Scegli la cartella da condividere e sincronizzare')
  if (!dir) return
  await guarded(() => call('share_and_sync', { path: dir }), 'Cartella condivisa e sincronizzata: chi la sincronizza riceverà ogni modifica')
}

export function enableSync(row) {
  if (!row.isLocal || !row.root || row.kind !== 'dir') return
  return guarded(() => call('sync_enable', { id: row.id }), `Sincronizzazione attivata su "${row.name}"`)
}

/**
 * Subscribe to a remote sync folder. Default: a copy in the download folder
 * (reused if a past sync left it there). `existing`: the user picks a folder
 * already on disk, which is merged (the most recent edit of each file wins).
 */
export async function joinSync(row, { existing = false } = {}) {
  let dest = null
  if (existing) {
    if (!isTauri) return toast('Il selettore cartelle richiede l\'app desktop', 'warn')
    dest = await pickFolder(`Scegli la cartella del PC da sincronizzare con "${row.name}"`)
    if (!dest) return
  }
  const root = await guarded(() => call('sync_join', { owner: row.owner, id: row.id, dest, existing }))
  if (root) {
    const how = existing ? 'unita alla cartella' : 'sincronizzata in'
    toast(`"${row.name}" ${how} ${root}: ogni modifica viene scambiata in automatico`, 'ok', 6000)
  }
}

/** Current state only, no updates: the row turns light red. */
export async function downloadOnly(row, { ask = false, destDir = null } = {}) {
  if (ask && !destDir) {
    destDir = await pickFolder()
    if (!destDir) return
  }
  const id = await guarded(() => call('sync_download', { owner: row.owner, id: row.id, destDir }))
  if (id) {
    state.transfersOpen = true
    toast(`"${row.name}" scaricata senza sincronizzazione: le modifiche future non arriveranno`, 'warn', 6000)
  }
}

/** Asks how to get a sync folder: sync it, merge it with a folder, or download it only. */
export async function syncOrDownload(row, { ask = false, destDir = null } = {}) {
  const mode = await askChoice({
    title: `"${row.name}" è una cartella sincronizzata`,
    message: `${row.ownerName} la condivide con sincronizzazione. Come vuoi averla su questo PC?`,
    choices: [
      {
        value: 'sync',
        icon: 'folderSync',
        label: 'Sincronizza',
        hint: 'Scarica la cartella e scambia in automatico ogni modifica, tua e degli altri PC.',
        primary: true,
      },
      {
        value: 'existing',
        icon: 'folder',
        label: 'Sincronizza con una cartella esistente…',
        hint: 'Unisci a una copia che hai già: per ogni file vince la modifica più recente.',
      },
      {
        value: 'download',
        icon: 'download',
        label: 'Scarica soltanto',
        hint: 'Copia lo stato attuale, senza aggiornamenti successivi.',
      },
    ],
  })
  if (mode === 'sync') return joinSync(row)
  if (mode === 'existing') return joinSync(row, { existing: true })
  if (mode === 'download') return downloadOnly(row, { ask, destDir })
}

export async function stopSync({ sid, name, isOwner }) {
  const ok = await askConfirm({
    title: isOwner ? 'Disattiva sincronizzazione' : 'Interrompi sincronizzazione',
    message: isOwner
      ? `"${name}" resterà condivisa in sola lettura e gli altri PC smetteranno di sincronizzarla. I file restano su tutti i dischi.`
      : `Le modifiche a "${name}" non verranno più scambiate con gli altri PC. La copia locale resta sul disco.`,
    confirm: isOwner ? 'Disattiva' : 'Interrompi',
    danger: true,
  })
  if (!ok) return
  await guarded(() => call('sync_stop', { id: sid }), 'Sincronizzazione interrotta')
}

export function openSync(sid) {
  return guarded(() => call('sync_open', { id: sid }))
}

export function cancelTransfer(t) {
  return guarded(() => call('cancel_transfer', { id: t.id }))
}

export async function clearTransfers() {
  await call('clear_transfers').catch(() => {})
  for (const [id, t] of Object.entries(state.transfers)) if (t.state !== 'running') delete state.transfers[id]
}

export function openPath(path, reveal = false) {
  return guarded(() => call('open_path', { path, reveal }))
}

export function openDownloads() {
  return guarded(() => call('open_downloads'))
}

export async function addPeer(addr) {
  return guarded(() => call('add_peer', { addr }), `Peer ${addr} aggiunto`)
}

export function removePeer(addr) {
  return guarded(() => call('remove_peer', { addr }))
}

export function rediscover() {
  call('rediscover')
  toast('Ricerca dei PC sulla rete in corso…', 'info', 2500)
}

export async function configureFirewall() {
  const st = await guarded(() => call('firewall_configure'), 'Firewall configurato')
  if (st) state.firewall = st
  else refreshFirewall()
}

export function setViewMode(mode) {
  state.view.mode = mode
  localStorage.setItem('lfs.view', mode)
}

export function sortBy(key) {
  const s = state.view.sort
  if (s.key === key) s.dir = -s.dir
  else {
    s.key = key
    s.dir = key === 'mtime' || key === 'size' ? -1 : 1
  }
}
