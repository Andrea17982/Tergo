//! UI nativa GPU di Tergo, costruita con rust-glass (stile Liquid Glass, wgpu).
//!
//! Binario opzionale, separato da `tergo.exe`:
//!   cargo build --profile gui --features gui --bin tergo-gui
//!
//! Principi:
//!  - analisi e pulizie girano su un thread dedicato, mai sul thread grafico;
//!    il thread sveglia la finestra solo quando ha qualcosa da mostrare, cosi'
//!    una finestra ferma non consuma CPU;
//!  - ogni scheda costruisce un elenco di passi (`Step`); il pulsante
//!    "Tutto in uno" unisce i passi selezionati in tutte le schede ed esegue
//!    tutto in un colpo solo, dopo una sola conferma esplicita;
//!  - tutte le operazioni usano le stesse funzioni di libreria di `tergo.exe`,
//!    con gli stessi controlli di sicurezza (soglia d'eta', file in uso,
//!    reparse point, quarantena reversibile, ricontrollo prima di agire).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;

use rust_glass::context::HostCommand;
use rust_glass::prelude::*;
use rust_glass::Waker;
use tergo::cleaner::{
    self, Cat, CleanOptions, ScanReport, CATS, DEFAULT_AGE_HOURS, DEV_TARGETS,
};
use tergo::diskcleanup::{self, CleanupScan};
use tergo::orphans::{self, OrphanReport, OrphanScanOptions, QuarantineItem};
use tergo::sessions::{self, CliKind, SessionAction, SessionScan};
use tergo::win::{self, Profile, RecycleBinInfo};

const VERSION: &str = env!("CARGO_PKG_VERSION");

// ---------------------------------------------------------------------------
// Pagine
// ---------------------------------------------------------------------------

const PAGE_ALL: usize = 0;
const PAGE_CLEAN: usize = 1;
const PAGE_WINDOWS: usize = 2;
const PAGE_SESSIONS: usize = 3;
const PAGE_APPDATA: usize = 4;
const PAGE_QUARANTINE: usize = 5;

const PAGES: [(Icon, &str); 6] = [
    (Icon::Flash, "Tutto in uno"),
    (Icon::Trash, "Pulizia sicura"),
    (Icon::Window, "Windows"),
    (Icon::Keyboard, "Sessioni AI"),
    (Icon::Folder, "Residui AppData"),
    (Icon::Layers, "Quarantena"),
];

const PAGE_KEYS: [&str; 6] = ["all", "clean", "windows", "sessions", "appdata", "quarantine"];

const AGES: [u64; 4] = [24, 72, DEFAULT_AGE_HOURS, 720];
const AGE_LABELS: [&str; 4] = ["24 ore", "3 giorni", "7 giorni", "30 giorni"];

// ---------------------------------------------------------------------------
// Formattazione
// ---------------------------------------------------------------------------

fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let text = if unit == 0 {
        format!("{bytes} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else if value >= 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.2} {}", UNITS[unit])
    };
    text.replace('.', ",")
}

fn fmt_int(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{} {many}", fmt_int(n as u64))
    }
}

fn clip(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

// ---------------------------------------------------------------------------
// Analisi (sola lettura)
// ---------------------------------------------------------------------------

struct WinInfo {
    shader: CleanupScan,
    system: CleanupScan,
    recycle: RecycleBinInfo,
    sageset_handlers: usize,
    storage_sense: Option<bool>,
    docker: bool,
}

struct Scans {
    report: ScanReport,
    win: WinInfo,
    sessions: SessionScan,
    appdata: OrphanReport,
    quarantine: Vec<QuarantineItem>,
}

#[derive(Clone)]
struct Params {
    admin: bool,
    age_hours: u64,
    workers: usize,
    clean_opts: CleanOptions,
    orphan_opts: OrphanScanOptions,
}

fn scan_everything(p: &Params) -> Scans {
    // Le cinque analisi sono indipendenti: in parallelo il tempo e' quello della piu' lenta.
    thread::scope(|scope| {
        let report = scope.spawn(|| {
            cleaner::scan_all_with_opts(p.admin, p.age_hours, p.workers, &p.clean_opts)
        });
        let win = scope.spawn(|| WinInfo {
            shader: diskcleanup::shader_scan(p.age_hours, p.workers),
            system: if p.admin {
                diskcleanup::system_scan(p.age_hours, p.workers)
            } else {
                CleanupScan::default()
            },
            recycle: win::recycle_bin_info(),
            sageset_handlers: diskcleanup::cleanmgr_profile_handler_count(1),
            storage_sense: diskcleanup::storage_sense_enabled(),
            docker: diskcleanup::docker_available(),
        });
        let sessions = scope.spawn(sessions::scan_sessions);
        let appdata =
            scope.spawn(|| orphans::scan_orphans_with_opts(p.age_hours, p.workers, &p.orphan_opts));
        let quarantine = orphans::list_quarantine();
        Scans {
            report: report.join().expect("analisi categorie"),
            win: win.join().expect("analisi Windows"),
            sessions: sessions.join().expect("analisi sessioni"),
            appdata: appdata.join().expect("analisi AppData"),
            quarantine,
        }
    })
}

fn clean_estimate(report: &ScanReport, cats: &[bool; 6], opts: &CleanOptions) -> (u64, u64) {
    let (mut bytes, mut files) = (0u64, 0u64);
    for cat in CATS {
        if !cats[cat.idx()] {
            continue;
        }
        if cat == Cat::DevCache {
            for target in DEV_TARGETS {
                if opts.dev_targets[target.idx()] {
                    let d = &report.dev_targets[target.idx()];
                    bytes += d.eligible_bytes;
                    files += d.eligible_files;
                    if opts.unlock_readonly_devcache {
                        bytes += d.readonly_bytes;
                        files += d.readonly_files;
                    }
                }
            }
        } else {
            let c = &report.cats[cat.idx()];
            bytes += c.eligible_bytes;
            files += c.eligible_files;
        }
    }
    (bytes, files)
}

// ---------------------------------------------------------------------------
// Selezione dell'utente
// ---------------------------------------------------------------------------

struct Sel {
    cats: [bool; 6],
    clean_opts: CleanOptions,
    shaders: bool,
    system_dumps: bool,
    sagerun: bool,
    autoclean: bool,
    delivery: bool,
    dism: bool,
    docker: bool,
    recycle: bool,
    sessions: bool,
    /// Residui sicuri deselezionati (di default sono tutti selezionati).
    appdata_off: HashSet<PathBuf>,
    /// Elementi "in forse" scelti (di default nessuno).
    questionable: HashSet<PathBuf>,
    shims: bool,
    /// Elementi in quarantena selezionati (chiave: lotto + cartella).
    quarantine: HashSet<(String, String)>,
    // Gruppi inclusi nel "Tutto in uno".
    inc_clean: bool,
    inc_windows: bool,
    inc_sessions: bool,
    inc_appdata: bool,
    inc_purge: bool,
}

impl Sel {
    fn new(admin: bool) -> Self {
        let mut cats = [false; 6];
        for cat in CATS {
            cats[cat.idx()] = cat.default_selected();
        }
        Sel {
            cats,
            clean_opts: CleanOptions::default(),
            shaders: true,
            system_dumps: admin,
            sagerun: false,
            autoclean: false,
            delivery: admin,
            dism: false,
            docker: false,
            recycle: false,
            sessions: false,
            appdata_off: HashSet::new(),
            questionable: HashSet::new(),
            shims: false,
            quarantine: HashSet::new(),
            inc_clean: true,
            inc_windows: true,
            inc_sessions: true,
            inc_appdata: true,
            inc_purge: false,
        }
    }

    /// Dopo ogni analisi tiene solo le scelte ancora valide.
    fn reconcile(&mut self, s: &Scans, admin: bool) {
        let cand: HashSet<&PathBuf> = s.appdata.candidates.iter().map(|c| &c.path).collect();
        self.appdata_off.retain(|p| cand.contains(p));
        let q: HashSet<&PathBuf> = s.appdata.questionable.iter().map(|q| &q.candidate.path).collect();
        self.questionable.retain(|p| q.contains(p));
        let k: HashSet<(String, String)> = s
            .quarantine
            .iter()
            .map(|i| (i.batch.clone(), i.rel_dir.clone()))
            .collect();
        self.quarantine.retain(|key| k.contains(key));
        if s.win.sageset_handlers == 0 {
            self.sagerun = false;
        }
        if !s.win.docker {
            self.docker = false;
        }
        if !admin {
            self.cats[Cat::Prefetch.idx()] = false;
            self.system_dumps = false;
            self.delivery = false;
            self.dism = false;
        }
    }
}

// ---------------------------------------------------------------------------
// Passi eseguibili
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum Step {
    Sessions(Vec<(CliKind, String)>),
    AppData(Vec<PathBuf>),
    Questionable(Vec<PathBuf>),
    Shims,
    Clean { cats: [bool; 6], opts: CleanOptions },
    Shaders,
    SystemDumps,
    SageRun,
    AutoClean,
    DeliveryOpt,
    Dism,
    Docker,
    Recycle,
    Purge(Vec<QuarantineItem>),
    Restore(Vec<QuarantineItem>),
    CleanmgrGui,
    SageSet,
}

impl Step {
    fn label(&self) -> &'static str {
        match self {
            Step::Sessions(_) => "Sessioni AI concluse",
            Step::AppData(_) => "Residui AppData in quarantena",
            Step::Questionable(_) => "Elementi 'in forse' in quarantena",
            Step::Shims => "Shim orfani in quarantena",
            Step::Clean { .. } => "Pulizia sicura dei file",
            Step::Shaders => "Cache shader GPU",
            Step::SystemDumps => "Dump di sistema e WER",
            Step::SageRun => "Pulizia disco (profilo salvato)",
            Step::AutoClean => "Residui degli aggiornamenti di Windows",
            Step::DeliveryOpt => "Cache Delivery Optimization",
            Step::Dism => "DISM: pulizia component store",
            Step::Docker => "Docker system prune",
            Step::Recycle => "Svuotamento Cestino",
            Step::Purge(_) => "Eliminazione definitiva dalla quarantena",
            Step::Restore(_) => "Ripristino dalla quarantena",
            Step::CleanmgrGui => "Pulizia disco di Windows",
            Step::SageSet => "Configurazione profilo Pulizia disco",
        }
    }

    /// Vero per le azioni non annullabili.
    fn definitive(&self) -> bool {
        !matches!(
            self,
            Step::AppData(_)
                | Step::Questionable(_)
                | Step::Shims
                | Step::Restore(_)
                | Step::SageSet
        )
    }
}

