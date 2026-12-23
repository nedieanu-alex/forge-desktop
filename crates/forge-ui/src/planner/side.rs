use std::collections::{HashMap, HashSet};

use egui::{
    Align, CornerRadius, CursorIcon, Frame, Layout, Margin, Rect, RichText, ScrollArea, Sense,
    Stroke, StrokeKind, TextEdit, Ui, UiBuilder, pos2, vec2,
};
use forge_core::ipc_m8::Column;
use forge_core::ledger::{Step, StepState};
use forge_core::surface::approval::{
    APPROVAL_DECIDED, APPROVAL_EXPIRED, APPROVAL_REQUESTED, ApprovalCall, ApprovalId,
    ApprovalRefusal, ApprovalReply, ApprovalView,
};
use forge_core::surface::planner::{
    BRIEF_MAX, PLANNER_CARD, PLANNER_CARD_BRIEF, PLANNER_CARD_CHANGED, PLANNER_CARD_STOP,
};
use forge_core::surface::sessions::SESSION_CONFIGURE;
use forge_core::views_m8::{CardDetail, CardRow};
use forge_core::{Event, SessionId, UnixMs};

use super::board;
use super::card::AskKind;
use super::give::{self, Pick};
use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::approvals::class_label;
use crate::drive::mark::AgentControl;
use crate::icons::{self, Icon};
use crate::settings::Cx;
use crate::settings::kit::Btn;
use crate::shell::{Goto, Toast, ToastTone};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

pub const CLOSE: &str = "Close";
pub const OPEN_SESSION: &str = "Open session";
pub const STOP_TASK: &str = "Stop this task";
pub const BRIEF: &str = "Brief";
pub const EDIT_BRIEF: &str = "Edit the brief";
pub const WRITE_BRIEF: &str = "Write a brief";
pub const SHOW_BRIEF: &str = "Show the brief";
pub const STANDS: &str = "Where it stands";
pub const NOTE: &str = "Note for whoever continues";
pub const AGENTS: &str = "Agents";
pub const SAVE: &str = "Save";
pub const SAVE_OVER: &str = "Save over it";
pub const CANCEL: &str = "Cancel";
pub const WAITING_STEP: &str = "waiting for your answer";
pub const CHANGED_ELSEWHERE: &str = "The brief changed while you were editing. It now says:";
pub const BRIEF_TOO_LONG: &str = "the brief is longer than 4,000 bytes; shorten it";
const BRIEF_EMPTY: &str = "write what the task is first";
pub const ALLOW_ONCE: &str = "Allow once";
pub const DENY: &str = "Deny";
pub const WANTS_TO: &str = "The agent wants to";
pub const NONE_COVERS: &str = "none covers it";
pub const PEOPLE_NOTE: &str = "People only. Agents and automations cannot allow or deny this; the session waits until you decide.";
const WAITING: &str = "waiting for the daemon's answer";
const NOTHING_RUNNING: &str = "nothing is running on this card";
const RELOAD_GAP: f64 = 0.25;
const LIST_RETRY: f64 = 2.0;
const LOG_ROWS: f32 = 12.0;
const EDIT_ROWS: usize = 6;

#[derive(Debug, Default)]
pub struct State {
    shown: Option<SessionId>,
    previous: Option<SessionId>,
    rev: u64,
    detail: Option<CardDetail>,
    detail_cmd: Option<(PortCommandId, SessionId)>,
    error: Option<String>,
    dirty: bool,
    last_load: f64,
    views: Vec<ApprovalView>,
    list_cmd: Option<PortCommandId>,
    listed: bool,
    list_at: Option<f64>,
    decide: Option<(PortCommandId, ApprovalId, bool)>,
    expired: Option<ApprovalId>,
    stop: Option<PortCommandId>,
    notice: Option<Toast>,
    drafts: HashMap<SessionId, Draft>,
    saving: Option<(PortCommandId, SessionId)>,
    save_error: Option<(SessionId, String)>,
    unfolded: HashSet<SessionId>,
    giving: Option<PortCommandId>,
    follow: Option<SessionId>,
}

#[derive(Debug, Clone)]
struct Draft {
    text: String,
    base: String,
}

impl State {
    pub fn detail(&self) -> Option<&CardDetail> {
        self.detail.as_ref()
    }

    pub fn draft(&self, session: SessionId) -> Option<&str> {
        self.drafts.get(&session).map(|draft| draft.text.as_str())
    }

