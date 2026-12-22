//! Lingua dell'interfaccia. La finestra e il thread di lavoro condividono la scelta.
//! Gli identificatori delle pagine e le chiavi delle preferenze restano invariati.
use std::sync::atomic::{AtomicBool, Ordering};
static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set_english(on: bool) {
    ENGLISH.store(on, Ordering::Relaxed);
}
pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}
pub fn preference(saved: Option<&str>) -> bool {
    match saved {
        Some("en") => true,
        Some("it") => false,
        _ => {
            #[link(name = "kernel32")]
            extern "system" {
                fn GetUserDefaultUILanguage() -> u16;
            }
            // SAFETY: nessun parametro o puntatore. Il LANGID usa 10 bit per la lingua primaria.
            let id = unsafe { GetUserDefaultUILanguage() };
            id != 0 && id & 0x03ff != 0x10
        }
    }
}
pub fn tr(it: &'static str, en: &'static str) -> &'static str {
    if english() {
        en
    } else {
        it
    }
}

// Entrambe le varianti sono verificate dal compilatore, compresi i parametri.
macro_rules! ui_format {
    ($it:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::english() { format!($en $(, $arg)*) } else { format!($it $(, $arg)*) }
    }
}

pub fn label(s: &str) -> &str {
    if !english() {
        return s;
    }
    match s {
        "File temporanei utente" => "User temporary files",
        "Residui aggiornatori app (*-updater)" => "App updater leftovers (*-updater)",
        "Dump di crash e report WER" => "Crash dumps and WER reports",
        "Cache browser e Internet" => "Browser and Internet caches",
        "Cache sviluppatore rigenerabili" => "Rebuildable developer caches",
        "Temp di sistema e Prefetch" => "System Temp and Prefetch",
        "NuGet pacchetti globali" => "Global NuGet packages",
        "Cache ML (HF/Torch/mpl)" => "ML caches (HF/Torch/mpl)",
        "collegamento/junction ignorato" => "link or junction skipped",
        "non e' una cartella, ignorato" => "not a folder, skipped",
        "accesso negato" => "access denied",
        "Temp utente" => "User Temp",
        "non accessibile, ignorata" => "inaccessible, skipped",
        "elenco processi non disponibile: cache browser saltate per sicurezza" => "process list unavailable, browser caches skipped for safety",
        "Temp di Windows" => "Windows Temp",
        "richiede amministratore" => "administrator rights required",
        "Temp di Windows / Prefetch" => "Windows Temp / Prefetch",
        "Quarantena e dati di Tergo: si svuota dalla scheda Quarantena." => "Tergo data and quarantine. Empty it from the Quarantine tab.",
        "File personali: Tergo non li tocca mai." => "Personal files are protected.",
        "Fuori dalle aree autorizzate: Tergo non la tocca." => "Outside the permitted locations. Tergo leaves this folder alone.",
        "Dati di app: spostabili solo se risultano residui (scheda Residui AppData)." => "App data. Only confirmed leftovers can be moved from the AppData tab.",
        "Programma installato: si rimuove da Impostazioni di Windows." => "Installed software. Uninstall it in Windows Settings.",
        "Dati condivisi dei programmi: Tergo non li tocca." => "Shared program data is protected.",
        "Sistema: lo riducono solo gli strumenti Microsoft (scheda Windows)." => "System files. Only Microsoft tools on the Windows tab can reduce this folder.",
        "attiva in questo momento" => "currently active",
        "aggiornata nelle ultime 24 ore" => "updated in the last 24 hours",
        "cwd non rilevato nel transcript (fail-closed)" => "working directory missing from transcript, skipped",
        "progetto con modifiche non committate (possibile lavoro/PR in corso)" => "project has uncommitted changes",
        "Codex in esecuzione (chiudilo per pulire le sue sessioni)" => "Codex is running. Close it to clean sessions.",
        "API OpenCode non raggiungibile: stato attivo non verificabile" => "OpenCode API unreachable, cannot verify activity",
        "comando opencode non trovato nel PATH" => "opencode not found in PATH",
        "Lumen in esecuzione (chiudilo per pulire le sue sessioni)" => "Lumen is running. Close it to clean sessions.",
        "sessione non conclusa (in corso)" => "session still in progress",
        "stato sessione non riconosciuto come concluso" => "session status does not confirm completion",
        "nome senza token alfanumerici" => "no alphanumeric tokens",
        "tooling/sistema noto (EXACT_SKIP)" => "known tool or system component (EXACT_SKIP)",
        "esclusione locale (esclusioni.txt)" => "local exclusion (esclusioni.txt)",
        "cartella aggiornatori (*-updater, categoria 2)" => "updater folder (*-updater, category 2)",
        "solo token generici" => "only generic tokens",
        "Sessioni AI concluse" => "Completed AI sessions",
        "Residui AppData in quarantena" => "Quarantine AppData leftovers",
        "Elementi 'in forse' in quarantena" => "Quarantine items for review",
        "Shim orfani in quarantena" => "Quarantine orphaned shims",
        "Pulizia sicura dei file" => "Safe file cleanup",
        "Cache shader GPU" => "GPU shader cache",
        "Dump di sistema e WER" => "System dumps and WER",
        "Pulizia disco (profilo salvato)" => "Disk Cleanup (saved profile)",
        "Residui degli aggiornamenti di Windows" => "Windows Update leftovers",
        "Cache Delivery Optimization" => "Delivery Optimization cache",
        "DISM: pulizia component store" => "DISM component store cleanup",
        "Svuotamento Cestino" => "Empty Recycle Bin",
        "Eliminazione definitiva dalla quarantena" => "Permanently delete from quarantine",
        "Ripristino dalla quarantena" => "Restore from quarantine",
        "Pulizia disco di Windows" => "Windows Disk Cleanup",
        "Configurazione profilo Pulizia disco" => "Configure Disk Cleanup profile",
        "Sessioni AI rimosse dai database" => "AI sessions removed from databases",
        "nome generico 'Client': profilo di app Electron/Chromium non identificata; possibile residuo di un'app rimossa oppure dato di un'app portatile ancora usata." => "Generic Client profile. It may belong to a removed Electron or Chromium app or a portable app still in use.",
        "nome generico 'desktop': profilo Electron non associabile con certezza a un'app; possibile residuo di app disinstallata o dato di app portatile." => "Generic desktop profile. It may belong to an uninstalled or portable Electron app.",
        "profilo Electron generico: nessuna app associata univoca; possibile residuo di un'app di test o rimossa." => "Generic Electron profile, possibly left behind by a test or a removed app.",
        "cartella di produttore noto (Adobe) ma nessuna app Adobe risulta registrata: probabile residuo di Creative Cloud/installer; potrebbe servire a un'app portatile o Store non rilevata." => "No Adobe app registered. This may be a Creative Cloud leftover or data for a portable or Store app.",
        "cartella di produttore noto (Mozilla) ma nessun Firefox/Thunderbird risulta registrato: possibile profilo residuo; potrebbe servire a un'app portatile." => "No Firefox or Thunderbird installation registered. A portable app may still use this profile.",
        "tooling Azure Functions di Visual Studio (non e' un residuo di app disinstallata): se usi quel workload verra' riscaricato; se non lo usi libera spazio." => "Visual Studio tooling for Azure Functions. If needed, Visual Studio downloads it again.",
        "cartella _bak di pacchetto Store: backup/residuo di un pacchetto non piu' attivo (es. Minecraft Bedrock); nessun pacchetto installato usa questo nome." => "Backup from an inactive Store package. No installed package uses this name.",
        "collegamento/junction (reparse point)" => "link or junction (reparse point)",
        "cartella di installazione/processo attivo in AppData" => "installation folder or running process in AppData",
        "versione Android Studio attiva (product-info.json)" => "active Android Studio version (product-info.json)",
        "versione IDE JetBrains attiva (product-info.json)" => "active JetBrains IDE version (product-info.json)",
        "LOCALAPPDATA non disponibile: pulizia annullata" => "LOCALAPPDATA unavailable, cleanup cancelled",
        "LOCALAPPDATA non valida: pulizia annullata" => "invalid LOCALAPPDATA, cleanup cancelled",
        "LOCALAPPDATA non disponibile" => "LOCALAPPDATA unavailable",
        "elemento non piu' presente" => "item no longer exists",
        "non e' piu' un file/cartella normale" => "no longer a regular file or folder",
        "riferimento quarantena non valido" => "invalid quarantine reference",
        "percorso della quarantena non verificabile" => "could not verify quarantine path",
        "il lotto non e' dentro la quarantena" => "batch is outside quarantine",
        "elemento cambiato o non piu' registrato in quarantena" => "item changed or no longer registered in quarantine",
        "elemento non trovato in quarantena" => "item missing from quarantine",
        "percorso originale non valido" => "invalid original path",
        "non eliminato completamente (file in uso o non accessibili)" => "incomplete deletion (busy or inaccessible files)",
        "Lumen: APPDATA non disponibile, eliminazione non riuscita" => "Lumen: APPDATA unavailable, deletion failed",
        "quarantena" => "quarantine",
        _ => s,
    }
}
/// Traduce solo i messaggi del motore. I valori esterni (nomi, percorsi,
/// errori di Windows) vengono copiati senza sostituzioni al loro interno.
pub fn detail(s: &str) -> String {
    if !english() {
        return s.to_owned();
    }
    for (prefix, suffix, start, end) in [
        ("token protetto ", "", "protected token ", ""),
        ("comando in PATH: ", "", "command on PATH: ", ""),
        ("corrisponde a ", " (match esatto)", "matches ", " (exact match)"),
        ("corrisponde a ", " (token in comune)", "matches ", " (shared token)"),
        (
            "corrisponde a ",
            " (prefisso >= 7 caratteri)",
            "matches ",
            " (prefix of 7 or more characters)",
        ),
        (
            "processo ",
            " in esecuzione (chiudilo e rilancia)",
            "",
            " is running. Close it and scan again.",
        ),
        (
            "msedgewebview2.exe in esecuzione (",
            " cartelle EBWebView saltate)",
            "msedgewebview2.exe is running (",
            " EBWebView folders skipped)",
        ),
        (
            "apertura Impostazioni Sensore memoria non riuscita (codice ",
            ")",
            "Could not open Storage Sense (code ",
            ")",
        ),
        (
            "apertura Impostazioni Archiviazione non riuscita (codice ",
            ")",
            "Could not open Storage settings (code ",
            ")",
        ),
        ("creazione cartella non riuscita: ", "", "could not create folder: ", ""),
        ("creazione lotto non riuscita: ", "", "could not create batch: ", ""),
        (
            "spostamento non riuscito (in uso?): ",
            "",
            "move failed (possibly in use): ",
            "",
        ),
        (
            "scrittura manifest non riuscita: ",
            "; spostamenti annullati",
            "could not write manifest: ",
            ". Moves rolled back.",
        ),
        ("manifest non leggibile: ", "", "could not read manifest: ", ""),
        ("la destinazione esiste gia': ", "", "destination already exists: ", ""),
        (
            "impossibile ricreare la cartella originale: ",
            "",
            "could not recreate original folder: ",
            "",
        ),
        ("ripristino non riuscito: ", "", "restore failed: ", ""),
        ("", ": eliminazione non riuscita", "", ": deletion failed"),
        (
            "",
            ": non piu' idonea al ricontrollo, saltata",
            "",
            ": skipped after eligibility recheck",
        ),
    ] {
        if let Some(value) = s.strip_prefix(prefix).and_then(|v| v.strip_suffix(suffix)) {
            return format!("{start}{value}{end}");
        }
    }
    for (prefix, en) in [
        ("Cache gestita da Pulizia sicura: ", "Cache managed by Safe cleanup: "),
        (
            "Pulizia sicura libera solo le cache al suo interno: ",
            "Safe cleanup only clears caches inside this folder: ",
        ),
    ] {
        if let Some(cat) = s.strip_prefix(prefix).and_then(|v| v.strip_suffix('.')) {
            return format!("{en}{}.", label(cat));
        }
    }
    if let Some((tool, err)) = s.strip_prefix("avvio ").and_then(|v| v.split_once(" non riuscito: ")) {
        return format!("Could not start {tool}: {err}");
    }
    for (it, en) in [
        ("cartella di Tergo", "Tergo folder"),
        ("quarantena", "quarantine"),
        ("lotto", "batch"),
    ] {
        if let Some(message) = s.strip_prefix(it) {
            if message == " non e' una cartella" {
                return format!("{en} is not a folder");
            }
            if message.starts_with(": ") {
                return format!("{en}{message}");
            }
        }
    }
    label(s).to_owned()
}

