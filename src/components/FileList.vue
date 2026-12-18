<script setup>
// Main explorer view. List mode is virtualized (only visible rows are in the
// DOM), so tens of thousands of entries scroll smoothly. Grid mode relies on
// `content-visibility: auto` to skip rendering off-screen tiles.
import { ref, computed, onMounted, onBeforeUnmount, watch } from 'vue'
import Icon from './Icon.vue'
import FileIcon from './FileIcon.vue'
import { state, rows, select, openRow, clearSelection, sortBy, sharePaths } from '../lib/store'
import { formatSize, formatDate, hostHue } from '../lib/format'

const emit = defineEmits(['menu'])

const ROW = 40
const OVERSCAN = 8
const scroller = ref(null)
const scrollTop = ref(0)
const viewH = ref(600)
let ro

onMounted(() => {
  ro = new ResizeObserver(() => (viewH.value = scroller.value?.clientHeight || 600))
  ro.observe(scroller.value)
})
onBeforeUnmount(() => ro?.disconnect())

// Reset scroll when navigating.
watch(
  () => [state.view.location?.id, state.view.location?.path, state.view.host],
  () => {
    if (scroller.value) scroller.value.scrollTop = 0
    scrollTop.value = 0
  },
)

let raf = 0
function onScroll() {
  if (raf) return
  raf = requestAnimationFrame(() => {
    raf = 0
    scrollTop.value = scroller.value.scrollTop
  })
}

const win = computed(() => {
  const total = rows.value.length
  const start = Math.max(0, Math.floor(scrollTop.value / ROW) - OVERSCAN)
  const end = Math.min(total, Math.ceil((scrollTop.value + viewH.value) / ROW) + OVERSCAN)
  return { start, end, items: rows.value.slice(start, end), pad: start * ROW, total: total * ROW }
})

const cols = [
  { key: 'name', label: 'Nome' },
  { key: 'owner', label: 'Host' },
  { key: 'size', label: 'Dimensione', right: true },
  { key: 'mtime', label: 'Data modifica' },
  { key: 'type', label: 'Tipo' },
]

function click(row, e) {
  select(row, e)
}
function menu(row, e) {
  if (row && !state.selection.has(row.key)) select(row, {})
  emit('menu', { row, x: e.clientX, y: e.clientY })
}
function bgClick(e) {
  if (e.target === e.currentTarget || e.target.classList.contains('spacer')) clearSelection()
}

/** Keep keyboard focus row visible. */
function scrollToIndex(i) {
  const el = scroller.value
  if (!el) return
  const top = i * ROW
  if (top < el.scrollTop) el.scrollTop = top
  else if (top + ROW > el.scrollTop + el.clientHeight) el.scrollTop = top + ROW - el.clientHeight
}
defineExpose({ scrollToIndex })

const sizeText = (r) => (r.kind === 'dir' ? (r.root ? `${r.files} file · ${formatSize(r.size)}` : '') : formatSize(r.size))

const syncTitle = (r) =>
  r.synced
    ? 'Sincronizzata con questo PC: le modifiche vengono scambiate in automatico'
    : r.snapshot
      ? 'Hai scaricato solo lo stato di allora: le modifiche successive non arrivano. Tasto destro → "Sincronizza su questo PC"'
      : 'Cartella con sincronizzazione: tasto destro → "Sincronizza su questo PC"'

// HTML5 drop inside the browser preview (Tauri handles OS drops natively).
function htmlDrop(e) {
  const list = [...(e.dataTransfer?.files || [])].map((f) => f.path).filter(Boolean)
  if (list.length) sharePaths(list)
}
</script>