    pub fn edit_brief(&mut self, session: SessionId, base: &str) {
        self.save_error = None;
        self.drafts.entry(session).or_insert_with(|| Draft {
            text: base.to_owned(),
            base: base.to_owned(),
        });
    }

    pub fn approval(&self, id: ApprovalId) -> Option<&ApprovalView> {
        self.views.iter().find(|view| view.id == id)
    }

    pub fn reconnected(&mut self) {
        self.detail_cmd = None;
        self.list_cmd = None;
        self.listed = false;
        self.list_at = None;
        self.saving = None;
        self.giving = None;
        self.dirty = true;
    }

    fn refuse(&mut self, title: &str, sub: String) {
        self.notice = Some(Toast {
            tone: ToastTone::Refused,
            title: title.to_owned(),
            sub,
            undo: None,
        });
    }

    fn remember(&mut self, view: ApprovalView) {
        match self.views.iter_mut().find(|known| known.id == view.id) {
            Some(known) => *known = view,
            None => self.views.push(view),
        }
    }
}

pub fn apply(
    state: &mut State,
    board: &mut board::State,
    id: PortCommandId,
    result: &Result<PortOutcome, String>,
) {
    if let Some((cmd, session)) = state.detail_cmd
        && cmd == id
    {
        state.detail_cmd = None;
        if state.shown != Some(session) {
            return;
        }
        match result {
            Ok(PortOutcome::Read { outcome, .. }) => match decode_view::<CardDetail>(outcome) {
                Ok(detail) => {
                    state.detail = Some(detail);
                    state.error = None;
                }
                Err(message) => state.error = Some(message),
            },
            Ok(_) => state.error = Some("the daemon answered with something else".to_owned()),
            Err(message) => state.error = Some(message.clone()),
        }
        return;
    }
    if state.list_cmd == Some(id) {
        state.list_cmd = None;
        if let Ok(PortOutcome::Approval {
            reply: ApprovalReply::List(views),
            ..
        }) = result
        {
            for view in views {
                state.remember(view.clone());
            }
            board.pending_listed(views.iter().map(|view| view.id));
        } else {
            state.listed = false;
        }
        return;
    }
    if let Some((cmd, approval, allow)) = state.decide
        && cmd == id
    {
        state.decide = None;
        state.dirty = true;
        board.refresh();
        let verb = if allow { "allow" } else { "deny" };
        match result {
            Ok(PortOutcome::Approval {
                reply: ApprovalReply::Decided(decided),
                ..
            }) => {
                state.views.retain(|view| view.id != approval);
                board.pending_gone(approval);
                if !decided.ok {
                    state.refuse("The approved action failed", decided.text.clone());
                }
            }
            Ok(PortOutcome::Approval {
                reply: ApprovalReply::Refused(refusal),
                ..
            }) => {
                if matches!(refusal, ApprovalRefusal::Expired { .. }) {
                    board.pending_gone(approval);
                    state.expired = Some(approval);
                } else {
                    state.refuse(&format!("Could not {verb}"), refusal.to_string());
                }
            }
            Ok(_) => {}
            Err(message) => state.refuse(&format!("Could not {verb}"), message.clone()),
        }
        return;
    }
    if let Some((cmd, session)) = state.saving
        && cmd == id
    {
        state.saving = None;
        state.dirty = true;
        board.refresh();
        match result {
            Ok(_) => {
                state.drafts.remove(&session);
                state.save_error = None;
            }
            Err(message) => state.save_error = Some((session, message.clone())),
        }
        return;
    }
    if state.giving == Some(id) {
        state.giving = None;
        state.dirty = true;
        board.refresh();
        match result {
            Ok(PortOutcome::HandedOff { to }) => state.follow = Some(*to),
            Ok(_) => {}
            Err(message) => state.refuse("Could not give the task away", message.clone()),
        }
        return;
    }
    if state.stop == Some(id) {
        state.stop = None;
        state.dirty = true;
        board.refresh();
        if let Err(message) = result {
            state.refuse("Could not stop the task", message.clone());
        }
    }
}

