<p align="center">
  <img src="assets/hero.svg" alt="SlimClean — pulitore Windows minimale in Rust" width="100%" />
</p>

# SlimClean

Un pulitore Windows piccolo, leggibile e prudente, scritto in **Rust puro**.

L'obiettivo è semplice: liberare spazio reale (cache, updater dimenticati, residui in `AppData`, vecchie sessioni AI concluse) **senza** comportamento da "tweaker", **senza** toccare registro, servizi o file personali e **senza** chiedere fiducia cieca. Ogni modifica parte da una scansione in sola lettura; tutto ciò che non è chiaramente rigenerabile finisce in una quarantena reversibile con manifest.

- **Console (`slimclean.exe`)**: ~632 KB, CRT statico, zero dipendenze esterne (solo DLL di sistema Windows + `winsqlite3.dll` caricata dinamicamente quando serve), nessuna rete, nessun installer.
- **UI nativa GPU opzionale (`slimclean-gui.exe`)**: ~7,9 MB, costruita con **GPUI 0.3** (Direct3D 11 + DirectWrite, nessuna WebView) tramite `--features gui`. Il binario console non dipende da GPUI.

---

## Come ragiona sulla sicurezza

<p align="center">
  <img src="assets/pipeline.svg" alt="Pipeline di sicurezza: analisi sola lettura, soglia eta, verifica handle e prove, azione sicura o quarantena" width="100%" />
</p>

1. **Solo radici autorizzate** derivate da `%LOCALAPPDATA%`, `%APPDATA%`, `%SystemRoot%` e `Program Files`. Mai Desktop, Documenti, Download o intere unità.
2. **Soglia d'età doppia**: un file cache è idoneo solo se *sia* creazione *sia* ultima modifica sono più vecchie della soglia (default 7 giorni, minimo 24 ore). Per i residui AppData la soglia sale a 30 giorni (90 per le voci "in forse", tranne i backup `_bak`).
3. **Cancellazione via handle, mai `remove_dir_all`**: ogni file viene aperto con `CreateFileW(DELETE, ..., FILE_FLAG_OPEN_REPARSE_POINT)` e rimosso con `SetFileInformationByHandle` (`src/win.rs::delete_file_safe`). File bloccati o in sola lettura vengono saltati. Symlink e junction non vengono mai seguiti né rimossi; si eliminano solo cartelle vuote dal basso verso l'alto.
4. **Fail-closed dove c'è ambiguità**: se non si riesce a leggere l'elenco processi, il `cwd` di una sessione AI o una cartella candidata, l'elemento viene saltato.
5. **Quarantena reversibile**: residui AppData e file sessioni vengono spostati in `%LOCALAPPDATA%\SlimClean\Quarantena\batch-YYYYMMDD-HHMMSS\` con `manifest.tsv` e rollback in caso di errore. Il ripristino non sovrascrive mai una cartella ricomparsa nel frattempo.
6. **Servicing Windows delegato**: `WinSxS`, `Windows Update`, `Delivery Optimization` e `Docker` passano solo dagli strumenti ufficiali (`cleanmgr`, `DISM`, `Delete-DeliveryOptimizationCache`, `docker system prune --force` senza `-a`/`--volumes`). Registro, SysMain e WSL non vengono modificati.

---

## Avvio rapido

```powershell
# Build console (zero dipendenze esterne)
cargo build --release

