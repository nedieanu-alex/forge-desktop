use std::collections::{HashMap, HashSet};

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Color32, CornerRadius, FontId, Painter, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui,
    pos2, vec2,
};
use forge_core::ipc_m8::RuleScope;
use forge_core::surface::Class;
use forge_core::surface::approval::{
    APPROVAL_DECIDED, APPROVAL_EXPIRED, APPROVAL_REQUESTED, ApprovalCall, ApprovalId,
    ApprovalRefusal, ApprovalReply, ApprovalView, CANT_UNDO, rule_scopes,
};
use forge_core::{Event, ProjectId, SessionId};

use crate::agent::port::PortCommandId;
use crate::drive::AgentControl;
use crate::settings::kit::{Tone, face, interaction, paint_face, well_fill};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

pub const PEOPLE_ONLY: &str = "People only: an agent can never press this";
pub const ASKS_NOTE: &str = "An agent can't press this; it asks you with a card";
pub const ASKS_YOURS_NOTE: &str =
    "An agent can't press this; for yours (all projects) it asks you with a card";

pub fn protected_note(action: Option<&str>) -> &'static str {
    use forge_core::surface::approval::{ASK_ALWAYS, ASKS_FOR_YOURS, SETUP_ASKS};
    match action {
        Some(id) if ASK_ALWAYS.contains(&id) || SETUP_ASKS.contains(&id) => ASKS_NOTE,
        Some(id) if ASKS_FOR_YOURS.contains(&id) => ASKS_YOURS_NOTE,
        _ => PEOPLE_ONLY,
    }
}
pub const HEADER_NOTE: &str = "Nothing runs until you answer. Only you can press Allow or Deny.";
pub const ALWAYS_ALLOW: &str = "Always allow this…";
pub const ASKS_EVERY_TIME: &str = "Forge asks every time";
pub const EXACT_NOTE: &str =
    "A rule covers exactly this command. Change or remove it in Settings › Permissions.";
pub const SAVE_AND_ALLOW: &str = "Save rule and allow";
pub const RULE_NOTE: &str = "A rule covers this action only, never other projects. Change or remove it in Settings › Permissions.";
const WAITING: &str = "waiting for the daemon's answer";
const UNNAMED_PROJECT: &str = "this project";
const EXPIRED_OPACITY: f32 = 0.6;
const MIN_STACK_HEIGHT: f32 = 150.0;
const DECIDE_WIDTH: f32 = 68.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRow {
    pub view: ApprovalView,
    pub expired: bool,
    pub settled: bool,
    pub deciding: bool,
    pub error: Option<String>,
    pub rule_open: bool,
    pub scope: RuleScope,
    pub scopes: Vec<RuleScope>,
}

impl ApprovalRow {
    fn new(view: ApprovalView) -> Self {
        let scopes = rule_scopes(&view);
        ApprovalRow {
            scope: scopes.first().copied().unwrap_or(RuleScope::Session),
            scopes,
            view,
            expired: false,
            settled: false,
            deciding: false,
            error: None,
            rule_open: false,
        }
    }

    pub fn live(&self) -> bool {
        !self.expired && !self.settled
    }

    fn ended(&self) -> bool {
        self.expired || (self.settled && self.error.is_some())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    pub id: ApprovalId,
    pub allow: bool,
    pub rule: Option<RuleScope>,
}

#[derive(Default)]
struct Entry {
    row: usize,
    group: Option<String>,
    open: bool,
    wait: String,
}

#[derive(Default)]
struct Stack {
    built: Option<(u64, Option<SessionId>)>,
    title: String,
    header: String,
    entries: Vec<Entry>,
}

#[derive(Default)]
pub struct ApprovalsState {
    rows: Vec<ApprovalRow>,
    selected: Option<ApprovalId>,
    pub listed: bool,
    decides: HashMap<PortCommandId, ApprovalId>,
    closed: HashSet<ApprovalId>,
    names: HashMap<ProjectId, String>,
    rev: u64,
    stack: Stack,
    cap: Option<f32>,
    columns: usize,
    reveal: Option<ApprovalId>,
    offset: f32,
    pub allow: crate::composer::allow::AllowBook,
}

/// Share of the centre pane the stack may take; beyond it the stack scrolls, so a pile of
/// approvals never pushes the transcript and the composer out of the window.
pub const STACK_SHARE: f32 = 0.5;

fn view_of(event: &Event) -> Option<ApprovalView> {
    serde_json::from_value(event.payload.get("approval")?.clone()).ok()
}

/// The daemon's reason when an allowed approval's action failed; `None` for a denial or an
/// action that ran.
fn ran_but_failed(payload: &serde_json::Value) -> Option<String> {
    let result = payload.get("result")?;
    if payload.get("allowed")?.as_bool()? && result.get("ok")?.as_bool() == Some(false) {
        return Some(result.get("text")?.as_str()?.to_owned());
    }
    None
}

pub fn class_label(class: Class) -> &'static str {
    match class {
        Class::Read => "read",
        Class::Write => "write",
        Class::External => "external",
        Class::Destructive => "destructive",
        Class::Admin => "admin",
    }
}

pub fn expired_line(view: &ApprovalView) -> String {
    format!(
        "Expired · {}'s turn ended before you answered · nothing changed",
        view.asker.short()
    )
}

