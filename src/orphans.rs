//! Rilevamento dei residui di app disinstallate in `%APPDATA%` e `%LOCALAPPDATA%`
//! e quarantena reversibile.
//!
//! Un candidato viene proposto solo se:
//!  - non e' una cartella di sistema, di un produttore hardware/software noto o
//!    di uno strumento di sviluppo condiviso;
//!  - non corrisponde a nessuna app installata (registro, Program Files,
//!    Programs, Start Menu, Appx, WinGet, PATH, processi in esecuzione);
//!  - non e' la cartella dati di un'app il cui eseguibile installato vive
//!    dentro AppData (es. Helium in `Local\imput`);
//!  - non e' un progetto presente nelle radici delle unita' fisse (es.
//!    `D:\Demo Game` protegge `DemoGame` / `DemoGameA7`);
//!  - non viene modificata da almeno 30 giorni (o dalla soglia piu' alta).
//!
//! La pulizia non cancella nulla: sposta le cartelle in
//! `%LOCALAPPDATA%\Tergo\Quarantena\batch-<data>` con un manifest, cosi'
//! ogni elemento puo' essere ripristinato nella posizione originale.

use crate::win;
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Inattivita' minima per proporre automaticamente un residuo AppData.
pub const MIN_ORPHAN_IDLE_HOURS: u64 = 24 * 30;
/// Inattivita' minima per le voci "in forse" (produttori noti, nomi generici).
pub const QUESTIONABLE_IDLE_HOURS: u64 = 24 * 90;
const MAX_DEPTH: u32 = 64;

/// Produttori software noti che possono lasciare cartelle anche senza app
/// registrate: non vengono mai proposti automaticamente, solo "in forse".
const AMBIGUOUS_VENDOR_TOKENS: &[&str] = &["adobe", "mozilla"];
/// Nomi troppo generici per decidere automaticamente.
const GENERIC_APP_NAMES: &[&str] = &["client", "desktop", "electron"];

const GENERIC_TOKENS: &[&str] = &[
    "com",
    "io",
    "org",
    "net",
    "github",
    "www",
    "app",
    "apps",
    "application",
    "applications",
    "client",
    "desktop",
    "electron",
    "data",
    "cache",
    "caches",
    "temp",
    "temporary",
    "default",
    "user",
    "users",
    "home",
    "system",
    "windows",
    "common",
    "shared",
    "package",
    "packages",
    "program",
    "programs",
    "software",
    "service",
    "services",
    "helper",
    "runtime",
    "tools",
    "tool",
    "update",
    "updater",
    "setup",
    "installer",
    "portable",
    "files",
    "file",
    "docs",
    "documents",
    "library",
    "libraries",
];

/// Token di produttori/servizi di sistema: una cartella che li contiene non
/// viene mai proposta automaticamente.
/// Note: `history`, `speech`, `vs revo group` e `metaxr` restano protetti da
/// `EXACT_SKIP` senza bloccare nomi estranei che contengono parole brevi.
const PROTECTED_TOKENS: &[&str] = &[
    "microsoft",
    "windows",
    "google",
    "mozilla",
    "adobe",
    "nvidia",
    "intel",
    "amd",
    "realtek",
    "lenovo",
    "hp",
    "hewlett",
    "dell",
    "alienware",
    "asus",
    "samsung",
    "apple",
    "dolby",
    "xerox",
    "razer",
    "logi",
    "logitech",
    "goodix",
    "synaptics",
    "steam",
    "valve",
    "docker",
    "wsl",
    "sentry",
    "squirrel",
    "comms",
    "connecteddevicesplatform",
    "isolatedstorage",
    "publishers",
    "crashdumps",
    "d3dscache",
    "virtualstore",
    "placeholdertilelogofolder",
    "identityservice",
    "identitynexusintegration",
    "toastnotificationmanagercompat",
    "peerdistrepub",
    "tergo",
    "proteus",
];

const JETBRAINS_IDE_PREFIXES: &[&str] = &[
    "intellijidea",
    "pycharm",
    "webstorm",
    "rider",
    "clion",
    "goland",
    "rustrover",
    "datagrip",
    "phpstorm",
    "rubymine",
    "dataspell",
];

/// Nomi (in minuscolo) di cartelle di tooling/sistema che non sono residui di
/// app disinstallate: cache sviluppatore, SDK, progetti in build, ecc.
const EXACT_SKIP: &[&str] = &[
    "temp",
    "packages",
    "programs",
    "npm",
    "npm-cache",
    "uv",
    "pip",
    "nuget",
    "node-gyp",
    "create-next-app-nodejs",
    "nextjs-nodejs",
    "checkpoint-nodejs",
    "prisma",
    "prisma-nodejs",
    "swc",
    "tauri",
    "vitest",
    "deno",
    "electron",
    "electron-builder",
    "ms-playwright",
    "azurefunctionstools",
    "com.vercel.cli",
    "github cli",
    "copilot",
    "github-copilot",
    "claude-cli-nodejs",
    "opencode",
    "main.kts.compiled.cache",
    "kotlin",
    "android",
    "dbg",
    "symbols",
    "symbolsourcesymbols",
    "sourceserver",
    "vs revo group",
    "packagemanagement",
    "package cache",
    "winutil",
    "ngrok",
    "metaxr",
    "squirreltemp",
    "crashdumps",
    "d3dscache",
    "connecteddevicesplatform",
    "isolatedstorage",
    "virtualstore",
    "history",
    "comms",
    "publishers",
    "speech",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaseKind {
    Roaming,
    Local,
}

impl BaseKind {
    pub fn label(self) -> &'static str {
        match self {
            BaseKind::Roaming => "Roaming",
            BaseKind::Local => "Local",
        }
    }
}

#[derive(Clone, Debug)]
pub struct OrphanCandidate {
    pub base: BaseKind,
    pub name: String,
    /// Sotto-cartella intermedia (es. `Google` per i profili Android Studio).
    pub subpath: Option<&'static str>,
    pub path: PathBuf,
    pub bytes: u64,
    pub files: u64,
    pub idle_days: u64,
    pub hints: Vec<&'static str>,
}

impl OrphanCandidate {
    pub fn display_path(&self) -> String {
        match self.subpath {
            Some(parent) => format!("{}\\{}\\{}", self.base.label(), parent, self.name),
            None => format!("{}\\{}", self.base.label(), self.name),
        }
    }

    /// Etichetta usata nel manifest e nella quarantena per ricostruire il
    /// percorso originale mostrato all'utente.
    fn manifest_kind(&self) -> String {
        match self.subpath {
            Some(parent) => format!("{}\\{}", self.base.label(), parent),
            None => self.base.label().to_string(),
        }
    }

    pub fn hint_label(&self) -> String {
        if self.hints.is_empty() {
            "-".to_string()
        } else {
            self.hints.join(", ")
        }
    }
}

#[derive(Clone, Debug)]
pub struct QuestionableItem {
    pub candidate: OrphanCandidate,
    pub reason: &'static str,
}

#[derive(Clone, Debug)]
pub struct SkippedFolder {
    pub base: BaseKind,
    pub name: String,
    pub subpath: Option<&'static str>,
    pub reason: String,
}

impl SkippedFolder {
    pub fn display_path(&self) -> String {
        match self.subpath {
            Some(parent) => format!("{}\\{}\\{}", self.base.label(), parent, self.name),
            None => format!("{}\\{}", self.base.label(), self.name),
        }
    }
}

#[derive(Clone, Debug)]
pub struct OrphanShim {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
    pub idle_days: u64,
}

#[derive(Clone, Debug, Default)]
pub struct OrphanScanOptions {
    /// Abbassa la soglia di visualizzazione delle voci "in forse" da 90 a 30 giorni.
    /// Non influisce sui residui automatici (sempre >= 30 giorni) ne' sposta nulla da solo.
    pub include_recent_questionable: bool,
}

#[derive(Clone, Debug, Default)]
pub struct OrphanReport {
    pub candidates: Vec<OrphanCandidate>,
    /// Voci in forse: mai spostate automaticamente, solo dopo risposta affermativa
    /// dell'utente nella pulizia completa guidata o nella GUI.
    pub questionable: Vec<QuestionableItem>,
    /// Shim `.cmd/.bat` i cui target su unita' montate non esistono piu'.
    pub orphan_shims: Vec<OrphanShim>,
    /// Cartelle AppData escluse e motivo esatto (usato da `--explain`, `D` e GUI).
    pub skipped: Vec<SkippedFolder>,
    pub notes: Vec<String>,
}

impl OrphanReport {
    pub fn totals(&self) -> (u64, u64) {
        (self.bytes(), self.files())
    }

    pub fn bytes(&self) -> u64 {
        self.candidates.iter().map(|c| c.bytes).sum()
    }

    pub fn files(&self) -> u64 {
        self.candidates.iter().map(|c| c.files).sum()
    }
}

/// Giorni di inattivita' richiesti per la quarantena automatica dei residui.
pub fn orphan_min_idle_days(age_hours: u64) -> u64 {
    age_hours.max(MIN_ORPHAN_IDLE_HOURS).div_ceil(24)
}

fn tokenize(raw: &str) -> (Vec<String>, String) {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            current.push(ch.to_ascii_lowercase());
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    let compact = tokens.concat();
    (tokens, compact)
}

struct NameEvidence {
    raw: String,
    tokens: HashSet<String>,
    compact: String,
}

struct Evidence {
    names: Vec<NameEvidence>,
    /// Solo app realmente registrate (registro Uninstall, Appx/Store, WinGet):
    /// usate per distinguere i produttori con un'app presente dai residui "in forse".
    registered_names: Vec<NameEvidence>,
    /// Comandi eseguibili trovati in PATH e directory simili: stem -> percorsi reali.
    /// Il percorso serve a scartare prove "circolari" (exe dentro la stessa cartella
    /// candidata, come `Local\Unity\bin\unity.exe` in PATH).
    tools: HashMap<String, Vec<PathBuf>>,
    /// Shim `.cmd/.bat` (es. `%APPDATA%\npm\vecchio-tool.cmd`) che puntano a file mancanti.
    orphan_shims: Vec<PathBuf>,
    owned_local: HashSet<String>,
    owned_roaming: HashSet<String>,
    generic: HashSet<&'static str>,
    protected: HashSet<&'static str>,
    exact_skip: HashSet<&'static str>,
    user_skip: HashSet<String>,
}

