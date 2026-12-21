use tergo::cleaner::{
    self, Cat, CleanOptions, DevTarget, CATS, DEFAULT_AGE_HOURS, MAX_AGE_HOURS, MIN_AGE_HOURS,
};
use tergo::orphans::OrphanScanOptions;
use tergo::ui;
use tergo::win;
use std::env;
use std::process;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_usage() {
    println!(
        r#"Tergo {VERSION} - pulizia Windows minima, a rischio zero

USO
  tergo                              menu interattivo (analisi finche' non confermi)
  tergo --scan                       analisi in sola lettura di tutte le categorie
  tergo --explain                    mostra cosa viene protetto/escluso e perche'
  tergo --windows                    stato Pulizia disco, Sensore memoria, Cestino, DISM, Docker
  tergo --cleanmgr MODO              esegue cleanmgr ufficiale: gui | sageset[:N] | sagerun[:N] | autoclean
  tergo --storage-sense              apre Impostazioni > Sensore memoria di Windows
  tergo --clean                      anteprima della pulizia delle categorie sicure
  tergo --clean --yes                esegue la pulizia delle categorie sicure
  tergo --clean --yes --all          include anche le categorie opzionali
  tergo --clean --yes --only LISTA   solo le categorie indicate (es. temp,updater,devcache)
  tergo --quarantine-orphans         anteprima dei residui AppData (nessuna modifica)
  tergo --quarantine-orphans --yes   sposta i residui AppData in quarantena (recuperabile)
  tergo --quarantine-shims           anteprima degli shim .cmd/.bat orfani
  tergo --quarantine-questionable LISTA [--yes]
                                     anteprima (o spostamento con --yes) in quarantena dei soli
                                         elementi "in forse" nominati (es. Local\AzureFunctionsTools)
  tergo --quarantine-shims --yes     sposta gli shim orfani in quarantena (recuperabile)
  tergo --sessions                   anteprima delle sessioni AI concluse (sola lettura)
  tergo --sessions --yes             pulisci le sessioni AI concluse: Claude Code/Codex in
                                         quarantena (recuperabile), OpenCode/Lumen rimossi
                                         dal loro database come i comandi ufficiali
  tergo --full                       pulizia completa guidata (automatica + strumenti Microsoft +
                                         Docker + sessioni AI + domande SI/no per ogni voce in forse)
  tergo --elevate                    riapre il menu come amministratore (UAC)
  tergo --age-hours N                soglia eta' in ore (min {MIN_AGE_HOURS}, default {DEFAULT_AGE_HOURS} = 7 giorni, max {MAX_AGE_HOURS})

OPZIONI
  --age-hours N          proteggi i file modificati o creati meno di N ore fa (minimo 24)
  --only A,B,...         solo con --clean; categorie: temp, updater, dumps, browser, devcache, prefetch
  --all                  solo con --clean; tutte le categorie, incluse le opzionali
  --dev-extra A,B,...    abilita sottovoci extra di devcache (es. cargo,playwright,pnpm-cache,gradle)
  --dev-all              abilita tutte le sottovoci di devcache (Playwright resta >= 30 giorni)
  --include-readonly     solo con --clean e devcache; sblocca ed elimina i file readonly in devcache
  --recent-questionable  mostra le voci "in forse" da 30 giorni invece di 90 (mai automatiche)
  --explain              con --scan o da solo; elenca cartelle protette/escluse e motivo esatto
  --yes                  con --clean, --quarantine-orphans, --quarantine-shims,
                         --quarantine-questionable o --sessions
  --quarantine-orphans   solo residui AppData: senza --yes mostra l'anteprima (codice 2)
  --quarantine-shims     solo shim .cmd/.bat orfani: senza --yes mostra l'anteprima (codice 2)
  --sessions             solo sessioni AI concluse (Claude Code, Codex, OpenCode, Lumen, Antigravity,
                         Copilot): senza --yes mostra l'anteprima (codice 2).
  --quarantine-questionable LISTA
                         solo gli elementi "in forse" nominati (separati da virgola, nome o
                         Local\Nome / Roaming\Nome): mai tutti in automatico; un nome sconosciuto
                         o ambiguo annulla tutto. Senza --yes mostra l'anteprima (codice 2)
  --full                 pulizia completa guidata: chiede conferma per cache sviluppatore, Cestino,
                         cleanmgr, DISM, Delivery Optimization, Docker e per ogni voce in forse;
                         senza admin propone subito il riavvio UAC e apre comunque cleanmgr
  --elevate              richiede UAC e riapre il menu (o --full) come amministratore
  -h, --help             mostra questo aiuto
  -V, --version          mostra la versione

UI GPU OPZIONALE (rust-glass / wgpu, nessuna tecnologia web)
  tergo-gui.exe [--tab=all|clean|windows|sessions|appdata|quarantine]
                    finestra nativa GPU in stile Liquid Glass: scheda "Tutto in uno"
                    che esegue in un colpo solo tutto cio' che hai selezionato
                    (pulizia sicura e devcache, strumenti Windows, sessioni AI,
                    quarantena AppData/"in forse"/shim, svuotamento quarantena),
                    piu' le singole schede, con una sola conferma esplicita.
                    Compilazione: cargo build --profile gui --features gui --bin tergo-gui
                    (tergo.exe resta senza dipendenze e non include la GUI)

CATEGORIE
  1  temp       File temporanei utente e SquirrelTemp        [sicura]
  2  updater    Installer residui in %LOCALAPPDATA%\*-updater [sicura]
  3  dumps      Crash dump *.dmp, CrashReportClient e WER    [sicura]
  4  browser    Cache browser (+Opera/Arc/Zen/WebView2)      [sicura]
  5  devcache   uv, npm, pip, NuGet v3, electron (+extra)    [opzionale]
  6  prefetch   Temp di Windows e *.pf di Prefetch            [opzionale, admin]

MENU INTERATTIVO (altri tasti)
  D  sottovoci devcache (cargo, playwright, pnpm-cache, gradle, ml-cache...) e toggle readonly
  X  diagnostica: perche' file/cartelle risultano protetti o esclusi
  F  pulizia completa guidata: automatica, strumenti Microsoft, Docker e domande
     SI/no per ogni elemento in forse
  L  residui app in AppData (prove incrociate, F elementi in forse SI/no, H shim orfani,
     quarantena reversibile)
  A  sessioni AI concluse: elenco per CLI, esclude attive/recenti/progetti modificati;
     file in quarantena reversibile, OpenCode via API ufficiale, Lumen dal DB a app chiusa
  K  quarantena: ripristina o elimina definitivamente
  W  Pulizia disco di Windows: cleanmgr (/d, /sageset, /sagerun, /autoclean),
     Sensore memoria (Impostazioni), Cestino, shader cache, dump sistema/WER,
     DISM, Delivery Optimization, Docker
  E  riavvia come amministratore; aprendo tergo.exe come amministratore
     le funzioni admin sono gia' attive

SICUREZZA
  - solo radici autorizzate; mai Desktop, Documenti, Download, foto o intere unita'
  - file piu' recenti della soglia, in uso o in sola lettura: saltati e riportati
  - symlink e junction mai seguiti; nessun remove_dir_all; si rimuovono solo cartelle vuote
  - nessuna modifica a registro, servizi, SysMain, Windows Update, startup o impostazioni
  - le categorie opzionali non sono mai selezionate di default
  - residui AppData: candidati solo se inattivi da >= 30 giorni e senza app/PATH/processi/progetti
    corrispondenti; spostati in %LOCALAPPDATA%\Tergo\Quarantena (ripristino con K nel menu)"#
    );
}

fn usage_error(message: &str) -> i32 {
    eprintln!("Errore: {message}\n");
    print_usage();
    2
}

fn parse_age(text: &str) -> Result<u64, String> {
    let value: u64 = text
        .trim()
        .parse()
        .map_err(|_| format!("--age-hours non valido: '{text}' (serve un numero intero)"))?;
    if !(MIN_AGE_HOURS..=MAX_AGE_HOURS).contains(&value) {
        return Err(format!(
            "--age-hours deve essere tra {MIN_AGE_HOURS} e {MAX_AGE_HOURS} ore (minimo 24 ore per sicurezza)"
        ));
    }
    Ok(value)
}

fn parse_only(text: &str) -> Result<Vec<Cat>, String> {
    let mut cats = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let cat = Cat::parse(part).ok_or_else(|| {
            format!("categoria sconosciuta '{part}' (valide: temp, updater, dumps, browser, devcache, prefetch)")
        })?;
        if !cats.contains(&cat) {
            cats.push(cat);
        }
    }
    if cats.is_empty() {
        Err("--only richiede almeno una categoria".to_string())
    } else {
        Ok(cats)
    }
}

