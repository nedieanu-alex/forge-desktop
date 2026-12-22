use egui::{
    Align2, Color32, CornerRadius, Rect, RichText, ScrollArea, Sense, Ui, UiBuilder, pos2, vec2,
};
use forge_core::ipc_evidence::{InvestigationRow, RunState};
use forge_core::surface::evidence::EVIDENCE_INVESTIGATION_CREATE;

use super::{
    CREATE_AND_RUN, Do, EvidenceState, INVESTIGATIONS, NO_INVESTIGATIONS, NO_INVESTIGATIONS_BODY,
    NO_PROJECT, TARGET_HINT, TARGET_LABEL, kind_label, row_meta,
};
use crate::artifacts::left::ellipsis;
use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::settings::kit::{Btn, TextBox, interaction, section_title, soft_fade, state_fill};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

pub const ROW_HEIGHT: f32 = 46.0;
const FOOTER_BASE: f32 = 112.0;
const FOOTER_ERROR: f32 = 40.0;

pub fn dot_color(theme: &Theme, state: RunState) -> Color32 {
    let c = theme.colors;
    match state {
        RunState::Finished => c.ok,
        RunState::Running => c.text_muted,
        RunState::Idle => c.dot_idle,
        RunState::Failed => c.error,
        RunState::Cancelled => c.warn,
    }
}

pub fn show(ui: &mut Ui, state: &mut EvidenceState, theme: &Theme) -> Vec<Do> {
    let mut todo = Vec::new();
    let rect = ui.max_rect();
    let c = theme.colors;
    let head = Rect::from_min_size(
        rect.min,
        vec2(rect.width(), theme.sizes.row + theme.space.s8),
    );
    let error = state.beside.get("create").cloned();
    let footer_h = FOOTER_BASE + if error.is_some() { FOOTER_ERROR } else { 0.0 };
    let footer = Rect::from_min_max(pos2(rect.left(), rect.bottom() - footer_h), rect.max);
    let body = Rect::from_min_max(
        pos2(rect.left() + theme.space.s6, head.bottom()),
        pos2(rect.right() - theme.space.s6, footer.top()),
    );

    let mut head_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                pos2(head.left() + theme.space.s16, head.top()),
                pos2(head.right() - theme.space.s12, head.bottom()),
            ))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    head_ui.scope(|ui| {
        section_title(ui, theme, INVESTIGATIONS);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let side = theme.sizes.icon_small + theme.space.s6;
            let (rect, response) = ui.allocate_exact_size(vec2(side, side), Sense::click());
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(theme.radii.r7),
                state_fill(theme, Some(interaction(&response)), Color32::TRANSPARENT),
            );
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "+",
                font_medium(theme.text.base),
                c.text_muted,
            );
            AgentControl::button("evidence.new", "New investigation").attach(ui, &response);
            response.clone().on_hover_text("New investigation");
            if response.clicked() {
                todo.push(Do::FocusTarget);
            }
        });
    });

    let mut body_ui = ui.new_child(UiBuilder::new().max_rect(body));
    body_ui.shrink_clip_rect(body);
    list(&mut body_ui, state, theme, &mut todo);

    ui.painter().hline(
        footer.x_range(),
        footer.top() + 0.5,
        egui::Stroke::new(1.0, c.border),
    );
    let mut foot = ui.new_child(UiBuilder::new().max_rect(footer.shrink(theme.space.s10)));
    foot.spacing_mut().item_spacing = vec2(theme.space.s6, theme.space.s6);
    foot.label(
        RichText::new(TARGET_LABEL)
            .font(font_regular(theme.text.meta))
            .color(c.text_muted),
    );
    let response = TextBox::new("evidence.target", "Target")
        .hint(TARGET_HINT)
        .show(&mut foot, theme, &mut state.target);
    if std::mem::take(&mut state.focus_target) {
        response.request_focus();
    }
    let submitted = response.lost_focus() && foot.input(|i| i.key_pressed(egui::Key::Enter));
    let empty = state.target.trim().is_empty();
    let no_project = state.project.is_none() && !state.sample;
    let off = if no_project {
        Some(NO_PROJECT)
    } else if empty {
        Some("type a target first")
    } else {
        None
    };
    let width = foot.available_width();
    let clicked = Btn::new("evidence.create", CREATE_AND_RUN)
        .primary()
        .action(EVIDENCE_INVESTIGATION_CREATE)
        .off(off)
        .width(width)
        .clicked(&mut foot, theme);
    if clicked || (submitted && off.is_none()) {
        todo.push(Do::CreateAndRun);
    }
    if let Some(message) = error {
        foot.label(
            RichText::new(message)
                .font(font_regular(theme.text.meta))
                .color(c.error),
        );
    }
    todo
}

