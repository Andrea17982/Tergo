//! UI nativa GPU di Tergo, costruita con rust-glass (stile Liquid Glass, wgpu).
//!
//! Compilazione: cargo build --release
//!
//! Principi:
//!  - analisi e pulizie girano su un thread dedicato, mai sul thread grafico;
//!    il thread sveglia la finestra solo quando ha qualcosa da mostrare, cosi'
//!    una finestra ferma non consuma CPU;
//!  - ogni scheda costruisce un elenco di passi (`Step`); il pulsante
//!    "Tutto in uno" unisce i passi selezionati in tutte le schede ed esegue
//!    tutto in un colpo solo, dopo una sola conferma esplicita;
//!  - il motore applica i controlli di sicurezza (soglia d'eta', file in uso,
//!    reparse point, quarantena reversibile, ricontrollo prima di agire).

#![windows_subsystem = "windows"]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;

use rust_glass::context::HostCommand;
use rust_glass::prelude::*;
use rust_glass::Waker;
use tergo::cleaner::{self, Cat, CleanOptions, ScanReport, CATS, DEFAULT_AGE_HOURS, DEV_TARGETS};
use tergo::diskcleanup::{self, CleanupScan};
use tergo::orphans::{self, OrphanReport, OrphanScanOptions, QuarantineItem};
use tergo::sessions::{self, CliKind, SessionAction, SessionScan};
use tergo::space::{self, SpaceItem};
use tergo::win::{self, Profile, RecycleBinInfo};

#[macro_use]
mod i18n;
use i18n::{detail, english, label, tr};
mod cache;
mod history;
mod prefs;
use history::History;
use prefs::Prefs;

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
const PAGE_SPACE: usize = 6;
const PAGE_HISTORY: usize = 7;

fn pages() -> [(Icon, &'static str); 8] {
    [
        (Icon::Flash, tr("Tutto in uno", "All in one")),
        (Icon::Trash, tr("Pulizia sicura", "Safe cleanup")),
        (Icon::Window, "Windows"),
        (Icon::Keyboard, tr("Sessioni AI", "AI sessions")),
        (Icon::Folder, tr("Residui AppData", "AppData leftovers")),
        (Icon::Layers, tr("Quarantena", "Quarantine")),
        (Icon::Search, tr("Cosa occupa spazio", "Disk usage")),
        (Icon::Calendar, tr("Storico", "History")),
    ]
}

const PAGE_KEYS: [&str; 8] = [
    "all",
    "clean",
    "windows",
    "sessions",
    "appdata",
    "quarantine",
    "space",
    "history",
];

/// Dopo quanti giorni Tergo propone (mai da solo) di svuotare la quarantena.
const QUARANTINE_DAYS: i64 = 30;

const AGES: [u64; 4] = [24, 72, DEFAULT_AGE_HOURS, 720];
fn age_labels() -> [&'static str; 4] {
    [
        tr("24 ore", "24 hours"),
        tr("3 giorni", "3 days"),
        tr("7 giorni", "7 days"),
        tr("30 giorni", "30 days"),
    ]
}
const DEFAULT_AGE_IDX: usize = 2;

// ---------------------------------------------------------------------------
// Tour iniziale
// ---------------------------------------------------------------------------

struct TourStep {
    page: usize,
    /// `None`: si mostra il logo di Tergo.
    icon: Option<(Icon, Color)>,
    title: &'static str,
    body: &'static str,
}

fn tour() -> [TourStep; 6] {
    [
    TourStep {
        page: PAGE_ALL,
        icon: None,
        title: tr("Benvenuto in Tergo", "Welcome to Tergo"),
        body: tr("Tergo libera spazio su Windows con prudenza: tocca solo cache e file temporanei vecchi, mai documenti, Desktop o Download. L'analisi è in sola lettura e parte da sola.", "Tergo looks for old caches and temporary files on Windows. It leaves your documents, Desktop and Downloads alone. The read-only scan starts automatically."),
    },
    TourStep {
        page: PAGE_ALL,
        icon: Some((Icon::Flash, Color::BLUE)),
        title: tr("Tutto in uno", "All in one"),
        body: tr("Qui vedi lo spazio stimato e cosa verrà fatto. Accendi o spegni i gruppi, poi premi Pulisci tutto: una sola conferma e un riepilogo finale di ogni passo.", "Review the estimate and choose which groups to include. Click Clean all, confirm once and see a summary of each step."),
    },
    TourStep {
        page: PAGE_CLEAN,
        icon: Some((Icon::Trash, Color::BLUE)),
        title: tr("Pulizia sicura", "Safe cleanup"),
        body: tr("Temporanei e cache di browser e strumenti di sviluppo. Scegli la soglia d'età: i file più recenti, in uso o in sola lettura restano sempre al loro posto.", "Choose an age limit for temporary files, browser caches and developer tools. Recent, busy and read-only files are protected by default."),
    },
    TourStep {
        page: PAGE_WINDOWS,
        icon: Some((Icon::Window, Color::INDIGO)),
        title: tr("Windows e sessioni AI", "Windows and AI sessions"),
        body: tr("Pulizia disco, DISM e Cestino passano dagli strumenti ufficiali Microsoft. Le sessioni AI si puliscono solo se concluse da oltre 24 ore e senza modifiche in sospeso.", "Tergo uses Microsoft tools for Disk Cleanup, DISM and the Recycle Bin. AI sessions must have ended over 24 hours ago and have no pending project changes."),
    },
    TourStep {
        page: PAGE_APPDATA,
        icon: Some((Icon::Folder, Color::ORANGE)),
        title: tr("Residui e quarantena", "Leftovers and quarantine"),
        body: tr("Le cartelle di app disinstallate non vengono eliminate: vanno in quarantena e puoi ripristinarle dalla scheda Quarantena. Dopo 30 giorni Tergo ti propone di eliminarle, senza mai farlo da solo.", "Tergo moves leftover app folders to Quarantine, where you can restore them. After 30 days it asks whether to delete them. You decide."),
    },
    TourStep {
        page: PAGE_ALL,
        icon: Some((Icon::Check, Color::GREEN)),
        title: tr("Le tue scelte restano", "Remember your choices"),
        body: tr("Tergo ricorda ciò che attivi: alla prossima apertura ritrovi tutto com'era. In fondo a Tutto in uno puoi tornare ai valori predefiniti o rivedere questa guida.", "Tergo remembers your selections. At the bottom of All in one you can restore the defaults or revisit this tour."),
    },
]
}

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
    if english() {
        text
    } else {
        text.replace('.', ",")
    }
}

