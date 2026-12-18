# ARCHITECTURE — LAN File Share 2.0

```
┌──────────────────────── PC A ────────────────────────┐        ┌──────── PC B ────────┐
│ Vue 3 UI  ──invoke()──▶  Tauri commands (main.rs)     │        │                      │
│   ▲   lfs://changed / lfs://transfer                  │        │                      │
│   └──────────────  Core (core.rs) ◀──────────────┐    │  UDP   │                      │
│                     │  shares / peers / events   │    │ beacon │                      │
│     discovery.rs ───┼── broadcast+multicast ─────┼────┼───────▶│ discovery.rs         │
│     server.rs  ◀────┼── HTTP /api/v1/* ──────────┼────┼────────│ http::Client         │
│     transfer.rs ────┼── GET /file (Range, gzip) ─┼────┼───────▶│ server.rs            │
│     db.rs (SQLite WAL)                            │    │        │                      │
└───────────────────────────────────────────────────────┘        └──────────────────────┘
```

## Backend (`src-tauri/src`)

| Modulo | Ruolo |
|---|---|
| `main.rs` | Comandi Tauri (tra cui `read_log` e `quit_app` per il menu), avvio dei task (server, discovery, loop UI/sync/rescan), beacon "bye" all'uscita |
| `core.rs` | Stato condiviso: condivisioni locali, peer, eventi, revisione `rev`. Propagazione delle modifiche, sync, snapshot per la UI |
| `discovery.rs` | Beacon UDP: un socket per ogni IPv4 locale verso 255.255.255.255 (esce davvero da quella scheda), più multicast e unicast verso i peer noti/manuali. Ricezione → `Core::observe` |
| `server.rs` | Route HTTP: `/api/v1/hello`, `/index` (gzip + ETag/304), `POST /notify`, `/tree/{id}`, `/file/{id}?p=` (Range/206, gzip in streaming) e pagina `/` |
| `http.rs` | HTTP/1.1 minimale scritto a mano (server keep-alive + client con pool). Esiste perché hyper non è compilabile offline (vedi MISTAKES) |
| `tunnel.rs` | Tunnel inversi: tiene 2 connessioni in uscita di scorta verso ogni peer online e serve HTTP su di esse, per i PC che non accettano connessioni in entrata |
| `transfer.rs` | Download: `.lfspart` → rename, ripresa con Range, retry/backoff, decompressione gzip, cartelle con 4 file in parallelo, progresso a circa 7 Hz |
| `sync.rs` | Cartelle sincronizzate: manifest con version vector per path, worker per cartella (scan → pull dai membri → commit → notify), watcher `notify`, adozione di cartelle esistenti, snapshot "scarica soltanto" |
| `discovery.rs` | Interfacce classificate con `GetAdaptersAddresses` (LAN / VPN / virtuali, prefisso); beacon UDP solo sulle LAN (255.255.255.255 + broadcast di sottorete + multicast); `addr_rank` usato da `Core::observe` per preferire l'IP LAN di un peer; `sweep_loop`: se nessun peer è online in LAN, GET `/api/v1/hello` su tutta la propria /24 (attesa 30 s → 5 min) |
| `net.rs` | Helper JSON/gzip sopra `http::Client` |
| `db.rs` | SQLite (WAL): `shares`, `activity` (max 1000), `manual_peers`, `meta`, `sync_folders`, `sync_entries`, `sync_snapshots`. Migrazione dal DB v1 |
| `firewall.rs` | Stato tramite PowerShell (JSON); configurazione con `netsh` elevato (UAC) |
| `util.rs` | IP LAN, `safe_join` anti-traversal, nomi file, walk delle cartelle, path dei dati |
| `model.rs` | Tipi serializzati (protocollo e UI) |
| `e2e.rs` | Test con due nodi reali su loopback (porte 48931–48936), incluso un nodo senza listener raggiunto solo via tunnel |

### Propagazione delle modifiche (niente refresh manuale)

1. Una modifica locale (condividi, rinomina, rimuovi, rescan) chiama `Core::local_changed()`, che:
   - incrementa `rev`;
   - invia subito un beacon UDP;
   - fa `POST /api/v1/notify` a ogni peer online (con eventi del log);
   - segnala `ui_dirty`.
