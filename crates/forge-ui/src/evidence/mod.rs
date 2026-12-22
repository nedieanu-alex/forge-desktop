use std::collections::{HashMap, HashSet};

use egui::{Align, Layout, Rect, Sense, Ui, UiBuilder, pos2};
use forge_core::ipc_evidence::{
    CapturePart, EvidenceCall, EvidenceRefusal, FindingId, FindingKind, FindingStatus, InstallTool,
    InvestigationId, InvestigationRow, InvestigationView, ItemRef, ReadinessView, RunState,
    TargetKind,
};
use forge_core::surface::evidence::{
    EVIDENCE_CAPTURE_FINISHED, EVIDENCE_FINDING_CHANGED, EVIDENCE_REA_FINISHED,
};
use forge_core::{Event, ProjectId, SessionId};

use crate::agent::port::PortConnection;
use crate::agent::{AgentPort, PortCommandId, PortEvent};
use crate::drive::mark::VIEW_ONLY_CLASS;
use crate::kit::{Block, gap};
use crate::settings::Cx;
use crate::shell::{Toast, ToastTone};
use crate::theme::Theme;
use crate::workspace::ParkedEvidence;

pub mod detail;
pub mod dialogs;
pub mod list;
pub mod rea;
mod run;
pub mod sample;

pub const RELOAD_GAP: f64 = 0.25;
pub const ITEM_CAP: usize = 16_384;
pub const TEXT_CAP: usize = 600;
pub const ERROR_CAP: usize = 300;
pub const NOTE_CAP: usize = 1_200;
pub const VIEW_NOTE: &str =
    "findings, captures, notes and runs are listed here; read them with evidence.investigation";
pub const INVESTIGATIONS: &str = "Investigations";
pub const TARGET_LABEL: &str = "Target \u{2014} URL, app, .exe, .apk, folder";
pub const TARGET_HINT: &str = "https://\u{2026} or a path";
pub const CREATE_AND_RUN: &str = "Create and run";
pub const RUN_AGAIN: &str = "Run again";
pub const OPEN_SESSION: &str = "Open session";
pub const BUILD_SELECTED: &str = "Build selected";
pub const BUILD_NOTE: &str = "the brief maps measured values to your own design tokens";
pub const MEASURED_TITLE: &str = "Measured on the page";
pub const MEASURED_NOTE: &str = "computed styles, most used first";
pub const REA_BLURB: &str = "Reverse-engineers what the agent browser can't reach: binaries, Electron apps, APKs, WASM. Every result is saved here with its evidence and limits.";
pub const REA_CHIP: &str = "MCP \u{b7} pinned version";
pub const READY_TITLE: &str = "Ready on this PC";
pub const CHECK_AGAIN: &str = "Check again";
pub const INSTALL_MISSING: &str = "Install missing\u{2026}";
pub const SAVED_RESULTS: &str = "Saved REA results";
pub const PRIVACY: &str = "Kept outside your repo \u{2014} captures can hold personal data. Export a finding to docs to keep it in git.";
pub const NO_PROJECT: &str = "Open a project to see its evidence";
pub const NO_INVESTIGATIONS: &str = "No investigations yet";
pub const NO_INVESTIGATIONS_BODY: &str =
    "Paste a URL, or choose an app, .exe, .apk or folder, then press Create and run.";
