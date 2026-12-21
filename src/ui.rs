//! Interfaccia a console: italiana, senza dipendenze, con colori ANSI solo su
//! console reale. In modalita' interattiva nulla viene modificato finche'
//! l'utente non seleziona `P` e conferma scrivendo `SI`.

use crate::cleaner::{self, Cat, CleanTotals, ScanReport, CATS};
use crate::diskcleanup;
use crate::orphans::{self, OrphanCandidate, OrphanReport, QuarantineItem};
use crate::sessions::{self, CliKind, SessionCleanResult, SessionEntry, SessionScan};
use crate::win;
use crate::win::Profile;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

static COLORS: AtomicBool = AtomicBool::new(false);

fn color_enabled() -> bool {
    COLORS.load(Ordering::Relaxed)
}

fn c(code: &str, text: &str) -> String {
    if color_enabled() {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

fn fmt_int(value: u64) -> String {
    let raw = value.to_string();
    let mut out = String::with_capacity(raw.len() + raw.len() / 3);
    let bytes = raw.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(*b as char);
    }
    out
}

pub fn human(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", b / GIB).replace('.', ",")
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", b / MIB).replace('.', ",")
    } else if bytes >= 1024 {
        format!("{:.0} KB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn fmt_ram(gb: f64) -> String {
    format!("{gb:.1}").replace('.', ",")
}

fn fmt_seconds(ms: u128) -> String {
    format!("{:.2}", (ms as f64) / 1000.0).replace('.', ",")
}

fn age_label(age_hours: u64) -> String {
    if age_hours.is_multiple_of(24) {
        let days = age_hours / 24;
        if days == 1 {
            "1 giorno".to_string()
        } else {
            format!("{days} giorni")
        }
    } else {
        format!("{age_hours} ore")
    }
}

fn short_label(cat: Cat) -> &'static str {
    match cat {
        Cat::Temp => "Temp",
        Cat::Updater => "Updater",
        Cat::Dumps => "Dump",
        Cat::Browser => "Browser",
        Cat::DevCache => "Dev",
        Cat::Prefetch => "Prefetch",
    }
}

fn type_label(cat: Cat, admin: bool) -> &'static str {
    match cat.safety() {
        cleaner::Safety::Safe => "sicura",
        cleaner::Safety::Optional => {
            if cat == Cat::Prefetch && !admin {
                "opz. admin"
            } else {
                "opzionale"
            }
        }
    }
}

fn print_header(profile: &Profile, age_hours: u64) {
    let line = "=".repeat(86);
    println!("{}", c("1;36", &line));
    println!("{}", c("1;36", " SlimClean 1.3  -  pulizia Windows minima, a rischio zero"));
    println!("{}", c("1;36", &line));

    let mut os = profile.os_name.clone();
    if !profile.edition.is_empty() {
        os.push(' ');
        os.push_str(&profile.edition);
    }
    if profile.build > 0 {
        os.push_str(&format!(" · build {}", profile.build));
    }
    if !profile.display_version.is_empty() {
        os.push_str(&format!(" · {}", profile.display_version));
    }
    println!(" PC       : {os}");
    println!(
        " Hardware : {} · {} thread · {} GB RAM",
        profile.cpu,
        profile.logical_cpus,
        fmt_ram(profile.ram_gb)
    );
    println!(
        " Profilo  : {} · {} worker I/O · SysMain {}",
        if profile.admin {
            "amministratore"
        } else {
            "utente standard"
        },
        profile.workers,
        profile.sysmain
    );
    println!(
        " Sicurezza: soglia {} (file non modificati da almeno {} ore)",
        age_label(age_hours),
        age_hours
    );
    println!("            nessuna modifica a registro, servizi, impostazioni o file personali.");
}

