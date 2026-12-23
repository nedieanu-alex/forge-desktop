use std::collections::{HashMap, HashSet};
use std::time::Duration;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Id, LayerId, Order, Pos2, Rect, ScrollArea, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2,
};
use forge_core::ipc_m8::Column;
use forge_core::surface::approval::ApprovalId;
use forge_core::surface::planner::{
    DONE_KEPT_DAYS, PLANNER_CARD_CHANGED, PLANNER_CARD_DONE, PLANNER_CARD_MOVE,
    PLANNER_CARD_REMOVE, PLANNER_CARD_START, PLANNER_CARD_STOP, PLANNER_CARDS,
};
use forge_core::views_m8::{Ask, CardRow, CardsPage};
use forge_core::{Event, ProjectId, SessionId};

use super::card::{self, AskKind, Intent, Metrics, View};
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::drive::mark::AgentControl;
use crate::settings::Cx;
use crate::settings::kit::{interaction, section_font, state_fill};
use crate::shell::{Goto, Toast, ToastTone, ToastUndo};
use crate::theme::{Theme, font_medium, font_regular};

pub const ORDER: [Column; 5] = [
    Column::Queued,
    Column::Running,
    Column::NeedsYou,
    Column::Review,
    Column::Done,
];
pub const NAMES: [&str; 5] = ["Queued", "Running", "Needs you", "Review", "Done"];
pub const DONE_FOOTER: &str = "Cards leave 7 days after Done · ";
pub const SHOW_OLDER: &str = "Show\u{a0}older";
pub const HIDE_OLDER: &str = "Hide\u{a0}older";
pub const ALL_PROJECTS: &str = "All projects";
pub const NO_OLDER: &str = "No done cards are older than 7 days";
const RELOAD_GAP: f64 = 0.25;
const ALL_PROJECTS_EVERY: f64 = 4.0;
const BORDER: f32 = 1.0;
const COLUMN_MIN: f32 = 124.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    project: Option<ProjectId>,
    all: bool,
}

#[derive(Debug)]
struct Load {
    key: Key,
    older: bool,
    staging: Vec<CardRow>,
    hidden: u32,
    cursor: Option<String>,
    waiting: Option<PortCommandId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActKind {
    Move(SessionId),
    Done(SessionId),
    Start(SessionId),
    Stop(SessionId),
    Remove(SessionId),
}

#[derive(Clone, Copy, Debug)]
struct Drag {
    session: SessionId,
    project: ProjectId,
    from: Column,
    grab: Vec2,
    size: Vec2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Reorder,
    Done,
    Reopen,
}

#[derive(Clone, Copy, Debug)]
struct Landing {
    slot: usize,
    at: usize,
    kind: Kind,
}

#[derive(Clone, Debug)]
struct Notice {
    tone: ToastTone,
    title: String,
    sub: String,
    undo: Option<ToastUndo>,
}

#[derive(Debug, Default)]
pub struct State {
    pub selected: Option<SessionId>,
    pub all_projects: bool,
    pub older: bool,
    pub rev: u64,
    cols: [Vec<CardRow>; 5],
    older_cards: Vec<CardRow>,
    hidden_done: u32,
    key: Option<Key>,
    older_key: Option<Key>,
    load: Option<Load>,
    dirty: bool,
    last_load: f64,
    error: Option<String>,
    names: HashMap<ProjectId, String>,
    names_cmd: Option<PortCommandId>,
    names_asked: bool,
    names_stale: bool,
    acts: Vec<(PortCommandId, ActKind)>,
    drag: Option<Drag>,
    landing: Option<Landing>,
    notice: Option<Notice>,
    pending: Option<HashSet<ApprovalId>>,
}

pub fn slot(column: Column) -> usize {
    match column {
        Column::Queued => 0,
        Column::Running => 1,
        Column::NeedsYou => 2,
        Column::Review => 3,
        Column::Done => 4,
    }
}

impl State {
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn cards(&self, column: Column) -> &[CardRow] {
        &self.cols[slot(column)]
    }

    pub fn older_cards(&self) -> &[CardRow] {
        &self.older_cards
    }

    pub fn hidden_done(&self) -> u32 {
        self.hidden_done
    }

    pub fn loaded(&self) -> bool {
        self.key.is_some()
    }

    pub fn card(&self, session: SessionId) -> Option<&CardRow> {
        self.cols
            .iter()
            .flatten()
            .chain(self.older_cards.iter())
            .find(|card| card.session == session)
    }

