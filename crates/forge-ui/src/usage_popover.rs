use egui::{
    Align2, Area, CornerRadius, FontId, Frame, Id, Key, Margin, Order, Rect, ScrollArea, Sense,
    Stroke, Ui, pos2, vec2,
};
use forge_core::SessionId;
use forge_core::hydra::HeadId;
use forge_core::ipc::PersonTarget;
use forge_core::surface::info::{USAGE_LIMITS, USAGE_LIMITS_REFRESH};
use forge_core::views_m8::{EngineLimits, LimitWindow, PlanLimitsView, UsageWindow};
use serde::Deserialize;
use serde_json::json;

use crate::agent::state::AgentState;
use crate::agent::{AgentPort, PortCommandId, PortEvent, PortOutcome};
use crate::drive::mark::AgentControl;
use crate::heads::model::HeadsModel;
use crate::kit::{Seg, StateDot};
use crate::settings::kit::{Tone, face, interaction, paint_face};
use crate::team_panel::{engine_effort, head_dot, lead_label};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

pub const RESOURCE: &str = "usage.agents";
pub fn popover_order() -> Order {
    Order::Foreground
}

pub fn popover_fades_in() -> bool {
    false
}

pub fn frame_fill(theme: &Theme) -> egui::Color32 {
    theme.colors.surface
}

pub const NOT_REPORTED: &str = "not reported";
const POPOVER_WIDTH: f32 = 470.0;
const STALE_MS: i64 = 5 * 60 * 1000;
const PAD: f32 = 16.0;
const DOT: f32 = 9.0;
const WINDOW_ROW: f32 = 24.0;
const WINDOW_LABEL: f32 = 52.0;
const WINDOW_LEFT: f32 = 62.0;
const WINDOW_RESET: f32 = 104.0;
const WINDOW_BAR: f32 = 6.0;
const LOW_LEFT: u8 = 20;
const CHECK_BUTTON: f32 = 28.0;
const SIDES: [Side; 2] = [Side::Plan, Side::Tokens];
const NOTHING_TO_ASK: &str =
    "No installed engine can be asked. Claude's limits arrive while it works.";