pub fn event(state: &mut State, board: &mut board::State, event: &Event) {
    let kind = event.kind.as_str();
    if kind == PLANNER_CARD_CHANGED {
        let session = event
            .payload
            .get("session")
            .and_then(serde_json::Value::as_i64)
            .map(SessionId);
        state.dirty |= session.is_some() && session == state.shown;
        return;
    }
    if !matches!(
        kind,
        APPROVAL_REQUESTED | APPROVAL_DECIDED | APPROVAL_EXPIRED
    ) {
        return;
    }
    state.dirty = true;
    board.refresh();
    let Some(view) = event
        .payload
        .get("approval")
        .and_then(|value| serde_json::from_value::<ApprovalView>(value.clone()).ok())
    else {
        return;
    };
    match kind {
        APPROVAL_REQUESTED => {
            board.pending_added(view.id);
            state.remember(view);
        }
        APPROVAL_DECIDED => {
            board.pending_gone(view.id);
            state.views.retain(|known| known.id != view.id);
        }
        _ => {
            board.pending_gone(view.id);
            state.expired = Some(view.id);
        }
    }
}

fn ago(now: UnixMs, at: UnixMs) -> String {
    let seconds = (now - at).max(0) / 1_000;
    match seconds {
        0..=59 => "just now".to_owned(),
        60..=3_599 => format!("{} min ago", seconds / 60),
        3_600..=86_399 => format!("{} h ago", seconds / 3_600),
        _ => format!("{} d ago", seconds / 86_400),
    }
}

pub fn sync(
    ui: &Ui,
    state: &mut State,
    board: &mut board::State,
    port: &mut dyn AgentPort,
    cx: &mut Cx<'_>,
) {
    if let Some(toast) = state.notice.take() {
        *cx.toast = Some(toast);
    }
    if let Some(to) = state.follow
        && board.card(to).is_some()
    {
        state.follow = None;
        board.select(to);
    }
    if board.selected != state.shown {
        if state.shown.is_some() {
            state.previous = state.shown;
        }
        state.shown = board.selected;
        state.detail = None;
        state.error = None;
        state.dirty = true;
        state.expired = None;
    }
    if board.rev != state.rev {
        state.rev = board.rev;
        state.dirty = true;
    }
    let now = ui.input(|input| input.time);
    if let Some(session) = state.shown
        && state.detail_cmd.is_none()
        && state.dirty
    {
        if now - state.last_load >= RELOAD_GAP {
            state.dirty = false;
            state.last_load = now;
            let command = port.read(
                PLANNER_CARD,
                serde_json::json!({"session": session.0}),
                cx.person,
            );
            state.detail_cmd = Some((command, session));
        } else {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(RELOAD_GAP));
        }
    }
    if board.pending_unknown() && state.list_cmd.is_none() && !state.listed {
        if state.list_at.is_none_or(|at| now - at >= LIST_RETRY) {
            state.listed = true;
            state.list_at = Some(now);
            state.list_cmd = Some(port.approval(ApprovalCall::List { project: None }));
        } else {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(LIST_RETRY));
        }
    }
}

pub fn show(
    ui: &mut Ui,
    state: &mut State,
    board: &mut board::State,
    port: &mut dyn AgentPort,
    cx: &mut Cx<'_>,
) {
    let theme = *cx.theme;
    let Some(card) = board.selected_card().cloned() else {
        return;
    };
    let project = board
        .all_projects
        .then(|| board.project_name(card.project).map(str::to_owned))
        .flatten();
    let back = state
        .previous
        .and_then(|session| board.card(session))
        .filter(|other| other.session != card.session)
        .map(|other| (other.session, other.title.clone()));
    let approval = card
        .ask
        .as_ref()
        .and_then(|ask| state.approval(ask.approval))
        .cloned();
    let plan_waits = card
        .ask
        .as_ref()
        .is_some_and(|ask| board.ask_kind(ask) == Some(AskKind::Plan));
    let turn_running = match card.column {
        Column::Running => true,
        Column::NeedsYou => !plan_waits,
        Column::Queued | Column::Review | Column::Done => false,
    };
    let mut out = Out::default();
    ui.spacing_mut().item_spacing = vec2(theme.space.s8, theme.space.s4);
    header(ui, &theme, &card, project.as_deref(), &mut out);
    ui.add_space(theme.space.s8);
    let footer = theme.sizes.button + theme.space.s12;
    let height = (ui.available_height() - footer).max(theme.sizes.button);
    let width = ui.available_width();
    let gutter = theme.space.s12;
    let mut area = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(
        ui.cursor().min,
        vec2(width + gutter, height),
    )));
    let scroll = ScrollArea::vertical()
        .id_salt("planner.side")
        .auto_shrink([false, false])
        .show(&mut area, |ui| {
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing = vec2(theme.space.s8, theme.space.s4);
            if let Some(view) = &approval {
                approval_body(ui, &theme, state, view, back, &mut out);
                ui.add_space(theme.space.s12);
            }
            sections(ui, &theme, state, &card, &mut out);
        });
    ui.allocate_exact_size(vec2(width, height), Sense::hover());
    crate::drive::mark::scroll_bars(ui, scroll.id);
    ui.add_space(theme.space.s12);
    actions(ui, &theme, state, (&card, turn_running), cx, &mut out);
    run(state, board, port, cx, &card, out);
}