    pub fn selected_card(&self) -> Option<&CardRow> {
        self.selected.and_then(|session| self.card(session))
    }

    pub fn project_name(&self, project: ProjectId) -> Option<&str> {
        self.names.get(&project).map(String::as_str)
    }

    pub fn select(&mut self, session: SessionId) {
        if self.selected != Some(session) {
            self.selected = Some(session);
            self.rev += 1;
        }
    }

    pub fn clear_selection(&mut self) {
        if self.selected.take().is_some() {
            self.rev += 1;
        }
    }

    pub fn has_error(&self) -> bool {
        self.error.is_some()
    }

    pub fn refresh(&mut self) {
        self.dirty = true;
    }

    pub fn pending_listed(&mut self, ids: impl Iterator<Item = ApprovalId>) {
        self.pending = Some(ids.collect());
    }

    pub fn reconnected(&mut self) {
        self.pending = None;
        self.load = None;
        self.dirty = true;
        self.names_cmd = None;
        self.names_stale = true;
    }

    pub fn pending_added(&mut self, id: ApprovalId) {
        if let Some(pending) = self.pending.as_mut() {
            pending.insert(id);
        }
    }

    pub fn pending_gone(&mut self, id: ApprovalId) {
        if let Some(pending) = self.pending.as_mut() {
            pending.remove(&id);
        }
    }

    pub fn pending_unknown(&self) -> bool {
        self.pending.is_none()
    }

    pub(crate) fn ask_kind(&self, ask: &Ask) -> Option<AskKind> {
        let pending = self.pending.as_ref()?;
        Some(if pending.contains(&ask.approval) {
            AskKind::Approval
        } else {
            AskKind::Plan
        })
    }

    fn shown(&self, slot: usize) -> impl Iterator<Item = &CardRow> {
        let older: &[CardRow] = if slot == 4 && self.older {
            &self.older_cards
        } else {
            &[]
        };
        self.cols[slot].iter().chain(older.iter())
    }

    fn position(&self, session: SessionId) -> Option<(usize, usize)> {
        self.cols.iter().enumerate().find_map(|(slot, cards)| {
            cards
                .iter()
                .position(|card| card.session == session)
                .map(|at| (slot, at))
        })
    }

