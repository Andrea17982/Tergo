//! Ultima analisi completa, in `%LOCALAPPDATA%\Tergo\ultima-analisi.tsv`.
//!
//! Serve solo a mostrare subito qualcosa all'apertura: le parti lette da qui sono
//! marcate `Part::Old` e nessuna azione puo' partire finche' l'analisi nuova non
//! le ha sostituite. Un file assente, vecchio o rovinato viene ignorato.

use std::path::PathBuf;

use tergo::orphans::{BaseKind, OrphanCandidate, QuestionableItem};
use tergo::sessions::SessionEntry;

use super::*;

const HEADER: &str = "tergo-analisi-1";

fn path() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(local).join("Tergo").join("ultima-analisi.tsv"))
}

/// La cache vale solo per gli stessi permessi e le stesse soglie.
fn key(p: &Params) -> String {
    format!("{HEADER}\t{}\t{}\t{}", p.admin as u8, p.age_hours, p.orphan_opts.include_recent_questionable as u8)
}

pub fn save(s: &Scans, p: &Params, stamp: &str) {
    let Some(path) = path() else { return };
    let tmp = path.with_extension("tmp");
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&tmp, encode(s, p, stamp)))
        .and_then(|()| std::fs::rename(&tmp, &path));
    if written.is_err() {
        // E' solo un'accelerazione: senza cache la prossima apertura rianalizza.
        let _ = std::fs::remove_file(&tmp);
    }
}

pub fn load(p: &Params) -> Option<(Scans, String)> {
    decode(&std::fs::read_to_string(path()?).ok()?, p)
}

fn encode(s: &Scans, p: &Params, stamp: &str) -> String {
    let mut lines = vec![format!("{}\t{stamp}", key(p))];
    let row = |name: &str, i: usize, v: &[u64]| {
        let nums: Vec<String> = v.iter().map(u64::to_string).collect();
        format!("{name}\t{i}\t{}", nums.join("\t"))
    };
    for (i, c) in s.report.cats.iter().enumerate() {
        lines.push(row("cat", i, &[
            c.eligible_files, c.eligible_bytes, c.protected_files, c.protected_bytes, c.readonly_files, c.readonly_bytes,
        ]));
    }
    for (i, d) in s.report.dev_targets.iter().enumerate() {
        lines.push(row("dev", i, &[
            d.present as u64, d.eligible_files, d.eligible_bytes, d.protected_files, d.protected_bytes, d.readonly_files,
            d.readonly_bytes,
        ]));
    }
    let w = &s.win;
    lines.push(row("win", 0, &[
        w.shader.files, w.shader.bytes, w.system.files, w.system.bytes, w.recycle.items, w.recycle.bytes,
        w.sageset_handlers as u64, w.storage_sense.map_or(2, u64::from), w.docker as u64,
    ]));
    for e in s.sessions.eligible() {
        let cli = CliKind::all().iter().position(|c| *c == e.cli).unwrap_or(0);
        let action = (e.action != SessionAction::Quarantine) as u8;
        lines.push(format!("sess\t{cli}\t{action}\t{}\t{}", e.bytes, e.id));
    }
    let folder = |tag: &str, c: &OrphanCandidate, reason: &str| {
        let base = (c.base == BaseKind::Local) as u8;
        let name = c.subpath.map_or_else(|| c.name.clone(), |sub| format!("{sub}\\{}", c.name));
        format!("{tag}\t{base}\t{}\t{}\t{}\t{name}\t{}\t{reason}", c.bytes, c.files, c.idle_days, c.path.display())
    };
    lines.extend(s.appdata.candidates.iter().map(|c| folder("res", c, "")));
    lines.extend(s.appdata.questionable.iter().map(|q| folder("dub", &q.candidate, q.reason)));
    lines.retain(|l| !l.contains(['\n', '\r']));
    lines.push("fine".into());
    lines.join("\n")
}

