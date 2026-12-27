//! IDE right panel: the Agent conversation or the Team panel.

use egui::{Align2, CornerRadius, Pos2, Rect, Sense, Stroke, Ui, vec2};
use forge_core::agent::SessionStatus;
use forge_core::{ProjectId, SessionId, now_ms};

use crate::agent::state::AgentState;
use crate::composer::{ComposerOutput, show_composer};
use crate::drive::AgentControl;
use crate::ide::switcher_view::{self, SwitcherOutput, show_strip};
use crate::kit::{Btn, Seg};
use crate::team_panel::{HeadsAction, show_team_compact};
use crate::theme::{Theme, font_regular};
use crate::transcript::{TranscriptAction, show_transcript_with};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RightTab {
    #[default]
    Agent,
    #[serde(alias = "Heads")]
    Team,
}

#[derive(Clone, Debug, Default)]
pub struct RightPanelOutput {
    pub composer: Option<(SessionId, ComposerOutput)>,
    pub approve_plan: Option<(SessionId, u32)>,
    pub rewind: Option<(SessionId, u32)>,
    pub new_session: bool,
    pub heads_actions: Vec<HeadsAction>,
    pub resend: Vec<(SessionId, TranscriptAction)>,
}

fn fallback_row(session: SessionId) -> forge_core::agent::SessionRow {
    let now = now_ms();
    forge_core::agent::SessionRow {
        session: forge_core::Session {
            id: session,
            project: ProjectId(0),
            title: String::new(),
            created_at_ms: now,
        },
        status: SessionStatus::Idle,
        last_active_ms: now,
        checkpoint: None,
        settings: forge_core::agent::SessionSettings::default(),
    }
}

fn agent_panel(ui: &mut Ui, theme: &Theme, state: &mut AgentState, rect: Rect) -> RightPanelOutput {
    let c = theme.colors;
    let mut output = RightPanelOutput::default();
    let Some(session_id) = state.selected else {
        // Without a project the button opens the folder picker (the shell decides).
        let (title, button_label) = if state.project.is_some() {
            ("No session selected", "New session")
        } else {
            ("Open a folder to start", crate::copy::MENU_OPEN_FOLDER)
        };
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            title,
            font_regular(theme.text.dense),
            c.text_muted,
        );
        let button_rect = Rect::from_center_size(
            rect.center() + vec2(0.0, theme.sizes.button),
            vec2(112.0, theme.sizes.button),
        );
        let response = ui.interact(
            button_rect,
            ui.scope_id().with("ide-start-session"),
            Sense::click(),
        );
        ui.painter().rect(
            button_rect,
            CornerRadius::same(theme.radii.r8),
            c.surface_2,
            Stroke::new(1.0, c.border_strong),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            button_rect.center(),
            Align2::CENTER_CENTER,
            button_label,
            font_regular(theme.text.small),
            c.text,
        );
        let control = AgentControl::button("ide.session.new", button_label);
        if state.project.is_some() {
            control.action("session.create").attach(ui, &response);
        } else {
            control.attach(ui, &response);
        }
        if response.clicked() {
            output.new_session = true;
        }
        return output;
    };

    state.switcher.mark_viewed(session_id);
    let title = state
        .sessions
        .iter()
        .find(|row| row.session.id == session_id)
        .map_or("", |row| row.session.title.as_str());
    state.approvals.prepare(Some(session_id), title);
    state.approvals.limit_to(rect.height(), None);
    let settings = state
        .sessions
        .iter()
        .find(|row| row.session.id == session_id)
        .map(|row| row.settings.clone())
        .unwrap_or_default();
    let attach_extra = state.session_ui.get(&session_id).map_or(0.0, |session_ui| {
        crate::composer::extra_height(ui, theme, &settings, &state.pairs, session_ui, rect.width())
    });
    let strip_height =
        crate::composer::lead_strip::height(theme, state.heads.get(&session_id), true);
    let estimate = crate::composer::place::BASE_ESTIMATE
        + state.approvals.height(theme)
        + attach_extra
        + strip_height;
    let reserve = crate::composer::place::reserve(ui.ctx(), "ide", session_id, estimate);
    let composer_height = reserve.height;
    let transcript_rect = Rect::from_min_max(
        rect.min,
        Pos2::new(rect.right(), rect.bottom() - composer_height),
    );
    let composer_rect = crate::composer::place::inset(
        theme,
        Rect::from_min_max(
            Pos2::new(rect.left(), rect.bottom() - composer_height),
            rect.max,
        ),
    );
    let mut transcript_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(transcript_rect)
            .layout(egui::Layout::top_down(egui::Align::LEFT))
            .ui_stack_info(crate::kit::stack_fill(theme.colors.panel)),
    );
    let project_root = state.project.as_ref().map(|project| project.root.clone());
    let mut reveal = None;
    let mut lesson_calls = Vec::new();
    let mut skill_asks = Vec::new();
    state.ui_for(session_id);
    let heads_env = state
        .heads
        .get(&session_id)
        .map(|heads| crate::transcript::HeadsEnv {
            lead: session_id,
            heads,
            now: now_ms(),
        });
    if let Some(session_ui) = state.session_ui.get_mut(&session_id) {
        session_ui.model.set_project_root(project_root.as_deref());
        if session_ui.model.blocks().is_empty() {
            transcript_ui.painter().text(
                transcript_rect.center(),
                Align2::CENTER_CENTER,
                "What should we work on?",
                font_regular(theme.text.dense),
                c.text_muted,
            );
        } else {
            let shown = show_transcript_with(
                &mut transcript_ui,
                &mut session_ui.model,
                &mut session_ui.list,
                theme,
                heads_env.as_ref(),
            );
            for action in shown.actions {
                match action {
                    TranscriptAction::ApprovePlan { turn } => {
                        output.approve_plan = Some((session_id, turn));
                    }
                    TranscriptAction::Rewind { checkpoint } => {
                        output.rewind = Some((session_id, checkpoint));
                    }
                    TranscriptAction::OpenFile { path, line } => {
                        reveal = Some(crate::agent::state::RevealRequest { path, line });
                    }
                    again @ (TranscriptAction::Retry { .. }
                    | TranscriptAction::EditResend { .. }) => {
                        output.resend.push((session_id, again));
                    }
                    TranscriptAction::FocusHead { head } => {
                        output.heads_actions.push(HeadsAction::Focus {
                            lead: session_id,
                            head: Some(head),
                        });
                    }
                    TranscriptAction::Lesson(call) => lesson_calls.push(call),
                    TranscriptAction::TurnOnSkills(gaps) => skill_asks.push(gaps),
                }
            }
        }
    }
    if reveal.is_some() {
        state.pending_reveal = reveal;
    }
    state.lesson_calls.extend(lesson_calls);
    state.skill_calls.asks.extend(skill_asks);

    let mut composer_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(composer_rect)
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
    );
    output
        .heads_actions
        .extend(crate::composer::lead_strip::show_lead_strip(
            &mut composer_ui,
            theme,
            state,
            session_id,
            true,
        ));
    let row = state
        .sessions
        .iter()
        .find(|row| row.session.id == session_id)
        .cloned()
        .unwrap_or_else(|| fallback_row(session_id));
    let focus = state.focus_composer;
    state.focus_composer = false;
    let engines = state.engines.clone();
    let any_installed = state.any_engine_installed() || engines.is_empty();
    let heads = state.heads.get(&session_id).cloned();
    let model_updates = state.model_updates;
    let lists = state.agent_lists.clone();
    let session_ui = state.session_ui.entry(session_id).or_default();
    let composer = show_composer(
        &mut composer_ui,
        theme,
        &row,
        session_ui,
        &engines,
        model_updates,
        &lists,
        &state.pairs,
        any_installed,
        focus,
        heads.as_ref(),
        Some(&mut state.approvals),
    );
    crate::composer::place::settle(
        ui.ctx(),
        theme,
        "ide",
        session_id,
        &composer_ui,
        composer_rect.top(),
        reserve,
    );
    crate::composer::place::record(ui.ctx(), "ide", rect, composer.frame);
    output.composer = Some((session_id, composer));
    output
}

