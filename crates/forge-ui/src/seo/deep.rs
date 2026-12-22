use std::collections::HashSet;

use egui::{
    Align, CornerRadius, Frame, Id, Layout, Margin, Rect, RichText, ScrollArea, Sense, Stroke, Ui,
    pos2, vec2,
};
use forge_core::engine::EngineKind;
use forge_core::ipc_seo::{
    DeepDiff, DeepFindingId, DeepFindingRow, DeepId, DeepPart, DeepPartRow, DeepReport, DeepRow,
    DeepSeverity, DeepState, DeepView, FIX_FINDINGS_MAX, PartState, SeoCall, SiteId, SiteRow,
};
use forge_core::surface::seo::SEO_FIX_BRANCH;
use forge_core::surface::seo::deep::{SEO_DEEP_RUN, SEO_DEEP_STOP};
use forge_core::{UnixMs, now_ms};

use super::{DETAIL_CAP, Do, ERROR_CAP, NAME_CAP, Pending, SeoState, URL_CAP, clean, host_of};
use crate::agent::AgentPort;
use crate::artifacts::ago_label;
use crate::composer::agent_picker::engine_row_name;
use crate::drive::mark::AgentControl;
use crate::settings::Cx;
use crate::settings::kit::{self, Btn, Check, Chip, Choice, Dropdown};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

pub const NEVER_TITLE: &str = "No deep audit yet";
pub const NEVER_BODY: &str = "Specialist agents read the site and write one scored report with proof. Up to eight of them run on your plan, three at a time. They only read.";
pub const RUN_DEEP: &str = "Run deep audit";
pub const QUICK_AUDIT: &str = crate::copy::SEO_QUICK_AUDIT;
pub const DEEP_AUDIT: &str = crate::copy::SEO_DEEP_AUDIT;
pub const OUT_OF_SCORE: &str =
    "Backlinks and Google numbers need a source you connect. They are left out of the score.";
pub const INTENT_NOTE: &str = "Search intent is shown beside the total, not inside it.";
pub const NO_FIGURE: &str = "No figure yet: this site has not had a deep audit.";
pub const PACK_NOTE: &str = "The SEO skill pack is off for this project. Starting turns it on.";
pub const NEEDS_PROJECT: &str = "Open a project first: the specialists run inside one.";
pub const AWAY: &str =
    "Forge's background service is not answering. This page fills in when it does.";
pub const SAVE_NOTE: &str =
    "This saves the report as a web page. To get a PDF, open that page and print it to PDF.";
