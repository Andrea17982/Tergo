//! Pulizia disco di Windows: azioni guidate che corrispondono a Pulizia disco.
//!
//! - Shader cache GPU e dump di sistema usano lo stesso motore sicuro di cleaner.rs
//!   (soglia età, handle, reparse point, sola lettura).
//! - Pulizia disco di Windows (cleanmgr) e DISM sono eseguiti come strumenti
//!   Microsoft ufficiali: i loro handler (Windows Update Cleanup, Windows.old,
//!   driver package, anteprime, ecc.) non vengono mai reimplementati a mano.
//! - Il Cestino usa le API Shell ufficiali (SHQueryRecycleBin / SHEmptyRecycleBin).

use crate::cleaner::{self, ExtraRoot};
use crate::win;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, SystemTime};

#[derive(Default, Debug, Clone)]
pub struct CleanupScan {
    pub files: u64,
    pub bytes: u64,
}

#[derive(Default, Debug, Clone)]
pub struct CleanupClean {
    pub files: u64,
    pub bytes: u64,
    pub dirs: u64,
    pub protected_files: u64,
    pub locked: u64,
    pub readonly: u64,
    pub errors: u64,
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

fn local_appdata() -> Option<PathBuf> {
    env_path("LOCALAPPDATA")
}

fn windows_dir() -> PathBuf {
    env_path("SystemRoot")
        .or_else(|| env_path("WINDIR"))
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

fn program_data() -> PathBuf {
    env_path("ProgramData").unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
}

fn system32(exe: &str) -> PathBuf {
    windows_dir().join("System32").join(exe)
}

fn from_extra(scan: cleaner::ExtraScan) -> CleanupScan {
    CleanupScan {
        files: scan.files,
        bytes: scan.bytes,
    }
}

fn from_clean(clean: cleaner::ExtraClean) -> CleanupClean {
    CleanupClean {
        files: clean.files,
        bytes: clean.bytes,
        dirs: clean.dirs,
        protected_files: clean.protected_files,
        locked: clean.locked,
        readonly: clean.readonly,
        errors: clean.errors,
    }
}

// ---------------------------------------------------------------------------
// Shader cache GPU (opzione senza privilegi di amministratore)
// ---------------------------------------------------------------------------

fn shader_roots() -> Vec<ExtraRoot> {
    let Some(local) = local_appdata() else {
        return Vec::new();
    };
    let mut roots = Vec::new();
    let candidates = [
        local.join("D3DSCache"),
        local.join("NVIDIA").join("DXCache"),
        local.join("NVIDIA").join("GLCache"),
        local.join("NVIDIA Corporation").join("NV_Cache"),
        local.join("AMD").join("DxCache"),
        local.join("Intel").join("ShaderCache"),
        local.join("Intel").join("GraphicsCache"),
    ];
    for path in candidates {
        roots.push(ExtraRoot {
            path,
            extension: None,
            flatten: true,
        });
    }
    roots
}

pub fn shader_scan(age_hours: u64, workers: usize) -> CleanupScan {
    from_extra(cleaner::scan_extra(&shader_roots(), age_hours, workers))
}

pub fn clean_shaders(age_hours: u64, workers: usize) -> CleanupClean {
    from_clean(cleaner::clean_extra(&shader_roots(), age_hours, workers))
}

// ---------------------------------------------------------------------------
// Dump di sistema e WER macchina (amministratore)
// ---------------------------------------------------------------------------

fn system_dump_roots() -> Vec<ExtraRoot> {
    let windows = windows_dir();
    let wer = program_data()
        .join("Microsoft")
        .join("Windows")
        .join("WER");
    let dirs: [(PathBuf, Option<&'static str>, bool); 6] = [
        (windows.join("Minidump"), Some("dmp"), false),
        (windows.join("LiveKernelReports"), Some("dmp"), true),
        (wer.join("ReportArchive"), None, true),
        (wer.join("ReportQueue"), None, true),
        (wer.join("Temp"), None, true),
        (windows.join("Downloaded Program Files"), None, true),
    ];
    let mut roots = Vec::new();
    for (path, extension, flatten) in dirs {
        roots.push(ExtraRoot {
            path,
            extension,
            flatten,
        });
    }
    roots
}

fn memory_dump_path() -> PathBuf {
    windows_dir().join("MEMORY.DMP")
}

fn is_old_enough(path: &std::path::Path, age_hours: u64) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_file() || win::is_reparse(&meta) {
        return false;
    }
    let stamp = match (meta.modified().ok(), meta.created().ok()) {
        (Some(m), Some(c)) => Some(if m >= c { m } else { c }),
        (Some(m), None) => Some(m),
        (None, Some(c)) => Some(c),
        (None, None) => None,
    };
    let Some(stamp) = stamp else {
        return false;
    };
    let age = Duration::from_secs(age_hours.saturating_mul(3600));
    SystemTime::now()
        .duration_since(stamp)
        .map(|elapsed| elapsed >= age)
        .unwrap_or(false)
}

fn eligible_memory_dump(age_hours: u64) -> Option<u64> {
    let path = memory_dump_path();
    if !is_old_enough(&path, age_hours) {
        return None;
    }
    fs::symlink_metadata(&path).ok().map(|meta| meta.len())
}

/// Analisi dump di sistema e WER macchina. Senza privilegi admin restituisce 0.
pub fn system_scan(age_hours: u64, workers: usize) -> CleanupScan {
    if !win::is_user_admin() {
        return CleanupScan::default();
    }
    let mut scan = from_extra(cleaner::scan_extra(&system_dump_roots(), age_hours, workers));
    if let Some(len) = eligible_memory_dump(age_hours) {
        scan.files += 1;
        scan.bytes += len;
    }
    scan
}

/// Pulizia dump di sistema, WER macchina, Downloaded Program Files e MEMORY.DMP.
pub fn clean_system(age_hours: u64, workers: usize) -> CleanupClean {
    if !win::is_user_admin() {
        return CleanupClean::default();
    }
    let mut clean = from_clean(cleaner::clean_extra(
        &system_dump_roots(),
        age_hours,
        workers,
    ));
    if let Some(len) = eligible_memory_dump(age_hours) {
        match win::delete_file_safe(&memory_dump_path()) {
            win::DeleteOutcome::Deleted => {
                clean.files += 1;
                clean.bytes += len;
            }
            win::DeleteOutcome::Locked => clean.locked += 1,
            win::DeleteOutcome::ReadOnly => clean.readonly += 1,
            win::DeleteOutcome::Reparse | win::DeleteOutcome::NotAFile => {}
            win::DeleteOutcome::Missing => {}
            win::DeleteOutcome::Error(_) => clean.errors += 1,
        }
    }
    clean
}

// ---------------------------------------------------------------------------
// Strumenti Microsoft ufficiali (avviati solo dopo conferma dell'utente)
// ---------------------------------------------------------------------------

/// Numero massimo di profilo `cleanmgr /sageset:N` / `/sagerun:N`.
pub const MAX_CLEANMGR_PROFILE: u32 = 9999;

/// Avvia l'interfaccia ufficiale di Pulizia disco di Windows sull'unità di sistema.
pub fn launch_cleanmgr() -> Result<i32, String> {
    let system_drive = env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
    Command::new(system32("cleanmgr.exe"))
        .arg("/d")
        .arg(system_drive)
        .status()
        .map(|status| status.code().unwrap_or(-1))
        .map_err(|e| format!("avvio cleanmgr non riuscito: {e}"))
}

/// Apre la finestra di configurazione di `cleanmgr /sageset:N`.
/// Windows salva le caselle scelte nel proprio registro (`StateFlagsNNNN`).
pub fn launch_cleanmgr_sageset(profile_id: u32) -> Result<i32, String> {
    if profile_id > MAX_CLEANMGR_PROFILE {
        return Err(format!(
            "profilo cleanmgr non valido ({profile_id}): usa 0-{MAX_CLEANMGR_PROFILE}"
        ));
    }
    Command::new(system32("cleanmgr.exe"))
        .arg(format!("/sageset:{profile_id}"))
        .status()
        .map(|status| status.code().unwrap_or(-1))
        .map_err(|e| format!("avvio cleanmgr /sageset:{profile_id} non riuscito: {e}"))
}

/// Esegue il profilo salvato tramite `cleanmgr /sagerun:N` su tutte le unità.
pub fn launch_cleanmgr_sagerun(profile_id: u32) -> Result<i32, String> {
    if profile_id > MAX_CLEANMGR_PROFILE {
        return Err(format!(
            "profilo cleanmgr non valido ({profile_id}): usa 0-{MAX_CLEANMGR_PROFILE}"
        ));
    }
    Command::new(system32("cleanmgr.exe"))
        .arg(format!("/sagerun:{profile_id}"))
        .status()
        .map(|status| status.code().unwrap_or(-1))
        .map_err(|e| format!("avvio cleanmgr /sagerun:{profile_id} non riuscito: {e}"))
}

/// Esegue `cleanmgr /autoclean` (file residui dopo upgrade di Windows).
pub fn launch_cleanmgr_autoclean() -> Result<i32, String> {
    Command::new(system32("cleanmgr.exe"))
        .arg("/autoclean")
        .status()
        .map(|status| status.code().unwrap_or(-1))
        .map_err(|e| format!("avvio cleanmgr /autoclean non riuscito: {e}"))
}

/// Restituisce quanti handler di Pulizia disco hanno il profilo `StateFlagsNNNN` attivo (valore 2).
/// Solo lettura del registro.
pub fn cleanmgr_profile_handler_count(profile_id: u32) -> usize {
    if profile_id > MAX_CLEANMGR_PROFILE {
        return 0;
    }
    let Some(root) = win::RegKey::open(
        win::hkey_local_machine(),
        win::VIEW_64,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\VolumeCaches",
    ) else {
        return 0;
    };
    let flag_name = format!("StateFlags{profile_id:04}");
    let mut count = 0usize;
    for sub in root.subkeys() {
        if let Some(key) = root.subkey(&sub) {
            if key.get_u32(&flag_name) == Some(2) {
                count += 1;
            }
        }
    }
    count
}

/// Vero se il profilo `cleanmgr /sageset:N` contiene almeno una voce selezionata.
pub fn cleanmgr_profile_configured(profile_id: u32) -> bool {
    cleanmgr_profile_handler_count(profile_id) > 0
}

/// Apre la pagina Sensore memoria nelle Impostazioni di Windows.
pub fn open_storage_sense_settings() -> Result<(), String> {
    win::open_shell_uri("ms-settings:storagepolicies")
        .map_err(|code| format!("apertura Impostazioni Sensore memoria non riuscita (codice {code})"))
}

/// Apre la pagina Archiviazione / File temporanei nelle Impostazioni di Windows.
pub fn open_storage_settings() -> Result<(), String> {
    win::open_shell_uri("ms-settings:storagesense")
        .map_err(|code| format!("apertura Impostazioni Archiviazione non riuscita (codice {code})"))
}

fn run_dism(args: &[&str]) -> Result<i32, String> {
    Command::new(system32("Dism.exe"))
        .args(args)
        .status()
        .map(|status| status.code().unwrap_or(-1))
        .map_err(|e| format!("avvio DISM non riuscito: {e}"))
}

/// `DISM /Online /Cleanup-Image /AnalyzeComponentStore`: sola analisi.
pub fn dism_analyze() -> Result<i32, String> {
    run_dism(&["/Online", "/Cleanup-Image", "/AnalyzeComponentStore"])
}

/// `DISM /Online /Cleanup-Image /StartComponentCleanup`: senza `/ResetBase`.
pub fn dism_start_cleanup() -> Result<i32, String> {
    run_dism(&["/Online", "/Cleanup-Image", "/StartComponentCleanup"])
}

/// Svuota la cache di Delivery Optimization con il cmdlet Microsoft ufficiale.
/// I file "pinned" restano; richiede privilegi di amministratore.
pub fn clean_delivery_optimization() -> Result<i32, String> {
    let powershell = windows_dir()
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let script = "Import-Module DeliveryOptimization -ErrorAction Stop; Delete-DeliveryOptimizationCache -Force";
    Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .status()
        .map(|status| status.code().unwrap_or(-1))
        .map_err(|e| format!("avvio PowerShell non riuscito: {e}"))
}

/// Vero se il client Docker risponde (daemon attivo).
pub fn docker_available() -> bool {
    Command::new("docker")
        .args(["version", "--format", "{{.Server.Version}}"])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// `docker system prune --force`: rimuove container fermati, reti non usate,
/// immagini dangling e build cache. NON usa `-a` e NON usa `--volumes`.
pub fn docker_system_prune() -> Result<i32, String> {
    Command::new("docker")
        .args(["system", "prune", "--force"])
        .status()
        .map(|status| status.code().unwrap_or(-1))
        .map_err(|e| format!("avvio docker non riuscito: {e}"))
}

/// Stato di Storage Sense per l'utente corrente (valore `01` = attivo).
pub fn storage_sense_enabled() -> Option<bool> {
    let key = win::RegKey::open(
        win::hkey_current_user(),
        win::VIEW_64,
        r"Software\Microsoft\Windows\CurrentVersion\StorageSense\Parameters\StoragePolicy",
    )?;
    Some(key.get_u32("01")? == 1)
}