const REFRESH_SECONDS: f64 = 10.0;
const COL_IN: f32 = 64.0;
const COL_OUT: f32 = 56.0;
const COL_SHARE: f32 = 84.0;
const LIMIT_LABEL: f32 = 150.0;
const LIMIT_VALUE: f32 = 36.0;
const WINDOWS: [UsageWindow; 3] = [UsageWindow::Session, UsageWindow::Today, UsageWindow::Week];

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct RowData {
    pub who: String,
    pub label: String,
    #[serde(default)]
    pub engine: String,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub reported: bool,
    #[serde(default)]
    pub partial: bool,
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct LimitData {
    pub label: String,
    pub used_percent: u8,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct UsageData {
    pub rows: Vec<RowData>,
    pub total_in: u64,
    pub total_out: u64,
    #[serde(default)]
    pub limits: Vec<LimitData>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    #[default]
    Plan,
    Tokens,
}

pub fn side_from_name(name: &str) -> Option<Side> {
    crate::ui_state::from_name(&SIDES, name)
}

pub fn resets_text(resets_ms: i64, now_ms: i64) -> String {
    let minutes = (resets_ms - now_ms).max(0) / 60_000;
    let (days, hours, rest) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    if days > 0 {
        format!("resets in {days} d {hours} h")
    } else if hours > 0 {
        format!("resets in {hours} h {rest} m")
    } else {
        format!("resets in {} m", rest.max(1))
    }
}

pub fn ago_text(captured_ms: i64, now_ms: i64) -> String {
    let minutes = (now_ms - captured_ms).max(0) / 60_000;
    match minutes {
        0 => "just now".to_owned(),
        1..60 => format!("{minutes} min ago"),
        60..1440 => format!("{} h ago", minutes / 60),
        _ => format!("{} d ago", minutes / 1440),
    }
}

pub fn left_percent(window: &LimitWindow, now_ms: i64) -> Option<u8> {
    let used = window.used_percent?;
    let reset = window.resets_ms.is_some_and(|at| at <= now_ms);
    (!reset).then_some(100u8.saturating_sub(used))
}

pub fn unshared_line(engine: &EngineLimits) -> String {
    let today = match engine.tokens_today {
        Some(count) => format!("Used here today: {} tokens.", tokens_text(count)),
        None => "Tokens used here today are not known.".to_owned(),
    };
    let name = &engine.name;
    if engine.engine == "ollama" {
        format!("{name} runs on this computer, so it has no plan limits. {today}")
    } else {
        format!("Forge can't read {name}'s limits yet. {today}")
    }
}

fn waiting_line(engine: &EngineLimits, checking: bool) -> Option<String> {
    let name = &engine.name;
    if engine.engine == "claude" {
        Some(format!(
            "{name} shares its limits while it works. Nothing kept yet."
        ))
    } else if checking && engine.askable {
        Some("Checking\u{2026}".to_owned())
    } else if engine.problem.is_some() {
        None
    } else if engine.askable {
        Some("Not checked yet.".to_owned())
    } else {
        Some(format!("{name} is not installed."))
    }
}

fn stale_and_askable(view: &PlanLimitsView, now_ms: i64) -> bool {
    view.engines.iter().any(|engine| {
        engine.askable
            && engine.captured_ms.map_or(engine.problem.is_none(), |at| {
                now_ms.saturating_sub(at) >= STALE_MS
            })
    })
}

fn sample_limits(now_ms: i64) -> PlanLimitsView {
    const MINUTE: i64 = 60_000;
    let window = |label: &str, left: u8, minutes: i64| LimitWindow {
        label: label.to_owned(),
        used_percent: Some(100 - left),
        resets_ms: Some(now_ms + minutes * MINUTE + 30_000),
    };
    let engine = |id: &str, name: &str, ago: Option<i64>, windows, tokens_today| EngineLimits {
        engine: id.to_owned(),
        name: name.to_owned(),
        shares: id != "gemini",
        askable: id != "claude" && id != "gemini",
        captured_ms: ago.map(|minutes| now_ms - minutes * MINUTE),
        windows,
        tokens_today: Some(tokens_today),
        problem: None,
    };
    PlanLimitsView {
        engines: vec![
            engine(
                "claude",
                "Claude Code",
                Some(4),
                vec![window("5 hours", 62, 130), window("Week", 54, 4560)],
                421_100,
            ),
            engine(
                "codex",
                "Codex",
                Some(0),
                vec![window("5 hours", 78, 220), window("Week", 19, 7560)],
                393_000,
            ),
            engine(
                "devin",
                "Devin",
                Some(2),
                vec![window("Day", 71, 610), window("Week", 46, 4560)],
                212_000,
            ),
            engine("gemini", "Gemini", None, Vec::new(), 38_000),
        ],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Counts {
    Reported { input: u64, output: u64 },
    Partial { input: u64, output: u64 },
    NotReported,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayRow {
    pub lead: bool,
    pub head: Option<HeadId>,
    pub name: String,
    pub line: String,
    pub counts: Counts,
    pub share: Option<f32>,
}

pub fn window_param(window: UsageWindow) -> &'static str {
    match window {
        UsageWindow::Session => "session",
        UsageWindow::Today => "today",
        UsageWindow::Week => "week",
    }
}

fn window_index(window: UsageWindow) -> usize {
    WINDOWS
        .iter()
        .position(|known| *known == window)
        .unwrap_or(0)
}

pub fn window_from_name(name: &str) -> Option<UsageWindow> {
    crate::ui_state::from_name(&WINDOWS, name)
}

pub fn tokens_text(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 100_000 {
        format!("{}k", count / 1000)
    } else if count >= 1000 {
        let tenths = (count as f64 / 100.0).round() as u64;
        if tenths.is_multiple_of(10) {
            format!("{}k", tenths / 10)
        } else {
            format!("{}.{}k", tenths / 10, tenths % 10)
        }
    } else {
        count.to_string()
    }
}

fn head_number(who: &str) -> Option<i64> {
    who.strip_prefix("head ")
        .and_then(|rest| rest.trim().parse().ok())
}

pub fn display_rows(
    data: &UsageData,
    heads: Option<&HeadsModel>,
    lead_line: &str,
    engines: &[forge_core::ipc::EngineInfo],
) -> Vec<DisplayRow> {
    let whole = (data.total_in + data.total_out).max(1) as f32;
    data.rows
        .iter()
        .map(|row| {
            let lead = row.who == "lead";
            let head = head_number(&row.who).map(HeadId);
            let counts = match (row.reported, row.partial) {
                (true, _) => Counts::Reported {
                    input: row.input.unwrap_or(0),
                    output: row.output.unwrap_or(0),
                },
                (false, true) => Counts::Partial {
                    input: row.input.unwrap_or(0),
                    output: row.output.unwrap_or(0),
                },
                (false, false) => Counts::NotReported,
            };
            let share = match counts {
                Counts::Reported { input, output } | Counts::Partial { input, output } => {
                    Some((input + output) as f32 / whole)
                }
                Counts::NotReported => None,
            };
            let name = match (lead, &row.role) {
                (true, _) => "Lead".to_owned(),
                (false, Some(role)) => format!("{} \u{b7} {role}", row.label),
                (false, None) => row.label.clone(),
            };
            let live = head
                .and_then(|id| heads.and_then(|model| model.head(id)))
                .map(|head| engine_effort(&head.row, engines));
            let mut line = if lead && row.engine.is_empty() {
                lead_line.to_owned()
            } else {
                live.unwrap_or_else(|| row.engine.clone())
            };
            if matches!(counts, Counts::Partial { .. }) {
                if !line.is_empty() {
                    line.push_str(" \u{b7} ");
                }
                line.push_str("partly reported");
            }
            DisplayRow {
                lead,
                head,
                name,
                line,
                counts,
                share,
            }
        })
        .collect()
}

pub fn limit_rows(data: &UsageData) -> Vec<(String, f32)> {
    data.limits
        .iter()
        .map(|limit| {
            (
                limit.label.clone(),
                f32::from(limit.used_percent.min(100)) / 100.0,
            )
        })
        .collect()
}

pub fn sample_data() -> UsageData {
    let row = |who: &str, label: &str, role: Option<&str>, engine: &str, input, output| RowData {
        who: who.to_owned(),
        label: label.to_owned(),
        engine: engine.to_owned(),
        input: Some(input),
        output: Some(output),
        reported: true,
        partial: false,
        role: role.map(str::to_owned),
    };
    UsageData {
        rows: vec![
            row("lead", "Lead", None, "", 412_000, 9_100),
            row(
                "head 1",
                "Head 1",
                Some("worker"),
                "Codex \u{b7} medium",
                168_000,
                4_200,
            ),
            row(
                "head 2",
                "Head 2",
                Some("tester"),
                "Codex \u{b7} medium",
                214_000,
                6_800,
            ),
            row(
                "head 3",
                "Head 3",
                Some("reviewer"),
                "Codex \u{b7} medium \u{b7} not started",
                0,
                0,
            ),
        ],
        total_in: 794_000,
        total_out: 20_100,
        limits: vec![
            LimitData {
                label: "Claude plan, this week".to_owned(),
                used_percent: 46,
            },
            LimitData {
                label: "Codex, 5 hour window".to_owned(),
                used_percent: 22,
            },
        ],
    }
}

#[derive(Debug)]
pub struct UsagePopover {
    pub open: bool,
    pub window: UsageWindow,
    data: Option<UsageData>,
    pending: Option<PortCommandId>,
    pending_key: Option<(SessionId, UsageWindow)>,
    data_key: Option<(SessionId, UsageWindow)>,
    asked: Option<(SessionId, UsageWindow)>,
    asked_at: f64,
    error: Option<String>,
    sample: bool,
    pub side: Side,
    limits: Option<PlanLimitsView>,
    limits_pending: Option<PortCommandId>,
    limits_asked_at: f64,
    limits_error: Option<String>,
    checking: Option<PortCommandId>,
    checked_on_open: bool,
    want_check: bool,
}

impl Default for UsagePopover {
    fn default() -> Self {
        UsagePopover {
            open: false,
            window: UsageWindow::Session,
            data: None,
            pending: None,
            pending_key: None,
            data_key: None,
            asked: None,
            asked_at: f64::NEG_INFINITY,
            error: None,
            sample: false,
            side: Side::Plan,
            limits: None,
            limits_pending: None,
            limits_asked_at: f64::NEG_INFINITY,
            limits_error: None,
            checking: None,
            checked_on_open: false,
            want_check: false,
        }
    }
}

impl UsagePopover {
    pub fn sample() -> Self {
        UsagePopover {
            data: Some(sample_data()),
            limits: Some(sample_limits(forge_core::now_ms())),
            sample: true,
            ..UsagePopover::default()
        }
    }

    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    pub fn set_window(&mut self, window: UsageWindow) {
        self.window = window;
    }

    pub fn current_data(&self, lead: Option<SessionId>) -> Option<&UsageData> {
        let data = self.data.as_ref()?;
        let fresh = self
            .data_key
            .is_some_and(|key| Some(key) == lead.map(|lead| (lead, self.window)));
        (self.sample || fresh).then_some(data)
    }

    pub fn set_side(&mut self, side: Side) {
        self.side = side;
    }

    pub fn checking(&self) -> bool {
        self.checking.is_some()
    }

    pub fn request_check(&mut self) {
        self.want_check = true;
    }

    fn take_check(&mut self) -> bool {
        let want = std::mem::take(&mut self.want_check);
        want && !self.sample && self.checking.is_none()
    }

    pub fn ring_fraction(&self) -> Option<f32> {
        if let Some(view) = self.limits.as_ref().filter(|_| !self.sample) {
            let now = forge_core::now_ms();
            let top = view
                .engines
                .iter()
                .flat_map(|engine| &engine.windows)
                .filter_map(|window| left_percent(window, now))
                .map(|left| 100 - left)
                .max();
            if let Some(top) = top {
                return Some(f32::from(top) / 100.0);
            }
        }
        let data = self.data.as_ref()?;
        let top = data.limits.iter().map(|limit| limit.used_percent).max()?;
        Some(f32::from(top.min(100)) / 100.0)
    }

    pub fn next_request(&mut self, lead: Option<SessionId>, now: f64) -> Option<serde_json::Value> {
        if !self.open || self.sample || self.side != Side::Tokens || self.pending.is_some() {
            return None;
        }
        let lead = lead?;
        let key = (lead, self.window);
        let stale = self.asked != Some(key) || now - self.asked_at >= REFRESH_SECONDS;
        if !stale {
            return None;
        }
        if self.asked != Some(key) {
            self.error = None;
        }
        self.asked = Some(key);
        self.asked_at = now;
        Some(json!({"session": lead.0, "window": window_param(self.window)}))
    }

    pub fn pump(
        &mut self,
        port: &mut dyn AgentPort,
        person: PersonTarget,
        lead: Option<SessionId>,
        now: f64,
    ) {
        if let Some(params) = self.next_request(lead, now) {
            self.pending = Some(port.read(RESOURCE, params, person));
            self.pending_key = self.asked;
        }
        if self.next_limits_read(now) {
            self.limits_pending = Some(port.read(USAGE_LIMITS, json!({}), person));
        }
        if self.take_check() {
            self.limits_error = None;
            self.checking = Some(port.act(USAGE_LIMITS_REFRESH, json!({}), person));
        }
    }

    fn next_limits_read(&mut self, now: f64) -> bool {
        if !self.open || self.side != Side::Plan {
            self.checked_on_open = false;
            self.limits_asked_at = f64::NEG_INFINITY;
            return false;
        }
        let due = now - self.limits_asked_at >= REFRESH_SECONDS;
        if self.sample || self.limits_pending.is_some() || !due {
            return false;
        }
        self.limits_asked_at = now;
        true
    }

    pub fn on_event(&mut self, event: &PortEvent) {
        let PortEvent::Command { id, result, .. } = event else {
            return;
        };
        if self.checking == Some(*id) {
            self.checking = None;
            self.limits_asked_at = f64::NEG_INFINITY;
            if let Err(message) = result {
                self.limits_error = Some(message.clone());
            }
            return;
        }
        if self.limits_pending == Some(*id) {
            self.limits_pending = None;
            match result {
                Ok(PortOutcome::Read { outcome, .. }) => {
                    match crate::agent::port::decode_view::<PlanLimitsView>(outcome) {
                        Ok(view) => self.limits_arrived(view, forge_core::now_ms()),
                        Err(message) => self.limits_error = Some(message),
                    }
                }
                Ok(_) => {}
                Err(message) => self.limits_error = Some(message.clone()),
            }
            return;
        }
        if self.pending != Some(*id) {
            return;
        }
        self.pending = None;
        let key = self.pending_key.take();
        match result {
            Ok(PortOutcome::Read { outcome, .. }) => {
                match crate::agent::port::decode_view::<UsageData>(outcome) {
                    Ok(data) => {
                        self.data = Some(data);
                        self.data_key = key;
                        self.error = None;
                    }
                    Err(message) => self.error = Some(message),
                }
            }
            Ok(_) => {}
            Err(message) => self.error = Some(message.clone()),
        }
    }

    fn limits_arrived(&mut self, view: PlanLimitsView, now_ms: i64) {
        if !self.checked_on_open && self.open {
            self.checked_on_open = true;
            self.want_check |= stale_and_askable(&view, now_ms);
        }
        self.limits = Some(view);
    }
}

fn row_height(theme: &Theme) -> f32 {
    theme.sizes.row + theme.space.s6
}

fn header_height(theme: &Theme) -> f32 {
    theme.sizes.row + theme.space.s10
}

fn columns_height(theme: &Theme) -> f32 {
    theme.sizes.seg_item
}

fn total_height(theme: &Theme) -> f32 {
    theme.sizes.row + theme.space.s2
}

fn limits_height(theme: &Theme, limits: usize) -> f32 {
    if limits == 0 {
        return 0.0;
    }
    let line = (theme.text.dense * theme.text.line).ceil();
    theme.space.s10
        + theme.space.s12
        + limits as f32 * line
        + limits.saturating_sub(1) as f32 * (theme.space.s6 + 1.0)
}

pub struct UsageOutput {
    pub close: bool,
    pub window: Option<UsageWindow>,
    pub side: Option<Side>,
    pub check: bool,
}

fn mono(theme: &Theme) -> FontId {
    FontId::monospace(theme.text.small)
}

pub fn show_usage(
    ctx: &egui::Context,
    theme: &Theme,
    state: &AgentState,
    popover: &UsagePopover,
    anchor: egui::Pos2,
    button: Rect,
    title: &str,
) -> UsageOutput {
    let c = theme.colors;
    let mut output = UsageOutput {
        close: false,
        window: None,
        side: None,
        check: false,
    };
    let lead = state.selected;
    let heads = lead.and_then(|lead| state.heads.get(&lead));
    let lead_line = lead
        .map(|lead| {
            let (model, effort) = lead_label(state, lead);
            match effort {
                Some(effort) => format!("{model} \u{b7} {effort}"),
                None => model,
            }
        })
        .unwrap_or_default();
    let shown = popover.current_data(lead);
    let rows = shown
        .map(|data| display_rows(data, heads, &lead_line, &state.engines))
        .unwrap_or_default();
    let limits = shown.map(limit_rows).unwrap_or_default();
    let shadow = ctx.global_style().visuals.popup_shadow;
    let sub = title.to_owned();
    let max_rows_height = ctx.content_rect().height() * 0.55;
    let response = Area::new(Id::NULL.with("forge.usage.popover"))
        .order(popover_order())
        .fade_in(popover_fades_in())
        .fixed_pos(anchor)
        .pivot(Align2::LEFT_BOTTOM)
        .constrain(true)
        .show(ctx, |ui| {
            Frame::new()
                .fill(frame_fill(theme))
                .stroke(Stroke::new(1.0, c.border_strong))
                .corner_radius(CornerRadius::same(theme.radii.r14))
                .shadow(shadow)
                .inner_margin(Margin::ZERO)
                .show(ui, |ui| {
                    ui.set_width(POPOVER_WIDTH);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    title_row(ui, theme, popover, &mut output);
                    if popover.side == Side::Plan {
                        plan_side(ui, theme, popover);
                        return;
                    }
                    header(ui, theme, &sub, popover, &mut output);
                    match (&shown, &popover.error) {
                        (None, Some(error)) => {
                            note(ui, theme, &format!("Could not read usage: {error}"))
                        }
                        (None, None) if lead.is_none() => {
                            note(ui, theme, "Select a session to see its usage.");
                        }
                        (None, None) => note(ui, theme, "Reading usage\u{2026}"),
                        (Some(data), _) => {
                            columns(ui, theme);
                            ScrollArea::vertical()
                                .max_height(max_rows_height)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    for row in &rows {
                                        usage_row(ui, theme, row, heads);
                                    }
                                });
                            total_row(ui, theme, data, &rows);
                            limits_block(ui, theme, &limits);
                        }
                    }
                });
        });
    let rect = response.response.rect;
    let (pressed_outside, escape) = ctx.input(|input| {
        let outside = input.pointer.any_pressed()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|at| !rect.contains(at) && !button.contains(at));
        (outside, input.key_pressed(Key::Escape))
    });
    if pressed_outside || escape {
        if escape {
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape));
        }
        output.close = true;
    }
    output
}

