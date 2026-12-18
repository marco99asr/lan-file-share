<script setup>
import Icon from './Icon.vue'
import { state, hosts, setHost, rediscover } from '../lib/store'
import { hostHue, initials, formatRelative } from '../lib/format'

function tip(h) {
  if (h.local) {
    const n = state.node
    const ips = state.localIps.length ? state.localIps.join('\n') : 'nessuna rete rilevata'
    return `Questo PC — ${n?.name || ''}\nIP:\n${ips}${n?.port ? `\nPorta ${n.port}` : ''}`
  }
  const p = h.peer
  const base = `${p.name} — ${p.addr}:${p.port}`
  if (p.online) {
    const via = p.reverse ? '\nCollegato tramite connessione inversa' : ''
    return `${base}\nOnline · v${p.version}${via}${p.error ? `\n⚠ ${p.error}` : ''}`
  }
  return `${base}\nOffline · visto ${formatRelative(Date.now() - p.seen_ago_ms, state.now)}${p.error ? `\n${p.error}` : ''}`
}
</script>

<template>
  <div class="devices">
    <button class="dev all" :class="{ sel: state.view.host === 'all' }" @click="setHost('all')">
      <span class="av all-av"><Icon name="network" :size="14" /></span>
      <span class="nm">Tutta la rete</span>
    </button>
    <button
      v-for="h in hosts"
      :key="h.id"
      class="dev"
      :class="{ sel: state.view.host === h.id, off: !h.online, bad: h.online && h.peer?.error }"
      :title="tip(h)"
      @click="setHost(h.id)"
    >
      <span class="av" :style="{ '--h': hostHue(h.name) }">
        {{ initials(h.name) }}
        <i class="st" :class="{ on: h.online, warn: h.online && h.peer?.error }" />
      </span>
      <span class="nm">{{ h.local ? 'Questo PC' : h.name }}</span>
      <span class="cnt">{{ h.count }}</span>
    </button>
    <span class="grow" />
    <button class="btn ghost sm add" title="Cerca di nuovo i PC sulla rete" @click="rediscover">
      <Icon name="refresh" :size="14" /> Cerca
    </button>
    <button class="btn ghost sm add" title="Rete, firewall e PC manuali" @click="state.networkOpen = true">
      <Icon name="plus" :size="14" /> Aggiungi PC
    </button>
  </div>
</template>

<style scoped>
.devices {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 10px 18px;
  overflow-x: auto;
  border-bottom: 1px solid var(--border);
  scrollbar-width: none;
}
.dev {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  height: 34px;
  padding: 0 10px 0 4px;
  border-radius: 999px;
  border: 1px solid var(--border);
  background: var(--surface-2);
  white-space: nowrap;
  transition: background 0.15s, border-color 0.15s;
}
.dev:hover {
  border-color: var(--border-strong);
  background: var(--surface-3);
}
.dev.sel {
  background: var(--active);
  border-color: color-mix(in srgb, var(--accent) 55%, transparent);
}
.dev.off .nm,
.dev.off .av {
  opacity: 0.55;
}
.av {
  position: relative;
  width: 26px;
  height: 26px;
  border-radius: 50%;
  display: grid;
  place-items: center;
  font-size: 10.5px;
  font-weight: 700;
  color: #fff;
  background: linear-gradient(135deg, hsl(var(--h) 65% 52%), hsl(calc(var(--h) + 40) 65% 42%));
}
.all-av {
  background: var(--accent-grad);
}
.st {
  position: absolute;
  right: -1px;
  bottom: -1px;
  width: 9px;
  height: 9px;
  border-radius: 50%;
  background: var(--text-dim);
  border: 2px solid var(--surface-2);
}
.st.on {
  background: var(--ok);
}
.st.warn {
  background: var(--warn);
}
.dev.bad {
  border-color: color-mix(in srgb, var(--warn) 50%, transparent);
}
.nm {
  font-weight: 550;
}
.cnt {
  font-size: 11px;
  font-weight: 650;
  color: var(--text-dim);
  background: var(--surface-3);
  border-radius: 999px;
  padding: 1px 7px;
}
.add {
  color: var(--text-2);
}
.grow {
  flex: 1;
  min-width: 8px;
}
</style>
