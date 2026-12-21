//! Sessioni delle CLI AI: rilevamento conservativo, solo sessioni concluse.
//!
//! Regole di sicurezza:
//!  - mai toccare configurazioni, credenziali, plugin, memorie, progetti o PR;
//!  - una sessione e' "conclusa" solo se non e' attiva (mappa sessioni/API/processi),
//!    non e' stata aggiornata nelle ultime 24 ore e il suo progetto non ha
//!    modifiche git non committate (possibile lavoro/PR in corso);
//!  - se non e' possibile verificare lo stato attivo di una CLI, le sue
//!    sessioni vengono saltate;
//!  - file e cartelle di sessione (Claude Code, Codex) vanno in quarantena
//!    reversibile; OpenCode viene ripulito tramite l'API ufficiale del server;
//!    Lumen via SQLite (stesso schema dell'app) solo con app chiusa.
//!
//! Non sono mai toccati: configurazioni, credenziali, plugin, cronologia prompt,
//! cache, snapshot, database interni di OpenCode/Codex (letti solo in sola
//! lettura), `.codex/packages`, `.local/share/claude` e i file di progetto.

use crate::orphans::{self, ExternalQuarantineItem, QuarantineMoveResult};
use crate::sqlite::Sqlite;
use crate::win;
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

/// Una sessione aggiornata meno di 24 ore fa resta protetta.
pub const SESSION_GRACE_HOURS: u64 = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CliKind {
    Claude,
    Codex,
    OpenCode,
    Antigravity,
    Lumen,
    Copilot,
}