impl Evidence {
    fn new() -> Evidence {
        Evidence {
            names: Vec::new(),
            registered_names: Vec::new(),
            tools: HashMap::new(),
            orphan_shims: Vec::new(),
            owned_local: HashSet::new(),
            owned_roaming: HashSet::new(),
            generic: GENERIC_TOKENS.iter().copied().collect(),
            protected: PROTECTED_TOKENS.iter().copied().collect(),
            exact_skip: EXACT_SKIP.iter().copied().collect(),
            user_skip: HashSet::new(),
        }
    }

    fn add_name(&mut self, raw: &str) {
        let (tokens, compact) = tokenize(raw);
        if tokens.is_empty() {
            return;
        }
        self.names.push(NameEvidence {
            raw: raw.trim().to_string(),
            tokens: tokens.into_iter().collect(),
            compact,
        });
    }

    fn add_registered_name(&mut self, raw: &str) {
        let (tokens, compact) = tokenize(raw);
        if tokens.is_empty() {
            return;
        }
        self.registered_names.push(NameEvidence {
            raw: raw.trim().to_string(),
            tokens: tokens.into_iter().collect(),
            compact,
        });
    }

    fn add_tool_stem(&mut self, stem: &str, path: &Path) {
        let (_, compact) = tokenize(stem);
        if compact.len() >= 2 {
            self.tools.entry(compact).or_default().push(path.to_path_buf());
        }
    }

    /// Restituisce il motivo esatto per cui la cartella va protetta, oppure `None`.
    /// `candidate_path` esclude dal confronto i comandi che vivono dentro la
    /// cartella candidata stessa (prova circolare).
    fn protection_reason(&self, name: &str, candidate_path: Option<&Path>) -> Option<String> {
        let lower = name.to_lowercase();
        let (tokens, compact) = tokenize(name);
        if tokens.is_empty() {
            return Some("nome senza token alfanumerici".into());
        }
        if let Some(tok) = tokens.iter().find(|t| self.protected.contains(t.as_str())) {
            return Some(format!("token protetto '{tok}'"));
        }
        if self.exact_skip.contains(lower.as_str()) {
            return Some("tooling/sistema noto (EXACT_SKIP)".into());
        }
        if self.user_skip.contains(&lower) {
            return Some("esclusione locale (esclusioni.txt)".into());
        }
        // Le cartelle *-updater sono gestite dalla categoria aggiornatori.
        if lower.ends_with("-updater") {
            return Some("cartella aggiornatori (*-updater, categoria 2)".into());
        }
        let significant: Vec<&String> = tokens
            .iter()
            .filter(|t| {
                !self.generic.contains(t.as_str()) && t.chars().any(|c| c.is_ascii_alphabetic())
            })
            .collect();
        if significant.is_empty() {
            return Some("solo token generici".into());
        }
        if let Some(paths) = self.tools.get(&compact) {
            let ext_tool = paths.iter().find(|tool_path| match candidate_path {
                Some(candidate) => !path_is_within(tool_path, candidate),
                None => true,
            });
            if let Some(tool_path) = ext_tool {
                let leaf = tool_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&compact);
                return Some(format!("comando in PATH: '{leaf}'"));
            }
        }
        for ev in &self.names {
            if ev.compact == compact {
                return Some(format!("corrisponde a '{}' (match esatto)", ev.raw));
            }
            if significant
                .iter()
                .all(|token| ev.tokens.contains(token.as_str()))
            {
                return Some(format!("corrisponde a '{}' (token in comune)", ev.raw));
            }
            let min_len = ev.compact.len().min(compact.len());
            if min_len >= 7
                && (ev.compact.starts_with(&compact) || compact.starts_with(&ev.compact))
            {
                return Some(format!(
                    "corrisponde a '{}' (prefisso >= 7 caratteri)",
                    ev.raw
                ));
            }
        }
        None
    }

    #[cfg(test)]
    fn folder_is_protected(&self, name: &str, candidate_path: Option<&Path>) -> bool {
        self.protection_reason(name, candidate_path).is_some()
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

fn normalize_win_path(raw: &str) -> String {
    raw.trim()
        .trim_matches('"')
        .replace('/', "\\")
        .to_lowercase()
}

/// Se `path` sta dentro `base` (es. `%LOCALAPPDATA%`), restituisce il nome del
/// primo componente dopo `base`, in minuscolo.
fn top_component_under(path: &Path, base: &Path) -> Option<String> {
    let base_norm = normalize_win_path(&base.to_string_lossy());
    let path_norm = normalize_win_path(&path.to_string_lossy());
    let prefix = format!("{}\\", base_norm.trim_end_matches('\\'));
    let rest = path_norm.strip_prefix(&prefix)?;
    let top = rest.split('\\').next().unwrap_or("");
    if top.is_empty() || top == "." || top == ".." {
        None
    } else {
        Some(top.to_string())
    }
}

fn mark_owned_path(ev: &mut Evidence, raw_path: &str, local: &Path, roaming: &Path) {
    let cleaned = raw_path.trim().trim_matches('"').trim();
    if cleaned.is_empty() {
        return;
    }
    let path = Path::new(cleaned);
    if let Some(top) = top_component_under(path, local) {
        ev.owned_local.insert(top);
    }
    if let Some(top) = top_component_under(path, roaming) {
        ev.owned_roaming.insert(top);
    }
}

fn exe_stem_from_command(command: &str) -> Option<String> {
    let lower = command.to_lowercase();
    let idx = lower.find(".exe")?;
    let end = idx + 4;
    let before = &command[..end];
    let start = before
        .rfind(['\\', '/', '"'])
        .map(|i| i + 1)
        .unwrap_or(0);
    let stem = before[start..end - 4].trim_matches('"').trim();
    if stem.is_empty() {
        None
    } else {
        Some(stem.to_string())
    }
}

fn collect_uninstall_key(
    ev: &mut Evidence,
    root: win::HKEY,
    view: u32,
    local: &Path,
    roaming: &Path,
) {
    let path = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    let Some(key) = win::RegKey::open(root, view, path) else {
        return;
    };
    for subkey_name in key.subkeys() {
        let Some(entry) = key.subkey(&subkey_name) else {
            continue;
        };
        if let Some(display) = entry.get_string("DisplayName") {
            ev.add_name(&display);
            ev.add_registered_name(&display);
        }
        if let Some(location) = entry.get_string("InstallLocation") {
            let cleaned = location.trim().trim_matches('"').trim();
            if !cleaned.is_empty() {
                if let Some(folder) = Path::new(cleaned).file_name().and_then(|s| s.to_str()) {
                    ev.add_name(folder);
                }
                mark_owned_path(ev, cleaned, local, roaming);
            }
        }
        if let Some(icon) = entry.get_string("DisplayIcon") {
            if let Some(stem) = exe_stem_from_command(&icon) {
                ev.add_name(&stem);
            }
        }
    }
}

fn add_dir_names(ev: &mut Evidence, dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if let Some(name) = entry.file_name().to_str() {
            ev.add_name(name);
        }
    }
}

fn add_shortcuts(ev: &mut Evidence, dir: &Path, depth: u32) {
    if depth > 6 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if win::is_reparse(&meta) {
            continue;
        }
        if meta.is_dir() {
            add_shortcuts(ev, &path, depth + 1);
        } else if meta.is_file() {
            let lower = entry.file_name().to_string_lossy().to_lowercase();
            if lower.ends_with(".lnk") || lower.ends_with(".url") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    ev.add_name(stem);
                }
            }
        }
    }
}

/// Vero se `path` coincide con `base` o sta al suo interno (case-insensitive).
fn path_is_within(path: &Path, base: &Path) -> bool {
    let p = normalize_win_path(&path.to_string_lossy());
    let b = normalize_win_path(&base.to_string_lossy());
    let b = b.trim_end_matches('\\');
    p == b || p.starts_with(&format!("{b}\\"))
}

fn add_tools_from_dir(ev: &mut Evidence, dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        if !matches!(ext.as_deref(), Some("exe" | "cmd" | "bat" | "com")) {
            continue;
        }
        // Gli shim .cmd/.bat generati dai package manager possono restare dopo
        // la cancellazione del progetto: se tutti i path a cui puntano non
        // esistono, non sono prova di un'app installata (es. vecchio-tool.cmd).
        if matches!(ext.as_deref(), Some("cmd" | "bat")) && !cmd_shim_is_live(&path, dir) {
            ev.orphan_shims.push(path);
            continue;
        }
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            ev.add_tool_stem(stem, &path);
        }
    }
}

fn expand_cmd_dir_vars(segment: &str, dir: &Path) -> String {
    let dir_slash = format!("{}\\", dir.to_string_lossy().trim_end_matches('\\'));
    let mut out = segment.to_string();
    for var in ["%~dp0", "%dp0%"] {
        if out.to_ascii_lowercase().contains(var) {
            // Sostituzione case-insensitive senza dipendenze.
            let lower = out.to_ascii_lowercase();
            let mut rebuilt = String::new();
            let mut last = 0usize;
            while let Some(pos) = lower[last..].find(var) {
                let start = last + pos;
                rebuilt.push_str(&out[last..start]);
                rebuilt.push_str(&dir_slash);
                last = start + var.len();
            }
            rebuilt.push_str(&out[last..]);
            out = rebuilt;
        }
    }
    out
}

fn looks_like_windows_path(segment: &str) -> bool {
    let s = segment.trim().trim_matches('"');
    if s.is_empty() || s.contains('%') {
        return false;
    }
    let b = s.as_bytes();
    let absolute = (b.len() > 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/'))
        || s.starts_with("\\\\");
    if !absolute {
        return false;
    }
    let leaf = s.rsplit(['\\', '/']).next().unwrap_or("");
    leaf.contains('.') || !leaf.is_empty()
}

/// Uno shim `.cmd/.bat` è "vivo" se almeno uno dei percorsi tra virgolette a cui
/// punta esiste (o sta su un'unità attualmente non montata/rete). Se non contiene
/// percorsi riconoscibili, resta protetto per prudenza; se punta solo a file
/// mancanti su unità presenti, è orfano.
fn cmd_shim_is_live(path: &Path, dir: &Path) -> bool {
    let Ok(bytes) = fs::read(path) else {
        return true;
    };
    if bytes.len() > 65_536 {
        return true;
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut saw_candidate = false;
    let mut rest = text.as_ref();
    while let Some(start) = rest.find('"') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('"') else {
            break;
        };
        let raw_segment = &after[..end];
        let expanded = expand_cmd_dir_vars(raw_segment, dir);
        if looks_like_windows_path(&expanded) {
            saw_candidate = true;
            let cleaned = expanded.trim().trim_matches('"');
            let target = Path::new(cleaned);
            if target.exists() {
                return true;
            }
            // Se l'unita' (es. disco esterno o share rete) non e' montata, non segnalare orfano.
            let b = cleaned.as_bytes();
            if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' {
                let drive_root = format!("{}:\\", (b[0] as char).to_ascii_uppercase());
                if !Path::new(&drive_root).exists() {
                    return true;
                }
            } else if cleaned.starts_with("\\\\") {
                return true;
            }
        }
        rest = &after[end + 1..];
    }
    !saw_candidate
}

