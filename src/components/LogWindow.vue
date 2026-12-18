<script setup>
// Info > Log: tail of lan-file-share.log, refreshed every 2 s, with
// level filter, text search and "Copia tutto".
import { ref, computed, watch, nextTick, onBeforeUnmount } from 'vue'
import Icon from './Icon.vue'
import { call } from '../lib/api'
import { state, toast, openPath } from '../lib/store'

const log = ref({ path: '', text: '', truncated: false })
const error = ref(null)
const level = ref('all') // all | warn | error
const query = ref('')
const follow = ref(true)
const body = ref(null)
let timer = null

const MAX_SHOWN = 5000

async function load() {
  try {
    const r = await call('read_log')
    error.value = null
    if (r && r.text !== log.value.text) {
      log.value = r
      if (follow.value) {
        await nextTick()
        if (body.value) body.value.scrollTop = body.value.scrollHeight
      }
    }
  } catch (e) {
    error.value = e?.message || String(e)
  }
}

watch(
  () => state.logOpen,
  (open) => {
    clearInterval(timer)
    if (open) {
      follow.value = true
      load()
      timer = setInterval(load, 2000)
    }
  },
  { immediate: true },
)
onBeforeUnmount(() => clearInterval(timer))

function levelOf(line) {
  const m = /^\[[^\]]*?\s(ERROR|WARN|INFO|DEBUG|TRACE)\s/.exec(line)
  return m ? m[1].toLowerCase() : ''
}

const lines = computed(() => {
  const all = log.value.text.split(/\r?\n/).filter((l) => l.length)
  const q = query.value.trim().toLowerCase()
  const out = all.filter((l) => {
    const lv = levelOf(l)
    if (level.value === 'error' && lv !== 'error') return false
    if (level.value === 'warn' && lv !== 'error' && lv !== 'warn') return false
    return !q || l.toLowerCase().includes(q)
  })
  return { total: all.length, hidden: Math.max(0, out.length - MAX_SHOWN), rows: out.slice(-MAX_SHOWN).map((t) => ({ t, lv: levelOf(t) })) }
})

function onScroll() {
  const el = body.value
  if (el) follow.value = el.scrollHeight - el.scrollTop - el.clientHeight < 30
}

async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text)
  } catch {
    // Fallback for webviews without the async clipboard permission.
    const ta = document.createElement('textarea')
    ta.value = text
    ta.style.position = 'fixed'
    ta.style.opacity = '0'
    document.body.appendChild(ta)
    ta.select()
    document.execCommand('copy')
    ta.remove()
  }
}

async function copyAll() {
  await copyText(log.value.text)
  toast(`Log copiato negli appunti (${lines.value.total} righe)`, 'ok', 2500)
}

async function copyShown() {
  await copyText(lines.value.rows.map((r) => r.t).join('\n') + '\n')
  toast(`Copiate ${lines.value.rows.length} righe filtrate`, 'ok', 2500)
}

function openFolder() {
  const p = log.value.path
  if (p) openPath(p.replace(/[\\/][^\\/]+$/, ''))
}

const filtered = computed(() => level.value !== 'all' || query.value.trim())
</script>

