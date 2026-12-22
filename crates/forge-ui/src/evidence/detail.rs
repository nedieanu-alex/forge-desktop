use std::collections::{HashMap, HashSet};

use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Layout, Margin, Rect, RichText, ScrollArea, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use forge_core::ipc_evidence::{
    CapturePart, FindingId, FindingKind, FindingRow, FindingStatus, InvestigationRow,
    InvestigationView, ItemRef, ItemRow, NoteRow, RunRow, StyleSummary,
};
use forge_core::surface::evidence::{
    EVIDENCE_BRIEF_BUILD, EVIDENCE_FINDING_ADD, EVIDENCE_FINDING_EXPORT, EVIDENCE_FINDING_STATUS,
    EVIDENCE_INVESTIGATION_DELETE, EVIDENCE_NOTE_ADD,
};
use forge_core::{SessionId, now_ms};

use super::list::dot_color;
use super::{
    BUILD_NOTE, BUILD_SELECTED, Do, ERROR_CAP, EvidenceState, FindingForm, ItemView, MEASURED_NOTE,
    MEASURED_TITLE, NO_CAPTURES, NO_FINDINGS, NO_NOTES, NO_PROJECT, NO_RUNS, NOTE_CAP,
    OPEN_SESSION, Pending, RUN_AGAIN, SAMPLE_NOTE, StatusMenu, TEXT_CAP, Tab, cap, kind_label,
    state_label, valid_next,
};
use crate::artifacts::ago_label;
use crate::artifacts::left::ellipsis;
use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::settings::kit::{self, Btn, Check, Chip, TextBox};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

const FOOTER_HEIGHT: f32 = 46.0;

pub fn parse_colour(text: &str) -> Option<Color32> {
    let text = text.trim();
    if text.starts_with('#') {
        return text
            .parse::<egui::ecolor::HexColor>()
            .ok()
            .map(|hex| hex.color());
    }
    let inner = text
        .strip_prefix("rgb(")
        .or_else(|| text.strip_prefix("rgba("))?
        .strip_suffix(')')?;
    let mut parts = inner.split([',', ' ', '/']).filter(|part| !part.is_empty());
    let mut next = || parts.next()?.parse::<u8>().ok();
    let (r, g, b) = (next()?, next()?, next()?);
    let colour: Color32 = egui::Rgba::from_srgba_unmultiplied(r, g, b, u8::MAX).into();
    Some(colour)
}

pub fn status_ink(theme: &Theme, status: FindingStatus) -> Color32 {
    match status {
        FindingStatus::Built => theme.colors.ok,
        FindingStatus::Planned => theme.colors.warn,
        FindingStatus::New | FindingStatus::Dismissed => theme.colors.text_2,
    }
}

pub fn show(ui: &mut Ui, state: &mut EvidenceState, theme: &Theme) -> Vec<Do> {
    let mut todo = Vec::new();
    let c = theme.colors;
    let rect = ui.max_rect();
    if state.project.is_none() && !state.sample {
        centred(ui, theme, rect, NO_PROJECT, "");
        return todo;
    }
    let Some(row) = state.current().cloned() else {
        let text = if state.loaded {
            "Pick an investigation, or create one on the left"
        } else {
            "Loading\u{2026}"
        };
        centred(ui, theme, rect, text, "");
        return todo;
    };
    if let Some(message) = state.error.clone() {
        ui.add_space(theme.space.s18);
        ui.horizontal(|ui| {
            ui.add_space(theme.space.s18);
            ui.label(
                RichText::new(format!("Could not load the investigation: {message}"))
                    .font(font_regular(theme.text.small))
                    .color(c.error),
            );
            if Btn::new("evidence.retry", "Retry").clicked(ui, theme) {
                todo.push(Do::Retry);
            }
        });
    }
    header(ui, state, theme, &row, &mut todo);
    banners(ui, state, theme, &row);
    tabs(ui, state, theme, &mut todo);
    let body_h = (ui.available_height() - FOOTER_HEIGHT).max(theme.sizes.button);
    kit::soft_fade(ui, theme);
    let view = state.view.take();
    let mut heights = std::mem::take(&mut state.heights);
    let area = ScrollArea::vertical()
        .id_salt("evidence.body")
        .max_height(body_h)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin::symmetric(
                    theme.space.s18 as i8,
                    theme.space.s14 as i8,
                ))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = theme.space.s8;
                    body(ui, state, theme, view.as_ref(), &mut heights, &mut todo);
                    ui.add_space(theme.space.s8);
                });
        });
    scroll_bars(ui, area.id);
    state.view = view;
    state.heights = heights;
    footer(ui, state, theme, &mut todo);
    todo
}