/// Passo con riga descrittiva e stime (byte liberati subito, byte spostati in quarantena).
struct Planned {
    step: Step,
    line: String,
    freed: u64,
    moved: u64,
}

fn plan_clean(s: &Scans, sel: &Sel) -> Vec<Planned> {
    let (bytes, files) = clean_estimate(&s.report, &sel.cats, &sel.clean_opts);
    if files == 0 {
        return Vec::new();
    }
    let n = sel.cats.iter().filter(|on| **on).count();
    vec![Planned {
        step: Step::Clean { cats: sel.cats, opts: sel.clean_opts.clone() },
        line: format!(
            "Pulizia sicura: {} in {} file ({})",
            human(bytes),
            fmt_int(files),
            plural(n, "categoria", "categorie")
        ),
        freed: bytes,
        moved: 0,
    }]
}

fn plan_windows(s: &Scans, sel: &Sel, admin: bool) -> Vec<Planned> {
    let w = &s.win;
    let mut out = Vec::new();
    let mut push = |step: Step, line: String, freed: u64| {
        out.push(Planned { step, line, freed, moved: 0 });
    };
    if sel.shaders && w.shader.files > 0 {
        push(Step::Shaders, format!("Cache shader GPU: {}", human(w.shader.bytes)), w.shader.bytes);
    }
    if sel.system_dumps && admin && w.system.files > 0 {
        push(
            Step::SystemDumps,
            format!("Dump di sistema e WER: {}", human(w.system.bytes)),
            w.system.bytes,
        );
    }
    if sel.sagerun && w.sageset_handlers > 0 {
        push(Step::SageRun, "Pulizia disco con il profilo salvato (sagerun:1)".into(), 0);
    }
    if sel.autoclean {
        push(Step::AutoClean, "Residui degli aggiornamenti di Windows (autoclean)".into(), 0);
    }
    if sel.delivery && admin {
        push(Step::DeliveryOpt, "Cache Delivery Optimization".into(), 0);
    }
    if sel.dism && admin {
        push(Step::Dism, "DISM StartComponentCleanup (senza /ResetBase)".into(), 0);
    }
    if sel.docker && w.docker {
        push(Step::Docker, "docker system prune --force (mai -a o --volumes)".into(), 0);
    }
    if sel.recycle && w.recycle.items > 0 {
        push(
            Step::Recycle,
            format!(
                "Svuota il Cestino: {} in {}",
                human(w.recycle.bytes),
                plural(w.recycle.items as usize, "elemento", "elementi")
            ),
            w.recycle.bytes,
        );
    }
    out
}

fn plan_sessions(s: &Scans, sel: &Sel) -> Vec<Planned> {
    if !sel.sessions {
        return Vec::new();
    }
    let keys: Vec<(CliKind, String)> = s.sessions.eligible().map(|e| e.key()).collect();
    if keys.is_empty() {
        return Vec::new();
    }
    let files = s
        .sessions
        .eligible()
        .filter(|e| e.action == SessionAction::Quarantine)
        .count();
    let bytes = s.sessions.eligible_file_bytes();
    let line = format!(
        "Sessioni AI concluse: {} ({} in quarantena, {} dai database)",
        fmt_int(keys.len() as u64),
        fmt_int(files as u64),
        fmt_int((keys.len() - files) as u64)
    );
    vec![Planned { step: Step::Sessions(keys), line, freed: 0, moved: bytes }]
}

fn plan_appdata(s: &Scans, sel: &Sel) -> Vec<Planned> {
    let mut out = Vec::new();
    let chosen: Vec<_> = s
        .appdata
        .candidates
        .iter()
        .filter(|c| !sel.appdata_off.contains(&c.path))
        .collect();
    if !chosen.is_empty() {
        let bytes: u64 = chosen.iter().map(|c| c.bytes).sum();
        out.push(Planned {
            step: Step::AppData(chosen.iter().map(|c| c.path.clone()).collect()),
            line: format!(
                "Residui AppData in quarantena: {} ({})",
                plural(chosen.len(), "cartella", "cartelle"),
                human(bytes)
            ),
            freed: 0,
            moved: bytes,
        });
    }
    let q: Vec<_> = s
        .appdata
        .questionable
        .iter()
        .filter(|q| sel.questionable.contains(&q.candidate.path))
        .collect();
    if !q.is_empty() {
        let bytes: u64 = q.iter().map(|q| q.candidate.bytes).sum();
        out.push(Planned {
            step: Step::Questionable(q.iter().map(|q| q.candidate.path.clone()).collect()),
            line: format!(
                "Elementi 'in forse' in quarantena: {} ({})",
                fmt_int(q.len() as u64),
                human(bytes)
            ),
            freed: 0,
            moved: bytes,
        });
    }
    if sel.shims && !s.appdata.orphan_shims.is_empty() {
        out.push(Planned {
            step: Step::Shims,
            line: format!(
                "Shim orfani in quarantena: {}",
                fmt_int(s.appdata.orphan_shims.len() as u64)
            ),
            freed: 0,
            moved: 0,
        });
    }
    out
}

fn chosen_quarantine(s: &Scans, sel: &Sel) -> Vec<QuarantineItem> {
    s.quarantine
        .iter()
        .filter(|i| sel.quarantine.contains(&(i.batch.clone(), i.rel_dir.clone())))
        .cloned()
        .collect()
}

fn plan_purge(s: &Scans, sel: &Sel) -> Vec<Planned> {
    let items = chosen_quarantine(s, sel);
    if items.is_empty() {
        return Vec::new();
    }
    let bytes: u64 = items.iter().map(|i| i.bytes).sum();
    vec![Planned {
        line: format!(
            "Elimina definitivamente dalla quarantena: {} ({})",
            fmt_int(items.len() as u64),
            human(bytes)
        ),
        step: Step::Purge(items),
        freed: bytes,
        moved: 0,
    }]
}

/// Tutto in uno: prima le quarantene (reversibili), poi le pulizie, il Cestino
/// e per ultima l'eventuale eliminazione definitiva dalla quarantena.
fn plan_all(s: &Scans, sel: &Sel, admin: bool) -> Vec<Planned> {
    let mut out = Vec::new();
    if sel.inc_sessions {
        out.extend(plan_sessions(s, sel));
    }
    if sel.inc_appdata {
        out.extend(plan_appdata(s, sel));
    }
    if sel.inc_clean {
        out.extend(plan_clean(s, sel));
    }
    if sel.inc_windows {
        out.extend(plan_windows(s, sel, admin));
    }
    if sel.inc_purge {
        out.extend(plan_purge(s, sel));
    }
    out
}

fn totals(plan: &[Planned]) -> (u64, u64) {
    plan.iter().fold((0, 0), |(f, m), p| (f + p.freed, m + p.moved))
}

// ---------------------------------------------------------------------------
// Esecuzione in background
// ---------------------------------------------------------------------------