    fn notify(&mut self, tone: ToastTone, title: &str, sub: String) {
        self.notice = Some(Notice {
            tone,
            title: title.to_owned(),
            sub,
            undo: None,
        });
    }
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    if state.names_cmd == Some(id) {
        state.names_cmd = None;
        if let Ok(PortOutcome::ProjectsListed { projects }) = result {
            for project in projects {
                state.names.insert(project.id, project.name.clone());
            }
        }
        return;
    }
    if let Some(at) = state.acts.iter().position(|(cmd, _)| *cmd == id) {
        let (_, kind) = state.acts.remove(at);
        settle_act(state, kind, result);
        return;
    }
    let Some(load) = state.load.as_mut() else {
        return;
    };
    if load.waiting != Some(id) {
        return;
    }
    load.waiting = None;
    match result {
        Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<CardsPage>(outcome) {
            Ok(page) => take_page(state, page),
            Err(message) => fail(state, message),
        },
        Ok(_) => fail(
            state,
            "the daemon answered the board read with something else".to_owned(),
        ),
        Err(message) => fail(state, message.clone()),
    }
}

fn settle_act(state: &mut State, kind: ActKind, result: &Result<PortOutcome, String>) {
    state.dirty = true;
    let title = match kind {
        ActKind::Move(_) => "Could not move the card",
        ActKind::Done(_) => "Could not mark the card done",
        ActKind::Start(_) => "Could not start the task",
        ActKind::Stop(_) => "Could not stop the task",
        ActKind::Remove(_) => "Could not take the card off the board",
    };
    match (result, kind) {
        (Err(message), _) => state.notify(ToastTone::Refused, title, message.clone()),
        (Ok(_), ActKind::Remove(session)) => {
            state.notice = Some(Notice {
                tone: ToastTone::Changed,
                title: "Card taken off the board".to_owned(),
                sub: "It keeps its session; Undo puts it back.".to_owned(),
                undo: Some(ToastUndo {
                    action: PLANNER_CARD_REMOVE.to_owned(),
                    input: serde_json::json!({"session": session.0, "restore": true}),
                }),
            });
        }
        (Ok(_), _) => {}
    }
}

fn take_page(state: &mut State, page: CardsPage) {
    let Some(load) = state.load.as_mut() else {
        return;
    };
    load.staging.extend(page.cards);
    load.hidden = page.hidden_done;
    load.cursor = page.cursor;
    if load.cursor.is_some() {
        return;
    }
    if let Some(done) = state.load.take() {
        commit(state, done);
    }
}

fn commit(state: &mut State, load: Load) {
    state.error = None;
    if load.older {
        let mut cards = load.staging;
        cards.sort_by_key(|card| card.rank);
        state.older_cards = cards;
        state.older_key = Some(load.key);
    } else {
        for cards in &mut state.cols {
            cards.clear();
        }
        for card in load.staging {
            state.cols[slot(card.column)].push(card);
        }
        for cards in &mut state.cols {
            cards.sort_by_key(|card| card.rank);
        }
        state.hidden_done = load.hidden;
        state.key = Some(load.key);
        let missing = state
            .cols
            .iter()
            .flatten()
            .any(|card| !state.names.contains_key(&card.project));
        state.names_stale = missing;
    }
    state.rev += 1;
}

fn fail(state: &mut State, message: String) {
    state.error = Some(message);
    if let Some(load) = state.load.take() {
        if load.older {
            state.older_key = Some(load.key);
        } else {
            state.key = Some(load.key);
        }
    }
}

pub fn event(state: &mut State, event: &Event) {
    if event.kind != PLANNER_CARD_CHANGED {
        return;
    }
    let payload = &event.payload;
    let number = |name: &str| payload.get(name).and_then(serde_json::Value::as_i64);
    let project = number("project").map(ProjectId);
    if let (Some(key), Some(project)) = (state.key, project)
        && !key.all
        && key.project.is_some_and(|mine| mine != project)
    {
        return;
    }
    state.dirty = true;
    let Some(session) = number("session").map(SessionId) else {
        return;
    };
    if payload
        .get("removed")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        forget(state, session);
        return;
    }
    let column = payload
        .get("column")
        .and_then(|value| serde_json::from_value::<Column>(value.clone()).ok());
    if let (Some(column), Some(rank)) = (column, number("rank")) {
        relocate(state, session, column, rank);
    }
}

fn forget(state: &mut State, session: SessionId) {
    for cards in &mut state.cols {
        cards.retain(|card| card.session != session);
    }
    state.older_cards.retain(|card| card.session != session);
    if state.selected == Some(session) {
        state.selected = None;
    }
    state.rev += 1;
}

fn relocate(state: &mut State, session: SessionId, column: Column, rank: i64) {
    let Some((from, at)) = state.position(session) else {
        return;
    };
    let to = slot(column);
    if from == to && state.cols[from][at].rank == rank {
        return;
    }
    let mut card = state.cols[from].remove(at);
    card.column = column;
    card.rank = rank;
    state.cols[to].push(card);
    state.cols[to].sort_by_key(|card| card.rank);
    state.rev += 1;
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let m = Metrics {
        all_projects: state.all_projects,
        ..Metrics::of(&theme)
    };
    drive(ui, state, port, cx);
    if let Some(notice) = state.notice.take() {
        *cx.toast = Some(Toast {
            tone: notice.tone,
            title: notice.title,
            sub: notice.sub,
            undo: notice.undo,
        });
    }
    let area = ui.available_rect_before_wrap();
    let need = board_width(&theme);
    let out = if area.width() >= need {
        let out = columns(ui, state, &theme, &m, area);
        ui.allocate_rect(area, Sense::hover());
        out
    } else {
        egui::ScrollArea::horizontal()
            .id_salt("planner.board")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let (content, _) =
                    ui.allocate_exact_size(vec2(need, area.height()), Sense::hover());
                columns(ui, state, &theme, &m, content)
            })
            .inner
    };
    state.landing = out.landing;
    for step in out.steps {
        execute(state, port, cx, step);
    }
    finish_drag(ui, state, port, cx);
}

pub fn board_width(theme: &Theme) -> f32 {
    COLUMN_MIN * 5.0 + crate::kit::gap(theme) * 4.0
}