2. La notify contiene anche l'indice completo (fino a 2000 elementi). Chi la riceve lo applica direttamente: niente round trip, e funziona anche se non può aprire connessioni verso il mittente.
3. Il peer che riceve beacon o notify con un `rev` diverso da quello noto scarica `GET /api/v1/index` (gzip, `If-None-Match`).
4. `run_ui_loop` raggruppa le modifiche (80 ms) ed emette `lfs://changed`. La UI rilegge `get_snapshot` una volta sola.
5. Rete di sicurezza:
   - il `run_sync_loop` (ogni 2 s) interroga `/hello` sui peer silenziosi da almeno 5 s;
   - i peer passano offline dopo 12 s;
   - i peer offline vengono ritentati ogni 10 s;
   - la UI fa comunque un refresh ogni 15 s.

Risultato misurato nel test e2e: propagazione in circa 30 ms.

### Tunnel inversi (PC che non accettano connessioni in entrata)

Alcuni PC (con firewall restrittivi, client VPN o policy di rete) scartano ogni connessione in entrata dalla LAN, ma possono aprirne in uscita. Una connessione TCP aperta però trasporta dati in entrambe le direzioni:

1. `tunnel::run` mantiene per ogni peer online 2 connessioni di scorta: `GET /api/v1/tunnel?id=<me>&port=<p>` → `101 Switching Protocols`.
2. Il server del peer (`Body::Upgrade`) stacca il socket e lo mette nel pool del suo `http::Client` (`adopt_tunnel`), con chiave l'indirizzo che usa per raggiungerci.
3. Chi ha aperto il tunnel ci serve sopra le normali route HTTP (`serve_tunnel` → `server::route`). Quando una connessione viene usata, ne apre subito un'altra di scorta.
4. Il client cerca prima una connessione nel pool (diretta o tunnel). Se non c'è, prova il connect diretto e, se fallisce, aspetta un tunnel per al massimo 5 s. Dopo un fallimento va direttamente sui tunnel per 120 s.
5. `UiPeer.reverse` = "raggiungibile solo via tunnel": la UI lo mostra come informazione, non come errore.

Il tunnel ha la stessa velocità di una connessione diretta. Il caso normale non cambia: i tunnel esistono anche lì e vengono usati, senza effetti collaterali.

### Cartelle sincronizzate (`sync.rs`)

Route: `GET /api/v1/sync/{sid}/manifest` (gzip, ETag), `GET …/file?p=`, `POST …/join|leave` (solo owner), `POST …/changed`.