impl ApprovalsState {
    pub fn rows(&self) -> &[ApprovalRow] {
        &self.rows
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn row(&self, id: ApprovalId) -> Option<&ApprovalRow> {
        self.rows.iter().find(|row| row.view.id == id)
    }

    pub fn select(&mut self, id: ApprovalId) {
        if self.selected != Some(id) {
            self.selected = Some(id);
            self.rev += 1;
        }
    }

    fn row_mut(&mut self, id: ApprovalId) -> Option<&mut ApprovalRow> {
        self.rows.iter_mut().find(|row| row.view.id == id)
    }

    pub fn set_project_name(&mut self, project: ProjectId, name: &str) {
        if self.names.get(&project).is_none_or(|known| known != name) {
            self.names.insert(project, name.to_owned());
            self.rev += 1;
        }
    }

    pub(crate) fn project_name(&self, project: ProjectId) -> &str {
        self.names
            .get(&project)
            .map_or(UNNAMED_PROJECT, String::as_str)
    }

    pub(crate) fn toggle_rule(&mut self, id: ApprovalId) {
        if let Some(row) = self.row_mut(id) {
            row.rule_open = !row.rule_open;
            row.error = None;
        }
        self.rev += 1;
    }

    fn set_scope(&mut self, id: ApprovalId, scope: RuleScope) {
        if let Some(row) = self.row_mut(id) {
            row.scope = scope;
        }
        self.rev += 1;
    }

    fn upsert(&mut self, view: ApprovalView) {
        match self.row_mut(view.id) {
            Some(row) => row.view = view,
            None => self.rows.push(ApprovalRow::new(view)),
        }
    }

    pub fn reset_connection(&mut self) {
        self.listed = false;
        self.allow.reset_connection();
        self.closed.clear();
        self.decides.clear();
        self.rows.retain(|row| row.expired);
        self.rev += 1;
    }

    pub fn apply_event(&mut self, event: &Event) -> bool {
        if self.allow.apply_event(event) {
            return true;
        }
        let kind = event.kind.as_str();
        if !matches!(
            kind,
            APPROVAL_REQUESTED | APPROVAL_DECIDED | APPROVAL_EXPIRED
        ) {
            return false;
        }
        let Some(view) = view_of(event) else {
            return true;
        };
        let id = view.id;
        match kind {
            APPROVAL_REQUESTED if !self.closed.contains(&id) => {
                let session = view.asker.session;
                self.rows
                    .retain(|row| !row.expired || row.view.asker.session != session);
                self.upsert(view);
            }
            APPROVAL_DECIDED => {
                self.closed.insert(id);
                match ran_but_failed(&event.payload) {
                    Some(text) => self.keep_failed(id, &text),
                    None => self.rows.retain(|row| row.view.id != id),
                }
            }
            APPROVAL_EXPIRED => {
                self.closed.insert(id);
                if let Some(row) = self.row_mut(id) {
                    row.expired = true;
                    row.deciding = false;
                }
            }
            _ => {}
        }
        self.rev += 1;
        true
    }

    pub fn track_decide(&mut self, command: PortCommandId, id: ApprovalId) {
        self.decides.insert(command, id);
        if let Some(row) = self.row_mut(id) {
            row.deciding = true;
            row.error = None;
        }
        self.rev += 1;
    }

    pub fn apply_reply(
        &mut self,
        command: PortCommandId,
        result: Result<(&ApprovalCall, &ApprovalReply), &str>,
    ) {
        let decided = self.decides.remove(&command);
        match (result, decided) {
            (Ok((ApprovalCall::List { .. }, ApprovalReply::List(views))), _) => {
                for view in views {
                    if !self.closed.contains(&view.id) {
                        self.upsert(view.clone());
                    }
                }
                self.closed.clear();
            }
            (Ok((_, ApprovalReply::Refused(ApprovalRefusal::NoRule { why, .. }))), Some(id)) => {
                if let Some(row) = self.row_mut(id) {
                    row.deciding = false;
                    row.error = Some(format!("No rule: {why}"));
                }
                self.selected = Some(id);
            }
            (Ok((_, ApprovalReply::Refused(refusal))), Some(id)) => {
                let text = refusal.to_string();
                let expired = matches!(refusal, ApprovalRefusal::Expired { .. });
                if let Some(row) = self.row_mut(id) {
                    row.deciding = false;
                    row.error = Some(text);
                    if expired {
                        row.expired = true;
                    } else {
                        row.settled = true;
                    }
                }
                self.selected = Some(id);
            }
            (Ok((_, ApprovalReply::Decided(done))), Some(id)) if done.allowed && !done.ok => {
                self.keep_failed(id, &done.text);
            }
            (Ok((_, ApprovalReply::Decided(_))), Some(id)) => {
                // The daemon took the answer. Allow and Deny stay off until its event removes
                // the row, so the same request is never answered twice.
                if let Some(row) = self.row_mut(id) {
                    row.deciding = false;
                    row.settled = true;
                }
            }
            (Ok(_), Some(id)) => {
                if let Some(row) = self.row_mut(id) {
                    row.deciding = false;
                }
            }
            (Err(message), Some(id)) => {
                if let Some(row) = self.row_mut(id) {
                    row.deciding = false;
                    row.error = Some(message.to_owned());
                }
                self.selected = Some(id);
            }
            (Err(_), None) | (Ok(_), None) => return,
        }
        self.rev += 1;
    }

    /// The person allowed it and it did not run: the row stays, closed to Allow and Deny,
    /// with the reason, until the person dismisses it.
    fn keep_failed(&mut self, id: ApprovalId, text: &str) {
        if let Some(row) = self.row_mut(id) {
            row.deciding = false;
            row.settled = true;
            row.error = Some(format!("Allowed, but it did not run: {text}"));
        }
        self.selected = Some(id);
    }

    fn dismiss(&mut self, id: ApprovalId) {
        self.rows.retain(|row| row.view.id != id || row.live());
        self.rev += 1;
    }

    pub fn prepare(&mut self, current: Option<SessionId>, title: &str) {
        let key = (self.rev, current);
        if self.stack.built == Some(key) && self.stack.title == title {
            return;
        }
        let mine = |row: &ApprovalRow| {
            current.is_some_and(|session| {
                row.view.asker.session == session
                    || row
                        .view
                        .asker
                        .head
                        .as_ref()
                        .is_some_and(|head| head.lead == session)
            })
        };
        let mut order: Vec<usize> = (0..self.rows.len()).collect();
        order.sort_by_key(|&index| {
            let row = &self.rows[index];
            (row.ended(), !mine(row), row.view.created_ms, row.view.id)
        });
        let waiting = order
            .iter()
            .filter(|&&index| !self.rows[index].ended())
            .count();
        let ours = order[..waiting]
            .iter()
            .filter(|&&index| mine(&self.rows[index]))
            .count();
        let others = waiting - ours;
        let selected = self
            .selected
            .filter(|id| self.rows.iter().any(|row| row.view.id == *id && row.live()))
            .or_else(|| {
                order
                    .iter()
                    .map(|&index| &self.rows[index])
                    .find(|row| row.live())
                    .map(|row| row.view.id)
            });
        self.stack.entries.clear();
        for (position, &index) in order.iter().enumerate() {
            let row = &self.rows[index];
            let group = if position == 0 && ours > 0 && others > 0 {
                Some(format!("This session · {title}"))
            } else if position == ours && others > 0 && (ours > 0 || current.is_some()) {
                Some("Other sessions".to_owned())
            } else if position == waiting && waiting > 0 {
                Some("No longer waiting".to_owned())
            } else {
                None
            };
            self.stack.entries.push(Entry {
                row: index,
                group,
                open: Some(row.view.id) == selected || row.settled || row.error.is_some(),
                wait: if row.expired {
                    expired_line(&row.view)
                } else {
                    row.view.waits.clone()
                },
            });
        }
        let pending = self.rows.iter().filter(|row| row.live()).count();
        let expired = self.rows.iter().filter(|row| row.expired).count();
        let settled = self.rows.len() - pending - expired;
        let header = match (pending, expired) {
            (0, 0) => format!("Nothing waiting · {settled} to dismiss"),
            (0, n) => format!("Nothing waiting · {n} expired"),
            (1, 0) => "Needs you · 1 approval".to_owned(),
            (n, 0) => format!("Needs you · {n} approvals"),
            (1, e) => format!("Needs you · 1 approval · {e} expired"),
            (n, e) => format!("Needs you · {n} approvals · {e} expired"),
        };
        self.stack.header = header;
        self.stack.title.clear();
        self.stack.title.push_str(title);
        self.stack.built = Some(key);
    }

    pub fn limit_to(&mut self, available: f32, most: Option<f32>) {
        let share = available * STACK_SHARE;
        self.cap = Some(
            most.map_or(share, |most| most.min(share))
                .max(MIN_STACK_HEIGHT),
        );
    }

    pub fn height(&self, theme: &Theme) -> f32 {
        let natural = self.natural_height(theme);
        match self.cap {
            Some(cap) if natural > cap => cap,
            _ => natural,
        }
    }

    fn decided_below(&self, theme: &Theme, room: f32) -> Option<&ApprovalRow> {
        let m = Metrics::of(theme);
        let mut top = -self.offset;
        for entry in &self.stack.entries {
            let row = self.rows.get(entry.row)?;
            top += m.gap;
            if entry.group.is_some() {
                top += m.group + m.gap;
            }
            if !entry.open {
                top += m.collapsed;
                continue;
            }
            let gap = m.gap - 1.0;
            let title = top + m.pad_y + m.chip + gap + m.title;
            let mut buttons = top + m.card(row, self.columns) - m.pad_y;
            if row.rule_open {
                buttons -= gap + m.chooser(gap, row.scopes.len());
            }
            let hides = title < room - m.button - m.gap && buttons > room;
            return Some(row).filter(|row| row.live() && hides);
        }
        None
    }

    fn natural_height(&self, theme: &Theme) -> f32 {
        if self.rows.is_empty() {
            return 0.0;
        }
        let m = Metrics::of(theme);
        let columns = self.columns;
        let mut height = 2.0 * m.pad_y + m.header + theme.space.s6;
        for entry in &self.stack.entries {
            height += m.gap;
            if entry.group.is_some() {
                height += m.group + m.gap;
            }
            height += match (entry.open, self.rows.get(entry.row)) {
                (true, Some(row)) => m.card(row, columns),
                _ => m.collapsed,
            };
        }
        height
    }
}

const TARGET_ROWS: usize = 8;
const COLUMNS_UNKNOWN: usize = 80;

fn wrapped(text: &str, columns: usize) -> Vec<String> {
    let columns = if columns == 0 {
        COLUMNS_UNKNOWN
    } else {
        columns
    };
    let mut rows: Vec<String> = Vec::new();
    for part in text.lines() {
        let chars: Vec<char> = part.trim_end().chars().collect();
        let mut from = 0;
        while from < chars.len() {
            let hard = (from + columns).min(chars.len());
            let space = chars[from..hard].iter().rposition(|ch| *ch == ' ');
            let end = match space {
                Some(at) if hard < chars.len() && at > columns / 2 => from + at + 1,
                _ => hard,
            };
            rows.push(chars[from..end].iter().collect());
            from = end;
        }
    }
    if rows.is_empty() {
        rows.push(String::new());
    }
    if rows.len() > TARGET_ROWS {
        rows.truncate(TARGET_ROWS);
        if let Some(last) = rows.last_mut() {
            *last = format!("{} \u{2026}", last.trim_end());
        }
    }
    rows
}

struct Metrics {
    pad_y: f32,
    pad_x: f32,
    gap: f32,
    well: f32,
    header: f32,
    group: f32,
    meta: f32,
    title: f32,
    mono: f32,
    small: f32,
    button: f32,
    collapsed: f32,
    chip: f32,
    radio: f32,
    note: f32,
    save: f32,
}

impl Metrics {
    fn of(theme: &Theme) -> Self {
        let t = theme.text;
        Metrics {
            radio: theme.sizes.radio.max(t.small * t.line),
            note: t.micro * t.line,
            save: theme.sizes.small_btn - theme.space.s2,
            pad_y: theme.space.s10,
            pad_x: theme.space.s14,
            gap: theme.space.s6,
            well: theme.space.s6,
            header: t.small * t.line,
            group: t.micro * t.line + theme.space.s2,
            meta: t.meta * t.line,
            title: t.card_title * t.line,
            mono: t.meta * t.line,
            small: t.small * t.line,
            button: theme.sizes.small_btn,
            collapsed: theme.sizes.small_btn + 2.0 * theme.space.s4,
            chip: t.chip_small * t.line + theme.space.s2,
        }
    }

