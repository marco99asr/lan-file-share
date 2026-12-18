<script setup>
import { ref, computed } from 'vue'
import Icon from './Icon.vue'
import {
  state, breadcrumb, goTo, goUp, hosts, selectedRows, stats,
  shareFiles, shareFolder, shareAndSync, downloadSelected, unshareRows, setViewMode, loadTree,
} from '../lib/store'

const search = ref(null)
defineExpose({ focusSearch: () => search.value?.focus() })

const hostName = computed(() => {
  if (state.view.host === 'all') return 'Tutta la rete'
  const h = hosts.value.find((x) => x.id === state.view.host)
  return h ? (h.local ? 'Questo PC' : h.name) : 'Rete'
})
const remoteSel = computed(() => selectedRows.value.filter((r) => !r.isLocal))
const ownSel = computed(() => selectedRows.value.filter((r) => r.isLocal && r.root))
</script>

<template>
  <div class="toolbar">
    <div class="crumbs">
      <button class="btn ghost icon sm" :disabled="!state.view.location" title="Su (Backspace)" @click="goUp">
        <Icon name="arrowUp" :size="15" />
      </button>
      <button class="crumb" :class="{ cur: !state.view.location }" @click="goTo(-1)">
        <Icon name="home" :size="14" /> {{ state.view.location ? state.view.location.ownerName : hostName }}
      </button>
      <template v-for="(c, i) in breadcrumb" :key="c.depth">
        <Icon name="chevronRight" :size="13" class="sep" />
        <button class="crumb ellipsis" :class="{ cur: i === breadcrumb.length - 1 }" @click="goTo(c.depth)">{{ c.name }}</button>
      </template>
      <button v-if="state.view.location" class="btn ghost icon sm" title="Ricarica cartella" @click="loadTree(true)">
        <Icon name="refresh" :size="14" />
      </button>
      <span class="stats dim">{{ stats.count }} elementi · {{ stats.size }}</span>
    </div>

    <div class="actions">
      <transition name="fade">
        <div v-if="selectedRows.length" class="sel-actions">
          <span class="dim">{{ selectedRows.length }} selezionati</span>
          <button v-if="remoteSel.length" class="btn sm" @click="downloadSelected(false)"><Icon name="download" :size="14" /> Scarica</button>
          <button v-if="ownSel.length" class="btn sm danger" @click="unshareRows(ownSel)"><Icon name="unshare" :size="14" /> Rimuovi</button>
        </div>
      </transition>
      <div class="search">
        <Icon name="search" :size="14" class="s-ic" />
        <input ref="search" v-model="state.view.search" class="input" placeholder="Cerca file…" spellcheck="false" @keydown.esc="state.view.search = ''; $event.target.blur()" />
        <kbd v-if="!state.view.search">Ctrl F</kbd>
        <button v-else class="clear" @click="state.view.search = ''"><Icon name="x" :size="12" /></button>
      </div>
      <div class="seg">
        <button :class="{ on: state.view.mode === 'list' }" title="Elenco" @click="setViewMode('list')"><Icon name="list" :size="15" /></button>
        <button :class="{ on: state.view.mode === 'grid' }" title="Icone" @click="setViewMode('grid')"><Icon name="grid" :size="15" /></button>
      </div>
      <button class="btn" @click="shareFolder"><Icon name="folderPlus" :size="15" /> Cartella</button>
      <button class="btn sync" title="Condividi una cartella che gli altri PC possono sincronizzare e modificare" @click="shareAndSync">
        <Icon name="folderSync" :size="15" /> Sincronizza
      </button>
      <button class="btn primary" @click="shareFiles"><Icon name="share" :size="15" /> Condividi file</button>
    </div>
  </div>
</template>

<style scoped>
.toolbar {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 10px 18px;
  flex-wrap: wrap;
}
.crumbs {
  display: flex;
  align-items: center;
  gap: 2px;
  min-width: 0;
  flex: 1 1 280px;
}
.crumb {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  max-width: 220px;
  height: 28px;
  padding: 0 8px;
  border: 0;
  border-radius: var(--radius-s);
  background: transparent;
  color: var(--text-2);
  font-weight: 550;
  font-size: 14px;
}
.crumb:hover {
  background: var(--hover);
  color: var(--text);
}
.crumb.cur {
  color: var(--text);
  font-family: var(--font-display);
  font-weight: 650;
}
.sep {
  color: var(--text-dim);
}
.stats {
  margin-left: 10px;
  font-size: 12px;
  white-space: nowrap;
}
.actions {
  display: flex;
  align-items: center;
  gap: 8px;
}
.sel-actions {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  padding-right: 6px;
  border-right: 1px solid var(--border);
}
.search {
  position: relative;
  display: flex;
  align-items: center;
}
.search .input {
  width: 220px;
  padding-left: 30px;
  padding-right: 52px;
}
.s-ic {
  position: absolute;
  left: 10px;
  color: var(--text-dim);
}
.search kbd,
.search .clear {
  position: absolute;
  right: 8px;
}
.clear {
  border: 0;
  background: var(--surface-3);
  border-radius: 50%;
  width: 18px;
  height: 18px;
  display: grid;
  place-items: center;
  color: var(--text-2);
}
.seg {
  display: flex;
  padding: 2px;
  border-radius: var(--radius-s);
  background: var(--surface-2);
  border: 1px solid var(--border);
}
.seg button {
  width: 30px;
  height: 26px;
  border: 0;
  border-radius: 4px;
  display: grid;
  place-items: center;
  background: transparent;
  color: var(--text-dim);
}
.seg button.on {
  background: var(--surface-3);
  color: var(--text);
  box-shadow: var(--shadow-s);
}
</style>
