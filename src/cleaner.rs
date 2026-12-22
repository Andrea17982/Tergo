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
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

pub const MIN_AGE_HOURS: u64 = 24;
pub const DEFAULT_AGE_HOURS: u64 = 168;
pub const MAX_AGE_HOURS: u64 = 24 * 365 * 5;
pub const PLAYWRIGHT_MIN_AGE_HOURS: u64 = 24 * 30;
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
                "File e cartelle vuote in %LOCALAPPDATA%\\Temp e SquirrelTemp. Quelli in uso o recenti restano."
            }
            Cat::Updater => {
                "Solo installer.exe, current.blockmap e contenuto di pending\\ dentro %LOCALAPPDATA%\\*-updater."
            }
            Cat::Dumps => "Crash dump (*.dmp), CrashReportClient e report WER dell'utente.",
            Cat::Browser => {
                "Cache di Chrome/Edge/Brave/Vivaldi/Chromium/Arc/Opera/Firefox/LibreWolf/Waterfox/Zen/Floorp, WebView2 (a processo chiuso) e INetCache."
            }
            Cat::DevCache => {
                "uv, npm, pip, NuGet v3, electron di default; extra opt-in: pnpm-cache, yarn, bun, Cargo (.crate), NuGet globali, Playwright, Gradle, go-build, cache ML."
            }
            Cat::Prefetch => {
                "Temp di Windows e file *.pf di Prefetch (amministratore). SysMain non viene toccato."
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum DevTarget {
    Uv = 0,
    Npm = 1,
    Pip = 2,
    NuGetHttp = 3,
    Electron = 4,
    PnpmCache = 5,
    Yarn = 6,
    Bun = 7,
    Cargo = 8,
    NuGetGlobal = 9,
    Playwright = 10,
    Gradle = 11,
    GoBuild = 12,
    MlCache = 13,
}

pub const DEV_TARGET_COUNT: usize = 14;

pub const DEV_TARGETS: [DevTarget; DEV_TARGET_COUNT] = [
    DevTarget::Uv,
    DevTarget::Npm,
    DevTarget::Pip,
    DevTarget::NuGetHttp,
    DevTarget::Electron,
    DevTarget::PnpmCache,
    DevTarget::Yarn,
    DevTarget::Bun,
    DevTarget::Cargo,
    DevTarget::NuGetGlobal,
    DevTarget::Playwright,
    DevTarget::Gradle,
    DevTarget::GoBuild,
    DevTarget::MlCache,
];

impl DevTarget {
    pub fn idx(self) -> usize {
        self as usize
    }

    pub fn key(self) -> &'static str {
        match self {
            DevTarget::Uv => "uv",
            DevTarget::Npm => "npm",
            DevTarget::Pip => "pip",
            DevTarget::NuGetHttp => "nuget-http",
            DevTarget::Electron => "electron",
            DevTarget::PnpmCache => "pnpm-cache",
            DevTarget::Yarn => "yarn",
            DevTarget::Bun => "bun",
            DevTarget::Cargo => "cargo",
            DevTarget::NuGetGlobal => "nuget-global",
            DevTarget::Playwright => "playwright",
            DevTarget::Gradle => "gradle",
            DevTarget::GoBuild => "go-build",
            DevTarget::MlCache => "ml-cache",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DevTarget::Uv => "uv cache",
            DevTarget::Npm => "npm-cache",
            DevTarget::Pip => "pip cache",
            DevTarget::NuGetHttp => "NuGet v3-cache",
            DevTarget::Electron => "Electron / builder",
            DevTarget::PnpmCache => "pnpm cache",
            DevTarget::Yarn => "Yarn cache",
            DevTarget::Bun => "Bun install cache",
            DevTarget::Cargo => "Cargo (.crate)",
            DevTarget::NuGetGlobal => "NuGet pacchetti globali",
            DevTarget::Playwright => "Playwright browser",
            DevTarget::Gradle => "Gradle caches",
            DevTarget::GoBuild => "Go build cache",
            DevTarget::MlCache => "Cache ML (HF/Torch/mpl)",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            DevTarget::Uv => "%LOCALAPPDATA%\\uv\\cache",
            DevTarget::Npm => "%LOCALAPPDATA%\\npm-cache",
            DevTarget::Pip => "%LOCALAPPDATA%\\pip\\Cache",
            DevTarget::NuGetHttp => "%LOCALAPPDATA%\\NuGet\\v3-cache",
            DevTarget::Electron => "%LOCALAPPDATA%\\electron e electron-builder Cache",
            DevTarget::PnpmCache => "%LOCALAPPDATA%\\pnpm-cache (non tocca lo store hardlink)",
            DevTarget::Yarn => "%LOCALAPPDATA%\\Yarn\\Cache",
            DevTarget::Bun => "%USERPROFILE%\\.bun\\install\\cache",
            DevTarget::Cargo => "%USERPROFILE%\\.cargo\\registry\\cache (solo .crate, mai src/bin)",
            DevTarget::NuGetGlobal => "%USERPROFILE%\\.nuget\\packages (riscaricabile)",
            DevTarget::Playwright => "%LOCALAPPDATA%\\ms-playwright (soglia minima 30 giorni)",
            DevTarget::Gradle => "%USERPROFILE%\\.gradle\\caches",
            DevTarget::GoBuild => "%LOCALAPPDATA%\\go-build",
            DevTarget::MlCache => "%USERPROFILE%\\.cache\\{huggingface,torch,matplotlib}",
        }
    }

    pub fn default_selected(self) -> bool {
        matches!(
            self,
            DevTarget::Uv
                | DevTarget::Npm
                | DevTarget::Pip
                | DevTarget::NuGetHttp
                | DevTarget::Electron
        )
    }

    pub fn min_age_hours(self) -> u64 {
        match self {
            DevTarget::Playwright => PLAYWRIGHT_MIN_AGE_HOURS,
            _ => MIN_AGE_HOURS,
        }
    }

    pub fn parse(text: &str) -> Option<DevTarget> {
        let needle = text.trim();
        DEV_TARGETS
            .iter()
            .copied()
            .find(|t| t.key().eq_ignore_ascii_case(needle))
    }
}

