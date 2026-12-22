use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, CornerRadius, Label, Layout, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2,
};
use forge_core::ipc_m8::Column;

use crate::agent::port::PortConnection;
use crate::agent::{AgentPort, PortEvent};
use crate::kit::{Block, gap};
use crate::settings::Cx;
use crate::theme::{Theme, font_regular, font_semibold};

pub mod board;
pub mod card;
pub mod give;
pub mod new_task;
pub mod side;

#[derive(Default)]
pub struct PlannerState {
    pub board: board::State,
    pub card: card::State,
    pub side: side::State,
    pub new_task: new_task::State,
}

impl PlannerState {
    pub fn on_port_event(&mut self, port_event: &PortEvent) {
        match port_event {
            PortEvent::Command { id, result, .. } => {
                board::apply(&mut self.board, *id, result);
                card::apply(&mut self.card, *id, result);
                side::apply(&mut self.side, &mut self.board, *id, result);
                new_task::apply(&mut self.new_task, &mut self.board, *id, result);
            }
            PortEvent::Daemon(daemon_event) => {
                board::event(&mut self.board, daemon_event);
                card::event(&mut self.card, daemon_event);
                side::event(&mut self.side, &mut self.board, daemon_event);
                new_task::event(&mut self.new_task, &mut self.board, daemon_event);
            }
            PortEvent::Connection(PortConnection::Connected { .. }) => {
                self.board.reconnected();
                self.side.reconnected();
            }
            PortEvent::Connection(_)
            | PortEvent::TerminalData { .. }
            | PortEvent::TerminalDropped { .. } => {}
        }
    }
}

const SUMMARY: &str = "Every agent, every project, live. Drag a card to reprioritise.";

fn header(ui: &mut Ui, state: &mut PlannerState, theme: &Theme) {
    let colors = theme.colors;
    let (row, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), theme.sizes.button),
        Sense::hover(),
    );
    let chip = board::all_projects(ui, &mut state.board, theme, row);
    let room = egui::Rect::from_min_max(row.min, pos2(chip.left() - theme.space.s12, row.bottom()));
    let mut job = LayoutJob::default();
    job.append(
        "Planner",
        0.0,
        TextFormat {
            font_id: font_semibold(theme.text.page_title),
            color: colors.text,
            ..Default::default()
        },
    );
    let width = crate::theme::text_width(
        ui.painter(),
        "Planner",
        font_semibold(theme.text.page_title),
    );
    let mut head = ui.new_child(
        UiBuilder::new()
            .max_rect(room)
            .layout(Layout::left_to_right(Align::Center)),
    );
    if state.board.has_error() {
        head.label(job);
        let rest = egui::Rect::from_min_max(
            pos2(row.left() + width + theme.space.s16, row.top()),
            room.max,
        );
        board::load_error(ui, &mut state.board, theme, rest);
    } else {
        let title_only = job.clone();
        job.append(
            SUMMARY,
            theme.space.s16,
            TextFormat {
                font_id: font_regular(theme.text.base),
                color: colors.text_muted,
                ..Default::default()
            },
        );
        let whole = head.painter().layout_job(job.clone()).size().x <= room.width();
        head.add(Label::new(if whole { job } else { title_only }).truncate());
    }
}

fn floating_rect(theme: &Theme, full: Rect, column: Column) -> Rect {
    let pad = theme.space.s18;
    let top = full.top() + pad + theme.sizes.button + theme.space.s14;
    let width = theme.sizes.planner_panel.min(full.width() - 2.0 * pad);
    let left = if matches!(column, Column::Review | Column::Done) {
        full.left() + pad
    } else {
        full.right() - pad - width
    };
    Rect::from_min_max(pos2(left, top), pos2(left + width, full.bottom() - pad))
}

fn floating_side(
    ui: &mut Ui,
    state: &mut PlannerState,
    port: &mut dyn AgentPort,
    cx: &mut Cx<'_>,
    full: Rect,
    before: Option<forge_core::SessionId>,
) {
    let theme = *cx.theme;
    let colors = theme.colors;
    let Some(column) = state.board.selected_card().map(|card| card.column) else {
        return;
    };
    let rect = floating_rect(&theme, full, column);
    crate::kit::surface::panel_area(ui.scope_id().with("planner.side.floating"))
        .fixed_pos(rect.min)
        .show(ui.ctx(), |ui| {
            let (frame, _) = ui.allocate_exact_size(rect.size(), Sense::click_and_drag());
            let radius = CornerRadius::same(theme.radii.r12);
            ui.painter()
                .add(ui.visuals().popup_shadow.as_shape(frame, radius));
            ui.painter().rect(
                frame,
                radius,
                colors.panel,
                Stroke::new(1.0, colors.border_strong),
                StrokeKind::Inside,
            );
            let mut inner = ui.new_child(
                UiBuilder::new()
                    .max_rect(frame.shrink(theme.space.s16))
                    .ui_stack_info(crate::kit::stack_fill(colors.panel))
                    .layout(Layout::top_down(Align::LEFT)),
            );
            side::show(&mut inner, &mut state.side, &mut state.board, port, cx);
        });
    let escape = !state.new_task.open
        && !state.board.dragging()
        && !ui.ctx().egui_wants_keyboard_input()
        && crate::settings::kit::form_escape(ui);
    let same = before.is_some() && state.board.selected == before;
    if !same || state.new_task.open || egui::Popup::is_any_open(ui.ctx()) {
        return;
    }
    let outside = ui.input(|input| {
        input
            .pointer
            .primary_clicked()
            .then(|| input.pointer.interact_pos())
            .flatten()
    });
    let beside = outside.is_some_and(|at| {
        full.contains(at) && !rect.contains(at) && ui.ctx().layer_id_at(at) == Some(ui.layer_id())
    });
    if beside || escape {
        state.board.clear_selection();
    }
}

pub fn show(ui: &mut Ui, state: &mut PlannerState, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let colors = theme.colors;
    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, 0.0, colors.bg);
    let open = state.board.selected_card().is_some();
    let roomy = full.width()
        >= board::board_width(&theme)
            + theme.sizes.planner_panel
            + gap(&theme)
            + 2.0 * theme.space.s18;
    let docked = open && roomy;
    let before = state.board.selected;
    let pad = theme.space.s18;
    let side_rect = Rect::from_min_max(
        pos2(full.right() - theme.sizes.planner_panel, full.top()),
        full.max,
    );
    let right = if docked {
        side_rect.left() - gap(&theme)
    } else {
        full.right()
    };
    let main_rect = Rect::from_min_max(full.min, pos2(right, full.bottom()));

    let mut main_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(main_rect.shrink2(egui::vec2(pad, theme.space.s18)))
            .layout(Layout::top_down(Align::LEFT)),
    );
    main_ui.shrink_clip_rect(main_rect);
    header(&mut main_ui, state, &theme);
    main_ui.add_space(theme.space.s14);
    board::show(&mut main_ui, &mut state.board, port, cx);
    side::sync(ui, &mut state.side, &mut state.board, port, cx);

    if docked && state.board.selected_card().is_some() {
        Block::new(&theme)
            .pad(theme.space.s16)
            .salt("planner_side_block")
            .show(ui, side_rect, |ui| {
                side::show(ui, &mut state.side, &mut state.board, port, cx);
            });
    } else if !roomy {
        floating_side(ui, state, port, cx, full, before);
    }
    if open != state.board.selected_card().is_some() {
        ui.ctx().request_repaint();
    }
    new_task::show(ui, &mut state.new_task, port, cx);
    ui.advance_cursor_after_rect(full);
}
