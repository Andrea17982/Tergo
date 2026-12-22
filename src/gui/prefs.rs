//! Preferenze della UI grafica: le scelte dell'utente restano tra un avvio e
//! l'altro in `%LOCALAPPDATA%\Tergo\preferenze-gui.txt`.
//!
//! Formato testuale `chiave=valore`, una voce per riga, `#` per i commenti.
//! Un file mancante, illeggibile o con voci sconosciute non blocca mai l'app:
//! le voci non valide vengono ignorate e restano i valori predefiniti.

use std::collections::BTreeMap;
use std::path::PathBuf;

const FILE_NAME: &str = "preferenze-gui.txt";

#[derive(Default, Clone, PartialEq, Debug)]
pub struct Prefs {
    map: BTreeMap<String, String>,
}

impl Prefs {
    pub fn path() -> Option<PathBuf> {
        let local = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
        Some(PathBuf::from(local).join("Tergo").join(FILE_NAME))
    }

    pub fn load() -> Prefs {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    pub fn parse(text: &str) -> Prefs {
        let mut map = BTreeMap::new();
        for line in text.lines() {
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let k = k.trim();
                if !k.is_empty() {
                    map.insert(k.to_string(), v.trim().to_string());
                }
            }
        }
        Prefs { map }
    }

    pub fn to_text(&self) -> String {
        let mut out = String::from(
            "# Preferenze di tergo-gui.exe: scelte ricordate tra un avvio e l'altro.\n\
             # Si puo' eliminare questo file per tornare ai valori predefiniti.\n",
        );
        for (k, v) in &self.map {
            out.push_str(k);
            out.push('=');
            out.push_str(v);
            out.push('\n');
        }
        out
    }

    /// Scrittura atomica: file temporaneo accanto e poi rinomina.
    pub fn save_text(text: &str) -> Result<(), String> {
        let path = Self::path().ok_or("LOCALAPPDATA non disponibile")?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.map.get(key).map(String::as_str)
    }

    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        self.map.insert(key.to_string(), value.into());
    }

    /// Aggiorna `target` solo se la voce esiste ed e' `0` o `1`.
    pub fn read_bool(&self, key: &str, target: &mut bool) {
        match self.get(key) {
            Some("1") => *target = true,
            Some("0") => *target = false,
            _ => {}
        }
    }

    pub fn set_bool(&mut self, key: &str, value: bool) {
        self.set(key, if value { "1" } else { "0" });
    }

    /// Elenco di percorsi separati da `|` (carattere non valido nei percorsi Windows).
    pub fn paths(&self, key: &str) -> Vec<PathBuf> {
        self.get(key)
            .map(|v| v.split('|').filter(|s| !s.is_empty()).map(PathBuf::from).collect())
            .unwrap_or_default()
    }

    pub fn set_paths<'a>(&mut self, key: &str, paths: impl Iterator<Item = &'a PathBuf>) {
        let mut items: Vec<String> = paths
            .map(|p| p.to_string_lossy().into_owned())
            .filter(|s| !s.contains('|') && !s.contains('\n'))
            .collect();
        items.sort();
        self.set(key, items.join("|"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_invalid_lines() {
        let mut p = Prefs::default();
        p.set_bool("cat.temp", true);
        p.set_bool("sessioni", false);
        p.set("eta", "168");
        let paths = [PathBuf::from(r"C:\b\due"), PathBuf::from(r"C:\a\uno")];
        p.set_paths("residui_esclusi", paths.iter());
        let back = Prefs::parse(&p.to_text());
        assert_eq!(back, p);
        assert_eq!(back.paths("residui_esclusi"), vec![PathBuf::from(r"C:\a\uno"), PathBuf::from(r"C:\b\due")]);

        let q = Prefs::parse("\u{feff}# commento\n\nsenza-uguale\n=vuota\ncat.temp = 0 \nx=forse\n");
        let mut on = true;
        q.read_bool("cat.temp", &mut on);
        assert!(!on);
        let mut keep = true;
        q.read_bool("x", &mut keep);
        q.read_bool("assente", &mut keep);
        assert!(keep, "valori non validi o assenti lasciano il predefinito");
        assert_eq!(q.get(""), None);
    }
}
