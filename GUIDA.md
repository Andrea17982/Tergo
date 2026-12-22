# Tergo · Guida tecnica

[Pagina principale](README.it.md)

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

Apri [tergo-gui.exe](https://github.com/Andrea17982/Tergo/releases/latest/download/tergo-gui.exe). Tergo usa la lingua di Windows al primo avvio, italiano sui sistemi italiani e inglese sugli altri. Per cambiare lingua usa il selettore del tour oppure **IT / EN** accanto al logo.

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
| 5 | `devcache` | Default: `uv`, `npm`, `pip`, `NuGet\v3-cache`, `electron`. Extra opt-in: `pnpm-cache`, `yarn`, `bun`, `cargo` (solo `.crate`), `nuget-global`, `playwright` (>= 30 g), `gradle`, `go-build`, `ml-cache` | no |
| 6 | `prefetch` | `C:\Windows\Temp` e `C:\Windows\Prefetch\*.pf` (admin; SysMain intatto) | no |

### Residui AppData e quarantena

Invece di indovinare dal nome, incrocia più prove: registro di disinstallazione (32/64 bit), `Program Files` e `Programs`, Menu Start, pacchetti Appx/WinGet, eseguibili in `PATH` e directory CLI comuni, processi in esecuzione, app installate dentro `AppData`, cartelle progetto nelle radici dei drive fissi e `product-info.json` per **Android Studio** e **IDE JetBrains**. Un comando nel `PATH` interno alla stessa cartella candidata viene ignorato, così come gli shim `.cmd/.bat` che puntano a file mancanti su unità montate. Puoi spostare gli shim orfani in quarantena dalla scheda **Residui AppData**.

Tergo verifica almeno 30 giorni di inattività prima di proporre un residuo. I casi ambigui compaiono tra le voci **In forse** dopo 90 giorni, riducibili a 30. Devi selezionarli singolarmente. La sezione **Cartelle protette** spiega le esclusioni. Per aggiungere eccezioni locali, crea `%LOCALAPPDATA%\Tergo\esclusioni.txt` con un nome di cartella per riga. Le righe che iniziano con `#` sono commenti.

### Sessioni AI concluse

| CLI | Azione | Reversibile |
|---|---|---|
| Claude Code | sposta transcript, cartella sorella, `file-history` e `session-env` in quarantena | sì (`K`) |
| Codex | sposta transcript in `sessions\` e `archived_sessions\` in quarantena | sì (`K`) |
| OpenCode | chiama `opencode api DELETE /api/session/<id>` (API ufficiale del server attivo) | no |
| Lumen | elimina da `lumen.db` con `PRAGMA foreign_keys=ON` solo a app chiusa | no |
| Antigravity CLI, Copilot | solo segnalazione (nessuna modifica) | — |

Una sessione è idonea solo se non attiva, ferma da oltre 24 ore (`SESSION_GRACE_HOURS`), con `cwd` leggibile e con `git status --porcelain --untracked-files=no` pulito. Configurazioni, credenziali, plugin e file di progetto non vengono mai toccati.

---

## Architettura per chi sviluppa

```text
src/
  lib.rs          esporta il motore di Tergo
  cleaner.rs      categorie cache/temp, scan/clean, radici extra
  diskcleanup.rs  cleanmgr, DISM (mai /ResetBase), DO, Docker, shader, dump sistema
  orphans.rs      prove incrociate AppData, voci "in forse", quarantena con manifest
  sessions.rs     filtri sessioni AI, quarantena file, API OpenCode, DB Lumen
  space.rs        cartelle più pesanti, in sola lettura
  sqlite.rs       wrapper dinamico su winsqlite3.dll (no dipendenze C)
  win.rs          FFI Win32 (delete_file_safe, registro, processi, UAC, Cestino)
  gui/i18n.rs     lingua, testi del motore e formattazione
  gui/main.rs     UI nativa GPU rust-glass + Tutto in uno
  gui/prefs.rs    preferenze della GUI (chiave=valore, scrittura atomica)
  gui/cache.rs    ultima analisi, solo da mostrare all'apertura
  gui/history.rs  storico delle pulizie e ricrescita delle cache
```

### Come leggere la codebase in 5 minuti

1. Parti da `src/win.rs::delete_file_safe` per capire il contratto di cancellazione sicura.
2. Guarda `src/cleaner.rs` (`scan_all`, `clean_cats`) per la pipeline multithread (`worker_count = min(max(logical/4, 2), 8)`).
3. Leggi `src/orphans.rs` per il modello di prove incrociate e il formato `manifest.tsv` della quarantena (`quarantine_items`, `quarantine_external`, `restore_items`, `purge_items`).
4. Passa a `src/sessions.rs` e `src/sqlite.rs` per vedere come vengono verificati processi, stato git e API prima di toccare una sessione.

---

## Test e portabilità

Servono Rust MSVC 1.90 o successivo e il compilatore di risorse del Windows SDK. La compilazione produce solo `target\release\tergo-gui.exe`.

```powershell
cargo test --locked
cargo test --bin tergo-gui -- --ignored --test-threads=1
cargo clippy --all-targets --locked -- -D warnings
cargo build --release --locked
```

Il test grafico richiede una GPU e usa cartelle temporanee. Per generare le quattro schermate dimostrative imposta `TERGO_GUI_README=1` e `TERGO_GUI_CAPTURE` con la destinazione dei BMP.

> **Nota di compilazione (`.cargo/config.toml`)**: la configurazione include `-C target-cpu=native`, `+crt-static`, `/OPT:REF` e `/OPT:ICF`. Il binario prodotto è ottimizzato per la CPU di compilazione: prima di distribuirlo su altre macchine, rimuovi o sostituisci `target-cpu=native`.

---

## Limiti noti

- Tergo lascia sul disco file readonly nelle cache, cartelle ambigue, app recenti e sessioni con modifiche git tracciate.
- Le eliminazioni database di OpenCode e Lumen non sono reversibili; in SQLite lo spazio liberato da OpenCode viene riutilizzato internamente senza ridurre subito la dimensione del file.
- Un branch già pushato con PR aperta ma senza modifiche locali non è distinguibile da git come "lavoro in corso".
- La quarantena occupa spazio finché non viene svuotata con **Quarantena → Elimina**.