fn centred(ui: &mut Ui, theme: &Theme, rect: Rect, title: &str, body: &str) {
    let c = theme.colors;
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_center_size(
                rect.center(),
                vec2(rect.width().min(420.0), 80.0),
            ))
            .layout(Layout::top_down(Align::Center)),
    );
    child.label(
        RichText::new(title)
            .font(font_semibold(theme.text.base))
            .color(c.text_muted),
    );
    if !body.is_empty() {
        child.label(
            RichText::new(body)
                .font(font_regular(theme.text.dense))
                .color(c.text_muted),
        );
    }
}

fn header(
    ui: &mut Ui,
    state: &EvidenceState,
    theme: &Theme,
    row: &InvestigationRow,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    Frame::new()
        .inner_margin(Margin::symmetric(
            theme.space.s18 as i8,
            theme.space.s8 as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let left = |ui: &mut Ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s8;
                ui.label(
                    RichText::new(&row.name)
                        .font(font_semibold(theme.text.base))
                        .color(c.text),
                );
                Chip::new(&format!("{} \u{b7} {}", kind_label(row.kind), row.kind_why))
                    .show(ui, theme);
                let dot = theme.sizes.chip_dot;
                let (rect, _) = ui.allocate_exact_size(vec2(dot, dot), Sense::hover());
                ui.painter()
                    .circle_filled(rect.center(), dot / 2.0, dot_color(theme, row.state));
                ui.label(
                    RichText::new(state_label(row.state))
                        .font(font_regular(theme.text.meta))
                        .color(c.text_muted),
                );
            };
            let target_line = |ui: &mut Ui| {
                let target = crate::elide::middle(
                    ui.painter(),
                    &row.target,
                    egui::FontId::monospace(theme.text.chip),
                    c.text_muted,
                    ui.available_width(),
                );
                let cut = target.text() != row.target;
                let shown = ui.add(egui::Label::new(target));
                if cut {
                    shown.on_hover_text(&row.target);
                }
            };
            let mut right = |ui: &mut Ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s6;
                if Btn::new("evidence.investigation.delete", "Delete")
                    .danger()
                    .protected()
                    .action(EVIDENCE_INVESTIGATION_DELETE)
                    .clicked(ui, theme)
                {
                    todo.push(Do::DeleteAsk);
                }
                let session = row.session;
                if Btn::new("evidence.open_session", OPEN_SESSION)
                    .off(session.is_none().then_some("no session has run yet"))
                    .clicked(ui, theme)
                    && let Some(session) = session
                {
                    todo.push(Do::OpenSession(session));
                }
                if Btn::new("evidence.run_again", RUN_AGAIN)
                    .action(forge_core::surface::planner::PLANNER_TASK_CREATE)
                    .clicked(ui, theme)
                {
                    todo.push(Do::RunAgain);
                }
            };
            ui.horizontal_wrapped(left);
            ui.horizontal(|ui| {
                ui.set_min_height(theme.sizes.button);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    right(ui);
                    ui.with_layout(Layout::left_to_right(Align::Center), target_line);
                });
            });
            if let Some(message) = state.beside.get("run") {
                ui.label(
                    RichText::new(message)
                        .font(font_regular(theme.text.meta))
                        .color(c.error),
                );
            }
        });
    ui.painter().hline(
        ui.max_rect().x_range(),
        ui.cursor().top() - 0.5,
        Stroke::new(1.0, c.border),
    );
}

fn banners(ui: &mut Ui, state: &EvidenceState, theme: &Theme, row: &InvestigationRow) {
    let mut lines = Vec::new();
    if state.sample {
        Frame::new()
            .inner_margin(Margin {
                left: theme.space.s18 as i8,
                right: theme.space.s18 as i8,
                top: theme.space.s8 as i8,
                bottom: 0,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme.space.s6;
                    kit::dot(ui, theme, theme.colors.warn);
                    ui.label(
                        RichText::new(SAMPLE_NOTE)
                            .font(font_regular(theme.text.meta))
                            .color(theme.colors.text_muted),
                    );
                });
            });
    }
    if row.kind != forge_core::ipc_evidence::TargetKind::Web
        && state.readiness.is_some()
        && !state.rea_ready()
    {
        lines.push(
            "REA is not ready on this PC. Install what is missing from the panel on the right."
                .to_owned(),
        );
    }
    for line in lines {
        Frame::new()
            .inner_margin(Margin::symmetric(
                theme.space.s18 as i8,
                theme.space.s6 as i8,
            ))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                kit::banner(ui, theme, &line, None);
            });
    }
}

