//! UI nativa GPU di Tergo, costruita con GPUI (nessuna tecnologia web).
//!
//! Binario opzionale, separato da `tergo.exe`:
//!   cargo build --profile gui --features gui --bin tergo-gui
//!
//! Tutte le operazioni distruttive richiedono una conferma esplicita in una
//! finestra modale; le analisi e le pulizie girano in background sul thread
//! pool di GPUI, mai sul thread grafico.

use std::collections::HashSet;
use std::path::PathBuf;
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Div, ElementId, FontWeight, InteractiveElement,
    IntoElement, ParentElement, QuitMode, Render, SharedString, Stateful,
    StatefulInteractiveElement, Styled, TaskExt, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, px, rgb, size,
};
use gpui_platform::application;
use tergo::cleaner::{
    self, Cat, CleanOptions, DEV_TARGETS, Safety, ScanReport, CATS, DEFAULT_AGE_HOURS,
};
use tergo::diskcleanup::{self, CleanupScan};
use tergo::orphans::{self, OrphanCandidate, OrphanReport, OrphanScanOptions, OrphanShim, QuarantineItem};
use tergo::sessions::{self, CliKind, SessionAction, SessionScan};
use tergo::win::{self, Profile, RecycleBinInfo};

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
    Windows,
    Sessions,
    AppData,
    Quarantine,
}

#[derive(Clone, Debug)]
struct WindowsInfo {
    shader: CleanupScan,
    system: CleanupScan,
    recycle: RecycleBinInfo,
    cleanmgr_p1_handlers: usize,
    storage_sense: Option<bool>,
    docker_ok: bool,
}

#[derive(Clone, Copy)]
enum CleanmgrAction {
    Gui,
    SageSet,
    SageRun,
    AutoClean,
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
        paths: Vec<PathBuf>,
        count: usize,
        bytes: u64,
        files: u64,
    },
    QuarantineQuestionable {
        items: Vec<OrphanCandidate>,
    },
    QuarantineShims {
        shims: Vec<OrphanShim>,
    },
    RestoreQuarantine {
        items: Vec<QuarantineItem>,
    },
    PurgeQuarantine {
        items: Vec<QuarantineItem>,
    },
    Cleanmgr {
        mode: CleanmgrAction,
    },
    EmptyRecycleBin {
        bytes: u64,
        items: u64,
    },
    CleanShaders,
    CleanSystemDumps,
    RunDism,
    CleanDeliveryOpt,
    DockerPrune,
}

struct TergoApp {
    profile: Profile,
    tab: Tab,
    age_hours: u64,
    selected: [bool; 6],
    clean_opts: CleanOptions,
    orphan_opts: OrphanScanOptions,
    show_dev_panel: bool,
    show_clean_explain: bool,
    show_protected_appdata: bool,
    selected_questionable: HashSet<PathBuf>,
    selected_quarantine: HashSet<(String, String)>,
    report: Option<ScanReport>,
    windows_info: Option<WindowsInfo>,
    sessions: Option<SessionScan>,
    appdata: Option<OrphanReport>,
    quarantine: Vec<QuarantineItem>,
    busy: bool,
    busy_label: String,
    status: String,
    log: Vec<String>,
    confirm: Option<ConfirmDialog>,
}

fn scan_windows_info(admin: bool, age_hours: u64, workers: usize) -> WindowsInfo {
    WindowsInfo {
        shader: diskcleanup::shader_scan(age_hours, workers),
        system: if admin {
            diskcleanup::system_scan(age_hours, workers)
        } else {
            CleanupScan::default()
        },
        recycle: win::recycle_bin_info(),
        cleanmgr_p1_handlers: diskcleanup::cleanmgr_profile_handler_count(1),
        storage_sense: diskcleanup::storage_sense_enabled(),
        docker_ok: diskcleanup::docker_available(),
    }
}

fn age_label(hours: u64) -> String {
    if hours.is_multiple_of(24) {
        let days = hours / 24;
        if days == 1 {
            "24 ore".to_string()
        } else {
            format!("{days} giorni")
        }
    } else {
        format!("{hours} ore")
    }
}

fn effective_totals(report: &ScanReport, selected: &[bool; 6], opts: &CleanOptions) -> (u64, u64) {
    let (mut bytes, mut files) = (0u64, 0u64);
    for cat in CATS {
        if !selected[cat.idx()] {
            continue;
        }
        if cat == Cat::DevCache {
            for target in DEV_TARGETS {
                if opts.dev_targets[target.idx()] {
                    let d = &report.dev_targets[target.idx()];
                    bytes += d.eligible_bytes;
                    files += d.eligible_files;
                }
            }
        } else {
            let sc = &report.cats[cat.idx()];
            bytes += sc.eligible_bytes;
            files += sc.eligible_files;
        }
    }
    (bytes, files)
}

fn effective_dev_stats(report: &ScanReport, opts: &CleanOptions) -> (u64, u64, u64, u64) {
    let (mut elig_b, mut elig_f, mut ro_b, mut ro_f) = (0u64, 0u64, 0u64, 0u64);
    for target in DEV_TARGETS {
        if opts.dev_targets[target.idx()] {
            let d = &report.dev_targets[target.idx()];
            elig_b += d.eligible_bytes;
            elig_f += d.eligible_files;
            ro_b += d.readonly_bytes;
            ro_f += d.readonly_files;
        }
    }
    (elig_b, elig_f, ro_b, ro_f)
}