# Uso principale
.\target\release\slimclean.exe                              # menu interattivo
.\target\release\slimclean.exe --scan                       # analisi sola lettura
.\target\release\slimclean.exe --clean                      # anteprima categorie sicure (exit 2)
.\target\release\slimclean.exe --clean --yes                # pulisce solo categorie sicure
.\target\release\slimclean.exe --clean --yes --only devcache
.\target\release\slimclean.exe --quarantine-orphans         # anteprima residui AppData
.\target\release\slimclean.exe --sessions                   # anteprima sessioni AI concluse
.\target\release\slimclean.exe --full                       # flusso guidato con conferme SI/no
.\target\release\slimclean.exe --elevate --full             # stesso flusso con UAC
```

Opzioni principali: `--all` (solo con `--clean`), `--only LISTA`, `--age-hours N` (24–43800, default 168), `--yes`, `--help`, `--version`. I comandi in anteprima escono con codice `2` senza modificare nulla; con `--yes` escono con `0` (tutto riuscito) o `1` (errori o voci saltate al ricontrollo).

### UI nativa GPU (opzionale)

```powershell
# Richiede rustc >= 1.100.1 (GPUI 0.3 usa std::mem::DropGuard)
cargo build --profile gui --features gui --bin slimclean-gui
.\target\gui\slimclean-gui.exe                              # tab: clean | sessions | appdata | quarantine
```

Copre le 4 schede principali (categorie, sessioni AI, residui AppData, quarantena) con conferme modali e operazioni in background. Le operazioni di servicing (`W`), `--full` e il ripristino selettivo restano nella console.

---

## Cosa gestisce

### Categorie cache/temp

| # | Chiave | Cosa tocca | Default |
|---|---|---|---|
| 1 | `temp` | `%LOCALAPPDATA%\Temp` oltre la soglia | sì |
| 2 | `updater` | `%LOCALAPPDATA%\*-updater` (`installer.exe`, `current.blockmap`, `pending\`) | sì |
| 3 | `dumps` | `CrashDumps\*.dmp` e report WER utente | sì |
| 4 | `browser` | Cache profili Chromium/Firefox e `INetCache` (salta browser in esecuzione) | sì |
| 5 | `devcache` | `uv`, `npm-cache`, `NuGet\v3-cache`, `electron`, `electron-builder`, `pip` | no |
| 6 | `prefetch` | `C:\Windows\Temp` e `C:\Windows\Prefetch\*.pf` (admin; SysMain intatto) | no |

### Residui AppData e quarantena (`L`, `K`, `--quarantine-orphans`)

Invece di indovinare dal nome, incrocia più prove: registro di disinstallazione (32/64 bit), `Program Files` e `Programs`, Menu Start, pacchetti Appx/WinGet, eseguibili in `PATH` e directory CLI comuni, processi in esecuzione, app installate dentro `AppData`, cartelle progetto nelle radici dei drive fissi e `product-info.json` per Android Studio. Un comando nel `PATH` interno alla stessa cartella candidata viene ignorato, così come gli shim `.cmd/.bat` che puntano a file inesistenti.

Tutto ciò che supera i controlli e ha almeno 30 giorni di inattività viene spostato in quarantena con `manifest.tsv`; i casi ambigui (produttori noti o nomi generici) finiscono tra gli "in forse" e vengono proposti uno per uno solo in `--full`. Per esclusioni personalizzate locali (senza toccare il sorgente) è possibile creare `%LOCALAPPDATA%\SlimClean\esclusioni.txt` con un nome cartella per riga (`#` per commenti, case-insensitive).

### Sessioni AI concluse (`A`, `--sessions`)