fn parse_dev_extra(text: &str) -> Result<Vec<DevTarget>, String> {
    let mut targets = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let target = DevTarget::parse(part).ok_or_else(|| {
            let valid: Vec<&str> = cleaner::DEV_TARGETS.iter().map(|t| t.key()).collect();
            format!(
                "sottovoce devcache sconosciuta '{part}' (valide: {})",
                valid.join(", ")
            )
        })?;
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    if targets.is_empty() {
        Err("--dev-extra richiede almeno una sottovoce".to_string())
    } else {
        Ok(targets)
    }
}

fn parse_cleanmgr_mode(text: &str) -> Result<ui::CleanmgrMode, String> {
    let lower = text.trim().to_ascii_lowercase();
    if lower == "gui" {
        return Ok(ui::CleanmgrMode::Gui);
    }
    if lower == "autoclean" {
        return Ok(ui::CleanmgrMode::AutoClean);
    }
    if lower == "sageset" {
        return Ok(ui::CleanmgrMode::SageSet(1));
    }
    if lower == "sagerun" {
        return Ok(ui::CleanmgrMode::SageRun(1));
    }
    if let Some(rest) = lower.strip_prefix("sageset:") {
        let id: u32 = rest
            .parse()
            .map_err(|_| format!("profilo sageset non valido: '{rest}'"))?;
        if id > tergo::diskcleanup::MAX_CLEANMGR_PROFILE {
            return Err(format!(
                "profilo sageset fuori intervallo (0-{}): {id}",
                tergo::diskcleanup::MAX_CLEANMGR_PROFILE
            ));
        }
        return Ok(ui::CleanmgrMode::SageSet(id));
    }
    if let Some(rest) = lower.strip_prefix("sagerun:") {
        let id: u32 = rest
            .parse()
            .map_err(|_| format!("profilo sagerun non valido: '{rest}'"))?;
        if id > tergo::diskcleanup::MAX_CLEANMGR_PROFILE {
            return Err(format!(
                "profilo sagerun fuori intervallo (0-{}): {id}",
                tergo::diskcleanup::MAX_CLEANMGR_PROFILE
            ));
        }
        return Ok(ui::CleanmgrMode::SageRun(id));
    }
    Err(format!(
        "modo --cleanmgr non valido: '{text}' (usa gui, sageset[:N], sagerun[:N], autoclean)"
    ))
}