    fn card(&self, row: &ApprovalRow, columns: usize) -> f32 {
        let gap = self.gap - 1.0;
        let mut height = 2.0 * self.pad_y + self.chip + gap + self.title + gap;
        if !row.view.intent.targets.is_empty() {
            let lines: usize = row
                .view
                .intent
                .targets
                .iter()
                .map(|target| wrapped(target, columns).len())
                .sum();
            height += lines as f32 * self.mono + 2.0 * self.well + gap;
        }
        height += self.small;
        if row.error.is_some() {
            height += gap + self.small;
        }
        height += gap + self.button;
        if row.rule_open && row.live() {
            height += gap + self.chooser(gap, row.scopes.len());
        }
        height
    }

    fn chooser(&self, gap: f32, scopes: usize) -> f32 {
        2.0 * self.pad_y + scopes as f32 * (self.radio + gap) + self.note + self.save + gap
    }
}

fn line(
    painter: &Painter,
    pos: Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
    spacing: f32,
) -> Rect {
    let mut job = LayoutJob::default();
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: font,
            color,
            extra_letter_spacing: spacing,
            ..Default::default()
        },
    );
    job.wrap = TextWrapping {
        max_width: max_width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = painter.layout_job(job);
    let rect = Rect::from_min_size(pos, galley.size());
    painter.galley(pos, galley, color);
    rect
}