fn print_diagnostics(
    report: &ScanReport,
    selected: &[bool; 6],
    elapsed_ms: Option<u128>,
    only_selected_notes: bool,
) {
    let mut notes: Vec<String> = Vec::new();
    for cat in CATS {
        if only_selected_notes && !selected[cat.idx()] {
            continue;
        }
        for note in &report.notes[cat.idx()] {
            notes.push(format!("[{}] {}", short_label(cat), note));
        }
    }
    let selected_errors: u64 = CATS
        .iter()
        .filter(|cat| selected[cat.idx()])
        .map(|cat| report.cats[cat.idx()].errors)
        .sum();
    if selected_errors > 0 {
        notes.push(format!(
            "[Avviso] {} errori di lettura nelle categorie selezionate",
            fmt_int(selected_errors)
        ));
    }

    if !notes.is_empty() {
        println!("\n {}", c("1", "Note:"));
        for note in &notes {
            println!("  - {}", c("2", note));
        }
    }

    match report.orphans.len() {
        0 => println!(
            "\n {}",
            c(
                "2",
                " Residui nel registro (sola lettura): nessuna voce con percorso mancante."
            )
        ),
        n => {
            println!(
                "\n {}",
                c(
                    "33",
                    &format!(
                        " Residui nel registro (sola lettura, mai modificato): {} voci con percorso mancante:",
                        n
                    )
                )
            );
            for orphan in report.orphans.iter().take(6) {
                println!("  - {}  ->  {}", orphan.name, c("2", &orphan.location));
            }
            if n > 6 {
                println!("  ... e altre {} voci", n - 6);
            }
        }
    }

    if let Some(ms) = elapsed_ms {
        println!(
            " {}",
            c(
                "2",
                &format!(" Analisi completata in {} s (sola lettura).", fmt_seconds(ms))
            )
        );
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    if max_chars <= 3 {
        return text.chars().take(max_chars).collect();
    }
    let mut out: String = text.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

fn print_orphan_rows(candidates: &[OrphanCandidate], selected: Option<&[bool]>) {
    let header = match selected {
        Some(_) => format!(
            " {:>2}  {:<3}  {:<38}  {:>11}  {:>8}  {:<16}",
            "#", "Sel", "Percorso", "Dimensione", "Inattiva", "Note"
        ),
        None => format!(
            " {:>2}  {:<38}  {:>11}  {:>8}  {:<16}",
            "#", "Percorso", "Dimensione", "Inattiva", "Note"
        ),
    };
    println!("{}", c("1", &header));
    for (i, candidate) in candidates.iter().enumerate() {
        let path = truncate_chars(&candidate.display_path(), 38);
        let hint = truncate_chars(&candidate.hint_label(), 16);
        let idle = format!("{} g", candidate.idle_days);
        let (row, style) = match selected {
            Some(sel) => (
                format!(
                    " {:>2}  {:<3}  {:<38}  {:>11}  {:>8}  {:<16}",
                    i + 1,
                    if sel[i] { "[x]" } else { "[ ]" },
                    path,
                    human(candidate.bytes),
                    idle,
                    hint
                ),
                if sel[i] { "33" } else { "2" },
            ),
            None => (
                format!(
                    " {:>2}  {:<38}  {:>11}  {:>8}  {:<16}",
                    i + 1,
                    path,
                    human(candidate.bytes),
                    idle,
                    hint
                ),
                "",
            ),
        };
        if style.is_empty() {
            println!("{row}");
        } else {
            println!("{}", c(style, &row));
        }
    }
}

/// Elenco completo dei candidati (usato da `--scan`, `--quarantine-orphans` e
/// dalla schermata di revisione).
fn print_orphan_listing(
    report: &OrphanReport,
    selected: Option<&[bool]>,
    age_hours: u64,
) {
    let idle_days = orphans::orphan_min_idle_days(age_hours);
    let (bytes, files) = report.totals();
    println!(
        " {} cartelle candidate · {} · {} file — inattive da almeno {} giorni",
        fmt_int(report.candidates.len() as u64),
        human(bytes),
        fmt_int(files),
        idle_days
    );
    println!(
        " {}",
        c(
            "2",
            "Criteri: nessuna app installata/PATH/processo/Start Menu/progetto corrispondente; esclusi sistema e produttori noti."
        )
    );
    if report.candidates.is_empty() {
        println!(" Nessun residuo AppData con i criteri attuali.");
    } else {
        println!();
        print_orphan_rows(&report.candidates, selected);
        let empty = report.candidates.iter().filter(|c| c.bytes == 0).count();
        if empty > 0 {
            println!(
                " {}",
                c(
                    "2",
                    &format!(
                        "Incluse {} cartelle vuote (0 B): sono residui di pari livello, inattivi da almeno {} giorni.",
                        empty, idle_days
                    )
                )
            );
        }
    }
    if !report.questionable.is_empty() {
        println!(
            "\n {} ({} elementi — non spostati automaticamente; decidi con F / --full):",
            c("1;33", "In forse"),
            report.questionable.len()
        );
        for item in &report.questionable {
            let candidate = &item.candidate;
            println!(
                "  - {:<38} {:>11}  {:>5} g  {}",
                truncate_chars(&candidate.display_path(), 38),
                human(candidate.bytes),
                candidate.idle_days,
                c("2", item.reason)
            );
        }
    }
    for note in &report.notes {
        println!(" {}", c("2", &format!("- {note}")));
    }
}

fn print_quarantine_brief() {
    let items = orphans::list_quarantine();
    if items.is_empty() {
        println!("\n Quarantena: vuota.");
        return;
    }
    let bytes: u64 = items.iter().map(|item| item.bytes).sum();
    println!(
        "\n Quarantena: {} elementi · {} — nel menu interattivo premi K per ripristinare o eliminare.",
        fmt_int(items.len() as u64),
        human(bytes)
    );
}

fn print_appdata_status(report: &OrphanReport, age_hours: u64) {
    let idle_days = orphans::orphan_min_idle_days(age_hours);
    let (bytes, files) = report.totals();
    let quarantine = orphans::list_quarantine();
    let q_bytes: u64 = quarantine.iter().map(|item| item.bytes).sum();
    println!("\n {}", c("1;36", "Residui app in AppData"));
    println!(
        "  Candidati: {} cartelle · {} · {} file (inattive da >= {} giorni)",
        fmt_int(report.candidates.len() as u64),
        human(bytes),
        fmt_int(files),
        idle_days
    );
    println!(
        "  {} premi L per rivederli e spostarli in quarantena",
        c("2", "->")
    );
    if !report.questionable.is_empty() {
        let q_bytes: u64 = report.questionable.iter().map(|item| item.candidate.bytes).sum();
        println!(
            "  In forse: {} elementi · {} — in F (pulizia completa) ti chiedo SI/no con il motivo",
            fmt_int(report.questionable.len() as u64),
            human(q_bytes)
        );
    }
    if quarantine.is_empty() {
        println!("  Quarantena: vuota · premi K per gestirla");
    } else {
        println!(
            "  Quarantena: {} elementi · {} · premi K per ripristinare o eliminare",
            fmt_int(quarantine.len() as u64),
            human(q_bytes)
        );
    }
    for note in &report.notes {
        println!("  - {}", c("2", note));
    }
}

fn print_quarantine_move_result(result: &orphans::QuarantineMoveResult) {
    let (style, title) = if result.moved.is_empty() {
        ("1;33", "Quarantena: nessuno spostamento")
    } else {
        ("1;32", "Quarantena completata")
    };
    println!("\n {}", c(style, title));
    if !result.moved.is_empty() {
        println!(
            "  Cartelle spostate : {}  ({} file, {})",
            fmt_int(result.moved.len() as u64),
            fmt_int(result.moved_files),
            human(result.moved_bytes)
        );
        println!("  Lotto             : {}", result.batch_dir.display());
    }
    if !result.failed.is_empty() {
        println!("  Non spostate      : {}", fmt_int(result.failed.len() as u64));
        for (label, reason) in result.failed.iter().take(10) {
            println!("   - {}: {}", label, reason);
        }
        if result.failed.len() > 10 {
            println!("   ... e altre {} non spostate", result.failed.len() - 10);
        }
    }
    if !result.moved.is_empty() {
        println!(
            "  {}",
            c(
                "2",
                "Nessun file e' stato cancellato: dalla quarantena puoi ripristinare (K) o eliminare definitivamente."
            )
        );
    }
}

fn print_table(report: &ScanReport, selected: &[bool; 6], admin: bool, interactive: bool) {
    println!();
    if interactive {
        println!(
            " {}",
            c(
                "1",
                &format!(
                    " {:<2}  {:<3}  {:<36}  {:<11}  {:>12}  {:>9}",
                    "#", "Sel", "Categoria", "Tipo", "Recuperabili", "File"
                )
            )
        );
        for cat in CATS {
            let i = cat.idx();
            let sc = &report.cats[i];
            let mark = if selected[i] { "[x]" } else { "[ ]" };
            let row = format!(
                " {:<2}  {:<3}  {:<36}  {:<11}  {:>12}  {:>9}",
                i + 1,
                mark,
                cat.title(),
                type_label(cat, admin),
                human(sc.eligible_bytes),
                fmt_int(sc.eligible_files)
            );
            let styled = if selected[i] {
                if cat.safety() == cleaner::Safety::Safe {
                    c("32", &row)
                } else {
                    c("33", &row)
                }
            } else {
                c("2", &row)
            };
            println!("{styled}");
        }
    } else {
        println!(
            " {}",
            c(
                "1",
                &format!(
                    " {:<2}  {:<36}  {:<11}  {:>12}  {:>9}",
                    "#", "Categoria", "Tipo", "Recuperabili", "File"
                )
            )
        );
        for cat in CATS {
            let i = cat.idx();
            let sc = &report.cats[i];
            let row = format!(
                " {:<2}  {:<36}  {:<11}  {:>12}  {:>9}",
                i + 1,
                cat.title(),
                type_label(cat, admin),
                human(sc.eligible_bytes),
                fmt_int(sc.eligible_files)
            );
            let styled = if cat.safety() == cleaner::Safety::Safe {
                c("32", &row)
            } else {
                c("33", &row)
            };
            println!("{styled}");
        }
    }
    println!(" {}", c("2", &"-".repeat(84)));
}

fn selected_protected(report: &ScanReport, selected: &[bool; 6]) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    for cat in CATS {
        let i = cat.idx();
        if selected[i] {
            bytes += report.cats[i].protected_bytes;
            files += report.cats[i].protected_files;
        }
    }
    (bytes, files)
}

fn print_selection_summary(report: &ScanReport, selected: &[bool; 6]) {
    let (bytes, files) = cleaner::selected_totals(&report.cats, selected);
    let count = selected.iter().filter(|&&on| on).count();
    let categories = if count == 1 {
        "1 categoria".to_string()
    } else {
        format!("{count} categorie")
    };
    println!(
        " Selezionate: {} · {} file · {} stimati",
        categories,
        fmt_int(files),
        human(bytes)
    );
    let (prot_bytes, prot_files) = selected_protected(report, selected);
    if prot_files > 0 {
        println!(
            " Protetti dalla soglia (recenti o appena creati): {} · {} file",
            human(prot_bytes),
            fmt_int(prot_files)
        );
    }
}

fn print_all_totals(report: &ScanReport) {
    let (safe_bytes, safe_files) = cleaner::selected_totals(&report.cats, &[true, true, true, true, false, false]);
    let (all_bytes, all_files) = cleaner::selected_totals(&report.cats, &[true; 6]);
    println!(
        " Totale categorie sicure : {} · {} file",
        human(safe_bytes),
        fmt_int(safe_files)
    );
    println!(
        " Totale con opzionali    : {} · {} file",
        human(all_bytes),
        fmt_int(all_files)
    );
}

fn print_details(admin: bool) {
    println!("\n {}", c("1;36", "Dettaglio categorie"));
    for cat in CATS {
        println!(
            "\n  {} {}  [{}]",
            c("1", cat.title()),
            c("2", &format!("({})", cat.key())),
            type_label(cat, admin)
        );
        println!("    {}", cat.description());
    }
    println!(
        "\n  {}",
        c(
            "2",
            "In ogni caso: file in uso, in sola lettura, collegamenti e file piu' recenti della soglia non vengono mai toccati."
        )
    );
    println!(
        "  {}",
        c(
            "2",
            "Le cartelle vuote vengono rimosse solo dentro le aree temporanee/cache pulite, mai in Documenti, Desktop o simili."
        )
    );
}

pub fn run_cli_scan(profile: &Profile, age_hours: u64) -> i32 {
    COLORS.store(win::enable_virtual_terminal(), Ordering::Relaxed);
    let started = std::time::Instant::now();
    let report = cleaner::scan_all(profile.admin, age_hours, profile.workers);
    let orphan_report = orphans::scan_orphans(age_hours, profile.workers);
    let session_scan = sessions::scan_sessions();
    let elapsed = started.elapsed().as_millis();

    print_header(profile, age_hours);
    print_table(&report, &[false; 6], profile.admin, false);
    print_all_totals(&report);
    let all = [true; 6];
    print_diagnostics(&report, &all, Some(elapsed), false);

    println!("\n");
    print_session_scan(&session_scan);

    println!(
        "\n {}",
        c("1;36", "Residui app in AppData (candidati, sola lettura)")
    );
    print_orphan_listing(&orphan_report, None, age_hours);
    print_quarantine_brief();

    println!(
        "\n {}",
        c(
            "2",
            "Sola analisi: nessun file e' stato modificato. Per pulire: slimclean --clean --yes (--all per le opzionali)."
        )
    );
    println!(
        " {}",
        c(
            "2",
            "Per i residui AppData: slimclean (menu, poi L) oppure slimclean --quarantine-orphans [--yes]."
        )
    );
    println!(
        " {}",
        c(
            "2",
            "Per le sessioni AI concluse: slimclean (menu, poi A) oppure slimclean --sessions [--yes]."
        )
    );
    0
}

/// Modalità `--full`: pulizia completa guidata da riga di comando.
pub fn run_full_cleanup_cli(profile: &Profile, age_hours: u64) -> i32 {
    COLORS.store(win::enable_virtual_terminal(), Ordering::Relaxed);
    let _ = full_cleanup_wizard(profile, age_hours, false);
    0
}

/// Anteprima o esecuzione (con `--yes`) dello spostamento in quarantena di
/// tutti i candidati residui AppData.
pub fn run_cli_quarantine_orphans(
    profile: &Profile,
    age_hours: u64,
    confirmed: bool,
) -> i32 {
    COLORS.store(win::enable_virtual_terminal(), Ordering::Relaxed);
    let started = std::time::Instant::now();
    let report = orphans::scan_orphans(age_hours, profile.workers);
    let elapsed = started.elapsed().as_millis();

    print_header(profile, age_hours);
    println!(
        "\n {}",
        c("1;36", "Residui app in AppData — quarantena reversibile")
    );
    println!(
        " {}",
        c(
            "2",
            "Le cartelle vengono spostate in %LOCALAPPDATA%\\SlimClean\\Quarantena, non cancellate."
        )
    );
    print_orphan_listing(&report, None, age_hours);
    println!(
        " {}",
        c("2", &format!("Analisi completata in {} s.", fmt_seconds(elapsed)))
    );

    if report.candidates.is_empty() {
        print_quarantine_brief();
        println!("\n {}", c("1;32", "Nessun residuo AppData da mettere in quarantena."));
        return 0;
    }
    if !confirmed {
        println!(
            "\n {}",
            c(
                "1;33",
                "Anteprima: nessuna cartella e' stata spostata. Aggiungi --yes per spostare tutti i candidati in quarantena."
            )
        );
        return 2;
    }

    println!(
        "\n Spostamento in quarantena di {} cartelle...",
        fmt_int(report.candidates.len() as u64)
    );
    io::stdout().flush().ok();
    let result = orphans::quarantine_items(&report.candidates);
    print_quarantine_move_result(&result);
    print_quarantine_brief();
    if result.moved.is_empty() {
        1
    } else {
        0
    }
}

fn session_detail_label(entry: &SessionEntry) -> String {
    match entry.action {
        sessions::SessionAction::Quarantine => {
            format!("{} / {} file", human(entry.bytes), fmt_int(entry.files))
        }
        _ => "database interno".to_string(),
    }
}

fn truncate_left(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars <= 3 {
        return text.chars().skip(count - max_chars).collect();
    }
    let tail: String = text.chars().skip(count - (max_chars - 3)).collect();
    format!("...{tail}")
}

fn print_session_scan(scan: &SessionScan) {
    let eligible_count = scan.eligible_count();
    let quarantinable_bytes = scan.eligible_file_bytes();
    println!(
        " {}",
        c(
            "1;36",
            "Sessioni AI concluse (Claude Code, Codex, OpenCode, Lumen, Antigravity, Copilot)"
        )
    );
    println!(
        " {}",
        c(
            "2",
            "Criteri: non attiva in questo momento, non aggiornata nelle ultime 24 ore, progetto senza modifiche git non committate."
        )
    );
    println!(
        " {}",
        c(
            "2",
            "Non vengono mai toccati configurazioni, credenziali, plugin, cache, cronologia prompt o file di progetto."
        )
    );
    println!();
    for cli in CliKind::all() {
        let total = scan.entries.iter().filter(|e| e.cli == cli).count();
        if total == 0 {
            continue;
        }
        let eligible: Vec<&SessionEntry> = scan
            .entries
            .iter()
            .filter(|e| e.cli == cli && e.eligible)
            .collect();
        let skipped = total - eligible.len();
        let bytes: u64 = eligible.iter().map(|e| e.bytes).sum();
        let detail = if !eligible.is_empty() && bytes > 0 {
            format!(" · {}", human(bytes))
        } else {
            String::new()
        };
        println!(
            "  {:<16} {:>4} idonee{}  ·  {:>4} saltate/protette",
            cli.label(),
            eligible.len(),
            detail,
            skipped
        );
    }
    println!(
        "  {:<16} {:>4} idonee totali ({}{})",
        "Totale",
        eligible_count,
        human(quarantinable_bytes),
        if scan.eligible_db_count() > 0 {
            format!(" su file + {} in database", scan.eligible_db_count())
        } else {
            String::new()
        }
    );

    let file_entries: Vec<&SessionEntry> = scan
        .eligible()
        .filter(|entry| entry.action == sessions::SessionAction::Quarantine)
        .collect();
    let db_entries: Vec<&SessionEntry> = scan
        .eligible()
        .filter(|entry| entry.action != sessions::SessionAction::Quarantine)
        .collect();

    if eligible_count == 0 {
        println!(
            "\n {}",
            c("2", "Nessuna sessione AI conclusa da pulire con i criteri attuali.")
        );
    }
    if !file_entries.is_empty() {
        println!(
            "\n {}",
            c("1;33", "Sessioni su file da spostare in quarantena (reversibile con K):")
        );
        println!(
            " {}",
            c(
                "1",
                &format!(
                    " {:<15}  {:>8}  {:<22}  {:<34}  {}",
                    "CLI", "Inattiva", "Contenuto", "Progetto", "Sessione"
                )
            )
        );
        const MAX_ROWS: usize = 40;
        for entry in file_entries.iter().take(MAX_ROWS) {
            let project = if entry.project.is_empty() {
                "-".to_string()
            } else {
                truncate_left(&entry.project, 34)
            };
            let idle = format!("{} g", entry.idle_days);
            println!(
                " {:<15}  {:>8}  {:<22}  {:<34}  {}",
                entry.cli.label(),
                idle,
                session_detail_label(entry),
                project,
                entry.short_id()
            );
        }
        if file_entries.len() > MAX_ROWS {
            println!(
                "   ... e altre {} sessioni su file (elenco completo con --sessions)",
                file_entries.len() - MAX_ROWS
            );
        }
    }
    if !db_entries.is_empty() {
        println!(
            "\n {}",
            c(
                "1;33",
                "Sessioni nei database interni (eliminazione definitiva tramite API/app):"
            )
        );
        for cli in [CliKind::OpenCode, CliKind::Lumen] {
            let items: Vec<&SessionEntry> = db_entries
                .iter()
                .filter(|entry| entry.cli == cli)
                .copied()
                .collect();
            if items.is_empty() {
                continue;
            }
            println!("  {}: {} sessioni concluse", cli.label(), items.len());
            let mut groups: Vec<(String, usize)> = Vec::new();
            for entry in &items {
                let project = if entry.project.is_empty() {
                    "(nessuno)".to_string()
                } else {
                    entry.project.clone()
                };
                if let Some(group) = groups.iter_mut().find(|(p, _)| *p == project) {
                    group.1 += 1;
                } else {
                    groups.push((project, 1));
                }
            }
            groups.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            for (project, count) in groups.iter().take(6) {
                println!("    {:>4}  {}", count, truncate_left(project, 78));
            }
            if groups.len() > 6 {
                println!("    ... e altri {} progetti", groups.len() - 6);
            }
        }
    }

    // Sessioni protette/saltate, raggruppate per motivo.
    let mut grouped: Vec<(CliKind, String, Vec<&SessionEntry>)> = Vec::new();
    for entry in scan.skipped() {
        let reason = if entry.skip_reason.is_empty() {
            "protetta".to_string()
        } else {
            entry.skip_reason.clone()
        };
        if let Some(group) = grouped
            .iter_mut()
            .find(|(cli, r, _)| *cli == entry.cli && *r == reason)
        {
            group.2.push(entry);
        } else {
            grouped.push((entry.cli, reason, vec![entry]));
        }
    }
    if !grouped.is_empty() {
        println!("\n {}", c("1", "Protette o non verificabili (non toccate):"));
        for (cli, reason, items) in &grouped {
            println!("  {:<15} {:>4}  {}", cli.label(), items.len(), reason);
            if reason == "attiva in questo momento" {
                for entry in items.iter().take(6) {
                    println!("      - {}", entry.short_id());
                }
                if items.len() > 6 {
                    println!("      ... e altre {}", items.len() - 6);
                }
            }
        }
    }
    for note in &scan.notes {
        println!(" {}", c("2", &format!("- {note}")));
    }
}

fn print_session_clean_result(result: &SessionCleanResult) {
    println!("\n {}", c("1;32", "Pulizia sessioni AI terminata"));
    if let Some(q) = &result.quarantine {
        println!(
            "  Quarantena (reversibile con K): {} elementi, {} file, {}",
            fmt_int(q.moved.len() as u64),
            fmt_int(q.moved_files),
            human(q.moved_bytes)
        );
        if !q.batch_dir.as_os_str().is_empty() {
            println!("  Lotto quarantena              : {}", q.batch_dir.display());
        }
        for (label, reason) in q.failed.iter().take(10) {
            println!("   - non spostata {}: {}", label, reason);
        }
        if q.failed.len() > 10 {
            println!("   ... e altre {} non spostate", q.failed.len() - 10);
        }
    }
    if result.opencode_deleted > 0 || result.opencode_failed > 0 {
        println!(
            "  OpenCode (API ufficiale)     : {} eliminate, {} non riuscite",
            fmt_int(result.opencode_deleted as u64),
            fmt_int(result.opencode_failed as u64)
        );
        println!(
            "  {}",
            c(
                "2",
                "  OpenCode: eliminazione definitiva dal suo database (lo spazio viene riutilizzato da SQLite)."
            )
        );
    }
    if result.lumen_deleted > 0 || result.lumen_failed > 0 {
        println!(
            "  Lumen (database, app chiusa): {} eliminate, {} non riuscite",
            fmt_int(result.lumen_deleted as u64),
            fmt_int(result.lumen_failed as u64)
        );
        println!(
            "  {}",
            c(
                "2",
                "  Lumen: eliminazione definitiva dal suo database, come il comando dell'app."
            )
        );
    }
    if result.skipped > 0 {
        println!(
            "  {}",
            c(
                "33",
                &format!(
                    "  {} sessioni diventate non idonee al ricontrollo: saltate.",
                    result.skipped
                )
            )
        );
    }
    for note in &result.notes {
        println!("  {}", c("2", &format!("- {note}")));
    }
}

fn session_selected_keys(scan: &SessionScan) -> Vec<(CliKind, String)> {
    scan.eligible().map(|entry| entry.key()).collect()
}

/// Anteprima o esecuzione (`--yes`) della pulizia delle sessioni AI concluse.
pub fn run_cli_sessions(profile: &Profile, confirmed: bool) -> i32 {
    COLORS.store(win::enable_virtual_terminal(), Ordering::Relaxed);
    let started = std::time::Instant::now();
    let scan = sessions::scan_sessions();
    let elapsed = started.elapsed().as_millis();

    println!(
        "\n {}",
        c("1;36", "SlimClean — Sessioni AI concluse (sola lettura fino a conferma)")
    );
    println!(
        " {}",
        c(
            "2",
            &format!(
                "Profilo: {} · analisi completata in {} s",
                if profile.admin { "amministratore" } else { "utente standard" },
                fmt_seconds(elapsed)
            )
        )
    );
    println!();
    print_session_scan(&scan);

    if scan.eligible_count() == 0 {
        return 0;
    }
    if !confirmed {
        println!(
            "\n {}",
            c(
                "1;33",
                "Anteprima: nessuna sessione e' stata modificata. Aggiungi --yes per eseguire la pulizia delle sessioni idonee."
            )
        );
        return 2;
    }

    println!(
        "\n Pulizia di {} sessioni AI concluse...",
        scan.eligible_count()
    );
    io::stdout().flush().ok();
    let selected = session_selected_keys(&scan);
    let fresh = sessions::scan_sessions();
    let result = sessions::clean_selected(&fresh, &selected);
    print_session_clean_result(&result);
    if result.has_failures() {
        1
    } else {
        0
    }
}

/// Dialogo interattivo del menu (tasto A): anteprima, conferma `SI`, esecuzione.
fn session_cleanup_dialog() -> Option<String> {
    if color_enabled() {
        print!("\x1b[2J\x1b[H");
    }
    let started = std::time::Instant::now();
    let scan = sessions::scan_sessions();
    println!(
        "\n {}",
        c("1;36", "Sessioni AI concluse — analisi in sola lettura")
    );
    println!(
        " {}",
        c(
            "2",
            &format!("Analisi completata in {} s.", fmt_seconds(started.elapsed().as_millis()))
        )
    );
    println!();
    print_session_scan(&scan);

    if scan.eligible_count() == 0 {
        let _ = read_line("\n Premi Invio per tornare al menu...");
        return Some("Nessuna sessione AI conclusa da pulire.".to_string());
    }
    let answer = read_line(
        "\n Scrivi SI per pulire le sessioni indicate (file in quarantena, OpenCode/Lumen dal database), altro per annullare: ",
    )?;
    if answer.trim() != "SI" {
        return Some("Pulizia sessioni AI annullata: nessuna modifica.".to_string());
    }
    let selected = session_selected_keys(&scan);
    let fresh = sessions::scan_sessions();
    let result = sessions::clean_selected(&fresh, &selected);
    print_session_clean_result(&result);
    let _ = read_line("\n Premi Invio per tornare al menu...");
    Some(format!(
        "Sessioni AI: {} elementi in quarantena, {} OpenCode e {} Lumen eliminate, {} saltate.",
        result
            .quarantine
            .as_ref()
            .map(|q| q.moved.len())
            .unwrap_or(0),
        result.opencode_deleted,
        result.lumen_deleted,
        result.skipped
    ))
}

fn print_clean_plan(selected: &[bool; 6], report: &ScanReport, admin: bool) {
    println!("\n {}", c("1;33", "Pulizia selezionata (definitiva, non passa dal Cestino):"));
    let mut any = false;
    for cat in CATS {
        let i = cat.idx();
        if !selected[i] {
            continue;
        }
        let sc = &report.cats[i];
        if sc.eligible_files == 0 {
            continue;
        }
        any = true;
        println!(
            "  - {:<36} {:>11}  ({} file)",
            cat.title(),
            human(sc.eligible_bytes),
            fmt_int(sc.eligible_files)
        );
    }
    if !any {
        println!("  (nessun file idoneo)");
    }
    if selected[Cat::Prefetch.idx()] && !admin {
        println!(
            "  {}",
            c(
                "33",
                "  Prefetch/temp sistema richiedono amministratore: verranno saltati (usa --elevate o E)."
            )
        );
    }
}

fn print_clean_results(totals: &CleanTotals, elapsed_ms: u128) {
    println!("\n {}", c("1;32", "Pulizia completata"));
    println!(
        "  File eliminati          : {}  ({})",
        fmt_int(totals.deleted_files),
        human(totals.deleted_bytes)
    );
    println!("  Cartelle vuote rimosse  : {}", fmt_int(totals.deleted_dirs));
    if totals.protected_files > 0 {
        println!(
            "  File recenti protetti   : {}",
            fmt_int(totals.protected_files)
        );
    }
    if totals.skipped_locked > 0 {
        println!(
            "  File in uso/non access. : {}  (saltati, restano dove sono)",
            fmt_int(totals.skipped_locked)
        );
    }
    if totals.skipped_readonly > 0 {
        println!(
            "  File sola lettura       : {}  (saltati)",
            fmt_int(totals.skipped_readonly)
        );
    }
    if totals.errors > 0 {
        println!("  Errori                  : {}", fmt_int(totals.errors));
    }
    println!("  Tempo impiegato         : {} s", fmt_seconds(elapsed_ms));
}

pub fn run_cli_clean(
    profile: &Profile,
    selected: &[bool; 6],
    age_hours: u64,
    confirmed: bool,
) -> i32 {
    COLORS.store(win::enable_virtual_terminal(), Ordering::Relaxed);
    if selected.iter().all(|on| !on) {
        eprintln!("Errore: nessuna categoria selezionata.");
        return 2;
    }

    if !confirmed {
        let started = std::time::Instant::now();
        let report = cleaner::scan_all(profile.admin, age_hours, profile.workers);
        let elapsed = started.elapsed().as_millis();
        print_header(profile, age_hours);
        print_table(&report, selected, profile.admin, true);
        print_selection_summary(&report, selected);
        print_diagnostics(&report, selected, Some(elapsed), true);
        print_clean_plan(selected, &report, profile.admin);
        println!(
            "\n {}",
            c(
                "1;33",
                "Anteprima: nessun file e' stato modificato. Aggiungi --yes per eseguire."
            )
        );
        return 2;
    }

    println!(
        "{}",
        c("1;36", " SlimClean 1.3  -  pulizia definitiva (non passa dal Cestino)")
    );
    let names: Vec<&str> = CATS
        .iter()
        .filter(|cat| selected[cat.idx()])
        .map(|cat| cat.title())
        .collect();
    println!(" Categorie: {}", names.join(" · "));
    println!(
        " Soglia   : {} ({} ore) · {} worker I/O",
        age_label(age_hours),
        age_hours,
        profile.workers
    );
    if selected[Cat::Prefetch.idx()] && !profile.admin {
        println!(
            " {}",
            c(
                "33",
                " Prefetch/temp sistema saltati: servono privilegi di amministratore (--elevate)."
            )
        );
    }
    println!("\n Pulizia in corso...");
    io::stdout().flush().ok();

    let report = cleaner::clean_cats(selected, profile.admin, age_hours, profile.workers);
    let totals = cleaner::clean_totals(&report.cats, selected);
    print_clean_results(&totals, report.elapsed_ms);
    0
}

fn print_restore_result(result: &orphans::QuarantineActionResult) {
    let (style, title) = if result.done.is_empty() {
        ("1;33", "Ripristino: nessun elemento ripristinato")
    } else {
        ("1;32", "Ripristino completato")
    };
    println!("\n {}", c(style, title));
    if !result.done.is_empty() {
        println!(
            "  Elementi ripristinati : {}  ({} file, {})",
            fmt_int(result.done.len() as u64),
            fmt_int(result.files),
            human(result.bytes)
        );
    }
    if !result.failed.is_empty() {
        println!(
            "  Non ripristinati      : {}",
            fmt_int(result.failed.len() as u64)
        );
        for (label, reason) in result.failed.iter().take(10) {
            println!("   - {}: {}", label, reason);
        }
        if result.failed.len() > 10 {
            println!("   ... e altri {} non ripristinati", result.failed.len() - 10);
        }
    }
}

fn print_purge_result(result: &orphans::QuarantineActionResult) {
    let (style, title) = if result.done.is_empty() {
        ("1;33", "Eliminazione definitiva: nessun elemento eliminato")
    } else {
        ("1;32", "Eliminazione definitiva completata")
    };
    println!("\n {}", c(style, title));
    if !result.done.is_empty() {
        println!(
            "  Elementi eliminati : {}  ({} file, {})",
            fmt_int(result.done.len() as u64),
            fmt_int(result.files),
            human(result.bytes)
        );
    }
    if !result.failed.is_empty() {
        println!(
            "  Non eliminati      : {}",
            fmt_int(result.failed.len() as u64)
        );
        for (label, reason) in result.failed.iter().take(10) {
            println!("   - {}: {}", label, reason);
        }
        if result.failed.len() > 10 {
            println!("   ... e altri {} non eliminati", result.failed.len() - 10);
        }
    }
}

fn review_orphans(
    report: &OrphanReport,
    age_hours: u64,
) -> (Option<String>, bool) {
    let candidates = &report.candidates;
    let idle_days = orphans::orphan_min_idle_days(age_hours);
    let mut selected = vec![true; candidates.len()];
    let mut message =
        "Tutti i candidati sono preselezionati: puoi deselezionarli con i numeri.".to_string();

    loop {
        if color_enabled() {
            print!("\x1b[2J\x1b[H");
        }
        let line = "=".repeat(86);
        println!("{}", c("1;36", &line));
        println!(
            "{}",
            c("1;36", " SlimClean - Residui app in AppData: revisione")
        );
        println!("{}", c("1;36", &line));
        let (total_bytes, total_files) = report.totals();
        println!(
            " Candidati: {} cartelle · {} · {} file — inattive da almeno {} giorni",
            fmt_int(candidates.len() as u64),
            human(total_bytes),
            fmt_int(total_files),
            idle_days
        );
        println!(
            " {}",
            c(
                "2",
                " Criterio: nessuna app installata, PATH, processo, Start Menu o progetto corrispondente;"
            )
        );
        println!(
            " {}",
            c(
                "2",
                "           esclusi sistema, produttori noti, tool di sviluppo e cartelle *-updater."
            )
        );
        println!(
            " {}",
            c(
                "2",
                "           Le note (es. salvataggi/profilo) segnalano possibili dati utente: restano in quarantena."
            )
        );
        println!();
        print_orphan_rows(candidates, Some(&selected));
        println!(" {}", c("2", &"-".repeat(84)));
        let sel_count = selected.iter().filter(|&&on| on).count();
        let sel_bytes: u64 = candidates
            .iter()
            .enumerate()
            .filter(|(i, _)| selected[*i])
            .map(|(_, c)| c.bytes)
            .sum();
        let sel_files: u64 = candidates
            .iter()
            .enumerate()
            .filter(|(i, _)| selected[*i])
            .map(|(_, c)| c.files)
            .sum();
        println!(
            " Selezionate: {} di {} · {} · {} file",
            sel_count,
            candidates.len(),
            human(sel_bytes),
            fmt_int(sel_files)
        );
        println!(
            " {}",
            c(
                "2",
                " La quarantena SPOSTA le cartelle in %LOCALAPPDATA%\\SlimClean\\Quarantena: potrai ripristinarle con K."
            )
        );
        for note in &report.notes {
            println!("  - {}", c("2", note));
        }
        if !message.is_empty() {
            println!("\n {}", c("1;36", &message));
        }
        println!();
        println!(
            " {}",
            c(
                "1",
                " Comandi: numeri = attiva/disattiva · T tutte · N nessuna · V sposta selezionate in quarantena"
            )
        );
        println!(" {}", c("1", "          B torna al menu senza modifiche"));

        let Some(input) = read_line("\n > ") else {
            return (None, false);
        };
        let command = input.trim().to_lowercase();
        message.clear();

        match command.as_str() {
            "" => {}
            "b" => return (None, false),
            "t" => {
                selected.fill(true);
                message = "Tutte le cartelle selezionate.".to_string();
            }
            "n" => {
                selected.fill(false);
                message = "Nessuna cartella selezionata.".to_string();
            }
            "v" => {
                let chosen: Vec<OrphanCandidate> = candidates
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| selected[*i])
                    .map(|(_, candidate)| candidate.clone())
                    .collect();
                if chosen.is_empty() {
                    message =
                        "Nessuna cartella selezionata: seleziona almeno un numero o premi T."
                            .to_string();
                    continue;
                }
                let chosen_bytes: u64 = chosen.iter().map(|c| c.bytes).sum();
                let chosen_files: u64 = chosen.iter().map(|c| c.files).sum();
                println!(
                    "\n {}",
                    c("1;33", "Conferma spostamento in quarantena (recuperabile)")
                );
                for candidate in &chosen {
                    println!(
                        "  - {:<38} {:>11}  {:>5} g  {}",
                        truncate_chars(&candidate.display_path(), 38),
                        human(candidate.bytes),
                        candidate.idle_days,
                        candidate.hint_label()
                    );
                }
                println!(
                    "  Totale: {} cartelle · {} · {} file",
                    chosen.len(),
                    human(chosen_bytes),
                    fmt_int(chosen_files)
                );
                let Some(answer) = read_line(
                    "\n Scrivi SI per spostare in quarantena, qualsiasi altra cosa annulla: ",
                ) else {
                    return (None, false);
                };
                if !answer.trim().eq_ignore_ascii_case("si") {
                    message = "Quarantena annullata: nessuna cartella spostata.".to_string();
                    continue;
                }
                println!("\n Spostamento in quarantena in corso...");
                io::stdout().flush().ok();
                let result = orphans::quarantine_items(&chosen);
                print_quarantine_move_result(&result);
                let moved_count = result.moved.len();
                let moved_bytes = result.moved_bytes;
                let changed = moved_count > 0;
                let _ = read_line("\n Premi Invio per tornare al menu...");
                let summary = if changed {
                    Some(format!(
                        "Quarantena: {} cartelle spostate ({}). Ripristinabili con K.",
                        moved_count,
                        human(moved_bytes)
                    ))
                } else {
                    Some("Nessuna cartella spostata: controlla i motivi sopra.".to_string())
                };
                return (summary, changed);
            }
            other => match other.parse::<usize>() {
                Ok(num) if (1..=candidates.len()).contains(&num) => {
                    let idx = num - 1;
                    selected[idx] = !selected[idx];
                    let candidate = &candidates[idx];
                    message = if selected[idx] {
                        format!(
                            "Attivata: {} ({} · {} g · note: {})",
                            candidate.display_path(),
                            human(candidate.bytes),
                            candidate.idle_days,
                            candidate.hint_label()
                        )
                    } else {
                        format!("Disattivata: {}", candidate.display_path())
                    };
                }
                _ => {
                    message = "Comando non riconosciuto. Usa un numero, T, N, V o B.".to_string();
                }
            },
        }
    }
}