| CLI | Azione | Reversibile |
|---|---|---|
| Claude Code | sposta transcript, cartella sorella, `file-history` e `session-env` in quarantena | sì (`K`) |
| Codex | sposta transcript in `sessions\` e `archived_sessions\` in quarantena | sì (`K`) |
| OpenCode | chiama `opencode api DELETE /api/session/<id>` (API ufficiale del server attivo) | no |
| Lumen | elimina da `lumen.db` con `PRAGMA foreign_keys=ON` solo a app chiusa | no |
| Antigravity CLI, Copilot | solo segnalazione (nessuna modifica) | — |

Una sessione è idonea solo se non attiva, ferma da oltre 24 ore (`SESSION_GRACE_HOURS`), con `cwd` leggibile e con `git status --porcelain --untracked-files=no` pulito. Configurazioni, credenziali, plugin e file di progetto non vengono mai toccati.

### Menu console

`1`–`6` attiva/disattiva categorie · `S`/`T`/`N` selezioni rapide · `I` dettaglio · `G` soglia giorni · `R` rianalizza · `P` pulisci · `L` residui AppData · `A` sessioni AI · `K` quarantena (ripristina `R` / elimina `E` con `ELIMINA`) · `F` flusso completo guidato · `W` Pulizia disco Windows (`cleanmgr`, Cestino, shader cache GPU, dump sistema/WER, DISM, Delivery Optimization, Docker) · `E` eleva UAC · `Q` esci.

---

## Architettura per chi sviluppa

```text
src/
  lib.rs          esporta i moduli condivisi tra console e GUI
  main.rs         parsing CLI e codici di uscita
  cleaner.rs      categorie cache/temp, scan/clean, radici extra
  diskcleanup.rs  cleanmgr, DISM (mai /ResetBase), DO, Docker, shader, dump sistema
  orphans.rs      prove incrociate AppData, voci "in forse", quarantena con manifest
  sessions.rs     filtri sessioni AI, quarantena file, API OpenCode, DB Lumen
  sqlite.rs       wrapper dinamico su winsqlite3.dll (no dipendenze C)
  win.rs          FFI Win32 (delete_file_safe, registro, processi, UAC, Cestino)
  ui.rs           menu console e runner CLI (--scan, --clean, --full, --sessions)
  gui/main.rs     UI nativa GPU GPUI (solo con --features gui)

tests/
  e2e.ps1         categorie cache/temp in sandbox isolata
  e2e-orphans.ps1 ciclo residui AppData -> quarantena -> ripristino -> purge
  e2e-full.ps1    flusso guidato --full con PATH minimo e risposte miste
  e2e-sessions.ps1 sessioni AI, protezioni git/PID e flag invalidi
```

### Come leggere la codebase in 5 minuti

1. Parti da `src/win.rs::delete_file_safe` per capire il contratto di cancellazione sicura.
2. Guarda `src/cleaner.rs` (`scan_all`, `clean_cats`) per la pipeline multithread (`worker_count = min(max(logical/4, 2), 8)`).
3. Leggi `src/orphans.rs` per il modello di prove incrociate e il formato `manifest.tsv` della quarantena (`quarantine_items`, `quarantine_external`, `restore_items`, `purge_items`).
4. Passa a `src/sessions.rs` e `src/sqlite.rs` per vedere come vengono verificati processi, stato git e API prima di toccare una sessione.

---

## Test e portabilità

```powershell
cargo test                                         # 25 unit test
cargo clippy --all-targets -- -D warnings
cargo clippy --features gui --bin slimclean-gui -- -D warnings
pwsh -NoProfile -File .\tests\e2e.ps1
pwsh -NoProfile -File .\tests\e2e-orphans.ps1
pwsh -NoProfile -File .\tests\e2e-full.ps1
pwsh -NoProfile -File .\tests\e2e-sessions.ps1
```

Gli script E2E creano `USERPROFILE`/`APPDATA`/`LOCALAPPDATA` temporanei e non toccano dati reali. Se `pwsh` non è installato, si può usare Windows PowerShell verificando la compatibilità.

> **Nota di compilazione (`.cargo/config.toml`)**: la configurazione include `-C target-cpu=native`, `+crt-static`, `/OPT:REF` e `/OPT:ICF`. Il binario prodotto è ottimizzato per la CPU di compilazione: prima di distribuirlo su altre macchine, rimuovi o sostituisci `target-cpu=native`.

---

## Limiti noti

- È uno strumento prudente, non aggressivo: lascia sul disco file readonly nelle cache, cartelle ambigue, app recenti e sessioni con modifiche git tracciate.
- Le eliminazioni database di OpenCode e Lumen non sono reversibili; in SQLite lo spazio liberato da OpenCode viene riutilizzato internamente senza ridurre subito la dimensione del file.
- Un branch già pushato con PR aperta ma senza modifiche locali non è distinguibile da git come "lavoro in corso".
- La quarantena occupa spazio finché non viene svuotata con `K → E → ELIMINA`.
- I nomi `AGENTS.md` e `HANDOFF.md` nella root servono a mantenere il contesto tecnico tra sessioni AI di sviluppo; per appunti locali specifici della propria macchina esiste il file ignorato `HANDOFF.local.md`.
