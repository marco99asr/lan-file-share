<script setup>
import { ref, onMounted, onBeforeUnmount, computed } from 'vue'
import Icon from './components/Icon.vue'
import AppSidebar from './components/AppSidebar.vue'
import DeviceBar from './components/DeviceBar.vue'
import Toolbar from './components/Toolbar.vue'
import StatusBanner from './components/StatusBanner.vue'
import FileList from './components/FileList.vue'
import ContextMenu from './components/ContextMenu.vue'
import TransferPanel from './components/TransferPanel.vue'
import DialogHost from './components/DialogHost.vue'
import ToastHost from './components/ToastHost.vue'
import NetworkDialog from './components/NetworkDialog.vue'
import MenuBar from './components/MenuBar.vue'
import LogWindow from './components/LogWindow.vue'
import {
  state, init, rows, selectedRows, select, selectAll, clearSelection, openRow, goUp,
  renameRow, unshareRows, refresh, loadTree, shareFiles, shareFolder, onlinePeers,
} from './lib/store'

const menu = ref(null)
const toolbar = ref(null)
const list = ref(null)

onMounted(() => {
  init()
  window.addEventListener('keydown', onKey)
})
onBeforeUnmount(() => window.removeEventListener('keydown', onKey))

function typing(e) {
  const t = e.target
  return t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.isContentEditable)
}

function moveCursor(delta, e) {
  const r = rows.value
  if (!r.length) return
  let i = r.findIndex((x) => x.key === state.anchor)
  i = i < 0 ? 0 : Math.max(0, Math.min(r.length - 1, i + delta))
  select(r[i], e.shiftKey ? { shiftKey: true } : {})
  if (!e.shiftKey) state.anchor = r[i].key
  list.value?.scrollToIndex(i)
}

function onKey(e) {
  if (state.dialog || state.networkOpen || state.logOpen || state.aboutOpen) return
  if (e.ctrlKey && e.key.toLowerCase() === 'f') {
    e.preventDefault()
    toolbar.value?.focusSearch()
    return
  }
  if (e.key === 'F5') {
    e.preventDefault()
    refresh()
    if (state.view.location) loadTree(true)
    return
  }
  if (typing(e) || menu.value) return
  const sel = selectedRows.value
  const grid = state.view.mode === 'grid'
  switch (e.key) {
    case 'ArrowDown':
      e.preventDefault()
      moveCursor(1, e)
      break
    case 'ArrowUp':
      e.preventDefault()
      moveCursor(-1, e)
      break
    case 'ArrowRight':
      if (grid) moveCursor(1, e)
      break
    case 'ArrowLeft':
      if (grid) moveCursor(-1, e)
      break
    case 'Enter':
      if (sel.length === 1) openRow(sel[0])
      break
    case 'Backspace':
      goUp()
      break
    case 'F2':
      if (sel.length === 1) renameRow(sel[0])
      break
    case 'Delete':
      if (sel.length) unshareRows(sel)
      break
    case 'Escape':
      clearSelection()
      break
    case 'a':
    case 'A':
      if (e.ctrlKey) {
        e.preventDefault()
        selectAll()
      }
      break
  }
}

const empty = computed(() => {
  if (!state.ready) return { icon: 'refresh', title: 'Avvio…', text: '' }
  if (rows.value.length) return null
  if (state.view.location) {
    if (state.tree.loading) return { icon: 'refresh', title: 'Caricamento cartella…', text: '' }
    if (state.tree.error) return { icon: 'alert', title: 'Impossibile aprire la cartella', text: state.tree.error }
    if (state.view.search) return { icon: 'search', title: 'Nessun risultato', text: `Nessun file contiene "${state.view.search}"` }
    return { icon: 'folder', title: 'Cartella vuota', text: '' }
  }
  if (state.view.search) return { icon: 'search', title: 'Nessun risultato', text: `Nessun file condiviso contiene "${state.view.search}"` }
  if (state.view.host === state.node?.id || (state.view.host === 'all' && !onlinePeers.value.length))
    return { icon: 'inbox', title: 'Trascina qui file o cartelle', text: 'Saranno subito visibili a tutti i PC della rete. Nessuna copia: viene condiviso il file originale.', share: true }
  return { icon: 'inbox', title: 'Nessun file condiviso', text: 'Quando qualcuno condivide un file, comparirà qui automaticamente.', share: true }
})
</script>

