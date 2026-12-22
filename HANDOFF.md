# HANDOFF.md — Stato del progetto

Ultimo aggiornamento: **2026-12-22**.

Questo file raccoglie lo stato tecnico del repository per consentire a una nuova sessione AI di riprendere il lavoro senza perdere decisioni e vincoli. Eventuali appunti personali o log di pulizia della singola macchina vanno tenuti in `HANDOFF.local.md` (ignorato da Git).

## Stato del repository

- **Versione**: Tergo `1.8.0` (`Cargo.toml`, `publish = false`, Rust edition 2021)
- **Branch principale**: `main`
- **Remoto**: `https://github.com/Andrea17982/tergo`
- **Artefatti esclusi da Git**: `/target/`, `*.pdb`, `/*.exe`, `HANDOFF.local.md`

## 1.8.0 · Interfaccia grafica bilingue

La build produce solo `tergo-gui.exe` con `cargo build --release`. Rimossi il menu console, il binario CLI e i relativi script PowerShell. Le istruzioni sulle versioni precedenti hanno valore storico. La GUI usa la lingua di Windows fino alla scelta esplicita IT/EN. Il selettore del tour e quello nella barra laterale condividono la preferenza `language`. Per i README usare `TERGO_GUI_README=1` insieme a `TERGO_GUI_CAPTURE`. I dati sono sintetici.

## Funzionalita' completate (1.0 -> 1.7)