fn drive(ui: &Ui, state: &mut State, port: &mut dyn AgentPort, cx: &Cx<'_>) {
    let now = ui.input(|input| input.time);
    if state.names_cmd.is_none() && (!state.names_asked || state.names_stale) {
        state.names_asked = true;
        state.names_stale = false;
        state.names_cmd = Some(port.list_projects());
    }
    if state.load.is_none() {
        let want = Key {
            project: cx.project,
            all: state.all_projects,
        };
        let stale = state.key != Some(want);
        let due = state.dirty && now - state.last_load >= RELOAD_GAP;
        let tick = want.all && now - state.last_load >= ALL_PROJECTS_EVERY;
        if stale || due || tick {
            state.dirty = false;
            state.last_load = now;
            state.load = Some(Load::new(want, false));
        } else if state.dirty {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(RELOAD_GAP));
        } else if state.older && state.older_key != Some(want) {
            state.load = Some(Load::new(want, true));
        } else if want.all {
            ui.ctx().request_repaint_after(Duration::from_secs_f64(
                (ALL_PROJECTS_EVERY - (now - state.last_load)).max(RELOAD_GAP),
            ));
        }
    }
    if let Some(load) = state.load.as_mut()
        && load.waiting.is_none()
    {
        let mut params = serde_json::json!({"all": load.key.all, "older": load.older});
        if let Some(project) = load.key.project {
            params["project"] = serde_json::json!(project.0);
        }
        if let Some(cursor) = &load.cursor {
            params["cursor"] = serde_json::json!(cursor);
        }
        load.waiting = Some(port.read(PLANNER_CARDS, params, cx.person));
    }
}

impl Load {
    fn new(key: Key, older: bool) -> Self {
        Load {
            key,
            older,
            staging: Vec::new(),
            hidden: 0,
            cursor: None,
            waiting: None,
        }
    }
}

fn text_width(ui: &Ui, text: &str, font: egui::FontId) -> f32 {
    crate::theme::text_width(ui.painter(), text, font)
}

pub fn all_projects(ui: &mut Ui, state: &mut State, theme: &Theme, row: Rect) -> Rect {
    let c = theme.colors;
    let font = font_regular(theme.text.dense);
    let label_width = text_width(ui, ALL_PROJECTS, font.clone());
    let chip = Rect::from_min_size(
        pos2(
            row.right() - label_width - 2.0 * theme.space.s12,
            row.center().y - theme.sizes.button / 2.0,
        ),
        vec2(label_width + 2.0 * theme.space.s12, theme.sizes.button),
    );
    let response = ui.interact(
        chip,
        ui.scope_id().with("planner.all_projects"),
        Sense::click(),
    );
    AgentControl::switch("planner.all_projects", ALL_PROJECTS)
        .selected(state.all_projects)
        .attach(ui, &response);
    if response.clicked() {
        state.all_projects = !state.all_projects;
    }
    let rest = if state.all_projects {
        c.selected
    } else {
        c.surface
    };
    let fill = state_fill(theme, Some(interaction(&response)), rest);
    let (stroke, ink) = if state.all_projects {
        (c.border_focus, c.text_strong)
    } else {
        (c.border_strong, c.text_2)
    };
    ui.painter().rect(
        chip,
        CornerRadius::same(theme.radii.r8),
        fill,
        Stroke::new(BORDER, stroke),
        StrokeKind::Inside,
    );
    ui.painter().text(
        chip.center(),
        Align2::CENTER_CENTER,
        ALL_PROJECTS,
        font,
        ink,
    );
    let _ = response.on_hover_cursor(CursorIcon::PointingHand);
    chip
}