fn text_width(painter: &Painter, text: &str, font: FontId) -> f32 {
    painter
        .layout_no_wrap(text.to_owned(), font, Default::default())
        .size()
        .x
}

fn class_ink(theme: &Theme, class: Class) -> Color32 {
    let c = theme.colors;
    match class {
        Class::Destructive | Class::Admin => c.error,
        Class::External => c.warn,
        Class::Read | Class::Write => c.text_2,
    }
}

fn undo_ink(theme: &Theme, class: Class) -> Color32 {
    match class {
        Class::Destructive | Class::Admin => theme.colors.error,
        Class::Read | Class::Write | Class::External => theme.colors.warn,
    }
}

fn chip(painter: &Painter, theme: &Theme, left_center: Pos2, class: Class, height: f32) -> f32 {
    let label = class_label(class);
    let ink = class_ink(theme, class);
    let font = font_regular(theme.text.chip_small);
    let width = text_width(painter, label, font.clone()) + 2.0 * theme.space.s6;
    let rect = Rect::from_min_size(
        pos2(left_center.x, left_center.y - height / 2.0),
        vec2(width, height),
    );
    painter.rect(
        rect,
        CornerRadius::same(theme.radii.r6),
        theme.colors.surface.lerp_to_gamma(ink, 0.07),
        Stroke::NONE,
        StrokeKind::Inside,
    );
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, label, font, ink);
    width
}

struct Button<'a> {
    agent_id: String,
    label: &'a str,
    tone: Tone,
    protected: bool,
    enabled: bool,
    min_width: f32,
    selected: Option<bool>,
    height: f32,
}

