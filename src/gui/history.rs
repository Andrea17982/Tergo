//! Storico delle pulizie della GUI in `%LOCALAPPDATA%\Tergo\storico.tsv`.
//!
//! File in sola aggiunta con due tipi di riga (campi separati da tabulazione):
//!   `pulizia  STAMP  byte_liberati  byte_in_quarantena  problemi  misurate  non_misurate`
//!      (gli ultimi due campi elencano le operazioni; mancano nelle righe della 1.7.0)
//!   `base     STAMP  chiave  byte`   dimensione delle cache subito dopo la pulizia
//! Il confronto tra la base e l'analisi attuale mostra cosa ricresce piu' in fretta.

use std::io::Write;
use std::path::PathBuf;

use tergo::cleaner::{Cat, ScanReport, CATS, DEV_TARGETS};

use super::{Outcome, Part, Scans, P_CLEAN};

pub struct Run {
    pub stamp: String,
    pub freed: u64,
    pub moved: u64,
    pub failures: u64,
    /// Operazioni i cui byte sono nei totali.
    pub measured: String,
    /// Operazioni riuscite senza una misura dello spazio (Docker, DISM…).
    pub unmeasured: String,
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

pub const DAY: i64 = 86_400;

/// Secondi (ora locale) di `YYYYMMDD-HHMMSS`, con un eventuale suffisso `-N` dei
/// lotti di quarantena. `None` se la data o l'ora non esistono.
pub fn seconds_of(stamp: &str) -> Option<i64> {
    let mut parts = stamp.splitn(3, '-');
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (d, t) = (parts.next()?, parts.next()?);
    if d.len() != 8 || t.len() != 6 || !digits(d) || !digits(t) || !parts.next().is_none_or(digits) {
        return None;
    }
    let n = |s: &str| s.parse::<i64>().ok();
    let (y, m, day) = (n(&d[..4])?, n(&d[4..6])?, n(&d[6..])?);
    let (hour, min, sec) = (n(&t[..2])?, n(&t[2..4])?, n(&t[4..])?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let last = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 28 + i64::from(leap),
        _ => return None,
    };
    if !(1..=last).contains(&day) || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + day - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(days * DAY + hour * 3600 + min * 60 + sec)
}

/// `YYYYMMDD-HHMMSS` -> `15/12/2026 18:30`.
pub fn pretty(stamp: &str) -> String {
    if seconds_of(stamp).is_none() {
        return stamp.to_string();
    }
    format!("{}/{}/{} {}:{}", &stamp[6..8], &stamp[4..6], &stamp[..4], &stamp[9..11], &stamp[11..13])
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
        let Some(stamp) = f.get(1).filter(|s| seconds_of(s).is_some()) else { return };
        match f[0] {
            "pulizia" => {
                if let (Some(freed), Some(moved), Some(failures)) = (num(2), num(3), num(4)) {
                    self.runs.push(Run {
                        stamp: stamp.to_string(),
                        freed,
                        moved,
                        failures,
                        measured: f.get(5).unwrap_or(&"").to_string(),
                        unmeasured: f.get(6).unwrap_or(&"").to_string(),
                    });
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

    /// Registra una pulizia, anche se lo spazio liberato non e' noto. Senza
    /// operazioni riuscite non c'e' nulla da ricordare.
    pub fn add_run(&mut self, stamp: &str, o: &Outcome, persist: bool) -> Result<(), String> {
        if o.freed + o.moved == 0 && o.measured.is_empty() && o.unmeasured.is_empty() {
            return Ok(());
        }
        let (measured, unmeasured) = (o.measured.join(", "), o.unmeasured.join(", "));
        self.append(
            &[format!("pulizia\t{stamp}\t{}\t{}\t{}\t{measured}\t{unmeasured}", o.freed, o.moved, o.failures)],
            persist,
        )
    }

    pub fn set_base(&mut self, stamp: &str, r: &ScanReport, persist: bool) -> Result<(), String> {
        let lines: Vec<String> = sizes(r).iter().map(|(k, _, b)| format!("base\t{stamp}\t{k}\t{b}")).collect();
        self.append(&lines, persist)
    }

    /// Byte liberati in totale e negli ultimi 30 giorni.
    pub fn freed(&self, now: i64) -> (u64, u64) {
        self.runs.iter().fold((0, 0), |(all, month), r| {
            let recent = seconds_of(&r.stamp).is_some_and(|t| now - t < 30 * DAY);
            (all + r.freed, month + if recent { r.freed } else { 0 })
        })
    }

    /// Cache cresciute dall'ultima pulizia, dalla piu' veloce. Serve almeno un giorno.
    /// `None` finche' l'analisi delle cache non e' fresca: i dati salvati non dicono
    /// quali cache mancavano (browser aperti), quindi il confronto sarebbe falso.
    pub fn growth(&self, s: &Scans, now: i64) -> Option<Vec<Growth>> {
        (s.parts[P_CLEAN] == Part::Fresh).then(|| self.growth_of(&s.report, now))
    }

    fn growth_of(&self, r: &ScanReport, now: i64) -> Vec<Growth> {
        let days = seconds_of(&self.base_stamp).map_or(0, |t| (now - t) / DAY);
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
    use tergo::cleaner::SkippedRoot;

    fn at(stamp: &str) -> i64 {
        seconds_of(stamp).unwrap()
    }

    #[test]
    fn stamps_and_dates() {
        assert_eq!(at("19700101-000000"), 0);
        assert_eq!(at("20261222-000001"), 20_809 * DAY + 1);
        assert_eq!(at("20240301-000000") - at("20240228-000000"), 2 * DAY);
        assert_eq!(at("20261215-183049-2"), at("20261215-183049"));
        for bad in [
            "20260231-101010", "20250229-101010", "20261322-101010", "20261200-101010", "20261222-240000",
            "20261222-106000", "20261222", "20261222-1010", "20261222-101010-", "20261222-101010-x", "lotto", "",
        ] {
            assert_eq!(seconds_of(bad), None, "{bad}");
        }
        assert_eq!(pretty("20261215-183049"), "15/12/2026 18:30");
        assert_eq!(pretty("?"), "?");
    }

    #[test]
    fn totals_and_growth() {
        let mut r = crate::empty_report();
        r.cats[Cat::Temp.idx()].eligible_bytes = 100;
        r.cats[Cat::Dumps.idx()].protected_bytes = 50;
        // La seconda riga e' nel formato della 1.7.0.
        let mut h = History::parse("riga rotta\npulizia\t20261001-100000\t500\t7\t0\npulizia\tx\t1\t1\t1\n");
        let o = Outcome { freed: 300, failures: 1, ..Outcome::default() };
        h.add_run("20261220-100000", &o, false).unwrap();
        h.set_base("20261220-100000", &r, false).unwrap();
        let now = at("20261222-110000");
        assert_eq!(h.freed(now), (800, 300));
        assert!(h.growth_of(&r, now).is_empty(), "nessuna crescita");
        r.cats[Cat::Temp.idx()].protected_bytes = 40;
        r.cats[Cat::Dumps.idx()].protected_bytes = 950;
        let g = h.growth_of(&r, now);
        assert_eq!(g.len(), 2);
        assert_eq!((g[0].title, g[0].bytes, g[0].per_day), (Cat::Dumps.title(), 900, 450));
        assert!(h.growth_of(&r, at("20261221-095959")).is_empty(), "meno di un giorno intero");
    }

    #[test]
    fn runs_without_measured_bytes_are_kept() {
        let mut h = History::default();
        h.add_run("20261220-100000", &Outcome::default(), false).unwrap();
        assert!(h.runs.is_empty(), "nessuna operazione riuscita");
        let o = Outcome { measured: vec!["Shim"], unmeasured: vec!["Docker", "DISM"], ..Outcome::default() };
        h.add_run("20261220-100000", &o, false).unwrap();
        assert_eq!((h.runs[0].measured.as_str(), h.runs[0].unmeasured.as_str()), ("Shim", "Docker, DISM"));
    }

    #[test]
    fn open_browser_never_shows_as_growth() {
        let mut s = Scans::empty();
        let mut h = History::default();
        h.set_base("20261220-100000", &s.report, false).unwrap(); // browser chiuso: 0 byte
        let now = at("20261222-110000");
        // Analisi con un browser aperto: misura parziale, esclusa.
        let mut r = crate::empty_report();
        r.cats[Cat::Browser.idx()].eligible_bytes = 9000;
        r.skipped_roots.push(SkippedRoot {
            cat: Cat::Browser,
            label: "Chrome".into(),
            reason: "processo chrome.exe in esecuzione (chiudilo e rilancia)".into(),
        });
        s.apply(crate::PartData::Clean(Box::new(r)));
        assert!(h.growth(&s, now).unwrap().is_empty());
        // Riapertura: la cache conserva i byte ma non il motivo dell'esclusione.
        let reopened = crate::cache::reopened(&s);
        assert_eq!(reopened.report.cats[Cat::Browser.idx()].eligible_bytes, 9000);
        assert!(h.growth(&reopened, now).is_none(), "dati vecchi: nessuna classifica");
    }
}