pub fn load_error(ui: &mut Ui, state: &mut State, theme: &Theme, row: Rect) -> bool {
    let c = theme.colors;
    let Some(error) = &state.error else {
        return false;
    };
    let text = format!("Could not load the board: {error}");
    let retry_font = font_medium(theme.text.small);
    let retry_width = text_width(ui, "Retry", retry_font.clone()) + 2.0 * theme.space.s10;
    let retry = Rect::from_min_size(
        pos2(
            row.right() - retry_width,
            row.center().y - theme.sizes.small_btn / 2.0,
        ),
        vec2(retry_width, theme.sizes.small_btn),
    );
    let response = ui.interact(retry, ui.scope_id().with("planner.retry"), Sense::click());
    AgentControl::button("planner.retry", "Retry").attach(ui, &response);
    let painter = ui.painter();
    painter.rect(
        retry,
        CornerRadius::same(theme.radii.r7),
        state_fill(theme, Some(interaction(&response)), c.surface_2),
        Stroke::new(BORDER, c.border_strong),
        StrokeKind::Inside,
    );
    painter.text(
        retry.center(),
        Align2::CENTER_CENTER,
        "Retry",
        retry_font,
        c.text,
    );
    let room = (retry.left() - theme.space.s8 - row.left()).max(0.0);
    let mut job = LayoutJob::default();
    job.append(
        &text,
        0.0,
        TextFormat {
            font_id: font_regular(theme.text.small),
            color: c.error,
            ..Default::default()
        },
    );
    job.wrap = TextWrapping {
        max_width: room,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = painter.layout_job(job);
    let top = row.center().y - galley.size().y / 2.0;
    painter.galley(pos2(row.left(), top), galley, c.error);
    if response.clicked() {
        state.key = None;
        state.older_key = None;
        state.error = None;
    }
    true
}

enum Step {
    Select(SessionId),
    Open(SessionId),
    MarkDone(SessionId),
    Answer(SessionId),
    Start(SessionId),
    Stop(SessionId),
    Remove(SessionId),
    Drag(Drag),
    ToggleOlder,
}

#[derive(Default)]
struct Out {
    steps: Vec<Step>,
    landing: Option<Landing>,
}

struct Frame<'a> {
    theme: &'a Theme,
    m: &'a Metrics,
    state: &'a State,
    pointer: Option<Pos2>,
}

fn drop_kind(from: Column, to: Column) -> Option<Kind> {
    if from == to {
        Some(Kind::Reorder)
    } else if from == Column::Review && to == Column::Done {
        Some(Kind::Done)
    } else if from == Column::Done && to == Column::Review {
        Some(Kind::Reopen)
    } else {
        None
    }
}

fn columns(ui: &mut Ui, state: &State, theme: &Theme, m: &Metrics, area: Rect) -> Out {
    let gap = crate::kit::gap(theme);
    let width = (area.width() - gap * 4.0) / 5.0;
    let pointer = ui.input(|input| input.pointer.latest_pos());
    let frame = Frame {
        theme,
        m,
        state,
        pointer,
    };
    let mut out = Out::default();
    let note_width = width - 2.0 * theme.space.s10 - 2.0 * theme.space.s4;
    let foot = ORDER
        .iter()
        .filter_map(|column| footer_job(theme, *column, state.older, note_width))
        .map(|job| ui.painter().layout_job(job).size().y)
        .fold(0.0, f32::max)
        + theme.space.s6
        + BORDER;
    for (slot, column) in ORDER.iter().enumerate() {
        let rect = Rect::from_min_size(
            pos2(area.left() + slot as f32 * (width + gap), area.top()),
            vec2(width, area.height()),
        );
        paint_column(ui, &frame, (slot, *column), rect, foot, &mut out);
    }
    if let (Some(drag), Some(pointer)) = (state.drag, pointer)
        && let Some(card) = state.card(drag.session)
    {
        let layer = LayerId::new(Order::Tooltip, Id::unique("planner.ghost"));
        let painter = ui.ctx().layer_painter(layer);
        let rect = Rect::from_min_size(pointer - drag.grab, drag.size);
        card::paint_ghost(painter, theme, m, rect, card, &state.names);
        ui.ctx().request_repaint();
    }
    out
}

fn footer_job(theme: &Theme, column: Column, older: bool, width: f32) -> Option<LayoutJob> {
    let c = theme.colors;
    let font = font_regular(theme.text.micro);
    let plain = |text: &str, color: Color32, underline: bool| {
        let mut format = TextFormat {
            font_id: font.clone(),
            color,
            ..Default::default()
        };
        if underline {
            format.underline = Stroke::new(BORDER, color);
        }
        (text.to_owned(), format)
    };
    let sections: Vec<(String, TextFormat)> = match column {
        Column::Done => vec![
            plain(DONE_FOOTER, c.text_muted, false),
            plain(if older { HIDE_OLDER } else { SHOW_OLDER }, c.text_2, true),
        ],
        Column::Queued | Column::Running | Column::NeedsYou | Column::Review => return None,
    };
    let mut job = LayoutJob::default();
    for (text, format) in sections {
        job.append(&text, 0.0, format);
    }
    job.wrap = TextWrapping {
        max_width: width.max(0.0),
        max_rows: usize::MAX,
        break_anywhere: false,
        overflow_character: None,
    };
    Some(job)
}