#[derive(Default)]
struct Out {
    open: bool,
    stop: bool,
    decide: Option<(ApprovalId, bool)>,
    back: Option<SessionId>,
    close: bool,
    edit: Option<String>,
    save: bool,
    cancel: bool,
    over: Option<String>,
    give: Option<Pick>,
}

fn run(
    state: &mut State,
    board: &mut board::State,
    port: &mut dyn AgentPort,
    cx: &mut Cx<'_>,
    card: &CardRow,
    out: Out,
) {
    let session = card.session;
    if out.open {
        *cx.goto = Some(Goto::Session(session));
    }
    if out.stop {
        let command = port.act(
            PLANNER_CARD_STOP,
            serde_json::json!({"session": session.0}),
            cx.person,
        );
        state.stop = Some(command);
    }
    if let Some((id, allow)) = out.decide {
        let command = port.approval(ApprovalCall::Decide {
            id,
            allow,
            rule: None,
        });
        state.decide = Some((command, id, allow));
    }
    if let Some(base) = out.edit {
        state.edit_brief(session, &base);
    }
    if out.cancel {
        state.drafts.remove(&session);
        state.save_error = None;
    }
    if let Some(current) = &out.over
        && let Some(draft) = state.drafts.get_mut(&session)
    {
        draft.base.clone_from(current);
    }
    if out.save
        && let Some(draft) = state.drafts.get(&session)
    {
        let command = port.act(
            PLANNER_CARD_BRIEF,
            serde_json::json!({"session": session.0, "brief": draft.text, "was": draft.base}),
            cx.person,
        );
        state.saving = Some((command, session));
        state.save_error = None;
    }
    match out.give {
        Some(Pick::Configure(mut input)) => {
            input["session"] = serde_json::json!(session.0);
            state.giving = Some(port.act(SESSION_CONFIGURE, input, cx.person));
        }
        Some(Pick::Handoff(mut spec)) => {
            spec.from = session;
            state.giving = Some(port.handoff(spec));
        }
        None => {}
    }
    if let Some(session) = out.back {
        board.select(session);
    }
    if out.close {
        state.previous = None;
        board.clear_selection();
    }
}

fn state_word(column: Column) -> &'static str {
    match column {
        Column::NeedsYou => "needs you",
        Column::Running => "running",
        Column::Review => "review",
        Column::Queued => "queued",
        Column::Done => "done",
    }
}

fn icon_button(
    ui: &mut Ui,
    theme: &Theme,
    side: f32,
    (id, name): (&str, &str),
    icon: Icon,
    ink: egui::Color32,
    boxed: bool,
) -> egui::Response {
    let c = theme.colors;
    let (rect, response) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    let fill = match (boxed, response.hovered()) {
        (_, true) => c.hover,
        (true, false) => c.surface_2,
        (false, false) => egui::Color32::TRANSPARENT,
    };
    let edge = if boxed { c.border } else { fill };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r8),
        fill,
        Stroke::new(1.0, edge),
        StrokeKind::Inside,
    );
    icon.paint(
        ui,
        Rect::from_center_size(rect.center(), vec2(theme.space.s16, theme.space.s16)),
        ink,
    );
    AgentControl::button(id, name).attach(ui, &response);
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(name)
}

