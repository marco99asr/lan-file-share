<script setup>
// Classic desktop menu bar (File, Modifica, Visualizza, Rete, Info).
// Click opens a menu, hovering moves between open menus, Esc / click
// outside closes, Alt+letter opens the menu with that underlined letter.
import { ref, computed, onMounted, onBeforeUnmount } from 'vue'
import Icon from './Icon.vue'
import { call } from '../lib/api'
import {
  state, selectedRows, selectAll, clearSelection, renameRow, unshareRows, refresh, loadTree, shareFiles, shareFolder,
  shareAndSync, downloadSelected, openDownloads, setViewMode, sortBy, rediscover, configureFirewall, openPath,
  refreshDiagnostics,
} from '../lib/store'

const open = ref(null)
const bar = ref(null)

function reload() {
  refresh()
  if (state.view.location) loadTree(true)
}

async function openDataDir() {
  if (!state.diag) await refreshDiagnostics()
  if (state.diag?.data_dir) openPath(state.diag.data_dir)
}

const sortKey = computed(() => state.view.sort.key)
const sel = computed(() => selectedRows.value)

const menus = computed(() => [
  {
    id: 'file', label: 'File', key: 'f',
    items: [
      { label: 'Condividi file…', icon: 'share', run: shareFiles },
      { label: 'Condividi cartella…', icon: 'folderPlus', run: shareFolder },
      { label: 'Condividi e sincronizza cartella…', icon: 'folderSync', run: shareAndSync },
      { sep: true },
      { label: 'Scarica selezionati', icon: 'download', run: () => downloadSelected(false), disabled: !sel.value.length },
      { label: 'Scarica selezionati in…', run: () => downloadSelected(true), disabled: !sel.value.length },
      { label: 'Apri cartella download', icon: 'folder', run: openDownloads },
      { sep: true },
      { label: 'Esci', icon: 'x', run: () => call('quit_app') },
    ],
  },
  {
    id: 'edit', label: 'Modifica', key: 'm',
    items: [
      { label: 'Seleziona tutto', shortcut: 'Ctrl+A', run: selectAll },
      { label: 'Deseleziona', shortcut: 'Esc', run: clearSelection, disabled: !sel.value.length },
      { sep: true },
      { label: 'Rinomina', icon: 'rename', shortcut: 'F2', run: () => renameRow(sel.value[0]), disabled: sel.value.length !== 1 },
      { label: 'Rimuovi condivisione', icon: 'unshare', shortcut: 'Canc', run: () => unshareRows(sel.value), disabled: !sel.value.length },
    ],
  },
  {
    id: 'view', label: 'Visualizza', key: 'v',
    items: [
      { label: 'Elenco', icon: 'list', run: () => setViewMode('list'), checked: state.view.mode === 'list' },
      { label: 'Icone', icon: 'grid', run: () => setViewMode('grid'), checked: state.view.mode === 'grid' },
      { sep: true },
      { label: 'Ordina per nome', run: () => sortBy('name'), checked: sortKey.value === 'name' },
      { label: 'Ordina per dimensione', run: () => sortBy('size'), checked: sortKey.value === 'size' },
      { label: 'Ordina per data', run: () => sortBy('mtime'), checked: sortKey.value === 'mtime' },
      { sep: true },
      { label: 'Pannello trasferimenti', icon: 'transfer', run: () => (state.transfersOpen = !state.transfersOpen), checked: state.transfersOpen },
      { label: 'Aggiorna', icon: 'refresh', shortcut: 'F5', run: reload },
    ],
  },
  {
    id: 'net', label: 'Rete', key: 'r',
    items: [
      { label: 'PC e diagnostica…', icon: 'network', run: () => (state.networkOpen = true) },
      { label: 'Cerca di nuovo i PC', icon: 'refresh', run: rediscover },
      { label: 'Configura firewall…', icon: 'shield', run: configureFirewall },
    ],
  },
  {
    id: 'info', label: 'Info', key: 'i',
    items: [
      { label: 'Log…', icon: 'activity', shortcut: 'Ctrl+L', run: () => (state.logOpen = true) },
      { label: 'Apri cartella dei dati', icon: 'folder', run: openDataDir },
      { sep: true },
      { label: 'Informazioni su LAN File Share', icon: 'info', run: () => (state.aboutOpen = true) },
    ],
  },
])

function toggle(id) {
  open.value = open.value === id ? null : id
}

function hover(id) {
  if (open.value && open.value !== id) open.value = id
}

function run(item) {
  if (item.disabled) return
  open.value = null
  item.run()
}

function onDocDown(e) {
  if (open.value && bar.value && !bar.value.contains(e.target)) open.value = null
}

function onKey(e) {
  if (e.key === 'Escape' && open.value) {
    e.stopPropagation()
    open.value = null
    return
  }
  // Esc closes the log / about windows even when focus is outside them.
  if (e.key === 'Escape' && (state.logOpen || state.aboutOpen) && !state.dialog) {
    e.stopPropagation()
    if (state.aboutOpen) state.aboutOpen = false
    else state.logOpen = false
    return
  }
  if (e.altKey && !e.ctrlKey && !e.shiftKey) {
    const m = menus.value.find((m) => m.key === e.key.toLowerCase())
    if (m) {
      e.preventDefault()
      open.value = m.id
    }
  }
  if (e.ctrlKey && !e.altKey && e.key.toLowerCase() === 'l') {
    e.preventDefault()
    state.logOpen = true
  }
}

