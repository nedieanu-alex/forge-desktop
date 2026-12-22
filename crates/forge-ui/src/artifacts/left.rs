use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align2, Color32, CornerRadius, Galley, Rect, Response, ScrollArea, Sense, Stroke, StrokeKind,
    Ui, pos2, vec2,
};
use forge_core::ipc_artifacts::BoardId;
use forge_core::now_ms;
use forge_core::surface::artifacts::{
    ARTIFACT_BOARD_ADD, ARTIFACT_BOARD_REMOVE, ARTIFACT_CREATE, ARTIFACT_TREE,
};

use super::{ArtifactsState, Do, LATER};
use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::settings::kit::{
    Btn, TextBox, disabled_ink, interaction, section_title, soft_fade, state_fill,
};
use crate::theme::{Theme, font_medium, font_regular};

pub const KINDS: [&str; 6] = [
    "Design",
    "Doc",
    "Slides",
    "Dashboard",
    "Whiteboard",
    "Sheet",
];
pub const DESKTOP_WIDTH: u16 = 1440;
pub const PHONE_WIDTH: u16 = 390;
pub const NEW_TITLE_HINT: &str = "Canvas title";
pub const NO_LAYERS: &str = "No layers yet";

pub fn ellipsis(
    ui: &Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job.wrap = TextWrapping {
        max_width: width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('\u{2026}'),
    };
    ui.painter().layout_job(job)
}

fn header(ui: &mut Ui, theme: &Theme, text: &str, top: f32) {
    ui.add_space(top);
    section_title(ui, theme, text);
    ui.add_space(theme.space.s6);
}

struct Row<'a> {
    id: &'a str,
    label: &'a str,
    indent: f32,
    on: bool,
    tag: Option<&'a str>,
}

fn row(ui: &mut Ui, theme: &Theme, spec: &Row<'_>, lead: Option<&str>) -> (Response, Rect) {
    let c = theme.colors;
    let height = theme.sizes.breadcrumb;
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let (fill, ink) = if spec.on {
        (c.selected, c.text_strong)
    } else {
        let state = interaction(&response);
        (
            state_fill(theme, Some(state), Color32::TRANSPARENT),
            c.text_2,
        )
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme.radii.r6), fill);
    let mut x = rect.left() + theme.space.s8 + spec.indent;
    if let Some(lead) = lead {
        ui.painter().text(
            pos2(x, rect.center().y),
            Align2::LEFT_CENTER,
            lead,
            font_regular(theme.text.small),
            c.text_muted,
        );
    }
    x += theme.space.s14;
    let tag_width = spec.tag.map_or(0.0, |tag| {
        crate::theme::text_width(ui.painter(), tag, font_regular(theme.text.chip_small))
            + theme.space.s8
    });
    let galley = ellipsis(
        ui,
        spec.label,
        font_regular(theme.text.dense),
        ink,
        rect.right() - x - theme.space.s8 - tag_width,
    );
    let y = rect.center().y - galley.size().y / 2.0;
    ui.painter().galley(pos2(x, y), galley, ink);
    if let Some(tag) = spec.tag {
        ui.painter().text(
            pos2(rect.right() - theme.space.s8, rect.center().y),
            Align2::RIGHT_CENTER,
            tag,
            font_regular(theme.text.chip_small),
            c.error,
        );
    }
    AgentControl::row(spec.id, spec.label)
        .selected(spec.on)
        .attach(ui, &response);
    (response, rect)
}

pub fn show(ui: &mut Ui, state: &mut ArtifactsState, theme: &Theme) -> Vec<Do> {
    let mut todo = Vec::new();
    soft_fade(ui, theme);
    let area = ScrollArea::vertical()
        .id_salt("artifacts.left")
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            kinds(ui, state, theme, &mut todo);
            pages(ui, state, theme, &mut todo);
            layers(ui, state, theme, viewport, &mut todo);
            library(ui, state, theme, &mut todo);
        });
    scroll_bars(ui, area.id);
    todo
}