fn manage_quarantine() -> (Option<String>, bool) {
    let mut items: Vec<QuarantineItem> = orphans::list_quarantine();
    let mut selected = vec![false; items.len()];
    let mut changed = false;
    let mut message =
        "Seleziona gli elementi con i numeri, poi R per ripristinarli o E per eliminarli.".to_string();

    loop {
        if items.is_empty() {
            return (
                Some("Quarantena vuota: tutti gli elementi sono stati gestiti.".to_string()),
                changed,
            );
        }
        if selected.len() != items.len() {
            selected = vec![false; items.len()];
        }
        if color_enabled() {
            print!("\x1b[2J\x1b[H");
        }
        let line = "=".repeat(86);
        println!("{}", c("1;36", &line));
        println!(
            "{}",
            c("1;36", " SlimClean - Quarantena: ripristina o elimina")
        );
        println!("{}", c("1;36", &line));
        if let Some(root) = orphans::quarantine_root() {
            println!(" Cartella: {}", c("2", &root.display().to_string()));
        }
        println!(
            " {}",
            c(
                "2",
                " Il ripristino rimette ogni cartella nella posizione originale; l'eliminazione e' definitiva."
            )
        );
        println!();
        println!(
            " {}",
            c(
                "1",
                &format!(
                    " {:>2}  {:<3}  {:<36}  {:>11}  {:>8}  {:<15}",
                    "#", "Sel", "Origine", "Dimensione", "File", "Lotto"
                )
            )
        );
        for (i, item) in items.iter().enumerate() {
            let row = format!(
                " {:>2}  {:<3}  {:<36}  {:>11}  {:>8}  {:<15}",
                i + 1,
                if selected[i] { "[x]" } else { "[ ]" },
                truncate_chars(&item.original_label(), 36),
                human(item.bytes),
                fmt_int(item.files),
                truncate_chars(&item.batch_label(), 15)
            );
            if selected[i] {
                println!("{}", c("33", &row));
            } else {
                println!("{}", c("2", &row));
            }
        }
        println!(" {}", c("2", &"-".repeat(84)));
        let sel_count = selected.iter().filter(|&&on| on).count();
        let sel_bytes: u64 = items
            .iter()
            .enumerate()
            .filter(|(i, _)| selected[*i])
            .map(|(_, item)| item.bytes)
            .sum();
        let sel_files: u64 = items
            .iter()
            .enumerate()
            .filter(|(i, _)| selected[*i])
            .map(|(_, item)| item.files)
            .sum();
        println!(
            " Selezionati: {} di {} · {} · {} file",
            sel_count,
            items.len(),
            human(sel_bytes),
            fmt_int(sel_files)
        );
        if !message.is_empty() {
            println!("\n {}", c("1;36", &message));
        }
        println!();
        println!(
            " {}",
            c(
                "1",
                " Comandi: numeri = seleziona · T tutte · N nessuna · R ripristina selezionati"
            )
        );
        println!(
            " {}",
            c(
                "1",
                "          E elimina definitivamente selezionati · B torna al menu"
            )
        );

        let Some(input) = read_line("\n > ") else {
            return (None, changed);
        };
        let command = input.trim().to_lowercase();
        message.clear();

        match command.as_str() {
            "" => {}
            "b" => return (None, changed),
            "t" => {
                selected.fill(true);
                message = "Tutti gli elementi selezionati.".to_string();
            }
            "n" => {
                selected.fill(false);
                message = "Nessun elemento selezionato.".to_string();
            }
            "r" => {
                let chosen: Vec<QuarantineItem> = items
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| selected[*i])
                    .map(|(_, item)| item.clone())
                    .collect();
                if chosen.is_empty() {
                    message = "Nessun elemento selezionato.".to_string();
                    continue;
                }
                let chosen_bytes: u64 = chosen.iter().map(|item| item.bytes).sum();
                println!("\n {}", c("1;33", "Conferma ripristino"));
                for item in &chosen {
                    println!("  - {}", item.original_label());
                }
                println!(
                    "  Totale: {} elementi · {}",
                    chosen.len(),
                    human(chosen_bytes)
                );
                let Some(answer) =
                    read_line("\n Scrivi SI per ripristinare, qualsiasi altra cosa annulla: ")
                else {
                    return (None, changed);
                };
                if !answer.trim().eq_ignore_ascii_case("si") {
                    message = "Ripristino annullato.".to_string();
                    continue;
                }
                println!("\n Ripristino in corso...");
                io::stdout().flush().ok();
                let result = orphans::restore_items(&chosen);
                print_restore_result(&result);
                let _ = read_line("\n Premi Invio per continuare...");
                let done = result.done.len();
                let bytes = result.bytes;
                if done > 0 {
                    changed = true;
                }
                items = orphans::list_quarantine();
                selected = vec![false; items.len()];
                message = if done > 0 {
                    format!("Ripristinati {} elementi ({}).", done, human(bytes))
                } else {
                    "Nessun elemento ripristinato: controlla i motivi sopra.".to_string()
                };
            }
            "e" => {
                let chosen: Vec<QuarantineItem> = items
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| selected[*i])
                    .map(|(_, item)| item.clone())
                    .collect();
                if chosen.is_empty() {
                    message = "Nessun elemento selezionato.".to_string();
                    continue;
                }
                let chosen_bytes: u64 = chosen.iter().map(|item| item.bytes).sum();
                let chosen_files: u64 = chosen.iter().map(|item| item.files).sum();
                println!(
                    "\n {}",
                    c("1;31", "ELIMINAZIONE DEFINITIVA — non sara' possibile ripristinare")
                );
                for item in &chosen {
                    println!("  - {}", item.original_label());
                }
                println!(
                    "  Totale: {} elementi · {} · {} file",
                    chosen.len(),
                    human(chosen_bytes),
                    fmt_int(chosen_files)
                );
                let Some(answer) = read_line(
                    "\n Scrivi ELIMINA per confermare, qualsiasi altra cosa annulla: ",
                ) else {
                    return (None, changed);
                };
                if !answer.trim().eq_ignore_ascii_case("elimina") {
                    message = "Eliminazione annullata.".to_string();
                    continue;
                }
                println!("\n Eliminazione definitiva in corso...");
                io::stdout().flush().ok();
                let result = orphans::purge_items(&chosen);
                print_purge_result(&result);
                let _ = read_line("\n Premi Invio per continuare...");
                let done = result.done.len();
                let bytes = result.bytes;
                if done > 0 || result.bytes > 0 {
                    changed = true;
                }
                items = orphans::list_quarantine();
                selected = vec![false; items.len()];
                message = if done > 0 {
                    format!("Eliminati definitivamente {} elementi ({} liberati).", done, human(bytes))
                } else {
                    "Nessun elemento eliminato: controlla i motivi sopra.".to_string()
                };
            }
            other => match other.parse::<usize>() {
                Ok(num) if (1..=items.len()).contains(&num) => {
                    let idx = num - 1;
                    selected[idx] = !selected[idx];
                    let item = &items[idx];
                    message = format!(
                        "{} {}",
                        if selected[idx] {
                            "Selezionato:"
                        } else {
                            "Deselezionato:"
                        },
                        item.original_label()
                    );
                }
                _ => {
                    message = "Comando non riconosciuto. Usa un numero, T, N, R, E o B.".to_string();
                }
            },
        }
    }
}

