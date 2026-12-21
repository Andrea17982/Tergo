//! Motore di analisi e pulizia.
//!
//! Garanzie di sicurezza:
//!  - si toccano solo radici esplicitamente autorizzate (`collect_prep`);
//!  - nessun file viene considerato se modificato o creato meno di `age` fa;
//!  - symlink, junction e altri reparse point non vengono mai seguiti;
//!  - niente `remove_dir_all`: si eliminano singoli file gia' aperti con
//!    successo e si rimuovono solo cartelle vuote;
//!  - per gli aggiornatori si toccano esclusivamente `installer.exe`,
//!    `current.blockmap` e il contenuto della sottocartella `pending`.

use crate::win;
use std::array;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

pub const MIN_AGE_HOURS: u64 = 24;
pub const DEFAULT_AGE_HOURS: u64 = 168;
pub const MAX_AGE_HOURS: u64 = 24 * 365 * 5;
const MAX_DEPTH: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Cat {
    Temp = 0,
    Updater = 1,
    Dumps = 2,
    Browser = 3,
    DevCache = 4,
    Prefetch = 5,
}

pub const CATS: [Cat; 6] = [
    Cat::Temp,
    Cat::Updater,
    Cat::Dumps,
    Cat::Browser,
    Cat::DevCache,
    Cat::Prefetch,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Safety {
    Safe,
    Optional,
}

impl Cat {
    pub fn idx(self) -> usize {
        self as usize
    }

    pub fn key(self) -> &'static str {
        match self {
            Cat::Temp => "temp",
            Cat::Updater => "updater",
            Cat::Dumps => "dumps",
            Cat::Browser => "browser",
            Cat::DevCache => "devcache",
            Cat::Prefetch => "prefetch",
        }
    }

    pub fn parse(text: &str) -> Option<Cat> {
        CATS.iter()
            .copied()
            .find(|cat| cat.key().eq_ignore_ascii_case(text.trim()))
    }

    pub fn title(self) -> &'static str {
        match self {
            Cat::Temp => "File temporanei utente",
            Cat::Updater => "Residui aggiornatori app (*-updater)",
            Cat::Dumps => "Dump di crash e report WER",
            Cat::Browser => "Cache browser e Internet",
            Cat::DevCache => "Cache sviluppatore rigenerabili",
            Cat::Prefetch => "Temp di sistema e Prefetch",
        }
    }

    pub fn safety(self) -> Safety {
        match self {
            Cat::Temp | Cat::Updater | Cat::Dumps | Cat::Browser => Safety::Safe,
            Cat::DevCache | Cat::Prefetch => Safety::Optional,
        }
    }

    pub fn default_selected(self) -> bool {
        self.safety() == Safety::Safe
    }

    pub fn description(self) -> &'static str {
        match self {
            Cat::Temp => {
                "File e cartelle vuote in %LOCALAPPDATA%\\Temp. Quelli in uso o recenti restano."
            }
            Cat::Updater => {
                "Solo installer.exe, current.blockmap e contenuto di pending\\ dentro %LOCALAPPDATA%\\*-updater."
            }
            Cat::Dumps => "Crash dump (*.dmp) e report WER dell'utente.",
            Cat::Browser => {
                "Cache dei profili browser supportati (saltata se il browser e' in esecuzione) e cache Internet Windows."
            }
            Cat::DevCache => {
                "uv, npm, pip, NuGet v3, electron ed electron-builder. Si riscaricano quando servono."
            }
            Cat::Prefetch => {
                "Temp di Windows e file *.pf di Prefetch (amministratore). SysMain non viene toccato."
            }
        }
    }
}

#[derive(Default, Debug, Clone)]
pub struct ScanCat {
    pub eligible_files: u64,
    pub eligible_bytes: u64,
    pub protected_files: u64,
    pub protected_bytes: u64,
    pub errors: u64,
}

#[derive(Default, Debug, Clone)]
pub struct CleanCat {
    pub deleted_files: u64,
    pub deleted_bytes: u64,
    pub deleted_dirs: u64,
    pub protected_files: u64,
    pub protected_bytes: u64,
    pub skipped_locked: u64,
    pub skipped_readonly: u64,
    pub errors: u64,
}

#[derive(Debug, Clone)]
pub struct ScanReport {
    pub cats: [ScanCat; 6],
    pub notes: [Vec<String>; 6],
    pub orphans: Vec<win::OrphanEntry>,
}

#[derive(Debug, Clone)]
pub struct CleanReport {
    pub cats: [CleanCat; 6],
    pub elapsed_ms: u128,
}

#[derive(Default, Debug, Clone, Copy)]
pub struct CleanTotals {
    pub deleted_files: u64,
    pub deleted_bytes: u64,
    pub deleted_dirs: u64,
    pub protected_files: u64,
    pub skipped_locked: u64,
    pub skipped_readonly: u64,
    pub errors: u64,
}