- **Modello**: ogni path ha un version vector (`vv`), `by`, size, mtime, flag `deleted`/`dir`. Nessun nodo è autorevole: ognuno fa *pull* dai manifest degli altri membri e confronta i vettori (Equal / LocalNewer / RemoteNewer / Concurrent).
- **Ciclo del worker**: scan locale → `diff_local` (bump del proprio contatore sui path cambiati) → per ogni membro raggiungibile `plan` + `apply_manifest` (download in `.lfs-sync/tmp`, rename, il vecchio file nel cestino) → commit sul DB → `POST changed` agli altri.
- **Risveglio**: `wake` (notify da un peer, `wake_peer` quando un peer torna raggiungibile, anche all'avvio), `touched` (watcher del file system, poi 300 ms di assestamento per salvataggi tipo Office), timer di 4 s di sicurezza (unità di rete).
- **Conflitti** (vettori concorrenti): vince `(mtime, by)` più alto. Il vincitore non fa nulla; il perdente salva la sua versione come `nome (conflitto PC).ext`, prende quella del vincitore con il vettore unito e la propaga. Il vincitore, quando riceve il vettore unito per il suo stesso contenuto, lo registra soltanto. Modifica contro cancellazione: vince la modifica.
- **Adozione di una cartella esistente** (`join` con cartella già presente): finché nessuna entry è versionata, il nodo non owner scansiona con vettore vuoto. Contro ogni entry remota: stessa size e |Δmtime| < 2 s → registra il vettore remoto; mtime locale più recente → vettore unito + bump; altrimenti scarica (il locale va nel cestino). Appena arriva un manifest, i path che nessun membro ha (o ha cancellato) vengono versionati e pubblicati subito; quelli in comune restano senza vettore finché il loro confronto riesce: la decisione è per file, un file che fallisce non blocca gli altri.
- **Contenuto identico**: prima di sostituire un file (anche in conflitto o in adozione) `apply_file` confronta i byte scaricati con il file locale; se sono uguali registra solo la nuova versione e allinea l'mtime, senza copia di conflitto né cestino.
- **Pulizia di `.lfs-sync`**: a fine ciclo, se lo stato è `idle` e tutti i membri raggiungibili hanno risposto con un manifest applicato per intero, `empty_meta` cancella `cestino/` e `tmp/`. `prune_trash` (30 giorni) resta come riserva.
- **Mai sincronizzati**: oltre a `IGNORED_DIRS` e ai file temporanei di Office, il db (`lan_share.db*`) e il log (`lan-file-share*.log`) dell'app, che può stare dentro una cartella sincronizzata.
- **Esclusioni**: `IGNORED_DIRS` (`.git`, `node_modules`, …) è potato dalla scansione e dal watcher; le entry già registrate sotto quei path vengono dimenticate al caricamento (non cancellate sugli altri PC).
- **Scarica soltanto**: download normale della cartella, `sync_snapshots` ricorda che la cartella è stata presa senza iscrizione (UI rosso chiaro). Un `join` successivo cancella il flag.

### Download

- Per i file si invia `Accept-Encoding: gzip` solo se l'estensione è comprimibile (testi, csv, json, sql, log…). Il server comprime al volo (livello 1) su un thread dedicato, con un canale limitato (backpressure).
- Se esiste `.lfspart`, si riprende con `Range: bytes=N-`; in caso di 416 si riparte da zero.
- Una cartella viene scaricata così: `GET /tree/{id}`, poi download dei file con concorrenza 4 sotto `Downloads\LAN File Share\<nome> (n)`.

### Sicurezza

- Il server accetta solo IP privati, loopback e link-local (`is_lan_ip`).
- I peer vedono solo `id` e path relativi. `safe_join` canonicalizza e verifica che il path risultante resti dentro la radice condivisa.
- Rinomina e rimozione agiscono solo sulle proprie condivisioni.

### Robustezza
- Dal codice raggiungibile dai comandi Tauri non si chiama mai `tokio::spawn`: si usa `util::spawn` (i comandi sincroni girano sul main thread, che non ha un runtime).
- `panic = "unwind"`: un panic resta confinato nel suo task. Il panic hook scrive `crash.log` e il log va in `lan-file-share.log` nella cartella dati.

## Frontend (`src`)

| File | Ruolo |
|---|---|
| `lib/api.js` | Bridge Tauri (invoke/listen/drag&drop/dialog) + mock completo per `npm run dev` nel browser |
| `lib/store.js` | Store reattivo unico. Gli array grandi stanno in `shallowRef` (nessun proxy profondo). Derivati: `rows`, `hosts`, `recentFiles`, selezione, breadcrumb. Contiene tutte le azioni |
| `lib/format.js`, `lib/fileTypes.js` | Formattazione (Intl in cache) e classificazione dei tipi di file |
| `App.vue` | Layout, scorciatoie da tastiera, empty state, overlay del drop |
| `components/FileList.vue` | Elenco virtualizzato (righe da 40 px, overscan 8) e griglia (`content-visibility: auto`) |
| `components/AppSidebar.vue` | File recenti + log attività |
| `components/DeviceBar.vue` | Chip dei PC (filtro per host, tooltip di "Questo PC" con gli IP locali), cerca, aggiungi PC |
| `components/Toolbar.vue` | Breadcrumb, ricerca, vista, azioni sulla selezione, condividi |
| `components/StatusBanner.vue` | Il problema di connettività più importante, con il pulsante per risolverlo |
| `components/MenuBar.vue` | Barra dei menu (File, Modifica, Visualizza, Rete, Info): richiama le azioni dello store; Alt+lettera, Esc, Ctrl+L; dialogo "Informazioni" |
| `components/LogWindow.vue` | Info › Log: comando `read_log` (ultimo MB di `lan-file-share.log`, prima riga parziale scartata) ogni 2 s, filtri, Copia tutto (clipboard API con fallback `execCommand`) |
| `components/NetworkDialog.vue` | Peer, peer manuali, firewall, diagnostica |
| Colori delle righe | `tintOf()` in `store.js` → classi `tint-sync` / `tint-share` / `tint-snap` in `FileList.vue`, variabili `--tint-*` in `theme.css` (sfondi a strati: il colore resta visibile con hover e selezione) |
| `components/TransferPanel.vue`, `ContextMenu.vue`, `DialogHost.vue` (confirm / prompt / choice), `ToastHost.vue`, `Icon.vue`, `FileIcon.vue` | Componenti di supporto |

## Packaging

`npm run app:build` esegue `tauri build --no-bundle` e poi `scripts/package-portable.mjs`, che produce:

```
dist-portable/LanFileShare/        lan-file-share.exe, WebView2Loader.dll, setup_firewall.bat/.ps1, LEGGIMI.txt
dist-portable/LanFileShare-<ver>-portable.zip
```