fn tabs(ui: &mut Ui, state: &EvidenceState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let counts = state.view.as_ref().map(|view| {
        let captures = view
            .items
            .iter()
            .filter(|item| matches!(item.item, ItemRef::Capture(_)))
            .count();
        [
            view.findings.len(),
            captures,
            view.notes.len(),
            view.runs.len(),
        ]
    });
    Frame::new()
        .inner_margin(Margin::symmetric(
            theme.space.s14 as i8,
            theme.space.s6 as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s4;
                for (index, tab) in Tab::ALL.iter().enumerate() {
                    let label = match counts {
                        Some(counts) => format!("{} \u{b7} {}", tab.title(), counts[index]),
                        None => tab.title().to_owned(),
                    };
                    let on = state.tab == *tab;
                    let galley = ui.painter().layout_no_wrap(
                        label.clone(),
                        font_regular(theme.text.small),
                        c.text,
                    );
                    let size = galley.size() + vec2(theme.space.s10 * 2.0, theme.space.s4 * 2.0);
                    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                    let fill = if on {
                        c.selected
                    } else {
                        kit::state_fill(
                            theme,
                            Some(kit::interaction(&response)),
                            Color32::TRANSPARENT,
                        )
                    };
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(theme.radii.r6), fill);
                    let ink = if on {
                        c.text_strong
                    } else if response.hovered() {
                        c.text
                    } else {
                        c.text_muted
                    };
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        &label,
                        font_regular(theme.text.small),
                        ink,
                    );
                    AgentControl::tab(format!("evidence.tab.{}", tab.slug()), label)
                        .selected(on)
                        .attach(ui, &response);
                    if response.clicked() {
                        todo.push(Do::Tab(*tab));
                    }
                }
            });
        });
    ui.painter().hline(
        ui.max_rect().x_range(),
        ui.cursor().top() - 0.5,
        Stroke::new(1.0, c.border),
    );
}

fn body(
    ui: &mut Ui,
    state: &mut EvidenceState,
    theme: &Theme,
    view: Option<&InvestigationView>,
    heights: &mut HashMap<String, f32>,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let Some(view) = view else {
        ui.label(
            RichText::new("Loading\u{2026}")
                .font(font_regular(theme.text.dense))
                .color(c.text_muted),
        );
        return;
    };
    match state.tab {
        Tab::Findings => findings(ui, state, theme, view, heights, todo),
        Tab::Captures => captures(ui, state, theme, view, heights, todo),
        Tab::Notes => notes(ui, state, theme, view, heights, todo),
        Tab::Runs => runs(ui, theme, view, heights, todo),
    }
}

fn empty(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.label(
        RichText::new(text)
            .font(font_regular(theme.text.dense))
            .color(theme.colors.text_muted),
    );
}

fn list_header(ui: &Ui, total: usize) {
    agent_list(ui, ui.unique_id(), total, 1, total);
}

fn findings(
    ui: &mut Ui,
    state: &mut EvidenceState,
    theme: &Theme,
    view: &InvestigationView,
    heights: &mut HashMap<String, f32>,
    todo: &mut Vec<Do>,
) {
    ui.horizontal(|ui| {
        if Btn::new("evidence.finding.new", "New finding")
            .small()
            .action(EVIDENCE_FINDING_ADD)
            .off(state.form.is_some().then_some("the form is open"))
            .clicked(ui, theme)
        {
            todo.push(Do::NewFindingOpen);
        }
    });
    if state.form.is_some() {
        finding_form(ui, state, theme, view, todo);
    }
    list_header(ui, view.findings.len());
    if view.findings.is_empty() {
        empty(ui, theme, NO_FINDINGS);
    }
    let EvidenceState {
        checked,
        menu,
        beside,
        ..
    } = state;
    for finding in &view.findings {
        let key = format!("f:{}:{}", finding.id.0, menu_open(menu, finding.id));
        kit::virtual_row(ui, heights, &key, |ui| {
            finding_card(ui, theme, finding, checked, menu, beside, todo);
        });
    }
    if let Some(measured) = &view.measured {
        measured_card(ui, theme, measured);
    }
}