fn paint_column(
    ui: &mut Ui,
    f: &Frame<'_>,
    (slot, column): (usize, Column),
    rect: Rect,
    foot: f32,
    out: &mut Out,
) {
    let theme = f.theme;
    let c = theme.colors;
    let s = theme.space;
    let tint = card::dot_colour(theme, column);
    let state = f.state;
    let hovering = f.pointer.is_some_and(|pointer| rect.contains(pointer));
    let valid = state
        .drag
        .and_then(|drag| drop_kind(drag.from, column).map(|kind| (drag, kind)))
        .filter(|_| hovering);
    let edge = if valid.is_some() {
        Stroke::new(BORDER, tint)
    } else {
        Stroke::NONE
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r12),
        c.panel,
        edge,
        StrokeKind::Inside,
    );

    let inner = rect.shrink(s.s10);
    let head_height = theme.text.base * theme.text.line + 2.0 * s.s2;
    let head = Rect::from_min_size(inner.min, vec2(inner.width(), head_height));
    let dot = theme.sizes.chip_dot_large;
    let shown = state.shown(slot).count();
    let painter = ui.painter();
    let mark = pos2(head.left() + s.s4 + dot / 2.0, head.center().y);
    match card::state_dot(column) {
        Some(state) => state.paint(painter, mark, theme),
        None => {
            painter.circle_filled(mark, dot / 2.0, tint);
        }
    }
    let count = painter.text(
        pos2(head.right() - s.s4, head.center().y),
        Align2::RIGHT_CENTER,
        shown.to_string(),
        font_regular(theme.text.button),
        c.text_muted,
    );
    let name_left = head.left() + s.s4 + dot + s.s8;
    crate::elide::paint_left(
        painter,
        pos2(name_left, head.center().y),
        NAMES[slot],
        section_font(theme),
        c.text,
        count.left() - s.s6 - name_left,
    );

    let older = state.older;
    let footer = footer_job(theme, column, older, inner.width() - 2.0 * s.s4)
        .map(|job| ui.painter().layout_job(job));
    let has_footer = footer.is_some();
    let footer_top = inner.bottom() - foot;
    if let Some(galley) = footer {
        let top = footer_top;
        let painter = ui.painter();
        painter.hline(
            inner.x_range(),
            top + BORDER / 2.0,
            Stroke::new(BORDER, c.border),
        );
        let origin = pos2(inner.left() + s.s4, top + BORDER + s.s6);
        if column == Column::Done {
            let end = galley.pos_from_cursor(galley.end());
            let label = if older { HIDE_OLDER } else { SHOW_OLDER };
            let link_width = text_width(ui, label, font_regular(theme.text.micro));
            let link = Rect::from_min_max(
                pos2(origin.x + end.max.x - link_width, origin.y + end.min.y),
                pos2(origin.x + end.max.x, origin.y + end.max.y),
            );
            let can = state.hidden_done > 0 || older;
            let response = ui.interact(
                link.expand(s.s2),
                ui.scope_id().with("planner.show_older"),
                Sense::click(),
            );
            let name = if older { "Hide older" } else { "Show older" };
            AgentControl::link("planner.show_older", name)
                .enabled(can, NO_OLDER)
                .attach(ui, &response);
            if can && response.clicked() {
                out.steps.push(Step::ToggleOlder);
            }
            if can && response.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                ui.painter().rect_filled(
                    link.expand(s.s2),
                    CornerRadius::same(theme.radii.r6),
                    c.hover,
                );
            }
            ui.painter().galley(origin, galley, c.text_muted);
        } else {
            ui.painter().galley(origin, galley, c.text_muted);
        }
    }

    let cards_rect = Rect::from_min_max(
        pos2(inner.left(), head.bottom() + s.s10),
        pos2(
            inner.right(),
            if has_footer {
                footer_top - s.s10
            } else {
                inner.bottom()
            },
        ),
    );
    if cards_rect.height() <= 0.0 {
        return;
    }
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(cards_rect)
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
    );
    child.shrink_clip_rect(cards_rect);
    cards(&mut child, f, slot, tint, valid.map(|(_, kind)| kind), out);
}