pub const MONITOR_FIX: &str = "No agent fixes here: this site has no linked project.";
const SIDE_W: f32 = 340.0;
const SIDE_NARROW: f32 = 230.0;
const NARROW: f32 = 760.0;
const RING: f32 = 80.0;
const RING_STROKE: f32 = 8.0;
const SEVERITY_W: f32 = 58.0;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Confirm {
    pub engine: Option<EngineKind>,
    pub model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeepDo {
    Ask,
    Cancel,
    Engine(EngineKind),
    Model(String),
    Start,
    Stop,
    Open(DeepId),
    Part(Option<DeepPart>),
    Expand(DeepFindingId),
    Tick(DeepFindingId),
    Fix,
    Compare(Option<DeepId>),
    CloseCompare,
    PdfAsk,
    SavePage,
}

#[derive(Default)]
pub struct DeepPane {
    pub view: Option<DeepView>,
    pub diff: Option<DeepDiff>,
    pub confirm: Option<Confirm>,
    pub picked: Option<DeepId>,
    pub part: Option<DeepPart>,
    pub open: Option<DeepFindingId>,
    pub ticked: HashSet<DeepFindingId>,
    pub pdf: bool,
    pub away: bool,
    pub(crate) dirty: bool,
    pub(crate) to_save: Option<(String, String)>,
}

impl DeepPane {
    pub(crate) fn forget(&mut self) {
        let away = self.away;
        *self = DeepPane {
            away,
            dirty: true,
            ..DeepPane::default()
        };
    }

    pub fn running(&self) -> Option<&DeepRow> {
        self.view
            .as_ref()?
            .runs
            .iter()
            .find(|row| row.state.active())
    }

    pub fn chosen(&self) -> Vec<DeepFindingId> {
        self.report().map_or_else(Vec::new, |report| {
            report
                .findings
                .iter()
                .filter(|finding| self.ticked.contains(&finding.id))
                .map(|finding| finding.id)
                .collect()
        })
    }

    fn report(&self) -> Option<&DeepReport> {
        self.view.as_ref()?.report.as_ref()
    }
}

fn save_key() -> Id {
    Id::unique("seo.deep.save")
}

pub fn take_report_save(ctx: &egui::Context) -> Option<(String, String)> {
    ctx.data_mut(|data| data.remove_temp(save_key()))
}

impl SeoState {
    pub fn ask_deep(&mut self) {
        if self.current().is_none() {
            self.toast(
                crate::shell::ToastTone::Refused,
                "No website",
                "Add a site first, then run a deep audit.",
            );
            return;
        }
        if self.screen != super::View::Deep {
            self.set_view(super::View::Deep);
        }
        self.deep.confirm = Some(Confirm::default());
    }

    pub(crate) fn drive_deep(&mut self, port: &mut dyn AgentPort, site: SiteId) {
        if !self.deep.dirty
            || self.screen != super::View::Deep
            || self.waiting(|kind| matches!(kind, Pending::Deep(_)))
        {
            return;
        }
        self.deep.dirty = false;
        self.issue(
            port,
            SeoCall::Deep {
                site,
                project: self.project,
                deep: self.deep.picked,
                part: None,
                severity: None,
                cursor: None,
                limit: Some(forge_core::ipc_seo::DEEP_ALL),
            },
            Pending::Deep(site),
        );
    }

    pub(crate) fn take_deep_view(&mut self, site: SiteId, view: DeepView) {
        if self.open != Some(site) {
            return;
        }
        self.beside.remove("deep");
        let shown = |view: &DeepView| view.report.as_ref().map(|report| report.row.id);
        if self.deep.view.as_ref().and_then(shown) != shown(&view) {
            self.deep.ticked.clear();
            self.deep.open = None;
            self.deep.diff = None;
        }
        self.deep.view = Some(view);
    }

    pub(crate) fn run_deep(&mut self, port: &mut dyn AgentPort, cx: &mut Cx<'_>, action: DeepDo) {
        let Some(site) = self.open else {
            return;
        };
        match action {
            DeepDo::Ask => self.ask_deep(),
            DeepDo::Cancel => {
                self.deep.confirm = None;
                self.deep.pdf = false;
            }
            DeepDo::Engine(engine) => {
                if let Some(confirm) = &mut self.deep.confirm {
                    confirm.engine = Some(engine);
                    confirm.model = None;
                }
            }
            DeepDo::Model(model) => {
                if let Some(confirm) = &mut self.deep.confirm {
                    confirm.model = Some(model);
                }
            }
            DeepDo::Start => {
                if let Some(confirm) = self.deep.confirm.take() {
                    self.deep.picked = None;
                    self.beside.remove("deep");
                    self.issue(
                        port,
                        SeoCall::DeepRun {
                            site,
                            project: cx.project,
                            engine: confirm.engine,
                            model: confirm.model,
                        },
                        Pending::DeepRun(site),
                    );
                }
            }
            DeepDo::Stop => {
                self.issue(port, SeoCall::DeepStop { site }, Pending::DeepRun(site));
            }
            DeepDo::Open(deep) => {
                self.deep.picked = Some(deep);
                self.deep.dirty = true;
            }
            DeepDo::Part(part) => self.deep.part = part,
            DeepDo::Expand(id) => {
                self.deep.open = (self.deep.open != Some(id)).then_some(id);
            }
            DeepDo::Tick(id) => {
                if !self.deep.ticked.remove(&id) {
                    self.deep.ticked.insert(id);
                }
            }
            DeepDo::Fix => self.fix_deep(port, site),
            DeepDo::Compare(with) => {
                let now = self.deep.report().map(|report| report.row.id);
                self.issue(
                    port,
                    SeoCall::DeepCompare {
                        site,
                        deep: now,
                        with,
                    },
                    Pending::DeepCompare(site),
                );
            }
            DeepDo::CloseCompare => self.deep.diff = None,
            DeepDo::PdfAsk => self.deep.pdf = true,
            DeepDo::SavePage => {
                self.deep.pdf = false;
                let deep = self.deep.report().map(|report| report.row.id);
                self.issue(
                    port,
                    SeoCall::DeepPrintable { site, deep },
                    Pending::DeepCompare(site),
                );
            }
        }
    }

    fn fix_deep(&mut self, port: &mut dyn AgentPort, site: SiteId) {
        let chosen = self.deep.chosen();
        let Some(deep) = self.deep.report().map(|report| report.row.id) else {
            return;
        };
        if chosen.is_empty()
            || chosen.len() > FIX_FINDINGS_MAX
            || self.waiting(|kind| matches!(kind, Pending::Fix(_)))
        {
            return;
        }
        self.issue(
            port,
            SeoCall::FixBranch {
                site,
                findings: chosen
                    .iter()
                    .map(|id| forge_core::ipc_seo::SeoFindingId(id.0))
                    .collect(),
                start: true,
                deep: Some(deep),
            },
            Pending::Fix(site),
        );
        self.deep.ticked.clear();
    }

    pub(crate) fn save_deep_page(&mut self, ctx: &egui::Context) {
        if let Some(page) = self.deep.to_save.take() {
            ctx.data_mut(|data| data.insert_temp(save_key(), page));
            ctx.request_repaint();
        }
    }
}

pub fn thousands(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn minutes(from: UnixMs, to: UnixMs) -> String {
    let seconds = (to - from).max(0) / 1_000;
    if seconds < 90 {
        format!("{seconds} s")
    } else {
        format!("{} min", (seconds + 30) / 60)
    }
}

fn score_ink(theme: &Theme, score: u8) -> egui::Color32 {
    match score {
        80.. => theme.colors.ok,
        60..=79 => theme.colors.warn,
        _ => theme.colors.error,
    }
}

fn severity_ink(theme: &Theme, severity: DeepSeverity) -> egui::Color32 {
    match severity {
        DeepSeverity::High => theme.colors.error,
        DeepSeverity::Medium => theme.colors.warn,
        DeepSeverity::Low => theme.colors.text_muted,
    }
}

fn text(ui: &mut Ui, font: egui::FontId, ink: egui::Color32, value: impl Into<String>) {
    ui.add(egui::Label::new(RichText::new(value.into()).font(font).color(ink)).wrap());
}

fn note(ui: &mut Ui, theme: &Theme, value: impl Into<String>) {
    text(
        ui,
        font_regular(theme.text.meta),
        theme.colors.text_muted,
        value,
    );
}

fn head(ui: &mut Ui, theme: &Theme, value: impl Into<String>) {
    text(ui, font_semibold(theme.text.base), theme.colors.text, value);
}

pub fn body(ui: &mut Ui, state: &mut SeoState, theme: &Theme, row: &SiteRow, todo: &mut Vec<Do>) {
    Frame::new()
        .inner_margin(Margin {
            left: theme.space.s22 as i8,
            right: theme.space.s22 as i8,
            top: theme.space.s2 as i8,
            bottom: theme.space.s14 as i8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = theme.space.s12;
            content(ui, state, theme, row, todo);
        });
}

fn content(ui: &mut Ui, state: &SeoState, theme: &Theme, row: &SiteRow, todo: &mut Vec<Do>) {
    if state.deep.away {
        kit::banner(ui, theme, AWAY, None);
    }
    if let Some(message) = state.beside.get("deep")
        && kit::banner(ui, theme, message, Some(("seo.retry", "Try again")))
    {
        todo.push(Do::Retry);
    }
    if let Some(message) = state.beside.get("fix") {
        kit::banner(ui, theme, message, None);
    }
    let Some(view) = &state.deep.view else {
        if !state.deep.away {
            note(ui, theme, "Loading\u{2026}");
        }
        return;
    };
    if let Some(run) = state.deep.running() {
        running(ui, theme, view, run, todo);
        return;
    }
    let Some(report) = &view.report else {
        never(ui, theme, view, todo);
        return;
    };
    score_card(ui, state, theme, view, report, todo);
    if report.row.checked_parts == 0 {
        failed(ui, theme, report, todo);
        return;
    }
    if let Some(diff) = &state.deep.diff {
        compare(ui, theme, view, diff, todo);
        return;
    }
    let width = ui.available_width();
    let side = if width < NARROW { SIDE_NARROW } else { SIDE_W };
    let gap = theme.space.s12;
    let left = (width - side - gap).max(0.0);
    let origin = ui.cursor().min;
    let height = ui.available_height().max(0.0);
    let fix_rect = Rect::from_min_size(origin, vec2(left, height));
    let side_rect = Rect::from_min_size(pos2(origin.x + left + gap, origin.y), vec2(side, height));
    column(ui, "seo.deep.fix", fix_rect, |ui| {
        fix_first(ui, state, theme, row, report, todo);
    });
    column(ui, "seo.deep.parts", side_rect, |ui| {
        specialists(ui, state, theme, report, todo);
    });
    ui.advance_cursor_after_rect(Rect::from_min_size(origin, vec2(width, height)));
}

fn column(ui: &mut Ui, salt: &'static str, rect: Rect, add: impl FnOnce(&mut Ui)) {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .id_salt(salt)
            .layout(Layout::top_down(Align::LEFT)),
    );
    child.shrink_clip_rect(rect);
    add(&mut child);
}

fn never(ui: &mut Ui, theme: &Theme, view: &DeepView, todo: &mut Vec<Do>) {
    kit::card(ui, theme, None, theme.space.s16 as i8, |ui| {
        ui.set_width(ui.available_width());
        head(ui, theme, NEVER_TITLE);
        text(
            ui,
            font_regular(theme.text.dense),
            theme.colors.text_2,
            NEVER_BODY,
        );
        note(ui, theme, NO_FIGURE);
        if view.plan.project.is_some() && !view.plan.pack_on {
            note(ui, theme, PACK_NOTE);
        }
        let off = view.plan.project.is_none().then_some(NEEDS_PROJECT);
        if let Some(reason) = off {
            note(ui, theme, reason);
        }
        if Btn::new("seo.deep.first", RUN_DEEP)
            .primary()
            .protected()
            .action(SEO_DEEP_RUN)
            .off(off)
            .clicked(ui, theme)
        {
            todo.push(Do::Deep(DeepDo::Ask));
        }
    });
}

fn running(ui: &mut Ui, theme: &Theme, view: &DeepView, run: &DeepRow, todo: &mut Vec<Do>) {
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs(1));
    let parts: &[DeepPartRow] = view
        .report
        .as_ref()
        .filter(|report| report.row.id == run.id)
        .map_or(&[], |report| &report.parts);
    let done = parts
        .iter()
        .filter(|row| matches!(row.state, PartState::Checked | PartState::NotChecked))
        .count();
    kit::card(ui, theme, None, theme.space.s16 as i8, |ui| {
        ui.set_width(ui.available_width());
        head(ui, theme, "Deep audit is running");
        let phase = if run.state == DeepState::Crawling {
            "Reading the site first".to_owned()
        } else {
            format!("{done} of {} specialists done", DeepPart::ALL.len())
        };
        text(
            ui,
            font_regular(theme.text.dense),
            theme.colors.text_2,
            format!("{phase} \u{b7} {}", minutes(run.started_ms, now_ms())),
        );
        for part in parts {
            let (word, ink) = match part.state {
                PartState::Waiting => ("waiting", theme.colors.text_muted),
                PartState::Running => ("reading", theme.colors.text),
                PartState::Checked => ("done", theme.colors.ok),
                PartState::NotChecked => ("not checked", theme.colors.warn),
            };
            ui.horizontal(|ui| {
                text(
                    ui,
                    font_regular(theme.text.dense),
                    theme.colors.text_2,
                    part.part.label(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    text(ui, font_medium(theme.text.meta), ink, word);
                });
            });
        }
        if Btn::new("seo.deep.stop", "Stop")
            .action(SEO_DEEP_STOP)
            .clicked(ui, theme)
        {
            todo.push(Do::Deep(DeepDo::Stop));
        }
    });
}