fn title_row(ui: &mut Ui, theme: &Theme, popover: &UsagePopover, output: &mut UsageOutput) {
    let c = theme.colors;
    let (rect, _) =
        ui.allocate_exact_size(vec2(POPOVER_WIDTH, header_height(theme)), Sense::hover());
    let painter = ui.painter().clone();
    let title = painter.layout_no_wrap(
        "Usage".to_owned(),
        font_semibold(theme.text.session_title),
        c.text,
    );
    painter.galley(
        pos2(rect.left() + PAD, rect.center().y - title.size().y / 2.0),
        title.clone(),
        c.text,
    );
    if popover.sample {
        painter.text(
            pos2(
                rect.left() + PAD + title.size().x + theme.space.s8,
                rect.center().y,
            ),
            Align2::LEFT_CENTER,
            "sample data",
            font_regular(theme.text.small),
            c.text_muted,
        );
    }
    let mut right = rect.right() - theme.space.s14;
    if popover.side == Side::Plan {
        let button = Rect::from_min_size(
            pos2(right - CHECK_BUTTON, rect.center().y - CHECK_BUTTON / 2.0),
            vec2(CHECK_BUTTON, CHECK_BUTTON),
        );
        check_button(ui, theme, popover, button, output);
        right = button.left() - theme.space.s10;
    }
    let items = [("plan", "Plan"), ("tokens", "Tokens")];
    let index = SIDES.iter().position(|side| *side == popover.side);
    let seg = Seg::new("usage.side", &items, index);
    let width = seg.natural_width(ui, theme);
    let height = theme.sizes.seg_item + theme.sizes.seg_pad * 2.0;
    let seg_rect = Rect::from_min_size(
        pos2(right - width, rect.center().y - height / 2.0),
        vec2(width, height),
    );
    let mut seg_ui = ui.new_child(egui::UiBuilder::new().max_rect(seg_rect));
    if let Some(index) = seg.show(&mut seg_ui, theme) {
        output.side = SIDES.get(index).copied();
    }
}

