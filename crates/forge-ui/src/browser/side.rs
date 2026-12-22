use egui::{Align2, CornerRadius, CursorIcon, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use forge_core::browser::{BrowserStep, BrowserTabView, Control, StepOutcome, TabId, TabOwner};

use super::{
    BrowserAction, BrowserOutput, BrowserPane, clock_hms, control, steer_status, switcher,
};
use crate::drive::AgentControl;
use crate::icons;
use crate::theme::{Theme, font_medium, font_regular, font_semibold, text_width};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepAuthor {
    Agent,
    You,
}

pub fn step_author(step: &BrowserStep) -> StepAuthor {
    if step.outcome == StepOutcome::User {
        StepAuthor::You
    } else {
        StepAuthor::Agent
    }
}

pub fn current_agent_step(steps: &[BrowserStep], tab: TabId) -> Option<&BrowserStep> {
    steps
        .iter()
        .rev()
        .find(|step| step.tab == tab && step_author(step) == StepAuthor::Agent)
}

pub fn show_side(
    ui: &mut Ui,
    theme: &Theme,
    drawer: Rect,
    pane: &mut BrowserPane,
    tab: &BrowserTabView,
    out: &mut BrowserOutput,
) {
    let c = theme.colors;
    let inner = drawer.shrink(theme.space.s10);
    let agent = control::agent_tab(Some(tab));
    let header = Rect::from_min_size(
        inner.min,
        vec2(inner.width(), theme.sizes.pill - theme.space.s2),
    );
    ui.painter().text(
        pos2(header.left(), header.center().y),
        Align2::LEFT_CENTER,
        "Activity",
        font_semibold(theme.text.dense),
        c.text,
    );
    if agent.is_some() {
        let title_w = text_width(ui.painter(), "Activity", font_semibold(theme.text.dense));
        control::live_badge(
            ui,
            theme,
            pos2(header.left() + title_w + theme.space.s8, header.center().y),
            control::badge_label(tab.control),
            tab.control == Control::Agent,
        );
    }
    let close_size = theme.sizes.bottom_tab - theme.space.s2;
    let close = Rect::from_center_size(
        pos2(header.right() - close_size / 2.0, header.center().y),
        vec2(close_size, close_size),
    );
    let response = ui.interact(
        close,
        ui.scope_id().with("browser_activity_close"),
        Sense::click(),
    );
    AgentControl::button("browser.side.close", "Close activity").attach(ui, &response);
    if response.hovered() {
        ui.painter()
            .rect_filled(close, CornerRadius::same(theme.radii.r7), c.hover);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    icons::CLOSE.paint(
        ui,
        Rect::from_center_size(close.center(), vec2(theme.space.s12, theme.space.s12)),
        c.text_muted,
    );
    if response.clicked() {
        pane.drawers.activity = false;
    }
    let mut top = header.bottom() + theme.space.s8;
    if agent.is_some() {
        let row = Rect::from_min_size(
            pos2(inner.left(), top),
            vec2(inner.width(), theme.sizes.browser_control),
        );
        control::controls_in_header(ui, theme, row, tab, out);
        top = row.bottom() + theme.space.s8;
    }

    let session = match tab.owner {
        TabOwner::Agent { session } => Some(session),
        TabOwner::User => None,
    };
    let read = session.and_then(|session| pane.steer_reads.get(&session).copied());
    let status_h = if read.is_some() {
        theme.text.micro + theme.space.s6
    } else {
        0.0
    };
    let input_h = theme.sizes.input;
    let steer = Rect::from_min_max(
        pos2(inner.left(), inner.bottom() - input_h - status_h),
        inner.max,
    );
    let list = Rect::from_min_max(
        pos2(inner.left(), top),
        pos2(inner.right(), steer.top() - theme.space.s8),
    );
    show_steps(ui, theme, list, pane, tab);

    if let Some(read) = read {
        ui.painter().text(
            pos2(steer.left(), steer.top() + status_h / 2.0),
            Align2::LEFT_CENTER,
            steer_status(Some(read)),
            font_regular(theme.text.micro),
            c.text_muted,
        );
    }
    let field = Rect::from_min_max(pos2(steer.left(), steer.bottom() - input_h), steer.max);
    ui.painter().rect(
        field,
        CornerRadius::same(theme.radii.r9),
        c.surface_2,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let text_rect = field.shrink2(vec2(theme.space.s10, 0.0));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(text_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.set_clip_rect(text_rect.intersect(child.clip_rect()));
    let hint = match agent {
        Some(_) => format!("Tell {} what to check…", switcher::chip_name(tab)),
        None => "Select an agent tab to steer".to_owned(),
    };
    let mut scratch = String::new();
    let draft = match session {
        Some(session) => pane.steer_drafts.entry(session).or_default(),
        None => &mut scratch,
    };
    let edit = egui::TextEdit::singleline(draft)
        .hint_text(hint)
        .desired_width(text_rect.width())
        .frame(egui::Frame::NONE)
        .font(font_regular(theme.text.dense))
        .text_color(c.text);
    let response = child.add(edit);
    let mark = AgentControl::text_input("browser.steer", "Steer the agent");
    if session.is_some() {
        mark.attach(&child, &response);
    } else {
        mark.disabled("select an agent tab to steer its session")
            .attach(&child, &response);
    }
    if response.lost_focus()
        && child.input(|input| input.key_pressed(egui::Key::Enter))
        && let Some(session) = session
        && let Some(draft) = pane.steer_drafts.get_mut(&session)
        && !draft.trim().is_empty()
    {
        out.actions.push(BrowserAction::Steer {
            session,
            text: draft.trim().to_owned(),
        });
        draft.clear();
        pane.steer_reads.remove(&session);
    }
}

fn show_steps(ui: &mut Ui, theme: &Theme, list: Rect, pane: &BrowserPane, tab: &BrowserTabView) {
    let c = theme.colors;
    if list.height() <= 0.0 {
        return;
    }
    let mut list_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(list)
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
    );
    list_ui.shrink_clip_rect(list);
    let steps: Vec<&BrowserStep> = pane
        .view
        .steps
        .iter()
        .filter(|step| step.tab == tab.id)
        .collect();
    let row_h = theme.text.dense * theme.text.line + theme.space.s6;
    let mono = egui::FontId::monospace(theme.text.meta);
    let time_w = theme.space.s22 * 2.0 + theme.space.s14;
    let live = tab.control == Control::Agent;
    egui::ScrollArea::vertical()
        .id_salt("browser_activity_steps")
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show_rows(&mut list_ui, row_h, steps.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for index in range {
                let step = &steps[index];
                let now = live && index + 1 == steps.len();
                let (cell, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
                let (clock, clock_ink) = if now {
                    ("now".to_owned(), c.ok)
                } else {
                    (clock_hms(step.at_ms), c.text_muted)
                };
                ui.painter().text(
                    pos2(cell.left(), cell.center().y),
                    Align2::LEFT_CENTER,
                    clock,
                    mono.clone(),
                    clock_ink,
                );
                let (text, font, ink) = match (step_author(step), step.outcome) {
                    (StepAuthor::You, _) => (
                        format!("You {}", step.what),
                        font_medium(theme.text.dense),
                        c.text,
                    ),
                    (_, StepOutcome::Failed) => (
                        format!("{} {}", step.tool, step.what),
                        font_regular(theme.text.dense),
                        c.error,
                    ),
                    _ if now => (
                        format!("{} {}", step.tool, step.what),
                        font_medium(theme.text.dense),
                        c.text,
                    ),
                    _ => (
                        format!("{} {}", step.tool, step.what),
                        font_regular(theme.text.dense),
                        c.text_2,
                    ),
                };
                let x = cell.left() + time_w;
                let galley = crate::elide::one_line(
                    ui.painter(),
                    &text,
                    font,
                    ink,
                    (cell.right() - x).max(0.0),
                );
                ui.painter().galley(
                    pos2(x, cell.center().y - galley.size().y / 2.0),
                    galley,
                    ink,
                );
            }
        });
}