pub const TEAM_MESSAGE_HINT: &str = "Message the lead\u{2026}";

fn team_message_height(theme: &Theme) -> f32 {
    theme.sizes.send_btn + 2.0 * theme.space.s10
}

fn team_message(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut AgentState,
    lead: SessionId,
    rect: Rect,
) -> Option<(SessionId, ComposerOutput)> {
    let c = theme.colors;
    let working = {
        let session_ui = state.ui_for(lead);
        crate::composer::send_button_is_stop(session_ui) || session_ui.queue.in_flight()
    };
    let session_ui = state.ui_for(lead);
    let can_send = !session_ui.sending
        && !session_ui.images.pending()
        && crate::composer::draft_has_content(session_ui);
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r12),
        c.surface,
        Stroke::new(1.0, c.border),
        egui::StrokeKind::Inside,
    );
    let send_size = theme.sizes.send_btn;
    let send_rect = Rect::from_center_size(
        Pos2::new(
            rect.right() - theme.space.s12 + theme.space.s2 - send_size / 2.0,
            rect.center().y,
        ),
        vec2(send_size, send_size),
    );
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + theme.space.s12, rect.top()),
        Pos2::new(send_rect.left() - theme.space.s8, rect.bottom()),
    );
    let mut input_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(input_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let edit = egui::TextEdit::singleline(&mut session_ui.draft)
        .hint_text(
            egui::RichText::new(TEAM_MESSAGE_HINT)
                .font(font_regular(theme.text.button))
                .color(c.text_muted),
        )
        .frame(egui::Frame::NONE)
        .font(font_regular(theme.text.button))
        .desired_width(input_rect.width());
    let response = input_ui.add(edit);
    AgentControl::text_input("team.message", TEAM_MESSAGE_HINT).attach(ui, &response);
    let send = ui.interact(
        send_rect,
        ui.scope_id().with("team-message-send"),
        Sense::click(),
    );
    AgentControl::button("team.message.send", "Send")
        .action("session.send")
        .enabled(can_send, "type a message first")
        .attach(ui, &send);
    ui.painter().circle_filled(
        send_rect.center(),
        send_size / 2.0,
        if can_send { c.primary_bg } else { c.border },
    );
    ui.painter().text(
        send_rect.center(),
        Align2::CENTER_CENTER,
        "\u{2191}",
        font_regular(theme.text.small),
        theme.send_ink(can_send),
    );
    let entered = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
    if (send.clicked() || entered) && can_send {
        let mut output = ComposerOutput::default();
        if working {
            output.queue = true;
        } else {
            output.send = true;
        }
        return Some((lead, output));
    }
    None
}