impl CliKind {
    pub fn label(self) -> &'static str {
        match self {
            CliKind::Claude => "Claude Code",
            CliKind::Codex => "Codex",
            CliKind::OpenCode => "OpenCode",
            CliKind::Antigravity => "Antigravity CLI",
            CliKind::Lumen => "Lumen",
            CliKind::Copilot => "Copilot CLI",
        }
    }

    pub fn all() -> [CliKind; 6] {
        [
            CliKind::Claude,
            CliKind::Codex,
            CliKind::OpenCode,
            CliKind::Lumen,
            CliKind::Antigravity,
            CliKind::Copilot,
        ]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionAction {
    Quarantine,
    OpenCodeDelete,
    LumenDelete,
}

#[derive(Clone, Debug)]
pub struct SessionEntry {
    pub cli: CliKind,
    pub id: String,
    pub project: String,
    pub paths: Vec<PathBuf>,
    pub bytes: u64,
    pub files: u64,
    pub idle_days: u64,
    pub eligible: bool,
    pub skip_reason: String,
    pub action: SessionAction,
}

impl SessionEntry {
    pub fn key(&self) -> (CliKind, String) {
        (self.cli, self.id.clone())
    }

    /// Etichetta breve per l'elenco.
    pub fn short_id(&self) -> String {
        let limit = 52usize;
        if self.id.chars().count() <= limit {
            self.id.clone()
        } else {
            let head: String = self.id.chars().take(limit).collect();
            format!("{head}...")
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SessionScan {
    pub entries: Vec<SessionEntry>,
    pub notes: Vec<String>,
}

impl SessionScan {
    pub fn eligible(&self) -> impl Iterator<Item = &SessionEntry> {
        self.entries.iter().filter(|entry| entry.eligible)
    }

    pub fn skipped(&self) -> impl Iterator<Item = &SessionEntry> {
        self.entries.iter().filter(|entry| !entry.eligible)
    }

    pub fn eligible_count(&self) -> usize {
        self.eligible().count()
    }

    pub fn eligible_file_bytes(&self) -> u64 {
        self.eligible()
            .filter(|entry| entry.action == SessionAction::Quarantine)
            .map(|entry| entry.bytes)
            .sum()
    }

    pub fn eligible_db_count(&self) -> usize {
        self.eligible()
            .filter(|entry| entry.action != SessionAction::Quarantine)
            .count()
    }
}

#[derive(Default, Debug, Clone)]
pub struct SessionCleanResult {
    pub quarantine: Option<QuarantineMoveResult>,
    pub opencode_deleted: usize,
    pub opencode_failed: usize,
    pub lumen_deleted: usize,
    pub lumen_failed: usize,
    pub skipped: usize,
    pub notes: Vec<String>,
}

impl SessionCleanResult {
    pub fn has_failures(&self) -> bool {
        self.opencode_failed > 0
            || self.lumen_failed > 0
            || self.skipped > 0
            || self
                .quarantine
                .as_ref()
                .map(|q| !q.failed.is_empty())
                .unwrap_or(false)
    }
}

fn home_dir() -> Option<PathBuf> {
    env::var_os("USERPROFILE").map(PathBuf::from)
}

fn appdata_roaming() -> Option<PathBuf> {
    env::var_os("APPDATA").map(PathBuf::from)
}

fn now_hours_old(stamp: Option<SystemTime>, now: SystemTime) -> u64 {
    match stamp {
        Some(t) => now
            .duration_since(t)
            .unwrap_or(Duration::ZERO)
            .as_secs()
            / 3600,
        None => u64::MAX,
    }
}

/// Tempo "piu' recente" tra creazione e ultima modifica: protegge anche i file
/// creati di recente con data di modifica retrodatata.
fn effective_time(meta: &fs::Metadata) -> Option<SystemTime> {
    match (meta.modified().ok(), meta.created().ok()) {
        (Some(m), Some(c)) => Some(if m >= c { m } else { c }),
        (Some(m), None) => Some(m),
        (None, Some(c)) => Some(c),
        (None, None) => None,
    }
}

fn path_stats(path: &Path) -> (u64, u64) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (0, 0);
    };
    if win::is_reparse(&meta) {
        return (0, 0);
    }
    if meta.is_file() {
        return (meta.len(), 1);
    }
    if meta.is_dir() {
        let mut bytes = 0u64;
        let mut files = 0u64;
        if let Ok(rd) = fs::read_dir(path) {
            for entry in rd.flatten() {
                let child = entry.path();
                let Ok(cm) = fs::symlink_metadata(&child) else {
                    continue;
                };
                if win::is_reparse(&cm) {
                    continue;
                }
                if cm.is_file() {
                    bytes += cm.len();
                    files += 1;
                } else if cm.is_dir() {
                    let (b, f) = path_stats(&child);
                    bytes += b;
                    files += f;
                }
            }
        }
        return (bytes, files);
    }
    (0, 0)
}

/// Estrae il valore stringa di un campo JSON di primo livello o annidato,
/// senza dipendenze: cerca `"chiave"`, poi `:` e una stringa JSON.
fn json_string_field(text: &str, key: &str) -> Option<String> {
    let marker = format!("\"{key}\"");
    let mut search = 0usize;
    while let Some(pos) = text[search..].find(&marker) {
        let idx = search + pos;
        let rest = text[idx + marker.len()..].trim_start();
        if let Some(after) = rest.strip_prefix(':') {
            let after = after.trim_start();
            if after.starts_with('"') {
                if let Some(value) = parse_json_string(after) {
                    return Some(value);
                }
            }
        }
        search = idx + marker.len();
    }
    None
}

fn json_u64_field(text: &str, key: &str) -> Option<u64> {
    let marker = format!("\"{key}\"");
    let idx = text.find(&marker)?;
    let rest = text[idx + marker.len()..].trim_start();
    let after = rest.strip_prefix(':')?.trim_start();
    let digits: String = after
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn parse_json_string(text: &str) -> Option<String> {
    let mut chars = text.strip_prefix('"')?.chars();
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&hex, 16).ok()?;
                    out.push(char::from_u32(code).unwrap_or('?'));
                }
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

fn read_head(path: &Path, max_bytes: u64) -> String {
    use std::io::Read;
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let mut buf = vec![0u8; max_bytes as usize];
    let n = file.read(&mut buf).unwrap_or(0);
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

fn read_text(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn run_seconds(path: &Path, now: SystemTime) -> u64 {
    fs::symlink_metadata(path)
        .ok()
        .and_then(|meta| effective_time(&meta))
        .map(|t| now.duration_since(t).unwrap_or(Duration::ZERO).as_secs())
        .unwrap_or(u64::MAX)
}

fn process_list() -> Option<Vec<(u32, String)>> {
    win::running_process_ids()
}

fn any_process(procs: &[(u32, String)], names: &[&str]) -> bool {
    procs
        .iter()
        .any(|(_, name)| names.contains(&name.as_str()))
}

struct GitCache {
    dirty: HashMap<String, bool>,
}

impl GitCache {
    fn new() -> GitCache {
        GitCache {
            dirty: HashMap::new(),
        }
    }

    /// Vero se il progetto e' un repo git con modifiche a file tracciati.
    /// Directory inesistente, non-repo o git assente => false: la protezione
    /// resta data da attivita' recente, grazia 24h e stato attivo.
    fn is_dirty(&mut self, dir: &str) -> bool {
        let dir = dir.trim();
        if dir.is_empty() {
            return false;
        }
        let key = dir.to_lowercase();
        if let Some(value) = self.dirty.get(&key) {
            return *value;
        }
        let dirty = if Path::new(dir).is_dir() {
            match Command::new("git")
                .args([
                    "-C",
                    dir,
                    "status",
                    "--porcelain",
                    "--untracked-files=no",
                ])
                .output()
            {
                Ok(output) if output.status.success() => !output.stdout.is_empty(),
                _ => false,
            }
        } else {
            false
        };
        self.dirty.insert(key, dirty);
        dirty
    }
}

#[allow(clippy::too_many_arguments)]
fn make_skip(
    cli: CliKind,
    id: String,
    project: String,
    action: SessionAction,
    reason: &str,
    idle_days: u64,
) -> SessionEntry {
    SessionEntry {
        cli,
        id,
        project,
        paths: Vec::new(),
        bytes: 0,
        files: 0,
        idle_days,
        eligible: false,
        skip_reason: reason.to_string(),
        action,
    }
}

// ---------------------------------------------------------------------------
// Claude Code
// ---------------------------------------------------------------------------

/// Sessioni Claude attive: mappa `~/.claude/sessions/<pid>.json` con PID vivo
/// (o mappa aggiornata nelle ultime 24 ore). `None` se Claude e' in esecuzione
/// ma la mappa non e' leggibile: in tal caso le sessioni Claude vengono saltate.
fn claude_active_ids(root: &Path, procs: &[(u32, String)], now: SystemTime) -> Option<HashSet<String>> {
    let claude_running = any_process(procs, &["claude.exe", "claude"]);
    let sessions_dir = root.join("sessions");
    let mut active = HashSet::new();
    let mut map_readable = false;
    if let Ok(rd) = fs::read_dir(&sessions_dir) {
        map_readable = true;
        for file in rd.flatten() {
            let path = file.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let text = read_text(&path);
            let Some(sid) = json_string_field(&text, "sessionId") else {
                continue;
            };
            // Il campo `pid` della mappa e' il PID del processo Claude; il nome
            // file (di solito `<pid>.json`) e' solo un fallback.
            let file_pid = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<u32>().ok());
            let pid = json_u64_field(&text, "pid")
                .map(|p| p as u32)
                .or(file_pid);
            let alive = pid.map(win::process_is_alive).unwrap_or(false);
            let recent_map = run_seconds(&path, now) < SESSION_GRACE_HOURS * 3600;
            if alive || recent_map {
                active.insert(sid);
            }
        }
    }
    // Se Claude e' in esecuzione ma la mappa sessioni non esiste/non e'
    // leggibile, non possiamo sapere quali sessioni siano aperte: saltiamo tutto.
    if claude_running && !map_readable {
        return None;
    }
    Some(active)
}

fn scan_claude(
    home: &Path,
    procs: &[(u32, String)],
    now: SystemTime,
    git: &mut GitCache,
    entries: &mut Vec<SessionEntry>,
    notes: &mut Vec<String>,
) {
    let root = home.join(".claude");
    let projects = root.join("projects");
    if !projects.is_dir() {
        return;
    }
    let active_ids = claude_active_ids(&root, procs, now);
    if active_ids.is_none() {
        notes.push(
            "Claude Code: in esecuzione ma mappa sessioni non leggibile, sessioni saltate per sicurezza"
                .into(),
        );
        return;
    }
    let active_ids = active_ids.unwrap_or_default();

    let Ok(project_dirs) = fs::read_dir(&projects) else {
        return;
    };
    for project_dir in project_dirs.flatten() {
        let pdir = project_dir.path();
        let Ok(pmeta) = fs::symlink_metadata(&pdir) else {
            continue;
        };
        if !pmeta.is_dir() || win::is_reparse(&pmeta) {
            continue;
        }
        let project_encoded = project_dir.file_name().to_string_lossy().into_owned();
        let Ok(files) = fs::read_dir(&pdir) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_file() || win::is_reparse(&meta) {
                continue;
            }
            let sid = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if sid.is_empty() {
                continue;
            }
            let updated = effective_time(&meta);
            let idle_hours = now_hours_old(updated, now);
            let idle_days = if idle_hours == u64::MAX { 0 } else { idle_hours / 24 };

            if active_ids.contains(&sid) {
                entries.push(make_skip(
                    CliKind::Claude,
                    sid,
                    project_encoded.clone(),
                    SessionAction::Quarantine,
                    "attiva in questo momento",
                    idle_days,
                ));
                continue;
            }
            if idle_hours < SESSION_GRACE_HOURS {
                entries.push(make_skip(
                    CliKind::Claude,
                    sid,
                    project_encoded.clone(),
                    SessionAction::Quarantine,
                    "aggiornata nelle ultime 24 ore",
                    idle_days,
                ));
                continue;
            }
            let head = read_head(&path, 128 * 1024);
            let Some(cwd) = json_string_field(&head, "cwd") else {
                entries.push(make_skip(
                    CliKind::Claude,
                    sid,
                    project_encoded.clone(),
                    SessionAction::Quarantine,
                    "cwd non rilevato nel transcript (fail-closed)",
                    idle_days,
                ));
                continue;
            };
            if git.is_dirty(&cwd) {
                entries.push(make_skip(
                    CliKind::Claude,
                    sid,
                    cwd,
                    SessionAction::Quarantine,
                    "progetto con modifiche non committate (possibile lavoro/PR in corso)",
                    idle_days,
                ));
                continue;
            }
            let mut paths = vec![path];
            for extra in [
                pdir.join(&sid),
                root.join("file-history").join(&sid),
                root.join("session-env").join(&sid),
            ] {
                match fs::symlink_metadata(&extra) {
                    Ok(m) if (m.is_dir() || m.is_file()) && !win::is_reparse(&m) => {
                        paths.push(extra);
                    }
                    _ => {}
                }
            }
            let (mut bytes, mut files) = (0u64, 0u64);
            for p in &paths {
                let (b, f) = path_stats(p);
                bytes += b;
                files += f;
            }
            entries.push(SessionEntry {
                cli: CliKind::Claude,
                id: sid,
                project: cwd,
                paths,
                bytes,
                files,
                idle_days,
                eligible: true,
                skip_reason: String::new(),
                action: SessionAction::Quarantine,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Codex
// ---------------------------------------------------------------------------

fn scan_codex(
    home: &Path,
    procs: &[(u32, String)],
    now: SystemTime,
    git: &mut GitCache,
    entries: &mut Vec<SessionEntry>,
) {
    let root = home.join(".codex");
    let codex_running = any_process(procs, &["codex.exe", "codex"]);
    for base in [root.join("sessions"), root.join("archived_sessions")] {
        if !base.is_dir() {
            continue;
        }
        let mut stack = vec![base];
        while let Some(dir) = stack.pop() {
            let Ok(rd) = fs::read_dir(&dir) else {
                continue;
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
                    stack.push(path);
                    continue;
                }
                if !meta.is_file() || path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                    continue;
                }
                let name = path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let updated = effective_time(&meta);
                let idle_hours = now_hours_old(updated, now);
                let idle_days = if idle_hours == u64::MAX { 0 } else { idle_hours / 24 };
                if codex_running {
                    entries.push(make_skip(
                        CliKind::Codex,
                        name,
                        "~/.codex".into(),
                        SessionAction::Quarantine,
                        "Codex in esecuzione (chiudilo per pulire le sue sessioni)",
                        idle_days,
                    ));
                    continue;
                }
                if idle_hours < SESSION_GRACE_HOURS {
                    entries.push(make_skip(
                        CliKind::Codex,
                        name,
                        "~/.codex".into(),
                        SessionAction::Quarantine,
                        "aggiornata nelle ultime 24 ore",
                        idle_days,
                    ));
                    continue;
                }
                let head = read_head(&path, 128 * 1024);
                let Some(cwd) = json_string_field(&head, "cwd") else {
                    entries.push(make_skip(
                        CliKind::Codex,
                        name,
                        "~/.codex".into(),
                        SessionAction::Quarantine,
                        "cwd non rilevato nel transcript (fail-closed)",
                        idle_days,
                    ));
                    continue;
                };
                if git.is_dirty(&cwd) {
                    entries.push(make_skip(
                        CliKind::Codex,
                        name,
                        cwd,
                        SessionAction::Quarantine,
                        "progetto con modifiche non committate (possibile lavoro/PR in corso)",
                        idle_days,
                    ));
                    continue;
                }
                let (bytes, files) = path_stats(&path);
                entries.push(SessionEntry {
                    cli: CliKind::Codex,
                    id: name,
                    project: cwd,
                    paths: vec![path],
                    bytes,
                    files,
                    idle_days,
                    eligible: true,
                    skip_reason: String::new(),
                    action: SessionAction::Quarantine,
                });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// OpenCode (API ufficiale + lettura DB in sola lettura)
// ---------------------------------------------------------------------------

fn opencode_cli_available() -> bool {
    let Ok(path_var) = env::var("PATH") else {
        return false;
    };
    for dir in env::split_paths(&path_var) {
        if dir.join("opencode.cmd").is_file() || dir.join("opencode.exe").is_file() {
            return true;
        }
    }
    false
}

fn opencode_cmd(args: &[&str]) -> Option<std::process::Output> {
    Command::new("cmd.exe")
        .args(["/C", "opencode"])
        .args(args)
        .output()
        .ok()
}

fn opencode_active_ids() -> Option<HashSet<String>> {
    let output = opencode_cmd(&["api", "GET", "/api/session/active"])?;
    let text = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() || !text.contains("\"data\"") {
        return None;
    }
    let mut ids = HashSet::new();
    let mut rest = text.as_ref();
    while let Some(pos) = rest.find("\"ses_") {
        let tail = &rest[pos + 1..];
        let Some(end) = tail.find('"') else { break };
        if end > 4 {
            ids.insert(tail[..end].to_string());
        }
        rest = &rest[pos + 5..];
    }
    Some(ids)
}

#[allow(clippy::too_many_arguments)]
fn scan_opencode_rows(
    db_path: &Path,
    now: SystemTime,
    git: &mut GitCache,
    entries: &mut Vec<SessionEntry>,
    notes: &mut Vec<String>,
    active: Option<HashSet<String>>,
    cli_ok: bool,
) {
    if !db_path.is_file() {
        return;
    }
    let Some(db) = Sqlite::open_readonly(db_path) else {
        notes.push("OpenCode: database non leggibile in sola lettura, sessioni saltate".into());
        return;
    };
    let rows = db
        .query("SELECT id, COALESCE(directory,''), COALESCE(time_updated,0) FROM session_v2 WHERE parent_id IS NULL OR parent_id='' ORDER BY time_updated DESC")
        .or_else(|| {
            db.query("SELECT id, COALESCE(directory,''), COALESCE(time_updated,0) FROM session WHERE parent_id IS NULL OR parent_id='' ORDER BY time_updated DESC")
        });
    let Some(rows) = rows else {
        notes.push("OpenCode: schema sessioni non riconosciuto, nessuna sessione toccata".into());
        return;
    };
    let now_ms = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let grace_ms = (SESSION_GRACE_HOURS as i64) * 3_600_000;

    for row in rows {
        let (Some(id), Some(dir), Some(updated)) = (
            row.first().and_then(|v| v.as_text()),
            row.get(1).and_then(|v| v.as_text()),
            row.get(2).and_then(|v| v.as_i64()),
        ) else {
            continue;
        };
        let idle_hours = if updated > 0 && now_ms >= updated {
            ((now_ms - updated) / 3_600_000) as u64
        } else {
            0
        };
        let idle_days = idle_hours / 24;
        let id_owned = id.to_string();
        let dir_owned = dir.to_string();

        let Some(active_ids) = &active else {
            entries.push(make_skip(
                CliKind::OpenCode,
                id_owned,
                dir_owned,
                SessionAction::OpenCodeDelete,
                "API OpenCode non raggiungibile: stato attivo non verificabile",
                idle_days,
            ));
            continue;
        };
        if !cli_ok {
            entries.push(make_skip(
                CliKind::OpenCode,
                id_owned,
                dir_owned,
                SessionAction::OpenCodeDelete,
                "comando opencode non trovato nel PATH",
                idle_days,
            ));
            continue;
        }
        if active_ids.contains(id) {
            entries.push(make_skip(
                CliKind::OpenCode,
                id_owned,
                dir_owned,
                SessionAction::OpenCodeDelete,
                "attiva in questo momento",
                idle_days,
            ));
            continue;
        }
        if updated <= 0 || now_ms.saturating_sub(updated) < grace_ms {
            entries.push(make_skip(
                CliKind::OpenCode,
                id_owned,
                dir_owned,
                SessionAction::OpenCodeDelete,
                "aggiornata nelle ultime 24 ore",
                idle_days,
            ));
            continue;
        }
        if git.is_dirty(dir) {
            entries.push(make_skip(
                CliKind::OpenCode,
                id_owned,
                dir_owned,
                SessionAction::OpenCodeDelete,
                "progetto con modifiche non committate (possibile lavoro/PR in corso)",
                idle_days,
            ));
            continue;
        }
        entries.push(SessionEntry {
            cli: CliKind::OpenCode,
            id: id_owned,
            project: dir_owned,
            paths: Vec::new(),
            bytes: 0,
            files: 0,
            idle_days,
            eligible: true,
            skip_reason: String::new(),
            action: SessionAction::OpenCodeDelete,
        });
    }
}

fn scan_opencode(
    home: &Path,
    now: SystemTime,
    git: &mut GitCache,
    entries: &mut Vec<SessionEntry>,
    notes: &mut Vec<String>,
) {
    let db_path = home.join(".local/share/opencode/opencode.db");
    if !db_path.is_file() {
        return;
    }
    let active = opencode_active_ids();
    let cli_ok = opencode_cli_available();
    scan_opencode_rows(&db_path, now, git, entries, notes, active, cli_ok);
}

// ---------------------------------------------------------------------------
// Lumen (SQLite, solo con app chiusa e status concluso)
// ---------------------------------------------------------------------------

fn lumen_db_path(roaming: &Path) -> PathBuf {
    roaming
        .join("io.github.andrea17982.lumen")
        .join("lumen.db")
}

/// Stati con cui Lumen considera una sessione ancora in corso.
fn lumen_active_status(status: &str) -> bool {
    matches!(status, "running" | "waiting" | "queued")
}

/// Stati noti di sessione conclusa: qualsiasi altro valore viene saltato.
fn lumen_concluded_status(status: &str) -> bool {
    matches!(status, "idle" | "error" | "interrupted" | "completed")
}

fn lumen_running(procs: &[(u32, String)]) -> bool {
    any_process(procs, &["lumen.exe", "lumen-daemon.exe"])
}

fn scan_lumen(
    roaming: &Path,
    procs: &[(u32, String)],
    now: SystemTime,
    git: &mut GitCache,
    entries: &mut Vec<SessionEntry>,
    notes: &mut Vec<String>,
) {
    let db_path = lumen_db_path(roaming);
    if !db_path.is_file() {
        return;
    }
    let running = lumen_running(procs);
    let Some(db) = Sqlite::open_readonly(&db_path) else {
        notes.push("Lumen: database non leggibile, sessioni saltate".into());
        return;
    };
    let Some(rows) = db.query(
        "SELECT id, COALESCE(workspace,''), COALESCE(updated_at,0), COALESCE(status,'') FROM sessions",
    ) else {
        notes.push("Lumen: schema sessioni non riconosciuto, nessuna sessione toccata".into());
        return;
    };
    let now_ms = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let grace_ms = (SESSION_GRACE_HOURS as i64) * 3_600_000;
    for row in rows {
        let (Some(id), Some(workspace), Some(updated)) = (
            row.first().and_then(|v| v.as_text()),
            row.get(1).and_then(|v| v.as_text()),
            row.get(2).and_then(|v| v.as_i64()),
        ) else {
            continue;
        };
        let status = row.get(3).and_then(|v| v.as_text()).unwrap_or("");
        let idle_hours = if updated > 0 && now_ms >= updated {
            ((now_ms - updated) / 3_600_000) as u64
        } else {
            0
        };
        let idle_days = idle_hours / 24;
        let id_owned = id.to_string();
        let ws_owned = workspace.to_string();
        if running {
            entries.push(make_skip(
                CliKind::Lumen,
                id_owned,
                ws_owned,
                SessionAction::LumenDelete,
                "Lumen in esecuzione (chiudilo per pulire le sue sessioni)",
                idle_days,
            ));
            continue;
        }
        if lumen_active_status(status) {
            entries.push(make_skip(
                CliKind::Lumen,
                id_owned,
                ws_owned,
                SessionAction::LumenDelete,
                "sessione non conclusa (in corso)",
                idle_days,
            ));
            continue;
        }
        if !lumen_concluded_status(status) {
            entries.push(make_skip(
                CliKind::Lumen,
                id_owned,
                ws_owned,
                SessionAction::LumenDelete,
                "stato sessione non riconosciuto come concluso",
                idle_days,
            ));
            continue;
        }
        if updated <= 0 || now_ms.saturating_sub(updated) < grace_ms {
            entries.push(make_skip(
                CliKind::Lumen,
                id_owned,
                ws_owned,
                SessionAction::LumenDelete,
                "aggiornata nelle ultime 24 ore",
                idle_days,
            ));
            continue;
        }
        if git.is_dirty(workspace) {
            entries.push(make_skip(
                CliKind::Lumen,
                id_owned,
                ws_owned,
                SessionAction::LumenDelete,
                "progetto con modifiche non committate (possibile lavoro/PR in corso)",
                idle_days,
            ));
            continue;
        }
        entries.push(SessionEntry {
            cli: CliKind::Lumen,
            id: id_owned,
            project: ws_owned,
            paths: Vec::new(),
            bytes: 0,
            files: 0,
            idle_days,
            eligible: true,
            skip_reason: String::new(),
            action: SessionAction::LumenDelete,
        });
    }
}

// ---------------------------------------------------------------------------
// Scansione complessiva
// ---------------------------------------------------------------------------

pub fn scan_sessions() -> SessionScan {
    let mut scan = SessionScan::default();
    let Some(home) = home_dir() else {
        scan.notes
            .push("USERPROFILE non disponibile: sessioni non analizzate".into());
        return scan;
    };
    let Some(procs) = process_list() else {
        scan.notes.push(
            "Impossibile elencare i processi: sessioni non analizzate per sicurezza".into(),
        );
        return scan;
    };
    let now = SystemTime::now();
    let mut git = GitCache::new();

    scan_claude(
        &home,
        &procs,
        now,
        &mut git,
        &mut scan.entries,
        &mut scan.notes,
    );
    scan_codex(&home, &procs, now, &mut git, &mut scan.entries);
    scan_opencode(&home, now, &mut git, &mut scan.entries, &mut scan.notes);
    if let Some(roaming) = appdata_roaming() {
        scan_lumen(
            &roaming,
            &procs,
            now,
            &mut git,
            &mut scan.entries,
            &mut scan.notes,
        );
    }

    // Antigravity CLI: formato non standard, solo segnalazione.
    let ag = home.join(".gemini/antigravity-cli");
    if ag.is_dir() {
        let count = ["conversations", "brain"]
            .iter()
            .filter_map(|sub| fs::read_dir(ag.join(sub)).ok())
            .map(|rd| rd.flatten().count())
            .sum::<usize>();
        if count == 0 {
            scan.notes.push(
                "Antigravity CLI: nessuna conversazione persistente trovata (solo configurazione/log)"
                    .into(),
            );
        } else {
            scan.notes.push(format!(
                "Antigravity CLI: {count} voci in conversations/brain, formato non supportato: non toccate"
            ));
        }
    }
    if home.join(".copilot").is_dir() {
        scan.notes.push(
            "Copilot: nessuna sessione chat persistente locale (solo log/registry IDE)".into(),
        );
    }
    scan
}

// ---------------------------------------------------------------------------
// Pulizia
// ---------------------------------------------------------------------------

fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

fn delete_opencode(id: &str) -> bool {
    if !id.starts_with("ses_") || !valid_session_id(id) {
        return false;
    }
    let path = format!("/api/session/{id}");
    match opencode_cmd(&["api", "DELETE", &path]) {
        Some(output) => output.status.success(),
        None => false,
    }
}

/// Elimina una sessione Lumen con lo stesso effetto dell'app: riga in
/// `sessions` (cascade su messaggi e tabelle collegate) e snapshot work-state.
fn delete_lumen(roaming: &Path, id: &str) -> bool {
    if !valid_session_id(id) {
        return false;
    }
    let root = roaming.join("io.github.andrea17982.lumen");
    let db_path = root.join("lumen.db");
    let Some(db) = Sqlite::open_readwrite(&db_path) else {
        return false;
    };
    let exists = db
        .query(&format!("SELECT 1 FROM sessions WHERE id='{id}'"))
        .map(|rows| !rows.is_empty())
        .unwrap_or(false);
    if !exists {
        return false;
    }
    let sql = format!(
        "PRAGMA foreign_keys=ON; BEGIN IMMEDIATE; DELETE FROM sessions WHERE id='{id}'; COMMIT;"
    );
    if db.exec(&sql).is_none() {
        let _ = db.exec("ROLLBACK;");
        return false;
    }
    let still_there = db
        .query(&format!("SELECT 1 FROM sessions WHERE id='{id}'"))
        .map(|rows| !rows.is_empty())
        .unwrap_or(true);
    if still_there {
        return false;
    }
    // Come `workstate::remove_snapshot` dell'app.
    let snapshot = root.join("work-state").join(format!("{id}.json"));
    if snapshot.is_file() {
        let _ = fs::remove_file(snapshot);
    }
    true
}

/// Esegue la pulizia delle sole sessioni indicate in `selected` (chiavi
/// `(cli, id)` dell'anteprima), verificandole di nuovo su `fresh`:
/// se una sessione e' diventata attiva, recente o il progetto e' sporco,
/// viene saltata.
pub fn clean_selected(
    fresh: &SessionScan,
    selected: &[(CliKind, String)],
) -> SessionCleanResult {
    let mut result = SessionCleanResult::default();
    let allowed: HashSet<(CliKind, String)> = selected.iter().cloned().collect();
    let mut handled: HashSet<(CliKind, String)> = HashSet::new();
    let mut external: Vec<ExternalQuarantineItem> = Vec::new();
    let roaming = appdata_roaming();

    for entry in fresh.eligible() {
        let key = entry.key();
        if !allowed.contains(&key) {
            continue;
        }
        handled.insert(key);
        match entry.action {
            SessionAction::Quarantine => {
                for path in &entry.paths {
                    let meta = match fs::symlink_metadata(path) {
                        Ok(meta) if (meta.is_dir() || meta.is_file()) && !win::is_reparse(&meta) => {
                            meta
                        }
                        _ => continue,
                    };
                    let (bytes, files) = if meta.is_dir() {
                        path_stats(path)
                    } else {
                        (meta.len(), 1)
                    };
                    let leaf = path
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| entry.id.clone());
                    external.push(ExternalQuarantineItem {
                        source: path.clone(),
                        display: format!("{} · {}", entry.cli.label(), leaf),
                        kind: entry.cli.label().to_string(),
                        bytes,
                        files,
                    });
                }
            }
            SessionAction::OpenCodeDelete => {
                if delete_opencode(&entry.id) {
                    result.opencode_deleted += 1;
                } else {
                    result.opencode_failed += 1;
                    result
                        .notes
                        .push(format!("OpenCode {}: eliminazione non riuscita", entry.id));
                }
            }
            SessionAction::LumenDelete => {
                let Some(roaming) = &roaming else {
                    result.lumen_failed += 1;
                    result
                        .notes
                        .push("Lumen: APPDATA non disponibile, eliminazione non riuscita".into());
                    continue;
                };
                if delete_lumen(roaming, &entry.id) {
                    result.lumen_deleted += 1;
                } else {
                    result.lumen_failed += 1;
                    result
                        .notes
                        .push(format!("Lumen {}: eliminazione non riuscita", entry.id));
                }
            }
        }
    }

    // Sessioni selezionate non piu' idonee al ricontrollo.
    for key in &allowed {
        if !handled.contains(key) {
            result.skipped += 1;
            result.notes.push(format!(
                "{} {}: non piu' idonea al ricontrollo, saltata",
                key.0.label(),
                key.1
            ));
        }
    }

    if !external.is_empty() {
        result.quarantine = Some(orphans::quarantine_external(&external));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let nanos = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = env::temp_dir().join(format!(
                "slimclean-sessions-{tag}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            TempDir { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_file(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, text).unwrap();
    }

    fn procs_with(names: &[&str]) -> Vec<(u32, String)> {
        names
            .iter()
            .enumerate()
            .map(|(i, name)| (1000 + i as u32, name.to_string()))
            .collect()
    }

    fn now_ms() -> i64 {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    #[test]
    fn json_fields_are_parsed_without_deps() {
        let text = r#"{"pid":8344,"sessionId":"abc-123","cwd":"C:\\Projects\\Demo","nested":{"cwd":"C:\\temp"}}"#;
        assert_eq!(json_string_field(text, "cwd").as_deref(), Some("C:\\Projects\\Demo"));
        assert_eq!(json_string_field(text, "sessionId").as_deref(), Some("abc-123"));
        assert_eq!(json_u64_field(text, "pid"), Some(8344));
        assert_eq!(json_string_field(text, "missing"), None);
    }

    #[test]
    fn json_unicode_escape_is_decoded() {
        let text = r#"{"cwd":"C:\\Users\\pippo\\citt\u00e0"}"#;
        assert_eq!(json_string_field(text, "cwd").as_deref(), Some("C:\\Users\\pippo\\città"));
    }

    #[test]
    fn session_ids_are_validated() {
        assert!(valid_session_id("ses_000000000000000000000001"));
        assert!(valid_session_id("00000000-0000-4000-8000-000000000001"));
        assert!(valid_session_id("rollout-2026-12-17.jsonl"));
        assert!(!valid_session_id(""));
        assert!(!valid_session_id("abc' OR '1'='1"));
        assert!(!valid_session_id("abc;DROP TABLE sessions"));
        assert!(!valid_session_id("a/b"));
    }

    #[test]
    fn lumen_status_sets_are_disjoint_and_conservative() {
        for status in ["running", "waiting", "queued"] {
            assert!(lumen_active_status(status));
            assert!(!lumen_concluded_status(status));
        }
        for status in ["idle", "error", "interrupted", "completed"] {
            assert!(lumen_concluded_status(status));
            assert!(!lumen_active_status(status));
        }
        for status in ["", "partial", "unknown", "streaming"] {
            assert!(!lumen_active_status(status));
            assert!(!lumen_concluded_status(status));
        }
    }

    #[test]
    fn claude_scan_protects_active_and_recent_and_requires_cwd() {
        let home = TempDir::new("claude");
        let project = home
            .path
            .join(".claude")
            .join("projects")
            .join("M--nowhere-proj");
        let body = r#"{"type":"user","cwd":"M:\\nowhere\\proj","message":"ciao"}"#;
        let old = project.join("old-1.jsonl");
        let active = project.join("active-1.jsonl");
        let nocwd = project.join("nocwd-1.jsonl");
        write_file(&old, body);
        write_file(&active, body);
        write_file(&nocwd, r#"{"type":"user","message":"senza cwd"}"#);
        // Mappa sessioni: la sessione attiva ha il PID di questo test (vivo).
        write_file(
            &home.path.join(".claude").join("sessions").join("424242.json"),
            &format!(r#"{{"pid":{},"sessionId":"active-1"}}"#, std::process::id()),
        );

        // Con l'ora reale nessun file e' piu' vecchio di 24 ore: tutto saltato.
        let mut git = GitCache::new();
        let mut entries = Vec::new();
        let mut notes = Vec::new();
        scan_claude(
            &home.path,
            &procs_with(&["claude.exe"]),
            SystemTime::now(),
            &mut git,
            &mut entries,
            &mut notes,
        );
        assert!(notes.is_empty());
        assert!(entries.iter().all(|e| !e.eligible));
        assert!(entries
            .iter()
            .any(|e| e.id == "active-1" && e.skip_reason == "attiva in questo momento"));

        // Simulando 3 giorni dopo: old-1 diventa idonea, la mappa con PID vivo
        // resta protetta, il transcript senza cwd resta saltato (fail-closed).
        let later = SystemTime::now() + Duration::from_secs(3 * 86_400);
        let mut entries = Vec::new();
        let mut notes = Vec::new();
        scan_claude(
            &home.path,
            &procs_with(&["claude.exe"]),
            later,
            &mut git,
            &mut entries,
            &mut notes,
        );
        let by_id = |id: &str, entries: &[SessionEntry]| -> Option<SessionEntry> {
            entries.iter().find(|e| e.id == id).cloned()
        };
        let old_entry = by_id("old-1", &entries).expect("old-1 scansionata");
        assert!(old_entry.eligible);
        assert_eq!(old_entry.project, r"M:\nowhere\proj");
        assert!(!old_entry.paths.is_empty());
        let active_entry = by_id("active-1", &entries).expect("active-1 scansionata");
        assert!(!active_entry.eligible);
        assert_eq!(active_entry.skip_reason, "attiva in questo momento");
        let nocwd_entry = by_id("nocwd-1", &entries).expect("nocwd-1 scansionata");
        assert!(!nocwd_entry.eligible);
        assert!(nocwd_entry.skip_reason.contains("cwd non rilevato"));
    }

    #[test]
    fn claude_scan_fails_closed_when_running_without_session_map() {
        let home = TempDir::new("claude-nomap");
        let project = home.path.join(".claude").join("projects").join("M--x");
        write_file(
            &project.join("s.jsonl"),
            r#"{"cwd":"M:\\nowhere\\x"}"#,
        );
        let mut git = GitCache::new();
        let mut entries = Vec::new();
        let mut notes = Vec::new();
        scan_claude(
            &home.path,
            &procs_with(&["claude.exe"]),
            SystemTime::now() + Duration::from_secs(3 * 86_400),
            &mut git,
            &mut entries,
            &mut notes,
        );
        assert!(entries.is_empty());
        assert!(notes.iter().any(|n| n.contains("mappa sessioni")));
    }

    #[test]
    fn codex_scan_respects_running_grace_and_cwd() {
        let home = TempDir::new("codex");
        let dir = home.path.join(".codex").join("sessions").join("2026").join("12").join("15");
        let old = dir.join("rollout-old.jsonl");
        let nocwd = dir.join("rollout-nocwd.jsonl");
        write_file(&old, r#"{"type":"session_meta","payload":{"cwd":"M:\\nowhere\\cx"}}"#);
        write_file(&nocwd, r#"{"type":"session_meta","payload":{}}"#);
        let mut git = GitCache::new();

        // Codex in esecuzione: tutto saltato.
        let mut entries = Vec::new();
        scan_codex(
            &home.path,
            &procs_with(&["codex.exe"]),
            SystemTime::now() + Duration::from_secs(3 * 86_400),
            &mut git,
            &mut entries,
        );
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|e| !e.eligible && e.skip_reason.contains("Codex in esecuzione")));

        // Non in esecuzione, ora reale: recenti -> saltate.
        let mut entries = Vec::new();
        scan_codex(&home.path, &[], SystemTime::now(), &mut git, &mut entries);
        assert!(entries.iter().all(|e| !e.eligible && e.skip_reason.contains("24 ore")));

        // Non in esecuzione, 3 giorni dopo: solo quella con cwd e' idonea.
        let mut entries = Vec::new();
        scan_codex(
            &home.path,
            &[],
            SystemTime::now() + Duration::from_secs(3 * 86_400),
            &mut git,
            &mut entries,
        );
        let old_entry = entries
            .iter()
            .find(|e| e.id == "rollout-old.jsonl")
            .expect("rollout-old scansionata");
        assert!(old_entry.eligible);
        assert_eq!(old_entry.project, r"M:\nowhere\cx");
        let nocwd_entry = entries
            .iter()
            .find(|e| e.id == "rollout-nocwd.jsonl")
            .expect("rollout-nocwd scansionata");
        assert!(!nocwd_entry.eligible);
        assert!(nocwd_entry.skip_reason.contains("cwd non rilevato"));
    }

    #[test]
    fn opencode_scan_uses_injected_active_state_and_grace() {
        let home = TempDir::new("opencode");
        let db_path = home
            .path
            .join(".local")
            .join("share")
            .join("opencode")
            .join("opencode.db");
        fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let db = Sqlite::open_create(&db_path).expect("creazione db di test");
        db.exec(
            "PRAGMA journal_mode=WAL;\
             CREATE TABLE session_v2(id TEXT PRIMARY KEY, project_id TEXT, parent_id TEXT, directory TEXT, time_updated INTEGER);",
        )
        .unwrap();
        let now = now_ms();
        let old_ts = now - 3 * 86_400_000;
        let recent_ts = now - 3_600_000;
        db.exec(&format!(
            "INSERT INTO session_v2 VALUES\
             ('ses_old','p1',NULL,'M:/nowhere/one',{old_ts}),\
             ('ses_recent','p1',NULL,'M:/nowhere/one',{recent_ts}),\
             ('ses_active','p1',NULL,'M:/nowhere/one',{old_ts}),\
             ('ses_child','p1','ses_old','M:/nowhere/one',{old_ts}),\
             ('ses_waiting','p1',NULL,'M:/nowhere/two',{old_ts});"
        ))
        .unwrap();
        drop(db);

        let mut active = HashSet::new();
        active.insert("ses_active".to_string());
        active.insert("ses_waiting".to_string());
        let mut git = GitCache::new();
        let mut entries = Vec::new();
        let mut notes = Vec::new();
        scan_opencode_rows(
            &db_path,
            SystemTime::now(),
            &mut git,
            &mut entries,
            &mut notes,
            Some(active.clone()),
            true,
        );
        assert!(notes.is_empty());
        let eligible: Vec<&str> = entries
            .iter()
            .filter(|e| e.eligible)
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(eligible, vec!["ses_old"]);
        let active_entry = entries.iter().find(|e| e.id == "ses_active").unwrap();
        assert_eq!(active_entry.skip_reason, "attiva in questo momento");
        let recent_entry = entries.iter().find(|e| e.id == "ses_recent").unwrap();
        assert!(recent_entry.skip_reason.contains("24 ore"));
        assert!(entries.iter().all(|e| e.id != "ses_child"));

        // API non raggiungibile: nessuna sessione idonea.
        let mut entries = Vec::new();
        scan_opencode_rows(
            &db_path,
            SystemTime::now(),
            &mut git,
            &mut entries,
            &mut notes,
            None,
            true,
        );
        assert!(entries.iter().all(|e| !e.eligible));
        assert!(entries
            .iter()
            .all(|e| e.skip_reason.contains("API OpenCode non raggiungibile")));

        // CLI non trovata nel PATH: nessuna sessione idonea.
        let mut entries = Vec::new();
        scan_opencode_rows(
            &db_path,
            SystemTime::now(),
            &mut git,
            &mut entries,
            &mut notes,
            Some(active),
            false,
        );
        assert!(entries.iter().all(|e| !e.eligible));
        assert!(entries
            .iter()
            .all(|e| e.skip_reason.contains("non trovato nel PATH")));
    }

    fn create_lumen_db(roaming: &Path) -> PathBuf {
        let root = roaming.join("io.github.andrea17982.lumen");
        fs::create_dir_all(root.join("work-state")).unwrap();
        let db_path = root.join("lumen.db");
        let db = Sqlite::open_create(&db_path).expect("creazione db lumen di test");
        db.exec(
            "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;\
             CREATE TABLE sessions(id TEXT PRIMARY KEY, title TEXT, pinned INTEGER, status TEXT, workspace TEXT, updated_at INTEGER);\
             CREATE TABLE messages(id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE, role TEXT, text TEXT, activity TEXT, created_at INTEGER);\
             CREATE TABLE work_states(session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE, state TEXT NOT NULL, seed TEXT);",
        )
        .unwrap();
        let now = now_ms();
        let old = now - 3 * 86_400_000;
        let recent = now - 1_800_000;
        db.exec(&format!(
            "INSERT INTO sessions VALUES\
             ('old-idle','a',0,'idle','M:/nowhere/lumen',{old}),\
             ('old-error','b',0,'error','M:/nowhere/lumen',{old}),\
             ('recent-idle','c',0,'idle','M:/nowhere/lumen',{recent}),\
             ('old-running','d',0,'running','M:/nowhere/lumen',{old}),\
             ('old-waiting','e',0,'waiting','M:/nowhere/lumen',{old}),\
             ('old-unknown','f',0,'partial','M:/nowhere/lumen',{old});\
             INSERT INTO messages VALUES('m1','old-idle','user','ciao','',{old}),('m2','old-idle','assistant','ok','',{old});\
             INSERT INTO work_states VALUES('old-idle','{{}}',NULL);"
        ))
        .unwrap();
        drop(db);
        write_file(&root.join("work-state").join("old-idle.json"), "{}");
        db_path
    }

    #[test]
    fn lumen_scan_handles_running_grace_and_concluded_statuses() {
        let roaming = TempDir::new("lumen-scan");
        create_lumen_db(&roaming.path);
        let mut git = GitCache::new();

        // App chiusa: solo le sessioni concluse e vecchie sono idonee.
        let mut entries = Vec::new();
        let mut notes = Vec::new();
        scan_lumen(
            &roaming.path,
            &[],
            SystemTime::now(),
            &mut git,
            &mut entries,
            &mut notes,
        );
        let mut eligible: Vec<&str> = entries
            .iter()
            .filter(|e| e.eligible)
            .map(|e| e.id.as_str())
            .collect();
        eligible.sort();
        assert_eq!(eligible, vec!["old-error", "old-idle"]);
        let running = entries.iter().find(|e| e.id == "old-running").unwrap();
        assert!(running.skip_reason.contains("in corso"));
        let recent = entries.iter().find(|e| e.id == "recent-idle").unwrap();
        assert!(recent.skip_reason.contains("24 ore"));
        let unknown = entries.iter().find(|e| e.id == "old-unknown").unwrap();
        assert!(unknown.skip_reason.contains("non riconosciuto"));

        // App in esecuzione: tutto saltato.
        let mut entries = Vec::new();
        scan_lumen(
            &roaming.path,
            &procs_with(&["lumen.exe"]),
            SystemTime::now(),
            &mut git,
            &mut entries,
            &mut notes,
        );
        assert_eq!(entries.len(), 6);
        assert!(entries.iter().all(|e| !e.eligible && e.skip_reason.contains("Lumen in esecuzione")));
    }

    #[test]
    fn lumen_delete_removes_row_cascade_and_snapshot() {
        let roaming = TempDir::new("lumen-del");
        let db_path = create_lumen_db(&roaming.path);
        assert!(delete_lumen(&roaming.path, "old-idle"));
        let snapshot = roaming
            .path
            .join("io.github.andrea17982.lumen")
            .join("work-state")
            .join("old-idle.json");
        assert!(!snapshot.exists());
        let db = Sqlite::open_readonly(&db_path).expect("riapertura db");
        let sessions = db.query("SELECT id FROM sessions ORDER BY id").unwrap();
        let ids: Vec<&str> = sessions
            .iter()
            .filter_map(|r| r.first().and_then(|v| v.as_text()))
            .collect();
        assert!(!ids.contains(&"old-idle"));
        assert_eq!(ids.len(), 5);
        let messages = db
            .query("SELECT COUNT(*) FROM messages WHERE session_id='old-idle'")
            .unwrap();
        assert_eq!(messages[0][0].as_i64(), Some(0));
        let states = db
            .query("SELECT COUNT(*) FROM work_states WHERE session_id='old-idle'")
            .unwrap();
        assert_eq!(states[0][0].as_i64(), Some(0));
        drop(db);

        // ID inesistenti o non validi: nessuna modifica.
        assert!(!delete_lumen(&roaming.path, "old-idle"));
        assert!(!delete_lumen(&roaming.path, "x' OR '1'='1"));
    }
}