fn check_button(
    ui: &mut Ui,
    theme: &Theme,
    popover: &UsagePopover,
    rect: Rect,
    output: &mut UsageOutput,
) {
    let c = theme.colors;
    let busy = popover.checking();
    let askable = popover.sample
        || popover
            .limits
            .as_ref()
            .is_some_and(|view| view.engines.iter().any(|engine| engine.askable));
    let off = if busy {
        Some("Checking now")
    } else {
        (!askable).then_some(NOTHING_TO_ASK)
    };
    let sense = if off.is_some() {
        Sense::hover()
    } else {
        Sense::click()
    };
    let response = ui.interact(rect, ui.scope_id().with("usage.check"), sense);
    let state = off.is_none().then(|| interaction(&response));
    paint_face(ui.painter(), theme, rect, face(theme, Tone::Plain, state));
    let glyph = Rect::from_center_size(rect.center(), vec2(16.0, 16.0));
    if busy {
        egui::Spinner::new().color(c.text_2).paint_at(ui, glyph);
    } else {
        let ink = if off.is_some() {
            c.text_disabled
        } else {
            c.text_2
        };
        crate::icons::REFRESH.paint(ui, glyph, ink);
    }
    let mut control = AgentControl::button("usage.check", "Check again")
        .action(USAGE_LIMITS_REFRESH)
        .protected();
    if let Some(reason) = off {
        control = control.disabled(reason);
    }
    control.attach(ui, &response);
    let clicked = response.clicked();
    response.on_hover_text(off.unwrap_or("Check again"));
    output.check |= clicked;
}