fn header(ui: &mut Ui, theme: &Theme, card: &CardRow, project: Option<&str>, out: &mut Out) {
    let c = theme.colors;
    let close = theme.sizes.button - theme.space.s2;
    ui.horizontal_top(|ui| {
        let room = ui.available_width() - close - theme.space.s8;
        ui.allocate_ui(vec2(room, 0.0), |ui| {
            ui.vertical(|ui| {
                ui.set_width(room);
                ui.spacing_mut().item_spacing.y = theme.space.s2 / 2.0;
                ui.label(
                    RichText::new(&card.title)
                        .font(font_semibold(theme.text.session_title))
                        .color(c.text),
                );
                let mut parts: Vec<String> = Vec::new();
                if let Some(project) = project {
                    parts.push(project.to_owned());
                }
                parts.push(format!("#{}", card.session.0));
                parts.push(super::card::agent_line(card));
                parts.push(state_word(card.column).to_owned());
                ui.label(
                    RichText::new(parts.join(" · "))
                        .font(font_regular(theme.text.dense))
                        .color(c.text_muted),
                );
            });
        });
        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
            if icon_button(
                ui,
                theme,
                close,
                ("planner.side.close", CLOSE),
                icons::CLOSE,
                c.text_muted,
                false,
            )
            .clicked()
            {
                out.close = true;
            }
        });
    });
}

fn fact(ui: &mut Ui, theme: &Theme, name: &str, value: &str, mono: bool) {
    let c = theme.colors;
    ui.horizontal_top(|ui| {
        ui.label(
            RichText::new(name)
                .font(font_regular(theme.text.dense))
                .color(c.text_muted),
        );
        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
            let text = RichText::new(value).color(c.text);
            let text = if mono {
                text.font(egui::FontId::monospace(theme.text.meta))
            } else {
                text.font(font_regular(theme.text.dense))
            };
            ui.label(text);
        });
    });
}

fn approval_body(
    ui: &mut Ui,
    theme: &Theme,
    state: &State,
    view: &ApprovalView,
    back: Option<(SessionId, String)>,
    out: &mut Out,
) {
    let c = theme.colors;
    Frame::new()
        .fill(c.ask_bg)
        .stroke(Stroke::new(1.0, c.needs_border))
        .corner_radius(CornerRadius::same(theme.radii.r10))
        .inner_margin(Margin::same(theme.space.s10 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(WANTS_TO)
                    .font(font_semibold(theme.text.micro))
                    .color(c.needs_text),
            );
            ui.label(
                RichText::new(&view.intent.what)
                    .font(font_medium(theme.text.session_title))
                    .color(c.needs_text),
            );
        });
    ui.add_space(theme.space.s12);
    fact(ui, theme, "Class", class_label(view.class), false);
    if !view.intent.targets.is_empty() {
        fact(ui, theme, "Reaches", &view.intent.targets.join(", "), true);
    }
    fact(
        ui,
        theme,
        "Asked",
        &ago(forge_core::now_ms(), view.created_ms),
        false,
    );
    fact(ui, theme, "Asked by", &view.who, false);
    fact(ui, theme, "Standing rule", NONE_COVERS, false);
    ui.add_space(theme.space.s12);
    let expired = state.expired == Some(view.id);
    if expired {
        ui.label(
            RichText::new(crate::approvals::expired_line(view))
                .font(font_regular(theme.text.dense))
                .color(c.text_muted),
        );
    } else {
        let waiting = state.decide.is_some();
        let width = (ui.available_width() - theme.space.s8) / 2.0;
        ui.horizontal(|ui| {
            let allow_id = format!("planner.side.allow:{}", view.id.0);
            let deny_id = format!("planner.side.deny:{}", view.id.0);
            let off = waiting.then_some(WAITING);
            if Btn::new(&allow_id, ALLOW_ONCE)
                .primary()
                .protected()
                .off(off)
                .width(width)
                .clicked(ui, theme)
            {
                out.decide = Some((view.id, true));
            }
            if Btn::new(&deny_id, DENY)
                .protected()
                .off(off)
                .width(width)
                .clicked(ui, theme)
            {
                out.decide = Some((view.id, false));
            }
        });
        ui.add_space(theme.space.s4);
        ui.horizontal_top(|ui| {
            let side = theme.text.meta;
            let (rect, _) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
            icons::LOCK.paint(ui, rect, c.text_muted);
            ui.label(
                RichText::new(PEOPLE_NOTE)
                    .font(font_regular(theme.text.meta))
                    .color(c.text_muted),
            );
        });
    }
    if let Some(detail) = state.detail() {
        log_box(ui, theme, "Leading up to it", &detail.log);
    }
    if let Some((session, title)) = back {
        ui.add_space(theme.space.s12);
        let label = format!("Back to {title}");
        if Btn::new("planner.side.back", &label).clicked(ui, theme) {
            out.back = Some(session);
        }
    }
}

