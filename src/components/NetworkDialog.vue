<script setup>
// Network center: discovered PCs, manual peers, firewall state, diagnostics.
import { ref, onMounted, computed } from 'vue'
import Icon from './Icon.vue'
import {
  state, addPeer, removePeer, rediscover, configureFirewall, refreshDiagnostics, refreshFirewall, openPath,
} from '../lib/store'
import { formatRelative, hostHue, initials, localIpFor } from '../lib/format'

const addr = ref('')
const busy = ref(false)
const fwBusy = ref(false)

onMounted(() => {
  refreshDiagnostics()
  refreshFirewall()
})

async function add() {
  const a = addr.value.trim()
  if (!a) return
  busy.value = true
  await addPeer(a)
  busy.value = false
  addr.value = ''
}

async function fixFirewall() {
  fwBusy.value = true
  await configureFirewall()
  fwBusy.value = false
}

const myIp = (peerAddr) => localIpFor(state.diag?.interfaces, peerAddr) || 'l\'IP di questo PC'
const fw = computed(() => state.firewall)
const d = computed(() => state.diag)
const publicNet = computed(() => fw.value?.profiles?.some((p) => p.category === 'Public'))
</script>

<template>
  <transition name="fade">
    <div v-if="state.networkOpen" class="backdrop" @mousedown.self="state.networkOpen = false" @keydown.esc="state.networkOpen = false">
      <div class="panel" tabindex="-1">
        <header>
          <Icon name="network" :size="18" />
          <h2>Rete</h2>
          <span class="grow" />
          <button class="btn ghost icon" title="Chiudi (Esc)" @click="state.networkOpen = false"><Icon name="x" :size="16" /></button>
        </header>

        <div class="content">
          <!-- PEERS -->
          <section>
            <div class="sh">
              <h4>PC sulla rete</h4>
              <button class="btn ghost sm" @click="rediscover"><Icon name="refresh" :size="13" /> Cerca di nuovo</button>
            </div>
            <div v-if="!state.peers.length" class="empty dim">
              Nessun PC trovato. Assicurati che LAN File Share sia aperto sull'altro PC e che il firewall sia configurato.
              Se l'altro PC vede questo ma non viceversa (tipico con VPN aziendale attiva), o se il broadcast è bloccato,
              aggiungi l'altro PC manualmente qui sotto: basta una volta, poi viene ricordato.
            </div>
            <div v-for="p in state.peers" :key="p.id" class="peer">
              <span class="av" :style="{ '--h': hostHue(p.name) }">{{ initials(p.name) }}</span>
              <div class="pinfo">
                <div class="pname">
                  {{ p.name }} <span v-if="p.manual" class="chip">manuale</span>
                </div>
                <div class="dim mono small">{{ p.addr }}:{{ p.port }} · v{{ p.version }} · {{ p.files }} file</div>
                <div v-if="p.reverse && !p.error" class="rev small">
                  <Icon name="refresh" :size="12" /> Connessione inversa: {{ p.name }} non accetta connessioni in entrata
                  (VPN o firewall aziendale), quindi è lui ad aprirle verso questo PC. Funziona tutto normalmente.
                </div>
                <div v-if="p.error" class="err small">
                  {{ p.error }}
                  <template v-if="p.online">
                    — {{ p.name }} è visibile ma non accetta connessioni (firewall o VPN aziendale).
                    Su {{ p.name }} apri Rete → "Aggiungi un PC" e inserisci <b class="mono">{{ myIp(p.addr) }}</b>:
                    da lì la connessione si apre in automatico.
                  </template>
                </div>
              </div>
              <span class="status" :class="{ on: p.online }">
                {{ p.online ? 'Online' : `Offline · ${formatRelative(Date.now() - p.seen_ago_ms, state.now)}` }}
              </span>
            </div>
          </section>

          <!-- MANUAL -->
          <section>
            <h4>Aggiungi un PC manualmente</h4>
            <p class="dim small">
              Utile se la scoperta automatica (broadcast UDP) è bloccata dalla rete. Inserisci l'indirizzo IP o il nome del PC;
              basta farlo su uno dei due PC.
            </p>
            <form class="addrow" @submit.prevent="add">
              <input v-model="addr" class="input mono" placeholder="es. 192.168.1.24 oppure PC-BETA" spellcheck="false" />
              <button class="btn primary" :disabled="busy || !addr.trim()"><Icon name="plus" :size="14" /> {{ busy ? 'Connessione…' : 'Aggiungi' }}</button>
            </form>
            <div v-if="state.manualPeers.length" class="manual">
              <span v-for="m in state.manualPeers" :key="m" class="chip mchip">
                <span class="mono">{{ m }}</span>
                <button title="Rimuovi" @click="removePeer(m)"><Icon name="x" :size="11" /></button>
              </span>
            </div>
          </section>

          <!-- FIREWALL -->
          <section>
            <div class="sh">
              <h4>Firewall di Windows</h4>
              <button class="btn ghost sm" @click="refreshFirewall"><Icon name="refresh" :size="13" /> Verifica</button>
            </div>
            <div v-if="!fw" class="dim small">Verifica in corso…</div>
            <div v-else-if="!fw.supported" class="dim small">Non disponibile su questo sistema.</div>
            <template v-else>
              <div class="fw" :class="{ ok: fw.ok }">
                <Icon :name="fw.ok ? 'shieldCheck' : 'shield'" :size="22" />
                <div class="grow">
                  <div class="fwt">{{ fw.ok ? 'Configurato correttamente' : 'Configurazione necessaria' }}</div>
                  <div class="checks small">
                    <span :class="fw.tcp ? 'y' : 'n'">TCP 48910</span>
                    <span :class="fw.udp ? 'y' : 'n'">UDP 48910</span>
                    <span :class="fw.app ? 'y' : 'n'">Regola app</span>
                    <span v-if="fw.block" class="n">{{ fw.block }} regole di blocco</span>
                  </div>
                </div>
                <button v-if="!fw.ok" class="btn primary" :disabled="fwBusy" @click="fixFirewall">
                  <Icon name="shield" :size="14" /> {{ fwBusy ? 'In attesa…' : 'Configura (admin)' }}
                </button>
              </div>
              <div v-for="p in fw.profiles" :key="p.alias + p.name" class="small prof">
                <span class="dim">{{ p.alias }}</span> — {{ p.name }} ·
                <b :class="{ warnc: p.category === 'Public' }">{{ p.category === 'Public' ? 'Rete pubblica' : p.category === 'Private' ? 'Rete privata' : 'Dominio' }}</b>
              </div>
              <p v-if="publicNet" class="dim small">
                La rete è classificata come "pubblica": Windows blocca le connessioni in ingresso finché non vengono create le regole.
                Il pulsante "Configura" le crea per tutti i profili, limitate alla sottorete locale.
              </p>
            </template>
          </section>

          <!-- DIAGNOSTICS -->
          <section v-if="d">
            <div class="sh">
              <h4>Diagnostica</h4>
              <button class="btn ghost sm" @click="refreshDiagnostics"><Icon name="refresh" :size="13" /> Aggiorna</button>
            </div>
            <dl class="diag small">
              <dt>Server TCP</dt>
              <dd :class="d.tcp_listening ? 'y' : 'n'">{{ d.tcp_listening ? `in ascolto su ${state.node?.port}` : d.tcp_error || 'non attivo' }}</dd>
              <dt>Discovery UDP</dt>
              <dd :class="d.udp_listening ? 'y' : 'n'">{{ d.udp_listening ? 'attivo' : d.udp_error || 'non attivo' }}</dd>
              <dt>Interfacce</dt>
              <dd class="mono">{{ d.interfaces.join(' · ') || 'nessuna' }}</dd>
              <dt>Beacon</dt>
              <dd>{{ d.beacons_sent }} inviati · {{ d.beacons_received }} ricevuti<template v-if="d.last_beacon_from"> · ultimo da {{ d.last_beacon_from }}</template></dd>
              <dt>Questo PC</dt>
              <dd>{{ state.node?.name }} · v{{ state.node?.version }}</dd>
              <dt>Download in</dt>
              <dd class="mono">{{ d.download_dir }}</dd>
              <dt>Dati app</dt>
              <dd class="mono">{{ d.data_dir }}</dd>
              <dt>Log</dt>
              <dd>
                <button class="btn sm" @click="openPath(d.data_dir)"><Icon name="folder" :size="13" /> Apri cartella log</button>
                <span class="dim"> lan-file-share.log · crash.log</span>
              </dd>
            </dl>
          </section>
        </div>
      </div>
    </div>
  </transition>
