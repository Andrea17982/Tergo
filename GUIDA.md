# Tergo · Guida tecnica

[Pagina principale](README.md)

## Controlli prima della pulizia

<p align="center">
  <img src="assets/pipeline.svg" alt="Pipeline di sicurezza: analisi sola lettura, soglia eta, verifica handle e prove, azione sicura o quarantena" width="100%" />
</p>

1. **Solo radici autorizzate** derivate da `%LOCALAPPDATA%`, `%APPDATA%`, `%SystemRoot%` e `Program Files`. Mai Desktop, Documenti, Download o intere unità.
2. **Soglia d'età doppia**: un file cache è idoneo solo se *sia* creazione *sia* ultima modifica sono più vecchie della soglia (default 7 giorni, minimo 24 ore). Per i residui AppData la soglia sale a 30 giorni (90 per le voci "in forse", tranne i backup `_bak`).
3. **Cancellazione via handle, mai `remove_dir_all`**: ogni file viene aperto con `CreateFileW(DELETE, ..., FILE_FLAG_OPEN_REPARSE_POINT)` e rimosso con `SetFileInformationByHandle` (`src/win.rs::delete_file_safe`). File bloccati o in sola lettura vengono saltati. Symlink e junction non vengono mai seguiti né rimossi; si eliminano solo cartelle vuote dal basso verso l'alto.
4. **Fail-closed dove c'è ambiguità**: se non si riesce a leggere l'elenco processi, il `cwd` di una sessione AI o una cartella candidata, l'elemento viene saltato.
5. **Quarantena reversibile**: residui AppData e file sessioni vengono spostati in `%LOCALAPPDATA%\Tergo\Quarantena\batch-YYYYMMDD-HHMMSS\` con `manifest.tsv` e rollback in caso di errore. Il ripristino non sovrascrive mai una cartella ricomparsa nel frattempo.
6. **Servicing Windows delegato**: `WinSxS`, `Windows Update`, `Delivery Optimization` e `Docker` passano solo dagli strumenti ufficiali (`cleanmgr`, `DISM`, `Delete-DeliveryOptimizationCache`, `docker system prune --force` senza `-a`/`--volumes`). Registro, SysMain e WSL non vengono modificati.

---

## Avvio rapido

La compilazione per Windows usa Rust MSVC e il compilatore di risorse `rc.exe` del Windows SDK per incorporare [Spazio](assets/tergo.svg) in entrambi gli eseguibili. Le risorse sono già incluse nel repository.

```powershell
# Build console (zero dipendenze esterne)
cargo build --release