fn cards(
    ui: &mut Ui,
    f: &Frame<'_>,
    slot: usize,
    tint: Color32,
    landing_kind: Option<Kind>,
    out: &mut Out,
) {
    let theme = f.theme;
    let m = f.m;
    let state = f.state;
    let gap = theme.space.s8;
    let column = ScrollArea::vertical()
        .id_salt(("planner.column", slot))
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            let wide = ui.available_width();
            let mut total = 0.0;
            let mut count = 0usize;
            let ask = |card: &CardRow| card.ask.as_ref().and_then(|ask| state.ask_kind(ask));
            for card in state.shown(slot) {
                total += m.height(ui.painter(), theme, card, ask(card), wide);
                count += 1;
            }
            total += gap * count.saturating_sub(1) as f32;
            let (_, content) = ui.allocate_space(vec2(wide, total));
            let drag = state.drag;
            let cursor = f.pointer.map(|pointer| pointer.y - content.top());
            let mut at = 0usize;
            let mut line_y: Option<f32> = None;
            let mut y = 0.0;
            for card in state.shown(slot) {
                let height = m.height(ui.painter(), theme, card, ask(card), wide);
                let dragged = drag.is_some_and(|d| d.session == card.session);
                if let (Some(_), Some(cursor), false) = (landing_kind, cursor, dragged) {
                    if cursor > y + height / 2.0 {
                        at += 1;
                    } else if line_y.is_none() {
                        line_y = Some(y - gap / 2.0);
                    }
                }
                if y + height >= viewport.min.y && y <= viewport.max.y {
                    let rect = Rect::from_min_size(
                        pos2(content.left(), content.top() + y),
                        vec2(content.width(), height),
                    );
                    let view = View {
                        names: &state.names,
                        selected: state.selected == Some(card.session),
                        lifted: dragged,
                        ask: ask(card),
                    };
                    let shown = card::show(ui, theme, m, rect, card, &view);
                    if shown.body.hovered() && drag.is_none() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    match shown.intent {
                        Some(Intent::Select) => out.steps.push(Step::Select(card.session)),
                        Some(Intent::Open) => out.steps.push(Step::Open(card.session)),
                        Some(Intent::MarkDone) => out.steps.push(Step::MarkDone(card.session)),
                        Some(Intent::Review) => out.steps.push(Step::Select(card.session)),
                        Some(Intent::Answer) => out.steps.push(Step::Answer(card.session)),
                        Some(Intent::DragStart) => {
                            let origin = ui
                                .input(|input| input.pointer.press_origin())
                                .unwrap_or(rect.center());
                            out.steps.push(Step::Drag(Drag {
                                session: card.session,
                                project: card.project,
                                from: card.column,
                                grab: origin - rect.min,
                                size: rect.size(),
                            }));
                        }
                        None => {}
                    }
                    if let Some(step) = menu(&shown.body, card) {
                        out.steps.push(step);
                    }
                }
                y += height + gap;
            }
            if let Some(kind) = landing_kind {
                let at_y = line_y.unwrap_or(y - gap / 2.0);
                let top = content.top() + at_y;
                ui.painter()
                    .hline(content.x_range(), top, Stroke::new(theme.space.s2, tint));
                out.landing = Some(Landing { slot, at, kind });
            }
        });
    crate::drive::mark::scroll_bars(ui, column.id);
}

fn menu(body: &egui::Response, card: &CardRow) -> Option<Step> {
    let mut choice = None;
    body.context_menu(|ui| {
        let session = card.session;
        let entry = |ui: &mut Ui, id: &str, label: &str, action: &'static str| {
            let response = ui.button(label);
            AgentControl::menu_item(format!("{id}:{}", session.0), label)
                .action(action)
                .attach(ui, &response);
            response.clicked()
        };
        if card.column == Column::Queued
            && entry(ui, "planner.card.start", "Start", PLANNER_CARD_START)
        {
            choice = Some(Step::Start(session));
        }
        if matches!(card.column, Column::Running | Column::NeedsYou)
            && entry(ui, "planner.card.stop", "Stop", PLANNER_CARD_STOP)
        {
            choice = Some(Step::Stop(session));
        }
        if entry(
            ui,
            "planner.card.remove",
            "Take off the board",
            PLANNER_CARD_REMOVE,
        ) {
            choice = Some(Step::Remove(session));
        }
        if choice.is_some() {
            ui.close();
        }
    });
    choice
}

fn act(
    state: &mut State,
    port: &mut dyn AgentPort,
    cx: &Cx<'_>,
    action: &'static str,
    input: serde_json::Value,
    kind: ActKind,
) {
    let command = port.act(action, input, cx.person);
    state.acts.push((command, kind));
}

