// Assembles the portable distribution:
//   dist-portable/LanFileShare/
//     lan-file-share.exe
//     WebView2Loader.dll      (required by the GNU toolchain build!)
//     setup_firewall.bat / .ps1
//     LEGGIMI.txt
// and a zip next to it. Run after `tauri build --no-bundle`.

import { existsSync, mkdirSync, copyFileSync, rmSync, writeFileSync, readFileSync, statSync, readdirSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { execFileSync } from 'node:child_process'
import { homedir } from 'node:os'

const root = join(dirname(fileURLToPath(import.meta.url)), '..')
const tauriDir = join(root, 'src-tauri')

function targetDir() {
  if (process.env.CARGO_TARGET_DIR) return process.env.CARGO_TARGET_DIR
  const cfg = join(tauriDir, '.cargo', 'config.toml')
  if (existsSync(cfg)) {
    const m = readFileSync(cfg, 'utf8').match(/target-dir\s*=\s*"([^"]+)"/)
    if (m) return m[1]
  }
  return join(tauriDir, 'target')
}

const candidates = [
  join(targetDir(), 'release'),
  join(targetDir(), 'x86_64-pc-windows-gnu', 'release'),
  join(homedir(), '.cargo-target', 'lan-file-share', 'release'),
]
const rel = candidates.find((d) => existsSync(join(d, 'lan-file-share.exe')))
if (!rel) {
  console.error('lan-file-share.exe non trovato. Esegui prima: npm run app:build')
  process.exit(1)
}

// Guard: an exe built without the `custom-protocol` feature loads the Vite dev
// server (localhost:1420) and shows "Impossibile raggiungere questa pagina".
// (devUrl is always present in the embedded config, so check instead that the
// hashed Vite bundle name from dist/ is embedded in the binary.)
const bundle = readdirSync(join(root, 'dist', 'assets')).find((f) => /^index-.*\.js$/.test(f))
if (!bundle || !readFileSync(join(rel, 'lan-file-share.exe')).includes(bundle)) {
  console.error(
    'ERRORE: lan-file-share.exe è una build di SVILUPPO (non contiene la UI e cerca http://localhost:1420).\n' +
      'Ricompila con "npm run app:build" (oppure cargo build --release --features custom-protocol).',
  )
  process.exit(1)
}

const version = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8')).version
const outRoot = join(root, 'dist-portable')
const out = join(outRoot, 'LanFileShare')
try {
  rmSync(out, { recursive: true, force: true })
} catch (e) {
  console.error(`ERRORE: impossibile sovrascrivere ${out} (${e.code}).
Chiudi LAN File Share se è aperto da quella cartella e riprova.`)
  process.exit(1)
}
mkdirSync(out, { recursive: true })

copyFileSync(join(rel, 'lan-file-share.exe'), join(out, 'lan-file-share.exe'))
const dll = join(rel, 'WebView2Loader.dll')
if (existsSync(dll)) copyFileSync(dll, join(out, 'WebView2Loader.dll'))
else console.warn('ATTENZIONE: WebView2Loader.dll non trovato: con toolchain GNU l\'exe non parte senza!')
for (const f of ['setup_firewall.bat', 'setup_firewall.ps1']) copyFileSync(join(tauriDir, f), join(out, f))

writeFileSync(
  join(out, 'LEGGIMI.txt'),
  `LAN File Share ${version} - versione portable
=========================================

1. Copia l'intera cartella sul PC (lan-file-share.exe + WebView2Loader.dll devono stare insieme).
2. Avvia lan-file-share.exe.
3. Se compare l'avviso "firewall", premi "Configura firewall" nell'app
   (oppure esegui setup_firewall.bat come amministratore).
4. Fai lo stesso sull'altro PC: i due PC si trovano da soli in pochi secondi.
   Se la rete blocca il broadcast, usa "Aggiungi PC" e inserisci l'IP dell'altro PC.

Porta usata: 48910 TCP (trasferimenti) e UDP (scoperta).
I dati dell'app (database) vengono salvati accanto all'exe se la cartella è scrivibile,
altrimenti in %LOCALAPPDATA%\\LanFileShare.
I download finiscono in %USERPROFILE%\\Downloads\\LAN File Share.
`.replace(/\n/g, '\r\n'),
)

const zip = join(outRoot, `LanFileShare-${version}-portable.zip`)
rmSync(zip, { force: true })
try {
  execFileSync('powershell.exe', ['-NoProfile', '-Command', `Compress-Archive -Path '${out}' -DestinationPath '${zip}' -CompressionLevel Optimal`], { stdio: 'inherit' })
} catch {
  console.warn('Zip non creato (Compress-Archive non disponibile).')
}

const mb = (p) => (existsSync(p) ? (statSync(p).size / 1048576).toFixed(1) + ' MB' : '-')
console.log(`\nPortable pronto: ${out}`)
console.log(`  exe ${mb(join(out, 'lan-file-share.exe'))}   zip ${mb(zip)}`)