impl Button<'_> {
    fn width(&self, painter: &Painter, theme: &Theme) -> f32 {
        (text_width(painter, self.label, font_medium(theme.text.small)) + 2.0 * theme.space.s12)
            .max(self.min_width)
    }

    fn show(
        self,
        ui: &Ui,
        painter: &Painter,
        theme: &Theme,
        right_center: Pos2,
    ) -> (Response, f32) {
        let width = self.width(painter, theme);
        let rect = Rect::from_min_size(
            pos2(right_center.x - width, right_center.y - self.height / 2.0),
            vec2(width, self.height),
        );
        let response = ui.interact(rect, ui.scope_id().with(&self.agent_id), Sense::click());
        let mut control =
            AgentControl::button(self.agent_id.as_str(), self.label).enabled(self.enabled, WAITING);
        if let Some(on) = self.selected {
            control = control.selected(on);
        }
        if self.protected {
            control = control.protected();
        }
        control.attach(ui, &response);
        let state = self.enabled.then(|| interaction(&response));
        let look = face(theme, self.tone, state);
        paint_face(painter, theme, rect, look);
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            self.label,
            font_medium(theme.text.small),
            look.ink,
        );
        let response = if self.enabled {
            response.on_hover_cursor(egui::CursorIcon::PointingHand)
        } else {
            response
        };
        let response = if self.protected {
            response.on_hover_text(PEOPLE_ONLY)
        } else {
            response
        };
        (response, width)
    }
}

fn decide_buttons(
    ui: &Ui,
    painter: &Painter,
    theme: &Theme,
    row: &ApprovalRow,
    right_center: Pos2,
    height: f32,
    min_width: f32,
) -> (Option<Decision>, f32) {
    let id = row.view.id;
    let allow = Button {
        agent_id: format!("approvals.allow:{}", id.0),
        label: "Allow",
        tone: Tone::Primary,
        protected: true,
        enabled: !row.deciding,
        min_width,
        selected: None,
        height,
    };
    let (allow, allow_width) = allow.show(ui, painter, theme, right_center);
    let deny = Button {
        agent_id: format!("approvals.deny:{}", id.0),
        label: "Deny",
        tone: Tone::Plain,
        protected: true,
        enabled: !row.deciding,
        min_width,
        selected: None,
        height,
    };
    let deny_right = right_center - vec2(allow_width + theme.space.s6, 0.0);
    let (deny, deny_width) = deny.show(ui, painter, theme, deny_right);
    let decision = if row.deciding {
        None
    } else if allow.clicked() {
        Some(Decision {
            id,
            allow: true,
            rule: None,
        })
    } else if deny.clicked() {
        Some(Decision {
            id,
            allow: false,
            rule: None,
        })
    } else {
        None
    };
    (decision, allow_width + theme.space.s6 + deny_width)
}

enum Act {
    Decide(Decision),
    Select(ApprovalId),
    Dismiss(ApprovalId),
    Chooser(ApprovalId),
    Scope(ApprovalId, RuleScope),
}

fn chooser(ui: &Ui, theme: &Theme, area: Rect, row: &ApprovalRow, project: &str) -> Option<Act> {
    let c = theme.colors;
    let m = Metrics::of(theme);
    let gap = m.gap - 1.0;
    let painter = ui.painter();
    let rect = Rect::from_min_size(
        area.min,
        vec2(area.width(), m.chooser(gap, row.scopes.len())),
    );
    painter.rect(
        rect,
        CornerRadius::same(theme.radii.r8),
        c.panel,
        Stroke::new(1.0, c.border_strong),
        StrokeKind::Inside,
    );
    let left = rect.left() + m.pad_y;
    let right = rect.right() - m.pad_y;
    let mut y = rect.top() + m.pad_y;
    let mut act = None;
    let id = row.view.id;
    for scope in row.scopes.iter().copied() {
        let (key, label) = match scope {
            RuleScope::Session => (
                "session",
                format!("Only {}, until this session ends", row.view.asker.short()),
            ),
            RuleScope::Project => ("project", format!("Every session in {project}")),
            RuleScope::FullSession => (
                "full-session",
                "Full control: nothing in this chat asks again".to_owned(),
            ),
            RuleScope::FullProject => (
                "full-project",
                format!("Full control: nothing in {project} asks again"),
            ),
        };
        let on = row.scope == scope;
        let line_rect = Rect::from_min_size(pos2(left, y), vec2(right - left, m.radio));
        let response = ui.interact(
            line_rect,
            ui.scope_id().with(("approval-scope", id, key)),
            Sense::click(),
        );
        AgentControl::button(format!("approvals.rule.{key}:{}", id.0), label.as_str())
            .selected(on)
            .protected()
            .attach(ui, &response);
        let size = theme.sizes.radio;
        let center = pos2(left + size / 2.0, line_rect.center().y);
        crate::kit::radio(painter, theme, center, on);
        let text_x = left + size + theme.space.s6;
        line(
            painter,
            pos2(
                text_x,
                line_rect.center().y - theme.text.small * theme.text.line / 2.0,
            ),
            &label,
            font_regular(theme.text.small),
            c.text,
            right - text_x,
            0.0,
        );
        if response.on_hover_text(PEOPLE_ONLY).clicked() {
            act = Some(Act::Scope(id, scope));
        }
        y += m.radio + gap;
    }
    let words = match row.scope {
        RuleScope::FullSession | RuleScope::FullProject => crate::composer::allow::FULL_NOTE,
        _ if row.view.exact.is_some() => EXACT_NOTE,
        _ => RULE_NOTE,
    };
    let note = line(
        painter,
        pos2(left, y),
        words,
        font_regular(theme.text.micro),
        c.text_muted,
        right - left,
        0.0,
    );
    ui.interact(
        note,
        ui.scope_id().with(("approval-rule-note", id)),
        Sense::hover(),
    )
    .on_hover_text(words);
    y += m.note + gap;
    let save = Button {
        agent_id: format!("approvals.rule.save:{}", id.0),
        label: SAVE_AND_ALLOW,
        tone: Tone::Plain,
        protected: true,
        enabled: !row.deciding,
        min_width: 0.0,
        selected: None,
        height: m.save,
    };
    let (save, _) = save.show(ui, painter, theme, pos2(right, y + m.save / 2.0));
    if save.clicked() && !row.deciding {
        return Some(Act::Decide(Decision {
            id,
            allow: true,
            rule: Some(row.scope),
        }));
    }
    act
}

