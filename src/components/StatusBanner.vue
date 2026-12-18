<script setup>
// Shows the single most important connectivity problem, with a fix action.
import { computed, ref } from 'vue'
import Icon from './Icon.vue'
import { state, configureFirewall } from '../lib/store'
import { localIpFor, vpnNames } from '../lib/format'

const dismissed = ref(new Set())
const busy = ref(false)
// Give discovery (beacons + /24 sweep) time before blaming the VPN.
const settled = ref(false)
setTimeout(() => (settled.value = true), 20000)

const banner = computed(() => {
  const d = state.diag
  const fw = state.firewall
  let b = null
  if (d && !d.tcp_listening && d.tcp_error) {
    b = { id: 'tcp', kind: 'error', title: 'Il server di condivisione non è partito', text: `${d.tcp_error}. Forse un'altra copia di LAN File Share è già aperta.` }
  } else if (fw?.supported && !fw.ok) {
    const pub = fw.profiles?.some((p) => p.category === 'Public')
    b = {
      id: 'fw', kind: 'warn', title: 'Il firewall di Windows blocca la condivisione',
      text: `${pub ? 'La rete è classificata come pubblica. ' : ''}${fw.block ? 'Ci sono regole che bloccano l\'app. ' : ''}Gli altri PC non riescono a vedere questo computer.`,
      action: 'Configura firewall',
    }
  } else if (state.peers.some((p) => p.online && p.error)) {
    const badPeers = state.peers.filter((p) => p.online && p.error)
    const bad = badPeers.map((p) => p.name)
    const who = bad.length > 1 ? 'quei PC' : bad[0]
    const ip = localIpFor(state.diag?.interfaces, badPeers[0].addr)
    b = {
      id: 'reach:' + bad.join(','), kind: 'warn', title: `${bad.join(', ')}: visibile ma non raggiungibile`,
      text: `${who} non accetta connessioni (firewall o VPN aziendale), quindi i suoi file non si possono scaricare. `
        + `Soluzione: su ${who} apri Rete → "Aggiungi un PC" e inserisci ${ip ? ip : "l'IP di questo PC"}. Da lì il collegamento si apre in automatico.`,
      action: 'Dettagli', net: true,
    }
  } else if (settled.value && state.ready && !state.peers.some((p) => p.online) && vpnNames(state.localIps).length) {
    // A connected VPN client often filters all LAN traffic regardless of
    // routes: say so instead of the generic hint.
    const vpns = vpnNames(state.localIps)
    const list = vpns.join(' e ')
    b = {
      id: 'vpn:' + vpns.join(','), kind: 'warn', title: `Nessun PC trovato: la VPN ${list} potrebbe bloccare la rete locale`,
      text: `Molte VPN aziendali, quando sono connesse, scartano il traffico verso gli altri PC della LAN (anche se le rotte sono corrette). `
        + `Prova a scollegare la VPN mentre usi l'app, oppure chiedi all'IT di abilitare l'accesso alla rete locale ("split tunnel" / "local LAN access").`,
      action: 'Dettagli', net: true,
    }
  } else if (state.ready && !state.peers.length) {
    b = {
      id: 'alone', kind: 'info', title: 'Nessun altro PC trovato per ora',
      text: 'Apri LAN File Share sull\'altro PC. Se non compare entro qualche secondo (es. VPN aziendale attiva su questo PC), aggiungilo manualmente con il suo indirizzo IP.',
      action: 'Aggiungi PC', net: true,
    }
  }
  return b && !dismissed.value.has(b.id) ? b : null
})

async function act(b) {
  if (b.net) {
    state.networkOpen = true
    return
  }
  busy.value = true
  await configureFirewall()
  busy.value = false
}
function dismiss(b) {
  dismissed.value = new Set([...dismissed.value, b.id])
}
</script>

<template>
  <transition name="fade">
    <div v-if="banner" class="banner" :class="banner.kind">
      <Icon :name="banner.kind === 'info' ? 'info' : banner.id === 'fw' ? 'shield' : 'alert'" :size="18" />
      <div class="txt">
        <b>{{ banner.title }}</b>
        <span>{{ banner.text }}</span>
      </div>
      <button v-if="banner.action" class="btn sm" :class="{ primary: banner.kind !== 'info' }" :disabled="busy" @click="act(banner)">
        {{ busy ? 'In attesa del consenso…' : banner.action }}
      </button>
      <button class="btn ghost icon sm" title="Nascondi" @click="dismiss(banner)"><Icon name="x" :size="14" /></button>
    </div>
  </transition>
</template>

<style scoped>
.banner {
  --c: var(--info);
  display: flex;
  align-items: center;
  gap: 12px;
  margin: 10px 18px 0;
  padding: 10px 10px 10px 14px;
  border-radius: var(--radius);
  border: 1px solid color-mix(in srgb, var(--c) 35%, transparent);
  background: color-mix(in srgb, var(--c) 9%, var(--surface));
  color: var(--c);
}
.banner.warn {
  --c: var(--warn);
}
.banner.error {
  --c: var(--danger);
}
.txt {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-wrap: wrap;
  gap: 2px 8px;
  font-size: 12.5px;
  color: var(--text-2);
}
.txt b {
  color: var(--text);
  font-weight: 650;
}
</style>