fn menu_open(menu: &Option<StatusMenu>, finding: FindingId) -> u8 {
    match menu {
        Some(menu) if menu.finding == finding && menu.dismissing => 2,
        Some(menu) if menu.finding == finding => 1,
        _ => 0,
    }
}

fn finding_card(
    ui: &mut Ui,
    theme: &Theme,
    finding: &FindingRow,
    checked: &HashSet<FindingId>,
    menu: &mut Option<StatusMenu>,
    beside: &HashMap<String, String>,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let on = checked.contains(&finding.id);
    let border = on.then_some(c.border_focus);
    kit::card(ui, theme, border, theme.space.s10 as i8, |ui| {
        ui.spacing_mut().item_spacing.y = theme.space.s2;
        ui.horizontal(|ui| {
            ui.set_min_height(theme.sizes.small_btn);
            ui.spacing_mut().item_spacing.x = theme.space.s10;
            if Check::new(
                &format!("evidence.finding.check:{}", finding.id.0),
                &finding.title,
                on,
            )
            .text("")
            .show(ui, theme)
            {
                todo.push(Do::Check(finding.id));
            }
            let kind = match finding.kind {
                FindingKind::Ui => "ui",
                FindingKind::Feature => "feature",
            };
            Chip::new(kind).small().show(ui, theme);
            let chip_w = kit::chip_width(ui, theme, finding.status.as_str());
            let export_w = Btn::new("x", "Export").small().natural_width(ui, theme);
            let room = (ui.available_width() - chip_w - export_w - theme.space.s10 * 3.0)
                .max(theme.space.s22);
            let galley = ellipsis(
                ui,
                &finding.title,
                font_semibold(theme.text.dense),
                c.text,
                room,
            );
            let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
            let elided = galley.elided;
            ui.painter().galley(rect.min, galley, c.text);
            if elided {
                response.on_hover_text(&finding.title);
            }
            kit::right(ui, |ui| {
                if Btn::new(
                    &format!("evidence.finding.export:{}", finding.id.0),
                    "Export",
                )
                .small()
                .action(EVIDENCE_FINDING_EXPORT)
                .clicked(ui, theme)
                {
                    todo.push(Do::Export(finding.id));
                }
                if status_chip(ui, theme, finding).clicked() {
                    todo.push(Do::OpenMenu(finding.id));
                }
            });
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s10;
            ui.add_space(theme.sizes.check_box + theme.space.s8 + theme.space.s10);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = theme.space.s2;
                ui.label(
                    RichText::new(cap(&finding.what, TEXT_CAP))
                        .font(font_regular(theme.text.meta))
                        .color(c.text_muted),
                );
                let cites = if finding.cites.is_empty() {
                    "cites nothing yet".to_owned()
                } else {
                    format!(
                        "cites {}",
                        finding
                            .cites
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                ui.label(
                    RichText::new(cites)
                        .font(egui::FontId::monospace(theme.text.chip_small))
                        .color(c.text_muted),
                );
            });
        });
        if let Some(open) = menu.as_mut().filter(|open| open.finding == finding.id) {
            status_menu(ui, theme, open, todo);
        }
        if let Some(message) = beside.get(&format!("finding:{}", finding.id.0)) {
            ui.label(
                RichText::new(message)
                    .font(font_regular(theme.text.meta))
                    .color(c.error),
            );
        }
    });
}

fn status_chip(ui: &mut Ui, theme: &Theme, finding: &FindingRow) -> egui::Response {
    let c = theme.colors;
    let text = finding.status.as_str();
    let font = font_regular(theme.text.chip_small);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, c.text);
    let size = galley.size() + vec2(theme.space.s8 * 2.0, theme.space.s2 * 2.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let ink = status_ink(theme, finding.status);
    let stroke = if response.hovered() {
        c.text_muted
    } else {
        c.border_strong
    };
    let fill = if response.is_pointer_button_down_on() {
        c.selected
    } else {
        c.surface
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r6),
        fill,
        Stroke::new(1.0, stroke),
        StrokeKind::Inside,
    );
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, ink);
    AgentControl::button(
        format!("evidence.finding.status:{}", finding.id.0),
        format!("Status {text}"),
    )
    .action(EVIDENCE_FINDING_STATUS)
    .attach(ui, &response);
    response.on_hover_text("Change status")
}