fn failed(ui: &mut Ui, theme: &Theme, report: &DeepReport, todo: &mut Vec<Do>) {
    kit::card(ui, theme, None, theme.space.s16 as i8, |ui| {
        ui.set_width(ui.available_width());
        let title = match report.row.state {
            DeepState::Stopped => "This deep audit was stopped",
            _ => "This deep audit failed",
        };
        head(ui, theme, title);
        if let Some(error) = &report.error {
            text(
                ui,
                font_regular(theme.text.dense),
                theme.colors.text_2,
                clean(error, ERROR_CAP),
            );
        }
        for part in &report.parts {
            if let Some(reason) = &part.reason
                && Some(reason) != report.error.as_ref()
            {
                note(
                    ui,
                    theme,
                    format!("{}: {}", part.part.label(), clean(reason, DETAIL_CAP)),
                );
            }
        }
        if Btn::new("seo.deep.again", "Run it again")
            .primary()
            .protected()
            .action(SEO_DEEP_RUN)
            .clicked(ui, theme)
        {
            todo.push(Do::Deep(DeepDo::Ask));
        }
    });
}

fn ring(ui: &mut Ui, theme: &Theme, score: Option<u8>) {
    let (rect, response) = ui.allocate_exact_size(vec2(RING, RING), Sense::hover());
    let centre = rect.center();
    let radius = (RING - RING_STROKE) / 2.0 - 2.0;
    let painter = ui.painter();
    painter.circle_stroke(
        centre,
        radius,
        Stroke::new(RING_STROKE, theme.colors.border),
    );
    if let Some(score) = score {
        let turns = f32::from(score.min(100)) / 100.0;
        let steps = 64;
        let points: Vec<egui::Pos2> = (0..=steps)
            .map(|step| {
                let angle = std::f32::consts::TAU * turns * step as f32 / steps as f32
                    - std::f32::consts::FRAC_PI_2;
                centre + radius * vec2(angle.cos(), angle.sin())
            })
            .collect();
        painter.add(egui::Shape::line(
            points,
            Stroke::new(RING_STROKE, score_ink(theme, score)),
        ));
    }
    let shown = score.map_or_else(|| "?".to_owned(), |score| score.to_string());
    painter.text(
        centre,
        egui::Align2::CENTER_CENTER,
        &shown,
        font_semibold(theme.text.page_title),
        theme.colors.text,
    );
    AgentControl::info("seo.deep.score", format!("Score {shown}")).attach(ui, &response);
}

