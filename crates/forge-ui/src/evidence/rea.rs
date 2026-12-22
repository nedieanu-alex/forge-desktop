use egui::{Align, Frame, Layout, Margin, RichText, ScrollArea, Sense, Stroke, Ui, vec2};
use forge_core::ipc_evidence::{ItemRef, ItemRow, Ready, ReadyRow, ReadyTool};
use forge_core::surface::evidence::EVIDENCE_REA_INSTALL;

use super::{
    CHECK_AGAIN, Do, EvidenceState, INSTALL_MISSING, NO_RESULTS, PRIVACY, REA_BLURB, REA_CHIP,
    READY_TITLE, SAVED_RESULTS, TEXT_CAP, cap,
};
use crate::artifacts::left::ellipsis;
use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::settings::kit::{self, Btn, Chip};
use crate::theme::{Theme, font_regular, font_semibold};

pub fn tool_label(tool: ReadyTool) -> &'static str {
    match tool {
        ReadyTool::Rea => "REA",
        ReadyTool::Node => "Node",
        ReadyTool::Ghidra => "Ghidra",
        ReadyTool::Jdk => "JDK",
        ReadyTool::Apktool => "apktool",
        ReadyTool::Jadx => "jadx",
        ReadyTool::Adb => "adb",
    }
}

pub fn ready_mark(state: Ready) -> &'static str {
    match state {
        Ready::Found => "\u{2713}",
        Ready::Missing => "\u{2717}",
        Ready::Optional => "\u{2013}",
    }
}

pub fn show(ui: &mut Ui, state: &mut EvidenceState, theme: &Theme) -> Vec<Do> {
    let mut todo = Vec::new();
    kit::soft_fade(ui, theme);
    let area = ScrollArea::vertical()
        .id_salt("evidence.rea")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            intro(ui, state, theme);
            ready(ui, state, theme, &mut todo);
            results(ui, state, theme, &mut todo);
        });
    scroll_bars(ui, area.id);
    todo
}

fn section(ui: &mut Ui, theme: &Theme, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .inner_margin(Margin::symmetric(
            theme.space.s14 as i8,
            theme.space.s12 as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = theme.space.s6;
            add(ui);
        });
    ui.painter().hline(
        ui.max_rect().x_range(),
        ui.cursor().top() - 0.5,
        Stroke::new(1.0, theme.colors.border),
    );
}

fn intro(ui: &mut Ui, state: &EvidenceState, theme: &Theme) {
    let c = theme.colors;
    section(ui, theme, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            ui.label(
                RichText::new("REA")
                    .font(font_semibold(theme.text.dense))
                    .color(c.text),
            );
            Chip::new(REA_CHIP).small().show(ui, theme);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let dot = if state.rea_ready() {
                    c.ok
                } else if state.readiness.is_some() {
                    c.warn
                } else {
                    c.dot_idle
                };
                kit::dot(ui, theme, dot);
            });
        });
        kit::muted_sized(ui, theme, REA_BLURB, theme.text.meta);
    });
}

fn ready(ui: &mut Ui, state: &EvidenceState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    section(ui, theme, |ui| {
        ui.horizontal(|ui| {
            kit::heading(ui, theme, READY_TITLE);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if Btn::new("evidence.ready.check", CHECK_AGAIN)
                    .small()
                    .clicked(ui, theme)
                {
                    todo.push(Do::CheckReady);
                }
            });
        });
        if let Some(message) = &state.readiness_error {
            ui.label(
                RichText::new(message)
                    .font(font_regular(theme.text.meta))
                    .color(c.error),
            );
        }
        match &state.readiness {
            Some(view) => {
                for row in &view.rows {
                    ready_row(ui, theme, row);
                }
            }
            None => kit::muted_sized(ui, theme, "Checking\u{2026}", theme.text.small),
        }
        let off = match (&state.readiness, state.missing_install()) {
            (None, _) => Some("checking what is installed"),
            (Some(_), None) => Some("nothing Forge can install is missing"),
            (Some(_), Some(_)) => None,
        };
        let width = ui.available_width();
        if Btn::new("evidence.install.open", INSTALL_MISSING)
            .protected()
            .action(EVIDENCE_REA_INSTALL)
            .off(off)
            .width(width)
            .clicked(ui, theme)
        {
            todo.push(Do::InstallOpen);
        }
        if Btn::new("evidence.locate.open", "Locate other tools\u{2026}")
            .protected()
            .width(width)
            .clicked(ui, theme)
        {
            todo.push(Do::LocateOpen);
        }
        kit::muted_sized(
            ui,
            theme,
            "Forge installs only REA and Node, into a folder you choose. The rest you point to.",
            theme.text.chip_small,
        );
    });
}