impl TergoApp {
    fn new(cx: &mut Context<Self>, tab: Tab) -> Self {
        let profile = win::build_profile();
        let mut selected = [false; 6];
        for cat in CATS {
            selected[cat.idx()] = cat.default_selected();
        }
        let mut app = TergoApp {
            profile,
            tab,
            age_hours: DEFAULT_AGE_HOURS,
            selected,
            clean_opts: CleanOptions::default(),
            orphan_opts: OrphanScanOptions::default(),
            show_dev_panel: true,
            show_clean_explain: false,
            show_protected_appdata: false,
            selected_questionable: HashSet::new(),
            selected_quarantine: HashSet::new(),
            report: None,
            windows_info: None,
            sessions: None,
            appdata: None,
            quarantine: orphans::list_quarantine(),
            busy: false,
            busy_label: String::new(),
            status: "Avvio: analisi in sola lettura di file, Windows, sessioni AI e residui AppData...".into(),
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
        self.status = "Analisi di file, strumenti Windows, sessioni AI e residui AppData...".into();
        cx.notify();
        let admin = self.profile.admin;
        let workers = self.profile.workers;
        let age_hours = self.age_hours;
        let clean_opts = self.clean_opts.clone();
        let orphan_opts = self.orphan_opts.clone();
        cx.spawn(async move |this, cx| {
            let work = cx.background_executor().spawn(async move {
                let report = cleaner::scan_all_with_opts(admin, age_hours, workers, &clean_opts);
                let windows_info = scan_windows_info(admin, age_hours, workers);
                let sessions = sessions::scan_sessions();
                let appdata = orphans::scan_orphans_with_opts(age_hours, workers, &orphan_opts);
                let quarantine = orphans::list_quarantine();
                (report, windows_info, sessions, appdata, quarantine)
            });
            let (report, windows_info, sessions, appdata, quarantine) = work.await;
            let _ = this.update(cx, |app, cx| {
                // Mantiene solo le selezioni ancora presenti.
                let valid_q: HashSet<PathBuf> = appdata
                    .questionable
                    .iter()
                    .map(|q| q.candidate.path.clone())
                    .collect();
                app.selected_questionable.retain(|p| valid_q.contains(p));
                let valid_k: HashSet<(String, String)> = quarantine
                    .iter()
                    .map(|item| (item.batch.clone(), item.rel_dir.clone()))
                    .collect();
                app.selected_quarantine.retain(|k| valid_k.contains(k));
                app.report = Some(report);
                app.windows_info = Some(windows_info);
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
        let (bytes, files) = effective_totals(report, &self.selected, &self.clean_opts);
        if bytes == 0 && files == 0 {
            self.status =
                "Niente da pulire nelle categorie selezionate (tutto recente, in uso o gia' pulito)."
                    .into();
            return;
        }
        let mut cats = Vec::new();
        for cat in CATS {
            if !self.selected[cat.idx()] {
                continue;
            }
            if cat == Cat::DevCache {
                let (eb, ef, rb, rf) = effective_dev_stats(report, &self.clean_opts);
                if ef > 0 {
                    let ro = if rf > 0 {
                        if self.clean_opts.unlock_readonly_devcache {
                            format!(" — inclusi {rf} readonly ({})", human(rb))
                        } else {
                            format!(" — {rf} readonly saltati ({})", human(rb))
                        }
                    } else {
                        String::new()
                    };
                    cats.push(format!("{} ({} in {} file{ro})", cat.title(), human(eb), fmt_int(ef)));
                }
            } else if report.cats[cat.idx()].eligible_files > 0 {
                cats.push(format!(
                    "{} ({} in {} file)",
                    cat.title(),
                    human(report.cats[cat.idx()].eligible_bytes),
                    fmt_int(report.cats[cat.idx()].eligible_files)
                ));
            }
        }
        let mut lines = vec![format!(
            "Totale stimato: {} in {} file (soglia {}).",
            human(bytes),
            fmt_int(files),
            age_label(self.age_hours)
        )];
        lines.extend(cats.into_iter().map(|c| format!("- {c}")));
        self.confirm = Some(ConfirmDialog {
            title: "Pulisci le categorie selezionate?".into(),
            lines,
            warning: "I file vengono eliminati definitivamente (non passano dal Cestino). File recenti o in uso vengono saltati.".into(),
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
            warning: "Le cartelle vengono spostate in %LOCALAPPDATA%\\Tergo\\Quarantena, non eliminate: puoi ripristinarle dalla scheda Quarantena.".into(),
            confirm_label: "Sposta in quarantena".into(),
            kind: ConfirmKind::QuarantineAppData {
                paths,
                count: report.candidates.len(),
                bytes,
                files,
            },
        });
    }

    fn open_questionable_confirm(&mut self) {
        let Some(report) = &self.appdata else {
            return;
        };
        let items: Vec<OrphanCandidate> = report
            .questionable
            .iter()
            .filter(|q| self.selected_questionable.contains(&q.candidate.path))
            .map(|q| q.candidate.clone())
            .collect();
        if items.is_empty() {
            return;
        }
        let bytes: u64 = items.iter().map(|c| c.bytes).sum();
        let mut lines = vec![format!(
            "{} elementi 'in forse' selezionati ({}).",
            items.len(),
            human(bytes)
        )];
        for c in items.iter().take(8) {
            lines.push(format!("- {} ({})", c.display_path(), human(c.bytes)));
        }
        self.confirm = Some(ConfirmDialog {
            title: "Spostare gli elementi 'in forse' in quarantena?".into(),
            lines,
            warning: "Vanno in %LOCALAPPDATA%\\Tergo\\Quarantena: potrai ripristinarli in qualsiasi momento dalla scheda Quarantena.".into(),
            confirm_label: "Sposta in quarantena".into(),
            kind: ConfirmKind::QuarantineQuestionable { items },
        });
    }

    fn open_shims_confirm(&mut self) {
        let Some(report) = &self.appdata else {
            return;
        };
        if report.orphan_shims.is_empty() {
            return;
        }
        let mut lines = vec![format!(
            "{} shim .cmd/.bat con target mancante:",
            report.orphan_shims.len()
        )];
        for shim in report.orphan_shims.iter().take(8) {
            lines.push(format!("- {} ({})", shim.name, shim.path.display()));
        }
        self.confirm = Some(ConfirmDialog {
            title: "Spostare gli shim orfani in quarantena?".into(),
            lines,
            warning: "Gli shim vengono spostati in quarantena (reversibile dalla scheda Quarantena).".into(),
            confirm_label: "Sposta shim".into(),
            kind: ConfirmKind::QuarantineShims {
                shims: report.orphan_shims.clone(),
            },
        });
    }

    fn chosen_quarantine_items(&self) -> Vec<QuarantineItem> {
        if self.selected_quarantine.is_empty() {
            return Vec::new();
        }
        self.quarantine
            .iter()
            .filter(|i| {
                self.selected_quarantine
                    .contains(&(i.batch.clone(), i.rel_dir.clone()))
            })
            .cloned()
            .collect()
    }

    fn open_restore_confirm(&mut self) {
        let items = self.chosen_quarantine_items();
        if items.is_empty() {
            return;
        }
        let bytes: u64 = items.iter().map(|i| i.bytes).sum();
        let count = items.len();
        self.confirm = Some(ConfirmDialog {
            title: "Ripristinare gli elementi selezionati?".into(),
            lines: vec![format!(
                "{} elementi ({}).",
                fmt_int(count as u64),
                human(bytes)
            )],
            warning: "Gli elementi tornano nei percorsi originali; se un percorso esiste gia' viene saltato e segnalato.".into(),
            confirm_label: "Ripristina".into(),
            kind: ConfirmKind::RestoreQuarantine { items },
        });
    }

    fn open_purge_confirm(&mut self) {
        let items = self.chosen_quarantine_items();
        if items.is_empty() {
            return;
        }
        let bytes: u64 = items.iter().map(|i| i.bytes).sum();
        let count = items.len();
        self.confirm = Some(ConfirmDialog {
            title: "Eliminare definitivamente gli elementi selezionati?".into(),
            lines: vec![format!(
                "{} elementi ({}).",
                fmt_int(count as u64),
                human(bytes)
            )],
            warning: "ELIMINAZIONE DEFINITIVA: gli elementi selezionati non saranno piu' recuperabili.".into(),
            confirm_label: "Elimina definitivamente".into(),
            kind: ConfirmKind::PurgeQuarantine { items },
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
                let age_hours = self.age_hours;
                let opts = self.clean_opts.clone();
                self.begin_busy(cx, "Pulizia categorie selezionate...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let report =
                            cleaner::clean_cats_with_opts(&selected, admin, age_hours, workers, &opts);
                        let totals = cleaner::clean_totals(&report.cats, &selected);
                        let rescan = cleaner::scan_all_with_opts(admin, age_hours, workers, &opts);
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
                let age_hours = self.age_hours;
                let orphan_opts = self.orphan_opts.clone();
                self.begin_busy(cx, "Spostamento residui AppData in quarantena...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let report =
                            orphans::scan_orphans_with_opts(age_hours, workers, &orphan_opts);
                        let chosen: Vec<_> = report
                            .candidates
                            .iter()
                            .filter(|c| paths.contains(&c.path))
                            .cloned()
                            .collect();
                        let result = orphans::quarantine_items(&chosen);
                        let appdata =
                            orphans::scan_orphans_with_opts(age_hours, workers, &orphan_opts);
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
            ConfirmKind::QuarantineQuestionable { items } => {
                let workers = self.profile.workers;
                let age_hours = self.age_hours;
                let orphan_opts = self.orphan_opts.clone();
                self.begin_busy(cx, "Spostamento voci 'in forse' in quarantena...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let result = orphans::quarantine_items(&items);
                        let appdata =
                            orphans::scan_orphans_with_opts(age_hours, workers, &orphan_opts);
                        let quarantine = orphans::list_quarantine();
                        (result, appdata, quarantine)
                    });
                    let (result, appdata, quarantine) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.selected_questionable.clear();
                        app.appdata = Some(appdata);
                        app.quarantine = quarantine;
                        app.finish_busy("Voci 'in forse' spostate in quarantena.");
                        app.push_log(format!(
                            "In forse: {} spostati ({} file, {}); {} non spostati.",
                            result.moved.len(),
                            fmt_int(result.moved_files),
                            human(result.moved_bytes),
                            result.failed.len()
                        ));
                        cx.notify();
                    });
                })
                .detach();
            }
            ConfirmKind::QuarantineShims { shims } => {
                let workers = self.profile.workers;
                let age_hours = self.age_hours;
                let orphan_opts = self.orphan_opts.clone();
                self.begin_busy(cx, "Spostamento shim orfani in quarantena...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let result = orphans::quarantine_shims(&shims);
                        let appdata =
                            orphans::scan_orphans_with_opts(age_hours, workers, &orphan_opts);
                        let quarantine = orphans::list_quarantine();
                        (result, appdata, quarantine)
                    });
                    let (result, appdata, quarantine) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.appdata = Some(appdata);
                        app.quarantine = quarantine;
                        app.finish_busy("Shim orfani spostati in quarantena.");
                        app.push_log(format!(
                            "Shim orfani: {} spostati; {} non spostati.",
                            result.moved.len(),
                            result.failed.len()
                        ));
                        cx.notify();
                    });
                })
                .detach();
            }
            ConfirmKind::RestoreQuarantine { items } => {
                let workers = self.profile.workers;
                let age_hours = self.age_hours;
                let orphan_opts = self.orphan_opts.clone();
                self.begin_busy(cx, "Ripristino dalla quarantena...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let result = orphans::restore_items(&items);
                        let quarantine = orphans::list_quarantine();
                        let appdata =
                            orphans::scan_orphans_with_opts(age_hours, workers, &orphan_opts);
                        (result, quarantine, appdata)
                    });
                    let (result, quarantine, appdata) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.selected_quarantine.clear();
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
                        app.selected_quarantine.clear();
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
            ConfirmKind::Cleanmgr { mode } => {
                let admin = self.profile.admin;
                let age_hours = self.age_hours;
                let workers = self.profile.workers;
                self.begin_busy(cx, "Pulizia disco di Windows (cleanmgr) in esecuzione...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let res = match mode {
                            CleanmgrAction::Gui => diskcleanup::launch_cleanmgr(),
                            CleanmgrAction::SageSet => diskcleanup::launch_cleanmgr_sageset(1),
                            CleanmgrAction::SageRun => diskcleanup::launch_cleanmgr_sagerun(1),
                            CleanmgrAction::AutoClean => diskcleanup::launch_cleanmgr_autoclean(),
                        };
                        let info = scan_windows_info(admin, age_hours, workers);
                        (res, info)
                    });
                    let (res, info) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.windows_info = Some(info);
                        match res {
                            Ok(code) => {
                                app.finish_busy("Pulizia disco di Windows terminata.");
                                app.push_log(format!("cleanmgr terminato (codice {code})."));
                            }
                            Err(err) => {
                                app.finish_busy("cleanmgr non avviato.");
                                app.push_log(err);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            ConfirmKind::EmptyRecycleBin { bytes, items } => {
                let admin = self.profile.admin;
                let age_hours = self.age_hours;
                let workers = self.profile.workers;
                self.begin_busy(cx, "Svuotamento Cestino...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let res = win::empty_recycle_bin();
                        let info = scan_windows_info(admin, age_hours, workers);
                        (res, info)
                    });
                    let (res, info) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.windows_info = Some(info);
                        match res {
                            Ok(()) => {
                                app.finish_busy("Cestino svuotato.");
                                app.push_log(format!(
                                    "Cestino svuotato: {} ({} elementi).",
                                    human(bytes),
                                    fmt_int(items)
                                ));
                            }
                            Err(hr) => {
                                app.finish_busy("Errore Cestino.");
                                app.push_log(format!("Svuotamento Cestino fallito (HRESULT 0x{hr:08X})."));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            ConfirmKind::CleanShaders => {
                let admin = self.profile.admin;
                let age_hours = self.age_hours;
                let workers = self.profile.workers;
                self.begin_busy(cx, "Pulizia cache shader GPU...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let clean = diskcleanup::clean_shaders(age_hours, workers);
                        let info = scan_windows_info(admin, age_hours, workers);
                        (clean, info)
                    });
                    let (clean, info) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.windows_info = Some(info);
                        app.finish_busy("Cache shader GPU pulita.");
                        app.push_log(format!(
                            "Shader cache GPU: {} file eliminati ({}), {} saltati/errori.",
                            fmt_int(clean.files),
                            human(clean.bytes),
                            clean.locked + clean.readonly + clean.errors
                        ));
                        cx.notify();
                    });
                })
                .detach();
            }
            ConfirmKind::CleanSystemDumps => {
                let admin = self.profile.admin;
                let age_hours = self.age_hours;
                let workers = self.profile.workers;
                self.begin_busy(cx, "Pulizia dump sistema e WER macchina...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let clean = diskcleanup::clean_system(age_hours, workers);
                        let info = scan_windows_info(admin, age_hours, workers);
                        (clean, info)
                    });
                    let (clean, info) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.windows_info = Some(info);
                        app.finish_busy("Dump sistema/WER puliti.");
                        app.push_log(format!(
                            "Dump sistema/WER: {} file eliminati ({}), {} saltati/errori.",
                            fmt_int(clean.files),
                            human(clean.bytes),
                            clean.locked + clean.readonly + clean.errors
                        ));
                        cx.notify();
                    });
                })
                .detach();
            }
            ConfirmKind::RunDism => {
                let admin = self.profile.admin;
                let age_hours = self.age_hours;
                let workers = self.profile.workers;
                self.begin_busy(cx, "DISM Analyze + StartComponentCleanup (puo' richiedere minuti)...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let r1 = diskcleanup::dism_analyze();
                        let r2 = match &r1 {
                            Ok(_) => diskcleanup::dism_start_cleanup(),
                            Err(e) => Err(e.clone()),
                        };
                        let info = scan_windows_info(admin, age_hours, workers);
                        (r1, r2, info)
                    });
                    let (r1, r2, info) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.windows_info = Some(info);
                        match (r1, r2) {
                            (Ok(c1), Ok(c2)) => {
                                app.finish_busy("DISM completato.");
                                app.push_log(format!(
                                    "DISM: Analyze codice {c1}, StartComponentCleanup codice {c2}."
                                ));
                            }
                            (Err(e), _) | (_, Err(e)) => {
                                app.finish_busy("Errore DISM.");
                                app.push_log(e);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            ConfirmKind::CleanDeliveryOpt => {
                let admin = self.profile.admin;
                let age_hours = self.age_hours;
                let workers = self.profile.workers;
                self.begin_busy(cx, "Pulizia cache Delivery Optimization...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let res = diskcleanup::clean_delivery_optimization();
                        let info = scan_windows_info(admin, age_hours, workers);
                        (res, info)
                    });
                    let (res, info) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.windows_info = Some(info);
                        match res {
                            Ok(code) => {
                                app.finish_busy("Delivery Optimization completato.");
                                app.push_log(format!(
                                    "Delete-DeliveryOptimizationCache terminato (codice {code})."
                                ));
                            }
                            Err(e) => {
                                app.finish_busy("Errore Delivery Optimization.");
                                app.push_log(e);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            ConfirmKind::DockerPrune => {
                let admin = self.profile.admin;
                let age_hours = self.age_hours;
                let workers = self.profile.workers;
                self.begin_busy(cx, "Esecuzione docker system prune --force...");
                cx.spawn(async move |this, cx| {
                    let work = cx.background_executor().spawn(async move {
                        let res = diskcleanup::docker_system_prune();
                        let info = scan_windows_info(admin, age_hours, workers);
                        (res, info)
                    });
                    let (res, info) = work.await;
                    let _ = this.update(cx, |app, cx| {
                        app.windows_info = Some(info);
                        match res {
                            Ok(code) => {
                                app.finish_busy("Docker prune completato.");
                                app.push_log(format!(
                                    "docker system prune --force terminato (codice {code})."
                                ));
                            }
                            Err(e) => {
                                app.finish_busy("Errore Docker prune.");
                                app.push_log(e);
                            }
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
        if !self.profile.admin {
            right.push(
                button("btn-header-elevate", "Riavvia admin (UAC)", ButtonKind::Ghost)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let param = format!("--tab={}", tab_id(this.tab));
                        match win::relaunch_elevated_with(&param) {
                            Ok(()) => cx.quit(),
                            Err(code) => {
                                this.status = format!("Elevazione annullata o non riuscita (codice {code}).");
                                cx.notify();
                            }
                        }
                    }))
                    .into_any_element(),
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
                                    .child("Tergo"),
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
            (Tab::Windows, "Pulizia Windows".to_string()),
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
        let (sel_bytes, sel_files) = effective_totals(report, &self.selected, &self.clean_opts);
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

        let mut age_pills: Vec<AnyElement> = Vec::new();
        for hours in [24u64, 72, 168, 336, 720] {
            let active = self.age_hours == hours;
            age_pills.push(
                div()
                    .id(SharedString::from(format!("age-{hours}")))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(if active { rgb(ACCENT) } else { rgb(PANEL_2) })
                    .text_color(if active { rgb(0xffffff) } else { rgb(MUTED) })
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.busy || this.age_hours == hours {
                            return;
                        }
                        this.age_hours = hours;
                        this.start_scan(cx);
                    }))
                    .child(age_label(hours))
                    .into_any_element(),
            );
        }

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
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .child("Soglia eta':"),
                                )
                                .children(age_pills),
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
                                .child("Le categorie opzionali non sono mai attive di default."),
                        ),
                )
                .child(clean_button)
                .into_any_element(),
        );
        let top_card = card().children(top_children);

        let (dev_eb, dev_ef, dev_rb, dev_rf) = effective_dev_stats(report, &self.clean_opts);
        let mut rows: Vec<AnyElement> = Vec::new();
        for cat in CATS {
            let idx = cat.idx();
            let sc = &report.cats[idx];
            let (eb, ef, rb, rf) = if cat == Cat::DevCache {
                (dev_eb, dev_ef, dev_rb, dev_rf)
            } else {
                (sc.eligible_bytes, sc.eligible_files, sc.readonly_bytes, sc.readonly_files)
            };
            let is_selected = self.selected[idx];
            let safe = matches!(cat.safety(), Safety::Safe);
            let (kind_label, kind_fg, kind_bg) = if safe {
                ("sicura", GREEN, GREEN_DARK)
            } else {
                ("opzionale", AMBER, AMBER_DARK)
            };
            let stats = if ef > 0 {
                format!("{} · {} file", human(eb), fmt_int(ef))
            } else {
                "nessun file idoneo".to_string()
            };
            let protected = if rf > 0 && sc.protected_files > 0 {
                format!(
                    "{} protetti · {} readonly ({})",
                    fmt_int(sc.protected_files),
                    fmt_int(rf),
                    human(rb)
                )
            } else if rf > 0 {
                format!("{} readonly ({})", fmt_int(rf), human(rb))
            } else if sc.protected_files > 0 {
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
                        .child(format!("{}", idx + 1)),
                )
                .child(
                    div()
                        .w(px(180.))
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(cat.title()),
                )
                .child(pill(kind_label, kind_fg, kind_bg))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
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
                                .text_color(if ef > 0 { rgb(TEXT) } else { rgb(MUTED) })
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

        // Pannello sottovoci devcache + toggle readonly opt-in.
        let mut dev_card = card().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    button(
                        "btn-toggle-dev-panel",
                        if self.show_dev_panel {
                            "Nascondi sottovoci devcache"
                        } else {
                            "Mostra sottovoci devcache"
                        },
                        ButtonKind::Ghost,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_dev_panel = !this.show_dev_panel;
                        cx.notify();
                    })),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            button("btn-dev-default", "Solo default", ButtonKind::Ghost).on_click(
                                cx.listener(|this, _, _, cx| {
                                    if this.busy {
                                        return;
                                    }
                                    this.clean_opts.dev_targets = cleaner::default_dev_selection();
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            button("btn-dev-all", "Tutte devcache", ButtonKind::Ghost).on_click(
                                cx.listener(|this, _, _, cx| {
                                    if this.busy {
                                        return;
                                    }
                                    this.clean_opts.dev_targets = cleaner::all_dev_selection();
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            button(
                                "btn-dev-ro",
                                if self.clean_opts.unlock_readonly_devcache {
                                    "[x] Sblocca readonly devcache"
                                } else {
                                    "[ ] Sblocca readonly devcache"
                                },
                                ButtonKind::Ghost,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.busy {
                                    return;
                                }
                                this.clean_opts.unlock_readonly_devcache =
                                    !this.clean_opts.unlock_readonly_devcache;
                                cx.notify();
                            })),
                        ),
                ),
        );
        if self.show_dev_panel {
            for target in DEV_TARGETS {
                let d = &report.dev_targets[target.idx()];
                let on = self.clean_opts.dev_targets[target.idx()];
                let tid = target.idx();
                let size_text = if d.present {
                    if d.readonly_files > 0 {
                        format!(
                            "{} · {} file ({} ro)",
                            human(d.eligible_bytes),
                            fmt_int(d.eligible_files),
                            fmt_int(d.readonly_files)
                        )
                    } else {
                        format!("{} · {} file", human(d.eligible_bytes), fmt_int(d.eligible_files))
                    }
                } else {
                    "assente".to_string()
                };
                dev_card = dev_card.child(
                    div()
                        .id(SharedString::from(format!("dev-row-{tid}")))
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(if on { rgb(0x1b2a42) } else { rgb(PANEL_2) })
                        .border_1()
                        .border_color(if on { rgb(ACCENT) } else { rgb(BORDER) })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.busy {
                                return;
                            }
                            this.clean_opts.dev_targets[tid] = !this.clean_opts.dev_targets[tid];
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w(px(22.))
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(if on { rgb(GREEN) } else { rgb(MUTED) })
                                .child(if on { "[x]" } else { "[ ]" }),
                        )
                        .child(
                            div()
                                .w(px(170.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(target.label()),
                        )
                        .child(pill(
                            if target.default_selected() { "default" } else { "opt-in" },
                            if target.default_selected() { GREEN } else { AMBER },
                            if target.default_selected() { GREEN_DARK } else { AMBER_DARK },
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(target.description()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(if d.eligible_files > 0 { rgb(TEXT) } else { rgb(MUTED) })
                                .child(size_text),
                        ),
                );
            }
        }

        // Diagnostica: radici saltate e note.
        let mut explain_card = card().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(row_label(format!(
                    "Diagnostica: perche' file/radici sono protetti ({} radici saltate)",
                    report.skipped_roots.len()
                )))
                .child(
                    button(
                        "btn-toggle-clean-explain",
                        if self.show_clean_explain { "Nascondi" } else { "Mostra" },
                        ButtonKind::Ghost,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_clean_explain = !this.show_clean_explain;
                        cx.notify();
                    })),
                ),
        );
        if self.show_clean_explain {
            for skipped in &report.skipped_roots {
                explain_card = explain_card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(pill(skipped.cat.key(), AMBER, AMBER_DARK))
                        .child(
                            div()
                                .w(px(190.))
                                .text_xs()
                                .text_color(rgb(TEXT))
                                .child(skipped.label.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(skipped.reason.clone()),
                        ),
                );
            }
            for cat in CATS {
                for note in &report.notes[cat.idx()] {
                    explain_card = explain_card.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("[{}] {}", cat.key(), note)),
                    );
                }
            }
        }

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(top_card)
            .child(card().child(row_label("Categorie")).children(rows))
            .child(dev_card)
            .child(explain_card)
            .into_any_element()
    }

    fn render_windows_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(info) = &self.windows_info else {
            return card()
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child("Analisi strumenti Windows in corso..."),
                )
                .into_any_element();
        };
        let admin = self.profile.admin;
        let busy = self.busy;

        let (ss_text, ss_fg, ss_bg) = match info.storage_sense {
            Some(true) => ("attivo", GREEN, GREEN_DARK),
            Some(false) => ("spento", AMBER, AMBER_DARK),
            None => ("non disponibile", MUTED, PANEL_2),
        };
        let storage_card = card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Sensore memoria (Storage Sense)"),
                            )
                            .child(pill(ss_text, ss_fg, ss_bg)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                button("btn-open-ss", "Apri Sensore memoria", ButtonKind::Primary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Err(err) = diskcleanup::open_storage_sense_settings()
                                        {
                                            this.push_log(err);
                                        } else {
                                            this.status = "Aperte Impostazioni > Sensore memoria.".into();
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                button(
                                    "btn-open-storage",
                                    "Apri Archiviazione",
                                    ButtonKind::Ghost,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Err(err) = diskcleanup::open_storage_settings() {
                                        this.push_log(err);
                                    } else {
                                        this.status = "Aperte Impostazioni > Archiviazione.".into();
                                    }
                                    cx.notify();
                                })),
                            ),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Windows non espone un comando CLI pubblico per eseguire Sensore memoria 'adesso': attivalo in Impostazioni per pulire automaticamente temporanei e Cestino in background."),
            );

        let p1_ok = info.cleanmgr_p1_handlers > 0;
        let cleanmgr_card = card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Pulizia disco di Windows (cleanmgr)"),
                            )
                            .child(if p1_ok {
                                pill(
                                    format!("profilo 1: {} voci", info.cleanmgr_p1_handlers),
                                    GREEN,
                                    GREEN_DARK,
                                )
                            } else {
                                pill("profilo 1 non configurato", AMBER, AMBER_DARK)
                            }),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Usa gli handler Microsoft ufficiali (Windows Update Cleanup, Windows.old, driver, anteprime). Con /sageset:1 scegli le caselle una sola volta, poi /sagerun:1 le ripete in silenzio."),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(if !busy {
                        button("btn-cm-gui", "Avvia cleanmgr /d", ButtonKind::Primary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm = Some(ConfirmDialog {
                                    title: "Avviare Pulizia disco di Windows?".into(),
                                    lines: vec!["Apre la finestra ufficiale Microsoft cleanmgr /d.".into()],
                                    warning: "Chiudi la finestra Microsoft al termine per sbloccare Tergo.".into(),
                                    confirm_label: "Avvia cleanmgr".into(),
                                    kind: ConfirmKind::Cleanmgr { mode: CleanmgrAction::Gui },
                                });
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        disabled_button("btn-cm-gui", "Avvia cleanmgr /d").into_any_element()
                    })
                    .child(if !busy {
                        button("btn-cm-sageset", "Configura /sageset:1", ButtonKind::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm = Some(ConfirmDialog {
                                    title: "Configurare cleanmgr /sageset:1?".into(),
                                    lines: vec!["Windows salva le voci scelte nel proprio registro (Tergo non lo tocca).".into()],
                                    warning: "Chiudi la finestra Microsoft dopo aver confermato le caselle.".into(),
                                    confirm_label: "Apri sageset:1".into(),
                                    kind: ConfirmKind::Cleanmgr { mode: CleanmgrAction::SageSet },
                                });
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        disabled_button("btn-cm-sageset", "Configura /sageset:1").into_any_element()
                    })
                    .child(if !busy && p1_ok {
                        button("btn-cm-sagerun", "Esegui /sagerun:1", ButtonKind::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm = Some(ConfirmDialog {
                                    title: "Eseguire cleanmgr /sagerun:1?".into(),
                                    lines: vec!["Esegue in silenzio il profilo salvato su tutte le unita'.".into()],
                                    warning: "Le voci selezionate nel profilo 1 verranno eliminate definitivamente.".into(),
                                    confirm_label: "Esegui sagerun:1".into(),
                                    kind: ConfirmKind::Cleanmgr { mode: CleanmgrAction::SageRun },
                                });
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        disabled_button("btn-cm-sagerun", "Esegui /sagerun:1").into_any_element()
                    })
                    .child(if !busy {
                        button("btn-cm-auto", "/autoclean upgrade", ButtonKind::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm = Some(ConfirmDialog {
                                    title: "Eseguire cleanmgr /autoclean?".into(),
                                    lines: vec!["Rimuove i file residui lasciati da upgrade precedenti di Windows.".into()],
                                    warning: "Operazione eseguita dallo strumento ufficiale Microsoft.".into(),
                                    confirm_label: "Esegui autoclean".into(),
                                    kind: ConfirmKind::Cleanmgr { mode: CleanmgrAction::AutoClean },
                                });
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        disabled_button("btn-cm-auto", "/autoclean upgrade").into_any_element()
                    }),
            );

        let recycle_bytes = info.recycle.bytes;
        let recycle_items = info.recycle.items;
        let shader_bytes = info.shader.bytes;
        let shader_files = info.shader.files;
        let sys_bytes = info.system.bytes;
        let sys_files = info.system.files;

        let tools_card = card()
            .child(row_label("Altre pulizie ufficiali"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(PANEL_2))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Cestino"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!(
                                        "{} · {} elementi su tutte le unita' fisse",
                                        human(recycle_bytes),
                                        fmt_int(recycle_items)
                                    )),
                            ),
                    )
                    .child(if !busy && recycle_items > 0 {
                        button("btn-empty-rb", "Svuota Cestino", ButtonKind::Danger)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm = Some(ConfirmDialog {
                                    title: "Svuotare il Cestino?".into(),
                                    lines: vec![format!(
                                        "{} in {} elementi.",
                                        human(recycle_bytes),
                                        fmt_int(recycle_items)
                                    )],
                                    warning: "ELIMINAZIONE DEFINITIVA su tutte le unita' fisse.".into(),
                                    confirm_label: "Svuota Cestino".into(),
                                    kind: ConfirmKind::EmptyRecycleBin {
                                        bytes: recycle_bytes,
                                        items: recycle_items,
                                    },
                                });
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        disabled_button("btn-empty-rb", "Svuota Cestino").into_any_element()
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(PANEL_2))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Cache shader GPU"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!(
                                        "D3DSCache, NVIDIA, AMD, Intel · {} · {} file oltre {}",
                                        human(shader_bytes),
                                        fmt_int(shader_files),
                                        age_label(self.age_hours)
                                    )),
                            ),
                    )
                    .child(if !busy && shader_files > 0 {
                        button("btn-clean-shaders", "Pulisci shader", ButtonKind::Primary)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm = Some(ConfirmDialog {
                                    title: "Pulire la cache shader GPU?".into(),
                                    lines: vec![format!("{} in {} file.", human(shader_bytes), fmt_int(shader_files))],
                                    warning: "Le shader verranno ricompilate dai driver quando necessario.".into(),
                                    confirm_label: "Pulisci shader".into(),
                                    kind: ConfirmKind::CleanShaders,
                                });
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        disabled_button("btn-clean-shaders", "Pulisci shader").into_any_element()
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(PANEL_2))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Dump sistema + WER macchina"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(if admin {
                                        format!("{} · {} file (Minidump, LiveKernelReports, MEMORY.DMP, WER)", human(sys_bytes), fmt_int(sys_files))
                                    } else {
                                        "Richiede amministratore (usa 'Riavvia admin (UAC)' in alto).".into()
                                    }),
                            ),
                    )
                    .child(if !busy && admin && sys_files > 0 {
                        button("btn-clean-sysdump", "Pulisci dump", ButtonKind::Primary)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm = Some(ConfirmDialog {
                                    title: "Pulire dump sistema e WER macchina?".into(),
                                    lines: vec![format!("{} in {} file.", human(sys_bytes), fmt_int(sys_files))],
                                    warning: "Usa il motore sicuro (soglia eta', file in uso saltati).".into(),
                                    confirm_label: "Pulisci dump".into(),
                                    kind: ConfirmKind::CleanSystemDumps,
                                });
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        disabled_button("btn-clean-sysdump", "Pulisci dump").into_any_element()
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(PANEL_2))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("DISM (Component Store / WinSxS)"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(if admin {
                                        "AnalyzeComponentStore + StartComponentCleanup (mai /ResetBase)."
                                    } else {
                                        "Richiede amministratore."
                                    }),
                            ),
                    )
                    .child(if !busy && admin {
                        button("btn-run-dism", "Esegui DISM", ButtonKind::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm = Some(ConfirmDialog {
                                    title: "Eseguire DISM Component Store cleanup?".into(),
                                    lines: vec![
                                        "Esegue AnalyzeComponentStore e poi StartComponentCleanup.".into(),
                                        "NON usa /ResetBase: gli update restano disinstallabili.".into(),
                                    ],
                                    warning: "Puo' richiedere diversi minuti.".into(),
                                    confirm_label: "Avvia DISM".into(),
                                    kind: ConfirmKind::RunDism,
                                });
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        disabled_button("btn-run-dism", "Esegui DISM").into_any_element()
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(PANEL_2))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Delivery Optimization"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(if admin {
                                        "Delete-DeliveryOptimizationCache -Force (i file pinned restano)."
                                    } else {
                                        "Richiede amministratore."
                                    }),
                            ),
                    )
                    .child(if !busy && admin {
                        button("btn-clean-do", "Pulisci DO", ButtonKind::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm = Some(ConfirmDialog {
                                    title: "Svuotare la cache Delivery Optimization?".into(),
                                    lines: vec!["Usa il cmdlet Microsoft ufficiale Delete-DeliveryOptimizationCache -Force.".into()],
                                    warning: "I file pinned restano; quelli non pinned vengono eliminati definitivamente.".into(),
                                    confirm_label: "Svuota DO".into(),
                                    kind: ConfirmKind::CleanDeliveryOpt,
                                });
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        disabled_button("btn-clean-do", "Pulisci DO").into_any_element()
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(PANEL_2))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Docker prune"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(if info.docker_ok {
                                        "docker system prune --force (MAI -a, MAI --volumes)."
                                    } else {
                                        "Docker non attivo o non installato."
                                    }),
                            ),
                    )
                    .child(if !busy && info.docker_ok {
                        button("btn-docker-prune", "Docker prune", ButtonKind::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm = Some(ConfirmDialog {
                                    title: "Eseguire docker system prune --force?".into(),
                                    lines: vec![
                                        "Rimuove container fermati, reti non usate, immagini dangling e build cache.".into(),
                                        "NON usa -a e NON usa --volumes.".into(),
                                    ],
                                    warning: "I container fermati verranno eliminati definitivamente.".into(),
                                    confirm_label: "Esegui prune".into(),
                                    kind: ConfirmKind::DockerPrune,
                                });
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        disabled_button("btn-docker-prune", "Docker prune").into_any_element()
                    }),
            );

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(storage_card)
            .child(cleanmgr_card)
            .child(tools_card)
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
                    .child("Candidati solo se inattivi da almeno 30 giorni e senza app, PATH, processi, Start Menu o progetti corrispondenti. Spostati in %LOCALAPPDATA%\\Tergo\\Quarantena, non eliminati."),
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
        if !report.questionable.is_empty() || self.orphan_opts.include_recent_questionable {
            let sel_q = self.selected_questionable.len();
            let mut rows: Vec<AnyElement> = Vec::new();
            for (qi, item) in report.questionable.iter().take(30).enumerate() {
                let path = item.candidate.path.clone();
                let is_sel = self.selected_questionable.contains(&path);
                rows.push(
                    div()
                        .id(SharedString::from(format!("q-item-{qi}")))
                        .flex()
                        .items_start()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(if is_sel { rgb(0x1b2a42) } else { rgb(PANEL_2) })
                        .border_1()
                        .border_color(if is_sel { rgb(ACCENT) } else { rgb(BORDER) })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.busy {
                                return;
                            }
                            if this.selected_questionable.contains(&path) {
                                this.selected_questionable.remove(&path);
                            } else {
                                this.selected_questionable.insert(path.clone());
                            }
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w(px(22.))
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(if is_sel { rgb(GREEN) } else { rgb(MUTED) })
                                .child(if is_sel { "[x]" } else { "[ ]" }),
                        )
                        .child(
                            div()
                                .w(px(210.))
                                .text_xs()
                                .text_color(rgb(TEXT))
                                .child(clip(&item.candidate.display_path(), 36)),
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
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(row_label(format!(
                                "In forse — mai toccate automaticamente ({})",
                                report.questionable.len()
                            )))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        button(
                                            "btn-q-recent",
                                            if self.orphan_opts.include_recent_questionable {
                                                "[x] Soglia 30g"
                                            } else {
                                                "[ ] Soglia 30g"
                                            },
                                            ButtonKind::Ghost,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if this.busy {
                                                return;
                                            }
                                            this.orphan_opts.include_recent_questionable =
                                                !this.orphan_opts.include_recent_questionable;
                                            this.start_scan(cx);
                                        })),
                                    )
                                    .child(if !self.busy && sel_q > 0 {
                                        button(
                                            "btn-q-move",
                                            format!("Quarantena scelte ({sel_q})"),
                                            ButtonKind::Primary,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.open_questionable_confirm();
                                            cx.notify();
                                        }))
                                        .into_any_element()
                                    } else {
                                        disabled_button("btn-q-move", format!("Quarantena scelte ({sel_q})"))
                                            .into_any_element()
                                    }),
                            ),
                    )
                    .children(rows)
                    .into_any_element(),
            );
        }
        if !report.orphan_shims.is_empty() {
            let shim_count = report.orphan_shims.len();
            let mut shim_rows: Vec<AnyElement> = Vec::new();
            for shim in report.orphan_shims.iter().take(20) {
                shim_rows.push(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(PANEL_2))
                        .child(div().w(px(180.)).text_xs().text_color(rgb(TEXT)).child(shim.name.clone()))
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(clip_left(&shim.path.display().to_string(), 70)),
                        )
                        .into_any_element(),
                );
            }
            content.push(
                card()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(row_label(format!("Shim .cmd/.bat orfani ({shim_count})")))
                            .child(if !self.busy {
                                button("btn-q-shims", "Sposta shim in quarantena", ButtonKind::Ghost)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_shims_confirm();
                                        cx.notify();
                                    }))
                                    .into_any_element()
                            } else {
                                disabled_button("btn-q-shims", "Sposta shim in quarantena").into_any_element()
                            }),
                    )
                    .children(shim_rows)
                    .into_any_element(),
            );
        }
        let mut prot_card = card().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(row_label(format!(
                    "Cartelle protette / escluse — perche' ({})",
                    report.skipped.len()
                )))
                .child(
                    button(
                        "btn-toggle-appdata-prot",
                        if self.show_protected_appdata { "Nascondi" } else { "Mostra" },
                        ButtonKind::Ghost,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_protected_appdata = !this.show_protected_appdata;
                        cx.notify();
                    })),
                ),
        );
        if self.show_protected_appdata {
            for item in report.skipped.iter().take(120) {
                prot_card = prot_card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .w(px(260.))
                                .text_xs()
                                .text_color(rgb(TEXT))
                                .child(clip(&item.display_path(), 42)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(item.reason.clone()),
                        ),
                );
            }
            if report.skipped.len() > 120 {
                prot_card = prot_card.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("... e altre {} cartelle (usa 'tergo --explain' per l'elenco completo)", report.skipped.len() - 120)),
                );
            }
        }
        content.push(prot_card.into_any_element());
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
        let sel_count = self.selected_quarantine.len();
        let can_act = !self.busy && sel_count > 0;
        let q_buttons: AnyElement = div()
            .flex()
            .items_center()
            .gap_2()
            .child(if !self.busy && count > 0 {
                button("btn-q-all", "Tutti", ButtonKind::Ghost)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.selected_quarantine = this
                            .quarantine
                            .iter()
                            .map(|i| (i.batch.clone(), i.rel_dir.clone()))
                            .collect();
                        cx.notify();
                    }))
                    .into_any_element()
            } else {
                disabled_button("btn-q-all", "Tutti").into_any_element()
            })
            .child(if !self.busy && sel_count > 0 {
                button("btn-q-none", "Nessuno", ButtonKind::Ghost)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.selected_quarantine.clear();
                        cx.notify();
                    }))
                    .into_any_element()
            } else {
                disabled_button("btn-q-none", "Nessuno").into_any_element()
            })
            .child(if can_act {
                button(
                    "btn-restore-quarantine",
                    format!("Ripristina ({sel_count})"),
                    ButtonKind::Ghost,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.busy {
                        return;
                    }
                    this.open_restore_confirm();
                    cx.notify();
                }))
                .into_any_element()
            } else {
                disabled_button("btn-restore-quarantine", format!("Ripristina ({sel_count})"))
                    .into_any_element()
            })
            .child(if can_act {
                button(
                    "btn-purge-quarantine",
                    format!("Elimina ({sel_count})"),
                    ButtonKind::Danger,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.busy {
                        return;
                    }
                    this.open_purge_confirm();
                    cx.notify();
                }))
                .into_any_element()
            } else {
                disabled_button("btn-purge-quarantine", format!("Elimina ({sel_count})"))
                    .into_any_element()
            })
            .into_any_element();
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
                                        "{} elementi · {} file · {} — selezionati: {}",
                                        fmt_int(count as u64),
                                        fmt_int(files),
                                        human(bytes),
                                        sel_count
                                    )),
                            ),
                    )
                    .child(q_buttons),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Clicca le righe per selezionare gli elementi da ripristinare nei percorsi originali o eliminare definitivamente."),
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
            for (qi, item) in self.quarantine.iter().take(120).enumerate() {
                let key = (item.batch.clone(), item.rel_dir.clone());
                let is_sel = self.selected_quarantine.contains(&key);
                rows.push(
                    div()
                        .id(SharedString::from(format!("quar-row-{qi}")))
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(if is_sel { rgb(0x1b2a42) } else { rgb(PANEL_2) })
                        .border_1()
                        .border_color(if is_sel { rgb(ACCENT) } else { rgb(BORDER) })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.busy {
                                return;
                            }
                            if this.selected_quarantine.contains(&key) {
                                this.selected_quarantine.remove(&key);
                            } else {
                                this.selected_quarantine.insert(key.clone());
                            }
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w(px(22.))
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(if is_sel { rgb(GREEN) } else { rgb(MUTED) })
                                .child(if is_sel { "[x]" } else { "[ ]" }),
                        )
                        .child(pill(clip(&item.kind, 20), ACCENT, 0x16264a))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .text_color(rgb(TEXT))
                                .child(clip_left(&item.original_label(), 70)),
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
            if count > 120 {
                list = list.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("... e altri {} elementi", count - 120)),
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
            .map(|d| {
                matches!(
                    d.kind,
                    ConfirmKind::PurgeQuarantine { .. } | ConfirmKind::EmptyRecycleBin { .. }
                )
            })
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
        Tab::Windows => "windows",
        Tab::Sessions => "sessions",
        Tab::AppData => "appdata",
        Tab::Quarantine => "quarantine",
    }
}

impl Render for TergoApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.tab {
            Tab::Clean => self.render_clean_tab(cx),
            Tab::Windows => self.render_windows_tab(cx),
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
            "windows" => Tab::Windows,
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
                    title: Some("Tergo".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            cx.open_window(options, move |_, cx| cx.new(|cx| TergoApp::new(cx, initial_tab)))
                .detach_and_log_err(cx);
            cx.activate(true);
        });
}