fn status_menu(ui: &mut Ui, theme: &Theme, menu: &mut StatusMenu, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let id = menu.finding;
    ui.add_space(theme.space.s6);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s6;
        ui.label(
            RichText::new("Move to")
                .font(font_regular(theme.text.meta))
                .color(c.text_muted),
        );
        for status in valid_next(menu.from) {
            let label = status.as_str();
            let on = *status == FindingStatus::Dismissed && menu.dismissing;
            let clicked = Btn::new(&format!("evidence.finding.move:{}.{label}", id.0), label)
                .small()
                .selected(on)
                .action(EVIDENCE_FINDING_STATUS)
                .clicked(ui, theme);
            if clicked {
                if *status == FindingStatus::Dismissed {
                    todo.push(Do::StartDismiss);
                } else {
                    todo.push(Do::Move(id, *status));
                }
            }
        }
        if Btn::new("evidence.finding.menu.close", "Cancel")
            .small()
            .clicked(ui, theme)
        {
            todo.push(Do::CloseMenu);
        }
    });
    if menu.dismissing {
        ui.add_space(theme.space.s4);
        TextBox::new(&format!("evidence.finding.reason:{}", id.0), "Reason")
            .hint("Why dismiss it? A reason is needed")
            .show(ui, theme, &mut menu.reason);
        let empty = menu.reason.trim().is_empty();
        if Btn::new(&format!("evidence.finding.dismiss:{}", id.0), "Dismiss")
            .small()
            .danger()
            .action(EVIDENCE_FINDING_STATUS)
            .off(empty.then_some("a reason is needed"))
            .clicked(ui, theme)
        {
            todo.push(Do::Move(id, FindingStatus::Dismissed));
        }
    }
}

fn finding_form(
    ui: &mut Ui,
    state: &mut EvidenceState,
    theme: &Theme,
    view: &InvestigationView,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let refs: Vec<ItemRef> = view
        .items
        .iter()
        .map(|item| item.item)
        .chain(view.notes.iter().map(|note| ItemRef::Note(note.id)))
        .collect();
    let error = state.beside.get("form").cloned();
    let Some(form) = state.form.as_mut() else {
        return;
    };
    kit::card(ui, theme, None, theme.space.s10 as i8, |ui| {
        ui.spacing_mut().item_spacing.y = theme.space.s6;
        kit::heading(ui, theme, "New finding");
        ui.horizontal(|ui| {
            for (kind, label) in [(FindingKind::Ui, "ui"), (FindingKind::Feature, "feature")] {
                if Btn::new(&format!("evidence.form.kind.{label}"), label)
                    .small()
                    .selected(form.kind == kind)
                    .clicked(ui, theme)
                {
                    form.kind = kind;
                }
            }
        });
        TextBox::new("evidence.form.title", "Finding title")
            .hint("Short title")
            .show(ui, theme, &mut form.title);
        TextBox::new("evidence.form.what", "What was seen")
            .hint("What it is and how it behaves")
            .rows(3)
            .show(ui, theme, &mut form.what);
        kit::muted_sized(ui, theme, "Cites", theme.text.meta);
        ui.horizontal_wrapped(|ui| {
            if refs.is_empty() {
                kit::muted_sized(ui, theme, "Nothing captured yet", theme.text.meta);
            }
            for item in &refs {
                let on = form.cites.contains(item);
                if Check::new(&format!("evidence.form.cite:{item}"), &item.to_string(), on)
                    .show(ui, theme)
                {
                    toggle_cite(form, *item);
                }
            }
        });
        if let Some(message) = &error {
            ui.label(
                RichText::new(message)
                    .font(font_regular(theme.text.meta))
                    .color(c.error),
            );
        }
        ui.horizontal(|ui| {
            let empty = form.title.trim().is_empty();
            if Btn::new("evidence.form.file", "File finding")
                .small()
                .primary()
                .action(EVIDENCE_FINDING_ADD)
                .off(empty.then_some("type a title first"))
                .clicked(ui, theme)
            {
                todo.push(Do::FileFinding);
            }
            if Btn::new("evidence.form.cancel", "Cancel")
                .small()
                .clicked(ui, theme)
            {
                todo.push(Do::NewFindingCancel);
            }
        });
    });
}

fn toggle_cite(form: &mut FindingForm, item: ItemRef) {
    if let Some(at) = form.cites.iter().position(|have| *have == item) {
        form.cites.remove(at);
    } else if form.cites.len() < forge_core::ipc_evidence::CITES_MAX {
        form.cites.push(item);
    }
}