pub const SAMPLE_NOTE: &str = "Sample data \u{2014} nothing on this screen is real";
pub const NO_FINDINGS: &str = "No findings yet. An agent files them as it reads the evidence.";
pub const NO_CAPTURES: &str = "No captures yet";
pub const NO_NOTES: &str = "No notes yet";
pub const NO_RUNS: &str = "Nothing has run yet";
pub const NO_RESULTS: &str = "No REA results yet";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Findings,
    Captures,
    Notes,
    Runs,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Tab::Findings, Tab::Captures, Tab::Notes, Tab::Runs];

    pub fn slug(self) -> &'static str {
        match self {
            Tab::Findings => "findings",
            Tab::Captures => "captures",
            Tab::Notes => "notes",
            Tab::Runs => "runs",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Tab::Findings => "Findings",
            Tab::Captures => "Captures",
            Tab::Notes => "Notes",
            Tab::Runs => "Runs",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusMenu {
    pub finding: FindingId,
    pub from: FindingStatus,
    pub dismissing: bool,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindingForm {
    pub kind: FindingKind,
    pub title: String,
    pub what: String,
    pub cites: Vec<ItemRef>,
}

impl Default for FindingForm {
    fn default() -> Self {
        FindingForm {
            kind: FindingKind::Ui,
            title: String::new(),
            what: String::new(),
            cites: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanView {
    pub version: String,
    pub url: String,
    pub size: u64,
    pub dest: std::path::PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallForm {
    pub tool: InstallTool,
    pub dest: String,
    pub c_confirmed: bool,
    pub plan: Option<PlanView>,
    pub installing: bool,
    pub error: Option<String>,
    pub focused: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocateForm {
    pub open: bool,
    pub paths: Vec<(&'static str, String)>,
    pub focused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemView {
    pub item: ItemRef,
    pub part: CapturePart,
    pub text: String,
    pub more: Option<u32>,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Pending {
    List,
    Show(InvestigationId),
    Readiness,
    Create { run: bool },
    Card,
    Status(FindingId),
    Note,
    FindingAdd,
    Export(FindingId),
    Brief,
    Delete(InvestigationId),
    Install,
    Locate(&'static str),
    Item(ItemRef, CapturePart, bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    Select(InvestigationId),
    FocusTarget,
    CreateAndRun,
    RunAgain,
    OpenSession(SessionId),
    Tab(Tab),
    Check(FindingId),
    OpenMenu(FindingId),
    CloseMenu,
    Move(FindingId, FindingStatus),
    StartDismiss,
    Export(FindingId),
    BuildSelected,
    NoteAdd,
    NewFindingOpen,
    NewFindingCancel,
    FileFinding,
    OpenItem(ItemRef),
    Part(CapturePart),
    MoreItem,
    CloseItem,
    DeleteAsk,
    DeleteCancel,
    DeleteConfirm,
    CheckReady,
    InstallOpen,
    InstallTool(InstallTool),
    InstallGo,
    InstallCancel,
    LocateOpen,
    LocateClose,
    LocateSave(&'static str),
    Retry,
}

#[derive(Default)]
pub struct EvidenceState {
    pub project: Option<ProjectId>,
    pub sample: bool,
    pub loaded: bool,
    pub investigations: Vec<InvestigationRow>,
    pub open: Option<InvestigationId>,
    pub view: Option<InvestigationView>,
    pub tab: Tab,
    pub target: String,
    pub checked: HashSet<FindingId>,
    pub readiness: Option<ReadinessView>,
    pub readiness_error: Option<String>,
    pub error: Option<String>,
    pub note_input: String,
    pub menu: Option<StatusMenu>,
    pub form: Option<FindingForm>,
    pub confirm_delete: Option<InvestigationId>,
    pub install: Option<InstallForm>,
    pub locate: LocateForm,
    pub item: Option<ItemView>,
    pub beside: HashMap<String, String>,
    pub focus_target: bool,
    pub heights: HashMap<String, f32>,
    pub(crate) pending_card: Option<InvestigationRow>,
    pub(crate) pending: Vec<(PortCommandId, Pending)>,
    started: bool,
    dirty_list: bool,
    dirty_view: bool,
    dirty_ready: bool,
    fresh_ready: bool,
    last_load: f64,
    notice: Option<Toast>,
    pending_restore: Option<(ProjectId, ParkedEvidence)>,
}

pub fn cap(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('\u{2026}');
    out
}

pub fn kind_label(kind: TargetKind) -> &'static str {
    match kind {
        TargetKind::Web => "web",
        TargetKind::Electron => "electron",
        TargetKind::Binary => "binary",
        TargetKind::Android => "android",
        TargetKind::Wasm => "wasm",
        TargetKind::Folder => "folder",
    }
}

pub fn valid_next(from: FindingStatus) -> &'static [FindingStatus] {
    match from {
        FindingStatus::New => &[FindingStatus::Planned, FindingStatus::Dismissed],
        FindingStatus::Planned => &[
            FindingStatus::Built,
            FindingStatus::Dismissed,
            FindingStatus::New,
        ],
        FindingStatus::Built => &[FindingStatus::Planned],
        FindingStatus::Dismissed => &[FindingStatus::New],
    }
}

pub fn state_label(state: RunState) -> &'static str {
    match state {
        RunState::Idle => "idle",
        RunState::Running => "running",
        RunState::Finished => "finished",
        RunState::Failed => "failed",
        RunState::Cancelled => "cancelled",
    }
}

pub fn row_meta(row: &InvestigationRow) -> String {
    if row.kind == TargetKind::Web {
        return format!(
            "{} captures \u{b7} {} findings \u{b7} {}",
            row.captures,
            row.findings,
            state_label(row.state)
        );
    }
    if row.results == 0 && row.state == RunState::Idle {
        return "REA \u{b7} not run".to_owned();
    }
    format!(
        "REA \u{b7} {} results \u{b7} {}",
        row.results,
        state_label(row.state)
    )
}

pub fn refusal_text(refusal: &EvidenceRefusal) -> String {
    match refusal {
        EvidenceRefusal::NotFound { what, valid } if valid.is_empty() => {
            format!("{what} was not found")
        }
        EvidenceRefusal::NotFound { what, valid } => {
            format!("{what} was not found; valid: {}", valid.join(", "))
        }
        EvidenceRefusal::BadTarget { why } => {
            format!(
                "Not a usable target: {why}. Give https://\u{2026} or a path inside the project"
            )
        }
        EvidenceRefusal::Outside { path } => {
            format!("{path} is outside this project and was refused")
        }
        EvidenceRefusal::WrongKind { kind, use_instead } => format!(
            "This investigation is {} {}; use {use_instead}",
            article(kind_label(*kind)),
            kind_label(*kind)
        ),
        EvidenceRefusal::Busy { run } => format!("Run {} is still running", run.0),
        EvidenceRefusal::NotReady { missing } => format!(
            "REA is not ready: {} missing. Install them from the panel on the right",
            missing
                .iter()
                .map(|tool| tool.as_str())
                .collect::<Vec<_>>()
                .join(" and ")
        ),
        EvidenceRefusal::NoWindow => {
            "The agent browser needs Forge's window; open Forge, then run again".to_owned()
        }
        EvidenceRefusal::BrowserOff => {
            "The agent browser is off for this project; turn it on in the browser panel".to_owned()
        }
        EvidenceRefusal::BadMove { from, valid } => format!(
            "A {from} finding can only go to: {}",
            valid
                .iter()
                .map(|status| status.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        EvidenceRefusal::Invalid { field, why } => format!("{field}: {why}"),
        EvidenceRefusal::Unavailable { reason } => reason.clone(),
    }
}

fn article(word: &str) -> &'static str {
    if word.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    }
}

pub fn investigate_brief(row: &InvestigationRow) -> String {
    let how = if row.kind == TargetKind::Web {
        "Run evidence.capture.run and wait for evidence.capture.finished"
    } else {
        "Check forge_read(\"evidence.readiness\"), then run evidence.rea.run"
    };
    cap(
        &format!(
            "Investigate evidence investigation {id} (\"{name}\", {kind}).\nTarget: {target}\nRead it with forge_read(\"evidence.investigation\", {{\"investigation\": {id}}}). {how}. Then file findings with evidence.finding.add, citing the captures, results and notes you used.",
            id = row.id.0,
            name = row.name,
            kind = kind_label(row.kind),
            target = row.target,
        ),
        3_900,
    )
}

impl EvidenceState {
    pub fn on_port_event(&mut self, event: &PortEvent) {
        match event {
            PortEvent::Command { id, result, .. } => self.apply(*id, result),
            PortEvent::Daemon(daemon) => self.on_event(daemon),
            PortEvent::Connection(PortConnection::Connected { .. }) => self.reconnected(),
            PortEvent::Connection(_)
            | PortEvent::TerminalData { .. }
            | PortEvent::TerminalDropped { .. } => {}
        }
    }

    pub fn reconnected(&mut self) {
        self.pending.clear();
        self.dirty_list = true;
        self.dirty_view = true;
        self.dirty_ready = true;
    }

    pub fn load_sample(&mut self) {
        self.sample = true;
        self.loaded = true;
        self.investigations = sample::rows();
        self.open = self.investigations.first().map(|row| row.id);
        self.view = Some(sample::view());
        self.readiness = Some(sample::readiness());
        self.checked = self
            .view
            .iter()
            .flat_map(|view| view.findings.iter())
            .take(2)
            .map(|finding| finding.id)
            .collect();
    }

    pub fn pending_delete(&self) -> bool {
        self.waiting(|kind| matches!(kind, Pending::Delete(_)))
    }

    pub fn pending_locate(&self) -> bool {
        self.waiting(|kind| matches!(kind, Pending::Locate(_)))
    }

    pub fn current(&self) -> Option<&InvestigationRow> {
        let open = self.open?;
        self.investigations.iter().find(|row| row.id == open)
    }

    pub fn selected_findings(&self) -> Vec<FindingId> {
        self.view
            .iter()
            .flat_map(|view| view.findings.iter())
            .filter(|finding| self.checked.contains(&finding.id))
            .map(|finding| finding.id)
            .collect()
    }

    pub fn rea_ready(&self) -> bool {
        use forge_core::ipc_evidence::{Ready, ReadyTool};
        self.readiness.as_ref().is_some_and(|view| {
            [ReadyTool::Rea, ReadyTool::Node].iter().all(|tool| {
                view.rows
                    .iter()
                    .any(|row| row.tool == *tool && row.state == Ready::Found)
            })
        })
    }

    pub fn missing_install(&self) -> Option<InstallTool> {
        use forge_core::ipc_evidence::{Ready, ReadyTool};
        let view = self.readiness.as_ref()?;
        let missing = |tool: ReadyTool| {
            view.rows
                .iter()
                .any(|row| row.tool == tool && row.state == Ready::Missing)
        };
        if missing(ReadyTool::Node) {
            Some(InstallTool::Node)
        } else if missing(ReadyTool::Rea) {
            Some(InstallTool::Rea)
        } else {
            None
        }
    }

    fn set_project(&mut self, project: Option<ProjectId>) {
        if self.project == project {
            return;
        }
        let sample = self.sample;
        if sample {
            return;
        }
        let toast = self.notice.take();
        let pending = self.pending_restore.take();
        *self = EvidenceState {
            project,
            notice: toast,
            ..EvidenceState::default()
        };
        if let Some((id, parked)) = pending
            && Some(id) == project
        {
            self.apply_parked(&parked);
        }
    }

    pub fn park_project(&mut self, project: ProjectId) -> Option<ParkedEvidence> {
        let parked = self.project_state(project);
        if self
            .pending_restore
            .as_ref()
            .is_some_and(|(id, _)| *id == project)
        {
            self.pending_restore = None;
        }
        if self.project == Some(project) {
            let toast = self.notice.take();
            *self = EvidenceState {
                notice: toast,
                ..EvidenceState::default()
            };
        }
        parked.filter(|parked| !parked.is_default())
    }

    pub fn state_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (self.open, self.tab as u8, &self.target, &self.note_input).hash(&mut hasher);
        hasher.finish()
    }

    pub fn project_state(&self, project: ProjectId) -> Option<ParkedEvidence> {
        if self.sample {
            return None;
        }
        let parked = if self.project == Some(project) {
            Some(ParkedEvidence {
                open: self.open.map(|id| id.0),
                tab: self.tab as u8,
                target: self.target.clone(),
                note_input: self.note_input.clone(),
            })
        } else {
            self.pending_restore
                .as_ref()
                .filter(|(id, _)| *id == project)
                .map(|(_, parked)| parked.clone())
        };
        parked.filter(|parked| !parked.is_default())
    }

    pub fn queue_restore(&mut self, project: ProjectId, parked: ParkedEvidence) {
        if self.sample {
            return;
        }
        if self.project == Some(project) {
            self.apply_parked(&parked);
        } else {
            self.pending_restore = Some((project, parked));
        }
    }

    fn apply_parked(&mut self, parked: &ParkedEvidence) {
        if let Some(open) = parked.open {
            self.select(InvestigationId(open));
        }
        self.tab = match parked.tab {
            1 => Tab::Captures,
            2 => Tab::Notes,
            3 => Tab::Runs,
            _ => Tab::Findings,
        };
        self.target.clone_from(&parked.target);
        self.note_input.clone_from(&parked.note_input);
    }

    pub(crate) fn toast(&mut self, tone: ToastTone, title: &str, sub: impl Into<String>) {
        self.notice = Some(Toast {
            tone,
            title: title.to_owned(),
            sub: sub.into(),
            undo: None,
        });
    }

    pub(crate) fn set_notice(&mut self, toast: Toast) {
        self.notice = Some(toast);
    }

    fn on_event(&mut self, event: &Event) {
        let touches_open = || {
            event
                .payload
                .get("investigation")
                .and_then(serde_json::Value::as_i64)
                .is_none_or(|id| Some(InvestigationId(id)) == self.open)
        };
        match event.kind.as_str() {
            EVIDENCE_CAPTURE_FINISHED | EVIDENCE_REA_FINISHED => {
                self.dirty_list = true;
                if touches_open() {
                    self.dirty_view = true;
                }
            }
            EVIDENCE_FINDING_CHANGED => {
                self.dirty_list = true;
                if touches_open() {
                    self.dirty_view = true;
                }
            }
            _ => {}
        }
    }

    pub(crate) fn mark_list_dirty(&mut self) {
        self.dirty_list = true;
    }

    pub(crate) fn mark_view_dirty(&mut self) {
        self.dirty_view = true;
    }

    pub(crate) fn ready_held(&self) -> (bool, bool) {
        (self.dirty_ready, self.fresh_ready)
    }

    pub(crate) fn mark_ready_dirty(&mut self, fresh: bool) {
        self.dirty_ready = true;
        self.fresh_ready |= fresh;
    }

    pub(crate) fn drive(&mut self, now_f: f64, port: &mut dyn AgentPort, cx: &Cx<'_>) {
        if self.sample {
            return;
        }
        let Some(project) = cx.project else {
            return;
        };
        if !self.started {
            self.started = true;
            self.dirty_list = true;
            self.dirty_ready = true;
            self.last_load = now_f - RELOAD_GAP;
        }
        if let Some(row) = self.pending_card.take() {
            self.start_card(port, cx, project, &row);
        }
        if self.dirty_list
            && now_f - self.last_load >= RELOAD_GAP
            && !self.waiting(|kind| matches!(kind, Pending::List))
        {
            self.dirty_list = false;
            self.last_load = now_f;
            self.issue(port, EvidenceCall::List { project }, Pending::List);
        }
        if self.dirty_view
            && let Some(open) = self.open
            && !self.waiting(|kind| matches!(kind, Pending::Show(_)))
        {
            self.dirty_view = false;
            self.issue(
                port,
                EvidenceCall::Show {
                    project,
                    investigation: open,
                },
                Pending::Show(open),
            );
        }
        if self.dirty_ready && !self.waiting(|kind| matches!(kind, Pending::Readiness)) {
            self.dirty_ready = false;
            let fresh = std::mem::take(&mut self.fresh_ready);
            self.issue(
                port,
                EvidenceCall::Readiness {
                    project: Some(project),
                    fresh,
                },
                Pending::Readiness,
            );
        }
    }

    pub(crate) fn issue(&mut self, port: &mut dyn AgentPort, call: EvidenceCall, kind: Pending) {
        let id = port.evidence(call);
        self.pending.push((id, kind));
    }

    pub(crate) fn waiting(&self, matcher: impl Fn(&Pending) -> bool) -> bool {
        self.pending.iter().any(|(_, kind)| matcher(kind))
    }

    pub fn select(&mut self, id: InvestigationId) {
        if self.open == Some(id) {
            return;
        }
        self.open = Some(id);
        self.view = None;
        self.checked.clear();
        self.menu = None;
        self.form = None;
        self.item = None;
        self.beside.clear();
        self.note_input.clear();
        self.dirty_view = true;
    }
}

pub fn show(ui: &mut Ui, state: &mut EvidenceState, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let now_f = ui.input(|input| input.time);
    state.set_project(cx.project);
    state.drive(now_f, port, cx);
    if let Some(toast) = state.notice.take() {
        *cx.toast = Some(toast);
    }

    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, 0.0, theme.colors.bg);
    let left_rect = Rect::from_min_max(
        full.min,
        pos2(full.left() + theme.sizes.explorer, full.bottom()),
    );
    let wide =
        full.width() >= theme.sizes.explorer + theme.sizes.browser_panel + theme.sizes.centre_min;
    let right_rect = if wide {
        Rect::from_min_max(
            pos2(full.right() - theme.sizes.browser_panel, full.top()),
            full.max,
        )
    } else {
        Rect::from_min_max(full.right_top(), full.max)
    };
    let centre = Rect::from_min_max(
        pos2(left_rect.right() + gap(&theme), full.top()),
        if wide {
            pos2(right_rect.left() - gap(&theme), full.bottom())
        } else {
            full.max
        },
    );

    let mut todo = Vec::new();
    Block::new(&theme)
        .pad(0.0)
        .salt("evidence_left_block")
        .show(ui, left_rect, |ui| {
            let mut left_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(left_rect)
                    .layout(Layout::top_down(Align::LEFT)),
            );
            left_ui.shrink_clip_rect(left_rect);
            todo.extend(list::show(&mut left_ui, state, &theme));
        });
    if wide {
        Block::new(&theme)
            .pad(0.0)
            .salt("evidence_right_block")
            .show(ui, right_rect, |ui| {
                let mut right_ui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(right_rect)
                        .layout(Layout::top_down(Align::LEFT)),
                );
                right_ui.shrink_clip_rect(right_rect);
                todo.extend(rea::show(&mut right_ui, state, &theme));
            });
    }
    Block::new(&theme)
        .pad(0.0)
        .salt("evidence_centre_block")
        .show(ui, centre, |ui| {
            todo.extend(show_centre(ui, state, &theme, centre));
        });
    todo.extend(dialogs::show(ui, state, &theme));
    for action in todo {
        state.run(port, cx, action);
    }
    ui.advance_cursor_after_rect(full);
}

fn show_centre(ui: &mut Ui, state: &mut EvidenceState, theme: &Theme, rect: Rect) -> Vec<Do> {
    let response = ui.interact(rect, ui.scope_id().with("evidence.view"), Sense::hover());
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_author_id("evidence.view");
        node.set_label("Evidence view");
        node.set_description(VIEW_NOTE);
        node.set_class_name(VIEW_ONLY_CLASS);
    });
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::LEFT)),
    );
    child.shrink_clip_rect(rect);
    detail::show(&mut child, state, theme)
}
