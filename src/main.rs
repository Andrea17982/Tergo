use slimclean::cleaner::{Cat, CATS, DEFAULT_AGE_HOURS, MAX_AGE_HOURS, MIN_AGE_HOURS};
use slimclean::ui;
use slimclean::win;
use std::env;
use std::process;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_usage() {
    println!(
        r#"SlimClean {VERSION} - pulizia Windows minima, a rischio zero

USO
  slimclean                              menu interattivo (analisi finche' non confermi)
  slimclean --scan                       analisi in sola lettura di tutte le categorie
  slimclean --clean                      anteprima della pulizia delle categorie sicure
  slimclean --clean --yes                esegue la pulizia delle categorie sicure
  slimclean --clean --yes --all          include anche le categorie opzionali
  slimclean --clean --yes --only LISTA   solo le categorie indicate (es. temp,updater,devcache)
  slimclean --quarantine-orphans         anteprima dei residui AppData (nessuna modifica)
  slimclean --quarantine-orphans --yes   sposta i residui AppData in quarantena (recuperabile)
  slimclean --sessions                   anteprima delle sessioni AI concluse (sola lettura)
  slimclean --sessions --yes             pulisci le sessioni AI concluse: Claude Code/Codex in
                                         quarantena (recuperabile), OpenCode/Lumen rimossi
                                         dal loro database come i comandi ufficiali
  slimclean --full                       pulizia completa guidata (automatica + strumenti Microsoft +
                                         Docker + sessioni AI + domande SI/no per ogni voce in forse)
  slimclean --elevate                    riapre il menu come amministratore (UAC)
  slimclean --age-hours N                soglia eta' in ore (min {MIN_AGE_HOURS}, default {DEFAULT_AGE_HOURS} = 7 giorni, max {MAX_AGE_HOURS})

OPZIONI
  --age-hours N    proteggi i file modificati o creati meno di N ore fa (minimo 24)
  --only A,B,...   solo con --clean; categorie: temp, updater, dumps, browser, devcache, prefetch
  --all            solo con --clean; tutte le categorie, incluse le opzionali
  --yes            solo con --clean, --quarantine-orphans o --sessions; conferma l'esecuzione
  --quarantine-orphans  solo residui AppData: senza --yes mostra l'anteprima (codice 2)
  --sessions        solo sessioni AI concluse (Claude Code, Codex, OpenCode, Lumen, Antigravity,
                    Copilot): senza --yes mostra l'anteprima (codice 2). Mai sessioni attive,
                    aggiornate nelle ultime 24 ore o con progetto modificato non committato.
  --full            pulizia completa guidata: chiede conferma per cache sviluppatore, Cestino,
                    cleanmgr, DISM, Delivery Optimization, Docker e per ogni voce in forse
  --elevate        richiede UAC e riapre il menu interattivo come amministratore
                    (con --full: riapre la pulizia completa guidata come amministratore)
  -h, --help       mostra questo aiuto
  -V, --version    mostra la versione

UI GPU OPZIONALE (GPUI, nessuna tecnologia web)
  slimclean-gui.exe [--tab=clean|sessions|appdata|quarantine]
                    finestra nativa GPU: pulizia categorie, sessioni AI concluse,
                    residui AppData e quarantena, con conferma per ogni azione.
                    Compilazione: cargo build --profile gui --features gui --bin slimclean-gui
                    (slimclean.exe resta senza dipendenze e non include GPUI)

CATEGORIE
  1  temp       File temporanei utente                       [sicura]
  2  updater    Installer residui in %LOCALAPPDATA%\*-updater [sicura]
  3  dumps      Crash dump *.dmp e report WER utente         [sicura]
  4  browser    Cache browser e Internet Windows             [sicura]
  5  devcache   Cache uv, npm, pip, NuGet v3, electron...    [opzionale]
  6  prefetch   Temp di Windows e *.pf di Prefetch            [opzionale, admin]

MENU INTERATTIVO (altri tasti)
  F  pulizia completa guidata: automatica, strumenti Microsoft, Docker e domande
     SI/no per ogni elemento in forse
  L  residui app in AppData (prove incrociate, quarantena reversibile)
  A  sessioni AI concluse: elenco per CLI, esclude attive/recenti/progetti modificati;
     file in quarantena reversibile, OpenCode via API ufficiale, Lumen dal DB a app chiusa
  K  quarantena: ripristina o elimina definitivamente
  W  Pulizia disco di Windows: cleanmgr ufficiale, Cestino, shader cache,
     dump di sistema/WER, DISM, Delivery Optimization, Docker
  E  riavvia come amministratore; aprendo slimclean.exe come amministratore
     le funzioni admin sono gia' attive

SICUREZZA
  - solo radici autorizzate; mai Desktop, Documenti, Download, foto o intere unita'
  - file piu' recenti della soglia, in uso o in sola lettura: saltati e riportati
  - symlink e junction mai seguiti; nessun remove_dir_all; si rimuovono solo cartelle vuote
  - nessuna modifica a registro, servizi, SysMain, Windows Update, startup o impostazioni
  - le categorie opzionali non sono mai selezionate di default
  - residui AppData: candidati solo se inattivi da >= 30 giorni e senza app/PATH/processi/progetti
    corrispondenti; spostati in %LOCALAPPDATA%\SlimClean\Quarantena (ripristino con K nel menu)"#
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

fn run() -> i32 {
    let raw: Vec<String> = env::args().skip(1).collect();
    let mut scan = false;
    let mut clean = false;
    let mut quarantine_orphans = false;
    let mut sessions = false;
    let mut full = false;
    let mut all = false;
    let mut yes = false;
    let mut elevate = false;
    let mut help = false;
    let mut version = false;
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
        println!("SlimClean {VERSION}");
        return 0;
    }

    if scan && clean {
        return usage_error("--scan e --clean non possono essere usati insieme");
    }
    if quarantine_orphans {
        if scan || clean || sessions {
            return usage_error("--quarantine-orphans non si combina con --scan, --clean o --sessions");
        }
        if all || only.is_some() {
            return usage_error("--quarantine-orphans non si combina con --all o --only");
        }
        if elevate {
            return usage_error("--quarantine-orphans non richiede elevazione e non si combina con --elevate");
        }
    }
    if sessions {
        if scan || clean {
            return usage_error("--sessions non si combina con --scan o --clean");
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
    if yes && !clean && !quarantine_orphans && !sessions {
        return usage_error("--yes si usa solo con --clean, --quarantine-orphans o --sessions");
    }
    if all && only.is_some() {
        return usage_error("--all e --only sono alternativi");
    }
    if full {
        if scan || clean || quarantine_orphans || sessions {
            return usage_error("--full non si combina con --scan, --clean, --quarantine-orphans o --sessions");
        }
        if all || only.is_some() || yes {
            return usage_error(
                "--full e' guidata: non si combina con --all, --only o --yes (rispondi SI/no ai prompt)",
            );
        }
    }

    if elevate && !win::is_user_admin() {
        let result = if full {
            win::relaunch_elevated_with("--elevated --full")
        } else {
            win::relaunch_elevated()
        };
        match result {
            Ok(()) => {
                if full {
                    println!("SlimClean avviato come amministratore in una nuova finestra: rispondi ai prompt della pulizia completa.");
                } else {
                    println!("SlimClean avviato come amministratore in una nuova finestra.");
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

    if full {
        return ui::run_full_cleanup_cli(&profile, age_hours);
    }

    if scan {
        return ui::run_cli_scan(&profile, age_hours);
    }

    if quarantine_orphans {
        return ui::run_cli_quarantine_orphans(&profile, age_hours, yes);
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
        return ui::run_cli_clean(&profile, &selected, age_hours, yes);
    }

    ui::run_interactive(&profile)
}

fn main() {
    process::exit(run());
}
