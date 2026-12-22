//! "Cosa occupa spazio": dimensione delle cartelle piu' pesanti, in sola lettura.
//!
//! Legge solo i metadati (mai il contenuto) delle cartelle di primo livello del
//! profilo, di AppData, dei programmi e di Windows. Non segue reparse point e
//! non scarica file presenti solo nel cloud. Non elimina ne' sposta nulla: per
//! ogni cartella spiega chi la gestisce e perche' Tergo la tocca o no.

use std::env;
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;

use crate::cleaner::{self, Cat};
use crate::win;

const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
const CLOUD_ONLY: u32 =
    FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;

#[derive(Clone, Debug, PartialEq)]
pub struct SpaceItem {
    pub path: PathBuf,
    pub label: String,
    pub bytes: u64,
    pub files: u64,
    /// Vero se Tergo puo' liberare almeno una parte della cartella.
    pub handled: bool,
    pub reason: String,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Area {
    Profile,
    AppData,
    Programs,
    ProgramData,
    Windows,
}

fn env_dir(name: &str) -> Option<PathBuf> {
    env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute())
}

/// Cartella vera e gia' presente sul disco: l'unica che si puo' enumerare senza
/// seguire un reindirizzamento o far scaricare qualcosa dal cloud.
fn is_local_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && has_local_attributes(m.file_attributes()))
}

fn has_local_attributes(attributes: u32) -> bool {
    attributes & (win::FILE_ATTRIBUTE_REPARSE_POINT | CLOUD_ONLY) == 0
}

/// Dimensione di un albero tramite i soli metadati dell'elenco cartelle.
fn measure(root: &Path) -> (u64, u64) {
    let (mut bytes, mut files) = (0u64, 0u64);
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if !is_local_dir(&dir) {
            continue;
        }
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if !has_local_attributes(meta.file_attributes()) {
                continue;
            }
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                bytes += meta.len();
                files += 1;
            }
        }
    }
    (bytes, files)
}

fn is_within(path: &Path, base: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().trim_end_matches('\\').to_lowercase();
    let (p, b) = (norm(path), norm(base));
    p == b || p.strip_prefix(&b).is_some_and(|rest| rest.starts_with('\\'))
}

fn explain(area: Area, path: &Path, managed: &[(Cat, PathBuf)]) -> (bool, String) {
    if let Some((cat, _)) = managed.iter().find(|(_, root)| is_within(path, root)) {
        return (true, format!("Cache gestita da Pulizia sicura: {}.", cat.title()));
    }
    if let Some((cat, _)) = managed.iter().find(|(_, root)| is_within(root, path)) {
        return (true, format!("Pulizia sicura libera solo le cache al suo interno: {}.", cat.title()));
    }
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let personal = ["desktop", "documents", "downloads", "pictures", "music", "videos", "saved games"];
    let text = match area {
        Area::AppData if name == "tergo" => {
            return (true, "Quarantena e dati di Tergo: si svuota dalla scheda Quarantena.".into())
        }
        Area::Profile if personal.contains(&name.as_str()) || name.starts_with("onedrive") => {
            "File personali: Tergo non li tocca mai."
        }
        Area::Profile => "Fuori dalle aree autorizzate: Tergo non la tocca.",
        Area::AppData => "Dati di app: spostabili solo se risultano residui (scheda Residui AppData).",
        Area::Programs => "Programma installato: si rimuove da Impostazioni di Windows.",
        Area::ProgramData => "Dati condivisi dei programmi: Tergo non li tocca.",
        Area::Windows => "Sistema: lo riducono solo gli strumenti Microsoft (scheda Windows).",
    };
    (false, text.into())
}

fn areas() -> Vec<(Area, PathBuf, &'static str)> {
    let mut out = Vec::new();
    let mut add = |area, dir: Option<PathBuf>, label| {
        if let Some(dir) = dir {
            if !out.iter().any(|(_, d, _): &(Area, PathBuf, &str)| *d == dir) {
                out.push((area, dir, label));
            }
        }
    };
    let profile = env_dir("USERPROFILE");
    add(Area::AppData, env_dir("LOCALAPPDATA"), "Local");
    add(Area::AppData, env_dir("APPDATA"), "Roaming");
    add(Area::AppData, profile.as_ref().map(|p| p.join("AppData").join("LocalLow")), "LocalLow");
    add(Area::Profile, profile, "Profilo");
    add(Area::Programs, env_dir("ProgramFiles"), "Programmi");
    add(Area::Programs, env_dir("ProgramFiles(x86)"), "Programmi (x86)");
    add(Area::ProgramData, env_dir("ProgramData"), "ProgramData");
    add(Area::Windows, env_dir("SystemRoot"), "Windows");
    out
}