fn empty_array<T: Default>() -> [T; 6] {
    array::from_fn(|_| T::default())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    All,
    Extension(&'static str),
    Updater,
}

#[derive(Clone, Debug)]
struct RootSpec {
    cat: Cat,
    path: PathBuf,
    rule: Rule,
    remove_root_if_empty: bool,
    flatten: bool,
}

struct Prep {
    roots: Vec<RootSpec>,
    notes: [Vec<String>; 6],
}

#[derive(Clone, Debug)]
struct Task {
    cat: Cat,
    path: PathBuf,
    rule: Rule,
}

struct Shell {
    cat: Cat,
    path: PathBuf,
    old: bool,
}

struct RootFinal {
    cat: Cat,
    path: PathBuf,
    old: bool,
}

struct Plan {
    tasks: Vec<Task>,
    shells: Vec<Shell>,
    roots_final: Vec<RootFinal>,
    root_errors: [u64; 6],
}

struct Ctx {
    now: SystemTime,
    age: Duration,
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

fn is_real_dir(path: &Path) -> bool {
    matches!(
        fs::symlink_metadata(path),
        Ok(meta) if meta.is_dir() && !win::is_reparse(&meta)
    )
}

fn is_old(meta: &fs::Metadata, now: SystemTime, age: Duration) -> bool {
    // Il piu' recente tra creazione e ultima modifica: copiare un file vecchio
    // mantenendo la data di modifica non lo rende cancellabile.
    let stamp = match (meta.modified().ok(), meta.created().ok()) {
        (Some(m), Some(c)) => Some(if m >= c { m } else { c }),
        (Some(m), None) => Some(m),
        (None, Some(c)) => Some(c),
        (None, None) => None,
    };
    match stamp {
        Some(t) => now.duration_since(t).map(|d| d >= age).unwrap_or(false),
        None => false,
    }
}

fn file_allowed(rule: Rule, path: &Path) -> bool {
    match rule {
        Rule::All | Rule::Updater => true,
        Rule::Extension(ext) => path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case(ext))
            .unwrap_or(false),
    }
}

fn add_root(
    roots: &mut Vec<RootSpec>,
    cat: Cat,
    path: PathBuf,
    rule: Rule,
    remove_root_if_empty: bool,
    flatten: bool,
) -> bool {
    if is_real_dir(&path) {
        roots.push(RootSpec {
            cat,
            path,
            rule,
            remove_root_if_empty,
            flatten,
        });
        true
    } else {
        false
    }
}

fn add_root_noted(
    prep: &mut Prep,
    label: &str,
    cat: Cat,
    path: PathBuf,
    rule: Rule,
    remove_root_if_empty: bool,
    flatten: bool,
) {
    if is_real_dir(&path) {
        prep.roots.push(RootSpec {
            cat,
            path,
            rule,
            remove_root_if_empty,
            flatten,
        });
        return;
    }
    match fs::symlink_metadata(&path) {
        Ok(meta) if win::is_reparse(&meta) => {
            prep.notes[cat.idx()].push(format!("{label}: collegamento/junction ignorato"));
        }
        Ok(meta) if !meta.is_dir() => {
            prep.notes[cat.idx()].push(format!("{label}: non e' una cartella, ignorato"));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            prep.notes[cat.idx()].push(format!("{label}: accesso negato"));
        }
        Err(_) => {}
    }
}

const CHROMIUM_BROWSERS: [(&str, &[&str], &str); 5] = [
    ("Chrome", &["Google", "Chrome", "User Data"], "chrome.exe"),
    ("Edge", &["Microsoft", "Edge", "User Data"], "msedge.exe"),
    (
        "Brave",
        &["BraveSoftware", "Brave-Browser", "User Data"],
        "brave.exe",
    ),
    ("Vivaldi", &["Vivaldi", "User Data"], "vivaldi.exe"),
    ("Chromium", &["Chromium", "User Data"], "chromium.exe"),
];

const CHROMIUM_PROFILE_CACHES: [&str; 8] = [
    "Cache",
    "Code Cache",
    "GPUCache",
    "ShaderCache",
    "GrShaderCache",
    "DawnCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
];

const CHROMIUM_BASE_CACHES: [&str; 3] = ["ShaderCache", "GrShaderCache", "GraphiteDawnCache"];

fn collect_prep(admin: bool) -> Prep {
    let mut prep = Prep {
        roots: Vec::new(),
        notes: empty_array(),
    };

    let Some(local) = env_path("LOCALAPPDATA") else {
        prep.notes[Cat::Temp.idx()].push("LOCALAPPDATA non disponibile: pulizia annullata".into());
        return prep;
    };
    if !is_real_dir(&local) {
        prep.notes[Cat::Temp.idx()].push("LOCALAPPDATA non valida: pulizia annullata".into());
        return prep;
    }

    // 1. Temp utente: esclusivamente %LOCALAPPDATA%\Temp.
    add_root_noted(
        &mut prep,
        "Temp utente",
        Cat::Temp,
        local.join("Temp"),
        Rule::All,
        false,
        false,
    );

    // 2. Residui aggiornatori: %LOCALAPPDATA%\*-updater.
    let mut updater_count = 0usize;
    match fs::read_dir(&local) {
        Ok(rd) => {
            for entry in rd.flatten() {
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    continue;
                };
                if !name_str.to_ascii_lowercase().ends_with("-updater") {
                    continue;
                }
                let path = entry.path();
                match fs::symlink_metadata(&path) {
                    Ok(meta) if meta.is_dir() && !win::is_reparse(&meta) => {
                        prep.roots.push(RootSpec {
                            cat: Cat::Updater,
                            path,
                            rule: Rule::Updater,
                            remove_root_if_empty: true,
                            flatten: false,
                        });
                        updater_count += 1;
                    }
                    Ok(_) => {}
                    Err(_) => prep.notes[Cat::Updater.idx()].push(format!(
                        "Cartella {name_str}: non accessibile, ignorata"
                    )),
                }
            }
        }
        Err(_) => prep.notes[Cat::Updater.idx()]
            .push("Impossibile leggere %LOCALAPPDATA%: aggiornatori ignorati".into()),
    }
    if updater_count > 0 {
        let noun = if updater_count == 1 { "cartella" } else { "cartelle" };
        prep.notes[Cat::Updater.idx()].push(format!(
            "{updater_count} {noun} *-updater: solo installer.exe, current.blockmap e pending\\"
        ));
    }

    // 3. Dump di crash e report WER dell'utente.
    add_root(
        &mut prep.roots,
        Cat::Dumps,
        local.join("CrashDumps"),
        Rule::Extension("dmp"),
        false,
        false,
    );
    for wer_leaf in ["ReportArchive", "ReportQueue"] {
        add_root(
            &mut prep.roots,
            Cat::Dumps,
            local.join("Microsoft").join("Windows").join("WER").join(wer_leaf),
            Rule::All,
            false,
            false,
        );
    }

    // 4. Cache browser e cache Internet Windows.
    let processes = win::running_processes();
    if processes.is_none() {
        prep.notes[Cat::Browser.idx()].push(
            "Elenco processi non disponibile: cache browser saltate per sicurezza".into(),
        );
    }
    if let Some(ref procs) = processes {
        for (browser, components, process_name) in CHROMIUM_BROWSERS {
            let base = components
                .iter()
                .fold(local.clone(), |acc, part| acc.join(*part));
            if !is_real_dir(&base) {
                continue;
            }
            if procs.contains(process_name) {
                prep.notes[Cat::Browser.idx()].push(format!(
                    "{browser} in esecuzione: cache saltata (chiudilo e rilancia l'analisi)"
                ));
                continue;
            }
            for leaf in CHROMIUM_BASE_CACHES {
                add_root(
                    &mut prep.roots,
                    Cat::Browser,
                    base.join(leaf),
                    Rule::All,
                    false,
                    true,
                );
            }
            let Ok(profiles) = fs::read_dir(&base) else {
                continue;
            };
            for profile in profiles.flatten() {
                let profile_path = profile.path();
                if !is_real_dir(&profile_path) {
                    continue;
                }
                for leaf in CHROMIUM_PROFILE_CACHES {
                    add_root(
                        &mut prep.roots,
                        Cat::Browser,
                        profile_path.join(leaf),
                        Rule::All,
                        false,
                        true,
                    );
                }
            }
        }

        let firefox_profiles = local
            .join("Mozilla")
            .join("Firefox")
            .join("Profiles");
        if is_real_dir(&firefox_profiles) {
            if procs.contains("firefox.exe") {
                prep.notes[Cat::Browser.idx()]
                    .push("Firefox in esecuzione: cache saltata".into());
            } else if let Ok(profiles) = fs::read_dir(&firefox_profiles) {
                for profile in profiles.flatten() {
                    let profile_path = profile.path();
                    if !is_real_dir(&profile_path) {
                        continue;
                    }
                    add_root(
                        &mut prep.roots,
                        Cat::Browser,
                        profile_path.join("cache2"),
                        Rule::All,
                        false,
                        true,
                    );
                }
            }
        }
    }
    add_root(
        &mut prep.roots,
        Cat::Browser,
        local
            .join("Microsoft")
            .join("Windows")
            .join("INetCache"),
        Rule::All,
        false,
        true,
    );

    // 5. Cache sviluppatore rigenerabili (opzionali, mai automatiche).
    let dev_roots: [&[&str]; 6] = [
        &["uv", "cache"],
        &["npm-cache"],
        &["NuGet", "v3-cache"],
        &["electron", "Cache"],
        &["electron-builder", "Cache"],
        &["pip", "Cache"],
    ];
    let mut dev_count = 0usize;
    for components in dev_roots {
        let path = components
            .iter()
            .fold(local.clone(), |acc, part| acc.join(*part));
        if add_root(&mut prep.roots, Cat::DevCache, path, Rule::All, false, true) {
            dev_count += 1;
        }
    }
    if dev_count > 0 {
        prep.notes[Cat::DevCache.idx()].push(
            "Esclusi di proposito: Cargo, Playwright, Unity, Docker, pacchetti NuGet globali".into(),
        );
    }

    // 6. Temp di sistema e Prefetch: solo con privilegi elevati.
    if admin {
        let windows_dir = env_path("SystemRoot")
            .or_else(|| env_path("WINDIR"))
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        add_root_noted(
            &mut prep,
            "Temp di Windows",
            Cat::Prefetch,
            windows_dir.join("Temp"),
            Rule::All,
            false,
            false,
        );
        add_root_noted(
            &mut prep,
            "Prefetch",
            Cat::Prefetch,
            windows_dir.join("Prefetch"),
            Rule::Extension("pf"),
            false,
            false,
        );
        prep.notes[Cat::Prefetch.idx()]
            .push("Solo Temp di Windows e *.pf; SysMain non viene modificato".into());
    } else {
        prep.notes[Cat::Prefetch.idx()]
            .push("Richiede amministratore: premi E (UAC) per abilitarla".into());
    }

    prep
}

