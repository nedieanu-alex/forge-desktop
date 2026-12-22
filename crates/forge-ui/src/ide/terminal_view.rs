//! Stateful terminal panes. The daemon owns PTYs; this view owns VT models and input.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use egui::{
    Align2, Color32, CornerRadius, Event, FontId, Key, Pos2, Rect, Sense, Stroke, Ui, vec2,
};
use forge_core::ProjectId;
use forge_core::ipc_term::{
    TermExit, TermId, TermInfo, TermKind, TermSize as WireTermSize, TermSpec,
};
use forge_term::{
    self, Key as TermKey, Modifiers as TermModifiers, TermColor, TermModel,
    TermSize as CellTermSize, key_to_bytes, paste_to_bytes,
};

use crate::agent::{AgentPort, PortCommandId, PortEvent, PortOperation, PortOutcome};
use crate::drive::AgentControl;
use crate::ide::dev::{self, DevButtonState, DevPromptAction};
use crate::theme::{Theme, font_medium, font_regular};

const SCROLLBACK_LINES: usize = 5_000;
const MAX_CELL_DIMENSION: u16 = 500;
const MIN_TAB_LABEL_WIDTH: f32 = 40.0;
const STRIP_SCROLL_TRIES: u8 = 4;

#[derive(Clone, Debug)]
struct TerminalProject {
    id: ProjectId,
    root: PathBuf,
}

#[derive(Clone, Debug)]
enum TerminalLink {
    Opening,
    Subscribing {
        remote: TermId,
        exit: Option<TermExit>,
    },
    Attached {
        remote: TermId,
        next_seq: u64,
    },
    Exited {
        remote: TermId,
        exit: TermExit,
    },
    Failed {
        message: String,
    },
}

impl TerminalLink {
    fn remote(&self) -> Option<TermId> {
        match self {
            TerminalLink::Opening | TerminalLink::Failed { .. } => None,
            TerminalLink::Subscribing { remote, .. }
            | TerminalLink::Attached { remote, .. }
            | TerminalLink::Exited { remote, .. } => Some(*remote),
        }
    }