fn kinds(ui: &mut Ui, state: &mut ArtifactsState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    header(ui, theme, "New artifact", 0.0);
    let gap = theme.space.s6;
    let width = (ui.available_width() - gap) / 2.0;
    let height = theme.sizes.button;
    for pair in KINDS.chunks(2) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(gap, gap);
            for kind in pair {
                let (rect, response) = ui.allocate_exact_size(
                    vec2(width, height),
                    if *kind == "Design" {
                        Sense::click()
                    } else {
                        Sense::hover()
                    },
                );
                let on = *kind == "Design";
                let (fill, edge) = if on {
                    (
                        state_fill(theme, Some(interaction(&response)), c.surface),
                        c.border_strong,
                    )
                } else {
                    (Color32::TRANSPARENT, c.selected)
                };
                ui.painter().rect(
                    rect,
                    CornerRadius::same(theme.radii.r8),
                    fill,
                    Stroke::new(1.0, edge),
                    StrokeKind::Inside,
                );
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    *kind,
                    if on {
                        font_medium(theme.text.small)
                    } else {
                        font_regular(theme.text.small)
                    },
                    if on { c.text } else { disabled_ink(theme) },
                );
                let id = format!("artifacts.new.{}", kind.to_lowercase());
                let mut control = AgentControl::button(id, *kind);
                if on {
                    control = control.action(ARTIFACT_CREATE);
                } else {
                    control = control.disabled(LATER);
                    response.clone().on_hover_text(LATER);
                }
                control.attach(ui, &response);
                if on && response.clicked() {
                    todo.push(Do::NewDesignOpen);
                }
            }
        });
        ui.add_space(gap);
    }
    if let Some(mut title) = state.new_design.take() {
        let submitted = {
            let response = TextBox::new("artifacts.new.title", "New design title")
                .hint(NEW_TITLE_HINT)
                .show(ui, theme, &mut title);
            if std::mem::take(&mut state.focus_title) {
                response.request_focus();
            }
            response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter))
        };
        ui.add_space(theme.space.s6);
        ui.horizontal(|ui| {
            if Btn::new("artifacts.new.create", "Create")
                .small()
                .primary()
                .action(ARTIFACT_CREATE)
                .off(title.trim().is_empty().then_some("type a title first"))
                .clicked(ui, theme)
                || (submitted && !title.trim().is_empty())
            {
                todo.push(Do::NewDesignCreate);
            }
            if Btn::new("artifacts.new.cancel", "Cancel")
                .small()
                .clicked(ui, theme)
            {
                todo.push(Do::NewDesignCancel);
            }
        });
        state.new_design = Some(title);
    }
}

fn pages(ui: &mut Ui, state: &mut ArtifactsState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    if state.canvas().is_none() {
        return;
    }
    header(ui, theme, "Pages", theme.space.s8);
    let boards: Vec<(BoardId, String)> = state
        .boards()
        .iter()
        .map(|board| (board.id.clone(), board.title.clone()))
        .collect();
    for (id, title) in &boards {
        let on = state.board.as_ref() == Some(id);
        let key = format!("artifacts.page:{id}");
        let (response, rect) = row(
            ui,
            theme,
            &Row {
                id: &key,
                label: title,
                indent: 0.0,
                on,
                tag: None,
            },
            None,
        );
        if response.clicked() {
            todo.push(Do::Board(id.clone()));
        }
        if on {
            let close = Rect::from_center_size(
                pos2(rect.right() - theme.space.s12, rect.center().y),
                vec2(theme.sizes.sidebar_action, theme.sizes.sidebar_action),
            );
            let remove = ui.interact(
                close,
                ui.scope_id().with(("artifacts.page.remove", id.as_str())),
                Sense::click(),
            );
            ui.painter().text(
                close.center(),
                Align2::CENTER_CENTER,
                "\u{d7}",
                font_medium(theme.text.base),
                if remove.hovered() {
                    c.error
                } else {
                    c.text_muted
                },
            );
            AgentControl::button(format!("artifacts.page.remove:{id}"), "Remove board")
                .action(ARTIFACT_BOARD_REMOVE)
                .protected()
                .attach(ui, &remove);
            remove
                .clone()
                .on_hover_text("Remove board (Undo is in History)");
            if remove.clicked() {
                todo.push(Do::RemoveBoard(id.clone()));
            }
        }
    }
    ui.add_space(theme.space.s4);
    if state.adding_board {
        ui.horizontal(|ui| {
            for (id, label, width) in [
                ("artifacts.board.add.desktop", "Desktop 1440", DESKTOP_WIDTH),
                ("artifacts.board.add.phone", "Phone 390", PHONE_WIDTH),
            ] {
                if Btn::new(id, label)
                    .small()
                    .action(ARTIFACT_BOARD_ADD)
                    .clicked(ui, theme)
                {
                    todo.push(Do::AddBoard(width));
                }
            }
        });
    } else if Btn::new("artifacts.board.add", "+ Add board")
        .small()
        .action(ARTIFACT_BOARD_ADD)
        .clicked(ui, theme)
    {
        todo.push(Do::AddBoardToggle);
    }
}