fn updater_task(cat: Cat, path: &Path) -> Option<Task> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    let meta = fs::symlink_metadata(path).ok()?;
    if win::is_reparse(&meta) {
        return None;
    }
    let is_artifact = meta.is_file() && (name == "installer.exe" || name == "current.blockmap");
    let is_pending = meta.is_dir() && name == "pending";
    if is_artifact || is_pending {
        Some(Task {
            cat,
            path: path.to_path_buf(),
            rule: Rule::All,
        })
    } else {
        None
    }
}

fn plan(roots: &[RootSpec], now: SystemTime, age: Duration) -> Plan {
    let mut plan = Plan {
        tasks: Vec::new(),
        shells: Vec::new(),
        roots_final: Vec::new(),
        root_errors: [0; 6],
    };
    for root in roots {
        let cat_idx = root.cat.idx();
        let root_meta = match fs::symlink_metadata(&root.path) {
            Ok(meta) => meta,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    plan.root_errors[cat_idx] += 1;
                }
                continue;
            }
        };
        if !root_meta.is_dir() || win::is_reparse(&root_meta) {
            plan.root_errors[cat_idx] += 1;
            continue;
        }
        if root.remove_root_if_empty {
            plan.roots_final.push(RootFinal {
                cat: root.cat,
                path: root.path.clone(),
                old: is_old(&root_meta, now, age),
            });
        }
        let rd = match fs::read_dir(&root.path) {
            Ok(rd) => rd,
            Err(_) => {
                plan.root_errors[cat_idx] += 1;
                continue;
            }
        };
        for entry in rd {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    plan.root_errors[cat_idx] += 1;
                    continue;
                }
            };
            let path = entry.path();

            if root.rule == Rule::Updater {
                if let Some(task) = updater_task(root.cat, &path) {
                    plan.tasks.push(task);
                }
                continue;
            }

            if root.flatten {
                let meta = match fs::symlink_metadata(&path) {
                    Ok(meta) => meta,
                    Err(e) => {
                        if e.kind() != std::io::ErrorKind::NotFound {
                            plan.root_errors[cat_idx] += 1;
                        }
                        continue;
                    }
                };
                if win::is_reparse(&meta) || !meta.is_dir() {
                    plan.tasks.push(Task {
                        cat: root.cat,
                        path,
                        rule: root.rule,
                    });
                    continue;
                }
                let dir_old = is_old(&meta, now, age);
                match fs::read_dir(&path) {
                    Ok(inner) => {
                        let mut had_error = false;
                        for child in inner {
                            match child {
                                Ok(child) => plan.tasks.push(Task {
                                    cat: root.cat,
                                    path: child.path(),
                                    rule: root.rule,
                                }),
                                Err(_) => had_error = true,
                            }
                        }
                        if had_error {
                            plan.root_errors[cat_idx] += 1;
                        }
                        plan.shells.push(Shell {
                            cat: root.cat,
                            path,
                            old: dir_old,
                        });
                    }
                    Err(_) => {
                        // La directory verra' gestita (e conteggiata come errore) dal worker.
                        plan.tasks.push(Task {
                            cat: root.cat,
                            path,
                            rule: root.rule,
                        });
                    }
                }
            } else {
                plan.tasks.push(Task {
                    cat: root.cat,
                    path,
                    rule: root.rule,
                });
            }
        }
    }
    plan
}

