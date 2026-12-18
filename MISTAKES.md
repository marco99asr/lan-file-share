# MISTAKES — errori trovati e lezioni da non dimenticare

## Un file che fallisce non deve bloccare tutta la cartella
L'adozione di una cartella esistente pubblicava i file "solo qui" solo dopo un'applicazione *completa* del manifest remoto: un file perennemente in modifica (il log dell'app, output di build) la impediva per sempre e i file nuovi del subscriber non arrivavano mai all'owner. Le decisioni vanno prese per file, mai "tutto o niente". E l'app non deve sincronizzare i propri file (db, log): se sta dentro la cartella si crea un loop di log.

## Client VPN che filtrano la LAN
Quando un client VPN filtra completamente il traffico locale (tramite Windows Filtering Platform / WFP), un PC può raggiungere il router ma nessun altro host della LAN, in nessuna direzione, anche con rotte on-link corrette e rotta host esplicita: legare il socket alla scheda Wi-Fi/Ethernet non aggira il filtro. Diagnosi rapida: dall'altro PC aprire `http://<ip-peer>:48910/api/v1/hello`. Non va aggirato: è una policy di sicurezza del client VPN (richiede disconnessione temporanea o split tunnel / local LAN access).

## Perché nella v1 i PC non si vedevano

| Causa | Effetto | Correzione v2 |
|---|---|---|
| Non c'era nessun server TCP né scambio dell'indice: solo un broadcast UDP | Anche se il beacon arrivava, i file non comparivano | Server HTTP su 48910 + `/api/v1/index` |
| Broadcast inviato solo premendo un pulsante | Nessun heartbeat: i PC non si scoprivano mai da soli | Beacon ogni 3 s e a ogni modifica |
| Un broadcast su 255.255.255.255 esce solo dalla scheda con la route migliore (spesso VPN, Hyper-V o WSL) | Il pacchetto non arrivava mai sulla LAN vera | Un socket per ogni IPv4 locale + multicast + unicast ai peer noti |
| Regole firewall solo per i profili Private/Domain | Con la rete classificata "Pubblica" (frequente) tutto bloccato | Regole `profile=any remoteip=localsubnet` |
| Prompt del firewall chiuso con "Annulla" | Windows crea regole di **blocco** per l'exe, che vincono sulle regole allow | `delete rule name=all program=<exe>` prima di aggiungere le regole |
| Exe copiato da solo sull'altro PC | Con la toolchain GNU l'app non parte senza `WebView2Loader.dll` | Pacchetto portable con exe + dll |
| Script `.ps1` / `.bat` malformati o con opzioni errate | Gli script non funzionavano | Riscritti e verificati |
| SQLite aperto a ogni chiamata | Lentezza, lock | Una connessione (`Mutex`) in WAL |

## Ambiente di build

- **Stack HTTP minimale (`http.rs`)**: scritto a mano sopra `tokio::net`, riduce le dipendenze e consente build completamente offline (`--offline` / `CARGO_NET_OFFLINE=true`).
- `socket2` 0.6: il metodo si chiama `set_tcp_nodelay`, non `set_nodelay`.
- Il linker GNU, nei build di test, può avvisare di "multiple manifests": è innocuo.
- Se il repository si trova in una cartella sincronizzata in cloud o con spazi/trattini nel percorso, conviene impostare `CARGO_TARGET_DIR` fuori dalla cartella per evitare lock e errori di `windres`.

## Bug di sviluppo da ricordare

- Evitare find/replace automatici su sottostringhe brevi (es. `_id: &str` può colpire `item_id`).
- `finish()` del download non copiava il flag `compressed` quando il download finiva prima del primo tick di progresso: il test e2e l'ha scoperto. Lo stato finale va sempre impostato in `finish()`.
- In Vue, `.btn:first-of-type` agisce sul tipo di elemento, non sulla classe: per spingere elementi a destra si usa uno spacer `flex: 1`.
- In `FileList` la riga intercetta `contextmenu` con `.stop`, altrimenti scatta anche il menu "sfondo" dello scroller.
- **Exe "Impossibile raggiungere questa pagina"**: un `cargo build --release` lanciato a mano, senza `--features custom-protocol`, produce una build di *sviluppo*. Quella build non incorpora `dist/` e carica `devUrl` (`http://localhost:1420`), che a Vite spento non risponde. Usare sempre `npm run app:build`, oppure `cargo build --release --features custom-protocol`. Lo script di packaging rifiuta un exe che non contiene il bundle Vite. Nota: la stringa `localhost:1420` è presente anche nelle build corrette, perché la config è incorporata: non va usata come controllo.
- **Crash su "Scarica" (v2.0.0)**: `download`, `rename_share` e `remove_shares` erano comandi Tauri *sincroni*, quindi eseguiti sul thread principale, che non ha un runtime Tokio. Al loro interno `tokio::spawn` andava in panic e, con `panic = "abort"`, l'app si chiudeva. I test non lo vedevano perché girano sempre dentro un runtime. Correzioni:
  - comandi resi `async`;
  - `util::spawn`, che usa il runtime corrente o quello globale di Tauri: non usare mai `tokio::spawn` nel codice raggiungibile dai comandi;
  - `panic = "unwind"`;
  - panic registrati in `crash.log`;
  - test `commands_from_thread_without_runtime`.
- **File nuovi che non comparivano sull'altro PC**: il peer riceveva i beacon UDP (quindi risultava "online"), ma il pull TCP dell'indice falliva per il firewall dell'altro PC, e l'errore non compariva nella UI. Correzioni:
  - `notify` porta l'indice completo: chi riceve lo applica senza dover aprire una connessione verso il mittente;
  - l'errore di raggiungibilità appare nella barra dei PC, nel banner e nel pannello Rete;
  - test `pushed_index_visible_without_pull`.
- **PC che vede gli altri ma non viene visto, e da cui non si scarica (v2.0.1)**: quando un firewall restrittivo o un client VPN scarta *tutte* le connessioni in entrata dalla LAN, le connessioni in uscita continuano a funzionare. Sintomi:
  - l'altro PC vede questo, ma questo non vede l'altro;
  - l'altro vede i file di questo (indice via push), ma non riesce a scaricarli;
  - al contrario (questo scarica dall'altro, dopo averlo aggiunto manualmente) funziona.

  Soluzione (v2.1.0): **tunnel inverso** (`tunnel.rs`). Ogni nodo apre connessioni in uscita verso i peer online, le promuove con `GET /api/v1/tunnel` (101) e serve HTTP su di esse; il peer le usa dal suo pool. Test `reverse_tunnel_when_inbound_blocked`.
  - Su Windows un connect verso una porta chiusa impiega circa 2 s (ritenta il SYN dopo il RST): la presenza di tunnel va ricontrollata *dopo* il tentativo diretto fallito, non prima.
  - La scoperta automatica dal PC bloccato resta impossibile (non riceve i beacon UDP): l'altro PC va aggiunto manualmente su di lui, una volta sola. La UI lo spiega e indica l'IP da inserire.

## Sincronizzazione (v2.2.0)

- **Vincitore di un conflitto che registra il vettore unito**: se il nodo vincente registrava subito `merge(vv)` per la propria versione, il perdente vedeva poi un vettore *dominante* (RemoteNewer) e sovrascriveva la sua modifica senza copia di conflitto. Il vincitore non deve fare nulla; solo il perdente unisce, salva la copia e propaga. Test `concurrent_edit_converges_with_conflict_copy`.
- **Adozione di una cartella esistente**: i file trovati sul disco vanno scansionati *senza* versione e non vanno serviti finché non sono riconciliati; altrimenti un vecchio file locale con un vettore nuovo batte la versione più recente degli altri.

## Ambiente / strumenti

- `npm test` con `cargo test --manifest-path src-tauri/Cargo.toml` non legge `src-tauri/.cargo/config.toml` (la config si cerca dalla cwd). Lo script fa `cd src-tauri && cargo test`.
- **Deadlock nascosto in un `log::info!`**: `lock(&f.inner).x` usato come argomento di formattazione tiene il guard fino alla fine dell'istruzione; un secondo `f.name()`/`f.members()` nello stesso log riprende lo stesso `Mutex` (non rientrante) e il worker si blocca. Gli argomenti vengono valutati solo se il livello è attivo: senza logger i test passavano, nell'app reale (livello info) si sarebbe bloccata. Prendere il lock una volta sola in un blocco; provare i test anche con `RUST_LOG=lan_file_share=info cargo test -- --nocapture`.
- **Errori della sync a livello `debug`**: nel log dell'app (livello info) non compariva nulla e un fallimento reale non era diagnosticabile. Stato, file ricevuti/saltati con il motivo, modifiche locali ed errori di manifest sono a livello info/warn.
- **Conflitti falsi**: decidere solo con version vector e mtime trasforma ogni file copiato in momenti diversi (stessi byte, date diverse) in un conflitto o in un file nel cestino. Prima di sostituire un file locale confrontare il contenuto (`same_content`).
- **Cartelle di sviluppo sincronizzate**: `.git` e `node_modules` cambiano in blocco su ogni PC. Sincronizzarli produce migliaia di conflitti e può corrompere il repository. Sono in `IGNORED_DIRS` e vengono potati nella scansione con `filter_entry`.
- **Togliere path dalla sincronizzazione**: non devono diventare cancellazioni. Le entry vanno dimenticate al caricamento (`Folder::new`), altrimenti la scansione successiva le marca come eliminate e gli altri PC le cancellano.
- **Interfacce VPN con metrica bassa**: con una VPN attiva, il traffico broadcast e multicast non legato a un'interfaccia può uscire dal tunnel VPN, e un peer visto prima dalla VPN restava legato a quell'indirizzo. Le interfacce vanno classificate (descrizione, tipo, prefisso /32) e le LAN vanno preferite (`discovery::classify`, `addr_rank`).
- **Proxy nelle prove di rete**: se `HTTP_PROXY` è impostato nell'ambiente, `curl` indirizza anche gli IP LAN verso il proxy. Usare `curl --noproxy '*'`. Il client HTTP dell'app è scritto a mano e non usa proxy di sistema.
