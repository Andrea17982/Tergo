# HANDOFF.md — Stato del progetto

Ultimo aggiornamento: **2026-12-21**.

Questo file raccoglie lo stato tecnico del repository per consentire a una nuova sessione AI di riprendere il lavoro senza perdere decisioni e vincoli. Eventuali appunti personali o log di pulizia della singola macchina vanno tenuti in `HANDOFF.local.md` (ignorato da Git).

## Stato del repository

- **Versione**: Tergo `1.5.1` (`Cargo.toml`, `publish = false`, Rust edition 2021)
- **Branch principale**: `main`
- **Remoto**: `https://github.com/Andrea17982/tergo`
- **Artefatti esclusi da Git**: `/target/`, `*.pdb`, `/*.exe`, `HANDOFF.local.md`

## Funzionalita' completate (1.0 -> 1.4)

- **1.0**: motore di pulizia cache/temp sicuro (`temp`, `updater`, `dumps`, `browser`, `devcache`, `prefetch`), pool worker (`min(max(logical/4, 2), 8)`), menu console e CLI.
- **1.1**: rilevamento residui AppData con prove incrociate (registro, Program Files, Menu Start, Appx/WinGet, PATH/shim, processi, app dentro AppData, radici unita' fisse, Android Studio `product-info.json`), esclusioni locali opzionali da `%LOCALAPPDATA%\Tergo\esclusioni.txt` e quarantena reversibile con `manifest.tsv` (`L` / `K` / `--quarantine-orphans`).
- **1.2**: menu `W` Pulizia disco di Windows (`cleanmgr`, Cestino, shader cache GPU, dump sistema/WER, `DISM`, stato Storage Sense) e fix prove PATH/shim (comandi interni alla candidata e shim `.cmd/.bat` orfani ignorati).
- **1.3**: pulizia completa guidata `F` / `--full` in 6 fasi con conferme `SI/no` + voci `W` 6 (Delivery Optimization) e 7 (Docker prune).
- **1.4**: pulizia facoltativa delle sessioni AI concluse (`A` / `--sessions`) via `winsqlite3.dll` dinamico (`src/sqlite.rs`), oltre alla UI nativa GPU opzionale `tergo-gui.exe` (`src/gui/main.rs`, GPUI 0.3.0, feature `gui`).
- **1.5**: diagnostica "perché è protetto" (`--explain`, `X`, `D` in `L`, UI GUI), Pulizia disco `cleanmgr /sageset`+`/sagerun`+`/autoclean` + stato/Impostazioni Sensore memoria (`--windows`, `--cleanmgr`, `--storage-sense`, `W` `8`/`9`/`A`/`S`/`M`), `devcache` modulare con 14 sottovoci (`--dev-extra`, `--dev-all`, `D`) e `readonly` opt-in (`--include-readonly`), browser estesi (Arc, Opera/Opera GX, LibreWolf, Waterfox, Zen, Floorp, WebView2), `SquirrelTemp` e `CrashReportClient`, affinamento `orphans.rs` (token larghi rimossi, prefisso `>= 7`, IDE JetBrains via `product-info.json`, shim orfani in quarantena con `L → H` / `--quarantine-shims`, `--recent-questionable`) e parità completa in `tergo-gui.exe` (5 tab incl. `Windows`, soglia età, `devcache` modulare, "in forse" e shim interattivi, escluse, quarantena selettiva, UAC).
- **1.5.1**: completamento dei punti rimasti aperti in 1.5.0. `--full`/`F` senza admin propone subito il riavvio UAC (mantenendo `--age-hours`, `--dev-extra`, `--recent-questionable` via `ui::full_elevated_params`, usato anche da `--elevate --full`) e, se si prosegue, apre comunque `cleanmgr /d` (voci utente; il pulsante di sistema chiede UAC da solo). Elementi "in forse" selezionabili anche da console: `L → F` (SI/no per ognuno, helper `choose_questionable_interactive` condiviso con la Fase 6) e `--quarantine-questionable LISTA [--yes]` (solo nomi espliciti, fail-closed su nomi sconosciuti o ambigui). Fix: `read_line` rimuove il BOM UTF-8 che Windows PowerShell antepone all'input in pipe (il primo comando non veniva riconosciuto e `tests/e2e-orphans.ps1` falliva se lanciato da PowerShell). E2E aggiornati: `e2e-full.ps1` (nuovi prompt UAC/cleanmgr, richiede utente standard) ed `e2e-orphans.ps1` (passi 5–6 sugli "in forse").

## Test e toolchain

- Toolchain verificata: `rustc 1.100.1` / `cargo 1.100.1` (`stable-x86_64-pc-windows-msvc`). `gpui 0.3.0` richiede `rustc >= 1.100.1`.
- Unit test: 29 `#[test]` in `src/`.
- Script E2E isolati in `tests/`: `e2e.ps1`, `e2e-orphans.ps1`, `e2e-full.ps1` (gestisce Cestino vuoto o pieno), `e2e-sessions.ps1`.

## Prossimi passi possibili

- Supportare eventuali formati persistenti futuri di Antigravity CLI o Copilot.
- Opzione profilo/configurazione portabile senza `-C target-cpu=native` per release precompilate.

## Template aggiornamento a fine sessione

- Data e commit / branch
- Modifiche effettuate (file toccati e comportamento)
- Verifiche eseguite (comandi e risultati reali)
- Prossimi passi aperti