fn print_cleanup_clean_result(label: &str, clean: &diskcleanup::CleanupClean) {
    println!("\n {}", c("1;32", &format!("{label}: pulizia completata")));
    println!(
        "  File eliminati          : {}  ({})",
        fmt_int(clean.files),
        human(clean.bytes)
    );
    if clean.dirs > 0 {
        println!("  Cartelle vuote rimosse  : {}", fmt_int(clean.dirs));
    }
    if clean.protected_files > 0 {
        println!(
            "  File recenti protetti   : {}",
            fmt_int(clean.protected_files)
        );
    }
    if clean.locked > 0 {
        println!(
            "  File in uso/non access. : {}",
            fmt_int(clean.locked)
        );
    }
    if clean.readonly > 0 {
        println!("  File sola lettura       : {}", fmt_int(clean.readonly));
    }
    if clean.errors > 0 {
        println!("  Errori                  : {}", fmt_int(clean.errors));
    }
}

fn windows_disk_cleanup_submenu(profile: &Profile, age_hours: u64) -> (Option<String>, bool) {
    let mut changed = false;
    let mut message = String::new();
    let mut last_summary: Option<String> = None;

    loop {
        let shader = diskcleanup::shader_scan(age_hours, profile.workers);
        let system = if profile.admin {
            diskcleanup::system_scan(age_hours, profile.workers)
        } else {
            diskcleanup::CleanupScan::default()
        };
        let recycle = win::recycle_bin_info();

        if color_enabled() {
            print!("\x1b[2J\x1b[H");
        }
        let line = "=".repeat(86);
        println!("{}", c("1;36", &line));
        println!(
            "{}",
            c("1;36", " SlimClean - Pulizia disco di Windows (strumenti ufficiali)")
        );
        println!("{}", c("1;36", &line));
        println!(
            " Profilo: {} · soglia {} ({} ore)",
            if profile.admin {
                "amministratore"
            } else {
                "utente standard"
            },
            age_label(age_hours),
            age_hours
        );
        if !profile.admin {
            println!(
                " {}",
                c(
                    "33",
                    " Per Update Cleanup, Windows.old, driver e dump di sistema: esci, premi E (UAC) e rientra."
                )
            );
        }
        println!();
        println!(
            " {}  {:<40} interfaccia Microsoft con tutti i gestori",
            c("1", "1"),
            c("1", "Pulizia disco di Windows (cleanmgr)")
        );
        println!(
            "    {}",
            c(
                "2",
                "Update Cleanup, Windows.old, driver package, anteprime, Cestino, WER, ... (ufficiale)"
            )
        );
        println!(
            " {}  {:<40} {} · {} elementi",
            c("1", "2"),
            c("1", "Cestino"),
            human(recycle.bytes),
            fmt_int(recycle.items)
        );
        println!(
            " {}  {:<40} {} · {} file",
            c("1", "3"),
            c("1", "Cache shader GPU"),
            human(shader.bytes),
            fmt_int(shader.files)
        );
        if profile.admin {
            println!(
                " {}  {:<40} {} · {} file",
                c("1", "4"),
                c("1", "Dump sistema + WER macchina"),
                human(system.bytes),
                fmt_int(system.files)
            );
            println!(
                " {}  {:<40} DISM Analyze + StartComponentCleanup",
                c("1", "5"),
                c("1", "Component store / Windows Update")
            );
        } else {
            println!(
                " {}  {:<40} richiede amministratore",
                c("2", "4"),
                c("2", "Dump sistema + WER macchina")
            );
            println!(
                " {}  {:<40} richiede amministratore",
                c("2", "5"),
                c("2", "Component store / Windows Update")
            );
        }
        if profile.admin {
            println!(
                " {}  {:<40} Delete-DeliveryOptimizationCache",
                c("1", "6"),
                c("1", "Delivery Optimization")
            );
        } else {
            println!(
                " {}  {:<40} richiede amministratore",
                c("2", "6"),
                c("2", "Delivery Optimization")
            );
        }
        println!(
            " {}  {:<40} docker system prune --force (se Docker attivo)",
            c("1", "7"),
            c("1", "Docker prune")
        );
        println!(
            " {}  {:<40}",
            c("1", "B"),
            c("1", "Torna al menu")
        );
        println!();
        println!(
            " {}",
            c(
                "2",
                " Le voci 3-4 usano lo stesso motore sicuro (età, file in uso saltati)."
            )
        );
        println!(
            " {}",
            c(
                "2",
                " cleanmgr e DISM sono eseguiti dai binari Microsoft ufficiali; nessuna cancellazione raw di sistema."
            )
        );
        let storage_state = match diskcleanup::storage_sense_enabled() {
            Some(true) => "attivo",
            Some(false) => "spento (consigliato attivarlo da Impostazioni > Sistema > Archiviazione)",
            None => "stato non disponibile",
        };
        println!(" Storage Sense: {storage_state}.");
        if !message.is_empty() {
            println!("\n {}", c("1;33", &message));
        }

        let Some(input) = read_line("\n > ") else {
            return (last_summary, changed);
        };
        let command = input.trim().to_lowercase();
        message.clear();

        match command.as_str() {
            "" => {}
            "b" => return (last_summary, changed),
            "1" => {
                println!(
                    "\n {}",
                    c("1;33", "Pulizia disco di Windows (cleanmgr) — interfaccia ufficiale Microsoft")
                );
                if !profile.admin {
                    println!(
                        " {}",
                        c(
                            "33",
                            "  SlimClean non e' elevato: potrai usare solo le voci utente. Per tutto, premi E dal menu."
                        )
                    );
                }
                let Some(answer) = read_line(
                    "\n Avviare Pulizia disco di Windows? Scrivi SI per avviare, altro annulla: ",
                ) else {
                    return (last_summary, changed);
                };
                if !answer.trim().eq_ignore_ascii_case("si") {
                    last_summary = Some("Pulizia disco di Windows: annullata.".to_string());
                    continue;
                }
                println!("\n Avvio Pulizia disco di Windows...");
                io::stdout().flush().ok();
                match diskcleanup::launch_cleanmgr() {
                    Ok(code) => {
                        changed = true;
                        let summary = format!("Pulizia disco di Windows terminata (codice {code}).");
                        println!("\n {}", c("1;32", &summary));
                        last_summary = Some(summary);
                    }
                    Err(err) => {
                        message = err;
                        continue;
                    }
                }
                let _ = read_line("\n Premi Invio per tornare a SlimClean...");
            }
            "2" => {
                if recycle.items == 0 {
                    message = "Cestino gia' vuoto.".to_string();
                    continue;
                }
                let summary = format!(
                    "Cestino: {} in {} elementi su tutte le unita' fisse.",
                    human(recycle.bytes),
                    fmt_int(recycle.items)
                );
                println!("\n {}", c("1;33", &summary));
                let Some(answer) = read_line(
                    "\n Svuotare DEFINITIVAMENTE il Cestino? Scrivi SVUOTA per confermare, altro annulla: ",
                ) else {
                    return (last_summary, changed);
                };
                if !answer.trim().eq_ignore_ascii_case("svuota") {
                    last_summary = Some("Cestino: svuotamento annullato.".to_string());
                    continue;
                }
                match win::empty_recycle_bin() {
                    Ok(()) => {
                        changed = true;
                        let done = format!(
                            "Cestino svuotato: {} liberati ({} elementi).",
                            human(recycle.bytes),
                            fmt_int(recycle.items)
                        );
                        println!("\n {}", c("1;32", &done));
                        last_summary = Some(done);
                        let _ = read_line("\n Premi Invio per continuare...");
                    }
                    Err(hr) => {
                        message = format!("Svuotamento Cestino non riuscito (HRESULT 0x{hr:08X}).");
                    }
                }
            }
            "3" => {
                if shader.bytes == 0 && shader.files == 0 {
                    message = "Nessuna cache shader GPU oltre la soglia.".to_string();
                    continue;
                }
                println!(
                    "\n Cache shader GPU: {} in {} file piu' vecchi della soglia ({}).",
                    human(shader.bytes),
                    fmt_int(shader.files),
                    age_label(age_hours)
                );
                let Some(answer) =
                    read_line("\n Pulire le cache shader GPU? Scrivi SI per confermare: ")
                else {
                    return (last_summary, changed);
                };
                if !answer.trim().eq_ignore_ascii_case("si") {
                    last_summary = Some("Cache shader GPU: pulizia annullata.".to_string());
                    continue;
                }
                println!("\n Pulizia cache shader GPU in corso...");
                io::stdout().flush().ok();
                let result = diskcleanup::clean_shaders(age_hours, profile.workers);
                print_cleanup_clean_result("Cache shader GPU", &result);
                if result.files > 0 || result.bytes > 0 {
                    changed = true;
                }
                last_summary = Some(format!(
                    "Cache shader GPU: {} liberati ({} file).",
                    human(result.bytes),
                    fmt_int(result.files)
                ));
                let _ = read_line("\n Premi Invio per continuare...");
            }
            "4" => {
                if !profile.admin {
                    message =
                        "Dump di sistema e WER macchina richiedono amministratore: esci, premi E e rientra."
                            .to_string();
                    continue;
                }
                if system.bytes == 0 && system.files == 0 {
                    message = "Nessun dump di sistema o report WER macchina oltre la soglia."
                        .to_string();
                    continue;
                }
                println!(
                    "\n Dump sistema + WER macchina: {} in {} file (Minidump, LiveKernelReports, MEMORY.DMP, ProgramData\\...\\WER).",
                    human(system.bytes),
                    fmt_int(system.files)
                );
                let Some(answer) =
                    read_line("\n Pulire questi dump di sistema? Scrivi SI per confermare: ")
                else {
                    return (last_summary, changed);
                };
                if !answer.trim().eq_ignore_ascii_case("si") {
                    last_summary = Some("Dump sistema + WER: pulizia annullata.".to_string());
                    continue;
                }
                println!("\n Pulizia dump di sistema in corso...");
                io::stdout().flush().ok();
                let result = diskcleanup::clean_system(age_hours, profile.workers);
                print_cleanup_clean_result("Dump sistema + WER", &result);
                if result.files > 0 || result.bytes > 0 {
                    changed = true;
                }
                last_summary = Some(format!(
                    "Dump sistema + WER: {} liberati ({} file).",
                    human(result.bytes),
                    fmt_int(result.files)
                ));
                let _ = read_line("\n Premi Invio per continuare...");
            }
            "5" => {
                if !profile.admin {
                    message =
                        "Component store / Windows Update (DISM) richiede amministratore: esci, premi E e rientra."
                            .to_string();
                    continue;
                }
                println!(
                    "\n {}",
                    c("1;33", "DISM — component store / Windows Update")
                );
                println!(
                    " {}",
                    c(
                        "2",
                        "  Prima AnalyzeComponentStore (sola analisi), poi StartComponentCleanup (senza ResetBase)."
                    )
                );
                let Some(answer) =
                    read_line("\n Eseguire DISM /AnalyzeComponentStore? Scrivi SI per avviare: ")
                else {
                    return (last_summary, changed);
                };
                if !answer.trim().eq_ignore_ascii_case("si") {
                    last_summary = Some("DISM: operazione annullata.".to_string());
                    continue;
                }
                println!("\n Avvio DISM /Online /Cleanup-Image /AnalyzeComponentStore...");
                io::stdout().flush().ok();
                match diskcleanup::dism_analyze() {
                    Ok(code) => {
                        println!("\n Analisi DISM terminata (codice {code}).");
                        let Some(answer2) = read_line(
                            "\n Eseguire ora StartComponentCleanup (puo' richiedere diversi minuti)? Scrivi SI: ",
                        ) else {
                            return (last_summary, changed);
                        };
                        if answer2.trim().eq_ignore_ascii_case("si") {
                            println!("\n Avvio DISM /Online /Cleanup-Image /StartComponentCleanup...");
                            io::stdout().flush().ok();
                            match diskcleanup::dism_start_cleanup() {
                                Ok(code2) => {
                                    changed = true;
                                    let summary = format!(
                                        "DISM StartComponentCleanup terminato (codice {code2})."
                                    );
                                    println!("\n {}", c("1;32", &summary));
                                    last_summary = Some(summary);
                                }
                                Err(err) => {
                                    message = err;
                                    continue;
                                }
                            }
                        } else {
                            last_summary = Some(
                                "DISM: analisi eseguita, StartComponentCleanup non avviato."
                                    .to_string(),
                            );
                        }
                    }
                    Err(err) => {
                        message = err;
                        continue;
                    }
                }
                let _ = read_line("\n Premi Invio per tornare a SlimClean...");
            }
            "6" => {
                if !profile.admin {
                    message = "Delivery Optimization richiede amministratore: esci, premi E e rientra."
                        .to_string();
                    continue;
                }
                println!(
                    "\n {}",
                    c("1;33", "Delivery Optimization — Delete-DeliveryOptimizationCache -Force")
                );
                println!(
                    " {}",
                    c(
                        "2",
                        "  Cmdlet Microsoft: elimina i file non pinned; i file pinned restano. Operazione non annullabile."
                    )
                );
                let Some(answer) =
                    read_line("\n Svuotare la cache Delivery Optimization? Scrivi SI per confermare: ")
                else {
                    return (last_summary, changed);
                };
                if !answer.trim().eq_ignore_ascii_case("si") {
                    last_summary = Some("Delivery Optimization: annullato.".to_string());
                    continue;
                }
                println!("\n Avvio Delete-DeliveryOptimizationCache...");
                io::stdout().flush().ok();
                match diskcleanup::clean_delivery_optimization() {
                    Ok(0) => {
                        changed = true;
                        let summary = "Delivery Optimization: cache pulita.".to_string();
                        println!("\n {}", c("1;32", &summary));
                        last_summary = Some(summary);
                    }
                    Ok(code) => {
                        message = format!("Delete-DeliveryOptimizationCache terminato con codice {code}.");
                        continue;
                    }
                    Err(err) => {
                        message = err;
                        continue;
                    }
                }
                let _ = read_line("\n Premi Invio per continuare...");
            }
            "7" => {
                if !diskcleanup::docker_available() {
                    message =
                        "Docker non attivo o non installato: nessun dato Docker toccato.".to_string();
                    continue;
                }
                println!("\n {}", c("1;33", "Docker — docker system prune --force"));
                println!(
                    " {}",
                    c(
                        "2",
                        "  Rimuove container fermati, reti non usate, immagini dangling e build cache. NON usa -a e NON usa --volumes."
                    )
                );
                let Some(answer) = read_line(
                    "\n Eseguire 'docker system prune --force'? Rischio: i container fermati andranno persi. Scrivi SI: ",
                ) else {
                    return (last_summary, changed);
                };
                if !answer.trim().eq_ignore_ascii_case("si") {
                    last_summary = Some("Docker: annullato.".to_string());
                    continue;
                }
                println!("\n Avvio docker system prune...");
                io::stdout().flush().ok();
                match diskcleanup::docker_system_prune() {
                    Ok(code) => {
                        changed = true;
                        let summary = format!("Docker system prune terminato (codice {code}).");
                        println!("\n {}", c("1;32", &summary));
                        last_summary = Some(summary);
                    }
                    Err(err) => {
                        message = err;
                        continue;
                    }
                }
                let _ = read_line("\n Premi Invio per continuare...");
            }
            _ => {
                message = "Scelta non valida: usa 1-7 oppure B.".to_string();
            }
        }
    }
}