pub fn default_dev_selection() -> [bool; DEV_TARGET_COUNT] {
    let mut sel = [false; DEV_TARGET_COUNT];
    for t in DEV_TARGETS {
        sel[t.idx()] = t.default_selected();
    }
    sel
}

pub fn all_dev_selection() -> [bool; DEV_TARGET_COUNT] {
    [true; DEV_TARGET_COUNT]
}

#[derive(Clone, Debug)]
pub struct CleanOptions {
    pub dev_targets: [bool; DEV_TARGET_COUNT],
    /// Sblocca e rimuove i file readonly solo dentro `Cat::DevCache` dopo conferma.
    pub unlock_readonly_devcache: bool,
}

impl Default for CleanOptions {
    fn default() -> Self {
        Self {
            dev_targets: default_dev_selection(),
            unlock_readonly_devcache: false,
        }
    }
}

#[derive(Default, Debug, Clone)]
pub struct DevTargetStat {
    pub present: bool,
    pub eligible_files: u64,
    pub eligible_bytes: u64,
    pub protected_files: u64,
    pub protected_bytes: u64,
    pub readonly_files: u64,
    pub readonly_bytes: u64,
    pub errors: u64,
}

#[derive(Debug, Clone)]
pub struct SkippedRoot {
    pub cat: Cat,
    pub label: String,
    pub reason: String,
}

#[derive(Default, Debug, Clone)]
pub struct ScanCat {
    pub eligible_files: u64,
    pub eligible_bytes: u64,
    pub protected_files: u64,
    pub protected_bytes: u64,
    pub readonly_files: u64,
    pub readonly_bytes: u64,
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
    pub dev_targets: [DevTargetStat; DEV_TARGET_COUNT],
    pub notes: [Vec<String>; 6],
    pub skipped_roots: Vec<SkippedRoot>,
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
    dev_target: Option<DevTarget>,
    min_age: Option<Duration>,
    allow_unlock_readonly: bool,
}

struct Prep {
    roots: Vec<RootSpec>,
    notes: [Vec<String>; 6],
    skipped_roots: Vec<SkippedRoot>,
    dev_present: [bool; DEV_TARGET_COUNT],
}