pub fn show_right_panel(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    active: &mut RightTab,
    state: &mut AgentState,
    _sample_mode: bool,
) -> RightPanelOutput {
    let c = theme.colors;
    ui.painter().rect_filled(rect, CornerRadius::ZERO, c.panel);
    let strip = Rect::from_min_max(
        rect.min,
        Pos2::new(rect.right(), rect.top() + theme.sizes.tab_bar),
    );
    let mut strip_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(strip)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    strip_ui.add_space(theme.space.s8);
    let open = state
        .selected
        .and_then(|lead| state.heads.get(&lead))
        .map_or(0, |model| model.open_count());
    let team_label = if open > 0 {
        format!("Team · {open}")
    } else {
        "Team".to_owned()
    };
    let items = [("agent", "Chat"), ("team", team_label.as_str())];
    let selected = usize::from(*active == RightTab::Team);
    if let Some(index) = Seg::new("ide.right", &items, Some(selected))
        .on_panel()
        .show(&mut strip_ui, theme)
    {
        *active = if index == 0 {
            RightTab::Agent
        } else {
            RightTab::Team
        };
    }
    let stoppable = state
        .selected
        .filter(|lead| *active == RightTab::Team && state.stop_all_off(*lead).is_none());
    let mut stop_all = None;
    if let Some(lead) = stoppable {
        let stop = Btn::new("team.stop_all", "Stop all")
            .danger()
            .protected()
            .small();
        let width = stop.natural_width(&strip_ui, theme);
        let at = Rect::from_min_size(
            Pos2::new(
                strip.right() - theme.space.s8 - width,
                strip.center().y - theme.sizes.small_btn / 2.0,
            ),
            vec2(width, theme.sizes.small_btn),
        );
        let mut stop_ui = ui.new_child(egui::UiBuilder::new().max_rect(at));
        if stop.clicked(&mut stop_ui, theme) {
            stop_all = Some(HeadsAction::StopAll { lead });
        }
    } else if let Some(project) = &state.project {
        let count = state.sessions.len();
        let label = format!(
            "{} · {} session{}",
            project.name,
            count,
            if count == 1 { "" } else { "s" }
        );
        let room = strip.right() - strip_ui.min_rect().right() - 2.0 * theme.space.s8;
        let galley = crate::elide::one_line(
            ui.painter(),
            &label,
            font_regular(theme.text.micro),
            c.text_muted,
            room,
        );
        let at = Pos2::new(
            strip.right() - theme.space.s8 - galley.size().x,
            strip.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(at, galley, c.text_muted);
    }
    ui.painter().hline(
        rect.x_range(),
        strip.bottom() - 0.5,
        Stroke::new(1.0, c.border),
    );
    let mut switcher_output = SwitcherOutput::default();
    let mut body_top = strip.bottom();
    if *active == RightTab::Agent && state.selected.is_some() && !state.sessions.is_empty() {
        if switcher_view::consume_menu_shortcut(ui) {
            state.switcher.menu_open = !state.switcher.menu_open;
            state.switcher.focus_filter = state.switcher.menu_open;
        }
        let switcher_rect = Rect::from_min_max(
            Pos2::new(rect.left(), strip.bottom()),
            Pos2::new(rect.right(), strip.bottom() + theme.sizes.tab_bar),
        );
        switcher_output = show_strip(ui, theme, switcher_rect, state);
        body_top = switcher_rect.bottom();
    }
    let body = Rect::from_min_max(Pos2::new(rect.left(), body_top), rect.max);
    match *active {
        RightTab::Agent => {
            let mut body_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(body)
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            let mut output = agent_panel(&mut body_ui, theme, state, body);
            output.new_session |= switcher_output.new_session;
            output
        }
        RightTab::Team => {
            let inner = body.shrink(theme.sizes.panel_pad);
            let message_height = team_message_height(theme);
            let list_rect = Rect::from_min_max(
                inner.min,
                Pos2::new(
                    inner.right(),
                    inner.bottom() - message_height - theme.space.s8,
                ),
            );
            let message_rect = Rect::from_min_max(
                Pos2::new(inner.left(), inner.bottom() - message_height),
                inner.max,
            );
            let mut body_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(list_rect)
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            let message = state
                .selected
                .and_then(|lead| team_message(ui, theme, state, lead, message_rect));
            let mut heads_actions = show_team_compact(&mut body_ui, theme, state);
            heads_actions.extend(stop_all);
            RightPanelOutput {
                heads_actions,
                composer: message,
                ..RightPanelOutput::default()
            }
        }
    }
}
