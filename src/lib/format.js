// Formatting helpers (cached Intl formatters: creating them is expensive).

const UNITS = ['B', 'KB', 'MB', 'GB', 'TB']

export function formatSize(bytes) {
  if (bytes == null || Number.isNaN(bytes)) return '—'
  if (bytes < 1024) return `${bytes} B`
  let v = bytes
  let i = 0
  while (v >= 1024 && i < UNITS.length - 1) {
    v /= 1024
    i++
  }
  return `${v >= 100 ? v.toFixed(0) : v >= 10 ? v.toFixed(1) : v.toFixed(2)} ${UNITS[i]}`
}

export function formatSpeed(bps) {
  if (!bps || bps < 1) return ''
  return `${formatSize(Math.round(bps))}/s`
}

export function formatEta(remaining, bps) {
  if (!bps || bps < 1 || !remaining) return ''
  const s = Math.round(remaining / bps)
  if (s < 60) return `${s}s`
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`
}

const dateFmt = new Intl.DateTimeFormat('it-IT', {
  day: '2-digit',
  month: '2-digit',
  year: 'numeric',
  hour: '2-digit',
  minute: '2-digit',
})
const timeFmt = new Intl.DateTimeFormat('it-IT', { hour: '2-digit', minute: '2-digit' })
const rtf = new Intl.RelativeTimeFormat('it', { numeric: 'auto', style: 'short' })

/** Unix seconds -> "09/12/2026, 14:32" */
export function formatDate(secs) {
  if (!secs) return '—'
  return dateFmt.format(new Date(secs * 1000))
}

/** Unix ms -> "14:32" */
export function formatTime(ms) {
  if (!ms) return ''
  return timeFmt.format(new Date(ms))
}

/** Unix ms -> "2 min fa" (now passed in so callers stay reactive) */
export function formatRelative(ms, now = Date.now()) {
  if (!ms) return ''
  const diff = Math.round((ms - now) / 1000)
  const abs = Math.abs(diff)
  if (abs < 45) return 'adesso'
  if (abs < 3600) return rtf.format(Math.round(diff / 60), 'minute')
  if (abs < 86400) return rtf.format(Math.round(diff / 3600), 'hour')
  if (abs < 86400 * 7) return rtf.format(Math.round(diff / 86400), 'day')
  return dateFmt.format(new Date(ms)).split(',')[0]
}

const collator = new Intl.Collator('it', { numeric: true, sensitivity: 'base' })
export const compareNames = (a, b) => collator.compare(a, b)

/** Deterministic hue for a host name (avatar colors). */
export function hostHue(name = '') {
  let h = 0
  for (let i = 0; i < name.length; i++) h = (h * 31 + name.charCodeAt(i)) >>> 0
  return h % 360
}

export function initials(name = '') {
  const parts = name.replace(/[^A-Za-z0-9]+/g, ' ').trim().split(' ').filter(Boolean)
  if (parts.length === 0) return '?'
  if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase()
  return (parts[0][0] + parts[parts.length - 1][0]).toUpperCase()
}

/** This PC's IPv4 on the same subnet as `peerAddr` (interfaces: "ip/prefix name (kind)", LAN first). */
export function localIpFor(interfaces = [], peerAddr = '') {
  const ips = (interfaces || []).map((s) => s.split(' ')[0].split('/')[0]).filter((ip) => ip && !ip.startsWith('169.254.'))
  const net = (ip) => ip.split('.').slice(0, 3).join('.')
  return ips.find((ip) => net(ip) === net(peerAddr)) || ips[0] || ''
}

// Known VPN clients, matched on the adapter description in the interface
// labels built by discovery.rs ("ip/prefix name - desc (VPN, ...)").
const VPN_CLIENTS = [
  [/anyconnect|cisco/i, 'Cisco AnyConnect'],
  [/check ?point/i, 'Check Point'],
  [/fortinet|forti/i, 'FortiClient'],
  [/pangp|globalprotect|palo alto/i, 'GlobalProtect'],
  [/openconnect/i, 'OpenConnect'],
  [/tap-windows|openvpn/i, 'OpenVPN'],
  [/wireguard/i, 'WireGuard'],
  [/zscaler/i, 'Zscaler'],
]

/** Friendly names of the active VPNs, e.g. ["WireGuard", "OpenVPN"]. */
export function vpnNames(interfaces = []) {
  const out = []
  for (const s of interfaces || []) {
    if (!/\(VPN\b/.test(s)) continue
    const hit = VPN_CLIENTS.find(([re]) => re.test(s))
    const name = hit ? hit[1] : 'VPN'
    if (!out.includes(name)) out.push(name)
  }
  return out
}
