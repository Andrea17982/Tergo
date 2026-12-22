# AGENTS.md — Contesto per AI (Tergo)

Leggi `HANDOFF.md` all'avvio di ogni nuova sessione per lo stato aggiornato del progetto. Se nella root esiste anche `HANDOFF.local.md` (ignorato da Git), leggilo per lo stato locale specifico della macchina dell'utente. Per la panoramica utente e tecnica consulta `README.md`.

## Panoramica

**Tergo 1.7.1** (`tergo`, `publish = false`, Rust edition 2021) e' un pulitore Windows minimale e prudente, scritto in italiano (documentazione, CLI, UI e commenti sono in italiano: mantieni questa convenzione).

- Binario console principale: `tergo.exe` (senza dipendenze esterne, solo DLL di sistema Windows + `winsqlite3.dll` caricata dinamicamente quando serve, CRT statico, nessuna rete).
- Binario GUI opzionale: `tergo-gui.exe` (UI nativa GPU con `rust-glass` 0.4 su wgpu, abilitata solo con `--features gui`). Non aggiungere mai dipendenze GUI al target default `tergo`.
- Repository GitHub: `https://github.com/Andrea17982/tergo`.

## Architettura (`src/`)

- `src/lib.rs`: esporta i moduli condivisi (`cleaner`, `diskcleanup`, `orphans`, `sessions`, `space`, `sqlite`, `ui`, `win`).
- `src/main.rs`: parsing CLI (`--scan`, `--explain`, `--windows`, `--cleanmgr`, `--storage-sense`, `--clean`, `--quarantine-orphans`, `--quarantine-shims`, `--quarantine-questionable`, `--sessions`, `--full`, `--elevate`, `--age-hours`, `--only`, `--all`, `--dev-extra`, `--dev-all`, `--include-readonly`, `--recent-questionable`, `--yes`, `--help`, `--version`) e orchestrazione.
- `src/cleaner.rs`: regole cache/temp (`temp` + `SquirrelTemp`, `updater`, `dumps` + `CrashReportClient`, `browser` Chromium/Opera/Arc/Gecko/WebView2, `devcache` modulare con 14 `DevTarget` e `unlock_readonly_devcache` opt-in, `prefetch`), `scan_all` / `scan_all_with_opts`, `clean_cats` / `clean_cats_with_opts`, `scan_extra`, `clean_extra`.
- `src/diskcleanup.rs`: integrazione Pulizia disco di Windows (`cleanmgr.exe /d`, `/sageset:N`, `/sagerun:N`, `/autoclean`, lettura `StateFlagsNNNN`), apertura Impostazioni Sensore memoria/Archiviazione (`ms-settings:storagepolicies`, `ms-settings:storagesense`), shader cache GPU, dump sistema/WER, `Dism.exe` (`AnalyzeComponentStore` / `StartComponentCleanup`, **mai** `/ResetBase`), `Delete-DeliveryOptimizationCache`, `docker system prune --force` (mai `-a` o `--volumes`), stato Storage Sense.
- `src/orphans.rs`: rilevamento conservativo residui AppData tramite prove incrociate (inclusi Android Studio e IDE JetBrains via `product-info.json`), motivazione esatta per ogni cartella esclusa (`skipped`), shim `.cmd/.bat` orfani con controllo unita' montata, esclusioni locali da `%LOCALAPPDATA%\Tergo\esclusioni.txt` e quarantena reversibile con manifest (`quarantine_items`, `quarantine_shims`, `quarantine_external`, `list_quarantine`, `restore_items`, `purge_items`).
- `src/sessions.rs`: pulizia facoltativa delle sessioni AI concluse (Claude Code, Codex, OpenCode via API ufficiale, Lumen su DB a app chiusa; Antigravity CLI e Copilot solo segnalazione). Espone `scan_sessions` e `clean_selected`.
- `src/space.rs`: `scan_space`, cartelle piu' pesanti in sola lettura (solo metadati, niente reparse point o file cloud) con spiegazione basata su `cleaner::managed_roots`. Non deve mai eliminare nulla.
- `src/sqlite.rs`: wrapper dinamico su `winsqlite3.dll` (sola lettura per DB sessioni, scrittura solo Lumen).
- `src/win.rs`: FFI Win32 (file/reparse/handle deletion, registro uninstall, processi/PID, drive fissi, UAC, Cestino, profilo macchina, `worker_count`). Ogni processo esterno va avviato con `win::command` (mai `Command::new` diretto): senza console imposta `CREATE_NO_WINDOW`, cosi' la GUI non fa lampeggiare terminali.
- `src/ui.rs`: menu interattivo console (`1`–`6`, `S`/`T`/`N`, `I`, `D`, `X`, `G`, `R`, `P`, `L` con `D`/`H`, `A`, `K`, `F`, `W` con `1`–`9`/`A`/`S`/`M`, `E`, `Q`) e runner CLI.
- `src/gui/main.rs`: UI nativa GPU rust-glass (pagine `all` "Tutto in uno", `clean`, `windows`, `sessions`, `appdata`, `quarantine`, `space`, `history`; ogni pagina produce un piano di `Step` e il Tutto in uno li unisce in un solo lancio con una conferma; soglie eta', sottovoci `devcache` e readonly opt-in, diagnostica escluse, "in forse" e shim orfani, quarantena selettiva, UAC; thread di lavoro con `mpsc` + `Waker`, ricontrollo con analisi fresca prima di ogni quarantena). `TERGO_GUI_CAPTURE=<cartella>` (opzionale `TERGO_GUI_THEME=dark|light`) salva le schermate BMP senza finestra, in sola lettura (`TERGO_GUI_SIZE=LxA` per altre dimensioni). Tour iniziale in `TOUR`.
- `src/gui/prefs.rs`: preferenze GUI in `%LOCALAPPDATA%\Tergo\preferenze-gui.txt`, salvate a ogni cambiamento. Mai ricordare elementi "in forse" o selezioni da eliminare dalla quarantena.
- Analisi GUI a parti (`Scans::parts`: `Missing`/`Old`/`Fresh`): si agisce solo se `Scans::ready(pagina)`, mai su dati vecchi o letti dalla cache.
- `src/gui/cache.rs`: ultima analisi in `ultima-analisi.tsv`, sempre `Part::Old`. `src/gui/history.rs`: `storico.tsv` in sola aggiunta. La scadenza della quarantena (`QUARANTINE_DAYS` = 30) e' solo una proposta con conferma.

## Test (`tests/`)

- Unit test Rust: 32 `#[test]` nella libreria, piu' 11 nella GUI (`--features gui`) e 1 `#[ignore]` che simula i clic e richiede una GPU.
- Script E2E PowerShell isolati (finti `USERPROFILE`/`APPDATA`/`LOCALAPPDATA`, nessun dato reale toccato):
  - `tests/e2e.ps1` (categorie cache/temp)
  - `tests/e2e-orphans.ps1` (residui AppData e ciclo quarantena/ripristino/eliminazione)
  - `tests/e2e-full.ps1` (pulizia completa guidata `--full` con `PATH` minimo senza docker/git/opencode reali)
  - `tests/e2e-sessions.ps1` (`--sessions`, quarantena Claude Code, protezioni e flag invalidi)

## Comandi di build e verifica

Toolchain osservata: `rustc 1.100.1` / `cargo 1.100.1` (`stable-x86_64-pc-windows-msvc`). `rust-glass 0.4` richiede `rustc >= 1.90` (edition 2024).

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
pwsh -NoProfile -File .\tests\e2e.ps1
pwsh -NoProfile -File .\tests\e2e-orphans.ps1
pwsh -NoProfile -File .\tests\e2e-full.ps1
pwsh -NoProfile -File .\tests\e2e-sessions.ps1

# UI nativa GPU (opzionale)
cargo clippy --features gui --bin tergo-gui -- -D warnings
cargo build --profile gui --features gui --bin tergo-gui
```

Nota: se `pwsh` non e' disponibile nell'ambiente corrente, usare Windows PowerShell verificando compatibilita' di sintassi degli script. I binari `tergo.exe` e `tergo-gui.exe` nella radice sono ignorati da Git (`/*.exe` in `.gitignore`).

## Vincoli di sicurezza (NON violare)

1. **Solo radici autorizzate**: mai Desktop, Documenti, Download, file personali o intere unita'.
2. **Niente `remove_dir_all` sulle aree utente**: eliminare file verificati via `CreateFileW(DELETE, ..., FILE_FLAG_OPEN_REPARSE_POINT)` + `SetFileInformationByHandle` (`src/win.rs::delete_file_safe`), saltando file in uso e readonly (readonly sbloccati solo in `purge_items` dentro la quarantena). Solo cartelle vuote rimosse dal basso verso l'alto.
3. **Reparse point / symlink / junction**: mai seguiti e mai rimossi.
4. **Soglie d'eta' e fail-closed**:
   - Categorie cache/temp: default 7 giorni (`168h`), minimo 24h (`creation` e `modified` entrambe piu' vecchie).
   - Residui AppData: minimo 30 giorni (`MIN_ORPHAN_IDLE_HOURS`); elementi "in forse" minimo 90 giorni (`QUESTIONABLE_IDLE_HOURS`, tranne backup `_bak` a 30 giorni). Un comando nel PATH non conta se interno alla cartella candidata; uno shim `.cmd/.bat` non conta se punta a un target inesistente.
   - Sessioni AI: grazia fissa 24h (`SESSION_GRACE_HOURS`), `cwd` leggibile obbligatorio, `git status --porcelain --untracked-files=no` pulito, controllo processi/API attivi fail-closed. OpenCode solo via API ufficiale (`opencode api DELETE /api/session/<id>`), Lumen solo con `Lumen.exe` e `lumen-daemon.exe` chiusi (`PRAGMA foreign_keys=ON`).
5. **Quarantena reversibile**: residui AppData e file sessioni Claude Code/Codex vanno in `%LOCALAPPDATA%\Tergo\Quarantena\batch-YYYYMMDD-HHMMSS\` con `manifest.tsv` e rollback se la scrittura del manifest fallisce; il ripristino non sovrascrive mai cartelle ricomparse. Ripristino ed eliminazione passano sempre da `OpenBatch`: radice e lotto bloccati con `win::Pinned`, elemento confrontato con il manifest, eliminazione tramite handle solo se il percorso reale e' dentro il lotto.
6. **Nessuna modifica a sistema/servizi**: non toccare registro, SysMain, Windows Update, `WinSxS`, `Installer`, `SoftwareDistribution`, `Package Cache` o WSL manualmente. Le operazioni di servicing restano delegate a `cleanmgr`, `DISM` e `Delete-DeliveryOptimizationCache`.
7. **`.cargo/config.toml`**: compila con `-C target-cpu=native`, `+crt-static`, `/OPT:REF`, `/OPT:ICF`. I binari risultanti non sono portabili su CPU diverse senza ricompilare.
8. **Non eseguire pulizie reali non richieste**: in sviluppo/test usa solo sandbox temporanee (`tests/*.ps1`) o modalita' di sola lettura (`--scan`, `--quarantine-orphans`, `--sessions` senza `--yes`).

## Protocollo di continuita' tra sessioni

- Prima di iniziare lavoro nuovo, leggi `HANDOFF.md` (e `HANDOFF.local.md` se presente) e `git log`.
- Al termine di ogni sessione significativa, aggiorna `HANDOFF.md` con lo stato tecnico del repository (senza dati personali o log locali; questi vanno eventualmente in `HANDOFF.local.md`).
- Non committare mai binari compilati (`/*.exe`, `/target/`, `*.pdb`), token, credenziali, `HANDOFF.local.md` o log/percorsi reali della macchina.
