//! UI nativa GPU di SlimClean, costruita con GPUI (nessuna tecnologia web).
//!
//! Binario opzionale, separato da `slimclean.exe`:
//!   cargo build --profile gui --features gui --bin slimclean-gui
//!
//! Tutte le operazioni distruttive richiedono una conferma esplicita in una
//! finestra modale; le analisi e le pulizie girano in background sul thread
//! pool di GPUI, mai sul thread grafico.

use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Div, ElementId, FontWeight, InteractiveElement,
    IntoElement, ParentElement, QuitMode, Render, SharedString, Stateful,
    StatefulInteractiveElement, Styled, TaskExt, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, px, rgb, size,
};
use gpui_platform::application;
use slimclean::cleaner::{self, Safety, ScanReport, CATS, DEFAULT_AGE_HOURS};
use slimclean::orphans::{self, OrphanReport, QuarantineItem};
use slimclean::sessions::{self, CliKind, SessionAction, SessionScan};
use slimclean::win::{self, Profile};

const VERSION: &str = env!("CARGO_PKG_VERSION");

// Palette scura sobria.
const BG: u32 = 0x0e1116;
const PANEL: u32 = 0x161b23;
const PANEL_2: u32 = 0x1e2530;
const BORDER: u32 = 0x2a3342;
const TEXT: u32 = 0xe7eaf0;
const MUTED: u32 = 0x8c96a8;
const ACCENT: u32 = 0x3b82f6;
const ACCENT_HOVER: u32 = 0x2f6fd8;
const GREEN: u32 = 0x34d399;
const GREEN_DARK: u32 = 0x0f3d31;
const AMBER: u32 = 0xfbbf24;
const AMBER_DARK: u32 = 0x3d2f0f;
const RED_DARK: u32 = 0x451a1a;

fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else if value >= 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

fn fmt_int(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

fn clip(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn clip_left(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let mut out = String::from("…");
    out.extend(text.chars().skip(count - max_chars.saturating_sub(1)));
    out
}

fn now_label() -> String {
    let raw = win::local_timestamp_compact();
    if raw.len() == 15 {
        format!(
            "{}:{}:{}",
            &raw[9..11],
            &raw[11..13],
            &raw[13..15]
        )
    } else {
        raw
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Clean,
    Sessions,
    AppData,
    Quarantine,
}

#[derive(Clone, Copy)]
enum ButtonKind {
    Primary,
    Ghost,
    Danger,
}

fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    let (bg, hover, fg, border) = match kind {
        ButtonKind::Primary => (ACCENT, ACCENT_HOVER, 0xffffff, ACCENT),
        ButtonKind::Ghost => (PANEL_2, 0x2a3444, TEXT, BORDER),
        ButtonKind::Danger => (RED_DARK, 0x5c2222, 0xfecaca, 0xb91c1c),
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .px_4()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(move |style| style.bg(rgb(hover)))
        .child(label)
}

fn disabled_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label: SharedString = label.into();
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .px_4()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(PANEL_2))
        .text_color(rgb(MUTED))
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

fn pill(text: impl Into<SharedString>, fg: u32, bg: u32) -> Div {
    let text: SharedString = text.into();
    div()
        .px_2()
        .py_1()
        .rounded_md()
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn card() -> Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded_lg()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(BORDER))
}

fn row_label(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(MUTED))
        .child(text)
}

struct ConfirmDialog {
    title: String,
    lines: Vec<String>,
    warning: String,
    confirm_label: String,
    kind: ConfirmKind,
}

enum ConfirmKind {
    CleanCategories {
        selected: [bool; 6],
        bytes: u64,
        files: u64,
    },
    CleanSessions {
        selected: Vec<(CliKind, String)>,
        file_entries: usize,
        db_entries: usize,
        bytes: u64,
    },
    QuarantineAppData {
        paths: Vec<std::path::PathBuf>,
        count: usize,
        bytes: u64,
        files: u64,
    },
    RestoreQuarantine {
        items: Vec<QuarantineItem>,
    },
    PurgeQuarantine {
        items: Vec<QuarantineItem>,
    },
}

struct SlimCleanApp {
    profile: Profile,
    tab: Tab,
    selected: [bool; 6],
    report: Option<ScanReport>,
    sessions: Option<SessionScan>,
    appdata: Option<OrphanReport>,
    quarantine: Vec<QuarantineItem>,
    busy: bool,
    busy_label: String,
    status: String,
    log: Vec<String>,
    confirm: Option<ConfirmDialog>,
}

impl SlimCleanApp {
    fn new(cx: &mut Context<Self>, tab: Tab) -> Self {
        let profile = win::build_profile();
        let mut selected = [false; 6];
        for cat in CATS {
            selected[cat.idx()] = cat.default_selected();
        }
        let mut app = SlimCleanApp {
            profile,
            tab,
            selected,
            report: None,
            sessions: None,
            appdata: None,
            quarantine: orphans::list_quarantine(),
            busy: false,
            busy_label: String::new(),
            status: "Avvio: analisi in sola lettura di file, sessioni AI e residui AppData...".into(),
            log: Vec::new(),
            confirm: None,
        };
        app.start_scan(cx);
        app
    }

    fn push_log(&mut self, line: impl Into<String>) {
        self.log.push(format!("[{}] {}", now_label(), line.into()));
        if self.log.len() > 60 {
            let excess = self.log.len() - 60;
            self.log.drain(0..excess);
        }
    }