fn add_packages_prefix(ev: &mut Evidence, raw: &str) {
    let prefix = raw.split('_').next().unwrap_or(raw);
    let pretty = prefix.replace('.', " ");
    ev.add_name(&pretty);
    ev.add_registered_name(&pretty);
}

fn parse_user_exclusions(text: &str) -> HashSet<String> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_lowercase)
        .collect()
}

/// Carica eventuali esclusioni locali dell'utente da
/// `%LOCALAPPDATA%\Tergo\esclusioni.txt` (una cartella per riga, `#` per commenti).
fn load_user_exclusions(local: &Path) -> HashSet<String> {
    let path = local.join("Tergo").join("esclusioni.txt");
    fs::read_to_string(path)
        .map(|text| parse_user_exclusions(&text))
        .unwrap_or_default()
}

fn collect_evidence(local: &Path, roaming: &Path) -> Option<Evidence> {
    let mut ev = Evidence::new();
    ev.user_skip = load_user_exclusions(local);

    // 1. App installate nel registro (tre viste).
    collect_uninstall_key(&mut ev, win::hkey_current_user(), win::VIEW_64, local, roaming);
    collect_uninstall_key(&mut ev, win::hkey_current_user(), win::VIEW_32, local, roaming);
    collect_uninstall_key(&mut ev, win::hkey_local_machine(), win::VIEW_64, local, roaming);
    collect_uninstall_key(&mut ev, win::hkey_local_machine(), win::VIEW_32, local, roaming);

    // 2. Cartelle dei programmi installati.
    let mut program_roots: Vec<PathBuf> = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(p) = env_path(var) {
            if !program_roots.iter().any(|existing| existing == &p) {
                add_dir_names(&mut ev, &p);
                program_roots.push(p);
            }
        }
    }
    add_dir_names(&mut ev, &local.join("Programs"));

    // 3. Collegamenti nel menu Start (utente e comune).
    add_shortcuts(
        &mut ev,
        &roaming
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs"),
        0,
    );
    if let Some(program_data) = env_path("ProgramData") {
        add_shortcuts(
            &mut ev,
            &program_data
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
            0,
        );
    }

    // 4. Pacchetti Appx/Store e WinGet.
    if let Ok(rd) = fs::read_dir(local.join("Packages")) {
        for entry in rd.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                add_packages_prefix(&mut ev, name);
            }
        }
    }
    if let Ok(rd) = fs::read_dir(
        local
            .join("Microsoft")
            .join("WinGet")
            .join("Packages"),
    ) {
        for entry in rd.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                add_packages_prefix(&mut ev, name);
            }
        }
    }

    // 5. Eseguibili nei percorsi PATH e nelle directory di comandi piu' comuni.
    //    PATH puo' contenere molte copie di System32: deduplico e salto le
    //    directory di Windows (solo tool di sistema, non app utente).
    let windows_norm = env_path("SystemRoot")
        .or_else(|| env_path("WINDIR"))
        .map(|p| normalize_win_path(&p.to_string_lossy()));
    let mut seen_path_dirs: HashSet<String> = HashSet::new();
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let norm = normalize_win_path(&dir.to_string_lossy());
            if norm.is_empty() || !seen_path_dirs.insert(norm.clone()) {
                continue;
            }
            if let Some(win) = &windows_norm {
                if norm == *win || norm.starts_with(&format!("{win}\\")) {
                    continue;
                }
            }
            add_tools_from_dir(&mut ev, &dir);
        }
    }
    if let Some(profile) = env_path("USERPROFILE") {
        for rel in [
            [".local", "bin"],
            [".cargo", "bin"],
        ] {
            add_tools_from_dir(&mut ev, &profile.join(rel[0]).join(rel[1]));
        }
    }
    add_tools_from_dir(
        &mut ev,
        &local.join("Microsoft").join("WinGet").join("Links"),
    );
    add_tools_from_dir(&mut ev, &roaming.join("npm"));

    // 6. Radici delle unita' fisse: nomi di progetto/cartelle di primo livello
    //    (es. D:\Demo Game protegge DemoGame / DemoGameA7).
    for root in win::fixed_drive_roots() {
        let Ok(rd) = fs::read_dir(&root) else {
            continue;
        };
        for entry in rd.flatten() {
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.is_dir() && !win::is_reparse(&meta) {
                if let Some(name) = entry.file_name().to_str() {
                    ev.add_name(name);
                }
            }
        }
    }

    // 7. Processi in esecuzione: nomi e cartelle AppData che contengono l'exe.
    let processes = win::running_process_paths()?;
    for (name, path) in processes {
        if let Some(stem) = Path::new(&name).file_stem().and_then(|s| s.to_str()) {
            ev.add_name(stem);
        }
        mark_owned_path(&mut ev, &path.to_string_lossy(), local, roaming);
    }

    Some(ev)
}

#[derive(Default)]
struct TreeStats {
    bytes: u64,
    files: u64,
    latest: Option<SystemTime>,
    save_hint: bool,
    profile_hint: bool,
    exports_hint: bool,
    incomplete: bool,
}

fn update_latest(latest: &mut Option<SystemTime>, stamp: Option<SystemTime>) {
    if let Some(t) = stamp {
        *latest = Some(match *latest {
            Some(cur) if cur >= t => cur,
            _ => t,
        });
    }
}

fn scan_tree(path: &Path, depth: u32, st: &mut TreeStats) {
    if depth > MAX_DEPTH {
        st.incomplete = true;
        return;
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                st.incomplete = true;
            }
            return;
        }
    };
    if win::is_reparse(&meta) {
        return;
    }
    update_latest(&mut st.latest, meta.modified().ok());
    update_latest(&mut st.latest, meta.created().ok());

    let file_type = meta.file_type();
    if file_type.is_file() {
        st.files += 1;
        st.bytes += meta.len();
        if depth <= 7 {
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                match name.to_ascii_lowercase().as_str() {
                    "prefs.js" | "key4.db" | "logins.json" => st.profile_hint = true,
                    _ => {}
                }
            }
        }
        return;
    }
    if !file_type.is_dir() {
        return;
    }
    if (1..=7).contains(&depth) {
        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
            match name.to_ascii_lowercase().as_str() {
                "saves" | "saved" | "savedata" | "minecraftworlds" => st.save_hint = true,
                "profiles" | "imapmail" => st.profile_hint = true,
                "exports" => st.exports_hint = true,
                _ => {}
            }
        }
    }
    match fs::read_dir(path) {
        Ok(rd) => {
            for entry in rd {
                match entry {
                    Ok(entry) => scan_tree(&entry.path(), depth + 1, st),
                    Err(_) => st.incomplete = true,
                }
            }
        }
        Err(_) => st.incomplete = true,
    }
}

fn inspect_candidate_reason(
    base: BaseKind,
    name: &str,
    path: &Path,
    now: SystemTime,
    idle_hours: u64,
    subpath: Option<&'static str>,
) -> Result<OrphanCandidate, String> {
    let meta = fs::symlink_metadata(path).map_err(|_| "accesso negato o non presente".to_string())?;
    if !meta.is_dir() || win::is_reparse(&meta) {
        return Err("reparse point o non e' una cartella".to_string());
    }
    let mut stats = TreeStats::default();
    scan_tree(path, 0, &mut stats);
    if stats.incomplete {
        return Err("lettura incompleta (accesso negato o profondita' > 64)".to_string());
    }
    let latest = stats
        .latest
        .ok_or_else(|| "data ultima modifica non leggibile".to_string())?;
    let age = now.duration_since(latest).unwrap_or(Duration::ZERO);
    let min_age = Duration::from_secs(idle_hours.saturating_mul(3600));
    if age < min_age {
        let idle_days = age.as_secs() / 86_400;
        let req_days = idle_hours.div_ceil(24);
        return Err(format!(
            "sotto soglia di inattivita' ({idle_days} g < {req_days} g)"
        ));
    }
    let mut hints = Vec::new();
    if stats.save_hint {
        hints.push("salvataggi");
    }
    if stats.profile_hint {
        hints.push("profilo");
    }
    if stats.exports_hint {
        hints.push("esportazioni");
    }
    Ok(OrphanCandidate {
        base,
        name: name.to_string(),
        subpath,
        path: path.to_path_buf(),
        bytes: stats.bytes,
        files: stats.files,
        idle_days: age.as_secs() / 86_400,
        hints,
    })
}

fn inspect_candidate_at(
    base: BaseKind,
    name: &str,
    path: &Path,
    now: SystemTime,
    idle_hours: u64,
    subpath: Option<&'static str>,
) -> Option<OrphanCandidate> {
    inspect_candidate_reason(base, name, path, now, idle_hours, subpath).ok()
}

#[cfg(test)]
fn inspect_candidate(
    base: BaseKind,
    name: &str,
    path: &Path,
    now: SystemTime,
    idle_hours: u64,
) -> Option<OrphanCandidate> {
    inspect_candidate_at(base, name, path, now, idle_hours, None)
}