fn meta_line(view: &DeepView, report: &DeepReport) -> String {
    let row = &report.row;
    let mut parts = vec![ago_label(when(row), now_ms())];
    if let Some(done) = row.finished_ms {
        parts.push(format!("took {}", minutes(row.started_ms, done)));
    }
    parts.push(format!(
        "{} of {} parts checked",
        row.checked_parts,
        report.parts.len()
    ));
    parts.push(format!("{} pages", row.pages));
    if let Some(tokens) = report.tokens {
        parts.push(format!("{} tokens", thousands(tokens)));
    }
    if row.state == DeepState::Stopped {
        parts.push("stopped early".to_owned());
    }
    if view.runs.first().is_some_and(|latest| latest.id != row.id) {
        parts.push("an older report".to_owned());
    }
    parts.join(" \u{b7} ")
}

fn earlier(view: &DeepView, report: &DeepReport) -> Vec<DeepRow> {
    view.runs
        .iter()
        .filter(|row| row.id < report.row.id && row.score.is_some())
        .cloned()
        .collect()
}

fn when(row: &DeepRow) -> UnixMs {
    row.finished_ms.unwrap_or(row.started_ms)
}

fn run_label(row: &DeepRow) -> String {
    let score = row
        .score
        .map_or_else(|| "no score".to_owned(), |score| format!("score {score}"));
    format!("{} \u{b7} {score}", ago_label(when(row), now_ms()))
}