fn layers(
    ui: &mut Ui,
    state: &mut ArtifactsState,
    theme: &Theme,
    viewport: Rect,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    if state.canvas().is_none() {
        return;
    }
    header(ui, theme, "Layers", theme.space.s14);
    let shown = state.visible_layers();
    let total = shown.len();
    if total == 0 {
        ui.label(
            egui::RichText::new(NO_LAYERS)
                .font(font_regular(theme.text.dense))
                .color(c.text_muted),
        );
        return;
    }
    let height = theme.sizes.breadcrumb;
    let top = ui.cursor().top() - ui.min_rect().top();
    let first = (((viewport.top() - top) / height).floor().max(0.0) as usize).min(total);
    let last = (((viewport.bottom() - top) / height).ceil().max(0.0) as usize).min(total);
    agent_list(
        ui,
        ui.scope_id().with("artifacts.layers"),
        total,
        first + 1,
        last,
    );
    ui.add_space(first as f32 * height);
    let now = now_ms();
    let agent = state.agent_nodes(now);
    let board = state.board.clone();
    for &index in &shown[first..last] {
        let Some(node) = state.tree.as_ref().and_then(|tree| tree.nodes.get(index)) else {
            continue;
        };
        let node = node.clone();
        let on = state
            .selected
            .as_ref()
            .is_some_and(|(have, fid)| Some(have) == board.as_ref() && fid == &node.id);
        let label = layer_label(&node);
        let expandable = node.children > 0;
        let collapsed = state.collapsed.contains(&node.id);
        let lead = match (expandable, collapsed) {
            (false, _) => None,
            (true, true) => Some("\u{25b8}"),
            (true, false) => Some("\u{25be}"),
        };
        let marked = agent.contains(&node.id) || state.agent_marked(&node.id, now);
        let key = format!("artifacts.layer:{}", node.id);
        let (response, rect) = row(
            ui,
            theme,
            &Row {
                id: &key,
                label: &label,
                indent: f32::from(node.depth) * theme.space.s14,
                on,
                tag: marked.then_some("agent"),
            },
            lead,
        );
        if expandable {
            let toggle = Rect::from_min_size(
                pos2(
                    rect.left() + f32::from(node.depth) * theme.space.s14,
                    rect.top(),
                ),
                vec2(theme.space.s22, height),
            );
            let hit = ui.interact(
                toggle,
                ui.scope_id()
                    .with(("artifacts.layer.toggle", node.id.as_str())),
                Sense::click(),
            );
            AgentControl::button(
                format!("artifacts.layer.toggle:{}", node.id),
                "Expand layer",
            )
            .action(ARTIFACT_TREE)
            .selected(!collapsed)
            .attach(ui, &hit);
            if hit.clicked() {
                todo.push(Do::Toggle(node.id.clone()));
                continue;
            }
        }
        if response.clicked() {
            todo.push(Do::Node(node.id.clone()));
        }
    }
    ui.add_space((total - last) as f32 * height);
}

pub fn layer_label(node: &forge_core::ipc_artifacts::NodeLine) -> String {
    let text = node
        .text
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    match (text, node.class.as_deref()) {
        (Some(text), _) => text.to_owned(),
        (None, Some(class)) => format!("{} .{class}", node.tag),
        (None, None) => node.tag.clone(),
    }
}

fn library(ui: &mut Ui, state: &mut ArtifactsState, theme: &Theme, todo: &mut Vec<Do>) {
    header(ui, theme, "Library", theme.space.s14);
    let c = theme.colors;
    if state.canvases.is_empty() {
        ui.label(
            egui::RichText::new("Nothing here yet")
                .font(font_regular(theme.text.dense))
                .color(c.text_muted),
        );
        return;
    }
    let rows: Vec<_> = state
        .canvases
        .iter()
        .map(|canvas| (canvas.id.clone(), canvas.title.clone()))
        .collect();
    for (id, title) in rows {
        let key = format!("artifacts.canvas:{id}");
        let on = state.open.as_ref() == Some(&id);
        let (response, _) = row(
            ui,
            theme,
            &Row {
                id: &key,
                label: &title,
                indent: 0.0,
                on,
                tag: None,
            },
            None,
        );
        if response.clicked() {
            todo.push(Do::Open(id));
        }
    }
}