fn decode(text: &str, p: &Params) -> Option<(Scans, String)> {
    let mut lines = text.lines();
    let stamp = lines.next()?.strip_prefix(&key(p))?.strip_prefix('\t')?.to_string();
    history::seconds_of(&stamp)?;
    let mut s = Scans::empty();
    let mut complete = false;
    for line in lines {
        let f: Vec<&str> = line.split('\t').collect();
        let n = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok());
        match f[0] {
            "cat" => {
                let c = s.report.cats.get_mut(n(1)? as usize)?;
                (c.eligible_files, c.eligible_bytes) = (n(2)?, n(3)?);
                (c.protected_files, c.protected_bytes) = (n(4)?, n(5)?);
                (c.readonly_files, c.readonly_bytes) = (n(6)?, n(7)?);
            }
            "dev" => {
                let d = s.report.dev_targets.get_mut(n(1)? as usize)?;
                d.present = n(2)? == 1;
                (d.eligible_files, d.eligible_bytes) = (n(3)?, n(4)?);
                (d.protected_files, d.protected_bytes) = (n(5)?, n(6)?);
                (d.readonly_files, d.readonly_bytes) = (n(7)?, n(8)?);
            }
            "win" => {
                s.win = WinInfo {
                    shader: CleanupScan { files: n(2)?, bytes: n(3)? },
                    system: CleanupScan { files: n(4)?, bytes: n(5)? },
                    recycle: RecycleBinInfo { items: n(6)?, bytes: n(7)? },
                    sageset_handlers: n(8)? as usize,
                    storage_sense: [Some(false), Some(true), None].get(n(9)? as usize).copied()?,
                    docker: n(10)? == 1,
                }
            }
            "sess" => s.sessions.entries.push(SessionEntry {
                cli: *CliKind::all().get(n(1)? as usize)?,
                id: f.get(5)?.to_string(),
                project: String::new(),
                paths: Vec::new(),
                bytes: n(4)?,
                files: 0,
                idle_days: 0,
                eligible: true,
                skip_reason: String::new(),
                action: if n(2)? == 0 { SessionAction::Quarantine } else { SessionAction::OpenCodeDelete },
            }),
            "res" | "dub" => {
                let candidate = OrphanCandidate {
                    base: if n(1)? == 1 { BaseKind::Local } else { BaseKind::Roaming },
                    name: f.get(5)?.to_string(),
                    subpath: None,
                    path: PathBuf::from(f.get(6)?),
                    bytes: n(2)?,
                    files: n(3)?,
                    idle_days: n(4)?,
                    hints: Vec::new(),
                };
                if f[0] == "res" {
                    s.appdata.candidates.push(candidate);
                } else {
                    // `reason` e' `'static`: poche righe, lette una volta per avvio.
                    let reason: &'static str = Box::leak(f.get(7)?.to_string().into_boxed_str());
                    s.appdata.questionable.push(QuestionableItem { candidate, reason });
                }
            }
            "fine" => complete = true,
            _ => return None,
        }
    }
    s.parts = [Part::Old, Part::Old, Part::Old, Part::Old, Part::Missing];
    complete.then_some((s, stamp))
}

/// Cio' che l'app ritrova alla riapertura.
#[cfg(test)]
pub fn reopened(s: &Scans) -> Scans {
    let p = tests::params(168);
    decode(&encode(s, &p, "20261222-101500"), &p).expect("cache valida").0
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn params(age_hours: u64) -> Params {
        Params {
            admin: false,
            age_hours,
            workers: 1,
            clean_opts: CleanOptions::default(),
            orphan_opts: OrphanScanOptions::default(),
        }
    }

    #[test]
    fn round_trip_is_never_actionable() {
        let mut s = Scans::empty();
        s.report.cats[0].eligible_bytes = 42;
        s.report.dev_targets[3].present = true;
        s.win.storage_sense = Some(true);
        s.win.recycle.items = 9;
        s.appdata.candidates.push(OrphanCandidate {
            base: BaseKind::Local,
            name: "AndroidStudio2024".into(),
            subpath: Some("Google"),
            path: PathBuf::from(r"C:\x\Google\AndroidStudio2024"),
            bytes: 7,
            files: 1,
            idle_days: 60,
            hints: vec![],
        });
        let text = encode(&s, &params(168), "20261222-101500");
        let (back, stamp) = decode(&text, &params(168)).expect("cache valida");
        assert_eq!(stamp, "20261222-101500");
        assert_eq!(back.report.cats[0].eligible_bytes, 42);
        assert!(back.report.dev_targets[3].present);
        assert_eq!((back.win.storage_sense, back.win.recycle.items), (Some(true), 9));
        assert_eq!(back.appdata.candidates[0].display_path(), s.appdata.candidates[0].display_path());
        for page in 0..PAGE_KEYS.len() {
            assert!(page >= PAGE_SPACE || !back.ready(page), "mai agire su dati vecchi: {page}");
        }

        assert!(decode(&text, &params(24)).is_none(), "soglia diversa");
        assert!(decode(text.trim_end_matches("fine"), &params(168)).is_none(), "file troncato");
        assert!(decode("", &params(168)).is_none());
    }
}