<template>
  <transition name="fade">
    <div v-if="state.logOpen" class="backdrop" @mousedown.self="state.logOpen = false" @keydown.esc="state.logOpen = false">
      <div class="win" tabindex="-1">
        <header>
          <Icon name="activity" :size="17" />
          <h2>Log</h2>
          <span class="path mono" :title="log.path">{{ log.path }}</span>
          <span class="grow" />
          <button class="btn ghost icon" title="Chiudi (Esc)" @click="state.logOpen = false"><Icon name="x" :size="16" /></button>
        </header>

        <div class="bar">
          <div class="seg">
            <button :class="{ on: level === 'all' }" @click="level = 'all'">Tutti</button>
            <button :class="{ on: level === 'warn' }" @click="level = 'warn'">Avvisi ed errori</button>
            <button :class="{ on: level === 'error' }" @click="level = 'error'">Solo errori</button>
          </div>
          <div class="search">
            <Icon name="search" :size="14" />
            <input v-model="query" class="input" placeholder="Filtra il testo…" spellcheck="false" @keydown.esc.stop="query = ''" />
          </div>
          <label class="chk"><input v-model="follow" type="checkbox" /> Segui</label>
          <span class="grow" />
          <button class="btn sm" title="Rileggi il file" @click="load"><Icon name="refresh" :size="13" /> Aggiorna</button>
          <button class="btn sm" title="Apri la cartella del file di log" @click="openFolder"><Icon name="folder" :size="13" /> Cartella</button>
          <button v-if="filtered" class="btn sm" @click="copyShown">Copia filtrate</button>
          <button class="btn sm primary" :disabled="!log.text" @click="copyAll"><Icon name="file" :size="13" /> Copia tutto</button>
        </div>

        <div ref="body" class="body mono" @scroll="onScroll">
          <div v-if="error" class="msg err">{{ error }}</div>
          <div v-else-if="!log.text" class="msg dim">Il log è vuoto (nelle build di sviluppo il log va sulla console).</div>
          <div v-if="log.truncated || lines.hidden" class="msg dim">
            … righe precedenti non mostrate{{ log.truncated ? ' (si legge solo l\'ultimo MB del file)' : '' }}
          </div>
          <div v-for="(r, i) in lines.rows" :key="i" class="ln" :class="r.lv">{{ r.t }}</div>
        </div>

        <footer class="dim">
          {{ lines.rows.length }} righe mostrate su {{ lines.total }} · aggiornamento automatico ogni 2 s
        </footer>
      </div>
    </div>
  </transition>
</template>

<style scoped>
.backdrop {
  position: fixed;
  inset: 0;
  z-index: 65;
  display: grid;
  place-items: center;
  background: rgba(5, 8, 14, 0.5);
  backdrop-filter: blur(2px);
}
.win {
  width: min(1180px, 94vw);
  height: min(800px, 88vh);
  display: flex;
  flex-direction: column;
  background: var(--surface);
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-l);
  box-shadow: var(--shadow);
  outline: none;
  overflow: hidden;
}
header {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 12px 12px 10px 18px;
  border-bottom: 1px solid var(--border);
}
h2 {
  margin: 0;
  font-family: var(--font-display);
  font-size: 16px;
  font-weight: 650;
}
.path {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--text-dim);
  font-size: 11.5px;
  user-select: text;
}
.grow {
  flex: 1;
}
.bar {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 12px;
  border-bottom: 1px solid var(--border);
  flex-wrap: wrap;
}
.seg {
  display: flex;
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: var(--radius-s);
  padding: 2px;
}
.seg button {
  border: 0;
  background: transparent;
  color: var(--text-2);
  font: inherit;
  font-size: 12px;
  padding: 4px 10px;
  border-radius: 4px;
}
.seg button.on {
  background: var(--active);
  color: var(--text);
}
.search {
  display: flex;
  align-items: center;
  gap: 6px;
  color: var(--text-dim);
}
.search .input {
  width: 220px;
  padding: 5px 8px;
  font-size: 12.5px;
}
.chk {
  display: flex;
  align-items: center;
  gap: 5px;
  font-size: 12.5px;
  color: var(--text-2);
}
.body {
  flex: 1;
  overflow: auto;
  padding: 8px 0;
  background: var(--bg);
  font-size: 12px;
  line-height: 1.5;
  user-select: text;
}
.mono {
  font-family: var(--mono);
}
.ln {
  padding: 0 14px;
  white-space: pre-wrap;
  word-break: break-all;
  color: var(--text-2);
}
.ln:hover {
  background: var(--hover);
}
.ln.warn {
  color: var(--warn);
}
.ln.error {
  color: var(--danger);
}
.ln.debug,
.ln.trace {
  color: var(--text-dim);
}
.msg {
  padding: 6px 14px;
  font-style: italic;
}
.msg.err {
  color: var(--danger);
}
footer {
  padding: 6px 14px;
  border-top: 1px solid var(--border);
  font-size: 11.5px;
}
</style>