fn decide_row(
    ui: &Ui,
    painter: &Painter,
    theme: &Theme,
    row: &ApprovalRow,
    left: f32,
    right_center: Pos2,
) -> Option<Act> {
    let height = theme.sizes.small_btn;
    let (decision, _) = decide_buttons(ui, painter, theme, row, right_center, height, DECIDE_WIDTH);
    let decided = decision.map(Act::Decide);
    if row.scopes.is_empty() {
        painter.text(
            pos2(left, right_center.y),
            egui::Align2::LEFT_CENTER,
            ASKS_EVERY_TIME,
            font_regular(theme.text.meta),
            theme.colors.text_muted,
        );
        return decided;
    }
    let always = Button {
        agent_id: format!("approvals.rule:{}", row.view.id.0),
        label: ALWAYS_ALLOW,
        tone: Tone::Quiet,
        protected: true,
        enabled: !row.deciding,
        min_width: 0.0,
        selected: Some(row.rule_open),
        height,
    };
    let always_right = pos2(
        left - theme.space.s12 + always.width(painter, theme),
        right_center.y,
    );
    let (always, _) = always.show(ui, painter, theme, always_right);
    let toggled = always.clicked() && !row.deciding;
    decided.or(toggled.then_some(Act::Chooser(row.view.id)))
}

fn open_card(
    ui: &Ui,
    theme: &Theme,
    rect: Rect,
    row: &ApprovalRow,
    wait: &str,
    project: &str,
    Fit {
        columns,
        pinned,
        reveal,
    }: Fit,
) -> Option<Act> {
    let c = theme.colors;
    let m = Metrics::of(theme);
    let mut painter = ui.painter().clone();
    if row.expired {
        painter.multiply_opacity(EXPIRED_OPACITY);
    }
    let gap = m.gap - 1.0;
    let left = rect.left();
    let right = rect.right();
    let inner = right - left;
    let mut y = rect.top() + m.pad_y;
    let meta_center = y + m.chip / 2.0;
    let chip_width = chip(
        &painter,
        theme,
        pos2(left, meta_center),
        row.view.class,
        m.chip,
    );
    let wait_font = font_regular(theme.text.meta);
    let wait_width = text_width(&painter, wait, wait_font.clone()).min(inner * 0.55);
    let wait_rect = line(
        &painter,
        pos2(
            right - wait_width,
            y + (m.chip - theme.text.meta * theme.text.line) / 2.0,
        ),
        wait,
        wait_font,
        c.text_muted,
        wait_width,
        0.0,
    );
    let who_left = left + chip_width + theme.space.s6;
    line(
        &painter,
        pos2(who_left, wait_rect.top()),
        &row.view.who,
        font_regular(theme.text.meta),
        c.text_muted,
        wait_rect.left() - theme.space.s8 - who_left,
        0.0,
    );
    y += m.chip + gap;
    line(
        &painter,
        pos2(left, y),
        &row.view.intent.what,
        font_semibold(theme.text.card_title),
        c.text,
        inner,
        0.0,
    );
    y += m.title + gap;
    if !row.view.intent.targets.is_empty() {
        let targets_top = y;
        let mut hidden = false;
        let shown: Vec<Vec<String>> = row
            .view
            .intent
            .targets
            .iter()
            .map(|target| wrapped(target, columns))
            .collect();
        let lines: usize = shown.iter().map(Vec::len).sum();
        let well = Rect::from_min_size(
            pos2(left, y),
            vec2(inner, lines as f32 * m.mono + 2.0 * m.well),
        );
        painter.rect_filled(well, CornerRadius::same(theme.radii.r8), well_fill(theme));
        y += m.well;
        for rows in &shown {
            hidden |= rows.len() == TARGET_ROWS;
            for text in rows {
                line(
                    &painter,
                    pos2(left + theme.space.s10, y),
                    text,
                    FontId::monospace(theme.text.meta),
                    c.text,
                    inner - 2.0 * theme.space.s10,
                    0.0,
                );
                y += m.mono;
            }
        }
        y += m.well;
        if hidden {
            ui.interact(
                Rect::from_min_max(pos2(left, targets_top), pos2(right, y)),
                ui.scope_id().with(("approval-targets", row.view.id)),
                Sense::hover(),
            )
            .on_hover_text(row.view.intent.targets.join("\n"));
        }
        y += gap;
    }
    let (undo, undo_colour) = match &row.view.intent.undo {
        Some(undo) => (undo.as_str(), c.text_2),
        None => (CANT_UNDO, undo_ink(theme, row.view.class)),
    };
    line(
        &painter,
        pos2(left, y),
        undo,
        font_regular(theme.text.small),
        undo_colour,
        inner,
        0.0,
    );
    y += m.small;
    if let Some(error) = &row.error {
        y += gap;
        let shown = line(
            &painter,
            pos2(left, y),
            error,
            font_regular(theme.text.small),
            c.error,
            inner,
            0.0,
        );
        ui.interact(
            shown,
            ui.scope_id().with(("approval-error", row.view.id)),
            Sense::hover(),
        )
        .on_hover_text(error.as_str());
        y += m.small;
    }
    y += gap;
    let center = pos2(right, y + m.button / 2.0);
    if row.live() {
        let mut act = if pinned {
            None
        } else {
            decide_row(ui, &painter, theme, row, left, center)
        };
        if row.rule_open {
            y += m.button + gap;
            let area =
                Rect::from_min_size(pos2(left, y), vec2(inner, m.chooser(gap, row.scopes.len())));
            if reveal {
                ui.scroll_to_rect(area, Some(egui::Align::Max));
            }
            act = act.or(chooser(ui, theme, area, row, project));
        }
        return act;
    }
    let dismiss = Button {
        agent_id: format!("approvals.dismiss:{}", row.view.id.0),
        label: "Dismiss",
        tone: Tone::Plain,
        protected: false,
        enabled: true,
        min_width: 0.0,
        selected: None,
        height: m.button - theme.space.s2,
    };
    let (response, _) = dismiss.show(ui, &painter, theme, center);
    response.clicked().then_some(Act::Dismiss(row.view.id))
}