# Uso principale
.\target\release\tergo.exe                              # menu interattivo
.\target\release\tergo.exe --scan                       # analisi sola lettura
.\target\release\tergo.exe --explain                    # cosa viene protetto/escluso e perche'
.\target\release\tergo.exe --windows                    # stato cleanmgr, Sensore memoria, Cestino, DISM, Docker
.\target\release\tergo.exe --cleanmgr sageset:1         # configura profilo Pulizia disco una volta
.\target\release\tergo.exe --cleanmgr sagerun:1         # esegue il profilo salvato (silenzioso)
.\target\release\tergo.exe --storage-sense              # apre Impostazioni > Sensore memoria
.\target\release\tergo.exe --clean                      # anteprima categorie sicure (exit 2)
.\target\release\tergo.exe --clean --yes                # pulisce solo categorie sicure
.\target\release\tergo.exe --clean --yes --only devcache --dev-extra cargo,playwright --include-readonly
.\target\release\tergo.exe --quarantine-orphans         # anteprima residui AppData
.\target\release\tergo.exe --quarantine-shims           # anteprima shim .cmd/.bat orfani
.\target\release\tergo.exe --quarantine-questionable "Local\AzureFunctionsTools" --yes  # solo le voci "in forse" nominate
.\target\release\tergo.exe --sessions                   # anteprima sessioni AI concluse
.\target\release\tergo.exe --full                       # flusso guidato con conferme SI/no (senza admin propone subito UAC)
.\target\release\tergo.exe --elevate --full             # stesso flusso con UAC
```

Opzioni principali: `--all` (solo con `--clean`), `--only LISTA`, `--dev-extra LISTA` / `--dev-all` (sottovoci extra `devcache`), `--include-readonly` (solo in `devcache`), `--recent-questionable` (voci "in forse" da 30 giorni anziché 90), `--quarantine-questionable LISTA` (solo le voci "in forse" nominate; nome sconosciuto o ambiguo = nessuno spostamento), `--age-hours N` (24–43800, default 168), `--explain`, `--windows`, `--cleanmgr gui|sageset[:N]|sagerun[:N]|autoclean`, `--storage-sense`, `--yes`, `--help`, `--version`. I comandi in anteprima escono con codice `2` senza modificare nulla; con `--yes` escono con `0` (tutto riuscito) o `1` (errori o voci saltate al ricontrollo).

### UI nativa GPU (opzionale)

```powershell
# Richiede rustc >= 1.90 (rust-glass 0.4, edition 2024)
cargo build --profile gui --features gui --bin tergo-gui
.\target\gui\tergo-gui.exe                              # tab: all | clean | windows | sessions | appdata | quarantine | space | history
```

La GUI usa [rust-glass](https://github.com/MasterKPG/rust-glass) 0.4 e segue il tema di Windows. Le otto schede sono:

- **Tutto in uno** (predefinita): mostra lo spazio stimato e i cinque gruppi (Pulizia sicura, Windows, Sessioni AI, Residui AppData, Svuota quarantena), ognuno con interruttore e link **Modifica** alla sua scheda. Il pulsante **Pulisci tutto** esegue in un colpo solo tutto ciò che è selezionato, dopo una sola conferma con l'elenco delle azioni: prima le quarantene reversibili, poi pulizie, strumenti Windows e Cestino, per ultima l'eventuale eliminazione definitiva dalla quarantena. Di default sono incluse solo voci sicure o reversibili.
- **Pulizia sicura**: soglia d'età, categorie, sottovoci `devcache` + toggle `readonly`, "perché alcuni file restano".
- **Windows**: Sensore memoria e Archiviazione, Pulizia disco (`cleanmgr /d`, `/sageset:1`, `/sagerun:1`, `/autoclean`), shader cache GPU, dump sistema, Delivery Optimization, DISM, Docker, Cestino.
- **Sessioni AI**, **Residui AppData** (con "in forse", shim orfani e cartelle protette) e **Quarantena** (ripristino o eliminazione selettiva). Dopo 30 giorni Tergo propone di eliminare gli elementi in quarantena: serve sempre la conferma e si può rimandare di altri 30 giorni.
- **Cosa occupa spazio**: le 40 cartelle più pesanti (almeno 50 MB) di profilo, AppData, programmi e Windows, con il motivo per cui Tergo le gestisce o non le tocca. Legge solo le dimensioni e non elimina nulla.
- **Storico**: spazio liberato in totale e negli ultimi 30 giorni, ultime pulizie e cache che ricrescono più in fretta dopo l'ultima Pulizia sicura. Riguarda solo le pulizie fatte dalla GUI. Ogni voce indica quali operazioni rientrano nel totale e quali sono riuscite senza una misura dello spazio (per esempio Docker e DISM).

Ogni scheda ha anche il proprio pulsante nella barra flottante in basso; analisi e pulizie girano in background con avanzamento passo per passo e riepilogo finale. Le voci che richiedono l'amministratore si sbloccano con **Riavvia come admin (UAC)**.

Ogni scheda si riempie appena la sua analisi finisce e si può usare subito; **Tutto in uno** aspetta che siano pronte tutte. All'apertura compaiono i dati dell'ultima analisi (`%LOCALAPPDATA%\Tergo\ultima-analisi.tsv`), ma i pulsanti si attivano solo con quelli nuovi. Lo storico è in `%LOCALAPPDATA%\Tergo\storico.tsv`.

Al primo avvio un tour in sei passi presenta le schede; si salta con **Salta** o `Esc`. La GUI ricorda interruttori, soglia d'età e residui esclusi in `%LOCALAPPDATA%\Tergo\preferenze-gui.txt`. Gli elementi "in forse" e quelli da eliminare dalla quarantena vanno invece scelti ogni volta. In fondo a **Tutto in uno** trovi **Ripristina predefinite** e **Rivedi il tour**. La conferma prima di ogni pulizia resta sempre obbligatoria.

---

## Cosa gestisce

### Categorie cache/temp

| # | Chiave | Cosa tocca | Default |
|---|---|---|---|
| 1 | `temp` | `%LOCALAPPDATA%\Temp` e `SquirrelTemp` oltre la soglia | sì |
| 2 | `updater` | `%LOCALAPPDATA%\*-updater` (`installer.exe`, `current.blockmap`, `pending\`) | sì |
| 3 | `dumps` | `CrashDumps\*.dmp`, `CrashReportClient\*.dmp` e report WER utente | sì |
| 4 | `browser` | Chrome/Edge/Brave/Vivaldi/Chromium/Arc/Opera/Opera GX/Firefox/LibreWolf/Waterfox/Zen/Floorp, WebView2 (`EBWebView`, a processo chiuso) e `INetCache` | sì |
| 5 | `devcache` | Default: `uv`, `npm`, `pip`, `NuGet\v3-cache`, `electron`. Extra opt-in (`--dev-extra` / `D` / GUI): `pnpm-cache`, `yarn`, `bun`, `cargo` (solo `.crate`), `nuget-global`, `playwright` (>= 30 g), `gradle`, `go-build`, `ml-cache` | no |
| 6 | `prefetch` | `C:\Windows\Temp` e `C:\Windows\Prefetch\*.pf` (admin; SysMain intatto) | no |

### Residui AppData e quarantena (`L`, `K`, `--quarantine-orphans`, `--quarantine-shims`)

Invece di indovinare dal nome, incrocia più prove: registro di disinstallazione (32/64 bit), `Program Files` e `Programs`, Menu Start, pacchetti Appx/WinGet, eseguibili in `PATH` e directory CLI comuni, processi in esecuzione, app installate dentro `AppData`, cartelle progetto nelle radici dei drive fissi e `product-info.json` per **Android Studio** e **IDE JetBrains**. Un comando nel `PATH` interno alla stessa cartella candidata viene ignorato, così come gli shim `.cmd/.bat` che puntano a file mancanti su unità montate (spostabili in quarantena separatamente da `L → H`, `--quarantine-shims` o GUI).

Tutto ciò che supera i controlli e ha almeno 30 giorni di inattività viene spostato in quarantena con `manifest.tsv`; i casi ambigui (produttori noti o nomi generici) finiscono tra gli "in forse" (90 giorni di default, oppure 30 con `--recent-questionable` o toggle GUI) e vengono decisi solo su scelta esplicita: SI/no per ognuno in `L → F` o nella Fase 6 di `--full`, per nome con `--quarantine-questionable`, oppure con le caselle nella GUI. Per sapere *esattamente* perché ogni cartella è stata esclusa usa `--explain`, `X` nel menu, `D` dentro `L` o la sezione **Cartelle protette / escluse** nella GUI. Per esclusioni personalizzate locali (senza toccare il sorgente) è possibile creare `%LOCALAPPDATA%\Tergo\esclusioni.txt` con un nome cartella per riga (`#` per commenti, case-insensitive).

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