fn section_head(ui: &mut Ui, theme: &Theme, title: &str, right: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), theme.sizes.small_btn),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.label(
                RichText::new(title)
                    .font(font_semibold(theme.text.button))
                    .color(theme.colors.text),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), right);
        },
    );
}

fn result_line(ui: &mut Ui, theme: &Theme, result: &str) {
    ui.horizontal_top(|ui| {
        let side = theme.space.s14;
        let (rect, _) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
        icons::CHECK.paint(ui, rect, theme.colors.ok);
        ui.label(
            RichText::new(result)
                .font(font_regular(theme.text.button))
                .color(theme.colors.text),
        );
    });
}

fn sections(ui: &mut Ui, theme: &Theme, state: &mut State, card: &CardRow, out: &mut Out) {
    let c = theme.colors;
    if let Some(error) = &state.error {
        ui.label(
            RichText::new(format!("Could not load this card: {error}"))
                .font(font_regular(theme.text.small))
                .color(c.error),
        );
        ui.add_space(theme.space.s8);
    }
    let Some(detail) = state.detail.take() else {
        return;
    };
    ui.spacing_mut().item_spacing.y = theme.space.s6;
    let gap = theme.space.s12 - theme.space.s6;
    if let Some(result) = &detail.card.result {
        result_line(ui, theme, result);
        ui.add_space(gap);
    }
    let done = card.column == Column::Done;
    let open = !done || state.unfolded.contains(&card.session);
    if done {
        let response = ui
            .add(
                egui::Label::new(
                    RichText::new(SHOW_BRIEF)
                        .font(font_semibold(theme.text.button))
                        .color(c.text_2),
                )
                .sense(Sense::click()),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        AgentControl::switch("planner.side.brief.show", SHOW_BRIEF)
            .selected(open)
            .attach(ui, &response);
        if response.clicked() && !state.unfolded.remove(&card.session) {
            state.unfolded.insert(card.session);
        }
        ui.add_space(gap);
    }
    if open {
        brief_section(ui, theme, state, card, detail.brief.as_deref(), out);
        if !detail.steps.is_empty() {
            ui.add_space(gap);
            steps_section(ui, theme, card, &detail.steps, detail.updated_ms);
        }
        if !detail.note.is_empty() {
            ui.add_space(gap);
            section_head(ui, theme, NOTE, |_| {});
            ui.label(
                RichText::new(&detail.note)
                    .font(font_regular(theme.text.button))
                    .color(c.text_2),
            );
        }
    }
    if !done && !detail.tree.is_empty() {
        ui.add_space(gap);
        section_head(ui, theme, AGENTS, |_| {});
        for node in &detail.tree {
            agent_row(ui, theme, node.depth, &node.label, &node.phase);
        }
    }
    state.detail = Some(detail);
}

fn brief_section(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut State,
    card: &CardRow,
    brief: Option<&str>,
    out: &mut Out,
) {
    let c = theme.colors;
    let session = card.session;
    let editing = state.drafts.contains_key(&session);
    let now = brief.unwrap_or_default();
    section_head(ui, theme, BRIEF, |ui| {
        if !editing
            && brief.is_some()
            && icon_button(
                ui,
                theme,
                theme.sizes.small_btn,
                ("planner.side.brief.edit", EDIT_BRIEF),
                icons::PENCIL,
                c.text_2,
                true,
            )
            .clicked()
        {
            out.edit = Some(now.to_owned());
        }
    });
    let saving = state.saving.is_some_and(|(_, saving)| saving == session);
    let Some(draft) = state.drafts.get_mut(&session) else {
        match brief {
            Some(brief) => {
                boxed(ui, theme, |ui| {
                    ui.label(
                        RichText::new(brief)
                            .font(font_regular(theme.text.button))
                            .color(c.text),
                    );
                });
            }
            None => {
                if Btn::new("planner.side.brief.write", WRITE_BRIEF).clicked(ui, theme) {
                    out.edit = Some(String::new());
                }
            }
        }
        return;
    };
    let conflict = draft.base != now;
    if conflict {
        ui.label(
            RichText::new(CHANGED_ELSEWHERE)
                .font(font_regular(theme.text.dense))
                .color(c.needs_text),
        );
        boxed(ui, theme, |ui| {
            ui.label(
                RichText::new(now)
                    .font(font_regular(theme.text.dense))
                    .color(c.text_2),
            );
        });
    }
    let id = egui::Id::unique(("planner.side.brief.text", session.0));
    boxed(ui, theme, |ui| {
        let width = ui.available_width();
        let response = ui.add(
            TextEdit::multiline(&mut draft.text)
                .id(id)
                .font(font_regular(theme.text.button))
                .text_color(c.text)
                .desired_width(width)
                .desired_rows(EDIT_ROWS)
                .frame(Frame::NONE),
        );
        AgentControl::text_input("planner.side.brief.text", BRIEF).attach(ui, &response);
    });
    if let Some((failed, message)) = &state.save_error
        && *failed == session
    {
        ui.label(
            RichText::new(format!("Could not save: {message}"))
                .font(font_regular(theme.text.dense))
                .color(c.error),
        );
    }
    let off = if saving {
        Some(WAITING)
    } else if draft.text.trim().is_empty() {
        Some(BRIEF_EMPTY)
    } else if draft.text.trim().len() > BRIEF_MAX {
        Some(BRIEF_TOO_LONG)
    } else {
        None
    };
    if off == Some(BRIEF_TOO_LONG) {
        ui.label(
            RichText::new(BRIEF_TOO_LONG)
                .font(font_regular(theme.text.dense))
                .color(c.error),
        );
    }
    ui.horizontal(|ui| {
        let label = if conflict { SAVE_OVER } else { SAVE };
        if Btn::new("planner.side.brief.save", label)
            .primary()
            .off(off)
            .action(PLANNER_CARD_BRIEF)
            .clicked(ui, theme)
        {
            out.over = conflict.then(|| now.to_owned());
            out.save = true;
        }
        if Btn::new("planner.side.brief.cancel", CANCEL).clicked(ui, theme) {
            out.cancel = true;
        }
    });
}

fn boxed(ui: &mut Ui, theme: &Theme, add: impl FnOnce(&mut Ui)) {
    let c = theme.colors;
    Frame::new()
        .fill(c.surface_2)
        .stroke(Stroke::new(1.0, c.border))
        .corner_radius(CornerRadius::same(theme.radii.r10))
        .inner_margin(Margin::symmetric(
            theme.space.s12 as i8,
            theme.space.s10 as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

fn steps_section(
    ui: &mut Ui,
    theme: &Theme,
    card: &CardRow,
    steps: &[Step],
    updated_ms: Option<UnixMs>,
) {
    let c = theme.colors;
    section_head(ui, theme, STANDS, |ui| {
        if let Some(at) = updated_ms {
            let text = format!(
                "lead #{}, {}",
                card.session.0,
                ago(forge_core::now_ms(), at)
            );
            ui.label(
                RichText::new(text)
                    .font(font_regular(theme.text.small))
                    .color(c.text_muted),
            );
        }
    });
    let waiting = card.column == Column::NeedsYou;
    for step in steps {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            let side = theme.space.s18;
            let (rect, _) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
            step_mark(ui, theme, rect, step.state);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = theme.space.s2 / 2.0;
                let text = RichText::new(&step.text);
                let text = match step.state {
                    StepState::Done => text
                        .font(font_regular(theme.text.button))
                        .color(c.text_muted),
                    StepState::Now => text.font(font_semibold(theme.text.button)).color(c.text),
                    StepState::Next => text.font(font_regular(theme.text.button)).color(c.text),
                };
                ui.label(text);
                if waiting && step.state == StepState::Now {
                    ui.label(
                        RichText::new(WAITING_STEP)
                            .font(font_regular(theme.text.small))
                            .color(c.text_muted),
                    );
                }
            });
        });
    }
}