<template>
  <div class="fl" :class="state.view.mode" @dragover.prevent @drop.prevent="htmlDrop">
    <div v-if="state.view.mode === 'list'" class="head" role="row">
      <button
        v-for="c in cols"
        :key="c.key"
        :class="['h', `c-${c.key}`, { right: c.right, sorted: state.view.sort.key === c.key }]"
        @click="sortBy(c.key)"
      >
        {{ c.label }}
        <Icon
          v-if="state.view.sort.key === c.key"
          name="chevronDown"
          :size="12"
          :style="{ transform: state.view.sort.dir > 0 ? 'rotate(180deg)' : 'none' }"
        />
      </button>
    </div>

    <div ref="scroller" class="scroller" tabindex="-1" @scroll.passive="onScroll" @click="bgClick" @contextmenu.prevent="menu(null, $event)">
      <!-- LIST -->
      <div v-if="state.view.mode === 'list'" class="spacer" :style="{ height: win.total + 'px' }" @click="bgClick">
        <div class="win" :style="{ transform: `translateY(${win.pad}px)` }">
          <div
            v-for="r in win.items"
            :key="r.key"
            class="row"
            :class="[`tint-${r.tint}`, { sel: state.selection.has(r.key), missing: r.missing }]"
            role="row"
            @click="click(r, $event)"
            @dblclick="openRow(r)"
            @contextmenu.prevent.stop="menu(r, $event)"
          >
            <div class="c c-name">
              <FileIcon :type="r.type" :size="24" />
              <span class="ellipsis" :title="r.name">{{ r.name }}</span>
              <span v-if="r.missing" class="chip warn">non trovato</span>
              <span v-if="r.snapshot && !r.synced" class="chip snap" :title="syncTitle(r)">
                <Icon name="download" :size="11" /> scaricata, senza aggiornamenti
              </span>
              <span v-else-if="r.sync" class="chip sync" :class="{ on: r.synced }" :title="syncTitle(r)">
                <Icon name="sync" :size="11" /> {{ r.synced ? 'sincronizzata' : 'sincronizzabile' }}
              </span>
            </div>
            <div class="c c-owner">
              <span class="hdot" :style="{ background: `hsl(${hostHue(r.ownerName)} 65% 55%)` }" />
              <span class="ellipsis">{{ r.isLocal ? 'Questo PC' : r.ownerName }}</span>
            </div>
            <div class="c c-size right dim">{{ sizeText(r) }}</div>
            <div class="c c-mtime dim">{{ formatDate(r.mtime) }}</div>
            <div class="c c-type dim ellipsis">{{ r.type.label }}</div>
          </div>
        </div>
      </div>

      <!-- GRID -->
      <div v-else class="grid" @click="bgClick">
        <div
          v-for="r in rows"
          :key="r.key"
          class="tile"
          :class="[`tint-${r.tint}`, { sel: state.selection.has(r.key), missing: r.missing }]"
          :title="`${r.name}\n${r.isLocal ? 'Questo PC' : r.ownerName} · ${sizeText(r) || r.type.label}`"
          @click="click(r, $event)"
          @dblclick="openRow(r)"
          @contextmenu.prevent.stop="menu(r, $event)"
        >
          <div class="t-icon">
            <FileIcon :type="r.type" :size="54" />
            <span v-if="r.sync" class="t-sync" :class="{ on: r.synced }" :title="syncTitle(r)"><Icon name="sync" :size="12" /></span>
          </div>
          <div class="t-name">{{ r.name }}</div>
          <div class="t-sub">
            <span class="hdot" :style="{ background: `hsl(${hostHue(r.ownerName)} 65% 55%)` }" />
            <span class="ellipsis">{{ r.isLocal ? 'Questo PC' : r.ownerName }}</span>
          </div>
        </div>
      </div>

      <slot name="empty" />
    </div>
  </div>
</template>

