<script setup>
import { computed } from 'vue'
import Icon from './Icon.vue'
import FileIcon from './FileIcon.vue'
import { state, transfersList, activeTransfers, cancelTransfer, clearTransfers, openPath, openDownloads } from '../lib/store'
import { fileType } from '../lib/fileTypes'
import { formatSize, formatSpeed, formatEta } from '../lib/format'

const totalSpeed = computed(() => activeTransfers.value.reduce((s, t) => s + (t.speed || 0), 0))
const pct = (t) => (t.total ? Math.min(100, (t.done / t.total) * 100) : t.state === 'done' ? 100 : 0)
</script>

<template>
  <section v-if="transfersList.length" class="tp" :class="{ collapsed: !state.transfersOpen }">
    <header @click="state.transfersOpen = !state.transfersOpen">
      <Icon name="transfer" :size="15" />
      <span class="ttl">Trasferimenti</span>
      <span v-if="activeTransfers.length" class="chip live">{{ activeTransfers.length }} attivi · {{ formatSpeed(totalSpeed) }}</span>
      <span class="grow" />
      <button class="btn ghost sm" title="Apri la cartella dei download" @click.stop="openDownloads"><Icon name="folder" :size="14" /> Download</button>
      <button class="btn ghost sm" :disabled="transfersList.length === activeTransfers.length" @click.stop="clearTransfers">Pulisci</button>
      <Icon name="chevronDown" :size="15" class="chev" />
    </header>
    <div v-show="state.transfersOpen" class="list">
      <div v-for="t in transfersList" :key="t.id" class="tr" :class="t.state">
        <FileIcon :type="fileType(t.name, t.kind)" :size="26" />
        <div class="body">
          <div class="line">
            <span class="name ellipsis" :title="t.name">{{ t.name }}</span>
            <span class="dim from">da {{ t.peer }}</span>
            <span v-if="t.compressed" class="chip z" title="Trasferito compresso (gzip)"><Icon name="zap" :size="10" /> compresso</span>
          </div>
          <div class="bar"><i :style="{ width: pct(t) + '%' }" /></div>
          <div class="meta dim">
            <template v-if="t.state === 'running'">
              {{ formatSize(t.done) }} di {{ formatSize(t.total) }}
              <template v-if="t.files_total > 1"> · {{ t.files_done }}/{{ t.files_total }} file</template>
              <template v-if="t.speed"> · {{ formatSpeed(t.speed) }} · {{ formatEta(t.total - t.done, t.speed) }} rimanenti</template>
            </template>
            <template v-else-if="t.state === 'done'">
              <span class="ok">Completato</span> · {{ formatSize(t.total) }}
              <template v-if="t.finished && t.started"> in {{ ((t.finished - t.started) / 1000).toFixed(1) }} s</template>
            </template>
            <template v-else-if="t.state === 'cancelled'">Annullato</template>
            <template v-else><span class="err">{{ t.error || 'Errore' }}</span></template>
          </div>
        </div>
        <div class="acts">
          <button v-if="t.state === 'running'" class="btn ghost icon sm" title="Annulla" @click="cancelTransfer(t)"><Icon name="x" :size="14" /></button>
          <template v-else-if="t.state === 'done' && t.dest">
            <button class="btn ghost icon sm" title="Apri" @click="openPath(t.dest)"><Icon name="open" :size="14" /></button>
            <button class="btn ghost icon sm" title="Mostra nella cartella" @click="openPath(t.dest, true)"><Icon name="reveal" :size="14" /></button>
          </template>
        </div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.tp {
  border-top: 1px solid var(--border);
  background: color-mix(in srgb, var(--surface) 80%, transparent);
}
header {
  display: flex;
  align-items: center;
  gap: 8px;
  height: 40px;
  padding: 0 14px 0 18px;
  cursor: pointer;
}
.ttl {
  font-weight: 650;
}
.grow {
  flex: 1;
}
.chip.live {
  color: var(--accent);
  background: var(--accent-soft);
}
.chev {
  transition: transform 0.2s var(--ease);
  color: var(--text-dim);
}
.collapsed .chev {
  transform: rotate(180deg);
}
.list {
  max-height: 210px;
  overflow-y: auto;
  padding: 0 10px 8px;
}
.tr {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 7px 8px;
  border-radius: var(--radius-s);
}
.tr:hover {
  background: var(--hover);
}
.body {
  flex: 1;
  min-width: 0;
}
.line {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}
.name {
  font-weight: 550;
}
.from {
  font-size: 12px;
  white-space: nowrap;
}
.chip.z {
  height: 17px;
  font-size: 10px;
  color: var(--accent-2);
  background: color-mix(in srgb, var(--accent-2) 14%, transparent);
}
.bar {
  height: 4px;
  margin: 6px 0 4px;
  border-radius: 4px;
  background: var(--surface-3);
  overflow: hidden;
}
.bar i {
  display: block;
  height: 100%;
  border-radius: 4px;
  background: var(--accent-grad);
  transition: width 0.25s linear;
}
.done .bar i {
  background: var(--ok);
}
.error .bar i,
.cancelled .bar i {
  background: var(--danger);
  opacity: 0.6;
}
.meta {
  font-size: 11.5px;
  font-variant-numeric: tabular-nums;
}
.ok {
  color: var(--ok);
  font-weight: 600;
}
.err {
  color: var(--danger);
}
.acts {
  display: flex;
  gap: 2px;
}
</style>