onMounted(() => {
  document.addEventListener('mousedown', onDocDown, true)
  window.addEventListener('keydown', onKey, true)
})
onBeforeUnmount(() => {
  document.removeEventListener('mousedown', onDocDown, true)
  window.removeEventListener('keydown', onKey, true)
})

/** "Visualizza" -> ["", "V", "isualizza"] with the accelerator underlined. */
function parts(m) {
  const i = m.label.toLowerCase().indexOf(m.key)
  return i < 0 ? [m.label, '', ''] : [m.label.slice(0, i), m.label[i], m.label.slice(i + 1)]
}
</script>

<template>
  <nav ref="bar" class="menubar">
    <div v-for="m in menus" :key="m.id" class="menu">
      <button class="top" :class="{ on: open === m.id }" @mousedown.prevent="toggle(m.id)" @mouseenter="hover(m.id)">
        {{ parts(m)[0] }}<u>{{ parts(m)[1] }}</u>{{ parts(m)[2] }}
      </button>
      <div v-if="open === m.id" class="drop" role="menu">
        <template v-for="(it, i) in m.items" :key="i">
          <div v-if="it.sep" class="sep" />
          <button v-else class="item" role="menuitem" :disabled="it.disabled" @click="run(it)">
            <span class="ic">
              <Icon v-if="it.checked" name="check" :size="14" />
              <Icon v-else-if="it.icon" :name="it.icon" :size="14" />
            </span>
            <span class="lbl">{{ it.label }}</span>
            <span v-if="it.shortcut" class="sc">{{ it.shortcut }}</span>
          </button>
        </template>
      </div>
    </div>
  </nav>

  <transition name="fade">
    <div v-if="state.aboutOpen" class="about-bg" @mousedown.self="state.aboutOpen = false" @keydown.esc="state.aboutOpen = false">
      <div class="about" tabindex="-1">
        <h2>LAN File Share</h2>
        <p class="dim">Versione {{ state.node?.version || '?' }}</p>
        <p>Condivisione e sincronizzazione di file tra PC della stessa rete locale, senza server e senza copie.</p>
        <p class="dim mono">{{ state.node?.name }} · {{ state.node?.id }}</p>
        <div class="row"><button class="btn primary" autofocus @click="state.aboutOpen = false">OK</button></div>
      </div>
    </div>
  </transition>
</template>

<style scoped>
.menubar {
  display: flex;
  align-items: stretch;
  height: 28px;
  padding: 0 6px;
  background: var(--surface);
  border-bottom: 1px solid var(--border);
  font-size: 13px;
  user-select: none;
  position: relative;
  z-index: 60;
}
.menu {
  position: relative;
}
.top {
  height: 100%;
  padding: 0 10px;
  border: 0;
  border-radius: var(--radius-s);
  background: transparent;
  color: var(--text-2);
  font: inherit;
  cursor: default;
}
.top:hover,
.top.on {
  background: var(--hover);
  color: var(--text);
}
.top u {
  text-decoration: none;
}
.menubar:focus-within .top u,
.top.on u {
  text-decoration: underline;
}
.drop {
  position: absolute;
  top: calc(100% + 2px);
  left: 0;
  min-width: 250px;
  padding: 5px;
  background: var(--surface-2);
  border: 1px solid var(--border-strong);
  border-radius: var(--radius);
  box-shadow: var(--shadow);
  animation: pop 0.12s var(--ease);
}
@keyframes pop {
  from {
    opacity: 0;
    transform: translateY(-4px);
  }
}
.item {
  display: flex;
  align-items: center;
  gap: 10px;
  width: 100%;
  padding: 6px 10px 6px 8px;
  border: 0;
  border-radius: var(--radius-s);
  background: transparent;
  color: var(--text);
  font: inherit;
  text-align: left;
  cursor: default;
}
.item:hover:not(:disabled) {
  background: var(--active);
}
.item:disabled {
  color: var(--text-dim);
  opacity: 0.6;
}
.ic {
  width: 16px;
  display: grid;
  place-items: center;
  color: var(--text-2);
}
.lbl {
  flex: 1;
  white-space: nowrap;
}
.sc {
  color: var(--text-dim);
  font-size: 12px;
  padding-left: 20px;
}
.sep {
  height: 1px;
  margin: 5px 6px;
  background: var(--border);
}
.about-bg {
  position: fixed;
  inset: 0;
  z-index: 70;
  display: grid;
  place-items: center;
  background: rgba(5, 8, 14, 0.5);
  backdrop-filter: blur(2px);
}
.about {
  width: min(420px, 92vw);
  padding: 22px 24px 18px;
  background: var(--surface);
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-l);
  box-shadow: var(--shadow);
  outline: none;
}
.about h2 {
  margin: 0 0 2px;
  font-family: var(--font-display);
  font-size: 18px;
}
.about p {
  margin: 8px 0;
  font-size: 13px;
}
.about .mono {
  font-family: var(--mono);
  font-size: 11.5px;
  user-select: text;
}
.about .row {
  display: flex;
  justify-content: flex-end;
  margin-top: 16px;
}
</style>