fn collapsed_row(ui: &Ui, theme: &Theme, rect: Rect, row: &ApprovalRow) -> Option<Act> {
    let c = theme.colors;
    let m = Metrics::of(theme);
    let painter = ui.painter();
    let center_y = rect.center().y;
    let button_height = m.button;
    let (decision, buttons_width) = decide_buttons(
        ui,
        painter,
        theme,
        row,
        pos2(rect.right(), center_y),
        button_height,
        0.0,
    );
    if let Some(decision) = decision {
        return Some(Act::Decide(decision));
    }
    let mut x = rect.left();
    x += chip(painter, theme, pos2(x, center_y), row.view.class, m.chip) + theme.space.s6;
    let right = rect.right() - buttons_width - theme.space.s6;
    let meta = font_regular(theme.text.meta);
    let who_width = text_width(painter, &row.view.who, meta.clone()).min((right - x) * 0.4);
    line(
        painter,
        pos2(x, center_y - m.meta / 2.0),
        &row.view.who,
        meta,
        c.text_muted,
        who_width,
        0.0,
    );
    x += who_width + theme.space.s6;
    let what = Rect::from_min_max(pos2(x, rect.top()), pos2(right.max(x), rect.bottom()));
    let response = ui.interact(
        what,
        ui.scope_id().with(("approval-pick", row.view.id)),
        Sense::click(),
    );
    AgentControl::button(
        format!("approvals.select:{}", row.view.id.0),
        row.view.intent.what.as_str(),
    )
    .attach(ui, &response);
    line(
        painter,
        pos2(x, center_y - theme.text.dense * theme.text.line / 2.0),
        &row.view.intent.what,
        font_regular(theme.text.dense),
        if response.hovered() {
            c.text_strong
        } else {
            c.text
        },
        what.width(),
        0.0,
    );
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(row.view.intent.what.as_str())
        .clicked()
        .then_some(Act::Select(row.view.id))
}

fn ended_row(ui: &Ui, theme: &Theme, rect: Rect, row: &ApprovalRow, wait: &str) -> Option<Act> {
    let c = theme.colors;
    let m = Metrics::of(theme);
    let painter = ui.painter();
    let center_y = rect.center().y;
    let dismiss = Button {
        agent_id: format!("approvals.dismiss:{}", row.view.id.0),
        label: "Dismiss",
        tone: Tone::Quiet,
        protected: false,
        enabled: true,
        min_width: 0.0,
        selected: None,
        height: m.button,
    };
    let (response, dismiss_width) = dismiss.show(ui, painter, theme, pos2(rect.right(), center_y));
    let left = rect.left();
    let right = rect.right() - dismiss_width - theme.space.s6;
    let font = font_regular(theme.text.meta);
    let top = center_y - m.meta / 2.0;
    let what_width = text_width(painter, &row.view.intent.what, font.clone());
    let what = line(
        painter,
        pos2(left, top),
        &row.view.intent.what,
        font.clone(),
        c.text_2,
        what_width.min((right - left) * 0.5),
        0.0,
    );
    let wait_left = what.right() + theme.space.s8;
    line(
        painter,
        pos2(wait_left, top),
        wait,
        font,
        c.text_muted,
        right - wait_left,
        0.0,
    );
    ui.interact(
        Rect::from_min_max(rect.min, pos2(right, rect.bottom())),
        ui.scope_id().with(("approval-ended", row.view.id)),
        Sense::hover(),
    )
    .on_hover_text(format!("{}\n{wait}", row.view.intent.what));
    response.clicked().then_some(Act::Dismiss(row.view.id))
}

#[derive(Clone, Copy)]
struct Fit {
    columns: usize,
    pinned: bool,
    reveal: bool,
}