fn run() -> i32 {
    let raw: Vec<String> = env::args().skip(1).collect();
    let mut scan = false;
    let mut explain = false;
    let mut windows_status = false;
    let mut cleanmgr_mode: Option<ui::CleanmgrMode> = None;
    let mut open_storage_sense = false;
    let mut clean = false;
    let mut quarantine_orphans = false;
    let mut quarantine_shims = false;
    let mut quarantine_questionable: Option<Vec<String>> = None;
    let mut sessions = false;
    let mut full = false;
    let mut all = false;
    let mut yes = false;
    let mut elevate = false;
    let mut help = false;
    let mut version = false;
    let mut dev_all = false;
    let mut dev_extra: Option<Vec<DevTarget>> = None;
    let mut include_readonly = false;
    let mut recent_questionable = false;
    let mut only: Option<Vec<Cat>> = None;
    let mut age_hours = DEFAULT_AGE_HOURS;

    let mut i = 0;
    while i < raw.len() {
        let arg = &raw[i];
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) => (f, Some(v.to_string())),
            None => (arg.as_str(), None),
        };
        let reject_inline = |name: &str| -> Result<(), String> {
            if inline.is_some() {
                Err(format!("{name} non accetta un valore con '='"))
            } else {
                Ok(())
            }
        };
        match flag {
            "--scan" => {
                if let Err(e) = reject_inline("--scan") {
                    return usage_error(&e);
                }
                scan = true;
            }
            "--explain" => {
                if let Err(e) = reject_inline("--explain") {
                    return usage_error(&e);
                }
                explain = true;
            }
            "--windows" => {
                if let Err(e) = reject_inline("--windows") {
                    return usage_error(&e);
                }
                windows_status = true;
            }
            "--storage-sense" => {
                if let Err(e) = reject_inline("--storage-sense") {
                    return usage_error(&e);
                }
                open_storage_sense = true;
            }
            "--cleanmgr" => {
                let value = match inline {
                    Some(v) => v,
                    None => {
                        i += 1;
                        if i >= raw.len() {
                            return usage_error("--cleanmgr richiede un modo (gui, sageset[:N], sagerun[:N], autoclean)");
                        }
                        raw[i].clone()
                    }
                };
                match parse_cleanmgr_mode(&value) {
                    Ok(mode) => cleanmgr_mode = Some(mode),
                    Err(e) => return usage_error(&e),
                }
            }
            "--clean" => {
                if let Err(e) = reject_inline("--clean") {
                    return usage_error(&e);
                }
                clean = true;
            }
            "--quarantine-orphans" => {
                if let Err(e) = reject_inline("--quarantine-orphans") {
                    return usage_error(&e);
                }
                quarantine_orphans = true;
            }
            "--quarantine-shims" => {
                if let Err(e) = reject_inline("--quarantine-shims") {
                    return usage_error(&e);
                }
                quarantine_shims = true;
            }
            "--quarantine-questionable" => {
                let value = match inline {
                    Some(v) => v,
                    None => {
                        i += 1;
                        if i >= raw.len() {
                            return usage_error("--quarantine-questionable richiede un elenco di elementi 'in forse'");
                        }
                        raw[i].clone()
                    }
                };
                let names: Vec<String> = value
                    .split(',')
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect();
                if names.is_empty() {
                    return usage_error("--quarantine-questionable richiede almeno un elemento");
                }
                quarantine_questionable = Some(names);
            }
            "--sessions" => {
                if let Err(e) = reject_inline("--sessions") {
                    return usage_error(&e);
                }
                sessions = true;
            }
            "--full" => {
                if let Err(e) = reject_inline("--full") {
                    return usage_error(&e);
                }
                full = true;
            }
            "--all" => {
                if let Err(e) = reject_inline("--all") {
                    return usage_error(&e);
                }
                all = true;
            }
            "--dev-all" => {
                if let Err(e) = reject_inline("--dev-all") {
                    return usage_error(&e);
                }
                dev_all = true;
            }
            "--include-readonly" => {
                if let Err(e) = reject_inline("--include-readonly") {
                    return usage_error(&e);
                }
                include_readonly = true;
            }
            "--recent-questionable" => {
                if let Err(e) = reject_inline("--recent-questionable") {
                    return usage_error(&e);
                }
                recent_questionable = true;
            }
            "--yes" | "-y" => {
                if let Err(e) = reject_inline("--yes") {
                    return usage_error(&e);
                }
                yes = true;
            }
            "--elevate" => {
                if let Err(e) = reject_inline("--elevate") {
                    return usage_error(&e);
                }
                elevate = true;
            }
            "--elevated" => {}
            "--help" | "-h" => help = true,
            "--version" | "-V" => version = true,
            "--only" => {
                let value = match inline {
                    Some(v) => v,
                    None => {
                        i += 1;
                        if i >= raw.len() {
                            return usage_error("--only richiede un elenco di categorie");
                        }
                        raw[i].clone()
                    }
                };
                match parse_only(&value) {
                    Ok(cats) => only = Some(cats),
                    Err(e) => return usage_error(&e),
                }
            }
            "--dev-extra" => {
                let value = match inline {
                    Some(v) => v,
                    None => {
                        i += 1;
                        if i >= raw.len() {
                            return usage_error("--dev-extra richiede un elenco di sottovoci");
                        }
                        raw[i].clone()
                    }
                };
                match parse_dev_extra(&value) {
                    Ok(list) => dev_extra = Some(list),
                    Err(e) => return usage_error(&e),
                }
            }
            "--age-hours" => {
                let value = match inline {
                    Some(v) => v,
                    None => {
                        i += 1;
                        if i >= raw.len() {
                            return usage_error("--age-hours richiede un numero di ore");
                        }
                        raw[i].clone()
                    }
                };
                match parse_age(&value) {
                    Ok(v) => age_hours = v,
                    Err(e) => return usage_error(&e),
                }
            }
            _ => return usage_error(&format!("opzione non riconosciuta: {arg}")),
        }
        i += 1;
    }

    if help {
        print_usage();
        return 0;
    }
    if version {
        println!("Tergo {VERSION}");
        return 0;
    }

    if scan && clean {
        return usage_error("--scan e --clean non possono essere usati insieme");
    }
    if dev_all && dev_extra.is_some() {
        return usage_error("--dev-all e --dev-extra sono alternativi");
    }
    if include_readonly && !clean {
        return usage_error("--include-readonly si usa solo con --clean");
    }
    if open_storage_sense
        && (scan || clean || full || quarantine_orphans || quarantine_shims || quarantine_questionable.is_some() || sessions || explain || windows_status || cleanmgr_mode.is_some())
    {
        return usage_error("--storage-sense non si combina con altri comandi");
    }
    if cleanmgr_mode.is_some()
        && (scan || clean || full || quarantine_orphans || quarantine_shims || quarantine_questionable.is_some() || sessions || explain || windows_status)
    {
        return usage_error("--cleanmgr non si combina con altri comandi");
    }
    if windows_status
        && (scan || clean || full || quarantine_orphans || quarantine_shims || quarantine_questionable.is_some() || sessions || explain)
    {
        return usage_error("--windows non si combina con altri comandi");
    }
    if quarantine_orphans {
        if scan || clean || sessions || quarantine_shims || explain {
            return usage_error("--quarantine-orphans non si combina con --scan, --clean, --sessions, --quarantine-shims o --explain");
        }
        if all || only.is_some() {
            return usage_error("--quarantine-orphans non si combina con --all o --only");
        }
        if elevate {
            return usage_error("--quarantine-orphans non richiede elevazione e non si combina con --elevate");
        }
    }
    if quarantine_questionable.is_some() {
        if scan || clean || sessions || full || explain || quarantine_orphans || quarantine_shims {
            return usage_error("--quarantine-questionable non si combina con altri comandi");
        }
        if all || only.is_some() || dev_all || dev_extra.is_some() {
            return usage_error("--quarantine-questionable non si combina con --all, --only, --dev-extra o --dev-all");
        }
        if elevate {
            return usage_error("--quarantine-questionable non richiede elevazione e non si combina con --elevate");
        }
    }
    if quarantine_shims {
        if scan || clean || sessions || full || explain {
            return usage_error("--quarantine-shims non si combina con --scan, --clean, --sessions, --full o --explain");
        }
        if all || only.is_some() {
            return usage_error("--quarantine-shims non si combina con --all o --only");
        }
        if elevate {
            return usage_error("--quarantine-shims non richiede elevazione e non si combina con --elevate");
        }
    }
    if sessions {
        if scan || clean || explain {
            return usage_error("--sessions non si combina con --scan, --clean o --explain");
        }
        if full {
            return usage_error("--sessions non si combina con --full (le sessioni sono la Fase 5)");
        }
        if all || only.is_some() {
            return usage_error("--sessions non si combina con --all o --only");
        }
        if elevate {
            return usage_error("--sessions non richiede elevazione e non si combina con --elevate");
        }
    }
    if all && !clean {
        return usage_error("--all si usa solo con --clean");
    }
    if only.is_some() && !clean {
        return usage_error("--only si usa solo con --clean");
    }
    if yes
        && !clean
        && !quarantine_orphans
        && !quarantine_shims
        && quarantine_questionable.is_none()
        && !sessions
    {
        return usage_error(
            "--yes si usa solo con --clean, --quarantine-orphans, --quarantine-shims, --quarantine-questionable o --sessions",
        );
    }
    if all && only.is_some() {
        return usage_error("--all e --only sono alternativi");
    }
    if full {
        if scan || clean || quarantine_orphans || quarantine_shims || quarantine_questionable.is_some() || sessions || explain {
            return usage_error("--full non si combina con --scan, --clean, --quarantine-orphans, --quarantine-shims, --sessions o --explain");
        }
        if all || only.is_some() || yes {
            return usage_error(
                "--full e' guidata: non si combina con --all, --only o --yes (rispondi SI/no ai prompt)",
            );
        }
    }

    let mut clean_opts = CleanOptions::default();
    if dev_all {
        clean_opts.dev_targets = cleaner::all_dev_selection();
    } else if let Some(ref extras) = dev_extra {
        for target in extras {
            clean_opts.dev_targets[target.idx()] = true;
        }
    }
    clean_opts.unlock_readonly_devcache = include_readonly;

    let orphan_opts = OrphanScanOptions {
        include_recent_questionable: recent_questionable,
    };

    if open_storage_sense {
        return ui::run_cli_open_storage_sense();
    }

    if let Some(mode) = cleanmgr_mode {
        if elevate && !win::is_user_admin() {
            let param = match mode {
                ui::CleanmgrMode::Gui => "--elevated --cleanmgr gui".to_string(),
                ui::CleanmgrMode::AutoClean => "--elevated --cleanmgr autoclean".to_string(),
                ui::CleanmgrMode::SageSet(id) => format!("--elevated --cleanmgr sageset:{id}"),
                ui::CleanmgrMode::SageRun(id) => format!("--elevated --cleanmgr sagerun:{id}"),
            };
            return match win::relaunch_elevated_with(&param) {
                Ok(()) => {
                    println!("Tergo avviato come amministratore in una nuova finestra.");
                    0
                }
                Err(code) => {
                    eprintln!("Elevazione non riuscita o annullata (codice {code}).");
                    1
                }
            };
        }
        return ui::run_cli_cleanmgr(mode);
    }

    if elevate && !win::is_user_admin() {
        let result = if full {
            win::relaunch_elevated_with(&ui::full_elevated_params(age_hours, &clean_opts, &orphan_opts))
        } else {
            win::relaunch_elevated()
        };
        match result {
            Ok(()) => {
                if full {
                    println!("Tergo avviato come amministratore in una nuova finestra: rispondi ai prompt della pulizia completa.");
                } else {
                    println!("Tergo avviato come amministratore in una nuova finestra.");
                }
                return 0;
            }
            Err(code) => {
                eprintln!("Elevazione non riuscita o annullata (codice {code}).");
                return 1;
            }
        }
    }

    let profile = win::build_profile();

    if windows_status {
        return ui::run_cli_windows_status(&profile, age_hours);
    }

    if full {
        return ui::run_full_cleanup_cli(&profile, age_hours, &clean_opts, &orphan_opts);
    }

    if scan || explain {
        return ui::run_cli_scan_with_opts(
            &profile,
            age_hours,
            &clean_opts,
            &orphan_opts,
            explain,
        );
    }

    if quarantine_orphans {
        return ui::run_cli_quarantine_orphans_with_opts(
            &profile,
            age_hours,
            &orphan_opts,
            yes,
        );
    }

    if let Some(ref names) = quarantine_questionable {
        return ui::run_cli_quarantine_questionable(&profile, age_hours, &orphan_opts, names, yes);
    }

    if quarantine_shims {
        return ui::run_cli_quarantine_shims(&profile, age_hours, yes);
    }

    if sessions {
        return ui::run_cli_sessions(&profile, yes);
    }

    if clean {
        let mut selected = [false; 6];
        if let Some(ref cats) = only {
            for cat in cats {
                selected[cat.idx()] = true;
            }
        } else if all {
            selected = [true; 6];
        } else {
            for cat in CATS {
                selected[cat.idx()] = cat.default_selected();
            }
        }
        return ui::run_cli_clean_with_opts(
            &profile,
            &selected,
            age_hours,
            &clean_opts,
            yes,
        );
    }

    ui::run_interactive(&profile)
}

fn main() {
    process::exit(run());
}