fn scan_entry(path: &Path, rule: Rule, ctx: &Ctx, depth: u32, st: &mut ScanCat) {
    if depth > MAX_DEPTH {
        st.errors += 1;
        return;
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                st.errors += 1;
            }
            return;
        }
    };
    if win::is_reparse(&meta) {
        return;
    }
    let file_type = meta.file_type();
    if file_type.is_file() {
        if !file_allowed(rule, path) {
            return;
        }
        if is_old(&meta, ctx.now, ctx.age) {
            st.eligible_files += 1;
            st.eligible_bytes += meta.len();
        } else {
            st.protected_files += 1;
            st.protected_bytes += meta.len();
        }
    } else if file_type.is_dir() {
        match fs::read_dir(path) {
            Ok(rd) => {
                for entry in rd {
                    match entry {
                        Ok(entry) => scan_entry(&entry.path(), rule, ctx, depth + 1, st),
                        Err(_) => st.errors += 1,
                    }
                }
            }
            Err(_) => st.errors += 1,
        }
    }
}

fn remove_empty_dir(path: &Path, st: &mut CleanCat) -> bool {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) => {
            return e.kind() == std::io::ErrorKind::NotFound;
        }
    };
    if win::is_reparse(&meta) || !meta.is_dir() {
        return false;
    }
    match fs::remove_dir(path) {
        Ok(()) => true,
        Err(e) => {
            let code = e.raw_os_error().unwrap_or(0);
            // 145 = ERROR_DIR_NOT_EMPTY, 267 = ERROR_DIRECTORY
            if code == 145 || code == 267 {
                return false;
            }
            if code == 2 || code == 3 {
                return true;
            }
            st.errors += 1;
            false
        }
    }
}