fn measured_card(ui: &mut Ui, theme: &Theme, measured: &StyleSummary) {
    let c = theme.colors;
    kit::card(ui, theme, None, theme.space.s12 as i8, |ui| {
        ui.spacing_mut().item_spacing.y = theme.space.s8;
        ui.horizontal(|ui| {
            kit::heading(
                ui,
                theme,
                &format!("{MEASURED_TITLE} \u{b7} capture {}", measured.from),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                kit::muted_sized(ui, theme, MEASURED_NOTE, theme.text.chip_small);
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(theme.space.s10, theme.space.s6);
            for colour in measured.colours.iter().take(16) {
                let side = theme.space.s16;
                let (rect, _) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
                if let Some(fill) = parse_colour(colour) {
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(theme.radii.r6 / 2), fill);
                }
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(theme.radii.r6 / 2),
                    Stroke::new(1.0, c.border_strong),
                    StrokeKind::Inside,
                );
                ui.label(
                    RichText::new(cap(colour, 24))
                        .font(egui::FontId::monospace(theme.text.chip_small))
                        .color(c.text),
                );
            }
        });
        let line = format!(
            "font: {} \u{b7} radius {} \u{b7} spacing {}",
            list_text(&measured.fonts, ", "),
            list_text(&measured.radius, " / "),
            list_text(&measured.spacing, " / ")
        );
        ui.label(
            RichText::new(cap(&line, TEXT_CAP))
                .font(egui::FontId::monospace(theme.text.chip_small))
                .color(c.text_muted),
        );
    });
}

fn list_text(items: &[String], joiner: &str) -> String {
    if items.is_empty() {
        return "\u{2014}".to_owned();
    }
    items
        .iter()
        .take(8)
        .map(|item| cap(item, 40))
        .collect::<Vec<_>>()
        .join(joiner)
}

fn captures(
    ui: &mut Ui,
    state: &mut EvidenceState,
    theme: &Theme,
    view: &InvestigationView,
    heights: &mut HashMap<String, f32>,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    if let Some(item) = &state.item {
        viewer(ui, theme, item, todo);
    }
    let rows: Vec<&ItemRow> = view
        .items
        .iter()
        .filter(|item| matches!(item.item, ItemRef::Capture(_)))
        .collect();
    list_header(ui, rows.len());
    if rows.is_empty() {
        empty(ui, theme, NO_CAPTURES);
    }
    let now = now_ms();
    for item in rows {
        let key = format!("c:{}", item.item);
        kit::virtual_row(ui, heights, &key, |ui| {
            let (rect, response) = ui.allocate_exact_size(
                vec2(ui.available_width(), theme.sizes.button * 1.6),
                Sense::click(),
            );
            let fill = kit::state_fill(theme, Some(kit::interaction(&response)), c.panel);
            ui.painter().rect(
                rect,
                CornerRadius::same(theme.radii.r10),
                fill,
                Stroke::new(1.0, c.border_strong),
                StrokeKind::Inside,
            );
            ui.painter().text(
                pos2(rect.left() + theme.space.s12, rect.center().y),
                Align2::LEFT_CENTER,
                item.item.to_string(),
                egui::FontId::monospace(theme.text.small),
                c.text_muted,
            );
            let meta = format!(
                "{} \u{b7} {}",
                kit::bytes_text(item.bytes),
                ago_label(item.at_ms, now)
            );
            let meta_w =
                crate::theme::text_width(ui.painter(), &meta, font_regular(theme.text.meta));
            ui.painter().text(
                pos2(rect.right() - theme.space.s12, rect.center().y),
                Align2::RIGHT_CENTER,
                &meta,
                font_regular(theme.text.meta),
                c.text_muted,
            );
            let summary = ellipsis(
                ui,
                &cap(&item.summary, TEXT_CAP),
                font_regular(theme.text.dense),
                c.text,
                rect.width() - theme.space.s12 * 3.0 - meta_w - theme.space.s22 * 2.0,
            );
            ui.painter().galley(
                pos2(
                    rect.left() + theme.space.s12 + theme.space.s22 * 2.0,
                    rect.center().y - summary.size().y / 2.0,
                ),
                summary,
                c.text,
            );
            AgentControl::row(
                format!("evidence.capture:{}", item.item),
                item.summary.clone(),
            )
            .attach(ui, &response);
            if response.clicked() {
                todo.push(Do::OpenItem(item.item));
            }
        });
    }
}