</template>

<style scoped>
.backdrop {
  position: fixed;
  inset: 0;
  z-index: 55;
  display: flex;
  justify-content: flex-end;
  background: rgba(5, 8, 14, 0.5);
  backdrop-filter: blur(2px);
}
.panel {
  width: min(560px, 100vw);
  height: 100%;
  display: flex;
  flex-direction: column;
  background: var(--surface);
  border-left: 1px solid var(--border-strong);
  box-shadow: var(--shadow);
  animation: slide 0.22s var(--ease);
  outline: none;
}
@keyframes slide {
  from {
    transform: translateX(40px);
    opacity: 0;
  }
}
header {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 16px 16px 12px 20px;
  border-bottom: 1px solid var(--border);
}
h2 {
  margin: 0;
  font-family: var(--font-display);
  font-size: 17px;
  font-weight: 650;
}
.grow {
  flex: 1;
  min-width: 0;
}
.content {
  overflow-y: auto;
  padding: 6px 20px 30px;
  user-select: text;
}
section {
  padding: 16px 0;
  border-bottom: 1px solid var(--border);
}
section:last-child {
  border-bottom: 0;
}
.sh {
  display: flex;
  align-items: center;
  justify-content: space-between;
}
h4 {
  margin: 0 0 8px;
  font-size: 12px;
  text-transform: uppercase;
  letter-spacing: 0.06em;
  color: var(--text-dim);
}
.small {
  font-size: 12px;
}
.empty {
  font-size: 12.5px;
  line-height: 1.5;
}
.peer {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 8px 0;
}
.av {
  width: 34px;
  height: 34px;
  flex: none;
  border-radius: 50%;
  display: grid;
  place-items: center;
  font-size: 12px;
  font-weight: 700;
  color: #fff;
  background: linear-gradient(135deg, hsl(var(--h) 65% 52%), hsl(calc(var(--h) + 40) 65% 42%));
}
.pinfo {
  flex: 1;
  min-width: 0;
}
.pname {
  font-weight: 600;
  display: flex;
  align-items: center;
  gap: 6px;
}
.status {
  font-size: 11.5px;
  font-weight: 600;
  color: var(--text-dim);
  white-space: nowrap;
}
.status.on {
  color: var(--ok);
}
.err {
  color: var(--danger);
}
.rev {
  color: var(--info);
  margin-top: 2px;
}
.addrow {
  display: flex;
  gap: 8px;
  margin-top: 10px;
}
.addrow .input {
  flex: 1;
}
.manual {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin-top: 10px;
}
.mchip {
  height: 24px;
  padding-right: 3px;
}
.mchip button {
  border: 0;
  background: transparent;
  color: var(--text-dim);
  display: grid;
  place-items: center;
  width: 18px;
  height: 18px;
  border-radius: 50%;
}
.mchip button:hover {
  background: var(--hover);
  color: var(--danger);
}
.fw {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 12px;
  margin: 4px 0 10px;
  border-radius: var(--radius);
  border: 1px solid color-mix(in srgb, var(--warn) 40%, transparent);
  background: color-mix(in srgb, var(--warn) 8%, transparent);
  color: var(--warn);
}
.fw.ok {
  border-color: color-mix(in srgb, var(--ok) 35%, transparent);
  background: color-mix(in srgb, var(--ok) 7%, transparent);
  color: var(--ok);
}
.fwt {
  font-weight: 650;
  color: var(--text);
}
.checks {
  display: flex;
  flex-wrap: wrap;
  gap: 10px;
  margin-top: 3px;
}
.y {
  color: var(--ok);
}
.n {
  color: var(--danger);
}
.checks .y::before {
  content: '✓ ';
}
.checks .n::before {
  content: '✕ ';
}
.prof {
  margin: 3px 0;
}
.warnc {
  color: var(--warn);
}
.diag {
  display: grid;
  grid-template-columns: 110px 1fr;
  gap: 6px 12px;
  margin: 4px 0 0;
}
.diag dt {
  color: var(--text-dim);
}
.diag dd {
  margin: 0;
  word-break: break-all;
}
</style>