    fn accepts_input(&self) -> Option<TermId> {
        match self {
            TerminalLink::Attached { remote, .. } => Some(*remote),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CellPoint {
    row: usize,
    col: usize,
}

struct TerminalTab {
    title: String,
    kind: TermKind,
    command: Option<String>,
    link: TerminalLink,
    model: TermModel,
    cell_size: CellTermSize,
    selection_anchor: Option<CellPoint>,
    selection_end: Option<CellPoint>,
    rechecked: bool,
}

impl TerminalTab {
    fn new(
        title: String,
        kind: TermKind,
        command: Option<String>,
        cell_size: CellTermSize,
    ) -> Self {
        Self {
            title,
            kind,
            command,
            link: TerminalLink::Opening,
            model: TermModel::new(cell_size, SCROLLBACK_LINES),
            cell_size,
            selection_anchor: None,
            selection_end: None,
            rechecked: false,
        }
    }

    fn remote(&self) -> Option<TermId> {
        self.link.remote()
    }

    fn live_remote(&self) -> Option<TermId> {
        self.link.accepts_input()
    }

    fn agent_key(&self, index: usize) -> String {
        match self.remote() {
            Some(remote) => remote.0.to_string(),
            None => format!("pending{index}"),
        }
    }

    fn row_chars(&self, row: usize) -> Vec<char> {
        self.model
            .visible_rows()
            .get(row)
            .map(|row| row.runs.iter().flat_map(|run| run.text.chars()).collect())
            .unwrap_or_default()
    }

    fn selection_text(&self) -> Option<String> {
        let anchor = self.selection_anchor?;
        let end = self.selection_end?;
        if anchor == end {
            return None;
        }
        let (start, end) = if (end.row, end.col) < (anchor.row, anchor.col) {
            (end, anchor)
        } else {
            (anchor, end)
        };
        let rows = self.model.visible_rows();
        let plain = rows
            .iter()
            .map(|row| {
                row.runs
                    .iter()
                    .map(|run| run.text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>();
        let mut out = String::new();
        for row in start.row..=end.row.min(plain.len().saturating_sub(1)) {
            let Some(text) = plain.get(row) else { break };
            let chars = text.chars().collect::<Vec<_>>();
            let from = if row == start.row { start.col } else { 0 };
            let to = if row == end.row { end.col } else { chars.len() };
            for ch in chars
                .iter()
                .take(to.min(chars.len()))
                .skip(from.min(chars.len()))
            {
                out.push(*ch);
            }
            if row != end.row {
                out.push('\n');
            }
        }
        (!out.is_empty()).then_some(out)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DevStatus {
    #[default]
    Idle,
    Starting,
    Running,
    Exited,
    Failed,
}

impl DevStatus {
    fn button(self) -> DevButtonState {
        match self {
            DevStatus::Idle => DevButtonState::Idle,
            DevStatus::Starting => DevButtonState::Starting,
            DevStatus::Running => DevButtonState::Running,
            DevStatus::Exited => DevButtonState::Exited,
            DevStatus::Failed => DevButtonState::Failed,
        }
    }
}

struct DevServer {
    status: DevStatus,
    prompt_open: bool,
    prompt_input: String,
}

impl Default for DevServer {
    fn default() -> Self {
        Self {
            status: DevStatus::Idle,
            prompt_open: false,
            prompt_input: String::new(),
        }
    }
}

const TERMINAL_BODY_KEY: &str = "forge.terminal.body";

pub fn terminal_has_focus(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::unique(TERMINAL_BODY_KEY)))
        .is_some_and(|id| ctx.memory(|memory| memory.has_focus(id)))
}

pub struct TerminalView {
    tabs: Vec<TerminalTab>,
    active: usize,
    next_local: u64,
    project: Option<TerminalProject>,
    list_received: bool,
    pending_active: Option<(ProjectId, u64)>,
    pending_open: HashMap<PortCommandId, usize>,
    closed_while_opening: HashSet<PortCommandId>,
    pending_subscribe: HashMap<PortCommandId, TermId>,
    cell_size: CellTermSize,
    dev: DevServer,
    strip_seen: (usize, usize, u8),
}

impl Default for TerminalView {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalView {
    pub fn new() -> Self {
        Self {
            tabs: Vec::new(),
            active: 0,
            next_local: 0,
            project: None,
            list_received: false,
            pending_active: None,
            pending_open: HashMap::new(),
            closed_while_opening: HashSet::new(),
            pending_subscribe: HashMap::new(),
            cell_size: CellTermSize::new(80, 24),
            dev: DevServer::default(),
            strip_seen: (usize::MAX, 0, 0),
        }
    }

    pub fn active_remote(&self) -> Option<u64> {
        self.tabs
            .get(self.active)
            .and_then(TerminalTab::remote)
            .map(|id| id.0)
    }

    pub fn select_remote(&mut self, remote: u64) -> bool {
        match self.tab_index_for_remote(TermId(remote)) {
            Some(index) => {
                self.active = index;
                true
            }
            None => false,
        }
    }

    pub fn park_active(&self, project: ProjectId) -> Option<u64> {
        if self.project.as_ref().map(|item| item.id) == Some(project) {
            return self.active_remote();
        }
        self.pending_active
            .filter(|(id, _)| *id == project)
            .map(|(_, remote)| remote)
    }

    pub fn restore_active(&mut self, project: ProjectId, remote: Option<u64>) {
        self.pending_active = remote.map(|remote| (project, remote));
        if self.list_received && self.project.as_ref().map(|item| item.id) == Some(project) {
            self.apply_pending_active();
        }
    }

    fn apply_pending_active(&mut self) {
        if let Some((_, remote)) = self.pending_active.take()
            && let Some(index) = self.tab_index_for_remote(TermId(remote))
        {
            self.active = index;
        }
    }

    pub fn dev_button_state(&self) -> DevButtonState {
        self.dev.status.button()
    }

    pub fn dev_prompt_open(&self) -> bool {
        self.dev.prompt_open
    }

    pub fn show_dev_prompt(
        &mut self,
        ctx: &egui::Context,
        theme: &Theme,
        anchor: Rect,
    ) -> Option<Result<String, ()>> {
        if !self.dev.prompt_open {
            return None;
        }
        match dev::show_command_prompt(ctx, theme, anchor, &mut self.dev.prompt_input) {
            DevPromptAction::Editing => None,
            DevPromptAction::Run(command) => {
                self.dev.prompt_open = false;
                self.dev.prompt_input.clear();
                Some(Ok(command))
            }
            DevPromptAction::Cancel => {
                self.dev.prompt_open = false;
                Some(Err(()))
            }
        }
    }

    pub fn toggle_dev(&mut self, port: &mut dyn AgentPort) {
        match self.dev.status {
            DevStatus::Starting | DevStatus::Running => {
                if let Some(remote) = self
                    .tabs
                    .iter()
                    .find(|tab| tab.kind == TermKind::DevServer)
                    .and_then(TerminalTab::remote)
                {
                    port.term_close(remote);
                }
                self.dev.status = DevStatus::Idle;
            }
            DevStatus::Idle | DevStatus::Exited | DevStatus::Failed => {
                let Some(project) = self.project.clone() else {
                    return;
                };
                if let Some(command) = dev::detect_dev_command(&project.root) {
                    self.start_dev_command(command, port);
                } else {
                    self.dev.prompt_open = true;
                }
            }
        }
    }

    pub fn start_dev_command(&mut self, command: String, port: &mut dyn AgentPort) {
        if self.open_terminal(TermKind::DevServer, Some(command), port) {
            self.dev.status = DevStatus::Starting;
        } else {
            self.dev.status = DevStatus::Failed;
        }
    }

    /// Change the project. The first list reattaches terminals that survived a UI restart.
    pub fn sync_project(
        &mut self,
        project: Option<(ProjectId, PathBuf)>,
        port: &mut dyn AgentPort,
    ) {
        let changed = project.as_ref().map(|project| project.0)
            != self.project.as_ref().map(|project| project.id);
        if !changed {
            return;
        }
        self.tabs.clear();
        self.active = 0;
        self.pending_open.clear();
        self.pending_subscribe.clear();
        self.pending_active = self
            .pending_active
            .filter(|(id, _)| Some(*id) == project.as_ref().map(|item| item.0));
        self.list_received = false;
        self.dev.status = DevStatus::Idle;
        self.dev.prompt_open = false;
        self.project = project.map(|(id, root)| TerminalProject { id, root });
        if let Some(project) = &self.project {
            port.term_list(project.id);
        }
    }

    /// Apply one drained port event. Query responses produced while feeding output are written
    /// straight back to the PTY, which PowerShell and full-screen programs require.
    pub fn apply_port_event(&mut self, event: &PortEvent, port: &mut dyn AgentPort) {
        match event {
            PortEvent::Command {
                id,
                operation,
                result,
            } => self.apply_command(*id, *operation, result, port),
            PortEvent::TerminalData {
                terminal,
                seq,
                data,
            } => self.apply_terminal_data(*terminal, *seq, data, port),
            PortEvent::TerminalDropped { terminal } => {
                if self.tab_for_remote(*terminal).is_some() {
                    port.term_subscribe(*terminal);
                }
            }
            PortEvent::Daemon(event) if event.kind == "term.exited" => {
                self.apply_exit_event(&event.payload);
            }
            _ => {}
        }
    }

    pub fn send_key(&mut self, key: TermKey, modifiers: TermModifiers, port: &mut dyn AgentPort) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(remote) = tab.live_remote() else {
            return;
        };
        let bytes = key_to_bytes(key, modifiers, tab.model.modes());
        if !bytes.is_empty() {
            port.term_input(remote, bytes);
        }
    }

    pub fn send_paste(&mut self, text: &str, port: &mut dyn AgentPort) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(remote) = tab.live_remote() else {
            return;
        };
        let bytes = paste_to_bytes(text, tab.model.modes());
        if !bytes.is_empty() {
            port.term_input(remote, bytes);
        }
    }

    pub fn resize_active(&mut self, cols: u16, rows: u16, port: &mut dyn AgentPort) {
        let cols = cols.clamp(1, MAX_CELL_DIMENSION);
        let rows = rows.clamp(1, MAX_CELL_DIMENSION);
        let cell_size = CellTermSize::new(cols as usize, rows as usize);
        self.cell_size = cell_size;
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if tab.cell_size == cell_size {
            return;
        }
        tab.cell_size = cell_size;
        tab.model.resize(cell_size);
        if let Some(remote) = tab.live_remote() {
            port.term_resize(remote, WireTermSize { cols, rows });
        }
    }

    pub fn show_tab_strip(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        project_name: Option<&str>,
        room: f32,
        port: &mut dyn AgentPort,
    ) -> bool {
        let mut activate = None;
        let mut close = None;
        let mut plus = false;
        ui.spacing_mut().interact_size.y = theme.sizes.bottom_tab;
        let visuals = ui.visuals_mut();
        visuals.selection.bg_fill = theme.colors.surface;
        for widget in [&mut visuals.widgets.inactive, &mut visuals.widgets.hovered] {
            widget.corner_radius = egui::CornerRadius::same(theme.radii.r7);
            widget.bg_stroke = egui::Stroke::NONE;
        }
        visuals.widgets.active.corner_radius = egui::CornerRadius::same(theme.radii.r7);
        let meta = font_regular(theme.text.meta);
        let glyph =
            |ui: &Ui, text: &str| crate::theme::text_width(ui.painter(), text, meta.clone());
        let chrome = 2.0 * ui.spacing().button_padding.x + ui.spacing().item_spacing.x;
        let small = |ui: &Ui, text: &str| glyph(ui, text) + chrome;
        let others = small(ui, "+");
        let lead = theme.space.s12 + ui.spacing().item_spacing.x;
        let per_tab = (room - lead - others) / self.tabs.len().max(1) as f32;
        let label_room = (per_tab
            - glyph(ui, "×")
            - 4.0 * ui.spacing().button_padding.x
            - ui.spacing().item_spacing.x)
            .max(MIN_TAB_LABEL_WIDTH);
        let new_terminal = ui.add(
            egui::Button::new(
                egui::RichText::new("+")
                    .font(font_medium(theme.text.meta))
                    .color(theme.colors.text_muted),
            )
            .frame_when_inactive(false),
        );
        AgentControl::button("terminal.new", "New terminal")
            .action("terminal.open")
            .attach(ui, &new_terminal);
        if new_terminal.clicked() {
            plus = true;
        }
        let one_tab =
            lead + others + small(ui, "×") + MIN_TAB_LABEL_WIDTH + 2.0 * chrome + theme.space.s4;
        if room < one_tab {
            if plus {
                self.open_terminal(TermKind::Shell, None, port);
            }
            return plus;
        }
        let (seen_active, seen_len, seen_tries) = self.strip_seen;
        let tries = if (seen_active, seen_len) != (self.active, self.tabs.len()) {
            STRIP_SCROLL_TRIES
        } else {
            seen_tries
        };
        let mut pending = tries > 0;
        egui::ScrollArea::horizontal()
            .id_salt("terminal.tabs")
            .animated(false)
            .auto_shrink([true, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    self.show_tabs(
                        ui,
                        theme,
                        project_name,
                        label_room,
                        &mut pending,
                        &mut activate,
                        &mut close,
                    );
                });
            });
        pending &= !self.tabs.is_empty();
        let tries = if pending { tries - 1 } else { 0 };
        self.strip_seen = (self.active, self.tabs.len(), tries);
        if tries > 0 {
            ui.ctx().request_repaint();
        }
        if let Some(index) = activate {
            self.active = index.min(self.tabs.len().saturating_sub(1));
        }
        if let Some(index) = close {
            self.close_tab(index, port);
        }
        if plus {
            self.open_terminal(TermKind::Shell, None, port);
        }
        activate.is_some() || plus
    }

    #[allow(clippy::too_many_arguments)]
    fn show_tabs(
        &self,
        ui: &mut Ui,
        theme: &Theme,
        project_name: Option<&str>,
        label_room: f32,
        pending: &mut bool,
        activate: &mut Option<usize>,
        close: &mut Option<usize>,
    ) {
        for (index, tab) in self.tabs.iter().enumerate() {
            let label = if tab.title.is_empty() {
                format!("shell · {}", project_name.unwrap_or("project"))
            } else {
                tab.title.clone()
            };
            let active = index == self.active;
            let color = if active {
                theme.colors.text
            } else {
                theme.colors.text_muted
            };
            let key = tab.agent_key(index);
            let shown = crate::elide::one_line(
                ui.painter(),
                &label,
                font_regular(theme.text.meta),
                color,
                label_room,
            );
            let cut = shown.elided;
            let mut select = ui.selectable_label(active, shown);
            if cut {
                select = select.on_hover_text(&label);
            }
            AgentControl::tab(format!("terminal.tab:{key}"), &label)
                .selected(active)
                .attach(ui, &select);
            if select.clicked() {
                *activate = Some(index);
            }
            let close_button = ui.add(
                egui::Button::new(
                    egui::RichText::new("×")
                        .font(font_regular(theme.text.meta))
                        .color(theme.colors.text_muted),
                )
                .frame_when_inactive(false),
            );
            AgentControl::button(format!("terminal.close:{key}"), format!("Close {label}"))
                .action("terminal.close")
                .attach(ui, &close_button);
            if active && *pending {
                let span = select.rect.union(close_button.rect);
                let view = ui.clip_rect();
                let inside = span.left() >= view.left() - 0.5 && span.right() <= view.right() + 0.5;
                if inside || span.width() > view.width() || !view.is_positive() {
                    *pending = false;
                } else {
                    close_button.scroll_to_me(None);
                }
            }
            if close_button.clicked() {
                *close = Some(index);
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui, theme: &Theme, rect: Rect, port: &mut dyn AgentPort) {
        let c = theme.colors;
        ui.painter().rect_filled(rect, CornerRadius::ZERO, c.panel);
        if self.tabs.is_empty() {
            centered_line(ui, theme, rect, "Starting shell…");
            return;
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        let font = FontId::monospace(theme.text.terminal);
        let line_height = theme.text.terminal_line;
        let char_width = ui
            .painter()
            .layout_no_wrap("0".to_owned(), font.clone(), c.text)
            .size()
            .x
            .max(1.0);
        let text_rect = rect.shrink2(vec2(theme.space.s12, theme.space.s8));
        let cols = (text_rect.width() / char_width).floor().max(1.0) as u16;
        let rows = (text_rect.height() / line_height).floor().max(1.0) as u16;
        self.resize_active(cols, rows, port);

        let response = ui.interact(
            rect,
            ui.scope_id().with("terminal-body"),
            Sense::click_and_drag(),
        );
        let active_key = self
            .tabs
            .get(self.active)
            .map(|tab| tab.agent_key(self.active))
            .unwrap_or_default();
        AgentControl::text_input(format!("terminal.view:{active_key}"), "Terminal")
            .attach(ui, &response);
        ui.ctx()
            .data_mut(|data| data.insert_temp(egui::Id::unique(TERMINAL_BODY_KEY), response.id));
        if (response.clicked() || response.drag_started()) && !response.has_focus() {
            response.request_focus();
            // egui only accepts the Tab/arrow lock one frame after focus lands; run that frame
            // now, or a Tab pressed right after the click moves focus out of the terminal.
            ui.ctx().request_repaint();
        }
        self.handle_terminal_input(ui, &response, text_rect, char_width, line_height, port);
        self.paint_active(
            ui,
            theme,
            text_rect,
            char_width,
            line_height,
            &response,
            port,
        );
    }

    /// not from a second process stream.
    pub fn dev_output_lines(&self) -> Vec<String> {
        let Some(tab) = self.tabs.iter().find(|tab| tab.kind == TermKind::DevServer) else {
            return Vec::new();
        };
        let mut rows = tab.model.scrollback_rows();
        rows.extend(tab.model.visible_rows());
        rows.iter()
            .map(|row| {
                row.runs
                    .iter()
                    .map(|run| run.text.as_str())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .filter(|line| !line.is_empty())
            .collect()
    }

    fn apply_command(
        &mut self,
        id: PortCommandId,
        operation: PortOperation,
        result: &Result<PortOutcome, String>,
        port: &mut dyn AgentPort,
    ) {
        match (operation, result) {
            (PortOperation::TermOpen, Ok(PortOutcome::TerminalOpened { terminal })) => {
                if self.closed_while_opening.remove(&id) {
                    port.term_close(terminal.id);
                    return;
                }
                let Some(index) = self.pending_open.remove(&id) else {
                    return;
                };
                let project_name = self.project_name();
                let Some(tab) = self.tabs.get_mut(index) else {
                    return;
                };
                tab.title = tab_title(terminal, project_name.as_deref());
                tab.link = TerminalLink::Subscribing {
                    remote: terminal.id,
                    exit: terminal.exit.clone(),
                };
                let command = port.term_subscribe(terminal.id);
                self.pending_subscribe.insert(command, terminal.id);
                if terminal.kind == TermKind::DevServer {
                    self.dev.status = if terminal.exit.is_some() {
                        DevStatus::Exited
                    } else {
                        DevStatus::Running
                    };
                }
            }
            (PortOperation::TermOpen, Err(message)) => {
                if let Some(index) = self.pending_open.remove(&id)
                    && let Some(tab) = self.tabs.get_mut(index)
                {
                    let dev_tab = tab.kind == TermKind::DevServer;
                    tab.link = TerminalLink::Failed {
                        message: message.clone(),
                    };
                    if dev_tab {
                        self.dev.status = DevStatus::Failed;
                    }
                }
            }
            (PortOperation::TermList, Ok(PortOutcome::TerminalsListed { project, terminals })) => {
                if self.project.as_ref().map(|item| item.id) != Some(*project) {
                    return;
                }
                self.list_received = true;
                for terminal in terminals {
                    self.attach_listed(terminal.clone(), port);
                }
                self.apply_pending_active();
                if self.tabs.is_empty() && self.pending_open.is_empty() {
                    self.open_terminal(TermKind::Shell, None, port);
                }
            }
            (
                PortOperation::TermSubscribe,
                Ok(PortOutcome::TerminalSubscribed {
                    terminal,
                    next_seq,
                    data,
                }),
            ) => {
                if self.pending_subscribe.remove(&id) != Some(*terminal)
                    && self.tab_for_remote(*terminal).is_none()
                {
                    return;
                }
                self.attach_snapshot(*terminal, *next_seq, data, port);
            }
            (
                PortOperation::TermSnapshot,
                Ok(PortOutcome::TerminalSnapshot {
                    terminal,
                    next_seq,
                    data,
                }),
            ) => {
                self.attach_snapshot(*terminal, *next_seq, data, port);
            }
            (PortOperation::TermSubscribe, Err(message))
            | (PortOperation::TermSnapshot, Err(message)) => {
                let terminal = self.pending_subscribe.remove(&id);
                if let Some(index) = terminal.and_then(|remote| self.tab_index_for_remote(remote)) {
                    self.tabs[index].link = TerminalLink::Failed {
                        message: message.clone(),
                    };
                }
            }
            (PortOperation::TermInput | PortOperation::TermResize, Err(_)) => {
                if let Some(tab) = self.tabs.get_mut(self.active)
                    && let Some(remote) = tab.live_remote()
                    && !std::mem::replace(&mut tab.rechecked, true)
                {
                    let command = port.term_subscribe(remote);
                    self.pending_subscribe.insert(command, remote);
                }
            }
            _ => {}
        }
    }

    fn attach_listed(&mut self, terminal: TermInfo, port: &mut dyn AgentPort) {
        if self.tab_for_remote(terminal.id).is_some() {
            return;
        }
        self.next_local += 1;
        let mut tab = TerminalTab::new(
            tab_title(&terminal, self.project_name().as_deref()),
            terminal.kind,
            None,
            self.cell_size,
        );
        tab.link = TerminalLink::Subscribing {
            remote: terminal.id,
            exit: terminal.exit.clone(),
        };
        self.tabs.push(tab);
        if self.tabs.len() == 1 {
            self.active = 0;
        }
        let command = port.term_subscribe(terminal.id);
        self.pending_subscribe.insert(command, terminal.id);
        if terminal.kind == TermKind::DevServer {
            self.dev.status = if terminal.exit.is_some() {
                DevStatus::Exited
            } else {
                DevStatus::Running
            };
        }
    }

    fn attach_snapshot(
        &mut self,
        remote: TermId,
        next_seq: u64,
        data: &[u8],
        port: &mut dyn AgentPort,
    ) {
        let Some(index) = self.tab_index_for_remote(remote) else {
            return;
        };
        let exit = match &self.tabs[index].link {
            TerminalLink::Subscribing { exit, .. } => exit.clone(),
            _ => None,
        };
        let size = self.tabs[index].cell_size;
        self.tabs[index].model = TermModel::new(size, SCROLLBACK_LINES);
        self.tabs[index].model.feed(data);
        let replies = self.tabs[index].model.take_pty_writes();
        for reply in replies {
            port.term_input(remote, reply);
        }
        self.tabs[index].link = if let Some(exit) = exit {
            TerminalLink::Exited { remote, exit }
        } else {
            TerminalLink::Attached { remote, next_seq }
        };
    }

    fn apply_terminal_data(
        &mut self,
        remote: TermId,
        seq: u64,
        data: &[u8],
        port: &mut dyn AgentPort,
    ) {
        let Some(index) = self.tab_index_for_remote(remote) else {
            return;
        };
        let next_seq = match &self.tabs[index].link {
            TerminalLink::Attached { next_seq, .. } => *next_seq,
            _ => return,
        };
        if seq > next_seq {
            let command = port.term_subscribe(remote);
            self.pending_subscribe.insert(command, remote);
            return;
        }
        let overlap = next_seq.saturating_sub(seq) as usize;
        if overlap >= data.len() {
            return;
        }
        let fresh = &data[overlap..];
        self.tabs[index].rechecked = false;
        self.tabs[index].model.feed(fresh);
        let replies = self.tabs[index].model.take_pty_writes();
        for reply in replies {
            port.term_input(remote, reply);
        }
        let end = seq.saturating_add(data.len() as u64);
        self.tabs[index].link = TerminalLink::Attached {
            remote,
            next_seq: end,
        };
    }

    fn apply_exit_event(&mut self, payload: &serde_json::Value) {
        let Some(terminal) = payload
            .get("terminal")
            .and_then(serde_json::Value::as_u64)
            .map(TermId)
        else {
            return;
        };
        let Some(exit_value) = payload.get("exit").cloned() else {
            return;
        };
        let Ok(exit) = serde_json::from_value::<TermExit>(exit_value) else {
            return;
        };
        let Some(index) = self.tab_index_for_remote(terminal) else {
            return;
        };
        let kind = self.tabs[index].kind;
        self.tabs[index].link = TerminalLink::Exited {
            remote: terminal,
            exit,
        };
        if kind == TermKind::DevServer {
            self.dev.status = DevStatus::Exited;
        }
    }

    fn open_terminal(
        &mut self,
        kind: TermKind,
        command: Option<String>,
        port: &mut dyn AgentPort,
    ) -> bool {
        let Some(project) = self.project.clone() else {
            return false;
        };
        let size = WireTermSize {
            cols: (self.cell_size.cols as u16).clamp(1, MAX_CELL_DIMENSION),
            rows: (self.cell_size.rows as u16).clamp(1, MAX_CELL_DIMENSION),
        };
        let spec = TermSpec {
            project: project.id,
            cwd: project.root,
            kind,
            size,
            command: command.clone(),
            opened_by: None,
        };
        let command_id = port.term_open(spec);
        self.next_local += 1;
        let title = match kind {
            TermKind::Shell => format!("shell · {}", project_name_from_root(&self.project)),
            TermKind::DevServer => format!("dev · {}", project_name_from_root(&self.project)),
            TermKind::Task => format!("task · {}", project_name_from_root(&self.project)),
        };
        let tab = TerminalTab::new(title, kind, command, self.cell_size);
        self.tabs.push(tab);
        let index = self.tabs.len() - 1;
        self.active = index;
        self.pending_open.insert(command_id, index);
        true
    }

    fn close_tab(&mut self, index: usize, port: &mut dyn AgentPort) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let kind = tab.kind;
        if let Some(remote) = tab.remote() {
            port.term_close(remote);
        }
        self.forget_tab(index);
        if kind == TermKind::DevServer {
            self.dev.status = DevStatus::Idle;
        }
    }

    fn restart_active(&mut self, port: &mut dyn AgentPort) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let kind = tab.kind;
        let command = tab.command.clone();
        let old_remote = tab.remote();
        if let Some(remote) = old_remote {
            port.term_close(remote);
        }
        self.forget_tab(self.active);
        self.open_terminal(kind, command, port);
    }

    /// Remove a tab, keep the same terminal active, and re-point opens still in flight; an
    /// open for the removed tab closes its terminal when it arrives.
    fn forget_tab(&mut self, index: usize) {
        self.tabs.remove(index);
        if self.active > index {
            self.active -= 1;
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        let mut orphaned = Vec::new();
        for (command, tab) in &mut self.pending_open {
            match (*tab).cmp(&index) {
                std::cmp::Ordering::Equal => orphaned.push(*command),
                std::cmp::Ordering::Greater => *tab -= 1,
                std::cmp::Ordering::Less => {}
            }
        }
        for command in orphaned {
            self.pending_open.remove(&command);
            self.closed_while_opening.insert(command);
        }
    }

    fn tab_for_remote(&self, remote: TermId) -> Option<&TerminalTab> {
        self.tabs.iter().find(|tab| tab.remote() == Some(remote))
    }

    fn tab_index_for_remote(&self, remote: TermId) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.remote() == Some(remote))
    }

    fn project_name(&self) -> Option<String> {
        self.project
            .as_ref()
            .map(|project| project_name_from_path(&project.root).to_owned())
    }

    fn handle_terminal_input(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        text_rect: Rect,
        char_width: f32,
        line_height: f32,
        port: &mut dyn AgentPort,
    ) {
        if response.hovered() {
            let scroll = ui.input(|input| input.smooth_scroll_delta.y);
            if scroll.abs() > 0.1
                && let Some(tab) = self.tabs.get_mut(self.active)
            {
                tab.model
                    .scroll_display_lines((scroll / line_height).round() as i32);
            }
        }
        if let Some(pos) = response.interact_pointer_pos()
            && text_rect.contains(pos)
        {
            let point = CellPoint {
                row: ((pos.y - text_rect.top()) / line_height).floor().max(0.0) as usize,
                col: ((pos.x - text_rect.left()) / char_width).floor().max(0.0) as usize,
            };
            if response.drag_started()
                && let Some(tab) = self.tabs.get_mut(self.active)
            {
                tab.selection_anchor = Some(point);
                tab.selection_end = Some(point);
            } else if response.dragged()
                && let Some(tab) = self.tabs.get_mut(self.active)
                && tab.selection_anchor.is_some()
            {
                tab.selection_end = Some(point);
            }
        }
        if response.drag_stopped()
            && let Some(tab) = self.tabs.get_mut(self.active)
            && tab.selection_anchor == tab.selection_end
        {
            tab.selection_anchor = None;
            tab.selection_end = None;
        }
        // Clicks select like a real terminal: one click clears (Shift extends), a double click
        // takes the word, a triple click the line.
        let clicked = response.clicked() || response.double_clicked() || response.triple_clicked();
        if clicked
            && let Some(pos) = response.interact_pointer_pos()
            && let Some(tab) = self.tabs.get_mut(self.active)
        {
            let point = CellPoint {
                row: ((pos.y - text_rect.top()) / line_height).floor().max(0.0) as usize,
                col: ((pos.x - text_rect.left()) / char_width).floor().max(0.0) as usize,
            };
            let shift = ui.input(|input| input.modifiers.shift);
            let chars = tab.row_chars(point.row);
            let selection = click_selection(
                tab.selection_anchor,
                point,
                &chars,
                ClickCount::from_response(response),
                shift,
            );
            (tab.selection_anchor, tab.selection_end) = selection;
        }
        if !response.has_focus() {
            return;
        }
        // Tab, arrows and Escape belong to the shell while the terminal has focus; without this
        // egui moves focus to the next widget and the terminal stops receiving keys.
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
        let events = ui.input(|input| input.events.clone());
        for event in events {
            match event {
                Event::Text(text) => {
                    if !ui.input(|input| input.modifiers.ctrl || input.modifiers.command) {
                        for ch in text.chars() {
                            self.send_key(TermKey::Char(ch), TermModifiers::default(), port);
                        }
                    }
                }
                Event::Paste(text) => self.send_paste(&text, port),
                Event::Copy => {
                    if let Some(text) = self
                        .tabs
                        .get(self.active)
                        .and_then(TerminalTab::selection_text)
                    {
                        ui.ctx().copy_text(text);
                    }
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    // Ctrl+C copies a selection (and clears it, as Windows Terminal does);
                    // with nothing selected it goes to the shell as an interrupt.
                    if key == Key::C
                        && modifiers.ctrl
                        && let Some(tab) = self.tabs.get_mut(self.active)
                        && let Some(text) = tab.selection_text()
                    {
                        ui.ctx().copy_text(text);
                        tab.selection_anchor = None;
                        tab.selection_end = None;
                        continue;
                    }
                    if let Some(term_key) = egui_key(key) {
                        if matches!(term_key, TermKey::Char(_)) && !modifiers.ctrl && !modifiers.alt
                        {
                            continue;
                        }
                        self.send_key(
                            term_key,
                            TermModifiers {
                                ctrl: modifiers.ctrl,
                                alt: modifiers.alt,
                                shift: modifiers.shift,
                            },
                            port,
                        );
                    }
                }
                _ => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_active(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        rect: Rect,
        char_width: f32,
        line_height: f32,
        response: &egui::Response,
        port: &mut dyn AgentPort,
    ) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let font = FontId::monospace(theme.text.terminal);
        let snapshot = tab.model.snapshot();
        if snapshot.cursor.visible && tab.model.display_offset() == 0 {
            let x = rect.left() + snapshot.cursor.col as f32 * char_width;
            let y = rect.top() + snapshot.cursor.row as f32 * line_height;
            ui.painter().rect_filled(
                Rect::from_min_size(Pos2::new(x, y), vec2(char_width.max(2.0), line_height)),
                CornerRadius::ZERO,
                theme.colors.selected,
            );
            ui.painter().rect_stroke(
                Rect::from_min_size(Pos2::new(x, y), vec2(char_width.max(2.0), line_height)),
                CornerRadius::ZERO,
                Stroke::new(1.0, theme.colors.text_muted),
                egui::StrokeKind::Inside,
            );
        }
        paint_rows(
            ui,
            theme,
            rect,
            char_width,
            line_height,
            &font,
            tab,
            &snapshot.rows,
        );
        let empty = snapshot
            .rows
            .iter()
            .all(|row| row.runs.iter().all(|run| run.text.trim().is_empty()));
        let key = tab.agent_key(self.active);
        let mut restart = false;
        match &tab.link {
            TerminalLink::Opening if empty => {
                centered_line(ui, theme, rect, "Starting shell…");
            }
            TerminalLink::Subscribing { .. } if empty => {
                centered_line(ui, theme, rect, "Restoring terminal…");
            }
            TerminalLink::Failed { message } => {
                centered_line(ui, theme, rect, message);
            }
            TerminalLink::Exited { exit, .. } => {
                let label = match exit.code {
                    Some(code) => format!("Process exited with code {code}"),
                    None => "Process exited".to_owned(),
                };
                if paint_exit_row(ui, theme, rect, &label, &format!("terminal.restart:{key}")) {
                    restart = true;
                }
            }
            _ => {}
        }
        if tab.model.display_offset() > 0 {
            let pill = Rect::from_min_size(
                Pos2::new(
                    rect.right() - 72.0,
                    rect.bottom() - line_height - theme.space.s4,
                ),
                vec2(58.0, line_height),
            );
            let pill_response =
                ui.interact(pill, ui.scope_id().with("terminal-latest"), Sense::click());
            AgentControl::button(format!("terminal.latest:{key}"), "Latest output")
                .attach(ui, &pill_response);
            ui.painter().rect(
                pill,
                CornerRadius::same(theme.radii.r8),
                theme.colors.surface_2,
                Stroke::new(1.0, theme.colors.border_strong),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                pill.center(),
                Align2::CENTER_CENTER,
                "↓ Latest",
                font_regular(theme.text.meta),
                theme.colors.text_muted,
            );
            if pill_response.clicked() {
                tab.model.scroll_to_bottom();
            }
        }
        // Right click copies a selection and clears it (Windows Terminal behaviour).
        if response.secondary_clicked() {
            if let Some(text) = tab.selection_text() {
                ui.ctx().copy_text(text);
            }
            tab.selection_anchor = None;
            tab.selection_end = None;
        }
        if restart {
            self.restart_active(port);
        }
    }
}

fn centered_line(ui: &mut Ui, theme: &Theme, rect: Rect, text: &str) {
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        font_regular(theme.text.small),
        theme.colors.text_muted,
    );
}

fn paint_exit_row(ui: &mut Ui, theme: &Theme, rect: Rect, label: &str, id: &str) -> bool {
    let row = Rect::from_min_size(
        Pos2::new(rect.left(), rect.bottom() - theme.sizes.button),
        vec2(rect.width(), theme.sizes.button),
    );
    ui.painter()
        .rect_filled(row, CornerRadius::ZERO, theme.colors.surface_2);
    ui.painter().text(
        Pos2::new(row.left() + theme.space.s8, row.center().y),
        Align2::LEFT_CENTER,
        label,
        font_regular(theme.text.small),
        theme.colors.text_muted,
    );
    let button = Rect::from_min_size(
        Pos2::new(row.right() - 74.0, row.top() + theme.space.s2),
        vec2(66.0, row.height() - theme.space.s4),
    );
    let button_response = ui.interact(
        button,
        ui.scope_id().with("terminal-restart"),
        Sense::click(),
    );
    AgentControl::button(id, "Restart").attach(ui, &button_response);
    ui.painter().rect(
        button,
        CornerRadius::same(theme.radii.r6),
        if button_response.hovered() {
            theme.colors.hover_strong
        } else {
            theme.colors.surface
        },
        Stroke::new(1.0, theme.colors.border_strong),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        button.center(),
        Align2::CENTER_CENTER,
        "Restart",
        font_regular(theme.text.meta),
        theme.colors.text,
    );
    button_response.clicked()
}

#[allow(clippy::too_many_arguments)]
fn paint_rows(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    char_width: f32,
    line_height: f32,
    font: &FontId,
    tab: &TerminalTab,
    rows: &[forge_term::Row],
) {
    let clip = ui.clip_rect();
    for (row_index, row) in rows.iter().enumerate() {
        let y = rect.top() + row_index as f32 * line_height;
        if y + line_height < clip.top() || y > clip.bottom() {
            continue;
        }
        let mut x = rect.left();
        let plain_len = row
            .runs
            .iter()
            .map(|run| run.text.chars().count())
            .sum::<usize>();
        if let Some((from, to)) = selected_columns(tab, row_index, plain_len) {
            ui.painter().rect_filled(
                Rect::from_min_size(
                    Pos2::new(x + from as f32 * char_width, y),
                    vec2(
                        (to.saturating_sub(from).max(1)) as f32 * char_width,
                        line_height,
                    ),
                ),
                CornerRadius::ZERO,
                theme.colors.selected,
            );
        }
        for run in &row.runs {
            let cells = crate::cells::text_cells(&run.text);
            let width = cells as f32 * char_width;
            let fg = run_color(theme, run.style.fg, true, run.style.dim);
            let bg = run_color(theme, run.style.bg, false, run.style.dim);
            if run.style.bg != Some(TermColor::DefaultBackground) {
                ui.painter().rect_filled(
                    Rect::from_min_size(Pos2::new(x, y), vec2(width, line_height)),
                    CornerRadius::ZERO,
                    bg,
                );
            }
            if !run.style.hidden {
                crate::cells::CellText {
                    painter: ui.painter(),
                    font,
                    cell: char_width,
                }
                .paint(Pos2::new(x, y), &run.text, fg);
            }
            if run.style.underline {
                ui.painter()
                    .hline(x..=(x + width), y + line_height - 2.0, Stroke::new(1.0, fg));
            }
            if run.style.strikeout {
                ui.painter()
                    .hline(x..=(x + width), y + line_height / 2.0, Stroke::new(1.0, fg));
            }
            x += width;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClickCount {
    Single,
    Double,
    Triple,
}

impl ClickCount {
    fn from_response(response: &egui::Response) -> Self {
        if response.triple_clicked() {
            ClickCount::Triple
        } else if response.double_clicked() {
            ClickCount::Double
        } else {
            ClickCount::Single
        }
    }
}

/// Characters that end a word for double-click selection (VS Code's terminal set), so paths
/// such as `C:\src\main.rs` select whole.
const WORD_SEPARATORS: &str = " ()[]{}',\"`|<>;";

/// The word around `col` as `[start, end)`; a separator or empty cell selects just itself.
pub fn word_bounds(chars: &[char], col: usize) -> (usize, usize) {
    let is_word = |c: &char| !WORD_SEPARATORS.contains(*c) && !c.is_whitespace();
    if col >= chars.len() || !is_word(&chars[col]) {
        return (col, col + 1);
    }
    let start = chars[..col]
        .iter()
        .rposition(|c| !is_word(c))
        .map_or(0, |i| i + 1);
    let end = chars[col..]
        .iter()
        .position(|c| !is_word(c))
        .map_or(chars.len(), |i| col + i);
    (start, end)
}

/// The selection after a click as `(anchor, end)`: a single click clears it (or extends it with
/// Shift), a double click takes the word, a triple click the whole row.
fn click_selection(
    anchor: Option<CellPoint>,
    point: CellPoint,
    row_chars: &[char],
    count: ClickCount,
    shift: bool,
) -> (Option<CellPoint>, Option<CellPoint>) {
    match count {
        ClickCount::Triple => (
            Some(CellPoint {
                row: point.row,
                col: 0,
            }),
            Some(CellPoint {
                row: point.row,
                col: row_chars.len().max(1),
            }),
        ),
        ClickCount::Double => {
            let (start, end) = word_bounds(row_chars, point.col);
            (
                Some(CellPoint {
                    row: point.row,
                    col: start,
                }),
                Some(CellPoint {
                    row: point.row,
                    col: end,
                }),
            )
        }
        ClickCount::Single if shift && anchor.is_some() => (anchor, Some(point)),
        ClickCount::Single => (None, None),
    }
}

fn selected_columns(tab: &TerminalTab, row: usize, len: usize) -> Option<(usize, usize)> {
    let anchor = tab.selection_anchor?;
    let end = tab.selection_end?;
    if anchor == end {
        return None;
    }
    let (start, end) = if (end.row, end.col) < (anchor.row, anchor.col) {
        (end, anchor)
    } else {
        (anchor, end)
    };
    if row < start.row || row > end.row {
        return None;
    }
    let from = if row == start.row { start.col } else { 0 };
    let to = if row == end.row { end.col } else { len };
    (to > from).then_some((from.min(len), to.min(len)))
}

fn run_color(theme: &Theme, color: Option<TermColor>, foreground: bool, dim: bool) -> Color32 {
    theme.terminal_color(color, foreground, dim)
}

fn egui_key(key: Key) -> Option<TermKey> {
    Some(match key {
        Key::Enter => TermKey::Enter,
        Key::Backspace => TermKey::Backspace,
        Key::Tab => TermKey::Tab,
        Key::Escape => TermKey::Escape,
        Key::ArrowUp => TermKey::Up,
        Key::ArrowDown => TermKey::Down,
        Key::ArrowRight => TermKey::Right,
        Key::ArrowLeft => TermKey::Left,
        Key::Home => TermKey::Home,
        Key::End => TermKey::End,
        Key::PageUp => TermKey::PageUp,
        Key::PageDown => TermKey::PageDown,
        Key::Delete => TermKey::Delete,
        Key::Insert => TermKey::Insert,
        Key::F1 => TermKey::F(1),
        Key::F2 => TermKey::F(2),
        Key::F3 => TermKey::F(3),
        Key::F4 => TermKey::F(4),
        Key::F5 => TermKey::F(5),
        Key::F6 => TermKey::F(6),
        Key::F7 => TermKey::F(7),
        Key::F8 => TermKey::F(8),
        Key::F9 => TermKey::F(9),
        Key::F10 => TermKey::F(10),
        Key::F11 => TermKey::F(11),
        Key::F12 => TermKey::F(12),
        Key::A => TermKey::Char('a'),
        Key::B => TermKey::Char('b'),
        Key::C => TermKey::Char('c'),
        Key::D => TermKey::Char('d'),
        Key::E => TermKey::Char('e'),
        Key::F => TermKey::Char('f'),
        Key::G => TermKey::Char('g'),
        Key::H => TermKey::Char('h'),
        Key::I => TermKey::Char('i'),
        Key::J => TermKey::Char('j'),
        Key::K => TermKey::Char('k'),
        Key::L => TermKey::Char('l'),
        Key::M => TermKey::Char('m'),
        Key::N => TermKey::Char('n'),
        Key::O => TermKey::Char('o'),
        Key::P => TermKey::Char('p'),
        Key::Q => TermKey::Char('q'),
        Key::R => TermKey::Char('r'),
        Key::S => TermKey::Char('s'),
        Key::T => TermKey::Char('t'),
        Key::U => TermKey::Char('u'),
        Key::V => TermKey::Char('v'),
        Key::W => TermKey::Char('w'),
        Key::X => TermKey::Char('x'),
        Key::Y => TermKey::Char('y'),
        Key::Z => TermKey::Char('z'),
        _ => return None,
    })
}

fn tab_title(terminal: &TermInfo, project: Option<&str>) -> String {
    let shell = terminal
        .shell
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "shell".to_owned());
    let kind = match terminal.kind {
        TermKind::Shell => shell.as_str(),
        TermKind::DevServer => "dev",
        TermKind::Task => "task",
    };
    format!("{} · {}", kind, project.unwrap_or("project"))
}

fn project_name_from_path(root: &std::path::Path) -> &str {
    root.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("project")
}

fn project_name_from_root(project: &Option<TerminalProject>) -> &str {
    project
        .as_ref()
        .map(|project| project_name_from_path(&project.root))
        .unwrap_or("project")
}
