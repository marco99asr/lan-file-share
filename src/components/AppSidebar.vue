<script setup>
import { computed } from 'vue'
import Icon from './Icon.vue'
import FileIcon from './FileIcon.vue'
import { state, recentFiles, onlinePeers, openRow, openSync, stopSync } from '../lib/store'
import { fileType } from '../lib/fileTypes'
import { formatRelative, formatTime, formatSize, hostHue } from '../lib/format'

const EV = {
  SHARE: { icon: 'share', color: 'var(--accent)' },
  UNSHARE: { icon: 'unshare', color: 'var(--text-dim)' },
  RENAME: { icon: 'rename', color: 'var(--info)' },
  DOWNLOAD: { icon: 'download', color: 'var(--ok)' },
  JOIN: { icon: 'wifi', color: 'var(--ok)' },
  LEAVE: { icon: 'wifi', color: 'var(--warn)' },
  ERROR: { icon: 'alert', color: 'var(--danger)' },
  SYNC: { icon: 'sync', color: 'var(--ok)' },
  CONFLICT: { icon: 'alert', color: 'var(--warn)' },
}

const SYNC_STATE = {
  idle: 'Sincronizzata',
  syncing: 'Sincronizzazione…',
  waiting: 'In attesa degli altri PC',
  error: 'Errore',
}

function syncSub(s) {
  const online = s.members.filter((m) => m.online).length
  const who = s.is_owner
    ? s.members.length
      ? `${s.members.length} PC iscritti, ${online} online`
      : 'nessun PC iscritto'
    : `di ${s.owner_name}`
  return `${s.files} file · ${formatSize(s.size)} · ${who}`
}

function syncTitle(s) {
  const lines = [s.root, SYNC_STATE[s.state] || s.state]
  if (s.error) lines.push(s.error)
  if (s.members.length) lines.push('Con: ' + s.members.map((m) => `${m.name}${m.online ? '' : ' (offline)'}`).join(', '))
  if (s.conflicts) lines.push(`${s.conflicts} conflitti risolti (copie "conflitto" nella cartella)`)
  lines.push('Doppio clic: apri la cartella')
  return lines.join('\n')
}

const recent = computed(() =>
  recentFiles.value.slice(0, 12).map((f) => ({ ...f, type: fileType(f.name, f.kind) })),
)

function open(f) {
  openRow({
    key: f.key, name: f.name, kind: f.kind, owner: f.owner_id, ownerName: f.owner_name,
    isLocal: f.is_local, id: f.id, rel: null, root: true, size: f.size,
  })
}
</script>

<template>
  <aside class="sidebar">
    <div class="brand">
      <div class="logo"><Icon name="zap" :size="16" /></div>
      <div class="brand-text">
        <div class="title">LAN File Share</div>
        <div class="sub dim">
          <span class="dot" :class="{ on: onlinePeers.length }" />
          {{ onlinePeers.length ? `${onlinePeers.length} PC connessi` : 'Nessun PC trovato' }}
        </div>
      </div>
    </div>

    <section class="block recent">
      <header><Icon name="clock" :size="14" /> File recenti</header>
      <div class="scroll">
        <button v-for="f in recent" :key="f.key" class="recent-item" :title="`${f.name}\n${f.owner_name}`" @dblclick="open(f)">
          <FileIcon :type="f.type" :size="24" />
          <div class="meta">
            <div class="name ellipsis">{{ f.name }}</div>
            <div class="sub dim ellipsis">
              <span class="host" :style="{ color: `hsl(${hostHue(f.owner_name)} 70% var(--host-l))` }">{{ f.is_local ? 'Questo PC' : f.owner_name }}</span>
              · {{ f.kind === 'dir' ? `${f.files} file` : formatSize(f.size) }} · {{ formatRelative(f.shared_at, state.now) }}
            </div>
          </div>
        </button>
        <div v-if="!recent.length" class="empty dim">Ancora nessun file condiviso</div>
      </div>
    </section>

    <section v-if="state.syncs.length" class="block syncs">
      <header><Icon name="sync" :size="14" /> Cartelle sincronizzate</header>
      <div class="scroll">
        <div v-for="s in state.syncs" :key="s.sid" class="sync-item" :title="syncTitle(s)" @dblclick="openSync(s.sid)">
          <span class="sync-ic" :class="s.state"><Icon name="folderSync" :size="16" /></span>
          <div class="meta">
            <div class="name ellipsis">{{ s.name }}</div>
            <div class="sub dim ellipsis">
              <span class="st" :class="s.state">{{ SYNC_STATE[s.state] || s.state }}</span> · {{ syncSub(s) }}
            </div>
          </div>
          <button class="btn ghost icon sm x" title="Interrompi sincronizzazione" @click.stop="stopSync({ sid: s.sid, name: s.name, isOwner: s.is_owner })">
            <Icon name="x" :size="13" />
          </button>
        </div>
      </div>
    </section>

    <section class="block activity">
      <header><Icon name="activity" :size="14" /> Attività di rete</header>
      <div class="scroll">
        <div v-for="e in state.events" :key="e.id" class="ev">
          <span class="ev-ic" :style="{ color: (EV[e.kind] || EV.SHARE).color }">
            <Icon :name="(EV[e.kind] || EV.SHARE).icon" :size="13" />
          </span>
          <div class="ev-body">
            <span class="ev-host">{{ e.host }}</span> <span class="ev-msg">{{ e.message }}</span>
            <div class="ev-time dim" :title="new Date(e.ts).toLocaleString('it-IT')">{{ formatTime(e.ts) }}</div>
          </div>
        </div>
        <div v-if="!state.events.length" class="empty dim">Nessuna attività</div>
      </div>
    </section>
  </aside>