fn score_card(
    ui: &mut Ui,
    state: &SeoState,
    theme: &Theme,
    view: &DeepView,
    report: &DeepReport,
    todo: &mut Vec<Do>,
) {
    kit::card(ui, theme, None, theme.space.s12 as i8, |ui| {
        ui.set_width(ui.available_width());
        let actions = 150.0;
        let words = (ui.available_width() - RING - actions - 2.0 * theme.space.s16).max(160.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s16;
            ring(ui, theme, report.row.score);
            ui.vertical(|ui| {
                ui.set_width(words);
                ui.spacing_mut().item_spacing.y = theme.space.s2;
                head(ui, theme, clean(&report.headline, DETAIL_CAP));
                text(
                    ui,
                    font_regular(theme.text.dense),
                    theme.colors.text_2,
                    clean(&report.advice, DETAIL_CAP),
                );
                note(ui, theme, meta_line(view, report));
            });
            ui.vertical(|ui| {
                ui.set_width(actions);
                ui.spacing_mut().item_spacing.y = theme.space.s4;
                if Btn::new("seo.deep.save", "Save report")
                    .width(actions)
                    .clicked(ui, theme)
                {
                    todo.push(Do::Deep(DeepDo::PdfAsk));
                }
                let before = earlier(view, report);
                let off = before
                    .is_empty()
                    .then_some("there is no earlier deep audit to compare with");
                let label = if state.deep.diff.is_some() {
                    "Close compare"
                } else {
                    "Compare"
                };
                if Btn::new("seo.deep.compare", label)
                    .quiet()
                    .width(actions)
                    .off(off)
                    .clicked(ui, theme)
                {
                    todo.push(Do::Deep(if state.deep.diff.is_some() {
                        DeepDo::CloseCompare
                    } else {
                        DeepDo::Compare(None)
                    }));
                }
                if view.runs.len() > 1 {
                    let choices: Vec<Choice> = view
                        .runs
                        .iter()
                        .map(|row| Choice::new(&row.id.0.to_string(), &run_label(row)))
                        .collect();
                    let at = view
                        .runs
                        .iter()
                        .position(|row| row.id == report.row.id)
                        .unwrap_or(0);
                    if let Some(index) = Dropdown::new("seo.deep.runs", &choices, at)
                        .width(actions)
                        .show(ui, theme)
                        && let Some(row) = view.runs.get(index)
                    {
                        todo.push(Do::Deep(DeepDo::Open(row.id)));
                    }
                }
            });
        });
    });
}

fn fix_first(
    ui: &mut Ui,
    state: &SeoState,
    theme: &Theme,
    row: &SiteRow,
    report: &DeepReport,
    todo: &mut Vec<Do>,
) {
    let linked = row.project.is_some();
    let shown: Vec<&DeepFindingRow> = report
        .findings
        .iter()
        .filter(|finding| state.deep.part.is_none_or(|part| finding.part == part))
        .collect();
    let chosen = state.deep.chosen().len();
    let height = ui.available_height();
    kit::card(ui, theme, None, theme.space.s10 as i8, |ui| {
        ui.set_width(ui.available_width());
        ui.set_height((height - 2.0 * theme.space.s10 - 2.0).max(0.0));
        ui.horizontal(|ui| {
            head(ui, theme, "Fix first");
            let count = if linked {
                format!("{chosen} of {} selected", report.findings.len())
            } else {
                format!("{} findings", report.findings.len())
            };
            note(ui, theme, count);
            if linked {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let off = if chosen == 0 {
                        Some("select one to twenty findings first")
                    } else if chosen > FIX_FINDINGS_MAX {
                        Some("a fix branch takes at most 20 findings")
                    } else {
                        None
                    };
                    let label = if chosen == 0 {
                        "Fix with agent".to_owned()
                    } else {
                        format!("Fix {chosen} with agent")
                    };
                    if Btn::new("seo.deep.fix", &label)
                        .primary()
                        .small()
                        .action(SEO_FIX_BRANCH)
                        .off(off)
                        .clicked(ui, theme)
                    {
                        todo.push(Do::Deep(DeepDo::Fix));
                    }
                });
            }
        });
        if !linked {
            note(ui, theme, MONITOR_FIX);
        }
        if let Some(part) = state.deep.part {
            ui.horizontal(|ui| {
                note(ui, theme, format!("Showing {} only", part.label()));
                if Btn::new("seo.deep.part.all", "Show all")
                    .quiet()
                    .small()
                    .clicked(ui, theme)
                {
                    todo.push(Do::Deep(DeepDo::Part(None)));
                }
            });
        }
        if shown.is_empty() {
            note(ui, theme, "No findings here.");
            return;
        }
        kit::soft_fade(ui, theme);
        let area = ScrollArea::vertical()
            .id_salt("seo.deep.findings")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for finding in shown {
                    finding_row(ui, state, theme, linked, finding, todo);
                }
            });
        crate::drive::mark::scroll_bars(ui, area.id);
    });
}