#[derive(Clone, Debug)]
struct Task {
    cat: Cat,
    path: PathBuf,
    rule: Rule,
    dev_target: Option<DevTarget>,
    min_age: Option<Duration>,
    allow_unlock_readonly: bool,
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

impl Ctx {
    fn effective_age(&self, min_age: Option<Duration>) -> Duration {
        match min_age {
            Some(min) if min > self.age => min,
            _ => self.age,
        }
    }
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

fn make_root(cat: Cat, path: PathBuf, rule: Rule, remove_root_if_empty: bool, flatten: bool) -> RootSpec {
    RootSpec {
        cat,
        path,
        rule,
        remove_root_if_empty,
        flatten,
        dev_target: None,
        min_age: None,
        allow_unlock_readonly: false,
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
        roots.push(make_root(cat, path, rule, remove_root_if_empty, flatten));
        true
    } else {
        false
    }
}

fn add_dev_root(
    prep: &mut Prep,
    target: DevTarget,
    path: PathBuf,
    unlock_readonly: bool,
) -> bool {
    if is_real_dir(&path) {
        let min_age = if target.min_age_hours() > MIN_AGE_HOURS {
            Some(Duration::from_secs(target.min_age_hours() * 3600))
        } else {
            None
        };
        prep.roots.push(RootSpec {
            cat: Cat::DevCache,
            path,
            rule: Rule::All,
            remove_root_if_empty: false,
            flatten: true,
            dev_target: Some(target),
            min_age,
            allow_unlock_readonly: unlock_readonly,
        });
        prep.dev_present[target.idx()] = true;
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
        prep.roots.push(make_root(cat, path, rule, remove_root_if_empty, flatten));
        return;
    }
    match fs::symlink_metadata(&path) {
        Ok(meta) if win::is_reparse(&meta) => {
            let reason = "collegamento/junction ignorato".to_string();
            prep.notes[cat.idx()].push(format!("{label}: {reason}"));
            prep.skipped_roots.push(SkippedRoot {
                cat,
                label: label.to_string(),
                reason,
            });
        }
        Ok(meta) if !meta.is_dir() => {
            let reason = "non e' una cartella, ignorato".to_string();
            prep.notes[cat.idx()].push(format!("{label}: {reason}"));
            prep.skipped_roots.push(SkippedRoot {
                cat,
                label: label.to_string(),
                reason,
            });
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            let reason = "accesso negato".to_string();
            prep.notes[cat.idx()].push(format!("{label}: {reason}"));
            prep.skipped_roots.push(SkippedRoot {
                cat,
                label: label.to_string(),
                reason,
            });
        }
        Err(_) => {}
    }
}

const CHROMIUM_BROWSERS: [(&str, &[&str], &str); 6] = [
    ("Chrome", &["Google", "Chrome", "User Data"], "chrome.exe"),
    ("Edge", &["Microsoft", "Edge", "User Data"], "msedge.exe"),
    (
        "Brave",
        &["BraveSoftware", "Brave-Browser", "User Data"],
        "brave.exe",
    ),
    ("Vivaldi", &["Vivaldi", "User Data"], "vivaldi.exe"),
    ("Chromium", &["Chromium", "User Data"], "chromium.exe"),
    ("Arc", &["Arc", "User Data"], "arc.exe"),
];

const OPERA_BROWSERS: [(&str, &[&str], &str); 2] = [
    ("Opera", &["Opera Software", "Opera Stable"], "opera.exe"),
    (
        "Opera GX",
        &["Opera Software", "Opera GX Stable"],
        "opera.exe",
    ),
];

const GECKO_BROWSERS: [(&str, &[&str], &str); 5] = [
    ("Firefox", &["Mozilla", "Firefox", "Profiles"], "firefox.exe"),
    ("LibreWolf", &["LibreWolf", "Profiles"], "librewolf.exe"),
    ("Waterfox", &["Waterfox", "Profiles"], "waterfox.exe"),
    ("Zen", &["zen", "Profiles"], "zen.exe"),
    ("Floorp", &["Floorp", "Profiles"], "floorp.exe"),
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

fn add_chromium_user_data_roots(roots: &mut Vec<RootSpec>, base: &Path) {
    for leaf in CHROMIUM_BASE_CACHES {
        add_root(roots, Cat::Browser, base.join(leaf), Rule::All, false, true);
    }
    let Ok(profiles) = fs::read_dir(base) else {
        return;
    };
    for profile in profiles.flatten() {
        let profile_path = profile.path();
        if !is_real_dir(&profile_path) {
            continue;
        }
        for leaf in CHROMIUM_PROFILE_CACHES {
            add_root(
                roots,
                Cat::Browser,
                profile_path.join(leaf),
                Rule::All,
                false,
                true,
            );
        }
    }
}

fn add_webview2_profile_roots(roots: &mut Vec<RootSpec>, eb_base: &Path) {
    for leaf in CHROMIUM_BASE_CACHES {
        add_root(roots, Cat::Browser, eb_base.join(leaf), Rule::All, false, true);
    }
    let Ok(entries) = fs::read_dir(eb_base) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name != "default" && !name.starts_with("profile ") {
            continue;
        }
        let profile_path = entry.path();
        if !is_real_dir(&profile_path) {
            continue;
        }
        for leaf in CHROMIUM_PROFILE_CACHES {
            add_root(
                roots,
                Cat::Browser,
                profile_path.join(leaf),
                Rule::All,
                false,
                true,
            );
        }
    }
}

fn collect_prep(admin: bool, opts: &CleanOptions) -> Prep {
    let mut prep = Prep {
        roots: Vec::new(),
        notes: empty_array(),
        skipped_roots: Vec::new(),
        dev_present: [false; DEV_TARGET_COUNT],
    };

    let Some(local) = env_path("LOCALAPPDATA") else {
        let reason = "LOCALAPPDATA non disponibile: pulizia annullata".to_string();
        prep.notes[Cat::Temp.idx()].push(reason.clone());
        prep.skipped_roots.push(SkippedRoot {
            cat: Cat::Temp,
            label: "LOCALAPPDATA".into(),
            reason,
        });
        return prep;
    };
    if !is_real_dir(&local) {
        let reason = "LOCALAPPDATA non valida: pulizia annullata".to_string();
        prep.notes[Cat::Temp.idx()].push(reason.clone());
        prep.skipped_roots.push(SkippedRoot {
            cat: Cat::Temp,
            label: "LOCALAPPDATA".into(),
            reason,
        });
        return prep;
    }

    // 1. Temp utente: %LOCALAPPDATA%\Temp e SquirrelTemp.
    add_root_noted(
        &mut prep,
        "Temp utente",
        Cat::Temp,
        local.join("Temp"),
        Rule::All,
        false,
        false,
    );
    add_root(
        &mut prep.roots,
        Cat::Temp,
        local.join("SquirrelTemp"),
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
                        prep.roots.push(make_root(
                            Cat::Updater,
                            path,
                            Rule::Updater,
                            true,
                            false,
                        ));
                        updater_count += 1;
                    }
                    Ok(_) => {}
                    Err(_) => {
                        let reason = "non accessibile, ignorata".to_string();
                        prep.notes[Cat::Updater.idx()]
                            .push(format!("Cartella {name_str}: {reason}"));
                        prep.skipped_roots.push(SkippedRoot {
                            cat: Cat::Updater,
                            label: name_str.to_string(),
                            reason,
                        });
                    }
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
    add_root(
        &mut prep.roots,
        Cat::Dumps,
        local.join("CrashReportClient"),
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

    // 4. Cache browser, WebView2 e cache Internet Windows.
    let processes = win::running_processes();
    if processes.is_none() {
        let reason = "elenco processi non disponibile: cache browser saltate per sicurezza".to_string();
        prep.notes[Cat::Browser.idx()].push(reason.clone());
        prep.skipped_roots.push(SkippedRoot {
            cat: Cat::Browser,
            label: "Browser / WebView2".into(),
            reason,
        });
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
                let reason = format!("processo {process_name} in esecuzione (chiudilo e rilancia)");
                prep.notes[Cat::Browser.idx()].push(format!("{browser} in esecuzione: cache saltata"));
                prep.skipped_roots.push(SkippedRoot {
                    cat: Cat::Browser,
                    label: browser.to_string(),
                    reason,
                });
                continue;
            }
            add_chromium_user_data_roots(&mut prep.roots, &base);
        }

        // Opera / Opera GX: usano sia %LOCALAPPDATA% (cache) che %APPDATA% (profilo).
        let roaming = env_path("APPDATA");
        let opera_running = procs.contains("opera.exe");
        for (browser, components, process_name) in OPERA_BROWSERS {
            let local_base = components
                .iter()
                .fold(local.clone(), |acc, part| acc.join(*part));
            let roaming_base = roaming
                .as_ref()
                .map(|r| components.iter().fold(r.clone(), |acc, part| acc.join(*part)));
            let local_ok = is_real_dir(&local_base);
            let roaming_ok = roaming_base.as_ref().map(|p| is_real_dir(p)).unwrap_or(false);
            if !local_ok && !roaming_ok {
                continue;
            }
            if opera_running {
                let reason = format!("processo {process_name} in esecuzione (chiudilo e rilancia)");
                prep.notes[Cat::Browser.idx()].push(format!("{browser} in esecuzione: cache saltata"));
                prep.skipped_roots.push(SkippedRoot {
                    cat: Cat::Browser,
                    label: browser.to_string(),
                    reason,
                });
                continue;
            }
            if local_ok {
                for leaf in CHROMIUM_PROFILE_CACHES {
                    add_root(
                        &mut prep.roots,
                        Cat::Browser,
                        local_base.join(leaf),
                        Rule::All,
                        false,
                        true,
                    );
                }
                add_chromium_user_data_roots(&mut prep.roots, &local_base);
            }
            if let Some(ref rb) = roaming_base {
                if roaming_ok {
                    for leaf in CHROMIUM_PROFILE_CACHES {
                        add_root(
                            &mut prep.roots,
                            Cat::Browser,
                            rb.join(leaf),
                            Rule::All,
                            false,
                            true,
                        );
                    }
                    add_chromium_user_data_roots(&mut prep.roots, rb);
                }
            }
        }

        // Browser Gecko: Firefox, LibreWolf, Waterfox, Zen, Floorp.
        for (browser, components, process_name) in GECKO_BROWSERS {
            let profiles_dir = components
                .iter()
                .fold(local.clone(), |acc, part| acc.join(*part));
            if !is_real_dir(&profiles_dir) {
                continue;
            }
            if procs.contains(process_name) {
                let reason = format!("processo {process_name} in esecuzione (chiudilo e rilancia)");
                prep.notes[Cat::Browser.idx()].push(format!("{browser} in esecuzione: cache saltata"));
                prep.skipped_roots.push(SkippedRoot {
                    cat: Cat::Browser,
                    label: browser.to_string(),
                    reason,
                });
                continue;
            }
            if let Ok(profiles) = fs::read_dir(&profiles_dir) {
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

        // WebView2 (EBWebView) di app in %LOCALAPPDATA%\*\EBWebView.
        let mut eb_found = 0usize;
        if let Ok(rd) = fs::read_dir(&local) {
            let webview_running = procs.contains("msedgewebview2.exe");
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if matches!(name.as_str(), "temp" | "packages" | "tergo" | "microsoft") {
                    continue;
                }
                let eb = entry.path().join("EBWebView");
                if !is_real_dir(&eb) {
                    continue;
                }
                eb_found += 1;
                if !webview_running {
                    add_webview2_profile_roots(&mut prep.roots, &eb);
                }
            }
            if eb_found > 0 && webview_running {
                let reason = format!(
                    "msedgewebview2.exe in esecuzione ({eb_found} cartelle EBWebView saltate)"
                );
                prep.notes[Cat::Browser.idx()].push(format!("WebView2: {reason}"));
                prep.skipped_roots.push(SkippedRoot {
                    cat: Cat::Browser,
                    label: "WebView2 (EBWebView)".into(),
                    reason,
                });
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

    // 5. Cache sviluppatore rigenerabili (opzionali, modulari per sottovoce).
    let unlock = opts.unlock_readonly_devcache;
    let user_profile = env_path("USERPROFILE").filter(|p| is_real_dir(p));
    add_dev_root(&mut prep, DevTarget::Uv, local.join("uv").join("cache"), unlock);
    add_dev_root(&mut prep, DevTarget::Npm, local.join("npm-cache"), unlock);
    add_dev_root(&mut prep, DevTarget::Pip, local.join("pip").join("Cache"), unlock);
    add_dev_root(
        &mut prep,
        DevTarget::NuGetHttp,
        local.join("NuGet").join("v3-cache"),
        unlock,
    );
    add_dev_root(
        &mut prep,
        DevTarget::Electron,
        local.join("electron").join("Cache"),
        unlock,
    );
    add_dev_root(
        &mut prep,
        DevTarget::Electron,
        local.join("electron-builder").join("Cache"),
        unlock,
    );
    add_dev_root(
        &mut prep,
        DevTarget::PnpmCache,
        local.join("pnpm-cache"),
        unlock,
    );
    add_dev_root(
        &mut prep,
        DevTarget::Yarn,
        local.join("Yarn").join("Cache"),
        unlock,
    );
    add_dev_root(
        &mut prep,
        DevTarget::Playwright,
        local.join("ms-playwright"),
        unlock,
    );
    add_dev_root(
        &mut prep,
        DevTarget::GoBuild,
        local.join("go-build"),
        unlock,
    );
    if let Some(ref home) = user_profile {
        add_dev_root(
            &mut prep,
            DevTarget::Bun,
            home.join(".bun").join("install").join("cache"),
            unlock,
        );
        add_dev_root(
            &mut prep,
            DevTarget::Cargo,
            home.join(".cargo").join("registry").join("cache"),
            unlock,
        );
        add_dev_root(
            &mut prep,
            DevTarget::NuGetGlobal,
            home.join(".nuget").join("packages"),
            unlock,
        );
        add_dev_root(
            &mut prep,
            DevTarget::Gradle,
            home.join(".gradle").join("caches"),
            unlock,
        );
        for leaf in ["huggingface", "torch", "matplotlib"] {
            add_dev_root(
                &mut prep,
                DevTarget::MlCache,
                home.join(".cache").join(leaf),
                unlock,
            );
        }
    }
    let disabled_present: Vec<&str> = DEV_TARGETS
        .iter()
        .filter(|t| prep.dev_present[t.idx()] && !opts.dev_targets[t.idx()])
        .map(|t| t.key())
        .collect();
    if !disabled_present.is_empty() {
        prep.notes[Cat::DevCache.idx()].push(format!(
            "Sottovoci extra opt-in non selezionate: {} (selezionabili con --dev-extra / D / GUI)",
            disabled_present.join(", ")
        ));
    }
    prep.notes[Cat::DevCache.idx()].push(
        "Mai toccati: Cargo src/bin, store hardlink pnpm, Maven .m2/repository, Unity progetti, Docker volumi"
            .into(),
    );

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
        let reason = "richiede amministratore (usa E / --elevate)".to_string();
        prep.notes[Cat::Prefetch.idx()].push(format!("Richiede amministratore: {reason}"));
        prep.skipped_roots.push(SkippedRoot {
            cat: Cat::Prefetch,
            label: "Temp di Windows / Prefetch".into(),
            reason,
        });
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
            dev_target: None,
            min_age: None,
            allow_unlock_readonly: false,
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
        let eff_age = match root.min_age {
            Some(min) if min > age => min,
            _ => age,
        };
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
                old: is_old(&root_meta, now, eff_age),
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
                        dev_target: root.dev_target,
                        min_age: root.min_age,
                        allow_unlock_readonly: root.allow_unlock_readonly,
                    });
                    continue;
                }
                let dir_old = is_old(&meta, now, eff_age);
                match fs::read_dir(&path) {
                    Ok(inner) => {
                        let mut had_error = false;
                        for child in inner {
                            match child {
                                Ok(child) => plan.tasks.push(Task {
                                    cat: root.cat,
                                    path: child.path(),
                                    rule: root.rule,
                                    dev_target: root.dev_target,
                                    min_age: root.min_age,
                                    allow_unlock_readonly: root.allow_unlock_readonly,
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
                            dev_target: root.dev_target,
                            min_age: root.min_age,
                            allow_unlock_readonly: root.allow_unlock_readonly,
                        });
                    }
                }
            } else {
                plan.tasks.push(Task {
                    cat: root.cat,
                    path,
                    rule: root.rule,
                    dev_target: root.dev_target,
                    min_age: root.min_age,
                    allow_unlock_readonly: root.allow_unlock_readonly,
                });
            }
        }
    }
    plan
}

fn scan_entry(
    path: &Path,
    rule: Rule,
    ctx: &Ctx,
    min_age: Option<Duration>,
    depth: u32,
    st: &mut ScanCat,
) {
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
        let eff_age = ctx.effective_age(min_age);
        if is_old(&meta, ctx.now, eff_age) {
            st.eligible_files += 1;
            st.eligible_bytes += meta.len();
            if meta.file_attributes() & win::FILE_ATTRIBUTE_READONLY != 0 {
                st.readonly_files += 1;
                st.readonly_bytes += meta.len();
            }
        } else {
            st.protected_files += 1;
            st.protected_bytes += meta.len();
        }
    } else if file_type.is_dir() {
        match fs::read_dir(path) {
            Ok(rd) => {
                for entry in rd {
                    match entry {
                        Ok(entry) => scan_entry(&entry.path(), rule, ctx, min_age, depth + 1, st),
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
fn clean_entry(
    path: &Path,
    rule: Rule,
    ctx: &Ctx,
    min_age: Option<Duration>,
    allow_unlock_readonly: bool,
    depth: u32,
    st: &mut CleanCat,
) -> bool {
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
    let eff_age = ctx.effective_age(min_age);
    let file_type = meta.file_type();
    if file_type.is_file() {
        if !file_allowed(rule, path) {
            return false;
        }
        if !is_old(&meta, ctx.now, eff_age) {
            st.protected_files += 1;
            st.protected_bytes += meta.len();
            return false;
        }
        let outcome = match win::delete_file_safe(path) {
            win::DeleteOutcome::ReadOnly if allow_unlock_readonly => {
                if win::clear_readonly(path) {
                    win::delete_file_safe(path)
                } else {
                    win::DeleteOutcome::ReadOnly
                }
            }
            other => other,
        };
        match outcome {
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
        let dir_old = is_old(&meta, ctx.now, eff_age);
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
                    if clean_entry(
                        &entry.path(),
                        rule,
                        ctx,
                        min_age,
                        allow_unlock_readonly,
                        depth + 1,
                        st,
                    ) {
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
    dst.readonly_files += src.readonly_files;
    dst.readonly_bytes += src.readonly_bytes;
    dst.errors += src.errors;
}

fn merge_dev(dst: &mut DevTargetStat, src: &DevTargetStat) {
    dst.present |= src.present;
    dst.eligible_files += src.eligible_files;
    dst.eligible_bytes += src.eligible_bytes;
    dst.protected_files += src.protected_files;
    dst.protected_bytes += src.protected_bytes;
    dst.readonly_files += src.readonly_files;
    dst.readonly_bytes += src.readonly_bytes;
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

fn run_scan_pool(
    tasks: &[Task],
    ctx: &Ctx,
    workers: usize,
    stats: &Mutex<[ScanCat; 6]>,
    dev_stats: &Mutex<[DevTargetStat; DEV_TARGET_COUNT]>,
) {
    if tasks.is_empty() {
        return;
    }
    let next = AtomicUsize::new(0);
    let thread_count = workers.max(1).min(tasks.len());
    std::thread::scope(|scope| {
        for _ in 0..thread_count {
            scope.spawn(|| {
                let mut local: [ScanCat; 6] = empty_array();
                let mut local_dev: [DevTargetStat; DEV_TARGET_COUNT] =
                    array::from_fn(|_| DevTargetStat::default());
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= tasks.len() {
                        break;
                    }
                    let task = &tasks[i];
                    let mut tmp = ScanCat::default();
                    scan_entry(&task.path, task.rule, ctx, task.min_age, 0, &mut tmp);
                    if let Some(target) = task.dev_target {
                        let d = &mut local_dev[target.idx()];
                        d.eligible_files += tmp.eligible_files;
                        d.eligible_bytes += tmp.eligible_bytes;
                        d.protected_files += tmp.protected_files;
                        d.protected_bytes += tmp.protected_bytes;
                        d.readonly_files += tmp.readonly_files;
                        d.readonly_bytes += tmp.readonly_bytes;
                        d.errors += tmp.errors;
                    } else {
                        merge_scan(&mut local[task.cat.idx()], &tmp);
                    }
                }
                let mut shared = stats.lock().unwrap_or_else(|e| e.into_inner());
                for i in 0..6 {
                    merge_scan(&mut shared[i], &local[i]);
                }
                let mut shared_dev = dev_stats.lock().unwrap_or_else(|e| e.into_inner());
                for i in 0..DEV_TARGET_COUNT {
                    merge_dev(&mut shared_dev[i], &local_dev[i]);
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
                    let _ = clean_entry(
                        &task.path,
                        task.rule,
                        ctx,
                        task.min_age,
                        task.allow_unlock_readonly,
                        0,
                        &mut local[task.cat.idx()],
                    );
                }
                let mut shared = stats.lock().unwrap_or_else(|e| e.into_inner());
                for i in 0..6 {
                    merge_clean(&mut shared[i], &local[i]);
                }
            });
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn scan_prepared(
    roots: &[RootSpec],
    notes: [Vec<String>; 6],
    skipped_roots: Vec<SkippedRoot>,
    dev_present: [bool; DEV_TARGET_COUNT],
    selected_dev: &[bool; DEV_TARGET_COUNT],
    now: SystemTime,
    age: Duration,
    workers: usize,
) -> ScanReport {
    let planned = plan(roots, now, age);
    let stats: Mutex<[ScanCat; 6]> = Mutex::new(empty_array());
    let dev_init: [DevTargetStat; DEV_TARGET_COUNT] = array::from_fn(|i| DevTargetStat {
        present: dev_present[i],
        ..DevTargetStat::default()
    });
    let dev_stats: Mutex<[DevTargetStat; DEV_TARGET_COUNT]> = Mutex::new(dev_init);
    {
        let mut shared = stats.lock().unwrap_or_else(|e| e.into_inner());
        for i in 0..6 {
            shared[i].errors += planned.root_errors[i];
        }
    }
    let ctx = Ctx { now, age };
    run_scan_pool(&planned.tasks, &ctx, workers, &stats, &dev_stats);
    let mut cats = stats.into_inner().unwrap_or_else(|e| e.into_inner());
    let dev_targets = dev_stats.into_inner().unwrap_or_else(|e| e.into_inner());
    for target in DEV_TARGETS {
        if selected_dev[target.idx()] {
            let d = &dev_targets[target.idx()];
            let c = &mut cats[Cat::DevCache.idx()];
            c.eligible_files += d.eligible_files;
            c.eligible_bytes += d.eligible_bytes;
            c.protected_files += d.protected_files;
            c.protected_bytes += d.protected_bytes;
            c.readonly_files += d.readonly_files;
            c.readonly_bytes += d.readonly_bytes;
            c.errors += d.errors;
        }
    }
    ScanReport {
        cats,
        dev_targets,
        notes,
        skipped_roots,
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
        .map(|root| {
            make_root(
                Cat::Temp,
                root.path.clone(),
                match root.extension {
                    Some(ext) => Rule::Extension(ext),
                    None => Rule::All,
                },
                false,
                root.flatten,
            )
        })
        .collect()
}

/// Anteprima in sola lettura per radici aggiuntive.
pub fn scan_extra(roots: &[ExtraRoot], age_hours: u64, workers: usize) -> ExtraScan {
    let specs = extra_specs(roots);
    let now = SystemTime::now();
    let age = Duration::from_secs(age_hours.saturating_mul(3600));
    let no_dev = [false; DEV_TARGET_COUNT];
    let report = scan_prepared(
        &specs,
        empty_array(),
        Vec::new(),
        no_dev,
        &no_dev,
        now,
        age,
        workers,
    );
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

/// Radici che la pulizia sicura puo' toccare adesso (comprese le devcache extra):
/// serve a spiegare all'utente chi gestisce una cartella, non a pulire.
pub fn managed_roots(admin: bool) -> Vec<(Cat, PathBuf)> {
    let opts = CleanOptions { dev_targets: all_dev_selection(), ..CleanOptions::default() };
    collect_prep(admin, &opts).roots.into_iter().map(|r| (r.cat, r.path)).collect()
}

/// Analisi completa, in sola lettura, di tutte le categorie con opzioni devcache.
pub fn scan_all_with_opts(
    admin: bool,
    age_hours: u64,
    workers: usize,
    opts: &CleanOptions,
) -> ScanReport {
    let prep = collect_prep(admin, opts);
    let now = SystemTime::now();
    let age = Duration::from_secs(age_hours.saturating_mul(3600));
    let mut report = scan_prepared(
        &prep.roots,
        prep.notes,
        prep.skipped_roots,
        prep.dev_present,
        &opts.dev_targets,
        now,
        age,
        workers,
    );
    report.orphans = win::find_orphan_uninstall_entries();
    report
}

/// Analisi completa, in sola lettura, con le impostazioni predefinite.
pub fn scan_all(admin: bool, age_hours: u64, workers: usize) -> ScanReport {
    scan_all_with_opts(admin, age_hours, workers, &CleanOptions::default())
}

/// Pulizia delle categorie selezionate con opzioni devcache / readonly.
pub fn clean_cats_with_opts(
    selected: &[bool; 6],
    admin: bool,
    age_hours: u64,
    workers: usize,
    opts: &CleanOptions,
) -> CleanReport {
    let prep = collect_prep(admin, opts);
    let roots: Vec<RootSpec> = prep
        .roots
        .into_iter()
        .filter(|root| {
            if !selected[root.cat.idx()] {
                return false;
            }
            match root.dev_target {
                Some(target) => opts.dev_targets[target.idx()],
                None => true,
            }
        })
        .collect();
    let now = SystemTime::now();
    let age = Duration::from_secs(age_hours.saturating_mul(3600));
    let (cats, elapsed_ms) = clean_prepared(&roots, now, age, workers);
    CleanReport { cats, elapsed_ms }
}

/// Pulizia delle categorie selezionate con le impostazioni predefinite.
pub fn clean_cats(
    selected: &[bool; 6],
    admin: bool,
    age_hours: u64,
    workers: usize,
) -> CleanReport {
    clean_cats_with_opts(selected, admin, age_hours, workers, &CleanOptions::default())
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
            "tergo-test-{}-{}-{}",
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
        make_root(cat, path.to_path_buf(), rule, remove_root, flatten)
    }

    fn scan_test(roots: &[RootSpec], now: SystemTime, age: Duration, workers: usize) -> ScanReport {
        let no_dev = [false; DEV_TARGET_COUNT];
        scan_prepared(roots, empty_array(), Vec::new(), no_dev, &no_dev, now, age, workers)
    }

    #[test]
    fn scan_filters_extension_and_protects_recent_files() {
        let dir = fixture("scan-filter");
        write_file(&dir.join("a.txt"), 100);
        write_file(&dir.join("b.dmp"), 200);
        write_file(&dir.join("sub").join("c.dmp"), 300);
        let roots = vec![spec(Cat::Dumps, &dir, Rule::Extension("dmp"), false, false)];

        // File appena creati: protetti con soglia 7 giorni.
        let recent = scan_test(&roots, SystemTime::now(), age_7d(), 2);
        let cat = &recent.cats[Cat::Dumps.idx()];
        assert_eq!(cat.eligible_files, 0);
        assert_eq!(cat.eligible_bytes, 0);
        assert_eq!(cat.protected_files, 2);
        assert_eq!(cat.protected_bytes, 500);

        // Guardando dal futuro, gli stessi file risultano vecchi; a.txt resta escluso.
        let old = scan_test(&roots, future_now(), age_7d(), 2);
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

        let scan = scan_test(&roots, future_now(), age_7d(), 2);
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

    #[test]
    fn devcache_readonly_opt_in_and_playwright_min_age() {
        let dir = fixture("dev-opts");
        let ro_file = dir.join("readonly.dat");
        write_file(&ro_file, 15);
        let mut perms = fs::metadata(&ro_file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&ro_file, perms).unwrap();

        // Con allow_unlock_readonly = false: readonly saltato ma segnalato in scan.
        let mut dev_sel = [false; DEV_TARGET_COUNT];
        dev_sel[DevTarget::Uv.idx()] = true;
        let locked_root = vec![RootSpec {
            cat: Cat::DevCache,
            path: dir.clone(),
            rule: Rule::All,
            remove_root_if_empty: false,
            flatten: true,
            dev_target: Some(DevTarget::Uv),
            min_age: None,
            allow_unlock_readonly: false,
        }];
        let mut present = [false; DEV_TARGET_COUNT];
        present[DevTarget::Uv.idx()] = true;
        let scan = scan_prepared(
            &locked_root,
            empty_array(),
            Vec::new(),
            present,
            &dev_sel,
            future_now(),
            age_7d(),
            1,
        );
        assert_eq!(scan.cats[Cat::DevCache.idx()].readonly_files, 1);
        assert_eq!(scan.cats[Cat::DevCache.idx()].readonly_bytes, 15);

        let (cats, _) = clean_prepared(&locked_root, future_now(), age_7d(), 1);
        assert_eq!(cats[Cat::DevCache.idx()].skipped_readonly, 1);
        assert!(ro_file.exists());

        // Con allow_unlock_readonly = true (solo devcache opt-in): sbloccato ed eliminato.
        let unlock_root = vec![RootSpec {
            allow_unlock_readonly: true,
            ..locked_root[0].clone()
        }];
        let (cats, _) = clean_prepared(&unlock_root, future_now(), age_7d(), 1);
        assert_eq!(cats[Cat::DevCache.idx()].deleted_files, 1);
        assert!(!ro_file.exists());

        // Min_age 30 giorni protegge anche con soglia globale 7 giorni.
        let pw_file = dir.join("browser.bin");
        write_file(&pw_file, 20);
        let pw_root = vec![RootSpec {
            cat: Cat::DevCache,
            path: dir.clone(),
            rule: Rule::All,
            remove_root_if_empty: false,
            flatten: true,
            dev_target: Some(DevTarget::Playwright),
            min_age: Some(Duration::from_secs(PLAYWRIGHT_MIN_AGE_HOURS * 3600)),
            allow_unlock_readonly: false,
        }];
        let (cats, _) = clean_prepared(&pw_root, future_now(), age_7d(), 1);
        assert_eq!(cats[Cat::DevCache.idx()].deleted_files, 0);
        assert_eq!(cats[Cat::DevCache.idx()].protected_files, 1);
        assert!(pw_file.exists());

        let later = SystemTime::now() + Duration::from_secs(40 * 86_400);
        let (cats, _) = clean_prepared(&pw_root, later, age_7d(), 1);
        assert_eq!(cats[Cat::DevCache.idx()].deleted_files, 1);
        assert!(!pw_file.exists());

        assert_eq!(DevTarget::parse("cargo"), Some(DevTarget::Cargo));
        assert_eq!(DevTarget::parse("pnpm-cache"), Some(DevTarget::PnpmCache));
        assert!(!DevTarget::Cargo.default_selected());
        assert!(DevTarget::Uv.default_selected());
        cleanup(&dir);
    }
}
