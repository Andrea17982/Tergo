# AGENTS.md — Contesto per AI (SlimClean)

Leggi `HANDOFF.md` all'avvio di ogni nuova sessione per lo stato aggiornato del progetto. Se nella root esiste anche `HANDOFF.local.md` (ignorato da Git), leggilo per lo stato locale specifico della macchina dell'utente. Per la panoramica utente e tecnica consulta `README.md`.

## Panoramica

**SlimClean 1.4.0** (`slimclean`, `publish = false`, Rust edition 2021) e' un pulitore Windows minimale e prudente, scritto in italiano (documentazione, CLI, UI e commenti sono in italiano: mantieni questa convenzione).

- Binario console principale: `slimclean.exe` (senza dipendenze esterne, solo DLL di sistema Windows + `winsqlite3.dll` caricata dinamicamente quando serve, CRT statico, nessuna rete).
- Binario GUI opzionale: `slimclean-gui.exe` (UI nativa GPU con `gpui` / `gpui_platform` 0.3.0, abilitata solo con `--features gui`). Non aggiungere mai dipendenze GPUI al target default `slimclean`.
- Repository GitHub: `https://github.com/Andrea17982/slimclean`.

## Architettura (`src/`)

- `src/lib.rs`: esporta i moduli condivisi (`cleaner`, `diskcleanup`, `orphans`, `sessions`, `sqlite`, `ui`, `win`).
- `src/main.rs`: parsing CLI (`--scan`, `--clean`, `--quarantine-orphans`, `--sessions`, `--full`, `--elevate`, `--age-hours`, `--only`, `--all`, `--yes`, `--help`, `--version`) e orchestrazione.
- `src/cleaner.rs`: regole cache/temp (`temp`, `updater`, `dumps`, `browser`, `devcache`, `prefetch`), `scan_all`, `clean_cats`, `scan_extra`, `clean_extra`.
- `src/diskcleanup.rs`: integrazione Pulizia disco di Windows (`cleanmgr.exe`), shader cache GPU, dump sistema/WER, `Dism.exe` (`AnalyzeComponentStore` / `StartComponentCleanup`, **mai** `/ResetBase`), `Delete-DeliveryOptimizationCache`, `docker system prune --force` (mai `-a` o `--volumes`), stato Storage Sense.
- `src/orphans.rs`: rilevamento conservativo residui AppData tramite prove incrociate, esclusioni locali da `%LOCALAPPDATA%\SlimClean\esclusioni.txt` e quarantena reversibile con manifest (`quarantine_items`, `quarantine_external`, `list_quarantine`, `restore_items`, `purge_items`).
- `src/sessions.rs`: pulizia facoltativa delle sessioni AI concluse (Claude Code, Codex, OpenCode via API ufficiale, Lumen su DB a app chiusa; Antigravity CLI e Copilot solo segnalazione). Espone `scan_sessions` e `clean_selected`.
- `src/sqlite.rs`: wrapper dinamico su `winsqlite3.dll` (sola lettura per DB sessioni, scrittura solo Lumen).
- `src/win.rs`: FFI Win32 (file/reparse/handle deletion, registro uninstall, processi/PID, drive fissi, UAC, Cestino, profilo macchina, `worker_count`).
- `src/ui.rs`: menu interattivo console (`1`–`6`, `S`/`T`/`N`, `I`, `G`, `R`, `P`, `L`, `A`, `K`, `F`, `W`, `E`, `Q`) e runner CLI.
- `src/gui/main.rs`: UI nativa GPU GPUI (tab `clean`, `sessions`, `appdata`, `quarantine`, conferme modali, esecuzione in background usando le funzioni di libreria).

## Test (`tests/`)

- Unit test Rust: 26 `#[test]` distribuiti in `src/`.
- Script E2E PowerShell isolati (finti `USERPROFILE`/`APPDATA`/`LOCALAPPDATA`, nessun dato reale toccato):
  - `tests/e2e.ps1` (categorie cache/temp)
  - `tests/e2e-orphans.ps1` (residui AppData e ciclo quarantena/ripristino/eliminazione)
  - `tests/e2e-full.ps1` (pulizia completa guidata `--full` con `PATH` minimo senza docker/git/opencode reali)
  - `tests/e2e-sessions.ps1` (`--sessions`, quarantena Claude Code, protezioni e flag invalidi)

## Comandi di build e verifica

