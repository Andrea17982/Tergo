//! Storico delle pulizie della GUI in `%LOCALAPPDATA%\Tergo\storico.tsv`.
//!
//! File in sola aggiunta con due tipi di riga (campi separati da tabulazione):
//!   `pulizia  STAMP  byte_liberati  byte_in_quarantena  problemi`
//!   `base     STAMP  chiave  byte`   dimensione delle cache subito dopo la pulizia
//! Il confronto tra la base e l'analisi attuale mostra cosa ricresce piu' in fretta.

use std::io::Write;
use std::path::PathBuf;

use tergo::cleaner::{Cat, ScanReport, CATS, DEV_TARGETS};

pub struct Run {
    pub stamp: String,
    pub freed: u64,
    pub moved: u64,
    pub failures: u64,
}

#[derive(Default)]
pub struct History {
    /// Dalla piu' vecchia alla piu' recente.
    pub runs: Vec<Run>,
    base_stamp: String,
    base: Vec<(String, u64)>,
}

pub struct Growth {
    pub title: &'static str,
    pub bytes: u64,
    pub per_day: u64,
    pub days: i64,
}

fn path() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(local).join("Tergo").join("storico.tsv"))
}

/// Numero progressivo del giorno di `YYYYMMDD…` (0 = 01/01/1970).
pub fn day_of(stamp: &str) -> Option<i64> {
    let d = stamp.get(..8).filter(|d| d.bytes().all(|b| b.is_ascii_digit()))?;
    let (y, m, day): (i64, i64, i64) = (d[..4].parse().ok()?, d[4..6].parse().ok()?, d[6..].parse().ok()?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + day - 1;
    Some(era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468)
}

/// `YYYYMMDD-HHMMSS` -> `15/12/2026 18:30`.
pub fn pretty(stamp: &str) -> String {
    match (day_of(stamp), stamp.get(9..13)) {
        (Some(_), Some(t)) if stamp.is_ascii() => {
            format!("{}/{}/{} {}:{}", &stamp[6..8], &stamp[4..6], &stamp[..4], &t[..2], &t[2..])
        }
        _ => stamp.to_string(),
    }
}

/// Dimensione attuale di ogni cache confrontabile: vecchi e recenti insieme.
fn sizes(r: &ScanReport) -> Vec<(String, &'static str, u64)> {
    let mut out = Vec::new();
    for cat in CATS {
        // Prefetch dipende dai permessi, devcache e' misurata per sottovoce; con un
        // browser aperto la sua cache non viene letta e il confronto sarebbe falso.
        let partial = r.skipped_roots.iter().any(|s| {
            s.cat == cat && (s.reason.contains("esecuzione") || s.reason.contains("processi"))
        });
        if matches!(cat, Cat::Prefetch | Cat::DevCache) || partial {
            continue;
        }
        let c = &r.cats[cat.idx()];
        out.push((cat.key().to_string(), cat.title(), c.eligible_bytes + c.protected_bytes));
    }
    for t in DEV_TARGETS {
        let d = &r.dev_targets[t.idx()];
        if d.present {
            out.push((format!("dev.{}", t.key()), t.label(), d.eligible_bytes + d.protected_bytes));
        }
    }
    out
}

impl History {
    pub fn load() -> History {
        path().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| Self::parse(&t)).unwrap_or_default()
    }

    fn parse(text: &str) -> History {
        let mut h = History::default();
        for line in text.lines() {
            h.push_line(line);
        }
        h
    }

    fn push_line(&mut self, line: &str) {
        let f: Vec<&str> = line.split('\t').collect();
        let num = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok());
        let Some(stamp) = f.get(1).filter(|s| day_of(s).is_some()) else { return };
        match f[0] {
            "pulizia" => {
                if let (Some(freed), Some(moved), Some(failures)) = (num(2), num(3), num(4)) {
                    self.runs.push(Run { stamp: stamp.to_string(), freed, moved, failures });
                }
            }
            "base" => {
                if let Some(bytes) = num(3) {
                    if self.base_stamp != *stamp {
                        self.base_stamp = stamp.to_string();
                        self.base.clear();
                    }
                    self.base.push((f[2].to_string(), bytes));
                }
            }
            _ => {}
        }
    }

    fn append(&mut self, lines: &[String], persist: bool) -> Result<(), String> {
        for l in lines {
            self.push_line(l);
        }
        if !persist || lines.is_empty() {
            return Ok(());
        }
        let path = path().ok_or("LOCALAPPDATA non disponibile")?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let mut text = lines.join("\n");
        text.push('\n');
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut f| f.write_all(text.as_bytes()))
            .map_err(|e| e.to_string())
    }

    pub fn add_run(&mut self, stamp: &str, freed: u64, moved: u64, failures: usize, persist: bool) -> Result<(), String> {
        self.append(&[format!("pulizia\t{stamp}\t{freed}\t{moved}\t{failures}")], persist)
    }

    pub fn set_base(&mut self, stamp: &str, r: &ScanReport, persist: bool) -> Result<(), String> {
        let lines: Vec<String> = sizes(r).iter().map(|(k, _, b)| format!("base\t{stamp}\t{k}\t{b}")).collect();
        self.append(&lines, persist)
    }

    /// Byte liberati in totale e negli ultimi 30 giorni.
    pub fn freed(&self, today: i64) -> (u64, u64) {
        self.runs.iter().fold((0, 0), |(all, month), r| {
            let recent = day_of(&r.stamp).is_some_and(|d| today - d < 30);
            (all + r.freed, month + if recent { r.freed } else { 0 })
        })
    }

    /// Cache cresciute dall'ultima pulizia, dalla piu' veloce. Serve almeno un giorno.
    pub fn growth(&self, r: &ScanReport, today: i64) -> Vec<Growth> {
        let days = day_of(&self.base_stamp).map_or(0, |d| today - d);
        if days < 1 {
            return Vec::new();
        }
        let mut out: Vec<Growth> = sizes(r)
            .into_iter()
            .filter_map(|(key, title, now)| {
                let before = self.base.iter().find(|(k, _)| *k == key)?.1;
                let bytes = now.checked_sub(before).filter(|b| *b > 0)?;
                Some(Growth { title, bytes, per_day: bytes / days as u64, days })
            })
            .collect();
        out.sort_by_key(|g| std::cmp::Reverse(g.bytes));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_dates() {
        assert_eq!(day_of("19700101-000000"), Some(0));
        assert_eq!(day_of("20261222"), Some(20_809));
        assert_eq!(day_of("20240301").unwrap() - day_of("20240228").unwrap(), 2);
        assert_eq!(day_of("20261322"), None);
        assert_eq!(day_of("lotto"), None);
        assert_eq!(pretty("20261215-183049"), "15/12/2026 18:30");
        assert_eq!(pretty("?"), "?");
    }

    #[test]
    fn totals_and_growth() {
        let mut r = crate::empty_report();
        r.cats[Cat::Temp.idx()].eligible_bytes = 100;
        r.cats[Cat::Dumps.idx()].protected_bytes = 50;
        let mut h = History::parse("riga rotta\npulizia\t20261001-100000\t500\t7\t0\npulizia\tx\t1\t1\t1\n");
        h.add_run("20261220-100000", 300, 0, 1, false).unwrap();
        h.set_base("20261220-100000", &r, false).unwrap();
        let today = day_of("20261222").unwrap();
        assert_eq!(h.freed(today), (800, 300));
        assert!(h.growth(&r, today).is_empty(), "nessuna crescita");
        r.cats[Cat::Temp.idx()].protected_bytes = 40;
        r.cats[Cat::Dumps.idx()].protected_bytes = 950;
        let g = h.growth(&r, today);
        assert_eq!(g.len(), 2);
        assert_eq!((g[0].title, g[0].bytes, g[0].per_day), (Cat::Dumps.title(), 900, 450));
        assert!(h.growth(&r, today - 2).is_empty(), "stesso giorno: dato non significativo");
    }
}