enum Msg {
    Scanned(Box<Scans>),
    Progress { index: usize, total: usize, label: &'static str },
    Done(Box<Outcome>, Box<Scans>),
}

struct Outcome {
    log: Vec<String>,
    freed: u64,
    moved: u64,
    failures: usize,
}

/// Registro del lavoro: righe per il riepilogo e conteggio dei problemi.
struct Log {
    lines: Vec<String>,
    failures: usize,
}

impl Log {
    fn ok(&mut self, line: String) {
        self.lines.push(line);
    }
    fn fail(&mut self, label: &str, text: String) {
        self.failures += 1;
        self.lines.push(format!("{label}: {text}"));
    }
}

fn send(tx: &Sender<Msg>, waker: &Option<Waker>, msg: Msg) {
    let _ = tx.send(msg);
    if let Some(w) = waker {
        w.wake();
    }
}

fn run_steps(steps: Vec<Step>, p: Params, tx: Sender<Msg>, waker: Option<Waker>) {
    let total = steps.len();
    let mut log = Log { lines: Vec::new(), failures: 0 };
    let (mut freed, mut moved) = (0u64, 0u64);
    for (index, step) in steps.into_iter().enumerate() {
        let label = step.label();
        send(&tx, &waker, Msg::Progress { index, total, label });
        match step {
            Step::Sessions(keys) => {
                let fresh = sessions::scan_sessions();
                let r = sessions::clean_selected(&fresh, &keys);
                if let Some(q) = &r.quarantine {
                    moved += q.moved_bytes;
                    log.ok(format!(
                        "Sessioni in quarantena: {} ({})",
                        q.moved.len(),
                        human(q.moved_bytes)
                    ));
                    for (what, why) in q.failed.iter().take(3) {
                        log.fail(label, format!("{what} non spostata: {why}"));
                    }
                }
                if r.opencode_deleted + r.opencode_failed > 0 {
                    log.ok(format!(
                        "OpenCode: {} eliminate, {} non riuscite",
                        r.opencode_deleted, r.opencode_failed
                    ));
                    log.failures += r.opencode_failed;
                }
                if r.lumen_deleted + r.lumen_failed > 0 {
                    log.ok(format!(
                        "Lumen: {} eliminate, {} non riuscite",
                        r.lumen_deleted, r.lumen_failed
                    ));
                    log.failures += r.lumen_failed;
                }
                if r.skipped > 0 {
                    log.ok(format!("Sessioni non più idonee al ricontrollo: {}", r.skipped));
                }
                log.lines.extend(r.notes.iter().cloned());
            }
            Step::AppData(paths) => {
                // Ricontrollo: si spostano solo i candidati ancora idonei adesso.
                let fresh = orphans::scan_orphans_with_opts(p.age_hours, p.workers, &p.orphan_opts);
                let chosen: Vec<_> = fresh
                    .candidates
                    .into_iter()
                    .filter(|c| paths.contains(&c.path))
                    .collect();
                let r = orphans::quarantine_items(&chosen);
                moved += r.moved_bytes;
                log.ok(format!(
                    "Residui AppData in quarantena: {} di {} ({})",
                    r.moved.len(),
                    paths.len(),
                    human(r.moved_bytes)
                ));
                for (what, why) in r.failed.iter().take(3) {
                    log.fail(label, format!("{what}: {why}"));
                }
            }
            Step::Questionable(paths) => {
                let fresh = orphans::scan_orphans_with_opts(p.age_hours, p.workers, &p.orphan_opts);
                let chosen: Vec<_> = fresh
                    .questionable
                    .into_iter()
                    .map(|q| q.candidate)
                    .filter(|c| paths.contains(&c.path))
                    .collect();
                let r = orphans::quarantine_items(&chosen);
                moved += r.moved_bytes;
                log.ok(format!(
                    "'In forse' in quarantena: {} di {} ({})",
                    r.moved.len(),
                    paths.len(),
                    human(r.moved_bytes)
                ));
                for (what, why) in r.failed.iter().take(3) {
                    log.fail(label, format!("{what}: {why}"));
                }
            }
            Step::Shims => {
                let fresh = orphans::scan_orphans_with_opts(p.age_hours, p.workers, &p.orphan_opts);
                let r = orphans::quarantine_shims(&fresh.orphan_shims);
                log.ok(format!("Shim orfani in quarantena: {}", r.moved.len()));
                for (what, why) in r.failed.iter().take(3) {
                    log.fail(label, format!("{what}: {why}"));
                }
            }
            Step::Clean { cats, opts } => {
                let r = cleaner::clean_cats_with_opts(&cats, p.admin, p.age_hours, p.workers, &opts);
                let t = cleaner::clean_totals(&r.cats, &cats);
                freed += t.deleted_bytes;
                log.ok(format!(
                    "Pulizia sicura: {} eliminati in {} file; saltati {} in uso, {} in sola lettura",
                    human(t.deleted_bytes),
                    fmt_int(t.deleted_files),
                    fmt_int(t.skipped_locked),
                    fmt_int(t.skipped_readonly)
                ));
                if t.errors > 0 {
                    log.fail(label, format!("{} errori", fmt_int(t.errors)));
                }
            }
            Step::Shaders | Step::SystemDumps => {
                let shaders = matches!(step, Step::Shaders);
                let r = if shaders {
                    diskcleanup::clean_shaders(p.age_hours, p.workers)
                } else {
                    diskcleanup::clean_system(p.age_hours, p.workers)
                };
                freed += r.bytes;
                log.ok(format!(
                    "{label}: {} eliminati in {} file",
                    human(r.bytes),
                    fmt_int(r.files)
                ));
                if r.errors > 0 {
                    log.fail(label, format!("{} errori", fmt_int(r.errors)));
                }
            }
            Step::Recycle => {
                let before = win::recycle_bin_info();
                match win::empty_recycle_bin() {
                    Ok(()) => {
                        freed += before.bytes;
                        log.ok(format!("Cestino svuotato: {}", human(before.bytes)));
                    }
                    Err(hr) => log.fail(label, format!("non riuscito (HRESULT 0x{hr:08X})")),
                }
            }
            Step::SageRun
            | Step::AutoClean
            | Step::DeliveryOpt
            | Step::Docker
            | Step::CleanmgrGui
            | Step::SageSet => {
                let r = match step {
                    Step::SageRun => diskcleanup::launch_cleanmgr_sagerun(1),
                    Step::AutoClean => diskcleanup::launch_cleanmgr_autoclean(),
                    Step::DeliveryOpt => diskcleanup::clean_delivery_optimization(),
                    Step::Docker => diskcleanup::docker_system_prune(),
                    Step::CleanmgrGui => diskcleanup::launch_cleanmgr(),
                    _ => diskcleanup::launch_cleanmgr_sageset(1),
                };
                match r {
                    Ok(code) => log.ok(format!("{label}: terminato (codice {code})")),
                    Err(e) => log.fail(label, e),
                }
            }
            Step::Dism => match diskcleanup::dism_analyze().and_then(|a| {
                diskcleanup::dism_start_cleanup().map(|c| (a, c))
            }) {
                Ok((a, c)) => log.ok(format!("DISM: analisi codice {a}, pulizia codice {c}")),
                Err(e) => log.fail(label, e),
            },
            Step::Purge(items) => {
                let r = orphans::purge_items(&items);
                freed += r.bytes;
                log.ok(format!(
                    "Quarantena: {} eliminati definitivamente ({})",
                    r.done.len(),
                    human(r.bytes)
                ));
                for (what, why) in r.failed.iter().take(3) {
                    log.fail(label, format!("{what}: {why}"));
                }
            }
            Step::Restore(items) => {
                let r = orphans::restore_items(&items);
                log.ok(format!(
                    "Ripristinati: {} ({})",
                    r.done.len(),
                    human(r.bytes)
                ));
                for (what, why) in r.failed.iter().take(3) {
                    log.fail(label, format!("{what}: {why}"));
                }
            }
        }
    }
    send(&tx, &waker, Msg::Progress { index: total, total, label: "Analisi aggiornata" });
    let scans = scan_everything(&p);
    let outcome = Outcome { log: log.lines, freed, moved, failures: log.failures };
    send(&tx, &waker, Msg::Done(Box::new(outcome), Box::new(scans)));
}

// ---------------------------------------------------------------------------
// Stato dell'app
// ---------------------------------------------------------------------------

enum Busy {
    Idle,
    Scanning,
    Running { index: usize, total: usize, label: &'static str },
}

struct Pending {
    title: String,
    lines: Vec<String>,
    note: String,
    confirm: String,
    destructive: bool,
    steps: Vec<Step>,
}

enum Act {
    None,
    Rescan,
    Confirm(Pending),
    Elevate,
    OpenStorageSense,
    OpenStorage,
    Goto(usize),
}

const ICON_RGBA: &[u8; 64 * 64 * 4] = include_bytes!("../../assets/tergo.rgba");

struct TergoGui {
    logo: Option<ImageId>,
    profile: Profile,
    dark: bool,
    page: usize,
    age_idx: usize,
    sel: Sel,
    orphan_opts: OrphanScanOptions,
    scans: Option<Scans>,
    busy: Busy,
    rx: Option<Receiver<Msg>>,
    want_scan: bool,
    pending: Option<Pending>,
    confirm_open: bool,
    outcome: Option<Outcome>,
    outcome_open: bool,
}

fn system_dark() -> bool {
    win::RegKey::open(
        win::hkey_current_user(),
        win::VIEW_64,
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
    )
    .and_then(|k| k.get_u32("AppsUseLightTheme"))
    .is_some_and(|light| light == 0)
}

impl TergoGui {
    fn new(page: usize) -> Self {
        let profile = win::build_profile();
        let admin = profile.admin;
        TergoGui {
            logo: None,
            profile,
            dark: system_dark(),
            page,
            age_idx: 2,
            sel: Sel::new(admin),
            orphan_opts: OrphanScanOptions::default(),
            scans: None,
            busy: Busy::Idle,
            rx: None,
            want_scan: true,
            pending: None,
            confirm_open: false,
            outcome: None,
            outcome_open: false,
        }
    }