fn finding_row(
    ui: &mut Ui,
    state: &SeoState,
    theme: &Theme,
    linked: bool,
    finding: &DeepFindingRow,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let open = state.deep.open == Some(finding.id);
    let line = ui.cursor().top();
    ui.painter()
        .hline(ui.max_rect().x_range(), line, Stroke::new(1.0, c.border));
    ui.add_space(theme.space.s8);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s10;
        if linked {
            let ticked = state.deep.ticked.contains(&finding.id);
            let full = state.deep.chosen().len() >= FIX_FINDINGS_MAX;
            let id = format!("seo.deep.tick:{}", finding.id.0);
            if Check::new(&id, "Select finding", ticked)
                .text("")
                .off((full && !ticked).then_some("at most 20 findings per fix branch"))
                .show(ui, theme)
            {
                todo.push(Do::Deep(DeepDo::Tick(finding.id)));
            }
        }
        let wide = ui.available_width() >= 430.0;
        let tail = if wide { 190.0 } else { 0.0 };
        let words = (ui.available_width() - tail).max(120.0);
        let title = clean(&finding.title, DETAIL_CAP);
        ui.vertical(|ui| {
            ui.set_width(words);
            ui.spacing_mut().item_spacing.y = theme.space.s2;
            let response = ui.add(
                egui::Label::new(
                    RichText::new(&title)
                        .font(font_semibold(theme.text.dense))
                        .color(c.text),
                )
                .wrap()
                .sense(Sense::click()),
            );
            AgentControl::row(format!("seo.deep.finding:{}", finding.id.0), title.clone())
                .selected(open)
                .attach(ui, &response);
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                todo.push(Do::Deep(DeepDo::Expand(finding.id)));
            }
            note(ui, theme, clean(&finding.detail, 2 * DETAIL_CAP + URL_CAP));
            if !wide {
                ui.horizontal(|ui| {
                    Chip::new(finding.part.label()).small().show(ui, theme);
                    text(
                        ui,
                        font_medium(theme.text.meta),
                        severity_ink(theme, finding.severity),
                        finding.severity.label(),
                    );
                });
            }
            if open {
                text(
                    ui,
                    font_regular(theme.text.meta),
                    c.text_2,
                    format!("Proof: {}", clean(&finding.proof, 3 * DETAIL_CAP)),
                );
                for url in &finding.urls {
                    text(
                        ui,
                        egui::FontId::monospace(theme.text.chip),
                        c.text_2,
                        clean(url, 2 * URL_CAP),
                    );
                }
            }
        });
        if wide {
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                ui.allocate_ui_with_layout(
                    vec2(SEVERITY_W, theme.sizes.small_btn),
                    Layout::right_to_left(Align::Min),
                    |ui| {
                        text(
                            ui,
                            font_medium(theme.text.meta),
                            severity_ink(theme, finding.severity),
                            finding.severity.label(),
                        );
                    },
                );
                Chip::new(finding.part.label()).small().show(ui, theme);
            });
        }
    });
    ui.add_space(theme.space.s8);
}

fn part_cell(
    ui: &mut Ui,
    state: &SeoState,
    theme: &Theme,
    part: &DeepPartRow,
    width: f32,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let response = ui
        .vertical(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = theme.space.s2;
            ui.horizontal(|ui| {
                text(
                    ui,
                    font_regular(theme.text.meta),
                    c.text_2,
                    part.part.label(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let value = part
                        .score
                        .map_or_else(|| "not checked".to_owned(), |score| score.to_string());
                    text(ui, font_semibold(theme.text.meta), c.text, value);
                });
            });
            let (bar, _) = ui.allocate_exact_size(vec2(width, 5.0), Sense::hover());
            ui.painter()
                .rect_filled(bar, CornerRadius::same(3), c.border);
            if let Some(score) = part.score {
                let filled = Rect::from_min_size(
                    bar.min,
                    vec2(bar.width() * f32::from(score) / 100.0, bar.height()),
                );
                ui.painter()
                    .rect_filled(filled, CornerRadius::same(3), score_ink(theme, score));
            }
        })
        .response
        .interact(Sense::click());
    let on = state.deep.part == Some(part.part);
    AgentControl::button(
        format!("seo.deep.part:{}", part.part.as_str()),
        part.part.label(),
    )
    .selected(on)
    .attach(ui, &response);
    let tip = match (&part.reason, part.state) {
        (Some(reason), PartState::NotChecked) => clean(reason, ERROR_CAP),
        _ => clean(&part.summary, 3 * DETAIL_CAP),
    };
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.clicked() {
        todo.push(Do::Deep(DeepDo::Part((!on).then_some(part.part))));
    }
    if !tip.is_empty() {
        response.on_hover_text(tip);
    }
}

