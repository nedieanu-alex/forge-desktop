//! Bottom drawer: Console, Network, Elements and Recording.

use egui::{Align2, CornerRadius, CursorIcon, Rect, Sense, Ui, pos2, vec2};
use forge_core::browser::{ConsoleLine, NetworkRow, StepOutcome};

use super::{BrowserPane, DevtoolsTab, clock_hms};
use crate::drive::AgentControl;
use crate::icons;
use crate::theme::{Theme, font_medium, text_width};

enum Rows<'a> {
    Console(&'a [ConsoleLine]),
    Network(&'a [NetworkRow]),
    Notes(Vec<(String, String, bool)>),
}

impl Rows<'_> {
    fn len(&self) -> usize {
        match self {
            Rows::Console(lines) => lines.len(),
            Rows::Network(rows) => rows.len(),
            Rows::Notes(lines) => lines.len(),
        }
    }

    fn row(&self, index: usize) -> (String, String, bool) {
        match self {
            Rows::Console(lines) => {
                let line = &lines[index];
                let warn = line.level == "warn" || line.level == "warning";
                (clock_hms(line.at_ms), line.text.clone(), warn)
            }
            Rows::Network(rows) => {
                let row = &rows[index];
                let status = row
                    .status
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "…".to_owned());
                let ms = row.ms.map(|ms| format!(" · {ms} ms")).unwrap_or_default();
                (
                    clock_hms(row.at_ms),
                    format!("{} {} → {}{}", row.method, row.url, status, ms),
                    false,
                )
            }
            Rows::Notes(lines) => lines[index].clone(),
        }
    }
}

fn note(text: &str) -> (String, String, bool) {
    (String::new(), text.to_owned(), false)
}

pub fn show_devtools(ui: &mut Ui, theme: &Theme, drawer: Rect, pane: &mut BrowserPane) {
    let c = theme.colors;
    let header = Rect::from_min_size(drawer.min, vec2(drawer.width(), theme.sizes.tab_bar));
    let chip_h = theme.sizes.bottom_tab;
    let mut x = header.left() + theme.space.s8;
    let font = font_medium(theme.text.dense);
    for tab in DevtoolsTab::ALL {
        let active = pane.devtools == tab;
        let width = text_width(ui.painter(), tab.label(), font.clone()) + theme.space.s8 * 2.0;
        let rect = Rect::from_min_size(
            pos2(x, header.center().y - chip_h / 2.0),
            vec2(width, chip_h),
        );
        let response = ui.interact(
            rect,
            ui.scope_id().with(("browser_devtools_tab", tab.slug())),
            Sense::click(),
        );
        AgentControl::tab(format!("browser.devtools.{}", tab.slug()), tab.label())
            .selected(active)
            .attach(ui, &response);
        if active {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.surface_2);
        } else if response.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.hover);
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            tab.label(),
            font.clone(),
            if active { c.text } else { c.text_muted },
        );
        if response.clicked() {
            pane.devtools = tab;
        }
        x += width + theme.space.s4;
    }
    let close_size = theme.sizes.bottom_tab - theme.space.s2;
    let close = Rect::from_center_size(
        pos2(
            header.right() - theme.space.s8 - close_size / 2.0,
            header.center().y,
        ),
        vec2(close_size, close_size),
    );
    let response = ui.interact(
        close,
        ui.scope_id().with("browser_devtools_close"),
        Sense::click(),
    );
    AgentControl::button("browser.devtools.close", "Close DevTools").attach(ui, &response);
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
        pane.drawers.devtools = false;
    }

    let Some(tab) = pane.selected_tab() else {
        return;
    };
    let body = Rect::from_min_max(
        pos2(drawer.left() + theme.space.s12, header.bottom()),
        pos2(drawer.right() - theme.space.s12, drawer.bottom()),
    );
    let mono = egui::FontId::monospace(theme.text.small);
    let row_h = theme.sizes.tree_row - theme.space.s6;
    let time_w = text_width(ui.painter(), "00:00:00", mono.clone()) + theme.space.s6;
    let rows = match pane.devtools {
        DevtoolsTab::Console => match pane.console.get(&tab.id).filter(|lines| !lines.is_empty()) {
            Some(lines) => Rows::Console(lines),
            None => Rows::Notes(vec![note("No console lines yet")]),
        },
        DevtoolsTab::Network => match pane.network.get(&tab.id).filter(|rows| !rows.is_empty()) {
            Some(rows) => Rows::Network(rows),
            None => Rows::Notes(vec![note("No network rows yet")]),
        },
        DevtoolsTab::Elements => {
            let mut lines = vec![
                note("Elements shows the agent's snapshot tree with refs."),
                note("It is approximate, not a raw DOM tree."),
            ];
            for step in pane
                .view
                .steps
                .iter()
                .filter(|step| step.tab == tab.id)
                .rev()
                .take(4)
            {
                let mark = match step.outcome {
                    StepOutcome::Ok => "✓",
                    StepOutcome::Failed => "×",
                    StepOutcome::Info | StepOutcome::User => "·",
                };
                lines.push((
                    clock_hms(step.at_ms),
                    format!("{mark} {}", step.what),
                    false,
                ));
            }
            Rows::Notes(lines)
        }
        DevtoolsTab::Recording => Rows::Notes(vec![
            note("Recording is not captured yet."),
            note("The newest frame is kept per tab for replay later."),
        ]),
    };
    let mut body_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(body)
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
    );
    body_ui.shrink_clip_rect(body);
    let count = rows.len();
    egui::ScrollArea::vertical()
        .id_salt(("browser_devtools_rows", pane.devtools.slug()))
        .auto_shrink([false, false])
        .stick_to_bottom(matches!(
            pane.devtools,
            DevtoolsTab::Console | DevtoolsTab::Network
        ))
        .show_rows(&mut body_ui, row_h, count, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for index in range {
                let (time, text, warn) = rows.row(index);
                let (cell, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
                let mut x = cell.left();
                if !time.is_empty() {
                    ui.painter().text(
                        pos2(x, cell.center().y),
                        Align2::LEFT_CENTER,
                        &time,
                        mono.clone(),
                        c.text_muted,
                    );
                    x += time_w;
                }
                let ink = if warn { c.warn } else { c.text_2 };
                let galley = crate::elide::one_line(
                    ui.painter(),
                    &text,
                    mono.clone(),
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