fn step_mark(ui: &Ui, theme: &Theme, rect: Rect, state: StepState) {
    let c = theme.colors;
    let radius = rect.width() / 2.0;
    match state {
        StepState::Done => {
            ui.painter()
                .circle_filled(rect.center(), radius, c.surface_2);
            let side = theme.space.s12;
            icons::CHECK.paint(
                ui,
                Rect::from_center_size(rect.center(), vec2(side, side)),
                c.ok,
            );
        }
        StepState::Now => {
            let ring = theme.space.s4 + 1.0;
            ui.painter()
                .circle_stroke(rect.center(), radius - ring, Stroke::new(ring, c.accent));
        }
        StepState::Next => {
            let ring = theme.space.s2;
            ui.painter().circle_stroke(
                rect.center(),
                radius - ring,
                Stroke::new(ring, c.border_strong),
            );
        }
    }
}

fn agent_row(ui: &mut Ui, theme: &Theme, depth: u8, label: &str, phase: &str) {
    let c = theme.colors;
    let height = theme.sizes.small_btn;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let dot = theme.sizes.chip_dot;
    let left = rect.left() + theme.space.s12 * f32::from(depth.saturating_sub(1));
    let ink = match phase {
        "running" => c.ok,
        "plan waiting" => c.warn,
        _ => c.text_muted,
    };
    ui.painter()
        .circle_filled(pos2(left + dot / 2.0, rect.center().y), dot / 2.0, ink);
    let status = ui.painter().text(
        pos2(rect.right(), rect.center().y),
        egui::Align2::RIGHT_CENTER,
        phase,
        font_regular(theme.text.small),
        c.text_muted,
    );
    let mut name = label.to_owned();
    if let Some(first) = name.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    let from = left + dot + theme.space.s8;
    crate::elide::paint_left(
        ui.painter(),
        pos2(from, rect.center().y),
        &name,
        font_regular(theme.text.dense),
        c.text,
        status.left() - theme.space.s8 - from,
    );
}