<template>
  <div class="shell">
  <MenuBar />
  <div class="app">
    <AppSidebar />
    <main class="main">
      <DeviceBar />
      <StatusBanner />
      <Toolbar ref="toolbar" />
      <FileList ref="list" @menu="menu = $event">
        <template #empty>
          <div v-if="empty" class="empty">
            <div class="e-ic" :class="{ spin: empty.icon === 'refresh' }"><Icon :name="empty.icon" :size="30" /></div>
            <h3>{{ empty.title }}</h3>
            <p v-if="empty.text" class="dim">{{ empty.text }}</p>
            <div v-if="empty.share" class="e-actions">
              <button class="btn primary" @click="shareFiles"><Icon name="share" :size="15" /> Condividi file</button>
              <button class="btn" @click="shareFolder"><Icon name="folderPlus" :size="15" /> Condividi cartella</button>
            </div>
          </div>
        </template>
      </FileList>
      <TransferPanel />
    </main>

    <ContextMenu v-if="menu" :x="menu.x" :y="menu.y" :row="menu.row" @close="menu = null" />
    <NetworkDialog />
    <LogWindow />
    <DialogHost />
    <ToastHost />

    <transition name="fade">
      <div v-if="state.dragging" class="drop">
        <div class="drop-card">
          <Icon name="share" :size="38" />
          <h2>Rilascia per condividere</h2>
          <p>I file restano dove sono: gli altri PC li scaricano direttamente da qui.</p>
        </div>
      </div>
    </transition>
  </div>
  </div>
</template>

<style scoped>
.shell {
  display: flex;
  flex-direction: column;
  height: 100%;
}
.app {
  display: grid;
  grid-template-columns: 300px 1fr;
  flex: 1;
  min-height: 0;
}
.main {
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
}
.empty {
  position: absolute;
  inset: 0;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 4px;
  padding: 40px;
  text-align: center;
  pointer-events: none;
}
.empty > * {
  pointer-events: auto;
}
.e-ic {
  width: 68px;
  height: 68px;
  margin-bottom: 10px;
  border-radius: 20px;
  display: grid;
  place-items: center;
  color: var(--accent);
  background: var(--accent-soft);
  border: 1px dashed color-mix(in srgb, var(--accent) 45%, transparent);
}
.e-ic.spin :deep(svg) {
  animation: spin 1s linear infinite;
}
@keyframes spin {
  to {
    transform: rotate(360deg);
  }
}
.empty h3 {
  margin: 0;
  font-family: var(--font-display);
  font-size: 17px;
  font-weight: 650;
}
.empty p {
  margin: 4px 0 0;
  max-width: 420px;
  line-height: 1.5;
}
.e-actions {
  display: flex;
  gap: 8px;
  margin-top: 16px;
}
.drop {
  position: fixed;
  inset: 0;
  z-index: 80;
  display: grid;
  place-items: center;
  padding: 24px;
  background: rgba(10, 14, 24, 0.6);
  backdrop-filter: blur(6px);
  pointer-events: none;
}
.drop-card {
  width: 100%;
  height: 100%;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  border-radius: 22px;
  border: 2px dashed var(--accent);
  background: color-mix(in srgb, var(--accent) 8%, transparent);
  color: var(--accent);
}
.drop-card h2 {
  margin: 8px 0 0;
  font-family: var(--font-display);
  color: var(--text);
}
.drop-card p {
  margin: 0;
  color: var(--text-2);
}
@media (max-width: 1100px) {
  .app {
    grid-template-columns: 260px 1fr;
  }
}
</style>