<style scoped>
.fl {
  position: relative;
  display: flex;
  flex-direction: column;
  min-height: 0;
  flex: 1;
}
.head,
.row {
  display: grid;
  grid-template-columns: minmax(220px, 1fr) 170px 130px 150px 150px;
  align-items: center;
  column-gap: 12px;
  padding: 0 18px 0 16px;
}
.head {
  height: 34px;
  border-bottom: 1px solid var(--border);
  font-size: 12px;
}
.h {
  display: flex;
  align-items: center;
  gap: 4px;
  height: 100%;
  padding: 0 6px;
  border: 0;
  background: transparent;
  color: var(--text-dim);
  font-weight: 600;
  text-align: left;
}
.h:hover {
  color: var(--text);
}
.h.sorted {
  color: var(--text);
}
.h.right {
  justify-content: flex-end;
}
.scroller {
  flex: 1;
  overflow: auto;
  min-height: 0;
  outline: none;
  position: relative;
}
.spacer {
  position: relative;
  min-height: 100%;
}
.win {
  will-change: transform;
}
.row {
  height: 40px;
  margin: 0 6px;
  padding: 0 12px 0 10px;
  border-radius: var(--radius-s);
  cursor: default;
}
/* The tint stays visible under hover/selection (layered backgrounds). */
.row,
.tile {
  --tint: transparent;
  background: var(--tint);
}
.tint-sync {
  --tint: var(--tint-sync);
}
.tint-share {
  --tint: var(--tint-share);
}
.tint-snap {
  --tint: var(--tint-snap);
}
.row:hover {
  background: linear-gradient(var(--hover), var(--hover)), var(--tint);
}
.row.sel {
  background: linear-gradient(var(--active), var(--active)), var(--tint);
  box-shadow: inset 2px 0 0 var(--accent);
}
.row.missing,
.tile.missing {
  opacity: 0.5;
}
.c {
  min-width: 0;
  padding: 0 6px;
  display: flex;
  align-items: center;
  gap: 8px;
}
.c-name {
  gap: 10px;
  font-weight: 500;
}
.right {
  justify-content: flex-end;
  text-align: right;
  font-variant-numeric: tabular-nums;
}
.c-mtime {
  font-variant-numeric: tabular-nums;
}
.hdot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  flex: none;
}
.chip.sync {
  gap: 4px;
  color: var(--text-dim);
  background: var(--surface-3);
}
.chip.sync.on {
  color: var(--sync-ink);
  background: var(--sync-strong);
}
.chip.snap {
  gap: 4px;
  color: var(--danger);
  background: color-mix(in srgb, var(--danger) 14%, transparent);
}
.t-icon {
  position: relative;
}
.t-sync {
  position: absolute;
  right: -4px;
  bottom: -2px;
  width: 20px;
  height: 20px;
  border-radius: 50%;
  display: grid;
  place-items: center;
  color: var(--text-2);
  background: var(--surface-3);
  border: 2px solid var(--surface);
}
.t-sync.on {
  color: var(--sync-ink);
  background: var(--sync-strong);
}
.chip.warn {
  color: var(--warn);
  background: color-mix(in srgb, var(--warn) 14%, transparent);
}

.grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(124px, 1fr));
  gap: 6px;
  padding: 12px 16px 24px;
  min-height: 100%;
  align-content: start;
}
.tile {
  content-visibility: auto;
  contain-intrinsic-size: 124px 132px;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
  padding: 14px 8px 10px;
  border-radius: var(--radius);
  border: 1px solid transparent;
  text-align: center;
}
.tile:hover {
  background: linear-gradient(var(--hover), var(--hover)), var(--tint);
}
.tile.sel {
  background: linear-gradient(var(--active), var(--active)), var(--tint);
  border-color: color-mix(in srgb, var(--accent) 45%, transparent);
}
.t-name {
  font-weight: 500;
  font-size: 12.5px;
  line-height: 1.3;
  max-width: 100%;
  overflow: hidden;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  word-break: break-word;
}
.t-sub {
  display: flex;
  align-items: center;
  gap: 5px;
  max-width: 100%;
  font-size: 11px;
  color: var(--text-dim);
}

@media (max-width: 1180px) {
  .head,
  .row {
    grid-template-columns: minmax(200px, 1fr) 140px 110px 140px;
  }
  .c-type {
    display: none;
  }
}
</style>