fn list(ui: &mut Ui, state: &EvidenceState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let rows: Vec<InvestigationRow> = state.investigations.clone();
    let total = rows.len();
    if total == 0 {
        let text = if state.project.is_none() && !state.sample {
            NO_PROJECT
        } else if state.loaded {
            NO_INVESTIGATIONS
        } else {
            "Loading\u{2026}"
        };
        ui.add_space(theme.space.s8);
        ui.label(
            RichText::new(text)
                .font(font_semibold(theme.text.dense))
                .color(c.text_2),
        );
        if state.loaded {
            ui.label(
                RichText::new(NO_INVESTIGATIONS_BODY)
                    .font(font_regular(theme.text.meta))
                    .color(c.text_muted),
            );
        }
        return;
    }
    soft_fade(ui, theme);
    let area = ScrollArea::vertical()
        .id_salt("evidence.list")
        .auto_shrink([false, false])
        .show_rows(ui, ROW_HEIGHT, total, |ui, range| {
            agent_list(
                ui,
                ui.unique_id(),
                total,
                range.start + 1,
                range.end.min(total),
            );
            for row in &rows[range] {
                investigation_row(ui, state, theme, row, todo);
            }
        });
    scroll_bars(ui, area.id);
}

fn investigation_row(
    ui: &mut Ui,
    state: &EvidenceState,
    theme: &Theme,
    row: &InvestigationRow,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let on = state.open == Some(row.id);
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), ROW_HEIGHT - theme.space.s2),
        Sense::click(),
    );
    let fill = if on {
        c.selected
    } else {
        state_fill(theme, Some(interaction(&response)), Color32::TRANSPARENT)
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme.radii.r7), fill);
    let left = rect.left() + theme.space.s10;
    let top = rect.top() + theme.space.s8;
    ui.painter().circle_filled(
        pos2(left + theme.sizes.chip_dot / 2.0, top + theme.space.s8),
        theme.sizes.chip_dot / 2.0,
        dot_color(theme, row.state),
    );
    let kind = kind_label(row.kind);
    let kind_w = crate::theme::text_width(ui.painter(), kind, font_regular(theme.text.chip_small))
        + theme.space.s12;
    let name_x = left + theme.sizes.chip_dot + theme.space.s6;
    let ink = if on { c.text_strong } else { c.text_2 };
    let galley = ellipsis(
        ui,
        &row.name,
        font_medium(theme.text.dense),
        ink,
        rect.right() - name_x - kind_w - theme.space.s14,
    );
    ui.painter()
        .galley(pos2(name_x, top + theme.space.s2), galley, ink);
    let chip = Rect::from_min_size(
        pos2(rect.right() - kind_w - theme.space.s8, top + theme.space.s2),
        vec2(kind_w, theme.text.chip_small + theme.space.s6),
    );
    ui.painter().rect_stroke(
        chip,
        CornerRadius::same(theme.radii.r6),
        egui::Stroke::new(1.0, c.border_strong),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        chip.center(),
        Align2::CENTER_CENTER,
        kind,
        font_regular(theme.text.chip_small),
        c.text_2,
    );
    let meta = ellipsis(
        ui,
        &row_meta(row),
        font_regular(theme.text.meta),
        c.text_muted,
        rect.right() - name_x - theme.space.s8,
    );
    ui.painter().galley(
        pos2(
            name_x,
            top + theme.space.s2 + theme.text.dense + theme.space.s4,
        ),
        meta,
        c.text_muted,
    );
    AgentControl::row(
        format!("evidence.investigation:{}", row.id.0),
        row.name.clone(),
    )
    .selected(on)
    .attach(ui, &response);
    if response.clicked() {
        todo.push(Do::Select(row.id));
    }
}