    /// Avvia in background l'analisi completa in sola lettura.
    fn start_scan(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.busy_label = "Analisi in corso (sola lettura)...".into();
        self.status = "Analisi di file, sessioni AI e residui AppData...".into();
        cx.notify();
        let admin = self.profile.admin;
        let workers = self.profile.workers;
        cx.spawn(async move |this, cx| {
            let work = cx.background_executor().spawn(async move {
                let report = cleaner::scan_all(admin, DEFAULT_AGE_HOURS, workers);
                let sessions = sessions::scan_sessions();
                let appdata = orphans::scan_orphans(DEFAULT_AGE_HOURS, workers);
                let quarantine = orphans::list_quarantine();
                (report, sessions, appdata, quarantine)
            });
            let (report, sessions, appdata, quarantine) = work.await;
            let _ = this.update(cx, |app, cx| {
                app.report = Some(report);
                app.sessions = Some(sessions);
                app.appdata = Some(appdata);
                app.quarantine = quarantine;
                app.busy = false;
                app.busy_label.clear();
                app.status = format!("Analisi completata ({}).", now_label());
                cx.notify();
            });
        })
        .detach();
    }

    fn open_clean_categories_confirm(&mut self) {
        let Some(report) = &self.report else {
            return;
        };
        let (bytes, files) = cleaner::selected_totals(&report.cats, &self.selected);
        if bytes == 0 && files == 0 {
            self.status =
                "Niente da pulire nelle categorie selezionate (tutto recente, in uso o gia' pulito)."
                    .into();
            return;
        }
        let mut cats = Vec::new();
        for cat in CATS {
            if self.selected[cat.idx()] && report.cats[cat.idx()].eligible_files > 0 {
                cats.push(format!(
                    "{} ({} in {} file)",
                    cat.title(),
                    human(report.cats[cat.idx()].eligible_bytes),
                    fmt_int(report.cats[cat.idx()].eligible_files)
                ));
            }
        }
        let mut lines = vec![format!(
            "Totale stimato: {} in {} file.",
            human(bytes),
            fmt_int(files)
        )];
        lines.extend(cats.into_iter().map(|c| format!("- {c}")));
        self.confirm = Some(ConfirmDialog {
            title: "Pulisci le categorie selezionate?".into(),
            lines,
            warning: "I file vengono eliminati definitivamente (non passano dal Cestino). File recenti, in uso o in sola lettura vengono saltati.".into(),
            confirm_label: "Pulisci categorie".into(),
            kind: ConfirmKind::CleanCategories {
                selected: self.selected,
                bytes,
                files,
            },
        });
    }

    fn open_sessions_confirm(&mut self) {
        let Some(scan) = &self.sessions else {
            return;
        };
        let selected: Vec<(CliKind, String)> =
            scan.eligible().map(|entry| (entry.cli, entry.id.clone())).collect();
        if selected.is_empty() {
            return;
        }
        let file_entries = scan
            .eligible()
            .filter(|e| e.action == SessionAction::Quarantine)
            .count();
        let db_entries = selected.len() - file_entries;
        let bytes = scan.eligible_file_bytes();
        let mut lines = vec![format!(
            "Sessioni concluse da pulire: {} ({} su file, {} nei database).",
            selected.len(),
            file_entries,
            db_entries
        )];
        for cli in CliKind::all() {
            let n = scan.eligible().filter(|e| e.cli == cli).count();
            if n > 0 {
                lines.push(format!("- {}: {}", cli.label(), n));
            }
        }
        if file_entries > 0 {
            lines.push(format!(
                "Claude Code/Codex: {} in quarantena reversibile ({}).",
                file_entries,
                human(bytes)
            ));
        }
        if db_entries > 0 {
            lines.push(format!(
                "OpenCode/Lumen: {db_entries} rimosse dal database (definitivo)."
            ));
        }
        self.confirm = Some(ConfirmDialog {
            title: "Pulisci le sessioni AI concluse?".into(),
            lines,
            warning: "Solo sessioni concluse: non attive, ferme da oltre 24 ore, con progetto senza modifiche git in sospeso. Le sessioni attive o recenti restano intatte.".into(),
            confirm_label: "Pulisci sessioni".into(),
            kind: ConfirmKind::CleanSessions {
                selected,
                file_entries,
                db_entries,
                bytes,
            },
        });
    }

    fn open_appdata_confirm(&mut self) {
        let Some(report) = &self.appdata else {
            return;
        };
        if report.candidates.is_empty() {
            return;
        }
        let (bytes, files) = report.totals();
        let paths: Vec<std::path::PathBuf> =
            report.candidates.iter().map(|c| c.path.clone()).collect();
        let mut lines = vec![format!(
            "Residui AppData da spostare in quarantena: {} cartelle, {} file, {}.",
            report.candidates.len(),
            fmt_int(files),
            human(bytes)
        )];
        for candidate in report.candidates.iter().take(8) {
            lines.push(format!(
                "- {} ({}, {} g)",
                candidate.display_path(),
                human(candidate.bytes),
                candidate.idle_days
            ));
        }
        if report.candidates.len() > 8 {
            lines.push(format!(
                "... e altre {} cartelle (elenco completo nel riquadro).",
                report.candidates.len() - 8
            ));
        }
        self.confirm = Some(ConfirmDialog {
            title: "Spostare i residui AppData in quarantena?".into(),
            lines,
            warning: "Le cartelle vengono spostate in %LOCALAPPDATA%\\SlimClean\\Quarantena, non eliminate: puoi ripristinarle dalla scheda Quarantena.".into(),
            confirm_label: "Sposta in quarantena".into(),
            kind: ConfirmKind::QuarantineAppData {
                paths,
                count: report.candidates.len(),
                bytes,
                files,
            },
        });
    }