Toolchain osservata: `rustc 1.100.1` / `cargo 1.100.1` (`stable-x86_64-pc-windows-msvc`). `gpui 0.3.0` richiede `rustc >= 1.100.1` (`std::mem::DropGuard` assente in 1.99.1).

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
pwsh -NoProfile -File .\tests\e2e.ps1
pwsh -NoProfile -File .\tests\e2e-orphans.ps1
pwsh -NoProfile -File .\tests\e2e-full.ps1
pwsh -NoProfile -File .\tests\e2e-sessions.ps1

# UI nativa GPU (opzionale)
cargo clippy --features gui --bin slimclean-gui -- -D warnings
cargo build --profile gui --features gui --bin slimclean-gui
```

Nota: se `pwsh` non e' disponibile nell'ambiente corrente, usare Windows PowerShell verificando compatibilita' di sintassi degli script. I binari `slimclean.exe` e `slimclean-gui.exe` nella radice sono ignorati da Git (`/*.exe` in `.gitignore`).

## Vincoli di sicurezza (NON violare)

1. **Solo radici autorizzate**: mai Desktop, Documenti, Download, file personali o intere unita'.
2. **Niente `remove_dir_all` sulle aree utente**: eliminare file verificati via `CreateFileW(DELETE, ..., FILE_FLAG_OPEN_REPARSE_POINT)` + `SetFileInformationByHandle` (`src/win.rs::delete_file_safe`), saltando file in uso e readonly (readonly sbloccati solo in `purge_items` dentro la quarantena). Solo cartelle vuote rimosse dal basso verso l'alto.
3. **Reparse point / symlink / junction**: mai seguiti e mai rimossi.
4. **Soglie d'eta' e fail-closed**:
   - Categorie cache/temp: default 7 giorni (`168h`), minimo 24h (`creation` e `modified` entrambe piu' vecchie).
   - Residui AppData: minimo 30 giorni (`MIN_ORPHAN_IDLE_HOURS`); elementi "in forse" minimo 90 giorni (`QUESTIONABLE_IDLE_HOURS`, tranne backup `_bak` a 30 giorni). Un comando nel PATH non conta se interno alla cartella candidata; uno shim `.cmd/.bat` non conta se punta a un target inesistente.
   - Sessioni AI: grazia fissa 24h (`SESSION_GRACE_HOURS`), `cwd` leggibile obbligatorio, `git status --porcelain --untracked-files=no` pulito, controllo processi/API attivi fail-closed. OpenCode solo via API ufficiale (`opencode api DELETE /api/session/<id>`), Lumen solo con `Lumen.exe` e `lumen-daemon.exe` chiusi (`PRAGMA foreign_keys=ON`).
5. **Quarantena reversibile**: residui AppData e file sessioni Claude Code/Codex vanno in `%LOCALAPPDATA%\SlimClean\Quarantena\batch-YYYYMMDD-HHMMSS\` con `manifest.tsv` e rollback se la scrittura del manifest fallisce; il ripristino non sovrascrive mai cartelle ricomparse.
6. **Nessuna modifica a sistema/servizi**: non toccare registro, SysMain, Windows Update, `WinSxS`, `Installer`, `SoftwareDistribution`, `Package Cache` o WSL manualmente. Le operazioni di servicing restano delegate a `cleanmgr`, `DISM` e `Delete-DeliveryOptimizationCache`.
7. **`.cargo/config.toml`**: compila con `-C target-cpu=native`, `+crt-static`, `/OPT:REF`, `/OPT:ICF`. I binari risultanti non sono portabili su CPU diverse senza ricompilare.
8. **Non eseguire pulizie reali non richieste**: in sviluppo/test usa solo sandbox temporanee (`tests/*.ps1`) o modalita' di sola lettura (`--scan`, `--quarantine-orphans`, `--sessions` senza `--yes`).

## Protocollo di continuita' tra sessioni

- Prima di iniziare lavoro nuovo, leggi `HANDOFF.md` (e `HANDOFF.local.md` se presente) e `git log`.
- Al termine di ogni sessione significativa, aggiorna `HANDOFF.md` con lo stato tecnico del repository (senza dati personali o log locali; questi vanno eventualmente in `HANDOFF.local.md`).
- Non committare mai binari compilati (`/*.exe`, `/target/`, `*.pdb`), token, credenziali, `HANDOFF.local.md` o log/percorsi reali della macchina.