/// Ritorna `true` se il percorso non esiste piu' (cancellato o gia' assente).
fn clean_entry(path: &Path, rule: Rule, ctx: &Ctx, depth: u32, st: &mut CleanCat) -> bool {
    if depth > MAX_DEPTH {
        st.errors += 1;
        return false;
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                return true;
            }
            st.errors += 1;
            return false;
        }
    };
    if win::is_reparse(&meta) {
        return false;
    }
    let file_type = meta.file_type();
    if file_type.is_file() {
        if !file_allowed(rule, path) {
            return false;
        }
        if !is_old(&meta, ctx.now, ctx.age) {
            st.protected_files += 1;
            st.protected_bytes += meta.len();
            return false;
        }
        match win::delete_file_safe(path) {
            win::DeleteOutcome::Deleted => {
                st.deleted_files += 1;
                st.deleted_bytes += meta.len();
                true
            }
            win::DeleteOutcome::Locked => {
                st.skipped_locked += 1;
                false
            }
            win::DeleteOutcome::ReadOnly => {
                st.skipped_readonly += 1;
                false
            }
            win::DeleteOutcome::Missing => true,
            win::DeleteOutcome::Reparse | win::DeleteOutcome::NotAFile => false,
            win::DeleteOutcome::Error(_) => {
                st.errors += 1;
                false
            }
        }
    } else if file_type.is_dir() {
        // Va letto PRIMA di modificare il contenuto: cancellando un figlio la
        // data di modifica della cartella diventerebbe "adesso".
        let dir_old = is_old(&meta, ctx.now, ctx.age);
        let rd = match fs::read_dir(path) {
            Ok(rd) => rd,
            Err(_) => {
                st.errors += 1;
                return false;
            }
        };
        let mut was_empty = true;
        let mut removed_any = false;
        for entry in rd {
            match entry {
                Ok(entry) => {
                    was_empty = false;
                    if clean_entry(&entry.path(), rule, ctx, depth + 1, st) {
                        removed_any = true;
                    }
                }
                Err(_) => {
                    was_empty = false;
                    st.errors += 1;
                }
            }
        }
        if dir_old && (was_empty || removed_any) && remove_empty_dir(path, st) {
            st.deleted_dirs += 1;
            return true;
        }
        false
    } else {
        false
    }
}

fn merge_scan(dst: &mut ScanCat, src: &ScanCat) {
    dst.eligible_files += src.eligible_files;
    dst.eligible_bytes += src.eligible_bytes;
    dst.protected_files += src.protected_files;
    dst.protected_bytes += src.protected_bytes;
    dst.errors += src.errors;
}

fn merge_clean(dst: &mut CleanCat, src: &CleanCat) {
    dst.deleted_files += src.deleted_files;
    dst.deleted_bytes += src.deleted_bytes;
    dst.deleted_dirs += src.deleted_dirs;
    dst.protected_files += src.protected_files;
    dst.protected_bytes += src.protected_bytes;
    dst.skipped_locked += src.skipped_locked;
    dst.skipped_readonly += src.skipped_readonly;
    dst.errors += src.errors;
}

fn run_scan_pool(tasks: &[Task], ctx: &Ctx, workers: usize, stats: &Mutex<[ScanCat; 6]>) {
    if tasks.is_empty() {
        return;
    }
    let next = AtomicUsize::new(0);
    let thread_count = workers.max(1).min(tasks.len());
    std::thread::scope(|scope| {
        for _ in 0..thread_count {
            scope.spawn(|| {
                let mut local: [ScanCat; 6] = empty_array();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= tasks.len() {
                        break;
                    }
                    let task = &tasks[i];
                    scan_entry(&task.path, task.rule, ctx, 0, &mut local[task.cat.idx()]);
                }
                let mut shared = stats.lock().unwrap_or_else(|e| e.into_inner());
                for i in 0..6 {
                    merge_scan(&mut shared[i], &local[i]);
                }
            });
        }
    });
}

fn run_clean_pool(tasks: &[Task], ctx: &Ctx, workers: usize, stats: &Mutex<[CleanCat; 6]>) {
    if tasks.is_empty() {
        return;
    }
    let next = AtomicUsize::new(0);
    let thread_count = workers.max(1).min(tasks.len());
    std::thread::scope(|scope| {
        for _ in 0..thread_count {
            scope.spawn(|| {
                let mut local: [CleanCat; 6] = empty_array();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= tasks.len() {
                        break;
                    }
                    let task = &tasks[i];
                    let _ = clean_entry(&task.path, task.rule, ctx, 0, &mut local[task.cat.idx()]);
                }
                let mut shared = stats.lock().unwrap_or_else(|e| e.into_inner());
                for i in 0..6 {
                    merge_clean(&mut shared[i], &local[i]);
                }
            });
        }
    });
}

fn scan_prepared(
    roots: &[RootSpec],
    notes: [Vec<String>; 6],
    now: SystemTime,
    age: Duration,
    workers: usize,
) -> ScanReport {
    let planned = plan(roots, now, age);
    let stats: Mutex<[ScanCat; 6]> = Mutex::new(empty_array());
    {
        let mut shared = stats.lock().unwrap_or_else(|e| e.into_inner());
        for i in 0..6 {
            shared[i].errors += planned.root_errors[i];
        }
    }
    let ctx = Ctx { now, age };
    run_scan_pool(&planned.tasks, &ctx, workers, &stats);
    ScanReport {
        cats: stats.into_inner().unwrap_or_else(|e| e.into_inner()),
        notes,
        orphans: Vec::new(),
    }
}