    fn open_restore_confirm(&mut self) {
        if self.quarantine.is_empty() {
            return;
        }
        let bytes: u64 = self.quarantine.iter().map(|i| i.bytes).sum();
        let count = self.quarantine.len();
        self.confirm = Some(ConfirmDialog {
            title: "Ripristinare tutta la quarantena?".into(),
            lines: vec![format!(
                "{} elementi ({}).",
                fmt_int(count as u64),
                human(bytes)
            )],
            warning: "Gli elementi tornano nei percorsi originali; se un percorso esiste gia' viene saltato e segnalato.".into(),
            confirm_label: "Ripristina".into(),
            kind: ConfirmKind::RestoreQuarantine {
                items: self.quarantine.clone(),
            },
        });
    }

    fn open_purge_confirm(&mut self) {
        if self.quarantine.is_empty() {
            return;
        }
        let bytes: u64 = self.quarantine.iter().map(|i| i.bytes).sum();
        let count = self.quarantine.len();
        self.confirm = Some(ConfirmDialog {
            title: "Eliminare definitivamente la quarantena?".into(),
            lines: vec![format!(
                "{} elementi ({}).",
                fmt_int(count as u64),
                human(bytes)
            )],
            warning: "ELIMINAZIONE DEFINITIVA: gli elementi in quarantena non saranno piu' recuperabili.".into(),
            confirm_label: "Elimina definitivamente".into(),
            kind: ConfirmKind::PurgeQuarantine {
                items: self.quarantine.clone(),
            },
        });
    }