</template>

<style scoped>
.sidebar {
  display: flex;
  flex-direction: column;
  min-height: 0;
  background: color-mix(in srgb, var(--surface) 75%, transparent);
  border-right: 1px solid var(--border);
}
.brand {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 16px 16px 14px;
}
.logo {
  width: 32px;
  height: 32px;
  border-radius: 9px;
  display: grid;
  place-items: center;
  color: #fff;
  background: var(--accent-grad);
  box-shadow: 0 6px 18px rgba(109, 139, 255, 0.35);
}
.title {
  font-family: var(--font-display);
  font-weight: 650;
  font-size: 14px;
}
.brand .sub {
  font-size: 11.5px;
  display: flex;
  align-items: center;
  gap: 6px;
}
.dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--text-dim);
}
.dot.on {
  background: var(--ok);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--ok) 25%, transparent);
}
.block {
  display: flex;
  flex-direction: column;
  min-height: 0;
  border-top: 1px solid var(--border);
}
.recent {
  flex: 1 1 52%;
}
.activity {
  flex: 1 1 48%;
}
.syncs {
  flex: 0 0 auto;
  max-height: 30%;
}
.sync-item {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 6px 8px;
  border-radius: var(--radius-s);
}
.sync-item:hover {
  background: var(--hover);
}
.sync-item .sub {
  font-size: 11.5px;
}
.sync-ic {
  width: 28px;
  height: 28px;
  flex: none;
  display: grid;
  place-items: center;
  border-radius: 8px;
  color: var(--sync-ink);
  background: var(--sync-strong);
}
.sync-ic.waiting {
  color: var(--text-dim);
  background: var(--surface-3);
}
.sync-ic.error {
  color: var(--danger);
  background: color-mix(in srgb, var(--danger) 14%, transparent);
}
.st.idle {
  color: var(--ok);
}
.st.error {
  color: var(--danger);
}
.sync-item .x {
  opacity: 0;
}
.sync-item:hover .x {
  opacity: 1;
}
header {
  display: flex;
  align-items: center;
  gap: 7px;
  padding: 12px 16px 6px;
  font-size: 11px;
  font-weight: 650;
  letter-spacing: 0.06em;
  text-transform: uppercase;
  color: var(--text-dim);
}
.scroll {
  overflow-y: auto;
  padding: 0 8px 10px;
  min-height: 0;
}
.recent-item {
  display: flex;
  align-items: center;
  gap: 10px;
  width: 100%;
  padding: 6px 8px;
  border: 0;
  border-radius: var(--radius-s);
  background: transparent;
  text-align: left;
}
.recent-item:hover {
  background: var(--hover);
}
.meta {
  min-width: 0;
  flex: 1;
}
.name {
  font-weight: 500;
}
.recent-item .sub {
  font-size: 11.5px;
}
.host {
  font-weight: 600;
}
.ev {
  display: flex;
  gap: 9px;
  padding: 6px 8px;
  border-radius: var(--radius-s);
  font-size: 12px;
}
.ev:hover {
  background: var(--hover);
}
.ev-ic {
  width: 22px;
  height: 22px;
  flex: none;
  display: grid;
  place-items: center;
  border-radius: 6px;
  background: var(--surface-3);
}
.ev-body {
  min-width: 0;
  color: var(--text-2);
  word-break: break-word;
}
.ev-host {
  font-weight: 600;
  color: var(--text);
}
.ev-time {
  font-size: 11px;
  margin-top: 1px;
}
.empty {
  padding: 14px 10px;
  font-size: 12px;
}
</style>