    fn params(&self) -> Params {
        Params {
            admin: self.profile.admin,
            age_hours: AGES[self.age_idx],
            workers: self.profile.workers,
            clean_opts: self.sel.clean_opts.clone(),
            orphan_opts: self.orphan_opts.clone(),
        }
    }

    fn idle(&self) -> bool {
        matches!(self.busy, Busy::Idle)
    }

    fn start_scan(&mut self, ctx: &Context) {
        if !self.idle() {
            return;
        }
        self.want_scan = false;
        let (tx, rx) = mpsc::channel();
        let waker = ctx.waker();
        let p = self.params();
        self.rx = Some(rx);
        self.busy = Busy::Scanning;
        thread::spawn(move || {
            let scans = scan_everything(&p);
            send(&tx, &waker, Msg::Scanned(Box::new(scans)));
        });
    }

    fn start_steps(&mut self, ctx: &Context, steps: Vec<Step>) {
        if !self.idle() || steps.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let waker = ctx.waker();
        let p = self.params();
        self.rx = Some(rx);
        self.busy = Busy::Running { index: 0, total: steps.len(), label: steps[0].label() };
        thread::spawn(move || run_steps(steps, p, tx, waker));
    }

    fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        let mut msgs = Vec::new();
        let mut closed = false;
        loop {
            match rx.try_recv() {
                Ok(m) => msgs.push(m),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    closed = true;
                    break;
                }
            }
        }
        for msg in msgs {
            match msg {
                Msg::Scanned(scans) => {
                    self.sel.reconcile(&scans, self.profile.admin);
                    self.scans = Some(*scans);
                    self.busy = Busy::Idle;
                    self.rx = None;
                }
                Msg::Progress { index, total, label } => {
                    self.busy = Busy::Running { index, total, label };
                }
                Msg::Done(outcome, scans) => {
                    self.sel.reconcile(&scans, self.profile.admin);
                    self.scans = Some(*scans);
                    self.outcome = Some(*outcome);
                    self.outcome_open = true;
                    self.busy = Busy::Idle;
                    self.rx = None;
                }
            }
        }
        if closed && self.rx.is_some() {
            // Il thread e' terminato senza risultato: si torna operativi.
            self.rx = None;
            self.busy = Busy::Idle;
        }
    }