    fn confirm_action(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.confirm.take() else {
            return;
        };
        if self.busy {
            self.confirm = Some(dialog);
            return;
        }
        match dialog.kind {
            ConfirmKind::CleanCategories {
                selected,
                bytes,
                files,
            } => {
                let admin = self.profile.admin;
                let workers = self.profile.workers;
                self.begin_busy(cx, "Pulizia categorie selezionate...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let report =
                            cleaner::clean_cats(&selected, admin, DEFAULT_AGE_HOURS, workers);
                        let totals = cleaner::clean_totals(&report.cats, &selected);
                        let rescan = cleaner::scan_all(admin, DEFAULT_AGE_HOURS, workers);
                        (report, totals, rescan)
                    });
                    let (report, totals, rescan) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.report = Some(rescan);
                        app.finish_busy("Pulizia categorie completata.");
                        app.push_log(format!(
                            "Categorie: eliminati {} file ({}) su {} stimati; protetti {}, in uso {}, sola lettura {}, errori {} · {} s.",
                            fmt_int(totals.deleted_files),
                            human(totals.deleted_bytes),
                            human(bytes),
                            fmt_int(totals.protected_files),
                            fmt_int(totals.skipped_locked),
                            fmt_int(totals.skipped_readonly),
                            fmt_int(totals.errors),
                            report.elapsed_ms as f64 / 1000.0
                        ));
                        let _ = files;
                        cx.notify();
                    });
                })
                .detach();
            }
            ConfirmKind::CleanSessions {
                selected,
                file_entries,
                db_entries,
                bytes,
            } => {
                self.begin_busy(cx, "Pulizia sessioni AI concluse...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let fresh = sessions::scan_sessions();
                        let clean = sessions::clean_selected(&fresh, &selected);
                        let rescan = sessions::scan_sessions();
                        let quarantine = orphans::list_quarantine();
                        (clean, rescan, quarantine)
                    });
                    let (clean, rescan, quarantine) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.sessions = Some(rescan);
                        app.quarantine = quarantine;
                        app.finish_busy("Pulizia sessioni AI completata.");
                        app.push_log(format!(
                            "Sessioni AI: richieste {} su file ({}) e {} da database.",
                            file_entries,
                            human(bytes),
                            db_entries
                        ));
                        if let Some(q) = &clean.quarantine {
                            app.push_log(format!(
                                "Quarantena: {} elementi spostati ({} file, {}); {} non spostati.",
                                q.moved.len(),
                                fmt_int(q.moved_files),
                                human(q.moved_bytes),
                                q.failed.len()
                            ));
                            for (label, reason) in q.failed.iter().take(3) {
                                app.push_log(format!("  non spostata {label}: {reason}"));
                            }
                        }
                        if clean.opencode_deleted + clean.opencode_failed > 0 {
                            app.push_log(format!(
                                "OpenCode (API ufficiale): {} eliminate, {} non riuscite.",
                                clean.opencode_deleted, clean.opencode_failed
                            ));
                        }
                        if clean.lumen_deleted + clean.lumen_failed > 0 {
                            app.push_log(format!(
                                "Lumen (database): {} eliminate, {} non riuscite.",
                                clean.lumen_deleted, clean.lumen_failed
                            ));
                        }
                        if clean.opencode_deleted + clean.lumen_deleted > 0 {
                            app.push_log(
                                "OpenCode/Lumen: eliminazione definitiva dal database dell'app.",
                            );
                        }
                        if clean.skipped > 0 {
                            app.push_log(format!(
                                "{} sessioni non piu' idonee al ricontrollo: saltate.",
                                clean.skipped
                            ));
                        }
                        for note in &clean.notes {
                            app.push_log(note.clone());
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            ConfirmKind::QuarantineAppData {
                paths,
                count,
                bytes,
                files,
            } => {
                let workers = self.profile.workers;
                self.begin_busy(cx, "Spostamento residui AppData in quarantena...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let report = orphans::scan_orphans(DEFAULT_AGE_HOURS, workers);
                        let chosen: Vec<_> = report
                            .candidates
                            .iter()
                            .filter(|c| paths.contains(&c.path))
                            .cloned()
                            .collect();
                        let result = orphans::quarantine_items(&chosen);
                        let appdata = orphans::scan_orphans(DEFAULT_AGE_HOURS, workers);
                        let quarantine = orphans::list_quarantine();
                        (result, appdata, quarantine)
                    });
                    let (result, appdata, quarantine) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.appdata = Some(appdata);
                        app.quarantine = quarantine;
                        app.finish_busy("Spostamento in quarantena completato.");
                        app.push_log(format!(
                            "Residui AppData: {} di {} spostati ({} file, {}); {} non spostati.",
                            result.moved.len(),
                            count,
                            fmt_int(result.moved_files),
                            human(result.moved_bytes),
                            result.failed.len()
                        ));
                        let _ = (bytes, files);
                        for (label, reason) in result.failed.iter().take(3) {
                            app.push_log(format!("  non spostata {label}: {reason}"));
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            ConfirmKind::RestoreQuarantine { items } => {
                let workers = self.profile.workers;
                self.begin_busy(cx, "Ripristino dalla quarantena...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let result = orphans::restore_items(&items);
                        let quarantine = orphans::list_quarantine();
                        let appdata = orphans::scan_orphans(DEFAULT_AGE_HOURS, workers);
                        (result, quarantine, appdata)
                    });
                    let (result, quarantine, appdata) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.quarantine = quarantine;
                        app.appdata = Some(appdata);
                        app.finish_busy("Ripristino completato.");
                        app.push_log(format!(
                            "Quarantena: {} ripristinati ({} file, {}); {} non ripristinati.",
                            result.done.len(),
                            fmt_int(result.files),
                            human(result.bytes),
                            result.failed.len()
                        ));
                        for (label, reason) in result.failed.iter().take(3) {
                            app.push_log(format!("  non ripristinato {label}: {reason}"));
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            ConfirmKind::PurgeQuarantine { items } => {
                self.begin_busy(cx, "Eliminazione definitiva della quarantena...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let result = orphans::purge_items(&items);
                        let quarantine = orphans::list_quarantine();
                        (result, quarantine)
                    });
                    let (result, quarantine) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.quarantine = quarantine;
                        app.finish_busy("Quarantena eliminata.");
                        app.push_log(format!(
                            "Quarantena: {} elementi eliminati definitivamente ({} file, {}); {} errori.",
                            result.done.len(),
                            fmt_int(result.files),
                            human(result.bytes),
                            result.failed.len()
                        ));
                        for (label, reason) in result.failed.iter().take(3) {
                            app.push_log(format!("  non eliminato {label}: {reason}"));
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    fn begin_busy(&mut self, cx: &mut Context<Self>, label: &str) {
        self.busy = true;
        self.busy_label = label.to_string();
        self.status = label.to_string();
        cx.notify();
    }

    fn finish_busy(&mut self, status: &str) {
        self.busy = false;
        self.busy_label.clear();
        self.status = format!("{status} ({})", now_label());
    }

    // ----------------------------------------------------------------------
    // Rendering
    // ----------------------------------------------------------------------

    fn render_header(&self, cx: &mut Context<Self>) -> Div {
        let admin_label = if self.profile.admin {
            "amministratore"
        } else {
            "utente standard"
        };
        let profile_line = format!(
            "{} {} · {} · {} thread · {:.1} GB RAM · {}",
            self.profile.os_name,
            self.profile.display_version,
            self.profile.cpu,
            self.profile.logical_cpus,
            self.profile.ram_gb,
            admin_label
        );
        let mut right: Vec<AnyElement> = Vec::new();
        if self.busy {
            right.push(
                pill(self.busy_label.clone(), AMBER, AMBER_DARK).into_any_element(),
            );
        }
        right.push(
            button("btn-header-rescan", "Rianalizza", ButtonKind::Ghost)
                .on_click(cx.listener(|this, _, _, cx| this.start_scan(cx)))
                .into_any_element(),
        );
        div()
            .flex()
            .items_center()
            .justify_between()
            .px_6()
            .py_4()
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(TEXT))
                                    .child("SlimClean"),
                            )
                            .child(pill(format!("v{VERSION} · GPUI GPU"), ACCENT, 0x16264a)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(clip(&profile_line, 110)),
                    ),
            )
            .child(div().flex().items_center().gap_2().children(right))
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> Div {
        let session_count = self
            .sessions
            .as_ref()
            .map(|s| s.eligible_count())
            .unwrap_or(0);
        let appdata_count = self
            .appdata
            .as_ref()
            .map(|r| r.candidates.len())
            .unwrap_or(0);
        let tabs = [
            (Tab::Clean, "Pulizia sicura".to_string()),
            (Tab::Sessions, format!("Sessioni AI · {session_count}")),
            (Tab::AppData, format!("Residui AppData · {appdata_count}")),
            (
                Tab::Quarantine,
                format!("Quarantena · {}", self.quarantine.len()),
            ),
        ];
        let mut children: Vec<AnyElement> = Vec::new();
        for (tab, label) in tabs {
            let active = self.tab == tab;
            children.push(
                div()
                    .id(SharedString::from(format!("tab-{}", tab_id(tab))))
                    .px_4()
                    .py_2()
                    .rounded_md()
                    .bg(if active { rgb(PANEL_2) } else { rgb(PANEL) })
                    .border_1()
                    .border_color(if active { rgb(ACCENT) } else { rgb(BORDER) })
                    .text_color(if active { rgb(TEXT) } else { rgb(MUTED) })
                    .text_sm()
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(PANEL_2)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = tab;
                        cx.notify();
                    }))
                    .child(label)
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_6()
            .py_3()
            .bg(rgb(BG))
            .border_b_1()
            .border_color(rgb(BORDER))
            .children(children)
    }

    fn render_clean_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(report) = &self.report else {
            return div()
                .child(
                    card().child(
                        div()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child("Analisi in corso... i risultati appariranno qui."),
                    ),
                )
                .into_any_element();
        };
        let (sel_bytes, sel_files) = cleaner::selected_totals(&report.cats, &self.selected);
        let can_clean = !self.busy && (sel_bytes > 0 || sel_files > 0);
        let clean_label = format!("Pulisci selezionate ({})", human(sel_bytes));
        let clean_button: AnyElement = if can_clean {
            button("btn-clean-categories", clean_label, ButtonKind::Primary)
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.busy {
                        return;
                    }
                    this.open_clean_categories_confirm();
                    cx.notify();
                }))
                .into_any_element()
        } else {
            disabled_button("btn-clean-categories", clean_label).into_any_element()
        };

        let mut top_children: Vec<AnyElement> = Vec::new();
        top_children.push(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Pulizia sicura"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child(format!(
                                    "Soglia: file piu' vecchi di {} giorni ({} ore). Le categorie opzionali non sono mai selezionate di default.",
                                    DEFAULT_AGE_HOURS / 24,
                                    DEFAULT_AGE_HOURS
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            button("btn-sel-safe", "Solo sicure", ButtonKind::Ghost).on_click(
                                cx.listener(|this, _, _, cx| {
                                    if this.busy {
                                        return;
                                    }
                                    for cat in CATS {
                                        this.selected[cat.idx()] = cat.default_selected();
                                    }
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            button("btn-sel-all", "Tutte", ButtonKind::Ghost).on_click(
                                cx.listener(|this, _, _, cx| {
                                    if this.busy {
                                        return;
                                    }
                                    this.selected = [true; 6];
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            button("btn-sel-none", "Nessuna", ButtonKind::Ghost).on_click(
                                cx.listener(|this, _, _, cx| {
                                    if this.busy {
                                        return;
                                    }
                                    this.selected = [false; 6];
                                    cx.notify();
                                }),
                            ),
                        ),
                )
                .into_any_element(),
        );
        top_children.push(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(pill(
                            format!("Selezionati: {} in {} file", human(sel_bytes), fmt_int(sel_files)),
                            TEXT,
                            PANEL_2,
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("I file in uso, recenti o in sola lettura vengono saltati."),
                        ),
                )
                .child(clean_button)
                .into_any_element(),
        );
        let top_card = card().children(top_children);

        let mut rows: Vec<AnyElement> = Vec::new();
        for cat in CATS {
            let idx = cat.idx();
            let sc = &report.cats[idx];
            let is_selected = self.selected[idx];
            let safe = matches!(cat.safety(), Safety::Safe);
            let (kind_label, kind_fg, kind_bg) = if safe {
                ("sicura", GREEN, GREEN_DARK)
            } else {
                ("opzionale", AMBER, AMBER_DARK)
            };
            let stats = if sc.eligible_files > 0 {
                format!("{} · {} file", human(sc.eligible_bytes), fmt_int(sc.eligible_files))
            } else {
                "nessun file idoneo".to_string()
            };
            let protected = if sc.protected_files > 0 {
                format!(
                    "{} protetti ({})",
                    fmt_int(sc.protected_files),
                    human(sc.protected_bytes)
                )
            } else {
                String::new()
            };
            let row = div()
                .id(SharedString::from(format!("cat-row-{idx}")))
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(if is_selected { rgb(0x1b2a42) } else { rgb(PANEL_2) })
                .border_1()
                .border_color(if is_selected { rgb(ACCENT) } else { rgb(BORDER) })
                .cursor_pointer()
                .hover(|style| style.border_color(rgb(ACCENT)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.busy {
                        return;
                    }
                    this.selected[idx] = !this.selected[idx];
                    cx.notify();
                }))
                .child(
                    div()
                        .w(px(22.))
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(if is_selected { rgb(GREEN) } else { rgb(MUTED) })
                        .child(if is_selected { "[x]" } else { "[ ]" }),
                )
                .child(
                    div()
                        .w(px(16.))
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child(format!("{idx}")),
                )
                .child(
                    div()
                        .w(px(172.))
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(cat.title()),
                )
                .child(pill(kind_label, kind_fg, kind_bg))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child(cat.description()),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if sc.eligible_files > 0 { rgb(TEXT) } else { rgb(MUTED) })
                                .child(stats),
                        )
                        .children(if protected.is_empty() {
                            None
                        } else {
                            Some(
                                div()
                                    .text_xs()
                                    .text_color(rgb(AMBER))
                                    .child(protected),
                            )
                        }),
                );
            rows.push(row.into_any_element());
        }

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(top_card)
            .child(card().child(row_label("Categorie")).children(rows))
            .into_any_element()
    }

    fn render_sessions_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(scan) = &self.sessions else {
            return card()
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child("Analisi delle sessioni AI in corso..."),
                )
                .into_any_element();
        };
        let eligible_count = scan.eligible_count();
        let bytes = scan.eligible_file_bytes();
        let db_count = scan.eligible_db_count();

        let session_label = format!("Pulisci sessioni concluse ({eligible_count})");
        let session_button: AnyElement = if !self.busy && eligible_count > 0 {
            button("btn-clean-sessions", session_label, ButtonKind::Primary)
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.busy {
                        return;
                    }
                    this.open_sessions_confirm();
                    cx.notify();
                }))
                .into_any_element()
        } else {
            disabled_button("btn-clean-sessions", session_label).into_any_element()
        };

        let header = card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Sessioni AI concluse"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(MUTED))
                                    .child("Claude Code · Codex · OpenCode · Lumen · Antigravity CLI · Copilot"),
                            ),
                    )
                    .child(session_button),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Solo sessioni concluse: non attive in questo momento, non aggiornate nelle ultime 24 ore, progetto senza modifiche git non committate. Configurazioni, credenziali, plugin, cache e file di progetto non vengono mai toccati."),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(pill(
                        format!("{eligible_count} idonee"),
                        if eligible_count > 0 { GREEN } else { MUTED },
                        if eligible_count > 0 { GREEN_DARK } else { PANEL_2 },
                    ))
                    .child(pill(
                        format!("{} su file", human(bytes)),
                        TEXT,
                        PANEL_2,
                    ))
                    .child(pill(
                        format!("{db_count} nei database"),
                        TEXT,
                        PANEL_2,
                    )),
            );

        let mut cli_rows: Vec<AnyElement> = Vec::new();
        for cli in CliKind::all() {
            let total = scan.entries.iter().filter(|e| e.cli == cli).count();
            if total == 0 {
                continue;
            }
            let elig: Vec<_> = scan
                .entries
                .iter()
                .filter(|e| e.cli == cli && e.eligible)
                .collect();
            let cli_bytes: u64 = elig.iter().map(|e| e.bytes).sum();
            cli_rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(PANEL_2))
                    .child(
                        div()
                            .w(px(150.))
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(cli.label()),
                    )
                    .child(
                        div()
                            .w(px(110.))
                            .text_sm()
                            .text_color(if elig.is_empty() { rgb(MUTED) } else { rgb(GREEN) })
                            .child(format!("{} idonee", elig.len())),
                    )
                    .child(
                        div()
                            .w(px(90.))
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(format!("{} protette", total - elig.len())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(if cli_bytes > 0 {
                                format!("{} in file", human(cli_bytes))
                            } else if !elig.is_empty() {
                                "database interno".to_string()
                            } else {
                                String::new()
                            }),
                    )
                    .into_any_element(),
            );
        }

        let file_entries: Vec<_> = scan
            .eligible()
            .filter(|e| e.action == SessionAction::Quarantine)
            .collect();
        let mut file_rows: Vec<AnyElement> = Vec::new();
        for entry in file_entries.iter().take(30) {
            file_rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(PANEL_2))
                    .child(
                        div()
                            .w(px(110.))
                            .text_xs()
                            .text_color(rgb(ACCENT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(entry.cli.label()),
                    )
                    .child(
                        div()
                            .w(px(70.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("{} g", entry.idle_days)),
                    )
                    .child(
                        div()
                            .w(px(150.))
                            .text_xs()
                            .text_color(rgb(TEXT))
                            .child(format!("{} · {} file", human(entry.bytes), fmt_int(entry.files))),
                    )
                    .child(
                        div()
                            .w(px(260.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(clip_left(&entry.project, 40)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(clip(&entry.id, 34)),
                    )
                    .into_any_element(),
            );
        }

        let db_entries: Vec<_> = scan
            .eligible()
            .filter(|e| e.action != SessionAction::Quarantine)
            .collect();
        let mut db_rows: Vec<AnyElement> = Vec::new();
        for cli in [CliKind::OpenCode, CliKind::Lumen] {
            let items: Vec<_> = db_entries.iter().filter(|e| e.cli == cli).copied().collect();
            if items.is_empty() {
                continue;
            }
            let mut groups: Vec<(String, usize)> = Vec::new();
            for entry in &items {
                let project = if entry.project.is_empty() {
                    "(nessuno)".to_string()
                } else {
                    entry.project.clone()
                };
                if let Some(group) = groups.iter_mut().find(|(p, _)| *p == project) {
                    group.1 += 1;
                } else {
                    groups.push((project, 1));
                }
            }
            groups.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            db_rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(pill(
                        format!("{}: {} sessioni", cli.label(), items.len()),
                        ACCENT,
                        0x16264a,
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("eliminazione definitiva dal database dell'app"),
                    )
                    .into_any_element(),
            );
            for (project, count) in groups.iter().take(5) {
                db_rows.push(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .pl_3()
                        .child(
                            div()
                                .w(px(44.))
                                .text_xs()
                                .text_color(rgb(TEXT))
                                .child(format!("{count} x")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(clip_left(project, 78)),
                        )
                        .into_any_element(),
                );
            }
            if groups.len() > 5 {
                db_rows.push(
                    div()
                        .pl_3()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("... e altri {} progetti", groups.len() - 5))
                        .into_any_element(),
                );
            }
        }

        // Sessioni protette, raggruppate per CLI e motivo.
        let mut grouped: Vec<(CliKind, String, Vec<String>)> = Vec::new();
        for entry in scan.skipped() {
            let reason = if entry.skip_reason.is_empty() {
                "protetta".to_string()
            } else {
                entry.skip_reason.clone()
            };
            if let Some(group) = grouped
                .iter_mut()
                .find(|(cli, r, _)| *cli == entry.cli && *r == reason)
            {
                group.2.push(entry.id.clone());
            } else {
                grouped.push((entry.cli, reason, vec![entry.id.clone()]));
            }
        }
        let mut skipped_rows: Vec<AnyElement> = Vec::new();
        for (cli, reason, ids) in &grouped {
            let detail = if reason == "attiva in questo momento" {
                format!(" — {}", clip(&ids.join(", "), 60))
            } else {
                String::new()
            };
            skipped_rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .w(px(110.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(cli.label()),
                    )
                    .child(
                        div()
                            .w(px(44.))
                            .text_xs()
                            .text_color(rgb(AMBER))
                            .child(format!("{:>3}", ids.len())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("{reason}{detail}")),
                    )
                    .into_any_element(),
            );
        }

        let mut content: Vec<AnyElement> = vec![header.into_any_element()];
        content.push(
            card()
                .child(row_label("Riepilogo per CLI"))
                .children(cli_rows)
                .into_any_element(),
        );
        if !file_rows.is_empty() {
            let mut list = card().child(row_label(format!(
                "Sessioni su file da spostare in quarantena (reversibile): {}",
                file_entries.len()
            )));
            list = list.children(file_rows);
            if file_entries.len() > 30 {
                list = list.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("... e altre {} sessioni", file_entries.len() - 30)),
                );
            }
            content.push(list.into_any_element());
        }
        if !db_rows.is_empty() {
            content.push(
                card()
                    .child(row_label("Sessioni nei database interni"))
                    .children(db_rows)
                    .into_any_element(),
            );
        }
        if !skipped_rows.is_empty() {
            content.push(
                card()
                    .child(row_label(format!(
                        "Protette o non verificabili — non toccate ({})",
                        scan.skipped().count()
                    )))
                    .children(skipped_rows)
                    .into_any_element(),
            );
        }
        if !scan.notes.is_empty() {
            let notes: Vec<AnyElement> = scan
                .notes
                .iter()
                .map(|n| {
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("- {n}"))
                        .into_any_element()
                })
                .collect();
            content.push(card().children(notes).into_any_element());
        }
        div()
            .flex()
            .flex_col()
            .gap_4()
            .children(content)
            .into_any_element()
    }

    fn render_appdata_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(report) = &self.appdata else {
            return card()
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child("Analisi dei residui AppData in corso..."),
                )
                .into_any_element();
        };
        let (bytes, files) = report.totals();
        let count = report.candidates.len();
        let appdata_label = format!("Sposta in quarantena ({count})");
        let appdata_button: AnyElement = if !self.busy && count > 0 {
            button("btn-quarantine-appdata", appdata_label, ButtonKind::Primary)
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.busy {
                        return;
                    }
                    this.open_appdata_confirm();
                    cx.notify();
                }))
                .into_any_element()
        } else {
            disabled_button("btn-quarantine-appdata", appdata_label).into_any_element()
        };
        let header = card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Residui AppData"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(MUTED))
                                    .child(format!(
                                        "{} cartelle candidate · {} · {} file · inattive da almeno {} giorni",
                                        count,
                                        human(bytes),
                                        fmt_int(files),
                                        orphans::orphan_min_idle_days(DEFAULT_AGE_HOURS)
                                    )),
                            ),
                    )
                    .child(appdata_button),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Candidati solo se inattivi da almeno 30 giorni e senza app, PATH, processi, Start Menu o progetti corrispondenti. Spostati in %LOCALAPPDATA%\\SlimClean\\Quarantena, non eliminati."),
            );

        let mut content: Vec<AnyElement> = vec![header.into_any_element()];
        let mut cand_rows: Vec<AnyElement> = Vec::new();
        for candidate in report.candidates.iter().take(40) {
            cand_rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(PANEL_2))
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(rgb(TEXT))
                            .child(clip(&candidate.display_path(), 74)),
                    )
                    .child(
                        div()
                            .w(px(90.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("{} g", candidate.idle_days)),
                    )
                    .child(
                        div()
                            .w(px(80.))
                            .text_xs()
                            .text_color(rgb(TEXT))
                            .child(human(candidate.bytes)),
                    )
                    .into_any_element(),
            );
        }
        if count == 0 {
            content.push(
                card()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child("Nessun residuo AppData affidabile con i criteri attuali."),
                    )
                    .into_any_element(),
            );
        } else {
            let mut list = card().child(row_label("Cartelle candidate"));
            list = list.children(cand_rows);
            if count > 40 {
                list = list.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("... e altre {} cartelle", count - 40)),
                );
            }
            content.push(list.into_any_element());
        }
        if !report.questionable.is_empty() {
            let mut rows: Vec<AnyElement> = Vec::new();
            for item in report.questionable.iter().take(20) {
                rows.push(
                    div()
                        .flex()
                        .items_start()
                        .gap_3()
                        .child(
                            div()
                                .w(px(230.))
                                .text_xs()
                                .text_color(rgb(TEXT))
                                .child(clip(&item.candidate.display_path(), 38)),
                        )
                        .child(
                            div()
                                .w(px(70.))
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(human(item.candidate.bytes)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .text_color(rgb(AMBER))
                                .child(item.reason.to_string()),
                        )
                        .into_any_element(),
                );
            }
            content.push(
                card()
                    .child(row_label(format!(
                        "In forse — mai toccate automaticamente ({})",
                        report.questionable.len()
                    )))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("Per decidere una per una usa la pulizia completa guidata nella console: slimclean --full."),
                    )
                    .children(rows)
                    .into_any_element(),
            );
        }
        if !report.notes.is_empty() {
            let notes: Vec<AnyElement> = report
                .notes
                .iter()
                .map(|n| {
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("- {n}"))
                        .into_any_element()
                })
                .collect();
            content.push(card().children(notes).into_any_element());
        }
        div()
            .flex()
            .flex_col()
            .gap_4()
            .children(content)
            .into_any_element()
    }

    fn render_quarantine_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let bytes: u64 = self.quarantine.iter().map(|i| i.bytes).sum();
        let files: u64 = self.quarantine.iter().map(|i| i.files).sum();
        let count = self.quarantine.len();
        let can_act = !self.busy && count > 0;
        let q_buttons: AnyElement = if can_act {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    button(
                        "btn-restore-quarantine",
                        "Ripristina tutti",
                        ButtonKind::Ghost,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.busy {
                            return;
                        }
                        this.open_restore_confirm();
                        cx.notify();
                    })),
                )
                .child(
                    button(
                        "btn-purge-quarantine",
                        "Elimina definitivamente",
                        ButtonKind::Danger,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.busy {
                            return;
                        }
                        this.open_purge_confirm();
                        cx.notify();
                    })),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(disabled_button(
                    "btn-restore-quarantine",
                    "Ripristina tutti",
                ))
                .child(disabled_button(
                    "btn-purge-quarantine",
                    "Elimina definitivamente",
                ))
                .into_any_element()
        };
        let header = card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Quarantena"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(MUTED))
                                    .child(format!(
                                        "{} elementi · {} file · {} — in %LOCALAPPDATA%\\SlimClean\\Quarantena",
                                        fmt_int(count as u64),
                                        fmt_int(files),
                                        human(bytes)
                                    )),
                            ),
                    )
                    .child(q_buttons),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Gli elementi spostati qui da pulizia, residui AppData e sessioni AI su file possono essere ripristinati nei percorsi originali o eliminati definitivamente."),
            );

        let mut content: Vec<AnyElement> = vec![header.into_any_element()];
        if count == 0 {
            content.push(
                card()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child("Quarantena vuota."),
                    )
                    .into_any_element(),
            );
        } else {
            let mut rows: Vec<AnyElement> = Vec::new();
            for item in self.quarantine.iter().take(60) {
                rows.push(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(rgb(PANEL_2))
                        .child(pill(clip(&item.kind, 20), ACCENT, 0x16264a))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .text_color(rgb(TEXT))
                                .child(clip_left(&item.original_label(), 76)),
                        )
                        .child(
                            div()
                                .w(px(80.))
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(human(item.bytes)),
                        )
                        .into_any_element(),
                );
            }
            let mut list = card().child(row_label("Elementi in quarantena"));
            list = list.children(rows);
            if count > 60 {
                list = list.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("... e altri {} elementi", count - 60)),
                );
            }
            content.push(list.into_any_element());
        }
        div()
            .flex()
            .flex_col()
            .gap_4()
            .children(content)
            .into_any_element()
    }

    fn render_footer(&self) -> Div {
        let mut lines: Vec<AnyElement> = Vec::new();
        if self.busy {
            lines.push(
                div()
                    .text_xs()
                    .text_color(rgb(AMBER))
                    .child(self.busy_label.clone())
                    .into_any_element(),
            );
        }
        lines.push(
            div()
                .text_xs()
                .text_color(rgb(TEXT))
                .child(self.status.clone())
                .into_any_element(),
        );
        let start = self.log.len().saturating_sub(3);
        for line in &self.log[start..] {
            lines.push(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(clip(line, 170))
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_6()
            .py_3()
            .bg(rgb(PANEL))
            .border_t_1()
            .border_color(rgb(BORDER))
            .children(lines)
    }

    fn render_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.confirm.as_ref()?;
        let mut lines: Vec<AnyElement> = dialog
            .lines
            .iter()
            .map(|line| {
                div()
                    .text_sm()
                    .text_color(rgb(TEXT))
                    .child(line.clone())
                    .into_any_element()
            })
            .collect();
        lines.push(
            div()
                .mt_2()
                .p_3()
                .rounded_md()
                .bg(rgb(AMBER_DARK))
                .text_xs()
                .text_color(rgb(AMBER))
                .child(dialog.warning.clone())
                .into_any_element(),
        );
        let confirm_label = dialog.confirm_label.clone();
        let is_danger = self
            .confirm
            .as_ref()
            .map(|d| matches!(d.kind, ConfirmKind::PurgeQuarantine { .. }))
            .unwrap_or(false);
        let card = div()
            .w(px(620.))
            .max_w(px(620.))
            .flex()
            .flex_col()
            .gap_3()
            .p_6()
            .rounded_lg()
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(dialog.title.clone()),
            )
            .children(lines)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .mt_2()
                    .child(
                        button("btn-modal-cancel", "Annulla", ButtonKind::Ghost).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.confirm = None;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        button(
                            "btn-modal-confirm",
                            confirm_label,
                            if is_danger {
                                ButtonKind::Danger
                            } else {
                                ButtonKind::Primary
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_action(cx);
                        })),
                    ),
            );
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgba(0x000000b0))
                .child(card)
                .into_any_element(),
        )
    }
}