fn ask_confirmation(prompt: &str) -> Option<bool> {
    let answer = read_line(prompt)?;
    let normalized = answer.trim().to_lowercase();
    Some(normalized == "si" || normalized == "sì")
}

/// Pulizia completa guidata: usata dal menu (tasto F) e da `--full`.
/// Per ogni voce rischiosa o in forse chiede conferma esplicita.
fn full_cleanup_wizard(profile: &Profile, age_hours: u64, interactive: bool) -> Option<String> {
    if interactive && color_enabled() {
        print!("\x1b[2J\x1b[H");
    }
    let line = "=".repeat(86);
    println!("{}", c("1;36", &line));
    println!("{}", c("1;36", " SlimClean 1.4 - Pulizia completa guidata"));
    println!("{}", c("1;36", &line));
    println!(
        " Profilo: {} · soglia {} ({} ore) · {} worker I/O",
        if profile.admin {
            "amministratore"
        } else {
            "utente standard"
        },
        age_label(age_hours),
        age_hours,
        profile.workers
    );
    if !profile.admin {
        println!(
            " {}",
            c(
                "33",
                " Senza admin: cleanmgr, DISM, Delivery Optimization, dump sistema e Prefetch saranno saltati."
            )
        );
        println!(
            " {}",
            c(
                "2",
                " Per includerli: esci, avvia slimclean.exe come amministratore (o --elevate) e premi F."
            )
        );
    }
    println!();
    println!(
        " {}",
        c(
            "1",
            " Fasi: 1 pulizia automatica + quarantena · 2 cache sviluppatore · 3 strumenti Microsoft ufficiali"
        )
    );
    println!(
        " {}",
        c(
            "1",
            "       4 Docker · 5 sessioni AI concluse (opzionale) · 6 elementi in forse (SI o no per ognuno)"
        )
    );
    println!();

    let started = std::time::Instant::now();
    let report = cleaner::scan_all(profile.admin, age_hours, profile.workers);
    let orphan_report = orphans::scan_orphans(age_hours, profile.workers);
    let quarantined_before = orphans::list_quarantine();
    let q_before_bytes: u64 = quarantined_before.iter().map(|item| item.bytes).sum();
    let shader = diskcleanup::shader_scan(age_hours, profile.workers);
    let system = if profile.admin {
        diskcleanup::system_scan(age_hours, profile.workers)
    } else {
        diskcleanup::CleanupScan::default()
    };
    let recycle = win::recycle_bin_info();
    let session_scan = sessions::scan_sessions();
    let session_eligible = session_scan.eligible_count();
    let session_bytes = session_scan.eligible_file_bytes();

    let mut safe_sel = [false; 6];
    safe_sel[..4].fill(true);
    let (safe_bytes, safe_files) = cleaner::selected_totals(&report.cats, &safe_sel);
    let mut dev_sel = [false; 6];
    dev_sel[Cat::DevCache.idx()] = true;
    let (dev_bytes, dev_files) = cleaner::selected_totals(&report.cats, &dev_sel);
    let mut pref_sel = [false; 6];
    pref_sel[Cat::Prefetch.idx()] = true;
    let (pref_bytes, pref_files) = cleaner::selected_totals(&report.cats, &pref_sel);
    let (orph_bytes, orph_files) = orphan_report.totals();

    println!(
        " Piano rilevato in {} s:",
        fmt_seconds(started.elapsed().as_millis())
    );
    println!(
        "  - Categorie sicure (temp/updater/dump/browser): {} in {} file",
        human(safe_bytes),
        fmt_int(safe_files)
    );
    println!(
        "  - Cache shader GPU: {} in {} file",
        human(shader.bytes),
        fmt_int(shader.files)
    );
    if profile.admin {
        println!(
            "  - Dump sistema + WER macchina: {} in {} file",
            human(system.bytes),
            fmt_int(system.files)
        );
    }
    println!(
        "  - Residui AppData (quarantena): {} cartelle, {} in {} file",
        orphan_report.candidates.len(),
        human(orph_bytes),
        fmt_int(orph_files)
    );
    println!(
        "  - Cache sviluppatore (rigenerabili): {} in {} file",
        human(dev_bytes),
        fmt_int(dev_files)
    );
    if profile.admin {
        println!(
            "  - Temp sistema + Prefetch: {} in {} file",
            human(pref_bytes),
            fmt_int(pref_files)
        );
    }
    println!(
        "  - Sessioni AI concluse (opzionale): {} idonee{}",
        session_eligible,
        if session_bytes > 0 {
            format!(" ({} in file)", human(session_bytes))
        } else {
            String::new()
        }
    );
    println!(
        "  - Cestino: {} in {} elementi",
        human(recycle.bytes),
        fmt_int(recycle.items)
    );
    println!(
        "  - Elementi in forse da decidere: {}",
        orphan_report.questionable.len()
    );
    println!(
        "  - Quarantena esistente: {} elementi · {}",
        fmt_int(quarantined_before.len() as u64),
        human(q_before_bytes)
    );
    for note in &orphan_report.notes {
        println!("    {}", c("2", &format!("- {note}")));
    }
    for note in &session_scan.notes {
        println!("    {}", c("2", &format!("- {note}")));
    }

    let mut executed: u32 = 0;
    let mut skipped: u32 = 0;
    let mut eof = false;
    let mut ask = |prompt: &str| -> Option<bool> {
        if eof {
            return None;
        }
        match ask_confirmation(prompt) {
            None => {
                eof = true;
                None
            }
            Some(value) => Some(value),
        }
    };

    // ------------------------------------------------------------------
    // Fase 1: pulizia automatica sicura + quarantena ad alta confidenza
    // ------------------------------------------------------------------
    let phase1_needed = safe_bytes > 0
        || shader.bytes > 0
        || system.bytes > 0
        || !orphan_report.candidates.is_empty();
    if phase1_needed {
        let mut parts: Vec<String> = Vec::new();
        if safe_bytes > 0 {
            parts.push(format!("{} in {} file dalle categorie sicure", human(safe_bytes), fmt_int(safe_files)));
        }
        if shader.bytes > 0 {
            parts.push(format!("{} di shader cache GPU", human(shader.bytes)));
        }
        if system.bytes > 0 {
            parts.push(format!("{} di dump sistema/WER", human(system.bytes)));
        }
        if !orphan_report.candidates.is_empty() {
            parts.push(format!(
                "{} residui AppData in {} file (spostati in quarantena)",
                human(orph_bytes),
                fmt_int(orph_files)
            ));
        }
        println!("\n {}", c("1;33", "Fase 1 - Pulizia automatica sicura"));
        println!("  {}", parts.join(" · "));
        if ask("\n Eseguo la Fase 1? Scrivi SI per procedere, altro per saltarla: ") == Some(true) {
            if safe_bytes > 0 || safe_files > 0 {
                let r = cleaner::clean_cats(&safe_sel, profile.admin, age_hours, profile.workers);
                let t = cleaner::clean_totals(&r.cats, &safe_sel);
                print_clean_results(&t, r.elapsed_ms);
            }
            if shader.bytes > 0 {
                let r = diskcleanup::clean_shaders(age_hours, profile.workers);
                print_cleanup_clean_result("Cache shader GPU", &r);
            }
            if system.bytes > 0 {
                let r = diskcleanup::clean_system(age_hours, profile.workers);
                print_cleanup_clean_result("Dump sistema + WER", &r);
            }
            if !orphan_report.candidates.is_empty() {
                let r = orphans::quarantine_items(&orphan_report.candidates);
                print_quarantine_move_result(&r);
            }
            executed += 1;
        } else {
            skipped += 1;
            println!(" Fase 1 saltata.");
        }
    }

    // ------------------------------------------------------------------
    // Fase 2: cache sviluppatore (opzionale, rigenerabile)
    // ------------------------------------------------------------------
    if dev_bytes > 0 || dev_files > 0 {
        println!("\n {}", c("1;33", "Fase 2 - Cache sviluppatore rigenerabili"));
        println!(
            "  {} in {} file (uv, npm, pip, NuGet v3, electron, electron-builder).",
            human(dev_bytes),
            fmt_int(dev_files)
        );
        println!(
            " {}",
            c(
                "2",
                "  Verranno riscaricate al prossimo uso; file in uso o in sola lettura saranno saltati."
            )
        );
        if ask(" Pulisco le cache sviluppatore? Scrivi SI per confermare: ") == Some(true) {
            let r = cleaner::clean_cats(&dev_sel, profile.admin, age_hours, profile.workers);
            let t = cleaner::clean_totals(&r.cats, &dev_sel);
            print_clean_results(&t, r.elapsed_ms);
            executed += 1;
        } else {
            skipped += 1;
            println!(" Fase 2 saltata.");
        }
    }

    // ------------------------------------------------------------------
    // Fase 3: strumenti Microsoft ufficiali
    // ------------------------------------------------------------------
    println!("\n {}", c("1;33", "Fase 3 - Strumenti Microsoft ufficiali (ogni voce chiede conferma)"));

    if pref_bytes > 0 && profile.admin {
        println!(
            "\n Temp di sistema e Prefetch: {} in {} file. Windows li ricrea; il primo avvio delle app può essere un po' più lento.",
            human(pref_bytes),
            fmt_int(pref_files)
        );
        if ask(" Pulisco Temp sistema e Prefetch? Scrivi SI per confermare: ") == Some(true) {
            let r = cleaner::clean_cats(&pref_sel, profile.admin, age_hours, profile.workers);
            let t = cleaner::clean_totals(&r.cats, &pref_sel);
            print_clean_results(&t, r.elapsed_ms);
            executed += 1;
        } else {
            skipped += 1;
            println!(" Temp sistema/Prefetch saltati.");
        }
    } else if pref_bytes == 0 {
        println!("\n Temp sistema/Prefetch: nessun file oltre la soglia (o richiede admin).");
    }

    if recycle.items > 0 {
        println!(
            "\n Cestino: {} in {} elementi su tutte le unità fisse. Lo svuotamento è DEFINITIVO.",
            human(recycle.bytes),
            fmt_int(recycle.items)
        );
        if ask(" Vuoi svuotare il Cestino? Scrivi SI per confermare: ") == Some(true) {
            match win::empty_recycle_bin() {
                Ok(()) => {
                    println!(
                        " {}",
                        c(
                            "1;32",
                            &format!(
                                " Cestino svuotato: {} liberati ({} elementi).",
                                human(recycle.bytes),
                                fmt_int(recycle.items)
                            )
                        )
                    );
                    executed += 1;
                }
                Err(hr) => println!(
                    " {}",
                    c("31", &format!(" Svuotamento Cestino non riuscito (HRESULT 0x{hr:08X})."))
                ),
            }
        } else {
            skipped += 1;
            println!(" Cestino lasciato intatto.");
        }
    } else {
        println!("\n Cestino: già vuoto.");
    }

    if profile.admin {
        println!(
            "\n Pulizia disco di Windows (cleanmgr): interfaccia Microsoft per Update Cleanup, Windows.old, driver package, anteprime, WER, Delivery Optimization, ..."
        );
        if ask(" Avviare Pulizia disco di Windows? (chiudi la finestra Microsoft per continuare) SI/no: ")
            == Some(true)
        {
            println!("\n Avvio Pulizia disco di Windows...");
            io::stdout().flush().ok();
            match diskcleanup::launch_cleanmgr() {
                Ok(code) => {
                    println!(" Pulizia disco di Windows terminata (codice {code}).");
                    executed += 1;
                }
                Err(err) => println!(" {}", c("31", &format!(" {err}"))),
            }
        } else {
            skipped += 1;
            println!(" Pulizia disco di Windows saltata.");
        }

        println!(
            "\n Component store / Windows Update: DISM AnalyzeComponentStore e poi StartComponentCleanup (senza /ResetBase; può richiedere minuti)."
        );
        if ask(" Eseguire DISM Analyze + StartComponentCleanup? Scrivi SI per confermare: ")
            == Some(true)
        {
            println!("\n Avvio DISM /AnalyzeComponentStore...");
            io::stdout().flush().ok();
            match diskcleanup::dism_analyze() {
                Ok(code1) => {
                    println!(" DISM analisi terminata (codice {code1}).");
                    println!(" Avvio DISM /StartComponentCleanup...");
                    io::stdout().flush().ok();
                    match diskcleanup::dism_start_cleanup() {
                        Ok(code2) => {
                            println!(" DISM StartComponentCleanup terminato (codice {code2}).");
                            executed += 1;
                        }
                        Err(err) => println!(" {}", c("31", &format!(" {err}"))),
                    }
                }
                Err(err) => println!(" {}", c("31", &format!(" {err}"))),
            }
        } else {
            skipped += 1;
            println!(" DISM saltato.");
        }

        println!(
            "\n Delivery Optimization: Delete-DeliveryOptimizationCache -Force (cmdlet Microsoft; i file pinned restano)."
        );
        if ask(" Svuotare la cache Delivery Optimization? Scrivi SI per confermare: ") == Some(true) {
            println!("\n Avvio Delete-DeliveryOptimizationCache...");
            io::stdout().flush().ok();
            match diskcleanup::clean_delivery_optimization() {
                Ok(0) => {
                    println!(" Cache Delivery Optimization pulita.");
                    executed += 1;
                }
                Ok(code) => println!(" Delete-DeliveryOptimizationCache terminato con codice {code}."),
                Err(err) => println!(" {}", c("31", &format!(" {err}"))),
            }
        } else {
            skipped += 1;
            println!(" Delivery Optimization saltato.");
        }
    } else {
        println!(
            " {}",
            c(
                "2",
                " Pulizia disco Windows, DISM e Delivery Optimization saltati: richiedono amministratore."
            )
        );
    }

    // ------------------------------------------------------------------
    // Fase 4: Docker (strumento ufficiale, solo se il daemon risponde)
    // ------------------------------------------------------------------
    println!("\n {}", c("1;33", "Fase 4 - Docker"));
    if diskcleanup::docker_available() {
        println!(
            " Docker è attivo. 'docker system prune --force' rimuove container fermati, reti non usate, immagini dangling e build cache."
        );
        println!(" {} NON usa -a e NON usa --volumes: immagini con tag e volumi restano.", c("2", "Nota:"));
        if ask(" Eseguire 'docker system prune --force'? Rischio: i container fermati andranno persi. Scrivi SI per confermare: ")
            == Some(true)
        {
            println!("\n Avvio docker system prune...");
            io::stdout().flush().ok();
            match diskcleanup::docker_system_prune() {
                Ok(code) => {
                    println!(" docker system prune terminato (codice {code}).");
                    executed += 1;
                }
                Err(err) => println!(" {}", c("31", &format!(" {err}"))),
            }
        } else {
            skipped += 1;
            println!(" Docker saltato.");
        }
    } else {
        println!(
            " {}",
            c("2", " Docker non attivo o non installato: nessun dato Docker toccato.")
        );
    }
    println!(
        " {}",
        c(
            "2",
            " WSL: Local\\wsl non viene mai toccato; per compattare i VHD usa wsl --shutdown e gli strumenti WSL/Diskpart (vedi README)."
        )
    );
    let storage_state = match diskcleanup::storage_sense_enabled() {
        Some(true) => "attivo",
        Some(false) => "spento (consigliato attivarlo da Impostazioni > Sistema > Archiviazione)",
        None => "stato non disponibile",
    };
    println!(" Storage Sense: {storage_state}.");

    // ------------------------------------------------------------------
    // Fase 5: sessioni AI concluse (opzionale)
    // ------------------------------------------------------------------
    println!("\n {}", c("1;33", "Fase 5 - Sessioni AI concluse (opzionale)"));
    if session_eligible > 0 {
        println!(
            "  {} sessioni idonee ({} in file{}).",
            session_eligible,
            human(session_bytes),
            if session_scan.eligible_db_count() > 0 {
                format!(", {} in database", session_scan.eligible_db_count())
            } else {
                String::new()
            }
        );
        for cli in CliKind::all() {
            let n = session_scan
                .eligible()
                .filter(|entry| entry.cli == cli)
                .count();
            if n > 0 {
                println!("   - {}: {}", cli.label(), n);
            }
        }
        println!(
            " {}",
            c(
                "2",
                "  Solo sessioni concluse: non attive, ferme da oltre 24 ore, progetto senza modifiche git in sospeso."
            )
        );
        println!(
            " {}",
            c(
                "2",
                "  Claude Code/Codex: file spostati in quarantena (reversibile con K). OpenCode/Lumen: rimossi dal database."
            )
        );
        println!(
            " {}",
            c(
                "2",
                "  Elenco dettagliato e protezioni: menu con A oppure slimclean --sessions."
            )
        );
        if ask(" Pulisco le sessioni AI concluse? Scrivi SI per confermare: ") == Some(true) {
            println!("\n Pulizia sessioni AI concluse...");
            io::stdout().flush().ok();
            let selected = session_selected_keys(&session_scan);
            let fresh = sessions::scan_sessions();
            let r = sessions::clean_selected(&fresh, &selected);
            print_session_clean_result(&r);
            executed += 1;
        } else {
            skipped += 1;
            println!(" Sessioni AI lasciate intatte.");
        }
    } else {
        println!(
            " {}",
            c("2", "  Nessuna sessione AI conclusa da pulire con i criteri attuali.")
        );
    }

    // ------------------------------------------------------------------
    // Fase 6: elementi in forse, uno per uno
    // ------------------------------------------------------------------
    let mut chosen_questionable: Vec<orphans::OrphanCandidate> = Vec::new();
    if !orphan_report.questionable.is_empty() {
        println!(
            "\n {} ({} elementi)",
            c("1;33", "Fase 6 - Elementi in forse: decidi tu"),
            orphan_report.questionable.len()
        );
        println!(
            " {}",
            c(
                "2",
                " Per ognuno: dimensione, motivo del rischio; se rispondi SI viene spostato in QUARANTENA (reversibile con K)."
            )
        );
        for (idx, item) in orphan_report.questionable.iter().enumerate() {
            let candidate = &item.candidate;
            println!(
                "\n [{}/{}] {}",
                idx + 1,
                orphan_report.questionable.len(),
                c("1", &candidate.display_path())
            );
            println!(
                "   Dimensione: {} · {} file · inattivo da {} giorni",
                human(candidate.bytes),
                fmt_int(candidate.files),
                candidate.idle_days
            );
            println!("   {}", c("33", &format!("RISCHIO: {}", item.reason)));
            let prompt = format!(
                "   Spostare '{}' in quarantena? Scrivi SI per spostarlo, altro per lasciarlo: ",
                candidate.display_path()
            );
            match ask(&prompt) {
                Some(true) => chosen_questionable.push(candidate.clone()),
                Some(false) => skipped += 1,
                None => {}
            }
        }
        if !chosen_questionable.is_empty() {
            println!(
                "\n Spostamento in quarantena di {} elementi scelti...",
                chosen_questionable.len()
            );
            io::stdout().flush().ok();
            let r = orphans::quarantine_items(&chosen_questionable);
            print_quarantine_move_result(&r);
            executed += 1;
        }
    } else {
        println!("\n Fase 6 - Elementi in forse: nessuno.");
    }

    // ------------------------------------------------------------------
    // Riepilogo
    // ------------------------------------------------------------------
    let final_q = orphans::list_quarantine();
    let final_q_bytes: u64 = final_q.iter().map(|item| item.bytes).sum();
    println!("\n {}", c("1;36", "Riepilogo pulizia completa"));
    println!(
        "  Azioni eseguite: {} · voci saltate/annullate: {}",
        executed, skipped
    );
    println!(
        "  Quarantena attuale: {} elementi · {} — K per ripristinare o eliminare.",
        fmt_int(final_q.len() as u64),
        human(final_q_bytes)
    );
    if interactive {
        let _ = read_line("\n Premi Invio per tornare al menu...");
    }
    Some(format!(
        "Pulizia completa terminata: {} azioni eseguite, {} saltate. Quarantena: {} elementi ({}).",
        executed,
        skipped,
        fmt_int(final_q.len() as u64),
        human(final_q_bytes)
    ))
}