fn execute(state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>, step: Step) {
    let session_input = |session: SessionId| serde_json::json!({"session": session.0});
    match step {
        Step::Select(session) => state.select(session),
        Step::Open(session) | Step::Answer(session) => {
            state.select(session);
            *cx.goto = Some(Goto::Session(session));
        }
        Step::MarkDone(session) => finish_card(state, port, cx, session),
        Step::Start(session) => act(
            state,
            port,
            cx,
            PLANNER_CARD_START,
            session_input(session),
            ActKind::Start(session),
        ),
        Step::Stop(session) => act(
            state,
            port,
            cx,
            PLANNER_CARD_STOP,
            session_input(session),
            ActKind::Stop(session),
        ),
        Step::Remove(session) => {
            forget(state, session);
            act(
                state,
                port,
                cx,
                PLANNER_CARD_REMOVE,
                session_input(session),
                ActKind::Remove(session),
            );
        }
        Step::Drag(drag) => state.drag = Some(drag),
        Step::ToggleOlder => {
            state.older = !state.older;
            if state.older {
                state.older_key = None;
            }
        }
    }
}

fn finish_card(state: &mut State, port: &mut dyn AgentPort, cx: &Cx<'_>, session: SessionId) {
    if let Some((from, at)) = state.position(session) {
        let mut card = state.cols[from].remove(at);
        card.column = Column::Done;
        card.days_left = Some(DONE_KEPT_DAYS);
        state.cols[slot(Column::Done)].push(card);
        state.rev += 1;
    }
    act(
        state,
        port,
        cx,
        PLANNER_CARD_DONE,
        serde_json::json!({"session": session.0}),
        ActKind::Done(session),
    );
}

fn before_of(state: &State, drag: &Drag, landing: &Landing) -> Option<SessionId> {
    let after = state
        .shown(landing.slot)
        .filter(|card| card.session != drag.session)
        .skip(landing.at)
        .find(|card| card.project == drag.project);
    if let Some(card) = after {
        return Some(card.session);
    }
    ORDER[landing.slot + 1..]
        .iter()
        .find_map(|column| {
            state
                .cards(*column)
                .iter()
                .find(|card| card.project == drag.project)
        })
        .map(|card| card.session)
}

fn finish_drag(ui: &Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let Some(drag) = state.drag else {
        return;
    };
    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    let cancelled = ui.input(|input| input.key_pressed(egui::Key::Escape));
    let released = ui.input(|input| !input.pointer.any_down());
    if !cancelled && !released {
        return;
    }
    state.drag = None;
    let landing = state.landing.take();
    let Some(landing) = landing.filter(|_| !cancelled) else {
        return;
    };
    let session = drag.session;
    match landing.kind {
        Kind::Done => finish_card(state, port, cx, session),
        Kind::Reopen => {
            if let Some((from, at)) = state.position(session) {
                let mut card = state.cols[from].remove(at);
                card.column = Column::Review;
                card.days_left = None;
                state.cols[slot(Column::Review)].push(card);
                state.rev += 1;
            }
            act(
                state,
                port,
                cx,
                PLANNER_CARD_MOVE,
                serde_json::json!({"session": session.0, "to": "review"}),
                ActKind::Move(session),
            );
        }
        Kind::Reorder => {
            let before = before_of(state, &drag, &landing);
            let here = state
                .shown(landing.slot)
                .position(|card| card.session == session);
            if here == Some(landing.at) {
                return;
            }
            reorder_locally(state, session, before);
            let input = match before {
                Some(before) => serde_json::json!({"session": session.0, "before": before.0}),
                None => serde_json::json!({"session": session.0, "to_end": true}),
            };
            act(
                state,
                port,
                cx,
                PLANNER_CARD_MOVE,
                input,
                ActKind::Move(session),
            );
        }
    }
}

fn reorder_locally(state: &mut State, session: SessionId, before: Option<SessionId>) {
    let Some((slot, at)) = state.position(session) else {
        return;
    };
    let card = state.cols[slot].remove(at);
    let target = before
        .and_then(|before| {
            state.cols[slot]
                .iter()
                .position(|other| other.session == before)
        })
        .unwrap_or(state.cols[slot].len());
    state.cols[slot].insert(target, card);
    state.rev += 1;
}