fn draw_entries(
    ui: &Ui,
    theme: &Theme,
    state: &ApprovalsState,
    left: f32,
    right: f32,
    top: f32,
    pinned: Option<ApprovalId>,
) -> (Option<Act>, f32) {
    let c = theme.colors;
    let m = Metrics::of(theme);
    let painter = ui.painter().clone();
    let mut y = top;
    let mut act = None;
    for entry in &state.stack.entries {
        let Some(row) = state.rows.get(entry.row) else {
            continue;
        };
        y += m.gap;
        painter.hline(
            (left - m.pad_x + 1.0)..=(right + m.pad_x - 1.0),
            y - m.gap / 2.0,
            Stroke::new(1.0, c.border),
        );
        if let Some(group) = &entry.group {
            line(
                &painter,
                pos2(left, y + m.gap),
                group,
                font_regular(theme.text.micro),
                c.text_muted,
                right - left,
                0.0,
            );
            y += m.group + m.gap;
        }
        let fit = Fit {
            columns: state.columns,
            pinned: pinned == Some(row.view.id),
            reveal: state.reveal == Some(row.view.id),
        };
        let row_height = if entry.open {
            m.card(row, state.columns)
        } else {
            m.collapsed
        };
        let row_rect = Rect::from_min_size(pos2(left, y), vec2(right - left, row_height));
        let shown = if entry.open {
            open_card(
                ui,
                theme,
                row_rect,
                row,
                &entry.wait,
                state.project_name(row.view.project),
                fit,
            )
        } else {
            if row.ended() {
                ended_row(ui, theme, row_rect, row, &entry.wait)
            } else {
                collapsed_row(ui, theme, row_rect, row)
            }
        };
        act = act.or(shown);
        y += row_height;
    }
    (act, y)
}

pub fn show_stack(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut ApprovalsState,
    current: Option<SessionId>,
    title: &str,
) -> Option<Decision> {
    if state.rows.is_empty() {
        return None;
    }
    state.prepare(current, title);
    let c = theme.colors;
    let m = Metrics::of(theme);
    let width = ui.available_width();
    let advance = text_width(
        ui.painter(),
        "0000000000",
        FontId::monospace(theme.text.meta),
    ) / 10.0;
    let columns = ((width - 4.0 * m.pad_x) / advance.max(1.0))
        .floor()
        .max(20.0) as usize;
    if state.columns != columns {
        state.columns = columns;
        ui.ctx().request_repaint();
    }
    let height = state.height(theme) - theme.space.s6;
    let rect = Rect::from_min_size(ui.cursor().min, vec2(width, height));
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r12),
        c.surface,
        Stroke::new(1.0, c.needs_border),
        StrokeKind::Inside,
    );
    let left = rect.left() + m.pad_x;
    let right = rect.right() - m.pad_x;
    let mut y = rect.top() + m.pad_y;
    let painter = ui.painter().clone();
    let dot = theme.sizes.chip_dot_small;
    painter.circle_filled(
        pos2(left + dot / 2.0, y + m.header / 2.0),
        dot / 2.0,
        c.warn,
    );
    let title_left = left + dot + theme.space.s8;
    let header = line(
        &painter,
        pos2(title_left, y),
        &state.stack.header,
        font_semibold(theme.text.small),
        c.needs_text,
        right - title_left,
        0.0,
    );
    let note_font = font_regular(theme.text.meta);
    let note_left = header.right() + theme.space.s8;
    let note_width = text_width(&painter, HEADER_NOTE, note_font.clone()).min(right - note_left);
    if state.rows.iter().any(ApprovalRow::live) {
        line(
            &painter,
            pos2(
                right - note_width,
                y + (m.header - theme.text.meta * theme.text.line) / 2.0,
            ),
            HEADER_NOTE,
            note_font,
            c.text_muted,
            note_width,
            0.0,
        );
    }
    y += m.header;
    let scrolls = state.natural_height(theme) - theme.space.s6 > height + 0.5;
    let act = if scrolls {
        let pinned = state.decided_below(theme, rect.bottom() - m.pad_y - y);
        let foot = match pinned {
            Some(_) => m.pad_y + m.button + m.gap,
            None => theme.space.s2,
        };
        let view = Rect::from_min_max(
            pos2(rect.left(), y),
            pos2(rect.right(), rect.bottom() - foot),
        );
        let mut scroll_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(view)
                .ui_stack_info(crate::kit::stack_fill(c.surface)),
        );
        crate::settings::kit::soft_fade(&mut scroll_ui, theme);
        let shown: &ApprovalsState = state;
        let scrolled = egui::ScrollArea::vertical()
            .id_salt("approvals-stack")
            .auto_shrink([false, false])
            .show(&mut scroll_ui, |ui| {
                let top = ui.cursor().top();
                let id = pinned.map(|row| row.view.id);
                let (act, end) = draw_entries(ui, theme, shown, left, right, top, id);
                ui.allocate_space(vec2(1.0, end - top + m.pad_y));
                act
            });
        let offset = scrolled.state.clamped_offset().y;
        let decided = pinned.and_then(|row| {
            let center = pos2(right, rect.bottom() - m.pad_y - m.button / 2.0);
            decide_row(ui, &painter, theme, row, left, center)
        });
        let act = decided.or(scrolled.inner);
        if state.offset != offset {
            state.offset = offset;
            ui.ctx().request_repaint();
        }
        act
    } else {
        state.offset = 0.0;
        draw_entries(ui, theme, state, left, right, y, None).0
    };
    state.reveal = None;
    ui.allocate_rect(rect, Sense::hover());
    ui.add_space((theme.space.s6 - ui.spacing().item_spacing.y).max(0.0));
    match act? {
        Act::Decide(decision) => Some(decision),
        Act::Select(id) => {
            state.select(id);
            ui.ctx().request_repaint();
            None
        }
        Act::Dismiss(id) => {
            state.dismiss(id);
            ui.ctx().request_repaint();
            None
        }
        Act::Chooser(id) => {
            state.toggle_rule(id);
            state.reveal = Some(id);
            ui.ctx().request_repaint();
            None
        }
        Act::Scope(id, scope) => {
            state.set_scope(id, scope);
            ui.ctx().request_repaint();
            None
        }
    }
}