fn wrapped(ui: &mut Ui, theme: &Theme, text: &str, ink: egui::Color32) {
    let galley = ui.painter().layout(
        text.to_owned(),
        font_regular(theme.text.small),
        ink,
        POPOVER_WIDTH - PAD * 2.0,
    );
    let (rect, response) = ui.allocate_exact_size(
        vec2(POPOVER_WIDTH, galley.size().y + theme.space.s4),
        Sense::hover(),
    );
    ui.painter().galley(
        pos2(rect.left() + PAD, rect.top() + theme.space.s2),
        galley,
        ink,
    );
    AgentControl::info(format!("usage.line.{text}"), text).attach(ui, &response);
}

fn plan_side(ui: &mut Ui, theme: &Theme, popover: &UsagePopover) {
    let c = theme.colors;
    let now = forge_core::now_ms();
    let top = ui.cursor().top();
    hairline(ui, theme, top);
    if let Some(error) = &popover.limits_error {
        ui.add_space(theme.space.s10);
        wrapped(
            ui,
            theme,
            &format!("Could not read the plan limits: {error}"),
            c.warn,
        );
        ui.add_space(theme.space.s10);
    }
    let Some(view) = &popover.limits else {
        if popover.limits_error.is_none() {
            note(ui, theme, "Reading plan limits\u{2026}");
        }
        return;
    };
    if view.engines.is_empty() {
        note(ui, theme, "No engine is installed or was used today.");
    }
    let max_height = (ui.ctx().content_rect().height() - 190.0).max(120.0);
    ScrollArea::vertical()
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for (index, engine) in view.engines.iter().enumerate() {
                if index > 0 {
                    let y = ui.cursor().top();
                    hairline(ui, theme, y);
                }
                engine_block(ui, theme, engine, popover.checking(), now);
            }
        });
    let foot = "Tokens shows who used what, per agent.";
    let (rect, _) = ui.allocate_exact_size(vec2(POPOVER_WIDTH, row_height(theme)), Sense::hover());
    hairline(ui, theme, rect.top());
    ui.painter().text(
        pos2(rect.left() + PAD, rect.center().y),
        Align2::LEFT_CENTER,
        foot,
        font_regular(theme.text.small),
        c.text_muted,
    );
}