fn clean_prepared(
    roots: &[RootSpec],
    now: SystemTime,
    age: Duration,
    workers: usize,
) -> ([CleanCat; 6], u128) {
    let started = Instant::now();
    let planned = plan(roots, now, age);
    let stats: Mutex<[CleanCat; 6]> = Mutex::new(empty_array());
    {
        let mut shared = stats.lock().unwrap_or_else(|e| e.into_inner());
        for i in 0..6 {
            shared[i].errors += planned.root_errors[i];
        }
    }
    let ctx = Ctx { now, age };
    run_clean_pool(&planned.tasks, &ctx, workers, &stats);

    let mut shared = stats.into_inner().unwrap_or_else(|e| e.into_inner());
    for shell in &planned.shells {
        if shell.old && remove_empty_dir(&shell.path, &mut shared[shell.cat.idx()]) {
            shared[shell.cat.idx()].deleted_dirs += 1;
        }
    }
    for root in &planned.roots_final {
        if root.old && remove_empty_dir(&root.path, &mut shared[root.cat.idx()]) {
            shared[root.cat.idx()].deleted_dirs += 1;
        }
    }
    (shared, started.elapsed().as_millis())
}

/// Radice generica per le pulizie aggiuntive (shader cache, dump di sistema)
/// che riusano lo stesso motore sicuro delle categorie principali.
#[derive(Clone, Debug)]
pub struct ExtraRoot {
    pub path: PathBuf,
    pub extension: Option<&'static str>,
    pub flatten: bool,
}

#[derive(Default, Debug, Clone)]
pub struct ExtraScan {
    pub files: u64,
    pub bytes: u64,
}

#[derive(Default, Debug, Clone)]
pub struct ExtraClean {
    pub files: u64,
    pub bytes: u64,
    pub dirs: u64,
    pub protected_files: u64,
    pub locked: u64,
    pub readonly: u64,
    pub errors: u64,
}

fn extra_specs(roots: &[ExtraRoot]) -> Vec<RootSpec> {
    roots
        .iter()
        .filter(|root| is_real_dir(&root.path))
        .map(|root| RootSpec {
            cat: Cat::Temp,
            path: root.path.clone(),
            rule: match root.extension {
                Some(ext) => Rule::Extension(ext),
                None => Rule::All,
            },
            remove_root_if_empty: false,
            flatten: root.flatten,
        })
        .collect()
}

/// Anteprima in sola lettura per radici aggiuntive.
pub fn scan_extra(roots: &[ExtraRoot], age_hours: u64, workers: usize) -> ExtraScan {
    let specs = extra_specs(roots);
    let now = SystemTime::now();
    let age = Duration::from_secs(age_hours.saturating_mul(3600));
    let report = scan_prepared(&specs, empty_array(), now, age, workers);
    let cat = &report.cats[0];
    ExtraScan {
        files: cat.eligible_files,
        bytes: cat.eligible_bytes,
    }
}

/// Pulizia con lo stesso motore sicuro (età, handle, reparse point, sola lettura).
pub fn clean_extra(roots: &[ExtraRoot], age_hours: u64, workers: usize) -> ExtraClean {
    let specs = extra_specs(roots);
    let now = SystemTime::now();
    let age = Duration::from_secs(age_hours.saturating_mul(3600));
    let (cats, _) = clean_prepared(&specs, now, age, workers);
    let cat = &cats[0];
    ExtraClean {
        files: cat.deleted_files,
        bytes: cat.deleted_bytes,
        dirs: cat.deleted_dirs,
        protected_files: cat.protected_files,
        locked: cat.skipped_locked,
        readonly: cat.skipped_readonly,
        errors: cat.errors,
    }
}

/// Analisi completa, in sola lettura, di tutte le categorie.
pub fn scan_all(admin: bool, age_hours: u64, workers: usize) -> ScanReport {
    let prep = collect_prep(admin);
    let now = SystemTime::now();
    let age = Duration::from_secs(age_hours.saturating_mul(3600));
    let mut report = scan_prepared(&prep.roots, prep.notes, now, age, workers);
    report.orphans = win::find_orphan_uninstall_entries();
    report
}

/// Pulizia delle categorie selezionate. Le categorie non selezionate non
/// vengono nemmeno raccolte come radici.
pub fn clean_cats(
    selected: &[bool; 6],
    admin: bool,
    age_hours: u64,
    workers: usize,
) -> CleanReport {
    let prep = collect_prep(admin);
    let roots: Vec<RootSpec> = prep
        .roots
        .into_iter()
        .filter(|root| selected[root.cat.idx()])
        .collect();
    let now = SystemTime::now();
    let age = Duration::from_secs(age_hours.saturating_mul(3600));
    let (cats, elapsed_ms) = clean_prepared(&roots, now, age, workers);
    CleanReport { cats, elapsed_ms }
}

pub fn selected_totals(cats: &[ScanCat; 6], selected: &[bool; 6]) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    for (i, cat) in cats.iter().enumerate() {
        if selected[i] {
            bytes += cat.eligible_bytes;
            files += cat.eligible_files;
        }
    }
    (bytes, files)
}