fn actions(
    ui: &mut Ui,
    theme: &Theme,
    state: &State,
    (card, turn_running): (&CardRow, bool),
    cx: &Cx<'_>,
    out: &mut Out,
) {
    let c = theme.colors;
    ui.horizontal(|ui| {
        if Btn::new("planner.side.open", OPEN_SESSION)
            .primary()
            .clicked(ui, theme)
        {
            out.open = true;
        }
        if card.column == Column::Done {
            return;
        }
        let busy = state.giving.is_some();
        out.give = give::button(ui, theme, (card, turn_running), cx.engines, busy);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let running = matches!(card.column, Column::Running | Column::NeedsYou);
            let off = if !running {
                Some(NOTHING_RUNNING)
            } else if state.stop.is_some() {
                Some(WAITING)
            } else {
                None
            };
            let side = theme.sizes.button;
            let sense = if off.is_none() {
                Sense::click()
            } else {
                Sense::hover()
            };
            let (rect, response) = ui.allocate_exact_size(vec2(side, side), sense);
            let fill = if off.is_none() && response.hovered() {
                c.hover
            } else {
                c.surface_2
            };
            ui.painter().rect(
                rect,
                CornerRadius::same(theme.radii.r8),
                fill,
                Stroke::new(1.0, c.border),
                StrokeKind::Inside,
            );
            let square = theme.space.s10 - 1.0;
            ui.painter().rect_stroke(
                Rect::from_center_size(rect.center(), vec2(square, square)),
                CornerRadius::same(theme.space.s2 as u8),
                Stroke::new(
                    theme.space.s2 - 0.5,
                    if off.is_none() {
                        c.error
                    } else {
                        c.text_disabled
                    },
                ),
                StrokeKind::Inside,
            );
            let mut control = AgentControl::button("planner.side.stop", STOP_TASK)
                .action(PLANNER_CARD_STOP)
                .protected();
            if let Some(reason) = off {
                control = control.disabled(reason);
            }
            control.attach(ui, &response);
            let clicked = off.is_none() && response.clicked();
            response.on_hover_text(off.unwrap_or(STOP_TASK));
            if clicked {
                out.stop = true;
            }
        });
    });
}

fn log_box(ui: &mut Ui, theme: &Theme, title: &str, log: &[String]) {
    if log.is_empty() {
        return;
    }
    let c = theme.colors;
    section_head(ui, theme, title, |_| {});
    ui.add_space(theme.space.s6);
    let font = egui::FontId::monospace(theme.text.meta);
    let row = theme.text.meta * theme.text.line;
    Frame::new()
        .fill(c.bg)
        .stroke(Stroke::new(1.0, c.border))
        .corner_radius(CornerRadius::same(theme.radii.r8))
        .inner_margin(Margin::same(theme.space.s10 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::vertical()
                .id_salt(("planner.side.log", title))
                .max_height(row * LOG_ROWS)
                .auto_shrink([false, true])
                .show_rows(ui, row, log.len(), |ui, range| {
                    for line in &log[range] {
                        ui.label(RichText::new(line).font(font.clone()).color(c.text_2));
                    }
                });
        });
}