fn engine_dot(theme: &Theme, engine: &str) -> egui::Color32 {
    let c = theme.colors;
    match engine {
        "claude" => c.accent,
        "codex" => c.ok,
        "gemini" => c.warn,
        _ => c.review,
    }
}

fn engine_block(ui: &mut Ui, theme: &Theme, engine: &EngineLimits, checking: bool, now: i64) {
    let c = theme.colors;
    ui.add_space(theme.space.s12);
    let line = (theme.text.base * theme.text.line).ceil();
    let (rect, _) = ui.allocate_exact_size(vec2(POPOVER_WIDTH, line), Sense::hover());
    let painter = ui.painter().clone();
    painter.circle_filled(
        pos2(rect.left() + PAD + DOT / 2.0, rect.center().y),
        DOT / 2.0,
        engine_dot(theme, &engine.engine),
    );
    painter.text(
        pos2(rect.left() + PAD + DOT + theme.space.s8, rect.center().y),
        Align2::LEFT_CENTER,
        &engine.name,
        font_semibold(theme.text.base),
        c.text,
    );
    let when = if checking && engine.askable {
        Some("checking\u{2026}".to_owned())
    } else {
        engine.captured_ms.map(|at| ago_text(at, now))
    };
    if let Some(when) = when {
        painter.text(
            pos2(rect.right() - PAD, rect.center().y),
            Align2::RIGHT_CENTER,
            when,
            font_regular(theme.text.small),
            c.text_muted,
        );
    }
    ui.add_space(theme.space.s6);
    if !engine.shares {
        wrapped(ui, theme, &unshared_line(engine), c.text_muted);
    } else if engine.windows.is_empty()
        && let Some(waiting) = waiting_line(engine, checking)
    {
        wrapped(ui, theme, &waiting, c.text_muted);
    }
    for window in &engine.windows {
        window_row(ui, theme, engine, window, now);
    }
    if let Some(problem) = &engine.problem {
        let kept = if engine.windows.is_empty() {
            ""
        } else {
            " The values above are the last known."
        };
        wrapped(ui, theme, &format!("{problem}{kept}"), c.warn);
    }
    ui.add_space(theme.space.s12);
}

fn window_row(ui: &mut Ui, theme: &Theme, engine: &EngineLimits, window: &LimitWindow, now: i64) {
    let c = theme.colors;
    let (rect, response) = ui.allocate_exact_size(vec2(POPOVER_WIDTH, WINDOW_ROW), Sense::hover());
    let painter = ui.painter().clone();
    let gap = theme.space.s10;
    let y = rect.center().y;
    let label = painter.layout_no_wrap(
        window.label.clone(),
        font_regular(theme.text.dense),
        c.text_2,
    );
    let label_width = label.size().x.max(WINDOW_LABEL);
    painter.galley(
        pos2(rect.left() + PAD, y - label.size().y / 2.0),
        label,
        c.text_2,
    );
    let bar_left = rect.left() + PAD + label_width + gap;
    let right = rect.right() - PAD;
    let said = match left_percent(window, now) {
        Some(left) => {
            let value_right = right - WINDOW_RESET - gap;
            let bar = Rect::from_min_max(
                pos2(bar_left, y - WINDOW_BAR / 2.0),
                pos2(value_right - WINDOW_LEFT - gap, y + WINDOW_BAR / 2.0),
            );
            painter.rect_filled(bar, CornerRadius::same(3), c.border);
            let fill = if left < LOW_LEFT { c.warn } else { c.accent };
            painter.rect_filled(
                Rect::from_min_size(
                    bar.min,
                    vec2(bar.width() * f32::from(left) / 100.0, bar.height()),
                ),
                CornerRadius::same(3),
                fill,
            );
            painter.text(
                pos2(value_right, y),
                Align2::RIGHT_CENTER,
                format!("{left}% left"),
                font_semibold(theme.text.dense),
                c.text,
            );
            let resets = window
                .resets_ms
                .map(|at| resets_text(at, now))
                .unwrap_or_default();
            painter.text(
                pos2(right, y),
                Align2::RIGHT_CENTER,
                &resets,
                font_regular(theme.text.small),
                c.text_muted,
            );
            format!("{left}% left {resets}")
        }
        None => {
            let said = if engine.engine == "claude" {
                "Reset. Refreshes when Claude next works"
            } else {
                "Reset. Check again to see it"
            };
            painter.text(
                pos2(bar_left, y),
                Align2::LEFT_CENTER,
                said,
                font_regular(theme.text.small),
                c.text_muted,
            );
            said.to_owned()
        }
    };
    let line = format!("{} {}: {said}", engine.name, window.label);
    AgentControl::info(format!("usage.{}.{}", engine.engine, window.label), line)
        .attach(ui, &response);
}