pub fn clean_totals(cats: &[CleanCat; 6], selected: &[bool; 6]) -> CleanTotals {
    let mut totals = CleanTotals::default();
    for (i, cat) in cats.iter().enumerate() {
        if !selected[i] {
            continue;
        }
        totals.deleted_files += cat.deleted_files;
        totals.deleted_bytes += cat.deleted_bytes;
        totals.deleted_dirs += cat.deleted_dirs;
        totals.protected_files += cat.protected_files;
        totals.skipped_locked += cat.skipped_locked;
        totals.skipped_readonly += cat.skipped_readonly;
        totals.errors += cat.errors;
    }
    totals
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::atomic::AtomicU64;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn fixture(name: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "slimclean-test-{}-{}-{}",
            name,
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cleanup(dir: &Path) {
        let _ = fs::remove_dir_all(dir);
    }

    fn write_file(path: &Path, bytes: usize) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, vec![b'x'; bytes]).unwrap();
    }

    fn future_now() -> SystemTime {
        SystemTime::now() + Duration::from_secs(10 * 24 * 3600)
    }

    fn age_7d() -> Duration {
        Duration::from_secs(7 * 24 * 3600)
    }

    fn spec(cat: Cat, path: &Path, rule: Rule, remove_root: bool, flatten: bool) -> RootSpec {
        RootSpec {
            cat,
            path: path.to_path_buf(),
            rule,
            remove_root_if_empty: remove_root,
            flatten,
        }
    }

    #[test]
    fn scan_filters_extension_and_protects_recent_files() {
        let dir = fixture("scan-filter");
        write_file(&dir.join("a.txt"), 100);
        write_file(&dir.join("b.dmp"), 200);
        write_file(&dir.join("sub").join("c.dmp"), 300);
        let roots = vec![spec(Cat::Dumps, &dir, Rule::Extension("dmp"), false, false)];

        // File appena creati: protetti con soglia 7 giorni.
        let recent = scan_prepared(
            &roots,
            empty_array(),
            SystemTime::now(),
            age_7d(),
            2,
        );
        let cat = &recent.cats[Cat::Dumps.idx()];
        assert_eq!(cat.eligible_files, 0);
        assert_eq!(cat.eligible_bytes, 0);
        assert_eq!(cat.protected_files, 2);
        assert_eq!(cat.protected_bytes, 500);

        // Guardando dal futuro, gli stessi file risultano vecchi; a.txt resta escluso.
        let old = scan_prepared(&roots, empty_array(), future_now(), age_7d(), 2);
        let cat = &old.cats[Cat::Dumps.idx()];
        assert_eq!(cat.eligible_files, 2);
        assert_eq!(cat.eligible_bytes, 500);
        assert_eq!(cat.protected_files, 0);
        cleanup(&dir);
    }

    #[test]
    fn clean_only_old_files_and_keeps_recent_untouched() {
        let dir = fixture("clean-age");
        write_file(&dir.join("old.bin"), 10);
        write_file(&dir.join("old-dir").join("child.bin"), 20);

        // Soglia 7 giorni, orologio reale: tutto e' recente e resta.
        let roots = vec![spec(Cat::Temp, &dir, Rule::All, false, false)];
        let (cats, _) = clean_prepared(&roots, SystemTime::now(), age_7d(), 2);
        assert_eq!(cats[Cat::Temp.idx()].deleted_files, 0);
        assert_eq!(cats[Cat::Temp.idx()].protected_files, 2);
        assert!(dir.join("old.bin").exists());

        // Dal futuro i file sono vecchi: vengono eliminati, le cartelle svuotate rimosse.
        let (cats, _) = clean_prepared(&roots, future_now(), age_7d(), 2);
        assert_eq!(cats[Cat::Temp.idx()].deleted_files, 2);
        assert_eq!(cats[Cat::Temp.idx()].deleted_bytes, 30);
        assert_eq!(cats[Cat::Temp.idx()].deleted_dirs, 1);
        assert!(!dir.join("old.bin").exists());
        assert!(!dir.join("old-dir").exists());
        assert!(dir.exists(), "la radice non va mai rimossa se remove_root_if_empty=false");
        cleanup(&dir);
    }

    #[test]
    fn updater_removes_only_known_artifacts_and_empty_folder() {
        let dir = fixture("updater");
        let app = dir.join("app-updater");
        write_file(&app.join("installer.exe"), 100);
        write_file(&app.join("current.blockmap"), 5);
        write_file(&app.join("pending").join("Setup-1.0.exe"), 50);
        write_file(&app.join("pending").join("update-info.json"), 2);
        write_file(&app.join("keep.txt"), 7);
        write_file(&app.join("other").join("data.bin"), 9);
        let empty_app = dir.join("empty-updater");
        write_file(&empty_app.join("installer.exe"), 30);

        let roots = vec![
            spec(Cat::Updater, &app, Rule::Updater, true, false),
            spec(Cat::Updater, &empty_app, Rule::Updater, true, false),
        ];

        let scan = scan_prepared(&roots, empty_array(), future_now(), age_7d(), 2);
        let sc = &scan.cats[Cat::Updater.idx()];
        assert_eq!(sc.eligible_files, 5, "solo gli artefatti autorizzati vanno contati");
        assert_eq!(sc.eligible_bytes, 100 + 5 + 50 + 2 + 30);

        let (cats, _) = clean_prepared(&roots, future_now(), age_7d(), 2);
        let cc = &cats[Cat::Updater.idx()];
        assert_eq!(cc.deleted_files, 5);
        assert_eq!(cc.deleted_bytes, 187);
        assert_eq!(cc.deleted_dirs, 2, "pending e empty-updater");
        assert!(!app.join("installer.exe").exists());
        assert!(!app.join("current.blockmap").exists());
        assert!(!app.join("pending").exists());
        assert!(!empty_app.exists());
        assert!(app.join("keep.txt").exists());
        assert!(app.join("other").join("data.bin").exists());
        assert!(app.exists(), "app-updater contiene file non autorizzati e resta");
        cleanup(&dir);
    }

    #[test]
    fn updater_keeps_recent_installer() {
        let dir = fixture("updater-recent");
        let app = dir.join("app-updater");
        write_file(&app.join("installer.exe"), 100);
        let roots = vec![spec(Cat::Updater, &app, Rule::Updater, true, false)];
        let (cats, _) = clean_prepared(&roots, SystemTime::now(), age_7d(), 2);
        assert_eq!(cats[Cat::Updater.idx()].deleted_files, 0);
        assert_eq!(cats[Cat::Updater.idx()].protected_files, 1);
        assert!(app.join("installer.exe").exists());
        assert!(app.exists());
        cleanup(&dir);
    }

    #[test]
    fn flattened_root_cleans_children_and_shells() {
        let dir = fixture("flatten");
        write_file(&dir.join("a").join("one.bin"), 10);
        write_file(&dir.join("a").join("b").join("two.bin"), 20);
        write_file(&dir.join("b").join("three.bin"), 30);
        write_file(&dir.join("top.bin"), 40);
        fs::create_dir_all(dir.join("empty")).unwrap();

        let roots = vec![spec(Cat::DevCache, &dir, Rule::All, false, true)];
        let (cats, _) = clean_prepared(&roots, future_now(), age_7d(), 4);
        let cc = &cats[Cat::DevCache.idx()];
        assert_eq!(cc.deleted_files, 4);
        assert_eq!(cc.deleted_bytes, 100);
        // a/b, a, b, empty
        assert_eq!(cc.deleted_dirs, 4);
        assert_eq!(cc.errors, 0);
        assert!(dir.exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        cleanup(&dir);
    }

    #[test]
    fn locked_file_is_skipped_and_removed_after_release() {
        let dir = fixture("locked");
        let locked = dir.join("locked.bin");
        write_file(&locked, 12);
        write_file(&dir.join("free.bin"), 8);

        let handle = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&locked)
            .unwrap();

        let roots = vec![spec(Cat::Temp, &dir, Rule::All, false, false)];
        let (cats, _) = clean_prepared(&roots, future_now(), age_7d(), 1);
        let cc = &cats[Cat::Temp.idx()];
        assert_eq!(cc.deleted_files, 1);
        assert_eq!(cc.skipped_locked, 1);
        assert_eq!(cc.deleted_bytes, 8);
        assert!(locked.exists());
        assert!(!dir.join("free.bin").exists());

        drop(handle);
        let (cats, _) = clean_prepared(&roots, future_now(), age_7d(), 1);
        assert_eq!(cats[Cat::Temp.idx()].deleted_files, 1);
        assert!(!locked.exists());
        cleanup(&dir);
    }

    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn readonly_files_are_skipped() {
        let dir = fixture("readonly");
        let file = dir.join("protetto.bin");
        write_file(&file, 10);
        let mut perms = fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&file, perms).unwrap();

        let roots = vec![spec(Cat::Temp, &dir, Rule::All, false, false)];
        let (cats, _) = clean_prepared(&roots, future_now(), age_7d(), 1);
        let cc = &cats[Cat::Temp.idx()];
        assert_eq!(cc.deleted_files, 0);
        assert_eq!(cc.skipped_readonly, 1);
        assert_eq!(cc.protected_files, 0);
        assert!(file.exists());

        let mut perms = fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(false);
        fs::set_permissions(&file, perms).unwrap();
        cleanup(&dir);
    }

    #[test]
    fn junctions_are_never_followed() {
        let dir = fixture("junction");
        let outside = fixture("junction-target");
        write_file(&outside.join("prezioso.txt"), 50);
        let link = dir.join("link");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let Ok(status) = status else {
            cleanup(&dir);
            cleanup(&outside);
            return;
        };
        if !status.success() {
            cleanup(&dir);
            cleanup(&outside);
            return;
        }
        let link_meta = match fs::symlink_metadata(&link) {
            Ok(meta) => meta,
            Err(_) => {
                cleanup(&dir);
                cleanup(&outside);
                return;
            }
        };
        if !win::is_reparse(&link_meta) {
            cleanup(&dir);
            cleanup(&outside);
            return;
        }
        write_file(&dir.join("old.bin"), 10);

        let roots = vec![spec(Cat::Temp, &dir, Rule::All, false, false)];
        let (cats, _) = clean_prepared(&roots, future_now(), age_7d(), 2);
        assert_eq!(cats[Cat::Temp.idx()].deleted_files, 1);
        assert!(!dir.join("old.bin").exists());
        assert!(link.exists(), "il collegamento stesso non viene rimosso");
        assert!(outside.join("prezioso.txt").exists(), "il bersaglio non va toccato");
        cleanup(&dir);
        cleanup(&outside);
    }
}