/// Le `limit` cartelle piu' pesanti di almeno `min_bytes`, dalla piu' grande.
pub fn scan_space(admin: bool, workers: usize, limit: usize, min_bytes: u64) -> Vec<SpaceItem> {
    scan_areas(&areas(), &cleaner::managed_roots(admin), workers, limit, min_bytes)
}

fn scan_areas(
    areas: &[(Area, PathBuf, &str)],
    managed: &[(Cat, PathBuf)],
    workers: usize,
    limit: usize,
    min_bytes: u64,
) -> Vec<SpaceItem> {
    let mut dirs = Vec::new();
    for (area, base, label) in areas {
        if !is_local_dir(base) {
            continue;
        }
        let Ok(rd) = fs::read_dir(base) else { continue };
        for entry in rd.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_dir() || !has_local_attributes(meta.file_attributes()) {
                continue;
            }
            let path = entry.path();
            // AppData ha le sue voci: non va contata anche nel profilo.
            if areas.iter().any(|(_, other, _)| other != base && is_within(other, &path)) {
                continue;
            }
            dirs.push((*area, format!("{label}\\{}", entry.file_name().to_string_lossy()), path));
        }
    }
    let next = AtomicUsize::new(0);
    let found = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for _ in 0..workers.max(1) {
            scope.spawn(|| {
                while let Some((area, label, path)) = dirs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let (bytes, files) = measure(path);
                    if bytes < min_bytes {
                        continue;
                    }
                    let (handled, reason) = explain(*area, path, managed);
                    found.lock().unwrap_or_else(|e| e.into_inner()).push(SpaceItem {
                        path: path.clone(),
                        label: label.clone(),
                        bytes,
                        files,
                        handled,
                        reason,
                    });
                }
            });
        }
    });
    let mut items = found.into_inner().unwrap_or_else(|e| e.into_inner());
    items.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.label.cmp(&b.label)));
    items.truncate(limit);
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_folders_and_explains_without_touching() {
        let root = env::temp_dir().join(format!("tergo-space-{}", std::process::id()));
        let local = root.join("AppData").join("Local");
        let put = |p: PathBuf, n: usize| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, vec![0u8; n]).unwrap();
        };
        put(root.join("Documents").join("a").join("x.bin"), 5000);
        put(local.join("Browser").join("Cache").join("y.bin"), 3000);
        put(local.join("Temp").join("z.bin"), 2000);
        put(local.join("Piccola").join("w.bin"), 10);
        let areas = [(Area::AppData, local.clone(), "Local"), (Area::Profile, root.clone(), "Profilo")];
        let managed = [(Cat::Temp, local.join("Temp")), (Cat::Browser, local.join("Browser").join("Cache"))];

        let items = scan_areas(&areas, &managed, 2, 10, 1000);
        let seen: Vec<_> = items.iter().map(|i| (i.label.as_str(), i.bytes, i.handled)).collect();
        assert_eq!(
            seen,
            [("Profilo\\Documents", 5000, false), ("Local\\Browser", 3000, true), ("Local\\Temp", 2000, true)]
        );
        assert!(items[0].reason.contains("personali"));
        assert_eq!(scan_areas(&areas, &managed, 2, 1, 0).len(), 1);
        assert!(root.join("Documents").join("a").join("x.bin").exists());

        // Radice e primo livello reindirizzati: mai attraversati.
        let link = root.join("AppData").join("Finta");
        let out = win::command("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&local).output().unwrap();
        assert!(out.status.success());
        assert!(scan_areas(&[(Area::AppData, link.clone(), "Local")], &[], 1, 10, 0).is_empty());
        assert_eq!(measure(&link), (0, 0));
        let labels = scan_areas(&[(Area::AppData, root.join("AppData"), "X")], &[], 1, 10, 0);
        assert_eq!(labels.len(), 1, "solo la cartella vera");
        fs::remove_dir(&link).unwrap();
        // Cartelle solo cloud: ognuno dei tre attributi basta a escluderle.
        for cloud in [FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS] {
            assert!(!has_local_attributes(win::FILE_ATTRIBUTE_DIRECTORY | cloud));
        }
        // Verifica su disco con l'unico attributo impostabile a mano.
        let temp = local.join("Temp");
        assert!(win::command("attrib").arg("+O").arg(&temp).status().unwrap().success());
        assert!(!is_local_dir(&temp));
        assert_eq!(measure(&temp), (0, 0));
        assert!(!is_within(Path::new(r"C:\a\Temporanei"), Path::new(r"C:\a\Temp")));
        let _ = fs::remove_dir_all(&root);
    }
}