fn header(ui: &mut Ui, theme: &Theme, sub: &str, popover: &UsagePopover, output: &mut UsageOutput) {
    let c = theme.colors;
    let (rect, _) =
        ui.allocate_exact_size(vec2(POPOVER_WIDTH, header_height(theme)), Sense::hover());
    hairline(ui, theme, rect.top());
    let painter = ui.painter().clone();
    let pad = theme.space.s14;
    let items = [
        ("session", "Session"),
        ("today", "Today"),
        ("week", "7 days"),
    ];
    let seg_height = theme.sizes.seg_item + theme.sizes.seg_pad * 2.0;
    let seg_width = items
        .iter()
        .map(|(_, label)| {
            crate::theme::text_width(&painter, label, font_medium(theme.text.button))
                + (theme.space.s10 + 1.0) * 2.0
        })
        .sum::<f32>()
        + theme.space.s2 * 2.0
        + theme.sizes.seg_pad * 2.0;
    let seg_rect = Rect::from_min_size(
        pos2(
            rect.right() - theme.space.s10 - seg_width,
            rect.center().y - seg_height / 2.0,
        ),
        vec2(seg_width, seg_height),
    );
    let sub_left = rect.left() + pad;
    let sub_text = crate::elide::one_line(
        &painter,
        sub,
        font_regular(theme.text.small),
        c.text_muted,
        seg_rect.left() - theme.space.s8 - sub_left,
    );
    painter.galley(
        pos2(sub_left, rect.center().y - sub_text.size().y / 2.0),
        sub_text,
        c.text_muted,
    );
    let mut seg_ui = ui.new_child(egui::UiBuilder::new().max_rect(seg_rect));
    if let Some(index) = Seg::new("usage.window", &items, Some(window_index(popover.window)))
        .show(&mut seg_ui, theme)
    {
        output.window = WINDOWS.get(index).copied();
    }
}

fn note(ui: &mut Ui, theme: &Theme, text: &str) {
    let c = theme.colors;
    let (rect, _) = ui.allocate_exact_size(vec2(POPOVER_WIDTH, row_height(theme)), Sense::hover());
    hairline(ui, theme, rect.top());
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        font_regular(theme.text.dense),
        c.text_muted,
    );
    ui.painter().galley(
        pos2(
            rect.left() + theme.space.s14,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        c.text_muted,
    );
}

fn hairline(ui: &Ui, theme: &Theme, y: f32) {
    let x = ui.max_rect().x_range();
    ui.painter()
        .hline(x, y, Stroke::new(1.0, theme.colors.border));
}

fn columns(ui: &mut Ui, theme: &Theme) {
    let c = theme.colors;
    let (rect, _) =
        ui.allocate_exact_size(vec2(POPOVER_WIDTH, columns_height(theme)), Sense::hover());
    hairline(ui, theme, rect.top());
    let painter = ui.painter().clone();
    let font = font_regular(theme.text.meta);
    let pad = theme.space.s14;
    let gap = theme.space.s10;
    let right = rect.right() - pad;
    let out_right = right - COL_SHARE - gap;
    let in_right = out_right - COL_OUT - gap;
    let paint = |text: &str, at_x: f32, align: Align2| {
        painter.text(
            pos2(at_x, rect.center().y),
            align,
            text,
            font.clone(),
            c.text_muted,
        );
    };
    paint("Agent", rect.left() + pad, Align2::LEFT_CENTER);
    paint("In", in_right, Align2::RIGHT_CENTER);
    paint("Out", out_right, Align2::RIGHT_CENTER);
    paint("Share", right - COL_SHARE, Align2::LEFT_CENTER);
}