fn tab_id(tab: Tab) -> &'static str {
    match tab {
        Tab::Clean => "clean",
        Tab::Sessions => "sessions",
        Tab::AppData => "appdata",
        Tab::Quarantine => "quarantine",
    }
}

impl Render for SlimCleanApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.tab {
            Tab::Clean => self.render_clean_tab(cx),
            Tab::Sessions => self.render_sessions_tab(cx),
            Tab::AppData => self.render_appdata_tab(cx),
            Tab::Quarantine => self.render_quarantine_tab(cx),
        };
        let mut root = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .font_family("Segoe UI")
            .child(self.render_header(cx))
            .child(self.render_tabs(cx))
            .child(
                div()
                    .id("content-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .p_6()
                    .child(content),
            )
            .child(self.render_footer());
        if let Some(modal) = self.render_modal(cx) {
            root = root.child(modal);
        }
        root
    }
}

fn main() {
    let mut initial_tab = Tab::Clean;
    for arg in std::env::args().skip(1) {
        let value = arg.strip_prefix("--tab=").unwrap_or(arg.as_str());
        initial_tab = match value {
            "sessions" => Tab::Sessions,
            "appdata" => Tab::AppData,
            "quarantine" => Tab::Quarantine,
            "clean" => Tab::Clean,
            _ => Tab::Clean,
        };
    }
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(1080.0), px(760.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("SlimClean".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            cx.open_window(options, move |_, cx| cx.new(|cx| SlimCleanApp::new(cx, initial_tab)))
                .detach_and_log_err(cx);
            cx.activate(true);
        });
}