    fn handle(&mut self, ctx: &mut Context, act: Act) {
        match act {
            Act::None => {}
            Act::Rescan => self.start_scan(ctx),
            Act::Goto(page) => {
                self.page = page;
                ctx.request_relayout();
            }
            Act::Confirm(p) => {
                self.pending = Some(p);
                self.confirm_open = true;
            }
            Act::Elevate => {
                match win::relaunch_elevated_with(&format!("--tab={}", PAGE_KEYS[self.page])) {
                    Ok(()) => ctx.host_commands.push(HostCommand::Close),
                    Err(code) => ctx.toast(
                        Some(Icon::Warning),
                        format!("Elevazione annullata o non riuscita (codice {code})"),
                    ),
                }
            }
            Act::OpenStorageSense => {
                if let Err(e) = diskcleanup::open_storage_sense_settings() {
                    ctx.toast(Some(Icon::Warning), e);
                }
            }
            Act::OpenStorage => {
                if let Err(e) = diskcleanup::open_storage_settings() {
                    ctx.toast(Some(Icon::Warning), e);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Elementi grafici condivisi
// ---------------------------------------------------------------------------

fn paint_wallpaper(ctx: &mut Context, dark: bool) {
    let s = ctx.screen;
    let (a, b, g1, g2) = if dark {
        (
            Color::hex(0x0B0F1A),
            Color::hex(0x161226),
            Color::hex(0x2B4C9A).alpha(0.55),
            Color::hex(0x7A3E8E).alpha(0.45),
        )
    } else {
        (
            Color::hex(0xEEF3FB),
            Color::hex(0xF7EFF6),
            Color::hex(0x9CC2FF).alpha(0.55),
            Color::hex(0xF5B8D6).alpha(0.45),
        )
    };
    let blob1 = Rect::from_center_size(
        vec2(s.min.x + s.width() * 0.22, s.min.y + s.height() * 0.18),
        vec2(460.0, 460.0),
    );
    let blob2 = Rect::from_center_size(
        vec2(s.min.x + s.width() * 0.85, s.min.y + s.height() * 0.88),
        vec2(520.0, 520.0),
    );
    let mut p = ctx.background();
    p.gradient(s.expand(64.0), 0.0, a, b, vec2(1.0, 1.0));
    p.shadow(blob1, Corner::Capsule, 220.0, g1);
    p.shadow(blob2, Corner::Capsule, 240.0, g2);
}

fn page_title(ui: &mut Ui, title: &str, subtitle: &str) {
    let c = ui.surface.text_color();
    ui.styled_text(title, TextStyle::new(30.0).weight(Weight::Bold), c);
    ui.secondary(subtitle);
    ui.space(6.0);
}

/// Riga in stile Impostazioni: icona, titolo, dettaglio a destra e interruttore.
#[allow(clippy::too_many_arguments)]
fn toggle_row(
    ui: &mut Ui,
    key: impl std::hash::Hash,
    icon: Option<(Icon, Color)>,
    title: &str,
    detail: &str,
    on: &mut bool,
    enabled: bool,
) -> bool {
    let id = Id::new(key);
    let (changed, _) = ui.scope_id(id, |ui| {
        ui.add_enabled(enabled, |ui| {
            let mut row = SettingsRow::new(title);
            if let Some((i, c)) = icon {
                row = row.icon(i, c);
            }
            let mut changed = false;
            row.show(ui, |ui| {
                if !detail.is_empty() {
                    ui.secondary(detail);
                }
                changed = ui.add(Toggle::new(on)).changed();
            });
            changed
        })
    });
    changed
}

/// Riga informativa: titolo e valore a destra.
fn info_row(ui: &mut Ui, icon: Option<(Icon, Color)>, title: &str, value: &str) {
    let mut row = SettingsRow::new(title);
    if let Some((i, c)) = icon {
        row = row.icon(i, c);
    }
    row.show(ui, |ui| {
        ui.secondary(value);
    });
}

fn note(ui: &mut Ui, text: &str) {
    ui.caption(text);
}

fn spinner_page(ui: &mut Ui) {
    ui.space(40.0);
    ui.align = Align::Center;
    ui.add(Spinner::new().size(28.0));
    ui.secondary("Analisi in sola lettura di file, Windows, sessioni AI e AppData…");
}

fn pending_for(title: &str, plan: Vec<Planned>, confirm: &str) -> Option<Pending> {
    if plan.is_empty() {
        return None;
    }
    let destructive = plan.iter().any(|p| p.step.definitive());
    let reversible = plan.iter().any(|p| !p.step.definitive());
    let (freed, moved) = totals(&plan);
    let mut lines: Vec<String> = plan.iter().map(|p| format!("•  {}", p.line)).collect();
    let mut summary = Vec::new();
    if freed > 0 {
        summary.push(format!("{} liberati subito", human(freed)));
    }
    if moved > 0 {
        summary.push(format!("{} in quarantena reversibile", human(moved)));
    }
    if !summary.is_empty() {
        lines.insert(0, format!("Stima: {}.", summary.join(" · ")));
    }
    let note = match (destructive, reversible) {
        (true, true) => "Le voci in quarantena restano recuperabili dalla scheda Quarantena; le altre sono definitive. File recenti, in uso o in sola lettura vengono sempre saltati.",
        (true, false) => "Operazione definitiva. File recenti, in uso o in sola lettura vengono sempre saltati.",
        _ => "Gli elementi vengono spostati in quarantena: potrai ripristinarli quando vuoi.",
    };
    Some(Pending {
        title: title.to_string(),
        lines,
        note: note.to_string(),
        confirm: confirm.to_string(),
        destructive,
        steps: plan.into_iter().map(|p| p.step).collect(),
    })
}

// ---------------------------------------------------------------------------
// Pagine
// ---------------------------------------------------------------------------

struct PageCtx<'a> {
    s: &'a Scans,
    sel: &'a mut Sel,
    admin: bool,
    act: &'a mut Act,
}

fn page_all(ui: &mut Ui, c: PageCtx) {
    let PageCtx { s, sel, admin, act } = c;
    page_title(
        ui,
        "Tutto in uno",
        "Scegli cosa includere: Tergo esegue tutto in un colpo solo, dopo una sola conferma.",
    );
    let plan = plan_all(s, sel, admin);
    let (freed, moved) = totals(&plan);

    ui.card(|ui| {
        let tc = ui.surface.text_color();
        ui.caption("SPAZIO STIMATO");
        ui.styled_text(&human(freed + moved), TextStyle::new(44.0).weight(Weight::Bold), tc);
        let detail = if moved > 0 {
            format!(
                "{} liberati subito · {} in quarantena reversibile · {}",
                human(freed),
                human(moved),
                plural(plan.len(), "azione", "azioni")
            )
        } else {
            format!("{} liberati subito · {}", human(freed), plural(plan.len(), "azione", "azioni"))
        };
        ui.secondary(&detail);
    });

    let clean = plan_clean(s, sel);
    let windows = plan_windows(s, sel, admin);
    let sessions = plan_sessions(s, sel);
    let appdata = plan_appdata(s, sel);
    let purge = plan_purge(s, sel);
    let summary = |p: &[Planned], empty: &str| -> String {
        if p.is_empty() {
            return empty.to_string();
        }
        let (f, m) = totals(p);
        let n = plural(p.len(), "azione", "azioni");
        match (f, m) {
            (0, 0) => n,
            (f, 0) => format!("{n} · {}", human(f)),
            (_, m) => format!("{n} · {}", human(f + m)),
        }
    };
    let groups: [(usize, Icon, Color, &str, String); 5] = [
        (PAGE_CLEAN, Icon::Trash, Color::BLUE, "Pulizia sicura", summary(&clean, "niente da pulire")),
        (PAGE_WINDOWS, Icon::Window, Color::INDIGO, "Windows", summary(&windows, "da scegliere nella scheda")),
        (PAGE_SESSIONS, Icon::Keyboard, Color::PURPLE, "Sessioni AI", summary(&sessions, "da attivare nella scheda")),
        (PAGE_APPDATA, Icon::Folder, Color::ORANGE, "Residui AppData", summary(&appdata, "nessun residuo")),
        (PAGE_QUARANTINE, Icon::Layers, Color::RED, "Svuota quarantena", summary(&purge, "nessun elemento scelto")),
    ];
    section(ui, "Cosa verrà fatto", |ui| {
        for (i, (page, icon, color, title, detail)) in groups.iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            let on = match *page {
                PAGE_CLEAN => &mut sel.inc_clean,
                PAGE_WINDOWS => &mut sel.inc_windows,
                PAGE_SESSIONS => &mut sel.inc_sessions,
                PAGE_APPDATA => &mut sel.inc_appdata,
                _ => &mut sel.inc_purge,
            };
            ui.scope_id(Id::new(("group", *page)), |ui| {
                SettingsRow::new(title).icon(*icon, *color).show(ui, |ui| {
                    ui.secondary(detail);
                    if ui.add(Button::new("Modifica").plain().small()).clicked() {
                        *act = Act::Goto(*page);
                    }
                    ui.add(Toggle::new(on));
                });
            });
        }
    });
    note(
        ui,
        "Di default sono incluse solo le voci sicure o reversibili. Cestino, sessioni AI, DISM, Docker e l'eliminazione definitiva dalla quarantena vanno attivati nella loro scheda.",
    );
    if !admin {
        ui.card(|ui| {
            ui.strong("Alcune voci richiedono l'amministratore");
            ui.secondary("Dump di sistema, Delivery Optimization, DISM e Prefetch sono disponibili riavviando Tergo con UAC.");
            if ui.add(Button::new("Riavvia come amministratore").icon(Icon::User)).clicked() {
                *act = Act::Elevate;
            }
        });
    }
}

fn page_clean(ui: &mut Ui, c: PageCtx, age_idx: &mut usize) {
    let PageCtx { s, sel, admin, act } = c;
    page_title(
        ui,
        "Pulizia sicura",
        "File temporanei e cache rigenerabili. File recenti, in uso o in sola lettura restano intatti.",
    );
    ui.horizontal(|ui| {
        ui.secondary("Tocca solo file più vecchi di");
        if ui.add(Segmented::new(age_idx, &AGE_LABELS).fit()).changed() {
            *act = Act::Rescan;
        }
    });
    ui.space(4.0);
    let r = &s.report;
    section(ui, "Categorie", |ui| {
        let icons = [
            (Icon::Drop, Color::BLUE),
            (Icon::Download, Color::TEAL),
            (Icon::Warning, Color::ORANGE),
            (Icon::Link, Color::INDIGO),
            (Icon::Keyboard, Color::PURPLE),
            (Icon::Gear, Color::gray(0.55)),
        ];
        for (i, cat) in CATS.iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            let needs_admin = *cat == Cat::Prefetch && !admin;
            let detail = if needs_admin {
                "richiede amministratore".to_string()
            } else if *cat == Cat::DevCache {
                let mut only = [false; 6];
                only[cat.idx()] = true;
                human(clean_estimate(r, &only, &sel.clean_opts).0)
            } else {
                human(r.cats[cat.idx()].eligible_bytes)
            };
            toggle_row(
                ui,
                ("cat", i),
                Some(icons[i]),
                cat.title(),
                &detail,
                &mut sel.cats[cat.idx()],
                !needs_admin,
            );
        }
    });

    if sel.cats[Cat::DevCache.idx()] {
        section(ui, "Cache sviluppatore", |ui| {
            let mut first = true;
            for target in DEV_TARGETS {
                let d = &r.dev_targets[target.idx()];
                if !d.present && !sel.clean_opts.dev_targets[target.idx()] {
                    continue;
                }
                if !first {
                    ui.separator();
                }
                first = false;
                let tag = if target.default_selected() { "" } else { "  ·  extra" };
                let detail = format!("{}{tag}", human(d.eligible_bytes));
                toggle_row(
                    ui,
                    ("dev", target.idx()),
                    None,
                    target.label(),
                    &detail,
                    &mut sel.clean_opts.dev_targets[target.idx()],
                    true,
                );
            }
            ui.separator();
            let (ro_b, ro_f) = DEV_TARGETS
                .iter()
                .filter(|t| sel.clean_opts.dev_targets[t.idx()])
                .map(|t| &r.dev_targets[t.idx()])
                .fold((0, 0), |(b, f), d| (b + d.readonly_bytes, f + d.readonly_files));
            toggle_row(
                ui,
                "dev-readonly",
                None,
                "Includi file in sola lettura",
                &format!("{} · {}", human(ro_b), plural(ro_f as usize, "file", "file")),
                &mut sel.clean_opts.unlock_readonly_devcache,
                true,
            );
        });
        note(ui, "Le voci extra (Cargo, NuGet globali, Playwright, Gradle…) si riscaricano quando servono. Mai toccati: Cargo src/bin, store pnpm, Maven, volumi Docker.");
    }

    ui.collapsing("Perché alcuni file restano", |ui| {
        for cat in CATS {
            let sc = &r.cats[cat.idx()];
            if sc.protected_files + sc.readonly_files == 0 {
                continue;
            }
            ui.label(&format!(
                "{}: {} più recenti della soglia ({}), {} in sola lettura",
                cat.title(),
                fmt_int(sc.protected_files),
                human(sc.protected_bytes),
                fmt_int(sc.readonly_files)
            ));
        }
        for root in &r.skipped_roots {
            ui.secondary(&format!("{} — {}", root.label, root.reason));
        }
    });
}

fn page_windows(ui: &mut Ui, c: PageCtx) {
    let PageCtx { s, sel, admin, act } = c;
    let w = &s.win;
    page_title(
        ui,
        "Windows",
        "Strumenti ufficiali Microsoft: Tergo li avvia, non tocca mai registro, servizi o WinSxS a mano.",
    );
    section(ui, "Sensore memoria", |ui| {
        let state = match w.storage_sense {
            Some(true) => "Attivo",
            Some(false) => "Spento",
            None => "Non disponibile",
        };
        info_row(ui, Some((Icon::Sun, Color::GREEN)), "Pulizia automatica di Windows", state);
        ui.horizontal(|ui| {
            if ui.add(Button::new("Apri Sensore memoria").icon(Icon::Gear)).clicked() {
                *act = Act::OpenStorageSense;
            }
            if ui.add(Button::new("Archiviazione").plain()).clicked() {
                *act = Act::OpenStorage;
            }
        });
        note(ui, "Windows non offre un comando pubblico per avviarlo subito: attivalo in Impostazioni e pulirà temporanei e Cestino da solo.");
    });

    section(ui, "Pulizia disco di Windows", |ui| {
        let profile = if w.sageset_handlers > 0 {
            format!("{} voci", w.sageset_handlers)
        } else {
            "non configurato".to_string()
        };
        toggle_row(
            ui,
            "sagerun",
            Some((Icon::Sliders, Color::BLUE)),
            "Esegui il profilo salvato",
            &profile,
            &mut sel.sagerun,
            w.sageset_handlers > 0,
        );
        ui.separator();
        toggle_row(
            ui,
            "autoclean",
            Some((Icon::Download, Color::TEAL)),
            "Residui degli aggiornamenti",
            "",
            &mut sel.autoclean,
            true,
        );
        ui.horizontal(|ui| {
            if ui.add(Button::new("Apri Pulizia disco")).clicked() {
                *act = Act::Confirm(Pending {
                    title: "Aprire Pulizia disco di Windows?".into(),
                    lines: vec!["Si apre la finestra ufficiale Microsoft (cleanmgr /d).".into()],
                    note: "Il pulsante 'Pulisci file di sistema' della finestra chiede UAC da solo.".into(),
                    confirm: "Apri".into(),
                    destructive: false,
                    steps: vec![Step::CleanmgrGui],
                });
            }
            if ui.add(Button::new("Configura profilo").plain()).clicked() {
                *act = Act::Confirm(Pending {
                    title: "Configurare il profilo di Pulizia disco?".into(),
                    lines: vec!["Scegli una volta le caselle (cleanmgr /sageset:1); poi Tergo potrà ripeterle in silenzio.".into()],
                    note: "Le scelte vengono salvate da Windows, non da Tergo.".into(),
                    confirm: "Configura".into(),
                    destructive: false,
                    steps: vec![Step::SageSet],
                });
            }
        });
    });

    section(ui, "Altre pulizie", |ui| {
        toggle_row(
            ui,
            "shaders",
            Some((Icon::Palette, Color::PURPLE)),
            "Cache shader GPU",
            &human(w.shader.bytes),
            &mut sel.shaders,
            true,
        );
        ui.separator();
        let need = "richiede amministratore";
        toggle_row(
            ui,
            "sysdumps",
            Some((Icon::Warning, Color::ORANGE)),
            "Dump di sistema e WER",
            &if admin { human(w.system.bytes) } else { need.into() },
            &mut sel.system_dumps,
            admin,
        );
        ui.separator();
        toggle_row(
            ui,
            "delivery",
            Some((Icon::Download, Color::BLUE)),
            "Delivery Optimization",
            if admin { "" } else { need },
            &mut sel.delivery,
            admin,
        );
        ui.separator();
        toggle_row(
            ui,
            "dism",
            Some((Icon::Layers, Color::INDIGO)),
            "DISM component store",
            if admin { "lento" } else { need },
            &mut sel.dism,
            admin,
        );
        ui.separator();
        toggle_row(
            ui,
            "docker",
            Some((Icon::Grid, Color::TEAL)),
            "Docker prune",
            if w.docker { "senza -a e --volumes" } else { "non attivo" },
            &mut sel.docker,
            w.docker,
        );
        ui.separator();
        toggle_row(
            ui,
            "recycle",
            Some((Icon::Trash, Color::RED)),
            "Svuota il Cestino",
            &human(w.recycle.bytes),
            &mut sel.recycle,
            w.recycle.items > 0,
        );
    });
    if !admin && ui.add(Button::new("Riavvia come amministratore").icon(Icon::User)).clicked() {
        *act = Act::Elevate;
    }
}

fn page_sessions(ui: &mut Ui, c: PageCtx) {
    let PageCtx { s, sel, .. } = c;
    page_title(
        ui,
        "Sessioni AI",
        "Solo sessioni concluse: non attive, ferme da oltre 24 ore e con il progetto senza modifiche in sospeso.",
    );
    let scan = &s.sessions;
    section(ui, "Concluse", |ui| {
        let mut first = true;
        for cli in CliKind::all() {
            let n = scan.eligible().filter(|e| e.cli == cli).count();
            let bytes: u64 = scan.eligible().filter(|e| e.cli == cli).map(|e| e.bytes).sum();
            if n == 0 {
                continue;
            }
            if !first {
                ui.separator();
            }
            first = false;
            let detail = if bytes > 0 {
                format!("{} · {}", fmt_int(n as u64), human(bytes))
            } else {
                fmt_int(n as u64)
            };
            info_row(ui, None, cli.label(), &detail);
        }
        if first {
            ui.secondary("Nessuna sessione conclusa da pulire.");
        }
        ui.separator();
        toggle_row(
            ui,
            "sessions",
            Some((Icon::Keyboard, Color::PURPLE)),
            "Pulisci le sessioni concluse",
            "",
            &mut sel.sessions,
            scan.eligible_count() > 0,
        );
    });
    note(ui, "Claude Code e Codex vanno in quarantena reversibile; OpenCode e Lumen vengono rimossi dal loro database con i comandi ufficiali (definitivo).");
    let skipped: Vec<_> = scan.skipped().collect();
    if !skipped.is_empty() {
        ui.collapsing(&format!("Protette o non verificabili ({})", skipped.len()), |ui| {
            for e in skipped.iter().take(80) {
                ui.secondary(&format!("{} · {} — {}", e.cli.label(), e.short_id(), e.skip_reason));
            }
        });
    }
}

fn page_appdata(ui: &mut Ui, c: PageCtx, recent_questionable: &mut bool) {
    let PageCtx { s, sel, act, .. } = c;
    page_title(
        ui,
        "Residui AppData",
        "Cartelle di app disinstallate, riconosciute incrociando registro, programmi, PATH e processi. Vanno in quarantena, mai eliminate.",
    );
    let a = &s.appdata;
    section(ui, "Residui sicuri", |ui| {
        if a.candidates.is_empty() {
            ui.secondary("Nessun residuo affidabile: inattivi da almeno 30 giorni e senza app corrispondente.");
        }
        for (i, cand) in a.candidates.iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            let mut on = !sel.appdata_off.contains(&cand.path);
            let detail = format!("{} · {} g", human(cand.bytes), cand.idle_days);
            if toggle_row(
                ui,
                ("cand", &cand.path),
                None,
                &clip(&cand.display_path(), 46),
                &detail,
                &mut on,
                true,
            ) {
                if on {
                    sel.appdata_off.remove(&cand.path);
                } else {
                    sel.appdata_off.insert(cand.path.clone());
                }
            }
        }
    });

    section(ui, "In forse", |ui| {
        if a.questionable.is_empty() {
            ui.secondary("Nessun elemento dubbio con la soglia attuale.");
        }
        for (i, q) in a.questionable.iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            let cand = &q.candidate;
            let mut on = sel.questionable.contains(&cand.path);
            let detail = format!("{} · {} g", human(cand.bytes), cand.idle_days);
            if toggle_row(
                ui,
                ("q", &cand.path),
                None,
                &clip(&cand.display_path(), 46),
                &detail,
                &mut on,
                true,
            ) {
                if on {
                    sel.questionable.insert(cand.path.clone());
                } else {
                    sel.questionable.remove(&cand.path);
                }
            }
            ui.caption(q.reason);
        }
        ui.separator();
        if toggle_row(
            ui,
            "recent-q",
            None,
            "Mostra anche quelli fermi da 30 giorni",
            "",
            recent_questionable,
            true,
        ) {
            *act = Act::Rescan;
        }
    });