fn usage_row(ui: &mut Ui, theme: &Theme, row: &DisplayRow, heads: Option<&HeadsModel>) {
    let c = theme.colors;
    let (rect, _) = ui.allocate_exact_size(vec2(POPOVER_WIDTH, row_height(theme)), Sense::hover());
    hairline(ui, theme, rect.top());
    let painter = ui.painter().clone();
    let pad = theme.space.s14;
    let gap = theme.space.s10;
    let dim = matches!(row.counts, Counts::NotReported);
    let ink = if dim { c.text_muted } else { c.text };
    let side = StateDot::size(theme);
    let dot_centre = pos2(rect.left() + pad + side / 2.0, rect.center().y);
    if row.lead {
        painter.rect_filled(
            Rect::from_center_size(dot_centre, vec2(side, side)),
            CornerRadius::same(2),
            c.accent,
        );
    } else {
        let dot = row
            .head
            .and_then(|id| heads.and_then(|model| model.head(id)))
            .map_or(StateDot::Idle, head_dot);
        dot.paint(&painter, dot_centre, theme);
    }
    let right = rect.right() - pad;
    let out_right = right - COL_SHARE - gap;
    let in_right = out_right - COL_OUT - gap;
    let text_left = rect.left() + pad + side + gap;
    let room = in_right - COL_IN - gap - text_left;
    let name = crate::elide::one_line(
        &painter,
        &row.name,
        font_medium(theme.text.dense),
        ink,
        room,
    );
    let line = crate::elide::one_line(
        &painter,
        &row.line,
        font_regular(theme.text.meta),
        c.text_muted,
        room,
    );
    let block = name.size().y
        + if row.line.is_empty() {
            0.0
        } else {
            line.size().y
        };
    let top = rect.center().y - block / 2.0;
    painter.galley(pos2(text_left, top), name.clone(), ink);
    if !row.line.is_empty() {
        painter.galley(pos2(text_left, top + name.size().y), line, c.text_muted);
    }
    match row.counts {
        Counts::Reported { input, output } | Counts::Partial { input, output } => {
            painter.text(
                pos2(in_right, rect.center().y),
                Align2::RIGHT_CENTER,
                tokens_text(input),
                mono(theme),
                ink,
            );
            painter.text(
                pos2(out_right, rect.center().y),
                Align2::RIGHT_CENTER,
                tokens_text(output),
                mono(theme),
                ink,
            );
        }
        Counts::NotReported => {
            painter.text(
                pos2(out_right, rect.center().y),
                Align2::RIGHT_CENTER,
                NOT_REPORTED,
                font_regular(theme.text.meta),
                c.text_muted,
            );
        }
    }
    if let Some(share) = row.share {
        let bar = Rect::from_min_size(
            pos2(right - COL_SHARE, rect.center().y - theme.space.s6 / 2.0),
            vec2(COL_SHARE, theme.space.s6),
        );
        painter.rect_filled(bar, CornerRadius::same(3), c.panel);
        let fill = Rect::from_min_size(
            bar.min,
            vec2(bar.width() * share.clamp(0.0, 1.0), bar.height()),
        );
        if fill.width() > 0.0 {
            painter.rect_filled(
                fill,
                CornerRadius::same(3),
                if row.lead { c.accent } else { c.text_2 },
            );
        }
    }
}

fn total_row(ui: &mut Ui, theme: &Theme, data: &UsageData, rows: &[DisplayRow]) {
    let c = theme.colors;
    let (rect, _) =
        ui.allocate_exact_size(vec2(POPOVER_WIDTH, total_height(theme)), Sense::hover());
    hairline(ui, theme, rect.top());
    let painter = ui.painter().clone();
    let pad = theme.space.s14;
    let gap = theme.space.s10;
    let right = rect.right() - pad;
    let out_right = right - COL_SHARE - gap;
    let in_right = out_right - COL_OUT - gap;
    let unreported = rows
        .iter()
        .filter(|row| matches!(row.counts, Counts::NotReported))
        .count();
    let mut label = format!(
        "Total, {} agent{}",
        rows.len(),
        if rows.len() == 1 { "" } else { "s" }
    );
    if unreported > 0 {
        label.push_str(&format!(" \u{b7} {unreported} not reported"));
    }
    painter.text(
        pos2(rect.left() + pad, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font_semibold(theme.text.dense),
        c.text,
    );
    painter.text(
        pos2(in_right, rect.center().y),
        Align2::RIGHT_CENTER,
        tokens_text(data.total_in),
        mono(theme),
        c.text,
    );
    painter.text(
        pos2(out_right, rect.center().y),
        Align2::RIGHT_CENTER,
        tokens_text(data.total_out),
        mono(theme),
        c.text,
    );
}

fn limits_block(ui: &mut Ui, theme: &Theme, limits: &[(String, f32)]) {
    if limits.is_empty() {
        return;
    }
    let c = theme.colors;
    let (rect, _) = ui.allocate_exact_size(
        vec2(POPOVER_WIDTH, limits_height(theme, limits.len())),
        Sense::hover(),
    );
    let radius = f32::from(theme.radii.r12) - 1.0;
    ui.painter().rect_filled(
        rect.shrink2(vec2(1.0, 0.0)),
        CornerRadius {
            nw: 0,
            ne: 0,
            sw: radius as u8,
            se: radius as u8,
        },
        c.panel,
    );
    hairline(ui, theme, rect.top());
    let painter = ui.painter().clone();
    let pad = theme.space.s14;
    let line = (theme.text.dense * theme.text.line).ceil();
    let mut y = rect.top() + theme.space.s10;
    for (label, fraction) in limits {
        let centre = y + line / 2.0;
        painter.text(
            pos2(rect.left() + pad, centre),
            Align2::LEFT_CENTER,
            label,
            font_regular(theme.text.dense),
            c.text_2,
        );
        let value_right = rect.right() - pad;
        let bar_left = rect.left() + pad + LIMIT_LABEL + theme.space.s10;
        let bar_right = value_right - LIMIT_VALUE - theme.space.s10;
        let bar = Rect::from_min_max(
            pos2(bar_left, centre - theme.space.s6 / 2.0),
            pos2(bar_right, centre + theme.space.s6 / 2.0),
        );
        painter.rect_filled(bar, CornerRadius::same(3), c.bg);
        painter.rect_filled(
            Rect::from_min_size(bar.min, vec2(bar.width() * fraction, bar.height())),
            CornerRadius::same(3),
            c.accent,
        );
        painter.text(
            pos2(value_right, centre),
            Align2::RIGHT_CENTER,
            format!("{:.0}%", fraction * 100.0),
            mono(theme),
            c.text,
        );
        y += line + theme.space.s6 + 1.0;
    }
}