fn specialists(
    ui: &mut Ui,
    state: &SeoState,
    theme: &Theme,
    report: &DeepReport,
    todo: &mut Vec<Do>,
) {
    let height = ui.available_height();
    kit::card(ui, theme, None, theme.space.s12 as i8, |ui| {
        ui.set_width(ui.available_width());
        ui.set_height((height - 2.0 * theme.space.s12 - 2.0).max(0.0));
        head(ui, theme, "Specialists");
        kit::soft_fade(ui, theme);
        let area = ScrollArea::vertical()
            .id_salt("seo.deep.specialists")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let gap = theme.space.s14;
                let columns = if ui.available_width() >= 260.0 { 2 } else { 1 };
                let width = (ui.available_width() - gap * (columns - 1) as f32) / columns as f32;
                ui.spacing_mut().item_spacing = vec2(gap, theme.space.s14);
                for pair in report.parts.chunks(columns) {
                    ui.horizontal_top(|ui| {
                        for part in pair {
                            part_cell(ui, state, theme, part, width, todo);
                        }
                    });
                }
                for part in &report.parts {
                    if part.state == PartState::NotChecked
                        && let Some(reason) = &part.reason
                    {
                        note(
                            ui,
                            theme,
                            format!(
                                "{} was not checked: {}",
                                part.part.label(),
                                clean(reason, DETAIL_CAP)
                            ),
                        );
                    }
                }
                note(ui, theme, INTENT_NOTE);
                note(ui, theme, OUT_OF_SCORE);
            });
        crate::drive::mark::scroll_bars(ui, area.id);
    });
}

fn change(before: Option<u8>, now: Option<u8>) -> String {
    let word = |score: Option<u8>| score.map_or_else(|| "?".to_owned(), |s| s.to_string());
    format!("{} \u{2192} {}", word(before), word(now))
}

fn compare(ui: &mut Ui, theme: &Theme, view: &DeepView, diff: &DeepDiff, todo: &mut Vec<Do>) {
    let height = ui.available_height();
    kit::card(ui, theme, None, theme.space.s12 as i8, |ui| {
        ui.set_width(ui.available_width());
        ui.set_height((height - 2.0 * theme.space.s12 - 2.0).max(0.0));
        ui.horizontal(|ui| {
            head(
                ui,
                theme,
                format!("Score {}", change(diff.before.score, diff.now.score)),
            );
            note(ui, theme, "compared with");
            let before: Vec<&DeepRow> = view
                .runs
                .iter()
                .filter(|row| row.id < diff.now.id && row.score.is_some())
                .collect();
            let choices: Vec<Choice> = before
                .iter()
                .map(|row| Choice::new(&row.id.0.to_string(), &run_label(row)))
                .collect();
            let at = before
                .iter()
                .position(|row| row.id == diff.before.id)
                .unwrap_or(0);
            if let Some(index) = Dropdown::new("seo.deep.with", &choices, at).show(ui, theme)
                && let Some(row) = before.get(index)
            {
                todo.push(Do::Deep(DeepDo::Compare(Some(row.id))));
            }
        });
        kit::soft_fade(ui, theme);
        let area = ScrollArea::vertical()
            .id_salt("seo.deep.diff")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = theme.space.s6;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = theme.space.s12;
                    for part in &diff.parts {
                        Chip::new(&format!(
                            "{} {}",
                            part.part.label(),
                            change(part.before, part.now)
                        ))
                        .show(ui, theme);
                    }
                });
                let c = theme.colors;
                for (title, ink, rows) in [
                    ("New", c.error, &diff.fresh),
                    ("Fixed", c.ok, &diff.fixed),
                    ("Still there", c.warn, &diff.still),
                    ("Not checked this time", c.text_muted, &diff.unknown),
                ] {
                    if rows.is_empty() && title == "Not checked this time" {
                        continue;
                    }
                    text(
                        ui,
                        font_semibold(theme.text.dense),
                        ink,
                        format!("{title} \u{b7} {}", rows.len()),
                    );
                    for finding in rows {
                        text(
                            ui,
                            font_regular(theme.text.dense),
                            c.text_2,
                            format!(
                                "{} \u{b7} {} \u{b7} {}",
                                finding.part.label(),
                                finding.severity.label(),
                                clean(&finding.title, DETAIL_CAP)
                            ),
                        );
                    }
                }
            });
        crate::drive::mark::scroll_bars(ui, area.id);
    });
}

fn engine_choices(cx_engines: &[forge_core::ipc::EngineInfo]) -> Vec<EngineKind> {
    cx_engines
        .iter()
        .filter(|info| info.installed && info.acp.is_none())
        .map(|info| info.kind)
        .collect()
}

fn model_choices(
    engines: &[forge_core::ipc::EngineInfo],
    engine: EngineKind,
    current: Option<&str>,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    if let Some(info) = engines
        .iter()
        .find(|info| info.kind == engine && info.acp.is_none())
    {
        out.extend(
            info.models
                .iter()
                .map(|model| (model.id.as_str().to_owned(), clean(&model.name, NAME_CAP))),
        );
        if out.is_empty() {
            out.extend(info.model_choices.iter().filter_map(|choice| match choice {
                forge_core::agent::ModelChoice::Model { model } => {
                    Some((model.as_str().to_owned(), clean(model.as_str(), NAME_CAP)))
                }
                forge_core::agent::ModelChoice::Default
                | forge_core::agent::ModelChoice::Custom => None,
            }));
        }
    }
    if let Some(current) = current
        && !out.iter().any(|(id, _)| id == current)
    {
        out.insert(0, (current.to_owned(), clean(current, NAME_CAP)));
    }
    out
}