    if !a.orphan_shims.is_empty() {
        section(ui, "Shim di comandi orfani", |ui| {
            let names: Vec<&str> = a.orphan_shims.iter().map(|s| s.name.as_str()).collect();
            toggle_row(
                ui,
                "shims",
                Some((Icon::Link, Color::gray(0.55))),
                &clip(&names.join(", "), 40),
                "target mancante",
                &mut sel.shims,
                true,
            );
        });
    }

    ui.collapsing(&format!("Cartelle protette ({})", a.skipped.len()), |ui| {
        for item in &a.skipped {
            ui.secondary(&format!("{} — {}", item.display_path(), item.reason));
        }
    });
}

fn page_quarantine(ui: &mut Ui, c: PageCtx) {
    let PageCtx { s, sel, act, .. } = c;
    page_title(
        ui,
        "Quarantena",
        "Tutto ciò che Tergo ha spostato. Ripristina gli elementi o eliminali per liberare davvero lo spazio.",
    );
    let total: u64 = s.quarantine.iter().map(|i| i.bytes).sum();
    section(ui, &format!("{} · {}", plural(s.quarantine.len(), "elemento", "elementi"), human(total)), |ui| {
        if s.quarantine.is_empty() {
            ui.secondary("La quarantena è vuota.");
            return;
        }
        ui.horizontal(|ui| {
            if ui.add(Button::new("Seleziona tutto").plain().small()).clicked() {
                for i in &s.quarantine {
                    sel.quarantine.insert((i.batch.clone(), i.rel_dir.clone()));
                }
            }
            if ui.add(Button::new("Nessuno").plain().small()).clicked() {
                sel.quarantine.clear();
            }
        });
        for item in &s.quarantine {
            ui.separator();
            let key = (item.batch.clone(), item.rel_dir.clone());
            let mut on = sel.quarantine.contains(&key);
            let detail = format!("{} · {}", human(item.bytes), item.kind);
            if toggle_row(
                ui,
                ("k", &key),
                None,
                &clip(&item.original_label(), 46),
                &detail,
                &mut on,
                true,
            ) {
                if on {
                    sel.quarantine.insert(key);
                } else {
                    sel.quarantine.remove(&key);
                }
            }
        }
    });
    if !s.quarantine.is_empty() {
        section(ui, "Tutto in uno", |ui| {
            toggle_row(
                ui,
                "inc-purge",
                Some((Icon::Trash, Color::RED)),
                "Elimina definitivamente i selezionati",
                "",
                &mut sel.inc_purge,
                true,
            );
        });
        let _ = act;
    }
}

