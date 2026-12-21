# HANDOFF.md — Stato del progetto

Ultimo aggiornamento: **2026-12-21**.

Questo file raccoglie lo stato tecnico del repository per consentire a una nuova sessione AI di riprendere il lavoro senza perdere decisioni e vincoli. Eventuali appunti personali o log di pulizia della singola macchina vanno tenuti in `HANDOFF.local.md` (ignorato da Git).

## Stato del repository

- **Versione**: SlimClean `1.4.0` (`Cargo.toml`, `publish = false`, Rust edition 2021)
- **Branch principale**: `main`
- **Remoto**: `https://github.com/Andrea17982/slimclean`
- **Artefatti esclusi da Git**: `/target/`, `*.pdb`, `/*.exe`, `HANDOFF.local.md`

## Funzionalita' completate (1.0 -> 1.4)

- **1.0**: motore di pulizia cache/temp sicuro (`temp`, `updater`, `dumps`, `browser`, `devcache`, `prefetch`), pool worker (`min(max(logical/4, 2), 8)`), menu console e CLI.
- **1.1**: rilevamento residui AppData con prove incrociate (registro, Program Files, Menu Start, Appx/WinGet, PATH/shim, processi, app dentro AppData, radici unita' fisse, Android Studio `product-info.json`), esclusioni locali opzionali da `%LOCALAPPDATA%\SlimClean\esclusioni.txt` e quarantena reversibile con `manifest.tsv` (`L` / `K` / `--quarantine-orphans`).
- **1.2**: menu `W` Pulizia disco di Windows (`cleanmgr`, Cestino, shader cache GPU, dump sistema/WER, `DISM`, stato Storage Sense) e fix prove PATH/shim (comandi interni alla candidata e shim `.cmd/.bat` orfani ignorati).
- **1.3**: pulizia completa guidata `F` / `--full` in 6 fasi con conferme `SI/no` + voci `W` 6 (Delivery Optimization) e 7 (Docker prune).
- **1.4**: pulizia facoltativa delle sessioni AI concluse (`A` / `--sessions`) via `winsqlite3.dll` dinamico (`src/sqlite.rs`), oltre alla UI nativa GPU opzionale `slimclean-gui.exe` (`src/gui/main.rs`, GPUI 0.3.0, feature `gui`).

## Test e toolchain

- Toolchain verificata: `rustc 1.100.1` / `cargo 1.100.1` (`stable-x86_64-pc-windows-msvc`). `gpui 0.3.0` richiede `rustc >= 1.100.1`.
- Unit test: 26 `#[test]` in `src/`.
- Script E2E isolati in `tests/`: `e2e.ps1`, `e2e-orphans.ps1`, `e2e-full.ps1`, `e2e-sessions.ps1`.

## Prossimi passi possibili

- Estendere la GUI `slimclean-gui.exe` (ripristino/eliminazione selettiva quarantena, stato Storage Sense).
- Supportare eventuali formati persistenti futuri di Antigravity CLI o Copilot.
- Opzione profilo/configurazione portabile senza `-C target-cpu=native` per release precompilate.

## Template aggiornamento a fine sessione

- Data e commit / branch
- Modifiche effettuate (file toccati e comportamento)
- Verifiche eseguite (comandi e risultati reali)
- Prossimi passi aperti