pub fn dialogs(
    ui: &mut Ui,
    state: &SeoState,
    theme: &Theme,
    engines: &[forge_core::ipc::EngineInfo],
) -> Vec<Do> {
    let mut todo = Vec::new();
    if state.screen != super::View::Deep {
        return todo;
    }
    let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
    if state.deep.pdf {
        super::dialogs::modal(ui, theme, "seo.deep.save.box", |ui| {
            head(ui, theme, "Save report");
            text(
                ui,
                font_regular(theme.text.dense),
                theme.colors.text_2,
                SAVE_NOTE,
            );
            ui.horizontal(|ui| {
                if Btn::new("seo.deep.save.cancel", "Cancel").clicked(ui, theme) {
                    todo.push(Do::Deep(DeepDo::Cancel));
                }
                if Btn::new("seo.deep.save.confirm", "Save web page")
                    .primary()
                    .protected()
                    .clicked(ui, theme)
                {
                    todo.push(Do::Deep(DeepDo::SavePage));
                }
            });
        });
    } else if let (Some(confirm), Some(view), Some(row)) =
        (&state.deep.confirm, &state.deep.view, state.current())
    {
        super::dialogs::modal(ui, theme, "seo.deep.confirm.box", |ui| {
            confirm_box(ui, theme, confirm, view, row, engines, &mut todo);
        });
    } else {
        return todo;
    }
    if escape {
        todo.push(Do::Deep(DeepDo::Cancel));
    }
    todo
}

fn confirm_box(
    ui: &mut Ui,
    theme: &Theme,
    confirm: &Confirm,
    view: &DeepView,
    row: &SiteRow,
    engines: &[forge_core::ipc::EngineInfo],
    todo: &mut Vec<Do>,
) {
    head(ui, theme, "Run a deep audit?");
    text(
        ui,
        font_regular(theme.text.dense),
        theme.colors.text_2,
        format!(
            "Up to eight specialists read {} on your plan. They only read.",
            clean(host_of(&row.origin), URL_CAP)
        ),
    );
    let engine = confirm.engine.unwrap_or(view.plan.engine);
    let current = confirm.model.clone().or_else(|| {
        (engine == view.plan.engine)
            .then(|| view.plan.model.clone())
            .flatten()
    });
    let kinds = engine_choices(engines);
    ui.horizontal_wrapped(|ui| {
        let choices: Vec<Choice> = kinds
            .iter()
            .map(|kind| Choice::new(engine_row_name(*kind), engine_row_name(*kind)))
            .collect();
        let at = kinds.iter().position(|kind| *kind == engine).unwrap_or(0);
        if !choices.is_empty()
            && let Some(index) = Dropdown::new("seo.deep.engine", &choices, at)
                .protected()
                .show(ui, theme)
            && let Some(kind) = kinds.get(index)
        {
            todo.push(Do::Deep(DeepDo::Engine(*kind)));
        }
        let models = model_choices(engines, engine, current.as_deref());
        if models.is_empty() {
            note(ui, theme, "the engine's own default model");
        } else {
            let choices: Vec<Choice> = models
                .iter()
                .map(|(id, name)| Choice::new(id, name))
                .collect();
            let at = models
                .iter()
                .position(|(id, _)| Some(id) == current.as_ref())
                .unwrap_or(0);
            if let Some(index) = Dropdown::new("seo.deep.model", &choices, at)
                .protected()
                .show(ui, theme)
                && let Some((id, _)) = models.get(index)
            {
                todo.push(Do::Deep(DeepDo::Model(id.clone())));
            }
        }
    });
    note(
        ui,
        theme,
        view.plan.last_tokens.map_or_else(
            || NO_FIGURE.to_owned(),
            |tokens| {
                format!(
                    "The last deep audit of this site used {} tokens.",
                    thousands(tokens)
                )
            },
        ),
    );
    if view.plan.project.is_some() && !view.plan.pack_on {
        note(ui, theme, PACK_NOTE);
    }
    let off = if view.plan.project.is_none() {
        Some(NEEDS_PROJECT)
    } else if kinds.is_empty() && !engines.is_empty() {
        Some("no engine is installed; add one in Settings")
    } else {
        None
    };
    if let Some(reason) = off {
        note(ui, theme, reason);
    }
    ui.horizontal(|ui| {
        if Btn::new("seo.deep.confirm.cancel", "Cancel").clicked(ui, theme) {
            todo.push(Do::Deep(DeepDo::Cancel));
        }
        if Btn::new("seo.deep.confirm.start", "Start deep audit")
            .primary()
            .protected()
            .action(SEO_DEEP_RUN)
            .off(off)
            .clicked(ui, theme)
        {
            todo.push(Do::Deep(DeepDo::Start));
        }
    });
}