// ---------------------------------------------------------------------------
// Barra d'azione flottante
// ---------------------------------------------------------------------------

fn action_bar(
    ctx: &mut Context,
    area: Rect,
    page: usize,
    s: &Scans,
    sel: &Sel,
    admin: bool,
    enabled: bool,
) -> Act {
    let mut act = Act::None;
    let w = (area.width() - 48.0).clamp(320.0, 620.0);
    let r = Rect::from_center_size(vec2(area.center().x, area.max.y - 52.0), vec2(w, 64.0));
    let (plan, title, button) = match page {
        PAGE_ALL => (plan_all(s, sel, admin), "Eseguire la pulizia Tutto in uno?", "Pulisci tutto"),
        PAGE_CLEAN => (plan_clean(s, sel), "Eseguire la pulizia sicura?", "Pulisci"),
        PAGE_WINDOWS => (plan_windows(s, sel, admin), "Eseguire le pulizie di Windows?", "Esegui"),
        PAGE_SESSIONS => (plan_sessions(s, sel), "Pulire le sessioni AI concluse?", "Pulisci"),
        PAGE_APPDATA => (plan_appdata(s, sel), "Spostare in quarantena?", "Sposta"),
        _ => (Vec::new(), "", ""),
    };
    Panel::new("action-bar", r).corner(Corner::Capsule).padding(12.0).show(ctx, |ui| {
        if page == PAGE_QUARANTINE {
            let items = chosen_quarantine(s, sel);
            let bytes: u64 = items.iter().map(|i| i.bytes).sum();
            ui.horizontal(|ui| {
                let text_w = (ui.available_width() - 290.0).max(80.0);
                ui.vertical(text_w, |ui| {
                    ui.strong(&plural(items.len(), "selezionato", "selezionati"));
                    ui.caption(&human(bytes));
                });
                ui.add_enabled(enabled && !items.is_empty(), |ui| {
                    if ui.add(Button::new("Ripristina").width(120.0)).clicked() {
                        act = Act::Confirm(Pending {
                            title: "Ripristinare gli elementi selezionati?".into(),
                            lines: vec![format!("{} ({}).", plural(items.len(), "elemento", "elementi"), human(bytes))],
                            note: "Tornano nei percorsi originali; se un percorso esiste già viene saltato.".into(),
                            confirm: "Ripristina".into(),
                            destructive: false,
                            steps: vec![Step::Restore(items.clone())],
                        });
                    }
                    if ui
                        .add(Button::new("Elimina").tinted(Color::RED).width(150.0))
                        .clicked()
                    {
                        act = Act::Confirm(Pending {
                            title: "Eliminare definitivamente?".into(),
                            lines: vec![format!("{} ({}).", plural(items.len(), "elemento", "elementi"), human(bytes))],
                            note: "Eliminazione definitiva: non saranno più recuperabili.".into(),
                            confirm: "Elimina".into(),
                            destructive: true,
                            steps: vec![Step::Purge(items.clone())],
                        });
                    }
                });
            });
            return;
        }
        let (freed, moved) = totals(&plan);
        ui.horizontal(|ui| {
            let text_w = (ui.available_width() - 190.0).max(80.0);
            ui.vertical(text_w, |ui| {
                if plan.is_empty() {
                    ui.strong("Niente da fare");
                    ui.caption("Seleziona almeno una voce");
                } else {
                    ui.strong(&plural(plan.len(), "azione", "azioni"));
                    let mut parts = Vec::new();
                    if freed > 0 {
                        parts.push(format!("{} liberati", human(freed)));
                    }
                    if moved > 0 {
                        parts.push(format!("{} in quarantena", human(moved)));
                    }
                    ui.caption(&if parts.is_empty() { "stima non disponibile".to_string() } else { parts.join(" · ") });
                }
            });
            ui.add_enabled(enabled && !plan.is_empty(), |ui| {
                let label = button;
                if ui.add(Button::new(label).prominent().width(170.0)).clicked() {
                    if let Some(p) = pending_for(title, plan_for_page(page, s, sel, admin), label) {
                        act = Act::Confirm(p);
                    }
                }
            });
        });
    });
    act
}