pub fn parts_for(item: ItemRef) -> &'static [CapturePart] {
    match item {
        ItemRef::Capture(_) => &[
            CapturePart::Summary,
            CapturePart::A11y,
            CapturePart::Styles,
            CapturePart::Assets,
            CapturePart::Html,
        ],
        ItemRef::Rea(_) => &[CapturePart::Summary, CapturePart::Result],
        ItemRef::Note(_) => &[],
    }
}

pub fn viewer(ui: &mut Ui, theme: &Theme, item: &ItemView, todo: &mut Vec<Do>) {
    let c = theme.colors;
    kit::card(ui, theme, None, theme.space.s10 as i8, |ui| {
        ui.spacing_mut().item_spacing.y = theme.space.s6;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s6;
            kit::mono(ui, theme, &item.item.to_string(), c.text);
            for part in parts_for(item.item) {
                if Btn::new(&format!("evidence.part.{part}"), part.as_str())
                    .small()
                    .selected(*part == item.part)
                    .clicked(ui, theme)
                {
                    todo.push(Do::Part(*part));
                }
            }
            if Btn::new("evidence.item.close", "Close")
                .small()
                .clicked(ui, theme)
            {
                todo.push(Do::CloseItem);
            }
        });
        kit::muted_sized(
            ui,
            theme,
            "Captured content is shown as plain text and is never run.",
            theme.text.chip_small,
        );
        if item.loading && item.text.is_empty() {
            kit::muted(ui, theme, "Loading\u{2026}");
        }
        if let Some(message) = &item.error {
            ui.label(
                RichText::new(cap(message, ERROR_CAP))
                    .font(font_regular(theme.text.meta))
                    .color(c.error),
            );
        }
        let area = ScrollArea::vertical()
            .id_salt("evidence.item.text")
            .max_height(theme.sizes.preview_height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(&item.text)
                            .font(egui::FontId::monospace(theme.text.chip_small))
                            .color(c.text_2),
                    )
                    .selectable(true),
                );
            });
        scroll_bars(ui, area.id);
        if item.more.is_some()
            && Btn::new("evidence.item.more", "Load more")
                .small()
                .off(item.loading.then_some("loading"))
                .clicked(ui, theme)
        {
            todo.push(Do::MoreItem);
        }
    });
}

fn notes(
    ui: &mut Ui,
    state: &mut EvidenceState,
    theme: &Theme,
    view: &InvestigationView,
    heights: &mut HashMap<String, f32>,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    TextBox::new("evidence.note.input", "Add a note")
        .hint("A note for you and the agents")
        .rows(3)
        .show(ui, theme, &mut state.note_input);
    ui.horizontal(|ui| {
        let empty = state.note_input.trim().is_empty();
        if Btn::new("evidence.note.add", "Add note")
            .small()
            .primary()
            .action(EVIDENCE_NOTE_ADD)
            .off(if state.waiting(|kind| matches!(kind, Pending::Note)) {
                Some("adding")
            } else {
                empty.then_some("type a note first")
            })
            .clicked(ui, theme)
        {
            todo.push(Do::NoteAdd);
        }
        if let Some(message) = state.beside.get("note") {
            ui.label(
                RichText::new(message)
                    .font(font_regular(theme.text.meta))
                    .color(c.error),
            );
        }
    });
    list_header(ui, view.notes.len());
    if view.notes.is_empty() {
        empty(ui, theme, NO_NOTES);
    }
    let now = now_ms();
    for note in &view.notes {
        let key = format!("note:{}", note.id);
        kit::virtual_row(ui, heights, &key, |ui| note_card(ui, theme, note, now));
    }
}

fn who(by: forge_core::ipc_evidence::EvidenceBy) -> String {
    match by {
        forge_core::ipc_evidence::EvidenceBy::You => "you".to_owned(),
        forge_core::ipc_evidence::EvidenceBy::Session(session) => {
            format!("session #{}", session.0)
        }
    }
}

fn note_card(ui: &mut Ui, theme: &Theme, note: &NoteRow, now: i64) {
    let c = theme.colors;
    kit::card(ui, theme, None, theme.space.s10 as i8, |ui| {
        ui.spacing_mut().item_spacing.y = theme.space.s2;
        ui.label(
            RichText::new(cap(&note.text, NOTE_CAP))
                .font(font_regular(theme.text.dense))
                .color(c.text),
        );
        ui.label(
            RichText::new(format!(
                "note-{} \u{b7} {} \u{b7} {}",
                note.id,
                who(note.by),
                ago_label(note.at_ms, now)
            ))
            .font(egui::FontId::monospace(theme.text.chip_small))
            .color(c.text_muted),
        );
    });
}