pub fn space_label(s: &str) -> String {
    if english() {
        if let Some((root, path)) = s.split_once('\\') {
            let root = match root {
                "Profilo" => "Profile",
                "Programmi" => "Program Files",
                "Programmi (x86)" => "Program Files (x86)",
                _ => root,
            };
            return format!("{root}\\{path}");
        }
    }
    s.to_owned()
}

pub fn history(s: &str) -> String {
    s.split(", ")
        .map(|part| {
            if english() {
                return label(part);
            }
            match part {
                "Completed AI sessions" => "Sessioni AI concluse",
                "Quarantine AppData leftovers" => "Residui AppData in quarantena",
                "Quarantine items for review" => "Elementi 'in forse' in quarantena",
                "Quarantine orphaned shims" => "Shim orfani in quarantena",
                "Safe file cleanup" => "Pulizia sicura dei file",
                "GPU shader cache" => "Cache shader GPU",
                "System dumps and WER" => "Dump di sistema e WER",
                "Disk Cleanup (saved profile)" => "Pulizia disco (profilo salvato)",
                "Windows Update leftovers" => "Residui degli aggiornamenti di Windows",
                "Delivery Optimization cache" => "Cache Delivery Optimization",
                "DISM component store cleanup" => "DISM: pulizia component store",
                "Empty Recycle Bin" => "Svuotamento Cestino",
                "Permanently delete from quarantine" => "Eliminazione definitiva dalla quarantena",
                "Restore from quarantine" => "Ripristino dalla quarantena",
                "Windows Disk Cleanup" => "Pulizia disco di Windows",
                "Configure Disk Cleanup profile" => "Configurazione profilo Pulizia disco",
                "AI sessions removed from databases" => "Sessioni AI rimosse dai database",
                _ => part,
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_language_wins() {
        assert!(preference(Some("en")));
        assert!(!preference(Some("it")));
    }
}