fn extract_json_string(text: &str, key: &str) -> Option<String> {
    let marker = format!("\"{key}\"");
    let idx = text.find(&marker)?;
    let rest = &text[idx + marker.len()..];
    let after_colon = &rest[rest.find(':')? + 1..];
    let quote_start = after_colon.find('"')?;
    let after_quote = &after_colon[quote_start + 1..];
    let quote_end = after_quote.find('"')?;
    let value = after_quote[..quote_end].trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// Nomi cartella dati (`dataDirectoryName`) delle versioni di Android Studio
/// realmente installate, lette da `product-info.json` sotto Program Files.
fn active_android_studio_data_dirs() -> Vec<String> {
    let mut active: Vec<String> = Vec::new();
    let mut roots: Vec<PathBuf> = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(root) = env_path(var) {
            if !roots.iter().any(|existing| existing == &root) {
                roots.push(root);
            }
        }
    }
    for root in roots {
        let android_dir = root.join("Android");
        let Ok(rd) = fs::read_dir(&android_dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_dir() || win::is_reparse(&meta) {
                continue;
            }
            let name_lower = entry.file_name().to_string_lossy().to_lowercase();
            if !name_lower.starts_with("android studio") {
                continue;
            }
            let Ok(info) = fs::read_to_string(path.join("product-info.json")) else {
                continue;
            };
            if let Some(data_dir) = extract_json_string(&info, "dataDirectoryName") {
                active.push(data_dir.to_lowercase());
            }
        }
    }
    active.sort();
    active.dedup();
    active
}

/// Nomi cartella dati (`dataDirectoryName`) delle versioni degli IDE JetBrains
/// realmente installate, lette da `product-info.json`.
fn active_jetbrains_data_dirs(local: &Path) -> Vec<String> {
    let mut active: Vec<String> = Vec::new();
    let mut roots: Vec<PathBuf> = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(root) = env_path(var) {
            let jb = root.join("JetBrains");
            if !roots.iter().any(|existing| existing == &jb) {
                roots.push(jb);
            }
        }
    }
    roots.push(local.join("Programs"));
    roots.push(local.join("Programs").join("JetBrains"));
    for root in roots {
        let Ok(rd) = fs::read_dir(&root) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_dir() || win::is_reparse(&meta) {
                continue;
            }
            let Ok(info) = fs::read_to_string(path.join("product-info.json")) else {
                continue;
            };
            if let Some(data_dir) = extract_json_string(&info, "dataDirectoryName") {
                active.push(data_dir.to_lowercase());
            }
        }
    }
    active.sort();
    active.dedup();
    active
}

fn is_versioned_jetbrains_dir(name: &str) -> bool {
    let lower = name.to_lowercase();
    JETBRAINS_IDE_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        && lower.chars().any(|c| c.is_ascii_digit())
}

fn collect_orphan_shim_info(paths: &[PathBuf], now: SystemTime) -> Vec<OrphanShim> {
    let mut seen = HashSet::new();
    let mut shims = Vec::new();
    for path in paths {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let key = path.to_string_lossy().to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            continue;
        };
        if !meta.is_file() || win::is_reparse(&meta) {
            continue;
        }
        let stamp = match (meta.modified().ok(), meta.created().ok()) {
            (Some(m), Some(c)) => Some(if m >= c { m } else { c }),
            (Some(m), None) => Some(m),
            (None, Some(c)) => Some(c),
            (None, None) => None,
        };
        let idle_days = stamp
            .and_then(|t| now.duration_since(t).ok())
            .map(|d| d.as_secs() / 86_400)
            .unwrap_or(0);
        shims.push(OrphanShim {
            path: path.clone(),
            name,
            bytes: meta.len(),
            idle_days,
        });
    }
    shims.sort_by_key(|a| a.name.to_lowercase());
    shims
}

/// Analisi in sola lettura dei residui AppData con opzioni. Non modifica nulla.
pub fn scan_orphans_with_opts(
    age_hours: u64,
    workers: usize,
    opts: &OrphanScanOptions,
) -> OrphanReport {
    let mut report = OrphanReport::default();
    let Some(local) = env_path("LOCALAPPDATA") else {
        report
            .notes
            .push("LOCALAPPDATA non disponibile: revisione residui saltata".into());
        return report;
    };
    let Some(roaming) = env_path("APPDATA") else {
        report
            .notes
            .push("APPDATA non disponibile: revisione residui saltata".into());
        return report;
    };
    for (label, dir) in [("LOCALAPPDATA", &local), ("APPDATA", &roaming)] {
        match fs::symlink_metadata(dir) {
            Ok(meta) if (meta.is_dir() || meta.is_file()) && !win::is_reparse(&meta) => {}
            _ => {
                report
                    .notes
                    .push(format!("{label} non valida: revisione residui saltata"));
                return report;
            }
        }
    }

    let Some(evidence) = collect_evidence(&local, &roaming) else {
        report.notes.push(
            "Impossibile verificare i processi in esecuzione: revisione residui saltata per sicurezza"
                .into(),
        );
        return report;
    };
    let now = SystemTime::now();
    report.orphan_shims = collect_orphan_shim_info(&evidence.orphan_shims, now);
    if !report.orphan_shims.is_empty() {
        let names: Vec<&str> = report
            .orphan_shims
            .iter()
            .map(|s| s.name.as_str())
            .take(8)
            .collect();
        report.notes.push(format!(
            "Shim di comandi orfani (target mancante, spostabili in quarantena da L/GUI): {}",
            names.join(", ")
        ));
    }

    let idle_hours = age_hours.max(MIN_ORPHAN_IDLE_HOURS);

    // Filtro economico prima di qualunque lettura ricorsiva.
    let mut dirs_to_inspect: Vec<(BaseKind, String, PathBuf)> = Vec::new();
    for (base, dir) in [(BaseKind::Roaming, &roaming), (BaseKind::Local, &local)] {
        let rd = match fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(_) => {
                report.notes.push(format!(
                    "Impossibile leggere {}: residui parziali",
                    dir.display()
                ));
                continue;
            }
        };
        for entry in rd.flatten() {
            let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
                continue;
            };
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_dir() {
                continue;
            }
            if win::is_reparse(&meta) {
                report.skipped.push(SkippedFolder {
                    base,
                    name,
                    subpath: None,
                    reason: "collegamento/junction (reparse point)".into(),
                });
                continue;
            }
            if let Some(reason) = evidence.protection_reason(&name, Some(&path)) {
                report.skipped.push(SkippedFolder {
                    base,
                    name,
                    subpath: None,
                    reason,
                });
                continue;
            }
            let lower = name.to_lowercase();
            let owned = match base {
                BaseKind::Roaming => &evidence.owned_roaming,
                BaseKind::Local => &evidence.owned_local,
            };
            if owned.contains(&lower) {
                report.skipped.push(SkippedFolder {
                    base,
                    name,
                    subpath: None,
                    reason: "cartella di installazione/processo attivo in AppData".into(),
                });
                continue;
            }
            dirs_to_inspect.push((base, name, path));
        }
    }

    // Regola mirata Android Studio: le cartelle dati delle versioni NON
    // installate sotto Local\Google e Roaming\Google sono residui di vecchie
    // installazioni. La versione attiva (product-info.json) non viene mai
    // inclusa; le altre richiedono comunque inattivita' >= 30 giorni.
    let active_android = active_android_studio_data_dirs();
    if !active_android.is_empty() {
        for (base, dir) in [(BaseKind::Roaming, &roaming), (BaseKind::Local, &local)] {
            let google_dir = dir.join("Google");
            let Ok(rd) = fs::read_dir(&google_dir) else {
                continue;
            };
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.to_lowercase().starts_with("androidstudio") {
                    continue;
                }
                if active_android.contains(&name.to_lowercase()) {
                    report.skipped.push(SkippedFolder {
                        base,
                        name,
                        subpath: Some("Google"),
                        reason: "versione Android Studio attiva (product-info.json)".into(),
                    });
                    continue;
                }
                let path = entry.path();
                match inspect_candidate_reason(
                    base,
                    &name,
                    &path,
                    now,
                    idle_hours,
                    Some("Google"),
                ) {
                    Ok(candidate) => report.candidates.push(candidate),
                    Err(reason) => report.skipped.push(SkippedFolder {
                        base,
                        name,
                        subpath: Some("Google"),
                        reason,
                    }),
                }
            }
        }
    }

    // Regola mirata JetBrains (stesso principio product-info.json):
    // proposta solo se almeno un IDE JetBrains installato e' verificabile.
    let active_jb = active_jetbrains_data_dirs(&local);
    if !active_jb.is_empty() {
        for (base, dir) in [(BaseKind::Roaming, &roaming), (BaseKind::Local, &local)] {
            let jb_dir = dir.join("JetBrains");
            let Ok(rd) = fs::read_dir(&jb_dir) else {
                continue;
            };
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !is_versioned_jetbrains_dir(&name) {
                    continue;
                }
                if active_jb.contains(&name.to_lowercase()) {
                    report.skipped.push(SkippedFolder {
                        base,
                        name,
                        subpath: Some("JetBrains"),
                        reason: "versione IDE JetBrains attiva (product-info.json)".into(),
                    });
                    continue;
                }
                let path = entry.path();
                match inspect_candidate_reason(
                    base,
                    &name,
                    &path,
                    now,
                    idle_hours,
                    Some("JetBrains"),
                ) {
                    Ok(candidate) => report.candidates.push(candidate),
                    Err(reason) => report.skipped.push(SkippedFolder {
                        base,
                        name,
                        subpath: Some("JetBrains"),
                        reason,
                    }),
                }
            }
        }
    }

    // Misurazione di dimensioni e date in parallelo sui candidati rimasti.
    if !dirs_to_inspect.is_empty() {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let thread_count = workers.max(1).min(dirs_to_inspect.len());
        let collected: std::sync::Mutex<Vec<OrphanCandidate>> =
            std::sync::Mutex::new(Vec::new());
        let skipped_inspected: std::sync::Mutex<Vec<SkippedFolder>> =
            std::sync::Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..thread_count {
                scope.spawn(|| {
                    let mut local_cands = Vec::new();
                    let mut local_skips = Vec::new();
                    loop {
                        let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if idx >= dirs_to_inspect.len() {
                            break;
                        }
                        let (base, name, path) = &dirs_to_inspect[idx];
                        match inspect_candidate_reason(*base, name, path, now, idle_hours, None) {
                            Ok(candidate) => local_cands.push(candidate),
                            Err(reason) => local_skips.push(SkippedFolder {
                                base: *base,
                                name: name.clone(),
                                subpath: None,
                                reason,
                            }),
                        }
                    }
                    collected
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .extend(local_cands);
                    skipped_inspected
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .extend(local_skips);
                });
            }
        });
        report
            .candidates
            .extend(collected.into_inner().unwrap_or_else(|e| e.into_inner()));
        report
            .skipped
            .extend(skipped_inspected.into_inner().unwrap_or_else(|e| e.into_inner()));
    }

    report.candidates.sort_by(|a, b| {
        b.bytes
            .cmp(&a.bytes)
            .then_with(|| a.display_path().cmp(&b.display_path()))
    });
    report.skipped.sort_by_key(|a| a.display_path());
    report.questionable =
        collect_questionable(&local, &roaming, &evidence, now, idle_hours, opts);
    report
}