fn runs(
    ui: &mut Ui,
    theme: &Theme,
    view: &InvestigationView,
    heights: &mut HashMap<String, f32>,
    todo: &mut Vec<Do>,
) {
    list_header(ui, view.runs.len());
    if view.runs.is_empty() {
        empty(ui, theme, NO_RUNS);
    }
    let now = now_ms();
    for run in &view.runs {
        let key = format!("run:{}:{}", run.id.0, state_label(run.state));
        kit::virtual_row(ui, heights, &key, |ui| run_card(ui, theme, run, now, todo));
    }
}

fn run_card(ui: &mut Ui, theme: &Theme, run: &RunRow, now: i64, todo: &mut Vec<Do>) {
    let c = theme.colors;
    kit::card(ui, theme, None, theme.space.s10 as i8, |ui| {
        ui.spacing_mut().item_spacing.y = theme.space.s2;
        ui.horizontal(|ui| {
            let what = match (&run.kind, &run.tool) {
                (forge_core::ipc_evidence::RunKind::Rea, Some(tool)) => {
                    format!("REA run {} \u{b7} {}", run.id.0, cap(tool, 60))
                }
                (forge_core::ipc_evidence::RunKind::Rea, None) => {
                    format!("REA run {}", run.id.0)
                }
                (forge_core::ipc_evidence::RunKind::Capture, _) => {
                    format!("Capture run {}", run.id.0)
                }
            };
            ui.label(
                RichText::new(what)
                    .font(font_medium(theme.text.dense))
                    .color(c.text),
            );
            let ink = match run.state {
                forge_core::ipc_evidence::RunState::Finished => c.ok,
                forge_core::ipc_evidence::RunState::Failed => c.error,
                forge_core::ipc_evidence::RunState::Cancelled => c.warn,
                forge_core::ipc_evidence::RunState::Idle
                | forge_core::ipc_evidence::RunState::Running => c.text_2,
            };
            Chip::new(state_label(run.state))
                .small()
                .ink(ink)
                .show(ui, theme);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(session) = run.session {
                    session_link(ui, theme, run.id.0, session, todo);
                }
            });
        });
        ui.label(
            RichText::new(format!("started {}", ago_label(run.started_ms, now)))
                .font(font_regular(theme.text.meta))
                .color(c.text_muted),
        );
        if let Some(error) = &run.error {
            ui.label(
                RichText::new(cap(error, ERROR_CAP))
                    .font(font_regular(theme.text.meta))
                    .color(c.error),
            );
        }
    });
}

fn session_link(ui: &mut Ui, theme: &Theme, run: i64, session: SessionId, todo: &mut Vec<Do>) {
    if Btn::new(
        &format!("evidence.run.session:{run}"),
        &format!("Session #{}", session.0),
    )
    .small()
    .clicked(ui, theme)
    {
        todo.push(Do::OpenSession(session));
    }
}

fn footer(ui: &mut Ui, state: &EvidenceState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let selected = state.selected_findings().len();
    let rect = ui.available_rect_before_wrap();
    let bar = Rect::from_min_size(rect.min, vec2(rect.width(), FOOTER_HEIGHT));
    ui.painter()
        .hline(bar.x_range(), bar.top() + 0.5, Stroke::new(1.0, c.border));
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(bar.shrink2(vec2(theme.space.s18, theme.space.s10)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    let (text, ink) = match state.beside.get("build") {
        Some(message) => (message.clone(), c.error),
        None => (
            format!("{selected} selected \u{b7} {BUILD_NOTE}"),
            c.text_muted,
        ),
    };
    child.label(
        RichText::new(text)
            .font(font_regular(theme.text.small))
            .color(ink),
    );
    child.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if Btn::new("evidence.build", BUILD_SELECTED)
            .primary()
            .action(EVIDENCE_BRIEF_BUILD)
            .off(if state.waiting(|kind| matches!(kind, Pending::Brief)) {
                Some("building")
            } else {
                (selected == 0).then_some("select a finding first")
            })
            .clicked(ui, theme)
        {
            todo.push(Do::BuildSelected);
        }
    });
    ui.advance_cursor_after_rect(bar);
}