fn plan_for_page(page: usize, s: &Scans, sel: &Sel, admin: bool) -> Vec<Planned> {
    match page {
        PAGE_ALL => plan_all(s, sel, admin),
        PAGE_CLEAN => plan_clean(s, sel),
        PAGE_WINDOWS => plan_windows(s, sel, admin),
        PAGE_SESSIONS => plan_sessions(s, sel),
        PAGE_APPDATA => plan_appdata(s, sel),
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// App
// ---------------------------------------------------------------------------

impl App for TergoGui {
    fn setup(&mut self, ctx: &mut Context) {
        self.logo = Some(ctx.add_image(64, 64, ICON_RGBA.to_vec()));
        ctx.theme.dark = self.dark;
        ctx.theme.accent = Color::BLUE;
        ctx.theme.glass_tint = 0.3;
        ctx.theme.body_size = 14.0;
    }

    fn update(&mut self, ctx: &mut Context, _info: &FrameInfo) {
        self.poll();
        if self.want_scan {
            self.start_scan(ctx);
        }
        paint_wallpaper(ctx, self.dark);

        let screen = ctx.screen;
        let side = rect(14.0, 14.0, 236.0, screen.height() - 28.0);
        let main = Rect { min: vec2(side.max.x + 8.0, 0.0), max: screen.max };
        let admin = self.profile.admin;
        let enabled = self.idle();
        let mut act = Act::None;

        // Contenuto della pagina.
        let column = (main.width() - 64.0).clamp(420.0, 760.0);
        let page = self.page;
        let age_before = self.age_idx;
        let recent_before = self.orphan_opts.include_recent_questionable;
        {
            let scans = self.scans.as_ref();
            let sel = &mut self.sel;
            let age_idx = &mut self.age_idx;
            let recent = &mut self.orphan_opts.include_recent_questionable;
            let act_ref = &mut act;
            region(ctx, "page", main, |ui| {
                ScrollArea::new()
                    .id(PAGE_KEYS[page])
                    .insets(36.0, 120.0)
                    .content_width(column)
                    .fade(18.0, 90.0)
                    .show(ui, |ui| {
                        let Some(s) = scans else {
                            page_title(ui, PAGES[page].1, "");
                            spinner_page(ui);
                            return;
                        };
                        ui.add_enabled(enabled, |ui| {
                            let pc = PageCtx { s, sel, admin, act: act_ref };
                            match page {
                                PAGE_ALL => page_all(ui, pc),
                                PAGE_CLEAN => page_clean(ui, pc, age_idx),
                                PAGE_WINDOWS => page_windows(ui, pc),
                                PAGE_SESSIONS => page_sessions(ui, pc),
                                PAGE_APPDATA => page_appdata(ui, pc, recent),
                                _ => page_quarantine(ui, pc),
                            }
                        });
                    });
            });
        }
        if self.age_idx != age_before || self.orphan_opts.include_recent_questionable != recent_before {
            act = Act::Rescan;
        }

        // Barra laterale.
        let status = if admin { "amministratore" } else { "utente standard" };
        let profile_line = format!("{} {} · {}", self.profile.os_name, self.profile.display_version, status);
        let scanning = matches!(self.busy, Busy::Scanning);
        let mut side_act = Act::None;
        Panel::new("sidebar", side).padding(16.0).show(ctx, |ui| {
            let tc = ui.surface.text_color();
            ui.horizontal(|ui| {
                if let Some(logo) = self.logo {
                    ui.image(logo, vec2(32.0, 32.0), 0.0);
                }
                ui.styled_text("Tergo", TextStyle::new(22.0).weight(Weight::Bold), tc);
            });
            ui.caption(&format!("Pulizia Windows prudente · v{VERSION}"));
            ui.space(10.0);
            nav_list(ui, &mut self.page, &PAGES);
            let avail = ui.available();
            let bottom = Rect { min: vec2(avail.min.x, (avail.max.y - 116.0).max(avail.min.y)), max: avail.max };
            ui.in_rect("side-bottom", bottom, |ui| {
                ui.caption(&clip(&profile_line, 40));
                ui.add_enabled(enabled, |ui| {
                    let label = if scanning { "Analisi…" } else { "Rianalizza" };
                    if ui.add(Button::new(label).icon(Icon::Search).width(ui.available_width())).clicked() {
                        side_act = Act::Rescan;
                    }
                    if !admin
                        && ui
                            .add(Button::new("Riavvia come admin").icon(Icon::User).plain().width(ui.available_width()))
                            .clicked()
                    {
                        side_act = Act::Elevate;
                    }
                });
            });
        });
        if !matches!(side_act, Act::None) {
            act = side_act;
        }

        // Barra d'azione flottante.
        if let Some(s) = &self.scans {
            let bar = action_bar(ctx, main, self.page, s, &self.sel, admin, enabled);
            if !matches!(bar, Act::None) {
                act = bar;
            }
        }

        self.handle(ctx, act);
        self.overlays(ctx);
    }
}

impl TergoGui {
    fn overlays(&mut self, ctx: &mut Context) {
        // Conferma.
        let mut go = false;
        let mut cancel = false;
        if let Some(p) = &self.pending {
            modal(ctx, Id::new("confirm"), &mut self.confirm_open, 460.0, |ui| {
                ui.subheading(&p.title);
                if p.lines.len() > 9 {
                    ScrollArea::new().id("confirm-lines").height(220.0).show(ui, |ui| {
                        for l in &p.lines {
                            ui.label(l);
                        }
                    });
                } else {
                    for l in &p.lines {
                        ui.label(l);
                    }
                }
                ui.space(4.0);
                ui.caption(&p.note);
                ui.space(8.0);
                ui.horizontal(|ui| {
                    let bw = (ui.available_width() - 10.0) / 2.0;
                    if ui.add(Button::new("Annulla").width(bw)).clicked() {
                        cancel = true;
                    }
                    let confirm = if p.destructive {
                        Button::new(&p.confirm).tinted(Color::RED).width(bw)
                    } else {
                        Button::new(&p.confirm).prominent().width(bw)
                    };
                    if ui.add(confirm).clicked() {
                        go = true;
                    }
                });
            });
        }
        if cancel {
            self.confirm_open = false;
        }
        if go {
            self.confirm_open = false;
            if let Some(p) = &self.pending {
                let steps = p.steps.clone();
                self.start_steps(ctx, steps);
            }
        }

        // Avanzamento.
        let mut running = matches!(self.busy, Busy::Running { .. });
        if let Busy::Running { index, total, label } = self.busy {
            modal(ctx, Id::new("progress"), &mut running, 400.0, |ui| {
                ui.align = Align::Center;
                ui.add(Spinner::new().size(26.0));
                ui.subheading(label);
                let shown = (index + 1).min(total);
                ui.secondary(&format!("Passo {shown} di {total}"));
                ui.add(ProgressBar::new(index as f32 / total.max(1) as f32).height(6.0));
                ui.caption("Puoi lasciare Tergo aperto: al termine ti mostro il riepilogo.");
            });
        } else {
            modal(ctx, Id::new("progress"), &mut running, 400.0, |_| {});
        }

        // Riepilogo.
        let mut close = false;
        if let Some(o) = &self.outcome {
            modal(ctx, Id::new("outcome"), &mut self.outcome_open, 480.0, |ui| {
                let tc = ui.surface.text_color();
                ui.horizontal(|ui| {
                    let (icon, color) = if o.failures == 0 {
                        (Icon::Check, Color::GREEN)
                    } else {
                        (Icon::Warning, Color::ORANGE)
                    };
                    let r = ui.allocate(vec2(30.0, 30.0));
                    ui.painter().icon(r.center(), 26.0, icon, color);
                    ui.styled_text("Fatto", TextStyle::new(24.0).weight(Weight::Bold), tc);
                });
                ui.styled_text(
                    &format!("{} liberati", human(o.freed)),
                    TextStyle::new(32.0).weight(Weight::Bold),
                    tc,
                );
                if o.moved > 0 {
                    ui.secondary(&format!("{} spostati in quarantena (recuperabili)", human(o.moved)));
                }
                if o.failures > 0 {
                    ui.secondary(&format!("{} problemi segnalati qui sotto", o.failures));
                }
                ui.space(4.0);
                ScrollArea::new().id("outcome-log").height(200.0).show(ui, |ui| {
                    for line in &o.log {
                        ui.caption(line);
                    }
                });
                ui.space(6.0);
                if ui.add(Button::new("Chiudi").prominent().width(ui.available_width())).clicked() {
                    close = true;
                }
            });
        }
        if close {
            self.outcome_open = false;
        }
    }
}

/// Solo per sviluppo e documentazione: con `TERGO_GUI_CAPTURE=<cartella>` esegue
/// l'analisi in sola lettura, disegna ogni pagina senza finestra (rust-glass
/// headless) e salva le immagini BMP. Non esegue mai pulizie.
fn capture(dir: &str) -> Result<(), String> {
    use rust_glass::headless::Headless;
    let mut app = TergoGui::new(PAGE_ALL);
    if let Ok(theme) = std::env::var("TERGO_GUI_THEME") {
        app.dark = theme.eq_ignore_ascii_case("dark");
    }
    let scans = scan_everything(&app.params());
    app.sel.reconcile(&scans, app.profile.admin);
    app.scans = Some(scans);
    app.want_scan = false;
    let (w, h) = (1120u32, 760u32);
    let mut hl = Headless::new(w, h, 1.0)?;
    app.setup(&mut hl.ctx);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let dir = std::path::Path::new(dir);
    for (i, key) in PAGE_KEYS.iter().enumerate() {
        app.page = i;
        hl.settle(&mut app, 3.0);
        write_bmp(&dir.join(format!("{i}-{key}.bmp")), w, h, &hl.pixels())?;
    }
    // Conferma del Tutto in uno.
    app.page = PAGE_ALL;
    let plan = {
        let s = app.scans.as_ref().expect("analisi");
        plan_all(s, &app.sel, app.profile.admin)
    };
    if let Some(p) = pending_for("Eseguire la pulizia Tutto in uno?", plan, "Pulisci tutto") {
        app.pending = Some(p);
        app.confirm_open = true;
        hl.settle(&mut app, 3.0);
        write_bmp(&dir.join("6-confirm.bmp"), w, h, &hl.pixels())?;
        app.confirm_open = false;
        hl.settle(&mut app, 3.0);
    }
    Ok(())
}

fn write_bmp(path: &std::path::Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    let data = (w * h * 4) as usize;
    let mut out = Vec::with_capacity(54 + data);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + data as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(-(h as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for px in rgba.as_chunks::<4>().0.iter().take(data / 4) {
        out.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
}

fn main() -> Result<(), String> {
    if let Ok(dir) = std::env::var("TERGO_GUI_CAPTURE") {
        return capture(&dir);
    }
    let mut page = PAGE_ALL;
    for arg in std::env::args().skip(1) {
        let value = arg.strip_prefix("--tab=").unwrap_or(arg.as_str());
        if let Some(i) = PAGE_KEYS.iter().position(|k| *k == value) {
            page = i;
        }
    }
    let options = Options {
        title: "Tergo".into(),
        icon: Some(rust_glass::WindowIcon {
            width: 64,
            height: 64,
            rgba: ICON_RGBA.to_vec(),
        }),
        size: (1120.0, 760.0),
        min_size: (860.0, 600.0),
        ..Default::default()
    };
    run(options, TergoGui::new(page))
}