/// Analisi in sola lettura dei residui AppData con opzioni predefinite.
pub fn scan_orphans(age_hours: u64, workers: usize) -> OrphanReport {
    scan_orphans_with_opts(age_hours, workers, &OrphanScanOptions::default())
}

/// Voci "in forse": produttori noti senza app registrate, nomi generici,
/// tooling di sviluppo pesante e backup `*_bak` di pacchetti Store.
/// Non vengono mai spostate automaticamente.
fn collect_questionable(
    local: &Path,
    roaming: &Path,
    evidence: &Evidence,
    now: SystemTime,
    idle_hours: u64,
    opts: &OrphanScanOptions,
) -> Vec<QuestionableItem> {
    let mut items: Vec<QuestionableItem> = Vec::new();
    let q_idle = if opts.include_recent_questionable {
        idle_hours.max(MIN_ORPHAN_IDLE_HOURS)
    } else {
        idle_hours.max(QUESTIONABLE_IDLE_HOURS)
    };

    for (base, dir) in [(BaseKind::Roaming, roaming), (BaseKind::Local, local)] {
        let Ok(rd) = fs::read_dir(dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
                continue;
            };
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_dir() || win::is_reparse(&meta) {
                continue;
            }
            let lower = name.to_lowercase();
            let owned = match base {
                BaseKind::Roaming => &evidence.owned_roaming,
                BaseKind::Local => &evidence.owned_local,
            };
            if owned.contains(&lower) {
                continue;
            }

            if GENERIC_APP_NAMES.contains(&lower.as_str()) {
                // Local\electron e' la cache di download degli sviluppatori,
                // gestita dalla categoria devcache: non e' un profilo app.
                if base == BaseKind::Local && lower == "electron" {
                    continue;
                }
                let reason = match lower.as_str() {
                    "client" => {
                        "nome generico 'Client': profilo di app Electron/Chromium non identificata; possibile residuo di un'app rimossa oppure dato di un'app portatile ancora usata."
                    }
                    "desktop" => {
                        "nome generico 'desktop': profilo Electron non associabile con certezza a un'app; possibile residuo di app disinstallata o dato di app portatile."
                    }
                    _ => {
                        "profilo Electron generico: nessuna app associata univoca; possibile residuo di un'app di test o rimossa."
                    }
                };
                if let Some(candidate) =
                    inspect_candidate_at(base, &name, &path, now, q_idle, None)
                {
                    items.push(QuestionableItem { candidate, reason });
                }
                continue;
            }

            // Produttori noti "ambigui": in forse solo se nessuna app di quel
            // produttore risulta registrata (registro/Appx/WinGet).
            let (tokens, _) = tokenize(&name);
            let vendor_tokens: Vec<&str> = tokens
                .iter()
                .filter(|token| AMBIGUOUS_VENDOR_TOKENS.contains(&token.as_str()))
                .map(|s| s.as_str())
                .collect();
            if vendor_tokens.is_empty() {
                continue;
            }
            if evidence
                .registered_names
                .iter()
                .any(|registered| vendor_tokens.iter().any(|t| registered.tokens.contains(*t)))
            {
                continue;
            }
            let reason = if vendor_tokens.contains(&"adobe") {
                "cartella di produttore noto (Adobe) ma nessuna app Adobe risulta registrata: probabile residuo di Creative Cloud/installer; potrebbe servire a un'app portatile o Store non rilevata."
            } else {
                "cartella di produttore noto (Mozilla) ma nessun Firefox/Thunderbird risulta registrato: possibile profilo residuo; potrebbe servire a un'app portatile."
            };
            if let Some(candidate) = inspect_candidate_at(base, &name, &path, now, q_idle, None) {
                items.push(QuestionableItem { candidate, reason });
            }
        }
    }

    // Tooling pesante di Visual Studio: non e' un residuo di app disinstallata,
    // ma se non usi Azure Functions puo' essere conveniente sacrificarlo.
    let azure = local.join("AzureFunctionsTools");
    if let Some(candidate) = inspect_candidate_at(
        BaseKind::Local,
        "AzureFunctionsTools",
        &azure,
        now,
        q_idle,
        None,
    ) {
        items.push(QuestionableItem {
            candidate,
            reason: "tooling Azure Functions di Visual Studio (non e' un residuo di app disinstallata): se usi quel workload verra' riscaricato; se non lo usi libera spazio.",
        });
    }

    // Backup di pacchetti Store: cartelle `*_bak` dentro Local\Packages.
    let packages = local.join("Packages");
    if let Ok(rd) = fs::read_dir(&packages) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.to_lowercase().ends_with("_bak") {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_dir() || win::is_reparse(&meta) {
                continue;
            }
            if let Some(candidate) = inspect_candidate_at(
                BaseKind::Local,
                &name,
                &path,
                now,
                idle_hours,
                Some("Packages"),
            ) {
                items.push(QuestionableItem {
                    candidate,
                    reason: "cartella _bak di pacchetto Store: backup/residuo di un pacchetto non piu' attivo (es. Minecraft Bedrock); nessun pacchetto installato usa questo nome.",
                });
            }
        }
    }

    items.sort_by(|a, b| {
        b.candidate
            .bytes
            .cmp(&a.candidate.bytes)
            .then_with(|| a.candidate.display_path().cmp(&b.candidate.display_path()))
    });
    items
}

// ---------------------------------------------------------------------------
// Quarantena reversibile
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct QuarantineItem {
    pub batch: String,
    pub rel_dir: String,
    pub kind: String,
    pub source: PathBuf,
    pub bytes: u64,
    pub files: u64,
}

impl QuarantineItem {
    pub fn original_label(&self) -> String {
        let leaf = self
            .source
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "?".to_string());
        if self.kind.is_empty() {
            self.source.display().to_string()
        } else {
            format!("{}\\{}", self.kind, leaf)
        }
    }

    pub fn batch_label(&self) -> String {
        self.batch
            .strip_prefix("batch-")
            .unwrap_or(&self.batch)
            .to_string()
    }
}

#[derive(Clone, Debug, Default)]
pub struct QuarantineMoveResult {
    pub batch: String,
    pub batch_dir: PathBuf,
    pub moved: Vec<String>,
    pub failed: Vec<(String, String)>,
    pub moved_bytes: u64,
    pub moved_files: u64,
}

/// Elemento esterno (file o cartella, es. sessione CLI AI) da spostare in
/// quarantena con la stessa gestione manifest/ripristino dei residui AppData.
#[derive(Clone, Debug)]
pub struct ExternalQuarantineItem {
    pub source: PathBuf,
    pub display: String,
    pub kind: String,
    pub bytes: u64,
    pub files: u64,
}

struct MoveSpec {
    source: PathBuf,
    label: String,
    kind: String,
    rel_kind: String,
    bytes: u64,
    files: u64,
}

#[derive(Clone, Debug, Default)]
pub struct QuarantineActionResult {
    pub done: Vec<String>,
    pub failed: Vec<(String, String)>,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Clone, Debug)]
struct ManifestEntry {
    rel_dir: String,
    kind: String,
    source: PathBuf,
    bytes: u64,
    files: u64,
}

const MANIFEST_NAME: &str = "manifest.tsv";

pub fn quarantine_root() -> Option<PathBuf> {
    env_path("LOCALAPPDATA").map(|local| local.join("Tergo").join("Quarantena"))
}