fn read_line(prompt: &str) -> Option<String> {
    print!("{prompt}");
    io::stdout().flush().ok();
    let mut line = String::new();
    match io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line),
    }
}

fn default_selection() -> [bool; 6] {
    let mut selected = [false; 6];
    for cat in CATS {
        selected[cat.idx()] = cat.default_selected();
    }
    selected
}

pub fn run_interactive(profile: &Profile) -> i32 {
    COLORS.store(win::enable_virtual_terminal(), Ordering::Relaxed);
    let mut selected = default_selection();
    let thresholds: [u64; 5] = [168, 72, 24, 336, 720];
    let mut threshold_idx = 0usize;
    let mut age_hours = thresholds[threshold_idx];
    let mut message =
        "Categorie sicure gia' selezionate; le opzionali vanno attivate a mano.".to_string();
    let mut report: Option<ScanReport> = None;
    let mut app_residues: Option<orphans::OrphanReport> = None;
    let mut scan_ms: u128 = 0;
    let mut first_render = true;

    loop {
        // L'analisi viene rifatta solo quando serve (avvio, R, G, dopo una pulizia
        // o una quarantena): attivare/disattivare categorie ridisegna la tabella
        // senza rileggere il disco.
        if report.is_none() || app_residues.is_none() {
            if !first_render {
                println!("\n Analisi in corso (sola lettura)...");
                io::stdout().flush().ok();
            }
            let started = std::time::Instant::now();
            let cleaner_report = cleaner::scan_all(profile.admin, age_hours, profile.workers);
            let residue_report = orphans::scan_orphans(age_hours, profile.workers);
            report = Some(cleaner_report);
            app_residues = Some(residue_report);
            scan_ms = started.elapsed().as_millis();
            first_render = false;
        }

        if color_enabled() {
            print!("\x1b[2J\x1b[H");
        }
        {
            let report_ref = report.as_ref().expect("report appena calcolato");
            let residues_ref = app_residues.as_ref().expect("residui appena calcolati");
            print_header(profile, age_hours);
            print_table(report_ref, &selected, profile.admin, true);
            print_selection_summary(report_ref, &selected);
            print_diagnostics(report_ref, &selected, Some(scan_ms), false);
            print_appdata_status(residues_ref, age_hours);
        }

        if !message.is_empty() {
            println!("\n {}", c("1;36", &message));
        }
        println!();
        println!(
            " {}",
            c(
                "1",
                " Comandi: 1-6 attiva/disattiva · S solo sicure · T tutte · N nessuna · I dettagli"
            )
        );
        println!(
            " {}",
            c(
                "1",
                "          G cambia soglia · R rianalizza · P pulisci selezionate · Q esci"
            )
        );
        println!(
            " {}",
            c(
                "1",
                "          F pulizia completa guidata · A sessioni AI concluse · L residui AppData · K quarantena"
            )
        );
        println!(
            " {}",
            c(
                "1",
                "          W Pulizia disco di Windows (cleanmgr, Cestino, DISM, Docker)"
            )
        );
        if !profile.admin {
            println!(
                " {}",
                c(
                    "1",
                    "          E riavvia come amministratore (UAC) per Temp di sistema e Prefetch"
                )
            );
        }

        let Some(input) = read_line("\n > ") else {
            break;
        };
        let command = input.trim().to_lowercase();
        message.clear();

        match command.as_str() {
            "" => {}
            "q" => break,
            "s" => {
                selected = default_selection();
                message = "Selezionate le sole categorie sicure.".to_string();
            }
            "t" => {
                selected = [true; 6];
                message = "Selezionate tutte le categorie, incluse le opzionali.".to_string();
            }
            "n" => {
                selected = [false; 6];
                message = "Nessuna categoria selezionata.".to_string();
            }
            "r" => {
                report = None;
                app_residues = None;
                message = "Analisi aggiornata.".to_string();
            }
            "g" => {
                threshold_idx = (threshold_idx + 1) % thresholds.len();
                age_hours = thresholds[threshold_idx];
                report = None;
                app_residues = None;
                message = format!(
                    "Soglia cambiata: {} ({} ore). I file piu' recenti restano protetti.",
                    age_label(age_hours),
                    age_hours
                );
            }
            "l" => {
                let residues = app_residues.as_ref().expect("residui appena calcolati");
                if residues.candidates.is_empty() {
                    message =
                        "Nessun residuo app affidabile con i criteri attuali (inattivi da almeno 30 giorni)."
                            .to_string();
                } else {
                    let (summary, changed) = review_orphans(residues, age_hours);
                    if changed {
                        report = None;
                        app_residues = None;
                    }
                    if let Some(text) = summary {
                        message = text;
                    }
                }
            }
            "a" => {
                if let Some(text) = session_cleanup_dialog() {
                    message = text;
                }
            }
            "f" => {
                if let Some(summary) = full_cleanup_wizard(profile, age_hours, true) {
                    message = summary;
                }
                report = None;
                app_residues = None;
            }
            "w" => {
                let (summary, changed) = windows_disk_cleanup_submenu(profile, age_hours);
                if changed {
                    report = None;
                    app_residues = None;
                }
                if let Some(text) = summary {
                    message = text;
                }
            }
            "k" => {
                if orphans::list_quarantine().is_empty() {
                    message =
                        "Quarantena vuota: nessun elemento da ripristinare o eliminare.".to_string();
                } else {
                    let (summary, changed) = manage_quarantine();
                    if changed {
                        report = None;
                        app_residues = None;
                    }
                    if let Some(text) = summary {
                        message = text;
                    }
                }
            }
            "i" => {
                if color_enabled() {
                    print!("\x1b[2J\x1b[H");
                }
                print_details(profile.admin);
                let _ = read_line("\n Premi Invio per tornare al menu...");
            }
            "e" => {
                if profile.admin {
                    message = "Sei gia' amministratore: Prefetch e Temp di sistema sono disponibili."
                        .to_string();
                } else {
                    print!("\n Richiesta privilegi di amministratore (conferma UAC)... ");
                    io::stdout().flush().ok();
                    match win::relaunch_elevated() {
                        Ok(()) => {
                            println!("avviato in una nuova finestra.");
                            return 0;
                        }
                        Err(code) => {
                            println!("non riuscito (codice {code}).");
                            message =
                                "Elevazione annullata o non riuscita: nessuna modifica fatta."
                                    .to_string();
                        }
                    }
                }
            }
            "p" => {
                let report_ref = report.as_ref().expect("report appena calcolato");
                let (bytes, files) = cleaner::selected_totals(&report_ref.cats, &selected);
                if bytes == 0 && files == 0 {
                    message = if selected[Cat::Prefetch.idx()] && !profile.admin {
                        "Niente da pulire. Prefetch e Temp di sistema richiedono amministratore: premi E per elevare (UAC).".to_string()
                    } else {
                        "Niente da pulire nelle categorie selezionate (tutto recente, in uso o gia' pulito).".to_string()
                    };
                    continue;
                }
                print_clean_plan(&selected, report_ref, profile.admin);
                let (bytes, files) = cleaner::selected_totals(&report_ref.cats, &selected);
                println!(
                    "  Totale stimato: {} in {} file · soglia {} ({} ore)",
                    human(bytes),
                    fmt_int(files),
                    age_label(age_hours),
                    age_hours
                );
                println!(
                    " {}",
                    c(
                        "2",
                        "  I file in uso, in sola lettura o recenti verranno saltati automaticamente."
                    )
                );
                let Some(answer) = read_line("\n Scrivi SI per confermare, qualsiasi altra cosa annulla: ")
                else {
                    break;
                };
                if !answer.trim().eq_ignore_ascii_case("si") {
                    message = "Pulizia annullata: nessun file modificato.".to_string();
                    continue;
                }
                println!("\n Pulizia in corso...");
                io::stdout().flush().ok();
                let clean_report =
                    cleaner::clean_cats(&selected, profile.admin, age_hours, profile.workers);
                let totals = cleaner::clean_totals(&clean_report.cats, &selected);
                print_clean_results(&totals, clean_report.elapsed_ms);
                let _ = read_line("\n Premi Invio per vedere la situazione aggiornata...");
                report = None;
                message = format!(
                    "Pulizia completata: {} liberati ({} file, {} cartelle vuote).",
                    human(totals.deleted_bytes),
                    fmt_int(totals.deleted_files),
                    fmt_int(totals.deleted_dirs)
                );
            }
            other => match other.parse::<usize>() {
                Ok(num) if (1..=6).contains(&num) => {
                    let cat = CATS[num - 1];
                    let idx = cat.idx();
                    selected[idx] = !selected[idx];
                    message = format!(
                        "{} {} — {}",
                        if selected[idx] {
                            "Attivata:"
                        } else {
                            "Disattivata:"
                        },
                        cat.title(),
                        cat.description()
                    );
                }
                _ => {
                    message = "Comando non riconosciuto. Usa i numeri 1-6 oppure S, T, N, I, G, R, P, F, L, K, W, Q.".to_string();
                }
            },
        }
    }
    0
}