fn fmt_int(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(if english() { ',' } else { '.' });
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

/// `batch-20261215-183049` -> `15/12/2026`; altrimenti il nome del lotto.
fn batch_date(batch: &str) -> String {
    match batch.strip_prefix("batch-") {
        Some(d) if history::seconds_of(d).is_some() => {
            format!("{}/{}/{}", &d[6..8], &d[4..6], &d[..4])
        }
        _ => batch.to_string(),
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

#[derive(Default)]
struct WinInfo {
    shader: CleanupScan,
    system: CleanupScan,
    recycle: RecycleBinInfo,
    sageset_handlers: usize,
    storage_sense: Option<bool>,
    docker: bool,
}

/// Stato di una parte dell'analisi.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    /// Mai letta: la pagina mostra l'attesa.
    Missing,
    /// Dell'analisi precedente: si mostra ma non si puo' agire.
    Old,
    Fresh,
}

const P_CLEAN: usize = 0;
const P_WINDOWS: usize = 1;
const P_SESSIONS: usize = 2;
const P_APPDATA: usize = 3;
const P_QUARANTINE: usize = 4;

struct Scans {
    parts: [Part; 5],
    report: ScanReport,
    win: WinInfo,
    sessions: SessionScan,
    appdata: OrphanReport,
    quarantine: Vec<QuarantineItem>,
}

/// Risultato di una delle cinque analisi, consegnato appena pronto.
enum PartData {
    Clean(Box<ScanReport>),
    Windows(WinInfo),
    Sessions(SessionScan),
    AppData(OrphanReport),
    Quarantine(Vec<QuarantineItem>),
}

fn empty_report() -> ScanReport {
    ScanReport {
        cats: Default::default(),
        dev_targets: Default::default(),
        notes: Default::default(),
        skipped_roots: Vec::new(),
        orphans: Vec::new(),
    }
}

impl Scans {
    fn empty() -> Scans {
        Scans {
            parts: [Part::Missing; 5],
            report: empty_report(),
            win: WinInfo::default(),
            sessions: SessionScan::default(),
            appdata: OrphanReport::default(),
            quarantine: Vec::new(),
        }
    }

    fn apply(&mut self, data: PartData) {
        let part = match data {
            PartData::Clean(r) => {
                self.report = *r;
                P_CLEAN
            }
            PartData::Windows(w) => {
                self.win = w;
                P_WINDOWS
            }
            PartData::Sessions(x) => {
                self.sessions = x;
                P_SESSIONS
            }
            PartData::AppData(a) => {
                self.appdata = a;
                P_APPDATA
            }
            PartData::Quarantine(q) => {
                self.quarantine = q;
                P_QUARANTINE
            }
        };
        self.parts[part] = Part::Fresh;
    }

    /// Parti di cui ha bisogno una pagina.
    fn needs(&self, page: usize) -> &[Part] {
        match page {
            PAGE_ALL => &self.parts,
            PAGE_CLEAN..=PAGE_QUARANTINE => &self.parts[page - PAGE_CLEAN..=page - PAGE_CLEAN],
            _ => &[],
        }
    }

    /// Vero se tutti i dati della pagina sono dell'analisi in corso: solo allora si agisce.
    fn ready(&self, page: usize) -> bool {
        self.needs(page).iter().all(|p| *p == Part::Fresh)
    }

    /// Nessun dato, nemmeno vecchio, da mostrare nella pagina.
    fn blank(&self, page: usize) -> bool {
        let n = self.needs(page);
        !n.is_empty() && n.iter().all(|p| *p == Part::Missing)
    }

    fn mark_old(&mut self) {
        for p in &mut self.parts {
            if *p == Part::Fresh {
                *p = Part::Old;
            }
        }
    }
}

#[derive(Clone)]
struct Params {
    admin: bool,
    age_hours: u64,
    workers: usize,
    clean_opts: CleanOptions,
    orphan_opts: OrphanScanOptions,
}

/// Le cinque analisi sono indipendenti: girano in parallelo e ognuna consegna il
/// proprio risultato appena finisce, senza aspettare la piu' lenta.
fn scan_parts(p: &Params, emit: &(impl Fn(PartData) + Sync)) {
    thread::scope(|scope| {
        scope.spawn(|| emit(PartData::Quarantine(orphans::list_quarantine())));
        scope.spawn(|| {
            let r = cleaner::scan_all_with_opts(p.admin, p.age_hours, p.workers, &p.clean_opts);
            emit(PartData::Clean(Box::new(r)));
        });
        scope.spawn(|| {
            emit(PartData::Windows(WinInfo {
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
            }));
        });
        scope.spawn(|| emit(PartData::Sessions(sessions::scan_sessions())));
        scope.spawn(|| {
            emit(PartData::AppData(orphans::scan_orphans_with_opts(
                p.age_hours,
                p.workers,
                &p.orphan_opts,
            )));
        });
    });
}

/// Analisi completa bloccante, per catture e test.
fn scan_everything(p: &Params) -> Scans {
    let scans = std::sync::Mutex::new(Scans::empty());
    scan_parts(p, &|data| scans.lock().expect("analisi").apply(data));
    scans.into_inner().expect("analisi")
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
    // Gruppi inclusi in "Tutto in uno".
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

    /// Dopo ogni analisi tiene solo le scelte per elemento ancora valide.
    /// Le voci che richiedono amministratore, Docker o un profilo di Pulizia
    /// disco restano come le ha scelte l'utente (cosi' la preferenza non va
    /// persa): i piani le ignorano finche' non sono disponibili.
    fn reconcile(&mut self, s: &Scans) {
        let q: HashSet<&PathBuf> = s.appdata.questionable.iter().map(|q| &q.candidate.path).collect();
        if s.parts[P_APPDATA] == Part::Fresh {
            self.questionable.retain(|p| q.contains(p));
        }
        let k: HashSet<(String, String)> = s
            .quarantine
            .iter()
            .map(|i| (i.batch.clone(), i.rel_dir.clone()))
            .collect();
        if s.parts[P_QUARANTINE] == Part::Fresh {
            self.quarantine.retain(|key| k.contains(key));
        }
    }

    /// Applica le preferenze salvate sopra i valori predefiniti. Si ricordano
    /// solo scelte per categoria e i residui esclusi (scelta prudente): gli
    /// elementi "in forse" e quelli da eliminare dalla quarantena vanno sempre
    /// riscelti a mano.
    fn apply_prefs(&mut self, p: &Prefs) {
        for cat in CATS {
            p.read_bool(&format!("cat.{}", cat.key()), &mut self.cats[cat.idx()]);
        }
        for t in DEV_TARGETS {
            p.read_bool(&format!("dev.{}", t.key()), &mut self.clean_opts.dev_targets[t.idx()]);
        }
        p.read_bool("dev.sola_lettura", &mut self.clean_opts.unlock_readonly_devcache);
        for (key, value) in self.flags() {
            p.read_bool(key, value);
        }
        self.appdata_off = p.paths("residui_esclusi").into_iter().collect();
    }

    fn write_prefs(&mut self, p: &mut Prefs) {
        for cat in CATS {
            p.set_bool(&format!("cat.{}", cat.key()), self.cats[cat.idx()]);
        }
        for t in DEV_TARGETS {
            p.set_bool(&format!("dev.{}", t.key()), self.clean_opts.dev_targets[t.idx()]);
        }
        p.set_bool("dev.sola_lettura", self.clean_opts.unlock_readonly_devcache);
        for (key, value) in self.flags() {
            p.set_bool(key, *value);
        }
        p.set_paths("residui_esclusi", self.appdata_off.iter());
    }

    fn flags(&mut self) -> [(&'static str, &mut bool); 15] {
        [
            ("windows.shader", &mut self.shaders),
            ("windows.dump_sistema", &mut self.system_dumps),
            ("windows.sagerun", &mut self.sagerun),
            ("windows.autoclean", &mut self.autoclean),
            ("windows.delivery", &mut self.delivery),
            ("windows.dism", &mut self.dism),
            ("windows.docker", &mut self.docker),
            ("windows.cestino", &mut self.recycle),
            ("sessioni", &mut self.sessions),
            ("appdata.shim", &mut self.shims),
            ("tutto.pulizia", &mut self.inc_clean),
            ("tutto.windows", &mut self.inc_windows),
            ("tutto.sessioni", &mut self.inc_sessions),
            ("tutto.appdata", &mut self.inc_appdata),
            ("tutto.quarantena", &mut self.inc_purge),
        ]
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
            Step::Sessions(_) => tr("Sessioni AI concluse", "Completed AI sessions"),
            Step::AppData(_) => tr("Residui AppData in quarantena", "Quarantine AppData leftovers"),
            Step::Questionable(_) => tr("Elementi 'in forse' in quarantena", "Quarantine items for review"),
            Step::Shims => tr("Shim orfani in quarantena", "Quarantine orphaned shims"),
            Step::Clean { .. } => tr("Pulizia sicura dei file", "Safe file cleanup"),
            Step::Shaders => tr("Cache shader GPU", "GPU shader cache"),
            Step::SystemDumps => tr("Dump di sistema e WER", "System dumps and WER"),
            Step::SageRun => tr("Pulizia disco (profilo salvato)", "Disk Cleanup (saved profile)"),
            Step::AutoClean => tr("Residui degli aggiornamenti di Windows", "Windows Update leftovers"),
            Step::DeliveryOpt => tr("Cache Delivery Optimization", "Delivery Optimization cache"),
            Step::Dism => tr("DISM: pulizia component store", "DISM component store cleanup"),
            Step::Docker => "Docker system prune",
            Step::Recycle => tr("Svuotamento Cestino", "Empty Recycle Bin"),
            Step::Purge(_) => tr(
                "Eliminazione definitiva dalla quarantena",
                "Permanently delete from quarantine",
            ),
            Step::Restore(_) => tr("Ripristino dalla quarantena", "Restore from quarantine"),
            Step::CleanmgrGui => tr("Pulizia disco di Windows", "Windows Disk Cleanup"),
            Step::SageSet => tr("Configurazione profilo Pulizia disco", "Configure Disk Cleanup profile"),
        }
    }

    /// Vero per le azioni non annullabili.
    fn definitive(&self) -> bool {
        !matches!(
            self,
            Step::AppData(_) | Step::Questionable(_) | Step::Shims | Step::Restore(_) | Step::SageSet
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

fn plan_clean(s: &Scans, sel: &Sel, admin: bool) -> Vec<Planned> {
    let mut cats = sel.cats;
    if !admin {
        cats[Cat::Prefetch.idx()] = false;
    }
    let (bytes, files) = clean_estimate(&s.report, &cats, &sel.clean_opts);
    if files == 0 {
        return Vec::new();
    }
    let n = cats.iter().filter(|on| **on).count();
    vec![Planned {
        step: Step::Clean {
            cats,
            opts: sel.clean_opts.clone(),
        },
        line: ui_format!(
            "Pulizia sicura: {} in {} file ({})",
            "Safe cleanup: {} in {} files ({})",
            human(bytes),
            fmt_int(files),
            plural(n, tr("categoria", "category"), tr("categorie", "categories"))
        ),
        freed: bytes,
        moved: 0,
    }]
}

fn plan_windows(s: &Scans, sel: &Sel, admin: bool) -> Vec<Planned> {
    let w = &s.win;
    let mut out = Vec::new();
    let mut push = |step: Step, line: String, freed: u64| {
        out.push(Planned {
            step,
            line,
            freed,
            moved: 0,
        });
    };
    if sel.shaders && w.shader.files > 0 {
        push(
            Step::Shaders,
            ui_format!("Cache shader GPU: {}", "GPU shader cache: {}", human(w.shader.bytes)),
            w.shader.bytes,
        );
    }
    if sel.system_dumps && admin && w.system.files > 0 {
        push(
            Step::SystemDumps,
            ui_format!(
                "Dump di sistema e WER: {}",
                "System dumps and WER: {}",
                human(w.system.bytes)
            ),
            w.system.bytes,
        );
    }
    if sel.sagerun && w.sageset_handlers > 0 {
        push(
            Step::SageRun,
            tr(
                "Pulizia disco con il profilo salvato (sagerun:1)",
                "Disk Cleanup with saved profile (sagerun:1)",
            )
            .into(),
            0,
        );
    }
    if sel.autoclean {
        push(
            Step::AutoClean,
            tr(
                "Residui degli aggiornamenti di Windows (autoclean)",
                "Windows Update leftovers (autoclean)",
            )
            .into(),
            0,
        );
    }
    if sel.delivery && admin {
        push(
            Step::DeliveryOpt,
            tr("Cache Delivery Optimization", "Delivery Optimization cache").into(),
            0,
        );
    }
    if sel.dism && admin {
        push(
            Step::Dism,
            tr(
                "DISM StartComponentCleanup (senza /ResetBase)",
                "DISM StartComponentCleanup (without /ResetBase)",
            )
            .into(),
            0,
        );
    }
    if sel.docker && w.docker {
        push(
            Step::Docker,
            tr(
                "docker system prune --force (mai -a o --volumes)",
                "docker system prune --force (never -a or --volumes)",
            )
            .into(),
            0,
        );
    }
    if sel.recycle && w.recycle.items > 0 {
        push(
            Step::Recycle,
            ui_format!(
                "Svuota il Cestino: {} in {}",
                "Empty Recycle Bin: {} in {}",
                human(w.recycle.bytes),
                plural(
                    w.recycle.items as usize,
                    tr("elemento", "item"),
                    tr("elementi", "items")
                )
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
    let line = ui_format!(
        "Sessioni AI concluse: {} ({} in quarantena, {} dai database)",
        "Completed AI sessions: {} ({} to quarantine, {} from databases)",
        fmt_int(keys.len() as u64),
        fmt_int(files as u64),
        fmt_int((keys.len() - files) as u64)
    );
    vec![Planned {
        step: Step::Sessions(keys),
        line,
        freed: 0,
        moved: bytes,
    }]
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
            line: ui_format!(
                "Residui AppData in quarantena: {} ({})",
                "Quarantine AppData leftovers: {} ({})",
                plural(chosen.len(), tr("cartella", "folder"), tr("cartelle", "folders")),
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
            line: ui_format!(
                "Elementi 'in forse' in quarantena: {} ({})",
                "Quarantine items for review: {} ({})",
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
            line: ui_format!(
                "Shim orfani in quarantena: {}",
                "Quarantine orphaned shims: {}",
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
        line: ui_format!(
            "Elimina definitivamente dalla quarantena: {} ({})",
            "Permanently delete from quarantine: {} ({})",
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
        out.extend(plan_clean(s, sel, admin));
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
    Part(PartData),
    ScanDone,
    Progress {
        index: usize,
        total: usize,
        label: &'static str,
    },
    Done(Box<Outcome>),
}

#[derive(Default)]
struct Outcome {
    log: Vec<String>,
    freed: u64,
    moved: u64,
    failures: usize,
    /// E' stata eseguita la pulizia sicura: serve una nuova base per lo storico.
    cleaned: bool,
    /// Operazioni riuscite, per lo storico: con e senza byte noti.
    measured: Vec<&'static str>,
    unmeasured: Vec<&'static str>,
}

/// Registro del lavoro: righe per il riepilogo e conteggio dei problemi.
#[derive(Default)]
struct Log {
    lines: Vec<String>,
    failures: usize,
    measured: Vec<&'static str>,
    unmeasured: Vec<&'static str>,
}

impl Log {
    fn ok(&mut self, line: String) {
        self.lines.push(line);
    }
    /// Annota per lo storico un'operazione che ha avuto effetto.
    fn did(&mut self, happened: bool, label: &'static str) {
        if happened {
            self.measured.push(label);
        }
    }
    /// Esito di uno strumento esterno, che non dice quanto ha liberato.
    fn tool(&mut self, label: &'static str, code: i32, ok: bool) {
        if ok {
            self.ok(ui_format!(
                "{label}: terminato (codice {code})",
                "{label}: finished (code {code})"
            ));
            self.unmeasured.push(label);
        } else {
            self.fail(
                label,
                ui_format!("terminato con codice {code}", "finished with code {code}"),
            );
        }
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
    let cleaned = steps.iter().any(|s| matches!(s, Step::Clean { .. }));
    let mut log = Log::default();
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
                    log.did(!q.moved.is_empty(), label);
                    log.ok(ui_format!(
                        "Sessioni in quarantena: {} ({})",
                        "Sessions in quarantine: {} ({})",
                        q.moved.len(),
                        human(q.moved_bytes)
                    ));
                    for (what, why) in q.failed.iter().take(3) {
                        let why = detail(why);
                        log.fail(
                            label,
                            ui_format!("{what} non spostata: {why}", "Could not move {what}: {why}"),
                        );
                    }
                }
                if r.opencode_deleted + r.opencode_failed > 0 {
                    log.ok(ui_format!(
                        "OpenCode: {} eliminate, {} non riuscite",
                        "OpenCode: {} deleted, {} failed",
                        r.opencode_deleted,
                        r.opencode_failed
                    ));
                    log.failures += r.opencode_failed;
                }
                if r.lumen_deleted + r.lumen_failed > 0 {
                    log.ok(ui_format!(
                        "Lumen: {} eliminate, {} non riuscite",
                        "Lumen: {} deleted, {} failed",
                        r.lumen_deleted,
                        r.lumen_failed
                    ));
                    log.failures += r.lumen_failed;
                }
                if r.opencode_deleted + r.lumen_deleted > 0 {
                    log.unmeasured.push(tr(
                        "Sessioni AI rimosse dai database",
                        "AI sessions removed from databases",
                    ));
                }
                if r.skipped > 0 {
                    log.ok(ui_format!(
                        "Sessioni non più idonee al ricontrollo: {}",
                        "Sessions no longer eligible after recheck: {}",
                        r.skipped
                    ));
                }
                log.lines.extend(r.notes.iter().map(|note| detail(note)));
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
                log.did(!r.moved.is_empty(), label);
                log.ok(ui_format!(
                    "Residui AppData in quarantena: {} di {} ({})",
                    "AppData leftovers quarantined: {} of {} ({})",
                    r.moved.len(),
                    paths.len(),
                    human(r.moved_bytes)
                ));
                for (what, why) in r.failed.iter().take(3) {
                    log.fail(label, format!("{}: {}", i18n::label(what), detail(why)));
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
                log.did(!r.moved.is_empty(), label);
                log.ok(ui_format!(
                    "'In forse' in quarantena: {} di {} ({})",
                    "Items for review quarantined: {} of {} ({})",
                    r.moved.len(),
                    paths.len(),
                    human(r.moved_bytes)
                ));
                for (what, why) in r.failed.iter().take(3) {
                    log.fail(label, format!("{}: {}", i18n::label(what), detail(why)));
                }
            }
            Step::Shims => {
                let fresh = orphans::scan_orphans_with_opts(p.age_hours, p.workers, &p.orphan_opts);
                let r = orphans::quarantine_shims(&fresh.orphan_shims);
                moved += r.moved_bytes;
                log.did(!r.moved.is_empty(), label);
                log.ok(ui_format!(
                    "Shim orfani in quarantena: {} ({})",
                    "Orphaned shims quarantined: {} ({})",
                    r.moved.len(),
                    human(r.moved_bytes)
                ));
                for (what, why) in r.failed.iter().take(3) {
                    log.fail(label, format!("{}: {}", i18n::label(what), detail(why)));
                }
            }
            Step::Clean { cats, opts } => {
                let r = cleaner::clean_cats_with_opts(&cats, p.admin, p.age_hours, p.workers, &opts);
                let t = cleaner::clean_totals(&r.cats, &cats);
                freed += t.deleted_bytes;
                log.did(t.deleted_files + t.deleted_dirs > 0, label);
                log.ok(ui_format!(
                    "Pulizia sicura: {} eliminati in {} file; saltati {} in uso, {} in sola lettura",
                    "Safe cleanup: {} deleted in {} files, {} busy and {} read-only skipped",
                    human(t.deleted_bytes),
                    fmt_int(t.deleted_files),
                    fmt_int(t.skipped_locked),
                    fmt_int(t.skipped_readonly)
                ));
                if t.errors > 0 {
                    log.fail(label, ui_format!("{} errori", "{} errors", fmt_int(t.errors)));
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
                log.did(r.files > 0, label);
                log.ok(ui_format!(
                    "{label}: {} eliminati in {} file",
                    "{label}: {} deleted in {} files",
                    human(r.bytes),
                    fmt_int(r.files)
                ));
                if r.errors > 0 {
                    log.fail(label, ui_format!("{} errori", "{} errors", fmt_int(r.errors)));
                }
            }
            Step::Recycle => {
                let before = win::recycle_bin_info();
                match win::empty_recycle_bin() {
                    Ok(()) => {
                        freed += before.bytes;
                        log.did(before.items > 0, label);
                        log.ok(ui_format!(
                            "Cestino svuotato: {}",
                            "Recycle Bin emptied: {}",
                            human(before.bytes)
                        ));
                    }
                    Err(hr) => log.fail(
                        label,
                        ui_format!("non riuscito (HRESULT 0x{hr:08X})", "failed (HRESULT 0x{hr:08X})"),
                    ),
                }
            }
            Step::CleanmgrGui | Step::SageSet => {
                // Finestre di Windows: Tergo non sa cosa e' stato scelto, quindi non
                // le conta tra le pulizie.
                let r = if matches!(step, Step::CleanmgrGui) {
                    diskcleanup::launch_cleanmgr()
                } else {
                    diskcleanup::launch_cleanmgr_sageset(1)
                };
                match r {
                    Ok(code) => log.ok(ui_format!(
                        "{label}: finestra chiusa (codice {code})",
                        "{label}: window closed (code {code})"
                    )),
                    Err(e) => log.fail(label, detail(&e)),
                }
            }
            Step::SageRun | Step::AutoClean | Step::DeliveryOpt | Step::Docker => {
                let r = match step {
                    Step::SageRun => diskcleanup::launch_cleanmgr_sagerun(1),
                    Step::AutoClean => diskcleanup::launch_cleanmgr_autoclean(),
                    Step::DeliveryOpt => diskcleanup::clean_delivery_optimization(),
                    _ => diskcleanup::docker_system_prune(),
                };
                match r {
                    Ok(code) => log.tool(label, code, code == 0),
                    Err(e) => log.fail(label, detail(&e)),
                }
            }
            Step::Dism => match diskcleanup::dism_analyze().and_then(|_| diskcleanup::dism_start_cleanup()) {
                // 3010: riuscita, serve un riavvio.
                Ok(code) => log.tool(label, code, matches!(code, 0 | 3010)),
                Err(e) => log.fail(label, detail(&e)),
            },
            Step::Purge(items) => {
                let r = orphans::purge_items(&items);
                freed += r.bytes;
                log.did(r.bytes > 0 || !r.done.is_empty(), label);
                log.ok(ui_format!(
                    "Quarantena: {} eliminati definitivamente ({})",
                    "Quarantine: {} permanently deleted ({})",
                    r.done.len(),
                    human(r.bytes)
                ));
                for (what, why) in r.failed.iter().take(3) {
                    log.fail(label, format!("{}: {}", i18n::label(what), detail(why)));
                }
            }
            Step::Restore(items) => {
                let r = orphans::restore_items(&items);
                log.ok(ui_format!(
                    "Ripristinati: {} ({})",
                    "Restored: {} ({})",
                    r.done.len(),
                    human(r.bytes)
                ));
                for (what, why) in r.failed.iter().take(3) {
                    log.fail(label, format!("{}: {}", i18n::label(what), detail(why)));
                }
            }
        }
    }
    // L'analisi aggiornata parte subito dopo, a parti: il riepilogo non aspetta.
    let outcome = Outcome {
        log: log.lines,
        freed,
        moved,
        failures: log.failures,
        cleaned,
        measured: log.measured,
        unmeasured: log.unmeasured,
    };
    send(&tx, &waker, Msg::Done(Box::new(outcome)));
}

// ---------------------------------------------------------------------------
// Stato dell'app
// ---------------------------------------------------------------------------

enum Busy {
    Idle,
    Scanning,
    Running {
        index: usize,
        total: usize,
        label: &'static str,
    },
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
    ResetPrefs,
    Tour,
    Space,
    Open(PathBuf),
    Snooze,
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
    scans: Scans,
    /// Data dell'analisi salvata, finche' la si mostra al posto di quella nuova.
    cached_at: Option<String>,
    history: History,
    history_error: Option<String>,
    /// Alla prossima analisi delle cache si salva la base di confronto.
    base_due: bool,
    /// Istante (`now`) fino al quale non riproporre lo svuotamento della quarantena.
    snooze_until: i64,
    space: Option<Vec<SpaceItem>>,
    space_rx: Option<Receiver<Vec<SpaceItem>>>,
    busy: Busy,
    rx: Option<Receiver<Msg>>,
    want_scan: bool,
    pending: Option<Pending>,
    confirm_open: bool,
    outcome: Option<Outcome>,
    outcome_open: bool,
    /// Preferenze lette all'avvio (anche voci sconosciute, conservate al salvataggio).
    prefs: Prefs,
    /// Ultimo testo scritto su disco: si riscrive solo quando cambia qualcosa.
    saved_prefs: String,
    /// Falso nelle catture headless: nessuna scrittura su disco.
    persist: bool,
    tour_step: usize,
    tour_open: bool,
    tour_done: bool,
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
    fn new(page: usize, prefs: Prefs, persist: bool) -> Self {
        i18n::set_english(i18n::preference(prefs.get("language")));
        let profile = win::build_profile();
        let mut sel = Sel::new(profile.admin);
        sel.apply_prefs(&prefs);
        let age_idx = prefs
            .get("eta_ore")
            .and_then(|v| v.parse::<u64>().ok())
            .and_then(|h| AGES.iter().position(|a| *a == h))
            .unwrap_or(DEFAULT_AGE_IDX);
        let mut orphan_opts = OrphanScanOptions::default();
        prefs.read_bool("appdata.in_forse_recenti", &mut orphan_opts.include_recent_questionable);
        let snooze_until = prefs
            .get("quarantena_rimandata_al")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        // La 1.7.0 salvava il numero del giorno invece dei secondi.
        let snooze_until = if snooze_until < 1_000_000 {
            snooze_until * history::DAY
        } else {
            snooze_until
        };
        let mut tour_done = false;
        prefs.read_bool("tour_visto", &mut tour_done);
        let mut app = TergoGui {
            logo: None,
            profile,
            dark: system_dark(),
            page,
            age_idx,
            sel,
            orphan_opts,
            scans: Scans::empty(),
            cached_at: None,
            history: History::load(),
            history_error: None,
            base_due: false,
            snooze_until,
            space: None,
            space_rx: None,
            busy: Busy::Idle,
            rx: None,
            want_scan: true,
            pending: None,
            confirm_open: false,
            outcome: None,
            outcome_open: false,
            prefs,
            saved_prefs: String::new(),
            persist,
            tour_step: 0,
            tour_open: !tour_done,
            tour_done,
        };
        app.saved_prefs = app.prefs_text();
        if persist {
            if let Some((scans, stamp)) = cache::load(&app.params()) {
                app.scans = scans;
                app.cached_at = Some(stamp);
            }
        }
        app
    }

    fn prefs_text(&mut self) -> String {
        let mut p = self.prefs.clone();
        p.set("language", if english() { "en" } else { "it" });
        self.sel.write_prefs(&mut p);
        p.set("eta_ore", AGES[self.age_idx].to_string());
        p.set_bool("appdata.in_forse_recenti", self.orphan_opts.include_recent_questionable);
        p.set("quarantena_rimandata_al", self.snooze_until.to_string());
        p.set_bool("tour_visto", self.tour_done);
        p.to_text()
    }

    /// Salva le scelte appena cambiano: alla prossima apertura sono gia' pronte.
    fn save_prefs(&mut self, ctx: &mut Context) {
        if !self.persist {
            return;
        }
        let text = self.prefs_text();
        if text == self.saved_prefs {
            return;
        }
        match Prefs::save_text(&text) {
            Ok(()) => self.saved_prefs = text,
            Err(e) => {
                // Un solo avviso: si riprova al prossimo cambiamento.
                self.saved_prefs = text;
                ctx.toast(
                    Some(Icon::Warning),
                    ui_format!("Preferenze non salvate: {e}", "Could not save preferences: {e}"),
                );
            }
        }
    }

    /// Torna alle scelte predefinite (prudenti) e rianalizza se cambia la soglia.
    fn reset_prefs(&mut self, ctx: &mut Context) {
        let rescan = self.age_idx != DEFAULT_AGE_IDX || self.orphan_opts.include_recent_questionable;
        let quarantine = std::mem::take(&mut self.sel.quarantine);
        self.sel = Sel::new(self.profile.admin);
        self.sel.quarantine = quarantine;
        self.age_idx = DEFAULT_AGE_IDX;
        self.orphan_opts.include_recent_questionable = false;
        if rescan {
            self.start_scan(ctx);
        }
        ctx.toast(
            Some(Icon::Check),
            tr("Scelte predefinite ripristinate", "Default choices restored").to_string(),
        );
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
        self.scans.mark_old();
        thread::spawn(move || {
            // `Sender` e' condivisibile tra i thread dell'analisi.
            scan_parts(&p, &|data| send(&tx, &waker, Msg::Part(data)));
            send(&tx, &waker, Msg::ScanDone);
        });
    }

    /// Dimensioni delle cartelle: su richiesta, indipendente dall'analisi.
    fn start_space(&mut self, ctx: &Context) {
        if self.space_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let waker = ctx.waker();
        let (admin, workers) = (self.profile.admin, self.profile.workers);
        self.space_rx = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(space::scan_space(admin, workers, 40, 50 << 20));
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn start_steps(&mut self, ctx: &Context, steps: Vec<Step>) {
        // Durante l'analisi si puo' gia' agire sulle parti pronte: ogni passo ricontrolla
        // da solo cio' che tocca e i risultati residui dell'analisi vengono scartati.
        if matches!(self.busy, Busy::Running { .. }) || steps.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let waker = ctx.waker();
        let p = self.params();
        self.rx = Some(rx);
        self.busy = Busy::Running {
            index: 0,
            total: steps.len(),
            label: steps[0].label(),
        };
        thread::spawn(move || run_steps(steps, p, tx, waker));
    }

    fn poll(&mut self) {
        if let Some(rx) = &self.space_rx {
            match rx.try_recv() {
                Ok(items) => {
                    self.space = Some(items);
                    self.space_rx = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.space.get_or_insert_with(Vec::new);
                    self.space_rx = None;
                }
            }
        }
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
                Msg::Part(data) => {
                    self.scans.apply(data);
                    self.sel.reconcile(&self.scans);
                    if self.base_due && self.scans.parts[P_CLEAN] == Part::Fresh {
                        self.base_due = false;
                        let r =
                            self.history
                                .set_base(&win::local_timestamp_compact(), &self.scans.report, self.persist);
                        self.history_error = self.history_error.take().or(r.err());
                    }
                }
                Msg::ScanDone => {
                    self.busy = Busy::Idle;
                    self.rx = None;
                    self.cached_at = None;
                    if self.persist {
                        cache::save(&self.scans, &self.params(), &win::local_timestamp_compact());
                    }
                }
                Msg::Progress { index, total, label } => {
                    self.busy = Busy::Running { index, total, label };
                }
                Msg::Done(outcome) => {
                    let r = self
                        .history
                        .add_run(&win::local_timestamp_compact(), &outcome, self.persist);
                    self.history_error = r.err();
                    self.base_due |= outcome.cleaned;
                    self.outcome = Some(*outcome);
                    self.outcome_open = true;
                    self.busy = Busy::Idle;
                    self.rx = None;
                    self.scans.mark_old();
                    self.want_scan = true;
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
            Act::ResetPrefs => self.reset_prefs(ctx),
            Act::Space => self.start_space(ctx),
            Act::Open(path) => {
                if let Err(code) = win::open_shell_uri(&path.to_string_lossy()) {
                    ctx.toast(
                        Some(Icon::Warning),
                        ui_format!(
                            "Cartella non aperta (codice {code})",
                            "Could not open folder (code {code})"
                        ),
                    );
                }
            }
            Act::Snooze => {
                self.snooze_until = now() + QUARANTINE_DAYS * history::DAY + 3600;
                ctx.toast(
                    Some(Icon::Check),
                    tr("Te lo richiedo tra 30 giorni", "I’ll ask again in 30 days").to_string(),
                );
            }
            Act::Tour => {
                self.tour_step = 0;
                self.tour_open = true;
                self.page = tour()[0].page;
                ctx.request_relayout();
            }
            Act::Confirm(p) => {
                self.pending = Some(p);
                self.confirm_open = true;
            }
            Act::Elevate => match win::relaunch_elevated_with(&format!("--tab={}", PAGE_KEYS[self.page])) {
                Ok(()) => ctx.host_commands.push(HostCommand::Close),
                Err(code) => ctx.toast(
                    Some(Icon::Warning),
                    ui_format!(
                        "Elevazione annullata o non riuscita (codice {code})",
                        "Elevation cancelled or failed (code {code})"
                    ),
                ),
            },
            Act::OpenStorageSense => {
                if let Err(e) = diskcleanup::open_storage_sense_settings() {
                    ctx.toast(Some(Icon::Warning), detail(&e));
                }
            }
            Act::OpenStorage => {
                if let Err(e) = diskcleanup::open_storage_settings() {
                    ctx.toast(Some(Icon::Warning), detail(&e));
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

/// Accorcia `text` con un'ellissi finche' sta in `max_width` punti.
fn fit_text(ui: &mut Ui, text: &str, max_width: f32) -> String {
    let style = TextStyle::new(ui.ctx.theme.body_size);
    let full = ui.layout_text(text, &style).size.x;
    if full <= max_width {
        return text.to_string();
    }
    let count = text.chars().count();
    let mut n = ((count as f32 * max_width / full) as usize + 2).min(count);
    loop {
        let short = clip(text, n);
        if n <= 4 || ui.layout_text(&short, &style).size.x <= max_width {
            return short;
        }
        n -= 1;
    }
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
            // Il titolo cede spazio a dettaglio e interruttore: mai fuori dalla scheda.
            let detail_w = if detail.is_empty() {
                0.0
            } else {
                let style = TextStyle::new(ui.ctx.theme.body_size);
                ui.layout_text(detail, &style).size.x + ui.spacing
            };
            let icon_w = if icon.is_some() { 40.0 } else { 0.0 };
            let max = (ui.available_width() - detail_w - icon_w - 84.0).max(60.0);
            let title = fit_text(ui, title, max);
            let mut row = SettingsRow::new(&title);
            if let Some((i, c)) = icon {
                row = row.icon(i, c);
            }
            let mut changed = false;
            // Una voce non disponibile appare spenta, ma la scelta salvata resta.
            let mut off = false;
            let target = if enabled { on } else { &mut off };
            row.show(ui, |ui| {
                if !detail.is_empty() {
                    ui.secondary(detail);
                }
                changed = ui.add(Toggle::new(target)).changed();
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

fn language_switch(ui: &mut Ui, full: bool) {
    let mut language = usize::from(english());
    let names = if full { ["Italiano", "English"] } else { ["IT", "EN"] };
    if ui
        .add(Segmented::new(&mut language, &names).width(if full { 184.0 } else { 82.0 }))
        .changed()
    {
        i18n::set_english(language == 1);
        ui.ctx.request_relayout();
    }
}

fn spinner_page(ui: &mut Ui) {
    ui.space(40.0);
    ui.align = Align::Center;
    ui.add(Spinner::new().size(28.0));
    ui.secondary(tr(
        "Analisi in sola lettura di file, Windows, sessioni AI e AppData…",
        "Scanning files, Windows, AI sessions and AppData in read-only mode…",
    ));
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
        summary.push(ui_format!("{} liberati subito", "{} freed immediately", human(freed)));
    }
    if moved > 0 {
        summary.push(ui_format!(
            "{} in quarantena reversibile",
            "{} in recoverable quarantine",
            human(moved)
        ));
    }
    if !summary.is_empty() {
        lines.insert(0, ui_format!("Stima: {}.", "Estimate: {}.", summary.join(" · ")));
    }
    let note = match (destructive, reversible) {
        (true, true) => tr("Le voci in quarantena restano recuperabili dalla scheda Quarantena; le altre sono definitive. File recenti, in uso o in sola lettura vengono sempre saltati.", "Recover quarantined items from the Quarantine tab. Other deletions are permanent. Recent, busy and read-only files are skipped by default."),
        (true, false) => tr("Operazione definitiva. File recenti, in uso o in sola lettura vengono sempre saltati.", "Permanent action. Recent, busy and read-only files are skipped by default."),
        _ => tr("Gli elementi vengono spostati in quarantena: potrai ripristinarli quando vuoi.", "Items will move to quarantine. You can restore them later."),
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
    scanning: bool,
    /// Elementi scaduti da proporre (vuoto se rimandati).
    expired: &'a [QuarantineItem],
    act: &'a mut Act,
}

fn page_all(ui: &mut Ui, c: PageCtx) {
    let PageCtx {
        s,
        sel,
        admin,
        act,
        scanning,
        expired,
    } = c;
    page_title(
        ui,
        tr("Tutto in uno", "All in one"),
        tr(
            "Scegli cosa includere: Tergo esegue tutto in un colpo solo, dopo una sola conferma.",
            "Choose what to include. Review all the steps together before you confirm.",
        ),
    );
    let plan = plan_all(s, sel, admin);
    let (freed, moved) = totals(&plan);

    ui.card(|ui| {
        let tc = ui.surface.text_color();
        if plan.is_empty() && !s.ready(PAGE_ALL) {
            ui.horizontal(|ui| {
                ui.add(Spinner::new().size(26.0));
                ui.styled_text(tr("Analisi in corso…", "Scanning…"), TextStyle::new(28.0).weight(Weight::Bold), tc);
            });
            ui.secondary(tr("I gruppi si riempiono qui sotto appena sono pronti.", "Each group appears below as its results come in."));
            return;
        }
        if plan.is_empty() {
            ui.horizontal(|ui| {
                let r = ui.allocate(vec2(34.0, 34.0));
                ui.painter().icon(r.center(), 30.0, Icon::Check, Color::GREEN);
                ui.styled_text(tr("Tutto in ordine", "All clear"), TextStyle::new(28.0).weight(Weight::Bold), tc);
            });
            ui.secondary(tr("Con le scelte attuali non c'è nulla da liberare. Attiva altre voci nelle schede o rianalizza più avanti.", "Nothing to clean with these settings. Select more items or scan again later."));
            return;
        }
        ui.caption(tr("SPAZIO STIMATO", "ESTIMATED SPACE"));
        ui.styled_text(&human(freed + moved), TextStyle::new(44.0).weight(Weight::Bold), tc);
        let detail = if moved > 0 {
            ui_format!("{} liberati subito · {} in quarantena reversibile · {}", "{} freed immediately · {} in recoverable quarantine · {}",
                human(freed),
                human(moved),
                plural(plan.len(), tr("azione", "action"), tr("azioni", "actions"))
            )
        } else {
            ui_format!("{} liberati subito · {}", "{} freed immediately · {}", human(freed), plural(plan.len(), tr("azione", "action"), tr("azioni", "actions")))
        };
        ui.secondary(&detail);
    });

    let clean = plan_clean(s, sel, admin);
    let windows = plan_windows(s, sel, admin);
    let sessions = plan_sessions(s, sel);
    let appdata = plan_appdata(s, sel);
    let purge = plan_purge(s, sel);
    let summary = |p: &[Planned], empty: &str| -> String {
        if p.is_empty() {
            return empty.to_string();
        }
        let (f, m) = totals(p);
        let n = plural(p.len(), tr("azione", "action"), tr("azioni", "actions"));
        match (f, m) {
            (0, 0) => n,
            (f, 0) => format!("{n} · {}", human(f)),
            (_, m) => format!("{n} · {}", human(f + m)),
        }
    };
    expiry_card(ui, expired, act);
    let sessions_empty = if sel.sessions {
        tr("nessuna sessione conclusa", "no completed sessions")
    } else {
        tr("spenta nella scheda", "disabled in tab")
    };
    let purge_empty = if s.quarantine.is_empty() {
        tr("quarantena vuota", "quarantine empty")
    } else {
        tr("nessun elemento scelto", "nothing selected")
    };
    let groups: [(usize, Icon, Color, &str, String); 5] = [
        (
            PAGE_CLEAN,
            Icon::Trash,
            Color::BLUE,
            tr("Pulizia sicura", "Safe cleanup"),
            summary(&clean, tr("niente da pulire", "nothing to clean")),
        ),
        (
            PAGE_WINDOWS,
            Icon::Window,
            Color::INDIGO,
            "Windows",
            summary(&windows, tr("niente da fare ora", "nothing to do")),
        ),
        (
            PAGE_SESSIONS,
            Icon::Keyboard,
            Color::PURPLE,
            tr("Sessioni AI", "AI sessions"),
            summary(&sessions, sessions_empty),
        ),
        (
            PAGE_APPDATA,
            Icon::Folder,
            Color::ORANGE,
            tr("Residui AppData", "AppData leftovers"),
            summary(&appdata, tr("nessun residuo", "no leftovers")),
        ),
        (
            PAGE_QUARANTINE,
            Icon::Layers,
            Color::RED,
            tr("Svuota quarantena", "Empty quarantine"),
            summary(&purge, purge_empty),
        ),
    ];
    let groups = groups.map(|(page, icon, color, title, detail)| {
        // Nessun dato: attesa. Dato vecchio: si vede, ma e' segnato come in aggiornamento.
        let detail = match s.parts[page - PAGE_CLEAN] {
            Part::Missing => tr("analisi…", "scanning…").to_string(),
            Part::Old => ui_format!("{detail} · aggiorno…", "{detail} · updating…"),
            Part::Fresh => detail,
        };
        (page, icon, color, title, detail)
    });
    section(ui, tr("Cosa verrà fatto", "Planned actions"), |ui| {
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
                    if ui.add(Button::new(tr("Modifica", "Edit")).plain().small()).clicked() {
                        *act = Act::Goto(*page);
                    }
                    ui.add(Toggle::new(on));
                });
            });
        }
    });
    note(
        ui,
        tr("Di default sono incluse solo le voci sicure o reversibili. Cestino, sessioni AI, DISM, Docker e l'eliminazione definitiva dalla quarantena vanno attivati nella loro scheda.", "Only safe or reversible options are selected by default. Enable the Recycle Bin, AI sessions, DISM, Docker and permanent deletion from quarantine in their tabs."),
    );
    if !admin {
        ui.card(|ui| {
            ui.strong(tr(
                "Alcune voci richiedono l'amministratore",
                "Some items require administrator rights",
            ));
            ui.secondary(tr(
                "Dump di sistema, Delivery Optimization, DISM e Prefetch sono disponibili riavviando Tergo con UAC.",
                "Restart Tergo as administrator to access system dumps, Delivery Optimization, DISM and Prefetch.",
            ));
            if ui
                .add(Button::new(tr("Riavvia come amministratore", "Restart as administrator")).icon(Icon::User))
                .clicked()
            {
                *act = Act::Elevate;
            }
        });
    }
    section(ui, tr("Preferenze", "Preferences"), |ui| {
        ui.secondary(tr("Tergo ricorda le voci che attivi o spegni in ogni scheda. Gli elementi \"in forse\" e quelli da eliminare dalla quarantena vanno sempre scelti di nuovo.", "Tergo remembers the switches on each tab. Always reselect items for review and items to delete from quarantine."));
        ui.horizontal(|ui| {
            ui.add_enabled(!scanning, |ui| {
                if ui
                    .add(Button::new(tr("Ripristina predefinite", "Restore defaults")).icon(Icon::Backward))
                    .clicked()
                {
                    *act = Act::ResetPrefs;
                }
            });
            if ui
                .add(Button::new(tr("Rivedi il tour", "Replay tour")).icon(Icon::Info))
                .clicked()
            {
                *act = Act::Tour;
            }
        });
    });
}

fn page_clean(ui: &mut Ui, c: PageCtx, age_idx: &mut usize) {
    let PageCtx {
        s,
        sel,
        admin,
        act,
        scanning,
        ..
    } = c;
    page_title(
        ui,
        tr("Pulizia sicura", "Safe cleanup"),
        tr("File temporanei e cache rigenerabili. File recenti, in uso o in sola lettura restano intatti.", "Temporary files and caches that can be rebuilt. Recent, busy and read-only files are protected by default."),
    );
    ui.horizontal(|ui| {
        ui.secondary(tr("Tocca solo file più vecchi di", "Only clean files older than"));
        // Cambiare soglia rilancia l'analisi: si aspetta che finisca quella in corso.
        ui.add_enabled(!scanning, |ui| {
            if ui.add(Segmented::new(age_idx, &age_labels()).fit()).changed() {
                *act = Act::Rescan;
            }
        });
    });
    ui.space(4.0);
    let r = &s.report;
    section(ui, tr("Categorie", "Categories"), |ui| {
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
                tr("richiede amministratore", "requires administrator rights").to_string()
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
                label(cat.title()),
                &detail,
                &mut sel.cats[cat.idx()],
                !needs_admin,
            );
        }
    });

    if sel.cats[Cat::DevCache.idx()] {
        section(ui, tr("Cache sviluppatore", "Developer caches"), |ui| {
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
                    label(target.label()),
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
                tr("Includi file in sola lettura", "Include read-only files"),
                &format!(
                    "{} · {}",
                    human(ro_b),
                    plural(ro_f as usize, "file", tr("file", "files"))
                ),
                &mut sel.clean_opts.unlock_readonly_devcache,
                true,
            );
        });
        note(ui, tr("Le voci extra (Cargo, NuGet globali, Playwright, Gradle…) si riscaricano quando servono. Mai toccati: Cargo src/bin, store pnpm, Maven, volumi Docker.", "Extra caches (Cargo, global NuGet, Playwright, Gradle…) download again when needed. Tergo leaves Cargo src/bin, the pnpm store, Maven and Docker volumes alone."));
    }

    ui.collapsing(tr("Perché alcuni file restano", "Why some files stay"), |ui| {
        for cat in CATS {
            let sc = &r.cats[cat.idx()];
            if sc.protected_files + sc.readonly_files == 0 {
                continue;
            }
            ui.label(&ui_format!(
                "{}: {} più recenti della soglia ({}), {} in sola lettura",
                "{}: {} newer than the limit ({}), {} read-only",
                label(cat.title()),
                fmt_int(sc.protected_files),
                human(sc.protected_bytes),
                fmt_int(sc.readonly_files)
            ));
        }
        for root in &r.skipped_roots {
            ui.secondary(&format!("{} — {}", label(&root.label), i18n::detail(&root.reason)));
        }
    });
}

fn page_windows(ui: &mut Ui, c: PageCtx) {
    let PageCtx { s, sel, admin, act, .. } = c;
    let w = &s.win;
    page_title(
        ui,
        "Windows",
        tr(
            "Strumenti ufficiali Microsoft: Tergo li avvia, non tocca mai registro, servizi o WinSxS a mano.",
            "Tergo runs Microsoft tools without directly changing the registry, services or WinSxS.",
        ),
    );
    section(ui, tr("Sensore memoria", "Storage Sense"), |ui| {
        let state = match w.storage_sense {
            Some(true) => tr("Attivo", "On"),
            Some(false) => tr("Spento", "Off"),
            None => tr("Non disponibile", "Unavailable"),
        };
        info_row(
            ui,
            Some((Icon::Sun, Color::GREEN)),
            tr("Pulizia automatica di Windows", "Automatic Windows cleanup"),
            state,
        );
        note(
            ui,
            if w.storage_sense == Some(true) {
                tr(
                    "Windows pulisce da solo temporanei e Cestino secondo le regole scelte in Impostazioni.",
                    "Windows cleans temporary files and the Recycle Bin according to the rules in Settings.",
                )
            } else {
                tr("Windows non offre un comando pubblico per avviarlo subito: attivalo in Impostazioni e pulirà temporanei e Cestino da solo.", "Windows has no public command to run this now. Enable it in Settings to clean temporary files and the Recycle Bin automatically.")
            },
        );
        ui.space(2.0);
        ui.horizontal(|ui| {
            if ui
                .add(Button::new(tr("Apri Sensore memoria", "Open Storage Sense")).icon(Icon::Gear))
                .clicked()
            {
                *act = Act::OpenStorageSense;
            }
            if ui
                .add(Button::new(tr("Archiviazione", "Storage")).icon(Icon::Grid))
                .clicked()
            {
                *act = Act::OpenStorage;
            }
        });
    });

    section(ui, tr("Pulizia disco di Windows", "Windows Disk Cleanup"), |ui| {
        let profile = if w.sageset_handlers > 0 {
            ui_format!("{} voci", "{} items", w.sageset_handlers)
        } else {
            tr("non configurato", "not configured").to_string()
        };
        toggle_row(
            ui,
            "sagerun",
            Some((Icon::Sliders, Color::BLUE)),
            tr("Esegui il profilo salvato", "Run saved profile"),
            &profile,
            &mut sel.sagerun,
            w.sageset_handlers > 0,
        );
        ui.separator();
        toggle_row(
            ui,
            "autoclean",
            Some((Icon::Download, Color::TEAL)),
            tr("Residui degli aggiornamenti", "Update leftovers"),
            "cleanmgr /autoclean",
            &mut sel.autoclean,
            true,
        );
        ui.space(4.0);
        ui.horizontal(|ui| {
            if ui.add(Button::new(tr("Apri Pulizia disco", "Open Disk Cleanup")).icon(Icon::Window)).clicked() {
                *act = Act::Confirm(Pending {
                    title: tr("Aprire Pulizia disco di Windows?", "Open Windows Disk Cleanup?").into(),
                    lines: vec![tr("Si apre la finestra ufficiale Microsoft (cleanmgr /d).", "This opens Microsoft Disk Cleanup (cleanmgr /d).").into()],
                    note: tr("Il pulsante 'Pulisci file di sistema' della finestra chiede UAC da solo.", "The Clean up system files button requests administrator rights.").into(),
                    confirm: tr("Apri", "Open").into(),
                    destructive: false,
                    steps: vec![Step::CleanmgrGui],
                });
            }
            if ui.add(Button::new(tr("Configura profilo", "Configure profile")).icon(Icon::Sliders)).clicked() {
                *act = Act::Confirm(Pending {
                    title: tr("Configurare il profilo di Pulizia disco?", "Configure Disk Cleanup profile?").into(),
                    lines: vec![tr("Scegli una volta le caselle (cleanmgr /sageset:1); poi Tergo potrà ripeterle in silenzio.", "Select the checkboxes once (cleanmgr /sageset:1). Tergo can then repeat those actions silently.").into()],
                    note: tr("Le scelte vengono salvate da Windows, non da Tergo.", "Windows saves these choices.").into(),
                    confirm: tr("Configura", "Configure").into(),
                    destructive: false,
                    steps: vec![Step::SageSet],
                });
            }
        });
    });

    section(ui, tr("Altre pulizie", "More cleanup options"), |ui| {
        toggle_row(
            ui,
            "shaders",
            Some((Icon::Palette, Color::PURPLE)),
            tr("Cache shader GPU", "GPU shader cache"),
            &human(w.shader.bytes),
            &mut sel.shaders,
            true,
        );
        ui.separator();
        let need = tr("richiede amministratore", "requires administrator rights");
        toggle_row(
            ui,
            "sysdumps",
            Some((Icon::Warning, Color::ORANGE)),
            tr("Dump di sistema e WER", "System dumps and WER"),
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
            if admin {
                tr("cache di Windows Update", "Windows Update cache")
            } else {
                need
            },
            &mut sel.delivery,
            admin,
        );
        ui.separator();
        toggle_row(
            ui,
            "dism",
            Some((Icon::Layers, Color::INDIGO)),
            "DISM component store",
            if admin {
                tr("può richiedere minuti", "may take a few minutes")
            } else {
                need
            },
            &mut sel.dism,
            admin,
        );
        ui.separator();
        toggle_row(
            ui,
            "docker",
            Some((Icon::Grid, Color::TEAL)),
            "Docker prune",
            if w.docker {
                tr("senza -a e --volumes", "without -a or --volumes")
            } else {
                tr("non attivo", "inactive")
            },
            &mut sel.docker,
            w.docker,
        );
        ui.separator();
        toggle_row(
            ui,
            "recycle",
            Some((Icon::Trash, Color::RED)),
            tr("Svuota il Cestino", "Empty Recycle Bin"),
            &if w.recycle.items > 0 {
                human(w.recycle.bytes)
            } else {
                tr("vuoto", "empty").into()
            },
            &mut sel.recycle,
            w.recycle.items > 0,
        );
    });
    if !admin {
        note(ui, tr("Le voci disattivate richiedono l'amministratore: le tue scelte restano salvate e tornano attive dopo il riavvio con UAC.", "Disabled items require administrator rights. Tergo remembers your choices and enables them again when you restart as administrator."));
        if ui
            .add(Button::new(tr("Riavvia come amministratore", "Restart as administrator")).icon(Icon::User))
            .clicked()
        {
            *act = Act::Elevate;
        }
    }
}

fn page_sessions(ui: &mut Ui, c: PageCtx) {
    let PageCtx { s, sel, .. } = c;
    page_title(
        ui,
        tr("Sessioni AI", "AI sessions"),
        tr(
            "Solo sessioni concluse: non attive, ferme da oltre 24 ore e con il progetto senza modifiche in sospeso.",
            "Only inactive sessions older than 24 hours with no pending project changes are eligible.",
        ),
    );
    let scan = &s.sessions;
    section(ui, tr("Concluse", "Completed"), |ui| {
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
            ui.secondary(tr(
                "Nessuna sessione conclusa da pulire.",
                "No completed sessions to clean.",
            ));
        }
        ui.separator();
        toggle_row(
            ui,
            "sessions",
            Some((Icon::Keyboard, Color::PURPLE)),
            tr("Pulisci le sessioni concluse", "Clean completed sessions"),
            "",
            &mut sel.sessions,
            scan.eligible_count() > 0,
        );
    });
    note(ui, tr("Claude Code e Codex vanno in quarantena reversibile; OpenCode e Lumen vengono rimossi dal loro database con i comandi ufficiali (definitivo).", "You can restore Claude Code and Codex sessions from quarantine. OpenCode and Lumen sessions are permanently removed from their databases."));
    let skipped: Vec<_> = scan.skipped().collect();
    if !skipped.is_empty() {
        ui.collapsing(
            &ui_format!(
                "Protette o non verificabili ({})",
                "Protected or unverified ({})",
                skipped.len()
            ),
            |ui| {
                for e in skipped.iter().take(80) {
                    ui.secondary(&format!(
                        "{} · {} — {}",
                        e.cli.label(),
                        e.short_id(),
                        i18n::detail(&e.skip_reason)
                    ));
                }
            },
        );
    }
}

fn page_appdata(ui: &mut Ui, c: PageCtx, recent_questionable: &mut bool) {
    let PageCtx {
        s, sel, act, scanning, ..
    } = c;
    page_title(
        ui,
        tr("Residui AppData", "AppData leftovers"),
        tr("Cartelle di app disinstallate, riconosciute incrociando registro, programmi, PATH e processi. Vanno in quarantena, mai eliminate.", "Tergo checks the registry, installed programs, PATH and running processes before quarantining leftover folders."),
    );
    let a = &s.appdata;
    section(ui, tr("Residui sicuri", "Confirmed leftovers"), |ui| {
        if a.candidates.is_empty() {
            ui.secondary(tr(
                "Nessun residuo affidabile: inattivi da almeno 30 giorni e senza app corrispondente.",
                "No confirmed leftovers. A folder must be inactive for at least 30 days with no matching app.",
            ));
        }
        for (i, cand) in a.candidates.iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            let mut on = !sel.appdata_off.contains(&cand.path);
            let detail = ui_format!("{} · {} giorni", "{} · {} days", human(cand.bytes), cand.idle_days);
            if toggle_row(
                ui,
                ("cand", &cand.path),
                None,
                &cand.display_path(),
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

    section(ui, tr("In forse", "Needs review"), |ui| {
        if a.questionable.is_empty() {
            ui.secondary(tr(
                "Nessun elemento dubbio con la soglia attuale.",
                "No uncertain items with the current age limit.",
            ));
        }
        for (i, q) in a.questionable.iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            let cand = &q.candidate;
            let mut on = sel.questionable.contains(&cand.path);
            let detail = ui_format!("{} · {} giorni", "{} · {} days", human(cand.bytes), cand.idle_days);
            if toggle_row(
                ui,
                ("q", &cand.path),
                None,
                &cand.display_path(),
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
            ui.caption(&i18n::detail(q.reason));
        }
        ui.separator();
        if toggle_row(
            ui,
            "recent-q",
            None,
            tr(
                "Mostra anche quelli fermi da 30 giorni",
                "Include items inactive for 30 days",
            ),
            "",
            recent_questionable,
            !scanning,
        ) {
            *act = Act::Rescan;
        }
    });

    if !a.orphan_shims.is_empty() {
        section(ui, tr("Shim di comandi orfani", "Orphaned command shims"), |ui| {
            let names: Vec<&str> = a.orphan_shims.iter().map(|s| s.name.as_str()).collect();
            toggle_row(
                ui,
                "shims",
                Some((Icon::Link, Color::gray(0.55))),
                &names.join(", "),
                tr("target mancante", "target missing"),
                &mut sel.shims,
                true,
            );
        });
    }

    ui.collapsing(
        &ui_format!("Cartelle protette ({})", "Protected folders ({})", a.skipped.len()),
        |ui| {
            for item in &a.skipped {
                ui.secondary(&format!("{} — {}", item.display_path(), detail(&item.reason)));
            }
        },
    );
}

fn page_quarantine(ui: &mut Ui, c: PageCtx) {
    let PageCtx {
        s, sel, act, expired, ..
    } = c;
    page_title(
        ui,
        tr("Quarantena", "Quarantine"),
        tr(
            "Tutto ciò che Tergo ha spostato. Ripristina gli elementi o eliminali per liberare davvero lo spazio.",
            "Review everything Tergo moved. Restore items or delete them permanently to free space.",
        ),
    );
    expiry_card(ui, expired, act);
    let total: u64 = s.quarantine.iter().map(|i| i.bytes).sum();
    section(
        ui,
        &format!(
            "{} · {}",
            plural(s.quarantine.len(), tr("elemento", "item"), tr("elementi", "items")),
            human(total)
        ),
        |ui| {
            if s.quarantine.is_empty() {
                ui.secondary(tr("La quarantena è vuota.", "Quarantine is empty."));
                return;
            }
            ui.horizontal(|ui| {
                if ui
                    .add(Button::new(tr("Seleziona tutto", "Select all")).small())
                    .clicked()
                {
                    for i in &s.quarantine {
                        sel.quarantine.insert((i.batch.clone(), i.rel_dir.clone()));
                    }
                }
                if ui.add(Button::new(tr("Nessuno", "None")).small()).clicked() {
                    sel.quarantine.clear();
                }
            });
            for item in &s.quarantine {
                ui.separator();
                let key = (item.batch.clone(), item.rel_dir.clone());
                let mut on = sel.quarantine.contains(&key);
                let detail = format!("{} · {}", human(item.bytes), batch_date(&item.batch));
                if toggle_row(ui, ("k", &key), None, &item.original_label(), &detail, &mut on, true) {
                    if on {
                        sel.quarantine.insert(key);
                    } else {
                        sel.quarantine.remove(&key);
                    }
                }
            }
        },
    );
    if !s.quarantine.is_empty() {
        section(ui, tr("Tutto in uno", "All in one"), |ui| {
            toggle_row(
                ui,
                "inc-purge",
                Some((Icon::Trash, Color::RED)),
                tr(
                    "Elimina definitivamente i selezionati",
                    "Permanently delete selected items",
                ),
                "",
                &mut sel.inc_purge,
                true,
            );
        });
    }
}

/// Ora locale in secondi, confrontabile con le date di lotti e storico.
fn now() -> i64 {
    history::seconds_of(&win::local_timestamp_compact()).unwrap_or(0)
}

/// Elementi in quarantena da almeno `QUARANTINE_DAYS` giorni. Un lotto senza data
/// valida non scade mai. Le date sono in ora locale: l'ora in piu' copre il passaggio
/// all'ora legale, cosi' i 30 giorni sono sempre completi.
fn expired_items(items: &[QuarantineItem], now: i64) -> Vec<QuarantineItem> {
    items
        .iter()
        .filter(|i| {
            i.batch
                .strip_prefix("batch-")
                .and_then(history::seconds_of)
                .is_some_and(|t| now - t >= QUARANTINE_DAYS * history::DAY + 3600)
        })
        .cloned()
        .collect()
}

fn purge_pending(items: &[QuarantineItem], title: &str) -> Pending {
    let bytes: u64 = items.iter().map(|i| i.bytes).sum();
    let mut lines = vec![format!(
        "{} ({}).",
        plural(items.len(), tr("elemento", "item"), tr("elementi", "items")),
        human(bytes)
    )];
    lines.extend(
        items
            .iter()
            .map(|i| format!("•  {} ({})", i.original_label(), human(i.bytes))),
    );
    Pending {
        title: title.into(),
        lines,
        note: tr(
            "Eliminazione definitiva: non saranno più recuperabili.",
            "Permanent deletion. These items cannot be recovered.",
        )
        .into(),
        confirm: tr("Elimina", "Delete").into(),
        destructive: true,
        steps: vec![Step::Purge(items.to_vec())],
    }
}

/// Proposta di svuotamento: solo un invito, l'eliminazione passa sempre dalla conferma.
fn expiry_card(ui: &mut Ui, expired: &[QuarantineItem], act: &mut Act) {
    if expired.is_empty() {
        return;
    }
    let bytes: u64 = expired.iter().map(|i| i.bytes).sum();
    section(
        ui,
        tr("In quarantena da oltre 30 giorni", "In quarantine for over 30 days"),
        |ui| {
            ui.secondary(&ui_format!(
                "{} · {}. Se non ti sono mancati puoi eliminarli per liberare davvero lo spazio.",
                "{} · {}. If you no longer need these items, delete them to reclaim space.",
                plural(expired.len(), tr("elemento", "item"), tr("elementi", "items")),
                human(bytes)
            ));
            ui.horizontal(|ui| {
                if ui
                    .add(Button::new(tr("Elimina…", "Delete…")).icon(Icon::Trash))
                    .clicked()
                {
                    *act = Act::Confirm(purge_pending(
                        expired,
                        tr("Eliminare gli elementi scaduti?", "Delete expired items?"),
                    ));
                }
                if ui
                    .add(Button::new(tr("Tieni altri 30 giorni", "Keep for 30 more days")).icon(Icon::Calendar))
                    .clicked()
                {
                    *act = Act::Snooze;
                }
            });
        },
    );
}

fn page_space(ui: &mut Ui, items: Option<&[SpaceItem]>, measuring: bool, act: &mut Act) {
    page_title(
        ui,
        tr("Cosa occupa spazio", "Disk usage"),
        tr(
            "Le cartelle più pesanti, in sola lettura: da qui Tergo non elimina nulla.",
            "Largest folders, read-only. Tergo never deletes anything from this tab.",
        ),
    );
    let Some(items) = items else {
        ui.space(40.0);
        ui.align = Align::Center;
        ui.add(Spinner::new().size(28.0));
        ui.secondary(tr(
            "Misuro le cartelle: può richiedere qualche minuto, intanto puoi usare le altre schede.",
            "Measuring folders may take a few minutes. You can use the other tabs in the meantime.",
        ));
        return;
    };
    ui.add_enabled(!measuring, |ui| {
        let label = if measuring {
            tr("Misuro…", "Measuring…")
        } else {
            tr("Misura di nuovo", "Measure again")
        };
        if ui.add(Button::new(label).icon(Icon::Search)).clicked() {
            *act = Act::Space;
        }
    });
    section(ui, tr("Cartelle più pesanti", "Largest folders"), |ui| {
        if items.is_empty() {
            ui.secondary(tr(
                "Nessuna cartella leggibile oltre 50 MB.",
                "No readable folders over 50 MB.",
            ));
        }
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            ui.scope_id(Id::new(("space", &item.path)), |ui| {
                let max = (ui.available_width() - 40.0 - 170.0).max(60.0);
                let title = fit_text(ui, &i18n::space_label(&item.label), max);
                let (icon, color) = if item.handled {
                    (Icon::Check, Color::GREEN)
                } else {
                    (Icon::Folder, Color::gray(0.55))
                };
                SettingsRow::new(&title).icon(icon, color).show(ui, |ui| {
                    ui.secondary(&human(item.bytes));
                    if ui.add(Button::new(tr("Apri", "Open")).plain().small()).clicked() {
                        *act = Act::Open(item.path.clone());
                    }
                });
                ui.caption(&detail(&item.reason));
            });
        }
    });
    note(ui, tr("Verde: Tergo può liberarne almeno una parte. Restano esclusi i file solo nel cloud e le cartelle non leggibili; in Windows i file condivisi (WinSxS) possono risultare contati due volte.", "Green means Tergo can free some space. Cloud-only files and unreadable folders are excluded. Shared Windows files (WinSxS) may be counted twice."));
}

fn page_history(ui: &mut Ui, h: &History, s: &Scans) {
    page_title(
        ui,
        tr("Storico", "History"),
        tr(
            "Quanto hai liberato con questa finestra e cosa torna a crescere.",
            "Space reclaimed in this app and which caches are growing back.",
        ),
    );
    let now = now();
    let (all, month) = h.freed(now);
    ui.card(|ui| {
        let tc = ui.surface.text_color();
        ui.caption(tr("LIBERATI IN TOTALE", "TOTAL SPACE FREED"));
        ui.styled_text(&human(all), TextStyle::new(44.0).weight(Weight::Bold), tc);
        ui.secondary(&ui_format!(
            "{} negli ultimi 30 giorni · {}",
            "{} in the last 30 days · {}",
            human(month),
            plural(h.runs.len(), tr("pulizia", "cleanup"), tr("pulizie", "cleanups"))
        ));
    });
    section(ui, tr("Cosa ricresce più in fretta", "Fastest growing caches"), |ui| {
        let Some(growth) = h.growth(s, now) else {
            ui.secondary(tr(
                "Aspetto l'analisi aggiornata delle cache…",
                "Waiting for the latest cache scan…",
            ));
            return;
        };
        if growth.is_empty() {
            ui.secondary(tr(
                "Serve almeno un giorno dall'ultima Pulizia sicura per vedere cosa è ricresciuto.",
                "Check back at least a day after the last safe cleanup to see which caches grew back.",
            ));
        }
        for (i, g) in growth.iter().take(8).enumerate() {
            if i > 0 {
                ui.separator();
            }
            let days = plural(g.days as usize, tr("giorno", "day"), tr("giorni", "days"));
            info_row(
                ui,
                None,
                label(g.title),
                &ui_format!(
                    "+{} in {days} · {} al giorno",
                    "+{} in {days} · {} per day",
                    human(g.bytes),
                    human(g.per_day)
                ),
            );
        }
    });
    section(ui, tr("Ultime pulizie", "Recent cleanups"), |ui| {
        if h.runs.is_empty() {
            ui.secondary(tr("Ancora nessuna pulizia registrata.", "No cleanups recorded yet."));
        }
        for (i, r) in h.runs.iter().rev().take(20).enumerate() {
            if i > 0 {
                ui.separator();
            }
            let mut detail = if r.freed + r.moved == 0 && !r.unmeasured.is_empty() {
                tr("spazio non misurato", "space not measured").to_string()
            } else {
                ui_format!("{} liberati", "{} freed", human(r.freed))
            };
            if r.moved > 0 {
                detail.push_str(&ui_format!(" · {} in quarantena", " · {} quarantined", human(r.moved)));
            }
            if r.failures > 0 {
                detail.push_str(&format!(
                    " · {}",
                    plural(r.failures as usize, tr("avviso", "warning"), tr("avvisi", "warnings"))
                ));
            }
            info_row(ui, None, &history::pretty(&r.stamp), &detail);
            if !r.measured.is_empty() {
                ui.caption(&ui_format!(
                    "Nel totale: {}",
                    "Included in total: {}",
                    i18n::history(&r.measured)
                ));
            }
            if !r.unmeasured.is_empty() {
                ui.caption(&ui_format!(
                    "Riuscite, spazio non misurato: {}",
                    "Successful, space not measured: {}",
                    i18n::history(&r.unmeasured)
                ));
            }
        }
    });
    note(ui, tr("Le cache dei browser si confrontano solo se i browser erano chiusi. Le pulizie fatte nella finestra di Pulizia disco non sono comprese.", "Browser caches are compared only when browsers were closed. Operations in the Disk Cleanup window are excluded."));
}

// ---------------------------------------------------------------------------
// Barra d'azione flottante
// ---------------------------------------------------------------------------

/// Rientro del testo dal bordo a capsula e margine dopo i pulsanti.
const BAR_INSET: f32 = 12.0;
const BAR_TRAIL: f32 = 2.0;

#[allow(clippy::too_many_arguments)]
fn action_bar(
    ctx: &mut Context,
    area: Rect,
    page: usize,
    s: &Scans,
    sel: &Sel,
    admin: bool,
    enabled: bool,
    scanning: bool,
    cached_at: Option<&str>,
) -> Act {
    let mut act = Act::None;
    let w = (area.width() - 64.0).clamp(320.0, 620.0);
    let r = Rect::from_center_size(vec2(area.center().x, area.max.y - 52.0), vec2(w, 64.0));
    let (plan, title, button) = match page {
        PAGE_ALL => (
            plan_all(s, sel, admin),
            tr("Eseguire la pulizia Tutto in uno?", "Run all selected actions?"),
            tr("Pulisci tutto", "Clean all"),
        ),
        PAGE_CLEAN => (
            plan_clean(s, sel, admin),
            tr("Eseguire la pulizia sicura?", "Run safe cleanup?"),
            tr("Pulisci", "Clean"),
        ),
        PAGE_WINDOWS => (
            plan_windows(s, sel, admin),
            tr("Eseguire le pulizie di Windows?", "Run Windows cleanup?"),
            tr("Esegui", "Run"),
        ),
        PAGE_SESSIONS => (
            plan_sessions(s, sel),
            tr("Pulire le sessioni AI concluse?", "Clean completed AI sessions?"),
            tr("Pulisci", "Clean"),
        ),
        PAGE_APPDATA => (
            plan_appdata(s, sel),
            tr("Spostare in quarantena?", "Move to quarantine?"),
            tr("Sposta", "Move"),
        ),
        _ => (Vec::new(), "", ""),
    };
    Panel::new("action-bar", r)
        .corner(Corner::Capsule)
        .padding(12.0)
        .show(ctx, |ui| {
            if scanning && !s.ready(page) {
                ui.horizontal(|ui| {
                    ui.space(BAR_INSET);
                    ui.add(Spinner::new().size(22.0));
                    ui.vertical(ui.available_width(), |ui| {
                        ui.strong(tr("Analisi in corso…", "Scanning…"));
                        match cached_at {
                            Some(at) => ui.caption(&ui_format!(
                                "Vedi i dati del {}: li sto aggiornando",
                                "Showing results from {} while updating",
                                history::pretty(at)
                            )),
                            None => ui.caption(tr("Le stime si aggiornano tra poco", "Estimates will update shortly")),
                        };
                    });
                });
                return;
            }
            if page == PAGE_QUARANTINE {
                let items = chosen_quarantine(s, sel);
                let bytes: u64 = items.iter().map(|i| i.bytes).sum();
                ui.horizontal(|ui| {
                    ui.space(BAR_INSET);
                    let text_w = (ui.available_width() - 290.0 - BAR_TRAIL).max(80.0);
                    ui.vertical(text_w, |ui| {
                        ui.strong(&plural(
                            items.len(),
                            tr("selezionato", "selected"),
                            tr("selezionati", "selected"),
                        ));
                        ui.caption(&human(bytes));
                    });
                    ui.add_enabled(enabled && !items.is_empty(), |ui| {
                        if ui
                            .add(
                                Button::new(tr("Ripristina", "Restore"))
                                    .icon(Icon::Backward)
                                    .width(135.0),
                            )
                            .clicked()
                        {
                            act = Act::Confirm(Pending {
                                title: tr("Ripristinare gli elementi selezionati?", "Restore selected items?").into(),
                                lines: vec![format!(
                                    "{} ({}).",
                                    plural(items.len(), tr("elemento", "item"), tr("elementi", "items")),
                                    human(bytes)
                                )],
                                note: tr(
                                    "Tornano nei percorsi originali; se un percorso esiste già viene saltato.",
                                    "Items go back to their original locations. Existing paths are skipped.",
                                )
                                .into(),
                                confirm: tr("Ripristina", "Restore").into(),
                                destructive: false,
                                steps: vec![Step::Restore(items.clone())],
                            });
                        }
                        let mut del = Button::new(tr("Elimina", "Delete")).icon(Icon::Trash).width(135.0);
                        if !items.is_empty() {
                            del = del.tinted(Color::RED);
                        }
                        if ui.add(del).clicked() {
                            act = Act::Confirm(purge_pending(
                                &items,
                                tr("Eliminare definitivamente?", "Delete permanently?"),
                            ));
                        }
                    });
                });
                return;
            }
            let (freed, moved) = totals(&plan);
            ui.horizontal(|ui| {
                ui.space(BAR_INSET);
                let text_w = (ui.available_width() - 180.0 - BAR_TRAIL).max(80.0);
                ui.vertical(text_w, |ui| {
                    if plan.is_empty() {
                        ui.strong(tr("Niente da fare", "Nothing to do"));
                        ui.caption(tr("Seleziona almeno una voce", "Select at least one item"));
                    } else {
                        ui.strong(&plural(plan.len(), tr("azione", "action"), tr("azioni", "actions")));
                        let mut parts = Vec::new();
                        if freed > 0 {
                            parts.push(ui_format!("{} da liberare", "{} to free", human(freed)));
                        }
                        if moved > 0 {
                            parts.push(ui_format!(
                                "{} da mettere in quarantena",
                                "{} to quarantine",
                                human(moved)
                            ));
                        }
                        ui.caption(&if parts.is_empty() {
                            tr("stima non disponibile", "no estimate available").to_string()
                        } else {
                            parts.join(" · ")
                        });
                    }
                });
                ui.add_enabled(enabled && !plan.is_empty(), |ui| {
                    let label = button;
                    // Da spento resta neutro: il testo bianco su blu sbiadito non si legge.
                    let mut b = Button::new(label).width(170.0);
                    if !plan.is_empty() {
                        b = b.prominent();
                    }
                    if ui.add(b).clicked() {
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
        PAGE_CLEAN => plan_clean(s, sel, admin),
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
        let main = Rect {
            min: vec2(side.max.x + 8.0, 0.0),
            max: screen.max,
        };
        let admin = self.profile.admin;
        let enabled = !matches!(self.busy, Busy::Running { .. });
        let scanning = matches!(self.busy, Busy::Scanning);
        if let Some(e) = self.history_error.take() {
            ctx.toast(
                Some(Icon::Warning),
                ui_format!("Storico non salvato: {e}", "Could not save history: {e}"),
            );
        }
        if self.page == PAGE_SPACE && self.space.is_none() {
            self.start_space(ctx);
        }
        let expired = if self.scans.parts[P_QUARANTINE] == Part::Fresh && now() >= self.snooze_until {
            expired_items(&self.scans.quarantine, now())
        } else {
            Vec::new()
        };
        let mut act = Act::None;

        // Contenuto della pagina.
        let column = (main.width() - 64.0).clamp(420.0, 760.0);
        let page = self.page;
        let age_before = self.age_idx;
        let recent_before = self.orphan_opts.include_recent_questionable;
        {
            let s = &self.scans;
            let history = &self.history;
            let space = self.space.as_deref();
            let measuring = self.space_rx.is_some();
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
                        if s.blank(page) {
                            page_title(ui, pages()[page].1, "");
                            spinner_page(ui);
                            return;
                        }
                        ui.add_enabled(enabled, |ui| {
                            let pc = PageCtx {
                                s,
                                sel,
                                admin,
                                scanning,
                                expired: &expired,
                                act: act_ref,
                            };
                            match page {
                                PAGE_ALL => page_all(ui, pc),
                                PAGE_CLEAN => page_clean(ui, pc, age_idx),
                                PAGE_WINDOWS => page_windows(ui, pc),
                                PAGE_SESSIONS => page_sessions(ui, pc),
                                PAGE_APPDATA => page_appdata(ui, pc, recent),
                                PAGE_QUARANTINE => page_quarantine(ui, pc),
                                PAGE_HISTORY => page_history(ui, history, s),
                                _ => page_space(ui, space, measuring, pc.act),
                            }
                        });
                    });
            });
        }
        if self.age_idx != age_before || self.orphan_opts.include_recent_questionable != recent_before {
            act = Act::Rescan;
        }

        // Barra laterale.
        let status = if admin {
            tr("amministratore", "administrator")
        } else {
            tr("utente standard", "standard user")
        };
        let profile_line = format!("{} {} · {}", self.profile.os_name, self.profile.display_version, status);
        let mut side_act = Act::None;
        Panel::new("sidebar", side).padding(16.0).show(ctx, |ui| {
            let tc = ui.surface.text_color();
            ui.horizontal(|ui| {
                if let Some(logo) = self.logo {
                    ui.image(logo, vec2(32.0, 32.0), 0.0);
                }
                ui.styled_text("Tergo", TextStyle::new(22.0).weight(Weight::Bold), tc);
                ui.add_enabled(enabled, |ui| language_switch(ui, false));
            });
            ui.caption(&ui_format!(
                "Pulizia Windows prudente · v{VERSION}",
                "Windows cleanup · v{VERSION}"
            ));
            ui.space(10.0);
            nav_list(ui, &mut self.page, &pages());
            let avail = ui.available();
            let bottom = Rect {
                min: vec2(avail.min.x, (avail.max.y - 116.0).max(avail.min.y)),
                max: avail.max,
            };
            ui.in_rect("side-bottom", bottom, |ui| {
                ui.caption(&clip(&profile_line, 40));
                ui.add_enabled(enabled && !scanning, |ui| {
                    let label = if scanning {
                        tr("Analisi…", "Scanning…")
                    } else {
                        tr("Rianalizza", "Scan again")
                    };
                    if ui
                        .add(Button::new(label).icon(Icon::Search).width(ui.available_width()))
                        .clicked()
                    {
                        side_act = Act::Rescan;
                    }
                    if !admin
                        && ui
                            .add(
                                Button::new(tr("Riavvia come admin", "Restart as admin"))
                                    .icon(Icon::User)
                                    .plain()
                                    .width(ui.available_width()),
                            )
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
        if self.page <= PAGE_QUARANTINE && (scanning || !self.scans.blank(self.page)) {
            let cached = self.cached_at.as_deref();
            let can_act = enabled && self.scans.ready(self.page);
            let bar = action_bar(
                ctx,
                main,
                self.page,
                &self.scans,
                &self.sel,
                admin,
                can_act,
                scanning,
                cached,
            );
            if !matches!(bar, Act::None) {
                act = bar;
            }
        }

        self.handle(ctx, act);
        self.overlays(ctx);
        self.save_prefs(ctx);
    }
}

impl TergoGui {
    fn tour(&mut self, ctx: &mut Context) {
        let steps = tour();
        let was_open = self.tour_open;
        let step = self.tour_step.min(steps.len() - 1);
        let t = &steps[step];
        let last = step + 1 == steps.len();
        let (mut back, mut next) = (false, false);
        let logo = self.logo;
        modal(ctx, Id::new("tour"), &mut self.tour_open, 440.0, |ui| {
            ui.align = Align::Center;
            let badge = ui.allocate(vec2(56.0, 56.0));
            match (t.icon, logo) {
                (Some((icon, color)), _) => {
                    let mut p = ui.painter();
                    p.gradient(badge, 16.0, color.lerp(Color::WHITE, 0.16), color, vec2(0.0, 1.0));
                    p.icon(badge.center(), 28.0, icon, Color::WHITE);
                }
                (None, Some(id)) => {
                    ui.painter().image(
                        badge,
                        14.0,
                        id,
                        Rect::from_min_size(vec2(0.0, 0.0), vec2(1.0, 1.0)),
                        Color::WHITE,
                    );
                }
                (None, None) => {}
            }
            ui.space(2.0);
            let tc = ui.surface.text_color();
            let sc = ui.surface.secondary_color();
            ui.styled_text(t.title, TextStyle::new(22.0).weight(Weight::Bold), tc);
            let body = TextStyle::new(ui.ctx.theme.body_size).align(TextAlign::Center);
            ui.styled_text(t.body, body, sc);
            if step == 0 {
                language_switch(ui, true);
            }
            ui.space(6.0);
            // Indicatore di avanzamento: il punto del passo attuale e' allungato.
            let row = ui.allocate(vec2(ui.available_width(), 8.0));
            let (dot, gap, wide) = (7.0, 7.0, 20.0);
            let total = wide + dot * (steps.len() - 1) as f32 + gap * (steps.len() - 1) as f32;
            let mut x = row.center().x - total * 0.5;
            let accent = ui.ctx.theme.accent;
            let mut p = ui.painter();
            for i in 0..steps.len() {
                let w = if i == step { wide } else { dot };
                let r = Rect::from_min_size(vec2(x, row.center().y - dot * 0.5), vec2(w, dot));
                p.fill(r, Corner::Capsule, if i == step { accent } else { sc.fade(0.45) });
                x += w + gap;
            }
            ui.space(8.0);
            ui.horizontal(|ui| {
                let bw = (ui.available_width() - 10.0) / 2.0;
                let left = if step == 0 {
                    tr("Salta", "Skip")
                } else {
                    tr("Indietro", "Back")
                };
                if ui.add(Button::new(left).width(bw)).clicked() {
                    back = true;
                }
                let right = if last {
                    tr("Inizia", "Get started")
                } else {
                    tr("Avanti", "Next")
                };
                if ui.add(Button::new(right).prominent().width(bw)).clicked() {
                    next = true;
                }
            });
        });
        let mut finish = was_open && !self.tour_open; // Esc
        if back {
            if step == 0 {
                finish = true;
            } else {
                self.tour_step = step - 1;
            }
        }
        if next {
            if last {
                finish = true;
            } else {
                self.tour_step = step + 1;
            }
        }
        if finish {
            self.tour_open = false;
            self.tour_done = true;
            self.page = PAGE_ALL;
            ctx.request_relayout();
        } else if self.tour_open && self.page != steps[self.tour_step].page {
            self.page = steps[self.tour_step].page;
            ctx.request_relayout();
        }
    }

    fn overlays(&mut self, ctx: &mut Context) {
        self.tour(ctx);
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
                    if ui.add(Button::new(tr("Annulla", "Cancel")).width(bw)).clicked() {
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
                ui.secondary(&ui_format!("Passo {shown} di {total}", "Step {shown} of {total}"));
                ui.add(ProgressBar::new(index as f32 / total.max(1) as f32).height(6.0));
                ui.caption(tr(
                    "Puoi lasciare Tergo aperto: al termine ti mostro il riepilogo.",
                    "Leave Tergo open. A summary will appear when the work is done.",
                ));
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
                    let (icon, color, title) = if o.failures == 0 {
                        (Icon::Check, Color::GREEN, tr("Fatto", "Done"))
                    } else {
                        (
                            Icon::Warning,
                            Color::ORANGE,
                            tr("Fatto, con qualche avviso", "Done with warnings"),
                        )
                    };
                    let r = ui.allocate(vec2(30.0, 30.0));
                    ui.painter().icon(r.center(), 26.0, icon, color);
                    ui.styled_text(title, TextStyle::new(24.0).weight(Weight::Bold), tc);
                });
                if o.freed > 0 || o.moved == 0 {
                    ui.styled_text(
                        &ui_format!("{} liberati", "{} freed", human(o.freed)),
                        TextStyle::new(32.0).weight(Weight::Bold),
                        tc,
                    );
                }
                if o.moved > 0 {
                    ui.secondary(&ui_format!(
                        "{} spostati in quarantena (recuperabili)",
                        "{} moved to quarantine (recoverable)",
                        human(o.moved)
                    ));
                }
                if o.failures > 0 {
                    ui.secondary(&ui_format!(
                        "{} qui sotto",
                        "{} below",
                        plural(
                            o.failures,
                            tr("problema segnalato", "reported issue"),
                            tr("problemi segnalati", "reported issues")
                        )
                    ));
                }
                ui.space(4.0);
                if o.log.len() > 7 {
                    ScrollArea::new().id("outcome-log").height(200.0).show(ui, |ui| {
                        for line in &o.log {
                            ui.caption(line);
                        }
                    });
                } else {
                    for line in &o.log {
                        ui.caption(line);
                    }
                }
                ui.space(6.0);
                if ui
                    .add(
                        Button::new(tr("Chiudi", "Close"))
                            .prominent()
                            .width(ui.available_width()),
                    )
                    .clicked()
                {
                    close = true;
                }
            });
        }
        if close {
            self.outcome_open = false;
        }
    }
}

/// Scene per il README: dati sintetici, nessuna scansione o pulizia.
fn capture_readme(dir: &str) -> Result<(), String> {
    use rust_glass::headless::Headless;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    for language in ["it", "en"] {
        for dark in [false, true] {
            let mut prefs = Prefs::default();
            prefs.set("language", language);
            let mut app = TergoGui::new(PAGE_ALL, prefs, false);
            app.tour_open = false;
            app.want_scan = false;
            app.dark = dark;
            app.profile.os_name = "Windows 11".into();
            app.profile.display_version = "24H2".into();
            app.profile.admin = true;
            app.sel = Sel::new(true);
            app.scans.parts = [Part::Fresh; 5];
            for (cat, files, mib) in [(Cat::Temp, 284, 736), (Cat::Browser, 617, 512)] {
                let stat = &mut app.scans.report.cats[cat.idx()];
                stat.eligible_files = files;
                stat.eligible_bytes = mib << 20;
            }
            let mut head = Headless::new(1120, 940, 1.0)?;
            app.setup(&mut head.ctx);
            head.settle(&mut app, 2.0);
            let suffix = if dark { "-dark" } else { "" };
            let path = std::path::Path::new(dir).join(format!("tergo-{language}{suffix}.bmp"));
            write_bmp(&path, 1120, 940, &head.pixels())?;
        }
    }
    Ok(())
}

/// Solo per sviluppo e documentazione: con `TERGO_GUI_CAPTURE=<cartella>` esegue
/// l'analisi in sola lettura, disegna ogni pagina senza finestra (rust-glass
/// headless) e salva le immagini BMP. Non esegue mai pulizie.
fn capture(dir: &str) -> Result<(), String> {
    if std::env::var_os("TERGO_GUI_README").is_some() {
        return capture_readme(dir);
    }
    use rust_glass::headless::Headless;
    // Preferenze predefinite e nessun salvataggio: la cattura e' riproducibile.
    let mut app = TergoGui::new(PAGE_ALL, Prefs::default(), false);
    app.tour_open = false;
    if let Ok(theme) = std::env::var("TERGO_GUI_THEME") {
        app.dark = theme.eq_ignore_ascii_case("dark");
    }
    let scans = scan_everything(&app.params());
    app.sel.reconcile(&scans);
    app.scans = scans;
    app.want_scan = false;
    app.space = Some(space::scan_space(app.profile.admin, app.profile.workers, 40, 1 << 20));
    // `TERGO_GUI_SIZE=860x600` controlla anche finestre piu' piccole o piu' alte.
    let (w, h) = std::env::var("TERGO_GUI_SIZE")
        .ok()
        .and_then(|v| {
            v.split_once('x')
                .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
        })
        .map_or((1120u32, 760u32), |(w, h): (u32, u32)| {
            (w.clamp(860, 4096), h.clamp(600, 4096))
        });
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
        let s = &app.scans;
        plan_all(s, &app.sel, app.profile.admin)
    };
    if let Some(p) = pending_for(
        tr("Eseguire la pulizia Tutto in uno?", "Run all selected actions?"),
        plan,
        tr("Pulisci tutto", "Clean all"),
    ) {
        app.pending = Some(p);
        app.confirm_open = true;
        hl.settle(&mut app, 3.0);
        write_bmp(&dir.join("confirm.bmp"), w, h, &hl.pixels())?;
        app.confirm_open = false;
        hl.settle(&mut app, 3.0);
    }
    // Tour iniziale, un'immagine per passo.
    app.tour_open = true;
    for i in 0..tour().len() {
        app.tour_step = i;
        hl.settle(&mut app, 3.0);
        write_bmp(&dir.join(format!("tour-{}.bmp", i + 1)), w, h, &hl.pixels())?;
    }
    app.tour_open = false;
    app.page = PAGE_ALL;
    hl.settle(&mut app, 3.0);
    // Riepilogo dimostrativo: nessuna operazione viene eseguita.
    app.outcome = Some(Outcome {
        log: vec![
            tr("Riga di esempio del riepilogo", "Sample summary line").into(),
            tr(
                "Seconda riga: 1 file in uso saltato",
                "Second line: 1 busy file skipped",
            )
            .into(),
        ],
        freed: 0,
        moved: 734 << 20,
        failures: 1,
        ..Outcome::default()
    });
    app.outcome_open = true;
    hl.settle(&mut app, 3.0);
    write_bmp(&dir.join("outcome.bmp"), w, h, &hl.pixels())?;
    app.outcome_open = false;
    hl.settle(&mut app, 3.0);
    // Stati di lavoro (animati: `settle` si ferma comunque al tempo massimo).
    app.busy = Busy::Running {
        index: 1,
        total: 3,
        label: tr("Pulizia sicura dei file", "Safe file cleanup"),
    };
    hl.settle(&mut app, 1.5);
    write_bmp(&dir.join("progress.bmp"), w, h, &hl.pixels())?;
    app.busy = Busy::Scanning;
    app.scans.mark_old();
    hl.settle(&mut app, 1.5);
    write_bmp(&dir.join("rescan.bmp"), w, h, &hl.pixels())?;
    app.scans = Scans::empty();
    hl.settle(&mut app, 1.5);
    write_bmp(&dir.join("loading.bmp"), w, h, &hl.pixels())?;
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
    run(options, TergoGui::new(page, Prefs::load(), true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_survives_restart() {
        let mut sel = Sel::new(false);
        sel.cats = [true; 6];
        sel.clean_opts.dev_targets.fill(true);
        for (_, value) in sel.flags() {
            *value = true;
        }
        sel.appdata_off.insert(PathBuf::from(r"C:\x\App"));
        sel.questionable.insert(PathBuf::from(r"C:\x\Dubbio"));
        let mut p = Prefs::default();
        sel.write_prefs(&mut p);

        let mut again = Sel::new(false);
        again.apply_prefs(&Prefs::parse(&p.to_text()));
        assert_eq!(again.cats, [true; 6]);
        assert!(again.clean_opts.dev_targets.iter().all(|on| *on));
        assert!(again.flags().iter().all(|(_, value)| **value));
        assert_eq!(again.appdata_off, sel.appdata_off);
        assert!(again.questionable.is_empty(), "gli elementi in forse vanno riscelti");
    }

    fn quarantined(batch: &str) -> QuarantineItem {
        QuarantineItem {
            batch: batch.into(),
            rel_dir: "x".into(),
            kind: "Local".into(),
            source: PathBuf::from(r"C:\x"),
            bytes: 1,
            files: 1,
        }
    }

    #[test]
    fn quarantine_expires_after_thirty_days() {
        let items = [
            "batch-20261122-100000",
            "batch-20261122-100000-2",
            "batch-20261122-100001",
            "batch-20260231-100000",
            "batch-senzadata",
            "altro",
        ]
        .map(quarantined);
        let old = |now: &str| -> Vec<String> {
            let now = history::seconds_of(now).unwrap();
            expired_items(&items, now).into_iter().map(|i| i.batch).collect()
        };
        assert!(
            old("20261222-000000").is_empty(),
            "stessa data, ma 30 giorni non ancora trascorsi"
        );
        assert!(old("20261222-105959").is_empty());
        assert_eq!(
            old("20261222-110000"),
            ["batch-20261122-100000", "batch-20261122-100000-2"]
        );
    }

    #[test]
    fn pages_become_ready_one_at_a_time() {
        let mut s = Scans::empty();
        assert!(s.blank(PAGE_ALL) && s.blank(PAGE_WINDOWS));
        assert!(
            !s.blank(PAGE_SPACE) && !s.blank(PAGE_HISTORY),
            "indipendenti dall'analisi"
        );
        s.apply(PartData::Windows(WinInfo::default()));
        assert!(s.ready(PAGE_WINDOWS) && !s.blank(PAGE_ALL));
        assert!(
            !s.ready(PAGE_CLEAN) && !s.ready(PAGE_ALL),
            "Tutto in uno aspetta tutte le parti"
        );
        s.apply(PartData::Clean(Box::new(empty_report())));
        s.apply(PartData::Sessions(SessionScan::default()));
        s.apply(PartData::AppData(OrphanReport::default()));
        s.apply(PartData::Quarantine(vec![]));
        assert!(s.ready(PAGE_ALL));
        s.mark_old();
        assert!((PAGE_ALL..=PAGE_QUARANTINE).all(|p| !s.ready(p) && !s.blank(p)));
    }

    #[test]
    fn external_tools_are_recorded_only_when_they_succeed() {
        let mut log = Log::default();
        log.tool(Step::Docker.label(), 0, true);
        log.tool(Step::Dism.label(), 87, false);
        assert_eq!(log.unmeasured, [Step::Docker.label()]);
        assert_eq!((log.failures, log.lines.len()), (1, 2));
        assert!(log.measured.is_empty(), "spazio non noto: fuori dai totali");
    }

    #[test]
    fn batch_date_is_readable() {
        assert_eq!(batch_date("batch-20261215-183049"), "15/12/2026");
        assert_eq!(batch_date("batch-20260231-183049"), "batch-20260231-183049");
        assert_eq!(batch_date("altro"), "altro");
    }

    /// Verifica le otto pagine alla larghezza minima con dati sintetici.
    #[test]
    #[ignore = "richiede una GPU"]
    fn all_pages_render_in_both_languages() {
        use rust_glass::headless::Headless;
        for language in ["en", "it"] {
            let mut prefs = Prefs::default();
            prefs.set("language", language);
            let mut app = TergoGui::new(PAGE_ALL, prefs, false);
            app.tour_open = false;
            app.want_scan = false;
            app.scans.parts = [Part::Fresh; 5];
            app.history = History::default();
            app.space = Some(Vec::new());
            let mut head = Headless::new(860, 600, 1.0).unwrap();
            app.setup(&mut head.ctx);
            assert_eq!(english(), language == "en");
            for page in 0..PAGE_KEYS.len() {
                app.page = page;
                head.settle(&mut app, 0.3);
                assert!(app.idle() && !app.want_scan);
                assert!(app.pending.is_none());
            }
        }
    }

    /// Clic veri sulla GUI headless: salta il tour, spegne un gruppo, riapre l'app.
    /// Richiede una GPU: `cargo test --bin tergo-gui -- --ignored`.
    #[test]
    #[ignore = "richiede una GPU"]
    fn clicks_are_remembered_after_reopening() {
        use rust_glass::{headless::Headless, input::Event};
        let dir = std::env::temp_dir().join(format!("tergo-gui-prefs-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Roaming")).unwrap();
        // Cartelle finte: nessun dato reale letto o scritto in AppData.
        std::env::set_var("LOCALAPPDATA", &dir);
        std::env::set_var("APPDATA", dir.join("Roaming"));
        std::env::set_var("USERPROFILE", &dir);

        let open = || {
            let mut app = TergoGui::new(PAGE_ALL, Prefs::load(), true);
            app.scans = scan_everything(&app.params());
            app.want_scan = false;
            let mut hl = Headless::new(1120, 760, 1.0).unwrap();
            app.setup(&mut hl.ctx);
            hl.settle(&mut app, 3.0);
            (app, hl)
        };
        let click = |app: &mut TergoGui, hl: &mut Headless, x: f32, y: f32| {
            for e in [Event::PointerMoved(vec2(x, y)), Event::PointerDown, Event::PointerUp] {
                hl.step(app, 0.05, &[e]);
            }
            hl.settle(app, 3.0);
        };

        let (mut app, mut hl) = open();
        assert!(app.tour_open, "primo avvio: tour visibile");
        for (step, t) in tour().iter().enumerate().skip(1) {
            click(&mut app, &mut hl, 665.0, if step == 1 { 500.0 } else { 480.0 }); // Avanti
            assert_eq!((app.tour_step, app.page), (step, t.page));
        }
        click(&mut app, &mut hl, 665.0, 480.0); // Inizia
        assert!(!app.tour_open && app.tour_done);
        click(&mut app, &mut hl, 199.0, 48.0);
        assert!(english());
        assert_eq!(pages()[0].1, "All in one");
        assert_eq!(detail("token protetto 'A'"), "protected token 'A'");
        assert_eq!(
            detail("Cache gestita da Pulizia sicura: File temporanei utente."),
            "Cache managed by Safe cleanup: User temporary files."
        );
        assert_eq!(i18n::history("Pulizia sicura dei file"), "Safe file cleanup");
        assert_eq!(Prefs::load().get("language"), Some("en"));
        click(&mut app, &mut hl, 159.0, 48.0);
        assert!(!english());
        assert_eq!(pages()[0].1, "Tutto in uno");
        assert_eq!(i18n::history("Safe file cleanup"), "Pulizia sicura dei file");
        app.page = PAGE_CLEAN;
        hl.settle(&mut app, 3.0);
        assert!(app.sel.cats[0]);
        click(&mut app, &mut hl, 1020.0, 232.0); // File temporanei utente
        assert!(!app.sel.cats[0], "l'interruttore risponde al clic");
        drop((app, hl));

        let (app, hl) = open();
        assert!(!app.tour_open, "il tour non si ripresenta");
        assert!(!english());
        assert!(!app.sel.cats[0], "la scelta e' ricordata");
        assert!(app.sel.cats[1], "le altre restano invariate");
        drop((app, hl));

        // Pulizia vera nella cartella finta: storico, base e cache dell'analisi.
        let wait = |app: &mut TergoGui, hl: &mut Headless| {
            for _ in 0..600 {
                hl.step(app, 0.05, &[]);
                if app.idle() && !app.want_scan {
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("analisi non terminata");
        };
        let mut app = TergoGui::new(PAGE_HISTORY, Prefs::load(), true);
        let mut hl = Headless::new(1120, 760, 1.0).unwrap();
        app.setup(&mut hl.ctx);
        assert!(app.cached_at.is_none(), "nessuna cache al primo giro");
        wait(&mut app, &mut hl);
        assert!(app.scans.ready(PAGE_ALL));
        std::fs::create_dir_all(dir.join("CrashDumps")).unwrap();
        let dump = dir.join("CrashDumps").join("x.dmp");
        std::fs::write(&dump, vec![0u8; 4096]).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60 * 86_400);
        {
            use std::os::windows::fs::FileTimesExt;
            let times = std::fs::FileTimes::new().set_created(old).set_modified(old);
            std::fs::OpenOptions::new()
                .write(true)
                .open(&dump)
                .unwrap()
                .set_times(times)
                .unwrap();
        }
        let mut cats = [false; 6];
        cats[Cat::Dumps.idx()] = true;
        app.start_steps(
            &hl.ctx,
            vec![Step::Clean {
                cats,
                opts: CleanOptions::default(),
            }],
        );
        wait(&mut app, &mut hl);
        assert!(!dump.exists());
        assert!(app.outcome_open && app.history.freed(now()).0 == 4096);
        assert_eq!(History::load().freed(now()), (4096, 4096), "storico su disco");
        assert_eq!(
            app.history.runs[0].measured,
            tr("Pulizia sicura dei file", "Safe file cleanup")
        );

        // Solo shim orfani: pochi byte, ma la pulizia resta nello storico.
        let npm = dir.join("Roaming").join("npm");
        std::fs::create_dir_all(&npm).unwrap();
        let shim = format!("@\"{}\" %*\r\n", dir.join("sparito").join("app.exe").display());
        std::fs::write(npm.join("tergoprova.cmd"), &shim).unwrap();
        app.start_steps(&hl.ctx, vec![Step::Shims]);
        wait(&mut app, &mut hl);
        assert!(!npm.join("tergoprova.cmd").exists(), "shim spostato");
        let run = &app.history.runs[1];
        assert_eq!((run.freed, run.moved), (0, shim.len() as u64));
        assert_eq!(
            run.measured,
            tr("Shim orfani in quarantena", "Quarantine orphaned shims")
        );
        app.handle(&mut hl.ctx, Act::Snooze);
        hl.step(&mut app, 0.05, &[]);
        drop((app, hl));

        let app = TergoGui::new(PAGE_ALL, Prefs::load(), true);
        assert!(
            app.cached_at.is_some() && !app.scans.blank(PAGE_CLEAN),
            "riapertura: dati subito visibili"
        );
        assert!(!app.scans.ready(PAGE_CLEAN), "ma non utilizzabili per agire");
        assert!((app.snooze_until - now() - 30 * history::DAY - 3600).abs() < 120);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