- **1.0**: motore di pulizia cache/temp sicuro (`temp`, `updater`, `dumps`, `browser`, `devcache`, `prefetch`), pool worker (`min(max(logical/4, 2), 8)`), menu console e CLI.
- **1.1**: rilevamento residui AppData con prove incrociate (registro, Program Files, Menu Start, Appx/WinGet, PATH/shim, processi, app dentro AppData, radici unita' fisse, Android Studio `product-info.json`), esclusioni locali opzionali da `%LOCALAPPDATA%\Tergo\esclusioni.txt` e quarantena reversibile con `manifest.tsv` (`L` / `K` / `--quarantine-orphans`).
- **1.2**: menu `W` Pulizia disco di Windows (`cleanmgr`, Cestino, shader cache GPU, dump sistema/WER, `DISM`, stato Storage Sense) e fix prove PATH/shim (comandi interni alla candidata e shim `.cmd/.bat` orfani ignorati).
- **1.3**: pulizia completa guidata `F` / `--full` in 6 fasi con conferme `SI/no` + voci `W` 6 (Delivery Optimization) e 7 (Docker prune).
- **1.4**: pulizia facoltativa delle sessioni AI concluse (`A` / `--sessions`) via `winsqlite3.dll` dinamico (`src/sqlite.rs`), oltre alla UI nativa GPU opzionale `tergo-gui.exe` (`src/gui/main.rs`, GPUI 0.3.0, feature `gui`).
- **1.5**: diagnostica "perché è protetto" (`--explain`, `X`, `D` in `L`, UI GUI), Pulizia disco `cleanmgr /sageset`+`/sagerun`+`/autoclean` + stato/Impostazioni Sensore memoria (`--windows`, `--cleanmgr`, `--storage-sense`, `W` `8`/`9`/`A`/`S`/`M`), `devcache` modulare con 14 sottovoci (`--dev-extra`, `--dev-all`, `D`) e `readonly` opt-in (`--include-readonly`), browser estesi (Arc, Opera/Opera GX, LibreWolf, Waterfox, Zen, Floorp, WebView2), `SquirrelTemp` e `CrashReportClient`, affinamento `orphans.rs` (token larghi rimossi, prefisso `>= 7`, IDE JetBrains via `product-info.json`, shim orfani in quarantena con `L → H` / `--quarantine-shims`, `--recent-questionable`) e parità completa in `tergo-gui.exe` (5 tab incl. `Windows`, soglia età, `devcache` modulare, "in forse" e shim interattivi, escluse, quarantena selettiva, UAC).
- **1.5.1**: completamento dei punti rimasti aperti in 1.5.0. `--full`/`F` senza admin propone subito il riavvio UAC (mantenendo `--age-hours`, `--dev-extra`, `--recent-questionable` via `ui::full_elevated_params`, usato anche da `--elevate --full`) e, se si prosegue, apre comunque `cleanmgr /d` (voci utente; il pulsante di sistema chiede UAC da solo). Elementi "in forse" selezionabili anche da console: `L → F` (SI/no per ognuno, helper `choose_questionable_interactive` condiviso con la Fase 6) e `--quarantine-questionable LISTA [--yes]` (solo nomi espliciti, fail-closed su nomi sconosciuti o ambigui). Fix: `read_line` rimuove il BOM UTF-8 che Windows PowerShell antepone all'input in pipe (il primo comando non veniva riconosciuto e `tests/e2e-orphans.ps1` falliva se lanciato da PowerShell). E2E aggiornati: `e2e-full.ps1` (nuovi prompt UAC/cleanmgr, richiede utente standard) ed `e2e-orphans.ps1` (passi 5–6 sugli "in forse").
- **1.6.0**: `tergo-gui.exe` riscritta da GPUI a **rust-glass 0.4** (`Cargo.toml`: feature `gui = ["dep:rust-glass"]`, profilo `gui` con `opt-level = 3`). Interfaccia minimale in stile Apple: barra laterale in vetro con 6 pagine (`--tab=all|clean|windows|sessions|appdata|quarantine`), righe stile Impostazioni, tema chiaro/scuro letto da `AppsUseLightTheme` (sola lettura), barra d'azione flottante. Nuova pagina **Tutto in uno** (predefinita): ogni pagina produce un piano di `Step` (`plan_clean`, `plan_windows`, `plan_sessions`, `plan_appdata`, `plan_purge`) e `plan_all` li unisce nell'ordine quarantene reversibili → pulizie → strumenti Windows → Cestino → eliminazione definitiva dalla quarantena, con una sola conferma. Default solo voci sicure/reversibili (Cestino, sessioni, DISM, Docker, sagerun/autoclean e svuotamento quarantena opt-in). Lavoro su thread dedicato (`mpsc` + `Waker` di rust-glass, nessun consumo CPU a finestra ferma); prima di ogni quarantena viene ripetuta un'analisi fresca e si spostano solo gli elementi ancora idonei. `TERGO_GUI_CAPTURE=<cartella>` salva schermate BMP headless in sola lettura (sviluppo/documentazione). Fix: tutti i processi esterni passano da `win::command`, che da un processo senza console (la GUI) imposta `CREATE_NO_WINDOW`; prima l'analisi della GUI faceva lampeggiare ~14 finestre di terminale (`git status` per le sessioni, `cmd /C opencode`, `docker version`). Da `tergo.exe` la console resta ereditata.

## 1.7.1: correzioni dopo revisione (22/12/2026)

- **Quarantena**: eliminazione e ripristino rifiutano radice, lotto o elemento reindirizzati dopo l'anteprima (`orphans::OpenBatch`, `win::Pinned`). Una quarantena la cui radice e' una junction non viene piu' elencata ne' usata per queste azioni.
- **Cosa occupa spazio**: controllo di reparse point e attributi cloud prima di enumerare ogni cartella, radici comprese.
- **Storico**: ricrescita solo con analisi fresca; registrate anche le operazioni riuscite senza byte noti (Docker, DISM, sessioni nei database) e i byte degli shim. Righe 1.7.0 ancora leggibili. Un codice di uscita diverso da zero degli strumenti esterni e' ora un avviso (DISM 3010 = riuscito, serve un riavvio).
- **Scadenza quarantena**: 30 giorni completi al secondo (piu' un'ora per l'ora legale), date impossibili ignorate, suffissi `-N` gestiti.

## 1.7.0: analisi a parti, cache, spazio, storico, scadenza quarantena (22/12/2026)

- **Risultati progressivi**: `scan_parts` consegna ogni analisi appena finisce. Una scheda e' utilizzabile quando le sue parti sono `Fresh`; Tutto in uno le aspetta tutte. Dopo una pulizia il riepilogo compare subito e l'analisi riparte da sola.
- **Ultima analisi** (`src/gui/cache.rs`): mostrata all'apertura solo se permessi e soglie coincidono, mai utilizzabile per agire. "In forse" e residui inclusi; shim, cartelle protette e sessioni protette compaiono con l'analisi nuova.
- **Cosa occupa spazio** (`src/space.rs`): in sola lettura, avviata alla prima apertura della scheda.
- **Storico** (`src/gui/history.rs`): pulizie della GUI e ricrescita rispetto alla misura fatta dopo l'ultima Pulizia sicura (almeno un giorno).
- **Scadenza quarantena**: dopo 30 giorni proposta con conferma, rimandabile di 30 giorni.
- Verifiche: 30 unit test + 8 GUI + 1 con GPU (clic, pulizia in cartella finta, storico, cache), Clippy, 4 E2E, catture chiaro/scuro. Non provate dal vivo: voci admin.

## GUI: preferenze, tour e rifiniture (22/12/2026, incluse in 1.7.0)

- `src/gui/prefs.rs`: scelte ricordate in `%LOCALAPPDATA%\Tergo\preferenze-gui.txt` (`chiave=valore`, scrittura atomica solo quando cambia qualcosa). Le voci che richiedono admin, Docker o un profilo sageset conservano la preferenza anche quando non sono disponibili: appaiono spente e i piani le ignorano. "In forse" e selezione della quarantena non vengono mai ricordate.
- Tour iniziale di sei passi (`TOUR`), riapribile da **Tutto in uno > Preferenze**, dove si ripristinano anche i valori predefiniti.
- Rifiniture: titoli lunghi accorciati in base allo spazio reale (`fit_text`), barra d'azione allineata alla colonna, pulsanti uniformi, stato "Tutto in ordine", indicatore di rianalisi, riepilogo compatto, data in quarantena.
- `TERGO_GUI_CAPTURE` salva anche tour, riepilogo, avanzamento e caricamento; `TERGO_GUI_SIZE=LxA` cambia le dimensioni.

## Icona Spazio (21/12/2026)

- Sorgente in `assets/tergo.svg`. Per rigenerare ICO (10 dimensioni), RGBA 64x64 e banner README dalla root, con Node.js e `@resvg/resvg-js` 2.6.2 disponibili, eseguire `node assets/icona.cjs`. Le risorse generate sono versionate.
- `build.rs` incorpora l'ICO nei due binari tramite `rc.exe` del Windows SDK e usa lo stesso `win::command` dell'app, estratto in `src/win/command.rs`. La GUI usa il buffer RGBA per finestra e barra laterale. Nessuna dipendenza runtime aggiunta.
- Verificati i due profili di build, l'estrazione delle icone dai file EXE, la cattura GUI in sola lettura, 29 test unitari e Clippy per console e GUI. Nessuna nuova release pubblicata.

## Documentazione

Il README raccoglie i primi comandi. `GUIDA.md` contiene le opzioni, le regole di sicurezza, lo schema e i test. Il banner animato riprende Spazio e rispetta `prefers-reduced-motion`. Verificati rendering a 375 e 880 px e collegamenti locali.

## Test e toolchain

- Toolchain verificata: `rustc 1.100.1` / `cargo 1.100.1` (`stable-x86_64-pc-windows-msvc`). `rust-glass 0.4` (GUI) richiede `rustc >= 1.90`.
- Unit test: 32 `#[test]` nella libreria, 11 nella GUI e 1 `#[ignore]` con GPU.
- Script E2E isolati in `tests/`: `e2e.ps1`, `e2e-orphans.ps1`, `e2e-full.ps1` (gestisce Cestino vuoto o pieno), `e2e-sessions.ps1`.

## Prossimi passi possibili

- Supportare eventuali formati persistenti futuri di Antigravity CLI o Copilot.
- Opzione profilo/configurazione portabile senza `-C target-cpu=native` per release precompilate.

## Template aggiornamento a fine sessione

- Data e commit / branch
- Modifiche effettuate (file toccati e comportamento)
- Verifiche eseguite (comandi e risultati reali)
- Prossimi passi aperti

## Documentazione GitHub · 22 dicembre 2026

README bilingue con prima scansione, quarantena e collegamenti alla guida. Entrambe le versioni usano assets/hero.svg con l’icona Spazio di assets/tergo.svg.

## Verifiche 1.8.0

Superati 31 test del motore, 12 test grafici senza GPU e 2 prove su GPU. Verificati cambio lingua con clic, riavvio, otto schede a 860×600 in entrambe le lingue e flusso su dati temporanei. Clippy superato. Per la release Windows x64 sono stati usati RUSTFLAGS con CRT statico e /OPT:REF, /OPT:ICF senza target-cpu=native.