fn escape_field(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

fn unescape_field(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn sanitize_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim_end_matches([' ', '.']).to_string();
    if trimmed.is_empty() {
        return "cartella".to_string();
    }
    trimmed.chars().take(80).collect()
}

fn safe_rel_dir(rel_dir: &str) -> bool {
    if rel_dir.is_empty() || rel_dir == "." || rel_dir == ".." {
        return false;
    }
    let mut components = Path::new(rel_dir).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn safe_batch_name(batch: &str) -> bool {
    batch.starts_with("batch-") && safe_rel_dir(batch)
}

fn write_manifest(batch_dir: &Path, entries: &[ManifestEntry]) -> io::Result<()> {
    let mut text = String::new();
    for entry in entries {
        text.push_str(&escape_field(&entry.rel_dir));
        text.push('\t');
        text.push_str(&escape_field(&entry.kind));
        text.push('\t');
        text.push_str(&escape_field(&entry.source.to_string_lossy()));
        text.push('\t');
        text.push_str(&entry.bytes.to_string());
        text.push('\t');
        text.push_str(&entry.files.to_string());
        text.push('\n');
    }
    let path = batch_dir.join(MANIFEST_NAME);
    check_manifest(&path)?;
    fs::write(path, text)
}

/// Il manifest deve essere un file vero: mai leggere o scrivere tramite un link.
fn check_manifest(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() || win::is_reparse(&meta) => {
            Err(io::Error::other("manifest non valido"))
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn read_manifest(batch_dir: &Path) -> io::Result<Vec<ManifestEntry>> {
    let path = batch_dir.join(MANIFEST_NAME);
    check_manifest(&path)?;
    let text = fs::read_to_string(path)?;
    let mut entries = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 5 {
            continue;
        }
        let rel_dir = unescape_field(fields[0]);
        let kind = unescape_field(fields[1]);
        let source = PathBuf::from(unescape_field(fields[2]));
        if !safe_rel_dir(&rel_dir) {
            continue;
        }
        let Ok(bytes) = fields[3].parse::<u64>() else {
            continue;
        };
        let Ok(files) = fields[4].parse::<u64>() else {
            continue;
        };
        entries.push(ManifestEntry {
            rel_dir,
            kind,
            source,
            bytes,
            files,
        });
    }
    Ok(entries)
}

fn unique_batch_dir(root: &Path, stamp: &str) -> PathBuf {
    let base = root.join(format!("batch-{stamp}"));
    if !base.exists() {
        return base;
    }
    for n in 2..10_000u32 {
        let candidate = root.join(format!("batch-{stamp}-{n}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    let fallback = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    root.join(format!("batch-{stamp}-{fallback}"))
}

fn quarantine_into(
    root: &Path,
    items: &[OrphanCandidate],
    stamp: &str,
) -> QuarantineMoveResult {
    let specs: Vec<MoveSpec> = items
        .iter()
        .map(|item| MoveSpec {
            source: item.path.clone(),
            label: item.display_path(),
            kind: item.manifest_kind(),
            rel_kind: item.base.label().to_string(),
            bytes: item.bytes,
            files: item.files,
        })
        .collect();
    quarantine_specs_into(root, &specs, stamp)
}

fn quarantine_specs_into(
    root: &Path,
    specs: &[MoveSpec],
    stamp: &str,
) -> QuarantineMoveResult {
    let mut result = QuarantineMoveResult::default();
    if specs.is_empty() {
        return result;
    }
    if let Err(e) = fs::create_dir_all(root) {
        result
            .failed
            .push(("quarantena".into(), format!("creazione cartella non riuscita: {e}")));
        return result;
    }
    let batch_dir = unique_batch_dir(root, stamp);
    if let Err(e) = fs::create_dir(&batch_dir) {
        result
            .failed
            .push(("quarantena".into(), format!("creazione lotto non riuscita: {e}")));
        return result;
    }

    let mut entries: Vec<ManifestEntry> = Vec::new();
    for (idx, item) in specs.iter().enumerate() {
        let label = item.label.clone();
        let meta = match fs::symlink_metadata(&item.source) {
            Ok(meta) => meta,
            Err(_) => {
                result
                    .failed
                    .push((label, "elemento non piu' presente".to_string()));
                continue;
            }
        };
        if !(meta.is_dir() || meta.is_file()) || win::is_reparse(&meta) {
            result
                .failed
                .push((label, "non e' piu' un file/cartella normale".to_string()));
            continue;
        }
        let name = item
            .source
            .file_name()
            .map(|n| sanitize_component(&n.to_string_lossy()))
            .unwrap_or_else(|| "elemento".to_string());
        let rel_kind = sanitize_component(&item.rel_kind);
        let rel_name = if rel_kind.is_empty() {
            format!("{:02}_{}", idx + 1, name)
        } else {
            format!("{:02}_{}_{}", idx + 1, rel_kind, name)
        };
        let dest = unique_dest_in(&batch_dir, &rel_name);
        let rel_dir = dest
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or(rel_name);
        match fs::rename(&item.source, &dest) {
            Ok(()) => {
                entries.push(ManifestEntry {
                    rel_dir,
                    kind: item.kind.clone(),
                    source: item.source.clone(),
                    bytes: item.bytes,
                    files: item.files,
                });
                result.moved.push(label);
                result.moved_bytes += item.bytes;
                result.moved_files += item.files;
            }
            Err(e) => result.failed.push((
                label,
                format!("spostamento non riuscito (in uso?): {e}"),
            )),
        }
    }

    if entries.is_empty() {
        let _ = fs::remove_dir(&batch_dir);
        return result;
    }
    if let Err(e) = write_manifest(&batch_dir, &entries) {
        // Rollback: senza manifest la quarantena non sarebbe ripristinabile.
        for entry in &entries {
            let _ = fs::rename(batch_dir.join(&entry.rel_dir), &entry.source);
        }
        let _ = fs::remove_file(batch_dir.join(MANIFEST_NAME));
        let _ = fs::remove_dir(&batch_dir);
        result.moved.clear();
        result.moved_bytes = 0;
        result.moved_files = 0;
        result.failed.push((
            "manifest".into(),
            format!("scrittura manifest non riuscita: {e}; spostamenti annullati"),
        ));
        return result;
    }
    result.batch = batch_dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    result.batch_dir = batch_dir;
    result
}

fn unique_dest_in(batch_dir: &Path, base_name: &str) -> PathBuf {
    let first = batch_dir.join(base_name);
    if !first.exists() {
        return first;
    }
    for n in 2..10_000u32 {
        let candidate = batch_dir.join(format!("{base_name}_{n}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    batch_dir.join(format!(
        "{base_name}_{}",
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ))
}

pub fn quarantine_items(items: &[OrphanCandidate]) -> QuarantineMoveResult {
    let Some(root) = quarantine_root() else {
        let mut result = QuarantineMoveResult::default();
        result
            .failed
            .push(("quarantena".into(), "LOCALAPPDATA non disponibile".into()));
        return result;
    };
    let stamp = win::local_timestamp_compact();
    quarantine_into(&root, items, &stamp)
}

/// Quarantena per shim `.cmd/.bat` orfani, con stesso manifest e ripristino.
pub fn quarantine_shims(shims: &[OrphanShim]) -> QuarantineMoveResult {
    let items: Vec<ExternalQuarantineItem> = shims
        .iter()
        .map(|shim| ExternalQuarantineItem {
            source: shim.path.clone(),
            display: format!("Shim · {}", shim.name),
            kind: "Shim".to_string(),
            bytes: shim.bytes,
            files: 1,
        })
        .collect();
    quarantine_external(&items)
}

/// Quarantena per file/cartelle esterne (es. sessioni CLI AI), stesso manifest.
pub fn quarantine_external(items: &[ExternalQuarantineItem]) -> QuarantineMoveResult {
    let Some(root) = quarantine_root() else {
        let mut result = QuarantineMoveResult::default();
        result
            .failed
            .push(("quarantena".into(), "LOCALAPPDATA non disponibile".into()));
        return result;
    };
    let specs: Vec<MoveSpec> = items
        .iter()
        .map(|item| MoveSpec {
            source: item.source.clone(),
            label: item.display.clone(),
            kind: item.kind.clone(),
            rel_kind: item.kind.clone(),
            bytes: item.bytes,
            files: item.files,
        })
        .collect();
    let stamp = win::local_timestamp_compact();
    quarantine_specs_into(&root, &specs, &stamp)
}

fn list_quarantine_in(root: &Path) -> Vec<QuarantineItem> {
    let mut items = Vec::new();
    // Una radice reindirizzata non e' la quarantena di Tergo.
    if !fs::symlink_metadata(root).is_ok_and(|m| m.is_dir() && !win::is_reparse(&m)) {
        return items;
    }
    let Ok(rd) = fs::read_dir(root) else {
        return items;
    };
    for entry in rd.flatten() {
        let batch = entry.file_name().to_string_lossy().into_owned();
        if !safe_batch_name(&batch) {
            continue;
        }
        let batch_dir = entry.path();
        let Ok(meta) = fs::symlink_metadata(&batch_dir) else {
            continue;
        };
        if !meta.is_dir() || win::is_reparse(&meta) {
            continue;
        }
        let Ok(entries) = read_manifest(&batch_dir) else {
            continue;
        };
        for entry in entries {
            let item_path = batch_dir.join(&entry.rel_dir);
            let Ok(item_meta) = fs::symlink_metadata(&item_path) else {
                continue;
            };
            if !(item_meta.is_dir() || item_meta.is_file()) || win::is_reparse(&item_meta) {
                continue;
            }
            items.push(QuarantineItem {
                batch: batch.clone(),
                rel_dir: entry.rel_dir,
                kind: entry.kind,
                source: entry.source,
                bytes: entry.bytes,
                files: entry.files,
            });
        }
    }
    items.sort_by(|a, b| {
        b.batch
            .cmp(&a.batch)
            .then_with(|| a.original_label().cmp(&b.original_label()))
    });
    items
}

pub fn list_quarantine() -> Vec<QuarantineItem> {
    quarantine_root()
        .map(|root| list_quarantine_in(&root))
        .unwrap_or_default()
}

/// Radice e lotto bloccati per tutta la durata di un'azione: sono cartelle reali
/// e nessuno puo' reindirizzarle finche' l'oggetto vive.
struct OpenBatch {
    dir: PathBuf,
    entries: Vec<ManifestEntry>,
    /// Percorso reale del lotto: tutto cio' che si elimina deve starci dentro.
    real: PathBuf,
    pin: win::Pinned,
    _parents: Vec<win::Pinned>,
}

impl OpenBatch {
    fn open(root: &Path, batch: &str) -> Result<OpenBatch, String> {
        if !safe_batch_name(batch) {
            return Err("riferimento quarantena non valido".into());
        }
        let pin_dir = |path: &Path, what: &str| -> Result<win::Pinned, String> {
            match win::Pinned::open(path) {
                Ok(pin) if pin.is_dir => Ok(pin),
                Ok(_) => Err(format!("{what} non e' una cartella")),
                Err(e) => Err(format!("{what}: {e}")),
            }
        };
        let mut parents = Vec::new();
        if let Some(parent) = root.parent() {
            parents.push(pin_dir(parent, "cartella di Tergo")?);
        }
        let root_pin = pin_dir(root, "quarantena")?;
        let real_root = root_pin.final_path().ok_or("percorso della quarantena non verificabile")?;
        parents.push(root_pin);
        let dir = root.join(batch);
        let pin = pin_dir(&dir, "lotto")?;
        let real = pin
            .final_path()
            .filter(|p| p.parent() == Some(real_root.as_path()))
            .ok_or("il lotto non e' dentro la quarantena")?;
        let entries = read_manifest(&dir).map_err(|e| format!("manifest non leggibile: {e}"))?;
        Ok(OpenBatch { dir, entries, real, pin, _parents: parents })
    }

    /// L'elemento confermato dall'utente deve essere ancora quello registrato.
    fn item_path(&self, item: &QuarantineItem) -> Result<PathBuf, String> {
        if !safe_rel_dir(&item.rel_dir) {
            return Err("riferimento quarantena non valido".into());
        }
        let same = self.entries.iter().any(|e| {
            e.rel_dir == item.rel_dir
                && e.source == item.source
                && e.kind == item.kind
                && e.bytes == item.bytes
                && e.files == item.files
        });
        if !same {
            return Err("elemento cambiato o non piu' registrato in quarantena".into());
        }
        Ok(self.dir.join(&item.rel_dir))
    }

    /// Toglie dal manifest cio' che non c'e' piu'; un lotto vuoto viene rimosso.
    fn finish(self) {
        let remaining: Vec<ManifestEntry> = self
            .entries
            .into_iter()
            .filter(|entry| fs::symlink_metadata(self.dir.join(&entry.rel_dir)).is_ok())
            .collect();
        if remaining.is_empty() {
            let _ = fs::remove_file(self.dir.join(MANIFEST_NAME));
            self.pin.delete();
        } else {
            let _ = write_manifest(&self.dir, &remaining);
        }
    }
}

/// Esegue `action` su ogni elemento, un lotto alla volta, con radice e lotto bloccati.
/// `action` restituisce byte e file trattati e l'eventuale motivo del mancato esito.
fn for_each_item(
    root: &Path,
    items: &[QuarantineItem],
    action: impl Fn(&OpenBatch, &Path, &QuarantineItem) -> (u64, u64, Result<(), String>),
) -> QuarantineActionResult {
    let mut result = QuarantineActionResult::default();
    let mut batches: Vec<&str> = Vec::new();
    for item in items {
        if !batches.contains(&item.batch.as_str()) {
            batches.push(&item.batch);
        }
    }
    for name in batches {
        let chosen = items.iter().filter(|i| i.batch == name);
        let batch = match OpenBatch::open(root, name) {
            Ok(batch) => batch,
            Err(e) => {
                result.failed.extend(chosen.map(|i| (i.original_label(), e.clone())));
                continue;
            }
        };
        let mut changed = false;
        for item in chosen {
            let label = item.original_label();
            let (bytes, files, outcome) = match batch.item_path(item) {
                Ok(path) => action(&batch, &path, item),
                Err(e) => (0, 0, Err(e)),
            };
            result.bytes += bytes;
            result.files += files;
            match outcome {
                Ok(()) => {
                    result.done.push(label);
                    changed = true;
                }
                Err(e) => result.failed.push((label, e)),
            }
        }
        if changed {
            batch.finish();
        }
    }
    result
}

fn restore_items_in(root: &Path, items: &[QuarantineItem]) -> QuarantineActionResult {
    for_each_item(root, items, |_, item_path, item| {
        let fail = |e: String| (0, 0, Err(e));
        match fs::symlink_metadata(item_path) {
            Ok(meta) if (meta.is_dir() || meta.is_file()) && !win::is_reparse(&meta) => {}
            _ => return fail("elemento non trovato in quarantena".into()),
        }
        if !item.source.is_absolute() {
            return fail("percorso originale non valido".into());
        }
        if item.source.exists() {
            return fail(format!("la destinazione esiste gia': {}", item.source.display()));
        }
        if let Some(parent) = item.source.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                return fail(format!("impossibile ricreare la cartella originale: {e}"));
            }
        }
        match fs::rename(item_path, &item.source) {
            Ok(()) => (item.bytes, item.files, Ok(())),
            Err(e) => fail(format!("ripristino non riuscito: {e}")),
        }
    })
}

pub fn restore_items(items: &[QuarantineItem]) -> QuarantineActionResult {
    let Some(root) = quarantine_root() else {
        let mut result = QuarantineActionResult::default();
        result
            .failed
            .push(("quarantena".into(), "LOCALAPPDATA non disponibile".into()));
        return result;
    };
    restore_items_in(&root, items)
}

#[derive(Default)]
struct PurgeStats {
    bytes: u64,
    files: u64,
}

/// Elimina un albero dentro `real` (percorso reale del lotto). Ogni elemento viene
/// aperto senza seguire reparse point, se ne controlla la posizione reale e si
/// elimina tramite lo stesso handle; ogni cartella resta bloccata mentre la si svuota.
fn purge_tree(path: &Path, real: &Path, st: &mut PurgeStats) -> bool {
    match fs::symlink_metadata(path) {
        Err(e) => return e.kind() == io::ErrorKind::NotFound,
        Ok(meta) if win::is_reparse(&meta) => return false,
        Ok(_) => {}
    }
    let Ok(pin) = win::Pinned::open(path) else {
        return false;
    };
    if !pin.final_path().is_some_and(|p| p != real && p.starts_with(real)) {
        return false;
    }
    if !pin.is_dir {
        let len = pin.len;
        let deleted = pin.delete();
        if deleted {
            st.files += 1;
            st.bytes += len;
        }
        return deleted;
    }
    let Ok(rd) = fs::read_dir(path) else {
        return false;
    };
    let mut all_gone = true;
    for entry in rd {
        all_gone &= entry.is_ok_and(|e| purge_tree(&e.path(), real, st));
    }
    all_gone && pin.delete()
}

fn purge_items_in(root: &Path, items: &[QuarantineItem]) -> QuarantineActionResult {
    for_each_item(root, items, |batch, item_path, _| {
        match fs::symlink_metadata(item_path) {
            Ok(meta) if (meta.is_dir() || meta.is_file()) && !win::is_reparse(&meta) => {}
            _ => return (0, 0, Err("elemento non trovato in quarantena".into())),
        }
        let mut stats = PurgeStats::default();
        let gone = purge_tree(item_path, &batch.real, &mut stats);
        let outcome = if gone && fs::symlink_metadata(item_path).is_err() {
            Ok(())
        } else {
            Err("non eliminato completamente (file in uso o non accessibili)".into())
        };
        (stats.bytes, stats.files, outcome)
    })
}

pub fn purge_items(items: &[QuarantineItem]) -> QuarantineActionResult {
    let Some(root) = quarantine_root() else {
        let mut result = QuarantineActionResult::default();
        result
            .failed
            .push(("quarantena".into(), "LOCALAPPDATA non disponibile".into()));
        return result;
    };
    purge_items_in(&root, items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn fixture(name: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "tergo-orph-{}-{}-{}",
            name,
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn evidence_with(names: &[&str], tools: &[&str]) -> Evidence {
        let mut ev = Evidence::new();
        for name in names {
            ev.add_name(name);
        }
        for tool in tools {
            ev.add_tool_stem(tool, &PathBuf::from(format!("C:\\Strumenti\\bin\\{tool}.exe")));
        }
        ev
    }

    #[test]
    fn matching_protects_installed_apps_but_not_uninstalled_ones() {
        let ev = evidence_with(
            &["Minecraft Launcher", "Visual Studio Code (User)", "Demo Game"],
            &["uv", "npm"],
        );
        assert!(ev.folder_is_protected(".minecraft", None));
        assert!(ev.folder_is_protected("Code", None));
        // "Minecraft Bedrock" richiede entrambi i token nello stesso nome: il
        // solo launcher Java non deve proteggere la versione Bedrock.
        assert!(!ev.folder_is_protected("Minecraft Bedrock", None));
        assert!(!ev.folder_is_protected("Aseprite", None));
        assert!(!ev.folder_is_protected("osu", None));
        // Progetto su unita' fissa: protegge anche le varianti con suffisso.
        assert!(ev.folder_is_protected("DemoGame", None));
        assert!(ev.folder_is_protected("DemoGameA7", None));
        // Tool da PATH.
        assert!(ev.folder_is_protected("uv", None));
        assert!(ev.folder_is_protected("npm", None));
        // Produttori, sistema e nomi generici.
        assert!(ev.folder_is_protected("Microsoft", None));
        assert!(ev.folder_is_protected("Google", None));
        assert!(ev.folder_is_protected("NVIDIA Corporation", None));
        assert!(ev.folder_is_protected("Client", None));
        assert!(ev.folder_is_protected("desktop", None));
        assert!(ev.folder_is_protected("Electron", None));
        assert!(ev.folder_is_protected("obsidian-updater", None));
    }

    #[test]
    fn evidence_without_launcher_does_not_protect_minecraft() {
        let ev = evidence_with(&["Visual Studio Code (User)", "Telegram Desktop"], &[]);
        assert!(!ev.folder_is_protected(".minecraft", None));
        assert!(ev.folder_is_protected("Telegram Desktop", None));
        assert!(ev.folder_is_protected("Code", None));
    }

    #[test]
    fn self_referencing_path_tools_do_not_protect_a_leftover_folder() {
        // Caso reale: Local\Unity\bin\unity.exe e' nel PATH, ma vive dentro la
        // stessa cartella candidata; non e' prova di Unity installato.
        let candidate = Path::new(r"C:\Users\Test\AppData\Local\Unity");
        let mut ev = Evidence::new();
        ev.add_tool_stem(
            "unity",
            Path::new(r"C:\Users\Test\AppData\Local\Unity\bin\unity.exe"),
        );
        assert!(!ev.folder_is_protected("Unity", Some(candidate)));
        assert!(ev.folder_is_protected("Unity", None));

        // Un tool esterno con lo stesso nome invece protegge.
        ev.add_tool_stem("unity", Path::new(r"C:\Program Files\Unity\Hub\unity.exe"));
        assert!(ev.folder_is_protected("Unity", Some(candidate)));
    }

    #[test]
    fn broken_cmd_shims_are_orphans_and_do_not_protect() {
        let base = fixture("shims");
        let npm_dir = base.join("npm");
        fs::create_dir_all(&npm_dir).unwrap();
        let good_target = base.join("good-tool.js");
        fs::write(&good_target, b"// ok").unwrap();
        fs::write(
            npm_dir.join("vecchio-tool.cmd"),
            "@echo off\r\nnode \"M:\\Progetto Cancellato\\bin\\cli.js\" %*\r\n",
        )
        .unwrap();
        fs::write(
            npm_dir.join("live.cmd"),
            format!("@echo off\r\nnode \"{}\" %*\r\n", good_target.display()),
        )
        .unwrap();
        let mut ev = Evidence::new();
        add_tools_from_dir(&mut ev, &npm_dir);

        assert!(ev.tools.contains_key("live"));
        assert!(!ev.tools.contains_key("vecchio-tool"));
        assert_eq!(ev.orphan_shims.len(), 1);
        assert_eq!(
            ev.orphan_shims[0].file_name().and_then(|n| n.to_str()),
            Some("vecchio-tool.cmd")
        );
        assert!(!ev.folder_is_protected("vecchio-tool", None));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn idle_days_are_counted_and_user_data_is_flagged() {
        let base = fixture("candidate");
        let app = base.join(".minecraft");
        fs::create_dir_all(app.join("saves").join("world1")).unwrap();
        fs::write(app.join("saves").join("world1").join("level.dat"), b"x").unwrap();
        fs::write(app.join("launcher_log.txt"), vec![b'l'; 128]).unwrap();

        let future = SystemTime::now() + Duration::from_secs(50 * 86_400);
        let candidate =
            inspect_candidate(BaseKind::Roaming, ".minecraft", &app, future, MIN_ORPHAN_IDLE_HOURS)
                .expect("candidato atteso");
        assert_eq!(candidate.bytes, 129);
        assert_eq!(candidate.files, 2);
        assert!(candidate.hints.contains(&"salvataggi"));
        assert!(candidate.idle_days >= 50);

        // Con orologio reale i file sono recenti: nessun candidato.
        assert!(inspect_candidate(
            BaseKind::Roaming,
            ".minecraft",
            &app,
            SystemTime::now(),
            MIN_ORPHAN_IDLE_HOURS
        )
        .is_none());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn quarantine_move_list_restore_and_purge_roundtrip() {
        let base = fixture("quarantine");
        let local = base.join("Local");
        let roaming = base.join("Roaming");
        fs::create_dir_all(&local).unwrap();
        fs::create_dir_all(&roaming).unwrap();
        let source = roaming.join(".minecraft");
        fs::create_dir_all(source.join("saves")).unwrap();
        fs::write(source.join("saves").join("level.dat"), vec![b'x'; 300]).unwrap();
        let readonly = source.join("readonly.txt");
        fs::write(&readonly, vec![b'y'; 200]).unwrap();
        let mut perms = fs::metadata(&readonly).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&readonly, perms).unwrap();

        let cand = OrphanCandidate {
            base: BaseKind::Roaming,
            name: ".minecraft".into(),
            subpath: None,
            path: source.clone(),
            bytes: 500,
            files: 2,
            idle_days: 50,
            hints: vec!["salvataggi"],
        };
        let qroot = local.join("Tergo").join("Quarantena");

        // 1. Spostamento in quarantena.
        let moved = quarantine_into(&qroot, std::slice::from_ref(&cand), "20261215-120000");
        assert!(moved.failed.is_empty(), "errori: {:?}", moved.failed);
        assert_eq!(moved.moved.len(), 1);
        assert_eq!(moved.batch, "batch-20261215-120000");
        assert!(!source.exists());
        let items = list_quarantine_in(&qroot);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source, source);
        assert_eq!(items[0].bytes, 500);
        assert_eq!(items[0].original_label(), "Roaming\\.minecraft");

        // 2. Ripristino nella posizione originale, contenuto intatto.
        let restored = restore_items_in(&qroot, &items);
        assert!(restored.failed.is_empty(), "errori: {:?}", restored.failed);
        assert_eq!(restored.done.len(), 1);
        assert_eq!(fs::read(source.join("saves").join("level.dat")).unwrap(), vec![b'x'; 300]);
        assert!(readonly.exists());
        assert!(list_quarantine_in(&qroot).is_empty());

        // 3. Nuovo spostamento e cancellazione definitiva (anche del readonly).
        let moved = quarantine_into(&qroot, std::slice::from_ref(&cand), "20261215-120500");
        assert!(moved.failed.is_empty());
        let items = list_quarantine_in(&qroot);
        assert_eq!(items.len(), 1);
        let purged = purge_items_in(&qroot, &items);
        assert!(purged.failed.is_empty(), "errori: {:?}", purged.failed);
        assert_eq!(purged.done.len(), 1);
        assert_eq!(purged.files, 2);
        assert_eq!(purged.bytes, 500);
        assert!(!source.exists());
        assert!(list_quarantine_in(&qroot).is_empty());
        assert!(!qroot.join("batch-20261215-120500").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_refuses_to_overwrite_existing_folder() {
        let base = fixture("restore-conflict");
        let qroot = base.join("q");
        let source = base.join("Roaming").join("App");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("dato.txt"), b"vecchio").unwrap();
        let cand = OrphanCandidate {
            base: BaseKind::Roaming,
            name: "App".into(),
            subpath: None,
            path: source.clone(),
            bytes: 7,
            files: 1,
            idle_days: 40,
            hints: Vec::new(),
        };
        let moved = quarantine_into(&qroot, &[cand], "20261215-130000");
        assert!(moved.failed.is_empty());
        // L'app viene reinstallata: la cartella originale ricompare.
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("nuovo.txt"), b"nuovo").unwrap();
        let items = list_quarantine_in(&qroot);
        let restored = restore_items_in(&qroot, &items);
        assert_eq!(restored.done.len(), 0);
        assert_eq!(restored.failed.len(), 1);
        assert!(source.join("nuovo.txt").exists());
        assert_eq!(list_quarantine_in(&qroot).len(), 1);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn user_exclusions_file_protects_custom_folders() {
        let parsed = parse_user_exclusions("\u{feff}# commento\n\n  CustomApp  \nOtherBuild\n");
        assert!(parsed.contains("customapp"));
        assert!(parsed.contains("otherbuild"));
        assert_eq!(parsed.len(), 2);

        let mut ev = Evidence::new();
        ev.user_skip = parsed;
        assert!(ev.folder_is_protected("CustomApp", None));
        assert!(ev.folder_is_protected("otherbuild", None));
        assert!(!ev.folder_is_protected("UnlistedApp", None));
    }

    #[test]
    fn protection_reason_explains_exact_rule_and_avoids_short_false_positives() {
        let mut ev = Evidence::new();
        ev.add_name("StudioAlpha");
        // Token troppo brevi non sono piu' in PROTECTED_TOKENS: solo EXACT_SKIP.
        assert!(!ev.folder_is_protected("vs-notes", None));
        assert!(!ev.folder_is_protected("metabase", None));
        assert!(!ev.folder_is_protected("my-history-app", None));
        assert!(ev.folder_is_protected("history", None));
        assert!(ev.folder_is_protected("speech", None));
        assert!(ev.folder_is_protected("metaxr", None));
        assert!(ev.folder_is_protected("VS Revo Group", None));

        // Prefisso < 7 caratteri non blocca piu' cartelle non correlate.
        let mut ev2 = Evidence::new();
        ev2.add_name("PlutoApp");
        assert!(!ev2.folder_is_protected("Pluto", None));
        let reason = ev
            .protection_reason("Microsoft", None)
            .expect("Microsoft deve essere protetta");
        assert!(reason.contains("microsoft"));
        let exact = ev
            .protection_reason("history", None)
            .expect("history deve essere protetta");
        assert!(exact.contains("EXACT_SKIP"));
        assert!(is_versioned_jetbrains_dir("PyCharm2024.3"));
        assert!(!is_versioned_jetbrains_dir("Toolbox"));
        assert!(!is_versioned_jetbrains_dir("ConsentOptions"));
    }

    /// Lotto con un elemento e, fuori dalla quarantena, una cartella da non toccare.
    fn redirect_fixture(name: &str) -> (PathBuf, PathBuf, PathBuf, Vec<QuarantineItem>) {
        let base = fixture(name);
        let root = base.join("Quarantena");
        let batch = root.join("batch-20260101-101010");
        let outside = base.join("fuori");
        for dir in [&batch, &outside] {
            fs::create_dir_all(dir.join("App").join("sub")).unwrap();
            fs::write(dir.join("App").join("sub").join("dato.txt"), b"prezioso").unwrap();
            let entry = ManifestEntry {
                rel_dir: "App".into(),
                kind: "Local".into(),
                source: base.join("origine").join("App"),
                bytes: 8,
                files: 1,
            };
            write_manifest(dir, &[entry]).unwrap();
        }
        let items = list_quarantine_in(&root);
        assert_eq!(items.len(), 1);
        (base, root, outside, items)
    }

    fn junction(link: &Path, target: &Path) {
        let out = win::command("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
        assert!(out.status.success(), "mklink: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn purge_and_restore_refuse_redirected_quarantine() {
        for swap in ["radice", "lotto", "elemento", "interno"] {
            let (base, root, outside, items) = redirect_fixture("redirect");
            // Dopo l'anteprima una cartella diventa una junction verso l'esterno.
            let batch = root.join(&items[0].batch);
            let (link, target) = match swap {
                "radice" => {
                    fs::create_dir_all(base.join("finta")).unwrap();
                    fs::rename(&outside, base.join("finta").join(&items[0].batch)).unwrap();
                    (root.clone(), base.join("finta"))
                }
                "lotto" => (batch.clone(), outside.clone()),
                "elemento" => (batch.join("App"), outside.join("App")),
                _ => (batch.join("App").join("sub"), outside.join("App").join("sub")),
            };
            fs::rename(&link, base.join("spostata")).unwrap();
            junction(&link, &target);
            let r = purge_items_in(&root, &items);
            assert!(r.done.is_empty() && r.failed.len() == 1 && r.bytes == 0, "{swap}: {:?}", r.failed);
            if swap != "interno" {
                let r = restore_items_in(&root, &items);
                assert!(r.done.is_empty() && r.failed.len() == 1, "ripristino {swap}");
            }
            let kept = if swap == "radice" { target.join(&items[0].batch).join("App") } else { outside.join("App") };
            assert_eq!(fs::read(kept.join("sub").join("dato.txt")).unwrap(), b"prezioso", "{swap}");
            fs::remove_dir(&link).unwrap();
            let _ = fs::remove_dir_all(&base);
        }
    }

    #[test]
    fn open_batch_cannot_be_swapped_and_checks_the_manifest() {
        let (base, root, outside, items) = redirect_fixture("pin");
        let batch = root.join(&items[0].batch);
        let open = OpenBatch::open(&root, &items[0].batch).unwrap();
        assert!(fs::rename(&batch, base.join("via")).is_err(), "lotto bloccato");
        assert!(fs::rename(&root, base.join("via")).is_err(), "radice bloccata");
        // Un handle aperto fuori dal lotto non passa il controllo di posizione.
        assert!(!purge_tree(&outside.join("App"), &open.real, &mut PurgeStats::default()));
        assert!(outside.join("App").join("sub").join("dato.txt").exists());
        drop(open);

        let mut other = items.clone();
        other[0].source = base.join("altrove");
        assert!(purge_items_in(&root, &other).done.is_empty(), "elemento diverso da quello confermato");
        assert!(batch.join("App").exists());

        // Hard link e sola lettura: sparisce solo il nome in quarantena.
        let file = batch.join("App").join("sub").join("dato.txt");
        fs::hard_link(&file, base.join("gemello.txt")).unwrap();
        let mut perms = fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&file, perms).unwrap();
        let r = purge_items_in(&root, &items);
        assert!(r.failed.is_empty() && r.bytes == 8, "{:?}", r.failed);
        assert!(!batch.exists() && base.join("gemello.txt").exists());
        assert!(win::clear_readonly(&base.join("gemello.txt")));
        let _ = fs::remove_dir_all(&base);
    }
}
