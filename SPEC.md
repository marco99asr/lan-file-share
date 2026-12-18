# SPEC — LAN File Share 2.0

## Obiettivo

Un exe Windows **portable** (nessuna installazione) che permette a più PC della stessa LAN di vedere e scaricare i file che ciascuno condivide, in tempo reale, senza server centrale e senza copiare i file (zero-copy: si memorizza solo il path assoluto).

## Requisiti funzionali

| # | Requisito | Stato |
|---|---|---|
| F1 | Scoperta automatica dei PC sulla LAN (UDP 48910, heartbeat ≤ 5 s) | ✅ beacon ogni 3 s + subito a ogni modifica |
| F2 | Scoperta funzionante con più schede di rete (VPN, Hyper-V, WSL) | ✅ un broadcast per interfaccia + multicast |
| F3 | Aggiunta manuale di un PC per IP/nome (reti che bloccano il broadcast) | ✅ |
| F4 | Condivisione di file e cartelle via pulsante o drag & drop | ✅ |
| F5 | Elenco unificato in stile Esplora risorse: Nome, Host, Dimensione, Data modifica, Tipo | ✅ elenco + griglia |
| F6 | Aggiornamento automatico (nessun refresh manuale) | ✅ notifica push + polling di sicurezza |
| F7 | Scarica / Apri (file remoto: scarica e apre; locale: apre) | ✅ |
| F8 | Navigazione dentro le cartelle condivise e download di singoli file o sottocartelle | ✅ |
| F9 | Rinomina (fisica sul disco, solo per i propri file) | ✅ |
| F10 | Rimuovi dalla condivisione (il file resta sul disco) | ✅ |
| F11 | Sidebar: "File recenti" in alto, "Log attività globale" in basso | ✅ |
| F12 | Avviso firewall con pulsante che richiede l'elevazione e configura le regole | ✅ |
| F13 | Script `setup_firewall.ps1` e `.bat` | ✅ |
| F14 | Pannello trasferimenti: velocità, tempo rimanente, annulla, apri, mostra nella cartella | ✅ |
| F15 | Trascinare un file dall'app verso Esplora risorse (drag-out) | ⏳ backlog (serve un plugin nativo) |
| F16 | Funzionare anche se un PC non accetta **nessuna** connessione in entrata (VPN/firewall aziendale) | ✅ tunnel inverso: quel PC apre lui le connessioni (serve aggiungere l'altro PC a mano su di lui una volta) |
| F17 | **Condividi e sincronizza** una cartella: chi la sincronizza la scarica e le sue modifiche arrivano al proprietario e a tutti gli altri iscritti | ✅ pull con version vector, conflitti con copia `nome (conflitto PC).ext`, cestino in `.lfs-sync/cestino` (30 giorni) |
| F18 | Sincronizzazione automatica a ogni modifica di un file | ✅ watcher del file system (invio circa 0,3 s dopo il salvataggio) + scansione periodica di sicurezza ogni 4 s |
| F19 | All'avvio, appena un PC della sincronizzazione è raggiungibile, si recuperano gli aggiornamenti | ✅ `wake_peer` a ogni indice ricevuto |
| F20 | Sincronizzare con una cartella già presente sul disco (copia di una sincronizzazione passata o scelta dall'utente) | ✅ unione: file uguali non riscaricati, per ogni file vince la modifica più recente (owner o iscritto), il perdente va nel cestino; i file presenti solo qui diventano nuovi |
| F21 | Scegliere tra "Sincronizza", "Sincronizza con una cartella esistente" e "Scarica soltanto" | ✅ dialog di scelta; "scarica soltanto" = copia una tantum, riga rosso chiaro "scaricata, senza aggiornamenti" |
| F22 | Colori delle righe: sincronizzate giallo chiaro (pulsante Sincronizza giallo acceso), condivise celeste chiaro, scaricate senza aggiornamenti rosso chiaro | ✅ anche il contenuto delle cartelle eredita il colore |
| F23 | IP di questo PC nel tooltip del chip "Questo PC" | ✅ un IP per interfaccia + porta |
| F24 | File identici (stessi byte) non generano mai copie di conflitto né finiscono nel cestino, anche se hanno date diverse | ✅ confronto byte per byte prima di sostituire il file locale |
| F26 | Le reti locali (Wi-Fi, cavo Ethernet, anche cavo diretto senza DHCP) hanno la precedenza sulle VPN | ✅ interfacce classificate (LAN / VPN / virtuali); beacon solo sulle LAN più broadcast di sottorete; un PC visto anche in LAN si contatta in LAN; ricerca TCP della propria /24 se UDP non passa |
| F27 | Barra dei menu in stile desktop (File, Modifica, Visualizza, Rete, Info) e finestra dei log | ✅ Alt+lettera apre un menu; Info › Log… (Ctrl+L) mostra la coda di `lan-file-share.log` aggiornata ogni 2 s, con filtro per livello e per testo, "Segui", "Copia tutto" e "Copia filtrate" |
| F25 | Cartelle di sviluppo escluse dalla sincronizzazione: `.git`, `.svn`, `.hg`, `node_modules`, `__pycache__`, `.venv`; esclusi anche database e log dell'app (`lan_share.db*`, `lan-file-share*.log`) | ✅ ogni PC tiene la sua copia; non vengono né inviate né cancellate |

## Requisiti non funzionali

- **Prestazioni**:
  - trasferimenti in streaming a blocchi da 256 KiB, con keep-alive e pool di connessioni;
  - gzip al volo solo per i tipi comprimibili;
  - ripresa dei download interrotti (HTTP Range);
  - cartelle scaricate con 4 file in parallelo;
  - lista UI virtualizzata (decine di migliaia di righe).
- **Affidabilità**:
  - scrittura su `.lfspart` e rename finale;
  - 4 tentativi con backoff;
  - peer offline dopo 12 s senza risposta;
  - riallineamento automatico dell'indice per revisione (`rev`) ed ETag.
- **Sicurezza**:
  - accetta connessioni solo da IP privati/LAN;
  - nessun path assoluto esposto;
  - protezione da path traversal;
  - regole firewall limitate a `localsubnet`.
- **Portabilità**:
  - exe + `WebView2Loader.dll`;
  - dati accanto all'exe se scrivibile, altrimenti in `%LOCALAPPDATA%\LanFileShare`.
- **UX**:
  - tema scuro/chiaro automatico;
  - scorciatoie da tastiera (Invio, F2, Canc, Backspace, Ctrl+A, Ctrl+F, F5, frecce);
  - messaggi d'errore comprensibili in italiano.

## Parametri

| Parametro | Valore |
|---|---|
| Porta | 48910 TCP (HTTP/1.1 API + file) e UDP (discovery) |
| Multicast | 239.255.77.77:48910 |
| Beacon | ogni 3 s, `{"proto":"lfs1","node":{id,name,port,version},"rev":N}` |
| Peer offline | 12 s senza beacon o risposta a `/hello` |
| Peer dimenticato | 30 min offline (salvo i peer manuali) |
| Tunnel inversi | 2 connessioni di scorta per peer online, chiuse e rinnovate dopo 75 s di inattività; il client le considera valide per 60 s |
| Fallback al tunnel | dopo un connect diretto fallito si usano solo i tunnel per 120 s (attesa massima di un tunnel: 5 s) |
| Sync: ciclo / attesa dopo un evento | 4 s (fallback) / 300 ms |
| Sync: cestino | `.lfs-sync/cestino` e `.lfs-sync/tmp` svuotati appena tutti i membri sono in pari (al più tardi dopo 30 giorni) |
| Variabili d'ambiente | `LFS_PORT`, `LFS_DATA_DIR`, `RUST_LOG` |