`1`–`6` attiva/disattiva categorie · `S`/`T`/`N` selezioni rapide · `I` dettaglio · `D` sottovoci `devcache` e toggle `readonly` · `X` diagnostica "perché protetto" · `G` soglia giorni · `R` rianalizza · `P` pulisci · `L` residui AppData (`D` escluse, `H` shim orfani) · `A` sessioni AI · `K` quarantena (ripristina `R` / elimina `E` con `ELIMINA`) · `F` flusso completo guidato · `W` Pulizia disco Windows (`cleanmgr` `/d`, `/sageset:1`, `/sagerun:1`, `/autoclean`, Sensore memoria `S`, Archiviazione `M`, Cestino, shader cache GPU, dump sistema/WER, DISM, Delivery Optimization, Docker) · `E` eleva UAC · `Q` esci.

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
  space.rs        cartelle più pesanti, in sola lettura
  sqlite.rs       wrapper dinamico su winsqlite3.dll (no dipendenze C)
  win.rs          FFI Win32 (delete_file_safe, registro, processi, UAC, Cestino)
  ui.rs           menu console e runner CLI (--scan, --clean, --full, --sessions)
  gui/main.rs     UI nativa GPU rust-glass + Tutto in uno (solo con --features gui)
  gui/prefs.rs    preferenze della GUI (chiave=valore, scrittura atomica)
  gui/cache.rs    ultima analisi, solo da mostrare all'apertura
  gui/history.rs  storico delle pulizie e ricrescita delle cache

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
cargo test                                         # 32 unit test
cargo clippy --all-targets -- -D warnings
cargo clippy --features gui --bin tergo-gui -- -D warnings
cargo test --features gui --bin tergo-gui          # 11 unit test della GUI
cargo test --features gui --bin tergo-gui -- --ignored   # clic, preferenze, storico e cache (richiede GPU)
pwsh -NoProfile -File .\tests\e2e.ps1
pwsh -NoProfile -File .\tests\e2e-orphans.ps1
pwsh -NoProfile -File .\tests\e2e-full.ps1
pwsh -NoProfile -File .\tests\e2e-sessions.ps1
```

Gli script E2E creano `USERPROFILE`/`APPDATA`/`LOCALAPPDATA` temporanei e non toccano dati reali. Se `pwsh` non è installato, si può usare Windows PowerShell verificando la compatibilità.

> **Nota di compilazione (`.cargo/config.toml`)**: la configurazione include `-C target-cpu=native`, `+crt-static`, `/OPT:REF` e `/OPT:ICF`. Il binario prodotto è ottimizzato per la CPU di compilazione: prima di distribuirlo su altre macchine, rimuovi o sostituisci `target-cpu=native`.

---

## Limiti noti

- Tergo lascia sul disco file readonly nelle cache, cartelle ambigue, app recenti e sessioni con modifiche git tracciate.
- Le eliminazioni database di OpenCode e Lumen non sono reversibili; in SQLite lo spazio liberato da OpenCode viene riutilizzato internamente senza ridurre subito la dimensione del file.
- Un branch già pushato con PR aperta ma senza modifiche locali non è distinguibile da git come "lavoro in corso".
- La quarantena occupa spazio finché non viene svuotata con `K → E → ELIMINA`.
