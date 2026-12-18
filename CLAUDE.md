# CLAUDE.md — istruzioni per agenti e contributori

LAN File Share: app desktop portable per Windows (Tauri 2 + Rust + Vue 3) che condivide e sincronizza file tra PC della stessa LAN, senza copiarli (si condivide il path originale) e senza server centrale.

Leggi prima: `SPEC.md` (requisiti), `ARCHITECTURE.md` (architettura), `MISTAKES.md` (lezioni apprese), `PROGRESS.md` (changelog e backlog).

## Comandi

| Cosa | Comando |
|---|---|
| UI in browser con dati mock | `npm run dev` → http://localhost:1420 (mock in `src/lib/api.js`) |
| App in sviluppo | `npm run app:dev` |
| Test Rust (unit + e2e a 2 nodi) | `npm test` (`cargo test` in `src-tauri`) |
| Build exe portable + zip | `npm run app:build` → `dist-portable/` |
| Solo frontend | `npm run build` |

## Note di build

- **Client/server HTTP senza dipendenze pesanti**: HTTP/1.1 è implementato direttamente in `src-tauri/src/http.rs` (zero dipendenze da hyper/axum/reqwest, compilabile anche in ambienti offline con `CARGO_NET_OFFLINE=true`).
- Con la toolchain **x86_64-pc-windows-gnu**, l'eseguibile richiede `WebView2Loader.dll` accanto a sé. Lo script `scripts/package-portable.mjs` la copia automaticamente nel pacchetto portable; non distribuire l'exe da solo.
- Se la cartella del progetto si trova dentro una directory sincronizzata in cloud o con spazi/trattini nel percorso (che possono creare problemi a `windres` su GNU), imposta la variabile d'ambiente `CARGO_TARGET_DIR` verso un percorso locale breve.

## Convenzioni

- Testi UI e messaggi d'errore in **italiano**; codice e commenti in inglese.
- Comandi Tauri: `snake_case` in Rust, argomenti `camelCase` lato JS (`invoke('rename_share', { id, newName })`).
- Eventi backend → UI: `lfs://changed` (nessun payload, debounce 80 ms → la UI rilegge `get_snapshot`) e `lfs://transfer` (payload `TransferInfo`).
- Mai esporre path assoluti ai peer: solo `id` + path relativi validati con `util::safe_join`.
- Ogni modifica locale passa da `Core::local_changed()` (bump `rev` + beacon + notify ai peer + evento UI).
- Build di release solo con `npm run app:build` o `cargo build --release --features custom-protocol`: senza la feature l'exe cerca `http://localhost:1420` e mostra "Impossibile raggiungere questa pagina" (vedi `MISTAKES.md`).
- Prima di chiudere una modifica: `npm test` e `npm run build` devono passare.
