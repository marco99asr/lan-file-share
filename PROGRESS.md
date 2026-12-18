# PROGRESS — LAN File Share

## v2.5.0 — Pulizia automatica cestino e file temporanei di sync
- `.lfs-sync/cestino` e `.lfs-sync/tmp` si svuotano automaticamente appena un ciclo di sincronizzazione termina senza errori con tutti i membri raggiungibili allineati. La pulizia dopo 30 giorni resta come paracadute per le sincronizzazioni che non arrivano mai in pari.
- 28 test Rust verdi (gli e2e verificano anche la pulizia automatica di cestino e tmp a sync completata).

## v2.4.2 — Adozione robusta per singolo file e protezione file dell'app
- **Fix adozione cartelle esistenti**: in precedenza i file "solo locali" di una cartella adottata venivano pubblicati solo dopo l'applicazione integrale del manifest remoto; un singolo file bloccato o in scrittura impediva la pubblicazione degli altri. Ora la riconciliazione decide per singolo file: appena arriva un manifest, i file assenti sugli altri nodi vengono pubblicati subito.
- **Esclusione file interni dell'app**: database (`lan_share.db*`) e log (`lan-file-share*.log`) sono sempre esclusi dalla sincronizzazione, evitando loop di scrittura se l'eseguibile portable risiede in una cartella sincronizzata.
- 28 test Rust verdi (nuovo test e2e `adopted_files_reach_owner_despite_a_failing_file`).

## v2.4.1 — Rilevamento blocchi LAN da VPN
- Se dopo 20 s nessun peer risulta online ed è presente un'interfaccia VPN attiva, il banner segnala che la VPN attiva potrebbe filtrare il traffico LAN e suggerisce i rimedi (disconnessione temporanea o split tunnel / local LAN access).
- `vpnNames()` in `format.js` estrae i nomi dei client VPN più comuni dalle descrizioni delle schede di rete.

## v2.4.0 — Barra dei menu desktop e finestra Log
- Barra dei menu completa in alto: **File** (condividi, scarica, cartella download, Esci), **Modifica** (selezione, rinomina, rimuovi), **Visualizza** (elenco/icone, ordinamento, trasferimenti, aggiorna), **Rete** (PC e diagnostica, cerca di nuovo, firewall), **Info** (Log…, cartella dei dati, Informazioni).
- **Info › Log…** (`Ctrl+L`): visualizzatore in tempo reale della coda di `lan-file-share.log` con colori per livello, filtri (tutti / avvisi ed errori / solo errori, ricerca testo), modalità "Segui", aggiornamento ogni 2 s, **Copia tutto** e **Copia filtrate**.
- Nuovi comandi Tauri `read_log`, `quit_app`. 27 test verdi.

## v2.3.0 — Priorità alle reti locali (LAN-first)
- Interfacce di rete classificate (`LAN` / `VPN` / `Virtuale`) tramite `GetAdaptersAddresses`.
- Beacon UDP inviati solo sulle interfacce LAN, inclusi broadcast di sottorete (instradati on-link indipendentemente dalla metrica delle altre schede).
- Preferenza automatica per l'indirizzo LAN di un peer anche se inizialmente osservato da un'altra interfaccia.
- Scansione TCP di fallback sulla propria `/24` quando nessun peer risponde in LAN (utile su reti con broadcast UDP filtrato).
- Diagnostica e log mostrano il tipo di ogni interfaccia rilevata. 27 test verdi.

## v2.2.1 — Confronto byte per byte ed esclusione cartelle di sviluppo
- Confronto byte per byte prima di sostituire un file locale: file identici con timestamp diversi non generano più copie di conflitto né finiscono nel cestino.
- Esclusione automatica di `.git`, `.svn`, `.hg`, `node_modules`, `__pycache__`, `.venv` da scansione, watcher e manifest.
- Log della sincronizzazione arricchiti con stato, azioni, file saltati e motivi. 23 test verdi.

## v2.2.0 — Condividi e sincronizza cartelle
- **Sincronizzazione bidirezionale P2P** (`sync.rs`): ogni cartella condivisa può essere sincronizzata tra più PC senza nodo centrale (modello pull con version vector per path).
- **Watcher automatico**: le modifiche partono circa 0,3 s dopo il salvataggio (con scansione di sicurezza ogni 4 s) e si riallineano subito all'avvio appena un membro torna online.
- **Gestione conflitti**: copia sicura `nome (conflitto PC).ext` e cestino locale `.lfs-sync/cestino`.
- **Adozione di cartelle esistenti**: è possibile collegare una cartella già presente sul disco unendo i contenuti senza riscaricare file uguali.
- **Modalità di scelta**: "Sincronizza", "Sincronizza con una cartella esistente" o "Scarica soltanto" (evidenziata in rosso chiaro se non sincronizzata).
- **Codifica visiva**: giallo chiaro per cartelle sincronizzate, celeste chiaro per condivisioni standard, tooltip con gli IP locali. 21 test verdi.

## v2.1.0 — Tunnel inversi per connessioni in entrata bloccate
- **Tunnel inverso** (`tunnel.rs`, `GET /api/v1/tunnel` → `101 Switching Protocols`): consente a un PC che non accetta connessioni in entrata dalla LAN (firewall restrittivo o client VPN) di aprire connessioni in uscita verso i peer online, sulle quali il peer può richiedere indici, file e cartelle alla stessa velocità di una connessione diretta.
- Indicazione dedicata "connessione inversa" nel pannello Rete e suggerimenti guidati quando un peer è visibile ma non raggiungibile. 11 test verdi.

## v2.0.1 — Stabilità e visibilità degli errori di rete
- Comandi Tauri resi `async`, introduzione di `util::spawn`, `panic = "unwind"`, scrittura log su `lan-file-share.log` e `crash.log`.
- L'indice completo viaggia all'interno della notifica push `/api/v1/notify` per propagazione immediata anche in presenza di blocchi asimmetrici.
- Errori di raggiungibilità esposti chiaramente nei chip dei PC, nel banner e nel pannello Rete. 10 test verdi.

## v2.0.0 — Riscrittura completa
- **Backend Rust + Tauri 2**: server HTTP/1.1 custom su porta 48910, discovery multi-interfaccia (broadcast per scheda + multicast + unicast), heartbeat 3 s, push delle modifiche con revisione `rev` ed ETag, peer manuali, gestione firewall Windows con elevazione UAC, SQLite WAL.
- **Motore di trasferimento**: streaming a blocchi da 256 KiB, keep-alive e pool di connessioni, gzip on-the-fly per file comprimibili, ripresa con HTTP Range, retry con backoff, download parallelo cartelle (4 file contemporanei), annullamento e progresso in tempo reale.
- **UI Vue 3**: stile Esplora risorse con lista virtualizzata e vista griglia, sidebar con file recenti e log attività, chip dei PC, ricerca, ordinamento, selezione multipla, drag & drop, pannello trasferimenti, pannello Rete/Diagnostica, tema chiaro e scuro.
- **Script firewall** `.ps1`/`.bat` con auto-elevazione e packaging portable automatizzato.

## Backlog
- [ ] Drag-out dall'app verso Esplora risorse.
- [ ] Rinomina e rimozione di file remoti (oggi consentite solo al proprietario per sicurezza).
- [ ] CSP restrittiva in `tauri.conf.json`.
- [ ] Autenticazione opzionale con PIN condiviso o gruppo per reti non fidate.
- [ ] Anteprima immagini e miniature.
- [ ] Icona dell'app personalizzata e firma digitale dell'eseguibile.
- [ ] Upload diretto verso un altro PC ("Invia a…").
- [ ] Supporto IPv6.
