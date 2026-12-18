<script setup>
import { computed, onMounted, onBeforeUnmount, ref, nextTick } from 'vue'
import Icon from './Icon.vue'
import {
  selectedRows, openRow, download, downloadSelected, reveal, renameRow, unshareRows,
  shareFiles, shareFolder, refresh, selectAll, shareAndSync, enableSync, joinSync, stopSync, openSync, downloadOnly,
} from '../lib/store'

const props = defineProps({ x: Number, y: Number, row: Object })
const emit = defineEmits(['close'])
const el = ref(null)
const pos = ref({ left: props.x + 'px', top: props.y + 'px' })

const items = computed(() => {
  const r = props.row
  const sel = selectedRows.value
  if (!r) {
    return [
      { icon: 'share', label: 'Condividi file…', run: shareFiles },
      { icon: 'folderPlus', label: 'Condividi cartella…', run: shareFolder },
      { icon: 'folderSync', label: 'Condividi e sincronizza cartella…', run: shareAndSync },
      { sep: true },
      { icon: 'check', label: 'Seleziona tutto', kbd: 'Ctrl A', run: selectAll },
      { icon: 'refresh', label: 'Aggiorna', kbd: 'F5', run: refresh },
    ]
  }
  if (sel.length > 1) {
    const remote = sel.filter((x) => !x.isLocal)
    const own = sel.filter((x) => x.isLocal && x.root)
    return [
      { icon: 'download', label: `Scarica ${remote.length} elementi`, disabled: !remote.length, run: () => downloadSelected(false) },
      { icon: 'folder', label: 'Scarica in…', disabled: !remote.length, run: () => downloadSelected(true) },
      { sep: true },
      { icon: 'unshare', label: `Rimuovi ${own.length} dalla condivisione`, danger: true, disabled: !own.length, run: () => unshareRows(own) },
    ]
  }
  const list = []
  if (r.kind === 'dir') list.push({ icon: 'folder', label: 'Apri cartella', kbd: 'Invio', run: () => openRow(r), bold: true })
  if (r.isLocal) {
    if (r.kind !== 'dir') list.push({ icon: 'open', label: 'Apri', kbd: 'Invio', run: () => openRow(r), bold: true })
    list.push({ icon: 'reveal', label: 'Mostra in Esplora risorse', run: () => reveal(r) })
  } else {
    if (r.kind !== 'dir') list.push({ icon: 'open', label: 'Apri (scarica e apri)', kbd: 'Invio', run: () => openRow(r), bold: true })
    // A sync folder offers its own choices below instead of a plain download.
    if (!(r.root && r.sync && !r.synced)) {
      list.push({ icon: 'download', label: 'Scarica', run: () => download(r) })
      list.push({ icon: 'folder', label: 'Scarica in…', run: () => download(r, { ask: true }) })
    }
  }
  if (r.root && r.kind === 'dir') {
    const stop = () => stopSync({ sid: r.id, name: r.name, isOwner: r.isLocal })
    if (r.isLocal) {
      list.push({ sep: true })
      if (r.sync) list.push({ icon: 'sync', label: 'Disattiva sincronizzazione', run: stop })
      else list.push({ icon: 'folderSync', label: 'Attiva sincronizzazione', run: () => enableSync(r) })
    } else if (r.synced) {
      list.push({ sep: true })
      list.push({ icon: 'reveal', label: 'Apri copia sincronizzata', run: () => openSync(r.id) })
      list.push({ icon: 'sync', label: 'Interrompi sincronizzazione', danger: true, run: stop })
    } else if (r.sync) {
      list.push({ sep: true })
      list.push({ icon: 'folderSync', label: 'Sincronizza su questo PC', run: () => joinSync(r), bold: true })
      list.push({ icon: 'folder', label: 'Sincronizza con una cartella esistente…', run: () => joinSync(r, { existing: true }) })
      list.push({ icon: 'download', label: 'Scarica soltanto (senza aggiornamenti)', run: () => downloadOnly(r) })
      list.push({ icon: 'folder', label: 'Scarica soltanto in…', run: () => downloadOnly(r, { ask: true }) })
    }
  }
  if (r.isLocal && r.root) {
    list.push({ sep: true })
    list.push({ icon: 'rename', label: 'Rinomina', kbd: 'F2', run: () => renameRow(r) })
    list.push({ icon: 'unshare', label: 'Rimuovi dalla condivisione', kbd: 'Canc', danger: true, run: () => unshareRows([r]) })
  }
  return list
})

function run(it) {
  if (it.disabled) return
  emit('close')
  it.run()
}

function outside(e) {
  if (!el.value?.contains(e.target)) emit('close')
}
function key(e) {
  if (e.key === 'Escape') emit('close')
}
onMounted(async () => {
  await nextTick()
  const r = el.value.getBoundingClientRect()
  const left = Math.min(props.x, window.innerWidth - r.width - 8)
  const top = props.y + r.height > window.innerHeight - 8 ? Math.max(8, props.y - r.height) : props.y
  pos.value = { left: left + 'px', top: top + 'px' }
  window.addEventListener('mousedown', outside, true)
  window.addEventListener('keydown', key, true)
  window.addEventListener('blur', () => emit('close'), { once: true })
})
onBeforeUnmount(() => {
  window.removeEventListener('mousedown', outside, true)
  window.removeEventListener('keydown', key, true)
})
</script>

<template>
  <div ref="el" class="menu" :style="pos" @contextmenu.prevent>
    <template v-for="(it, i) in items" :key="i">
      <div v-if="it.sep" class="sep" />
      <button v-else class="mi" :class="{ danger: it.danger, bold: it.bold }" :disabled="it.disabled" @click="run(it)">
        <Icon :name="it.icon" :size="15" />
        <span class="lbl">{{ it.label }}</span>
        <kbd v-if="it.kbd">{{ it.kbd }}</kbd>
      </button>
    </template>
  </div>
</template>

<style scoped>
.menu {
  position: fixed;
  z-index: 50;
  min-width: 230px;
  padding: 5px;
  border-radius: var(--radius);
  background: color-mix(in srgb, var(--surface-2) 92%, transparent);
  backdrop-filter: blur(18px) saturate(1.3);
  border: 1px solid var(--border-strong);
  box-shadow: var(--shadow);
  animation: pop 0.12s var(--ease);
}
@keyframes pop {
  from {
    opacity: 0;
    transform: scale(0.97);
  }
}
.mi {
  display: flex;
  align-items: center;
  gap: 10px;
  width: 100%;
  height: 32px;
  padding: 0 10px;
  border: 0;
  border-radius: var(--radius-s);
  background: transparent;
  text-align: left;
  color: var(--text);
}
.mi:hover:not(:disabled) {
  background: var(--active);
}
.mi:disabled {
  opacity: 0.4;
  cursor: default;
}
.mi.bold .lbl {
  font-weight: 650;
}
.mi.danger {
  color: var(--danger);
}
.lbl {
  flex: 1;
}
.sep {
  height: 1px;
  margin: 4px 6px;
  background: var(--border);
}
</style>