fn ready_row(ui: &mut Ui, theme: &Theme, row: &ReadyRow) {
    let c = theme.colors;
    let ink = match row.state {
        Ready::Found => c.ok,
        Ready::Missing => c.error,
        Ready::Optional => c.text_muted,
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        let (rect, _) =
            ui.allocate_exact_size(vec2(theme.space.s12, theme.space.s14), Sense::hover());
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            ready_mark(row.state),
            font_regular(theme.text.small),
            ink,
        );
        ui.label(
            RichText::new(tool_label(row.tool))
                .font(font_regular(theme.text.small))
                .color(c.text),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let galley = ellipsis(
                ui,
                &cap(&row.note, 80),
                font_regular(theme.text.chip_small),
                c.text_muted,
                ui.available_width(),
            );
            let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
            ui.painter().galley(rect.min, galley, c.text_muted);
        });
    });
}

fn results(ui: &mut Ui, state: &EvidenceState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let rows: Vec<&ItemRow> = state
        .view
        .iter()
        .flat_map(|view| view.items.iter())
        .filter(|item| matches!(item.item, ItemRef::Rea(_)))
        .collect();
    section(ui, theme, |ui| {
        kit::heading(ui, theme, SAVED_RESULTS);
        agent_list(ui, ui.unique_id(), rows.len(), 1, rows.len());
        if rows.is_empty() {
            kit::muted_sized(ui, theme, NO_RESULTS, theme.text.small);
        }
        for item in rows {
            let (rect, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), theme.space.s18), Sense::click());
            ui.painter().rect_filled(
                rect,
                egui::CornerRadius::same(theme.radii.r6),
                kit::state_fill(
                    theme,
                    Some(kit::interaction(&response)),
                    egui::Color32::TRANSPARENT,
                ),
            );
            let id = item.item.to_string();
            let id_w = crate::theme::text_width(
                ui.painter(),
                &id,
                egui::FontId::monospace(theme.text.chip_small),
            );
            ui.painter().text(
                egui::pos2(rect.left() + theme.space.s4, rect.center().y),
                egui::Align2::LEFT_CENTER,
                &id,
                egui::FontId::monospace(theme.text.chip_small),
                c.text_muted,
            );
            let galley = ellipsis(
                ui,
                &cap(&item.summary, TEXT_CAP),
                egui::FontId::monospace(theme.text.chip_small),
                c.text_2,
                rect.width() - id_w - theme.space.s14,
            );
            ui.painter().galley(
                egui::pos2(
                    rect.left() + theme.space.s4 + id_w + theme.space.s6,
                    rect.center().y - galley.size().y / 2.0,
                ),
                galley,
                c.text_2,
            );
            AgentControl::row(format!("evidence.result:{id}"), item.summary.clone())
                .attach(ui, &response);
            let response = response.on_hover_text(cap(&item.summary, TEXT_CAP));
            if response.clicked() {
                todo.push(Do::OpenItem(item.item));
            }
        }
        kit::muted_sized(ui, theme, PRIVACY, theme.text.chip_small);
    });
}
