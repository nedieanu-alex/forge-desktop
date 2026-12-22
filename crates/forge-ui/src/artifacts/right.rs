use egui::{
    Align2, Color32, CornerRadius, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, pos2,
    vec2,
};
use forge_core::ipc_artifacts::{EditBy, EditRow, ExportFormat};
use forge_core::now_ms;
use forge_core::surface::artifacts::{
    ARTIFACT_COMMENT_ADD, ARTIFACT_COMMENT_RESOLVE, ARTIFACT_EXPORT, ARTIFACT_HANDOFF,
    ARTIFACT_UNDO,
};

use super::left::ellipsis;
use super::{ArtifactsState, Do, Filter, LATER, Tab, ago_label, edit_words, tokens_label};
use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::settings::kit::{Btn, TextBox, disabled_ink, interaction, section_font, state_fill};
use crate::theme::{Theme, font_regular, font_semibold};

pub const AGENT_HINT: &str = "Describe a change \u{b7} select layers to focus";
pub const NO_AGENT_EDITS: &str =
    "No agent edits on this board yet. Describe a change below, or ask an agent from Sessions.";
pub const NO_EDITS: &str = "No edits on this board yet";
pub const NO_COMMENTS: &str = "No comments on this canvas";
pub const PLATFORM_NOTE: &str = "PNG and PDF export are not available yet; HTML export works";
pub const NOTHING_WRITTEN: &str = "Nothing was rewritten.";
pub const TODAY_NOTE: &str = "Reads are counted in the session, not here.";
const DAY_MS: i64 = 86_400_000;

fn tab_label(tab: Tab, state: &ArtifactsState) -> String {
    match tab {
        Tab::History => "History".to_owned(),
        Tab::Agent => "Agent".to_owned(),
        Tab::Comments => format!("Comments {}", state.comment_count()),
        Tab::Export => "Export".to_owned(),
    }
}

pub fn show(ui: &mut Ui, state: &mut ArtifactsState, theme: &Theme) -> Vec<Do> {
    let mut todo = Vec::new();
    let c = theme.colors;
    let rect = ui.max_rect();
    let strip = Rect::from_min_size(rect.min, vec2(rect.width(), theme.sizes.tab_bar));
    let mut items: Vec<(Option<Tab>, &str, String)> = vec![(None, "design", "Design".to_owned())];
    for (tab, id) in [
        (Tab::Agent, "agent"),
        (Tab::History, "history"),
        (Tab::Comments, "comments"),
        (Tab::Export, "export"),
    ] {
        items.push((Some(tab), id, tab_label(tab, state)));
    }
    let widths: Vec<f32> = items
        .iter()
        .map(|(_, _, label)| {
            crate::theme::text_width(ui.painter(), label, font_regular(theme.text.dense))
        })
        .collect();
    let edge = theme.space.s8;
    let gap = theme.space.s2;
    let count = items.len() as f32;
    let spare = strip.width() - 2.0 * edge - widths.iter().sum::<f32>() - gap * (count - 1.0);
    let pad = (spare / (2.0 * count)).clamp(theme.space.s2, theme.space.s8);
    let mut x = strip.left() + edge;
    for ((tab, id, label), width) in items.into_iter().zip(widths) {
        let item = Rect::from_min_size(
            pos2(x, strip.center().y - theme.sizes.small_btn / 2.0),
            vec2(width + 2.0 * pad, theme.sizes.small_btn),
        );
        x = item.right() + gap;
        let response = ui.interact(
            item,
            ui.scope_id().with(("artifacts.tab", id)),
            if tab.is_some() {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let on = tab.is_some_and(|tab| tab == state.tab);
        let ink = match (tab, on) {
            (None, _) => disabled_ink(theme),
            (Some(_), true) => c.text_strong,
            (Some(_), false) if response.hovered() => c.text,
            (Some(_), false) => c.text_muted,
        };
        if tab.is_some() {
            let fill = if on {
                c.selected
            } else {
                state_fill(theme, Some(interaction(&response)), Color32::TRANSPARENT)
            };
            ui.painter()
                .rect_filled(item, CornerRadius::same(theme.radii.r8), fill);
        }
        ui.painter().text(
            item.center(),
            Align2::CENTER_CENTER,
            &label,
            font_regular(theme.text.dense),
            ink,
        );
        let mut control =
            AgentControl::tab(format!("artifacts.tab.{id}"), label.as_str()).selected(on);
        if tab.is_none() {
            control = control.disabled(LATER);
            response.clone().on_hover_text(LATER);
        }
        control.attach(ui, &response);
        if let Some(tab) = tab
            && response.clicked()
        {
            todo.push(Do::Tab(tab));
        }
    }
    let body = Rect::from_min_max(pos2(rect.left(), strip.bottom()), rect.max)
        .shrink2(vec2(theme.space.s16, theme.space.s14));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(body)
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
    );
    child.shrink_clip_rect(rect);
    if state.canvas().is_none() {
        child.label(
            RichText::new("Open or create a canvas to see its edits")
                .font(font_regular(theme.text.dense))
                .color(c.text_muted),
        );
        return todo;
    }
    match state.tab {
        Tab::History => history(&mut child, state, theme, &mut todo),
        Tab::Agent => agent(&mut child, state, theme, &mut todo),
        Tab::Comments => comments(&mut child, state, theme, &mut todo),
        Tab::Export => export(&mut child, state, theme, &mut todo),
    }
    todo
}

fn card(ui: &mut Ui, theme: &Theme, title: &str, body: &str) {
    let c = theme.colors;
    let width = ui.available_width();
    let pad = theme.space.s12;
    let title_g =
        ui.painter()
            .layout_no_wrap(title.to_owned(), font_semibold(theme.text.dense), c.ok);
    let body_g = ui.painter().layout(
        body.to_owned(),
        font_regular(theme.text.small),
        c.text_muted,
        width - 2.0 * pad,
    );
    let height = title_g.size().y + body_g.size().y + 2.0 * pad - theme.space.s4;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r10),
        c.surface,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    ui.painter()
        .galley(rect.min + vec2(pad, pad - 2.0), title_g.clone(), c.ok);
    ui.painter().galley(
        rect.min + vec2(pad, pad - 2.0 + title_g.size().y),
        body_g,
        c.text_muted,
    );
}

pub(super) fn who_of(by: &EditBy) -> String {
    match by {
        EditBy::You => "You".to_owned(),
        EditBy::Session(id) => format!("Session #{}", id.0),
        EditBy::File => "Someone".to_owned(),
        EditBy::Forge => "Forge".to_owned(),
    }
}

fn how_of(by: &EditBy) -> &'static str {
    match by {
        EditBy::You => "by hand",
        EditBy::Session(_) => "agent",
        EditBy::File => "outside Forge",
        EditBy::Forge => "Forge",
    }
}

fn chip(ui: &mut Ui, theme: &Theme, id: &str, label: &str, on: bool) -> bool {
    let c = theme.colors;
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        font_regular(theme.text.chip),
        if on { c.text_strong } else { c.text_2 },
    );
    let size = galley.size() + vec2(theme.space.s8 * 2.0, theme.space.s2 * 2.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let fill = if on {
        c.border_strong
    } else {
        state_fill(theme, Some(interaction(&response)), c.surface)
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r6),
        fill,
        Stroke::new(1.0, c.border_strong),
        StrokeKind::Inside,
    );
    let ink = if on { c.text_strong } else { c.text_2 };
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, ink);
    AgentControl::tab(id, label)
        .selected(on)
        .attach(ui, &response);
    response.clicked()
}

fn avatar(ui: &mut Ui, theme: &Theme, by: &EditBy) {
    let c = theme.colors;
    let size = theme.sizes.browser_badge + theme.space.s2;
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let (fill, ink, radius, text) = match by {
        EditBy::Session(id) => (
            c.live_bg,
            c.live_text,
            CornerRadius::same(theme.radii.r6),
            format!("#{}", id.0),
        ),
        EditBy::You => (
            c.border_strong,
            c.text,
            CornerRadius::same(255),
            "You".to_owned(),
        ),
        EditBy::File => (
            c.border_strong,
            c.text,
            CornerRadius::same(theme.radii.r6),
            "file".to_owned(),
        ),
        EditBy::Forge => (
            c.border_strong,
            c.text,
            CornerRadius::same(theme.radii.r6),
            "F".to_owned(),
        ),
    };
    ui.painter().rect_filled(rect, radius, fill);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        font_semibold(theme.text.micro - 1.5),
        ink,
    );
}

fn filtered(state: &ArtifactsState) -> Vec<&EditRow> {
    let Some(board) = state.board.as_ref() else {
        return Vec::new();
    };
    state
        .history
        .iter()
        .filter(|edit| &edit.board == board)
        .filter(|edit| match state.filter {
            Filter::All => true,
            Filter::Agents => matches!(edit.by, EditBy::Session(_)),
            Filter::You => edit.by == EditBy::You,
        })
        .collect()
}

fn history(ui: &mut Ui, state: &mut ArtifactsState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let board = state.board.clone();
    let title = board
        .as_ref()
        .map_or_else(String::new, |board| state.board_title(board));
    let head = ellipsis(
        ui,
        &format!("Edits \u{b7} {title}"),
        section_font(theme),
        c.text,
        ui.available_width(),
    );
    let (rect, _) = ui.allocate_exact_size(head.size(), Sense::hover());
    ui.painter().galley(rect.min, head, c.text);
    ui.add_space(theme.space.s8);
    ui.horizontal(|ui| {
        for (filter, id, label) in [
            (Filter::All, "artifacts.history.all", "All"),
            (Filter::Agents, "artifacts.history.agents", "Agents"),
            (Filter::You, "artifacts.history.you", "You"),
        ] {
            if chip(ui, theme, id, label, state.filter == filter) {
                todo.push(Do::Filter(filter));
            }
        }
    });
    ui.add_space(theme.space.s10);

    let now = now_ms();
    let today: Vec<&EditRow> = state
        .history
        .iter()
        .filter(|edit| state.board.as_ref() == Some(&edit.board) && now - edit.at_ms < DAY_MS)
        .collect();
    let agent_edits = today
        .iter()
        .filter(|edit| matches!(edit.by, EditBy::Session(_)))
        .count();
    let own_edits = today.iter().filter(|edit| edit.by == EditBy::You).count();
    let spent: u32 = today.iter().map(|edit| edit.tokens).sum();
    let footer = theme.sizes.button * 2.0 + theme.space.s12 * 3.0 + 64.0;
    let list_height = (ui.available_height() - footer).max(theme.sizes.button * 2.0);
    let edits = filtered(state);
    let total = edits.len();
    let row = 44.0;
    let area = ScrollArea::vertical()
        .id_salt("artifacts.history")
        .max_height(list_height)
        .auto_shrink([false, false])
        .show_rows(ui, row, total, |ui, range| {
            agent_list(
                ui,
                ui.unique_id(),
                total,
                range.start + 1,
                range.end.min(total),
            );
            if total == 0 {
                ui.label(
                    RichText::new(NO_EDITS)
                        .font(font_regular(theme.text.dense))
                        .color(c.text_muted),
                );
            }
            for edit in &edits[range] {
                ui.horizontal(|ui| {
                    avatar(ui, theme, &edit.by);
                    ui.vertical(|ui| {
                        let width = ui.available_width();
                        let (rect, _) =
                            ui.allocate_exact_size(vec2(width, row - 4.0), Sense::hover());
                        let line = format!("{} {}", who_of(&edit.by), edit_words(&edit.what));
                        let galley =
                            ellipsis(ui, &line, font_regular(theme.text.small), c.text, width);
                        ui.painter().galley(rect.min, galley, c.text);
                        let cost = tokens_label(edit.tokens);
                        let meta =
                            format!("{} \u{b7} {}", ago_label(edit.at_ms, now), how_of(&edit.by));
                        let y = rect.min.y + theme.text.small + theme.space.s6;
                        ui.painter().text(
                            pos2(rect.left(), y),
                            Align2::LEFT_TOP,
                            meta,
                            font_regular(theme.text.chip_small),
                            c.text_muted,
                        );
                        ui.painter().text(
                            pos2(rect.right(), y),
                            Align2::RIGHT_TOP,
                            cost,
                            font_regular(theme.text.chip_small),
                            if edit.tokens == 0 {
                                c.text_muted
                            } else {
                                c.text_2
                            },
                        );
                    });
                });
            }
        });
    scroll_bars(ui, area.id);
    ui.add_space(theme.space.s8);
    card(
        ui,
        theme,
        &format!("Today on this board: {}", tokens_label(spent)),
        &format!(
            "Agents: {agent_edits} edit{}. You: {own_edits} edit{} by hand, no tokens. {TODAY_NOTE}",
            if agent_edits == 1 { "" } else { "s" },
            if own_edits == 1 { "" } else { "s" },
        ),
    );
    ui.add_space(theme.space.s8);
    ui.horizontal(|ui| {
        let undo = state.undoable_agent_edit();
        let off = undo.as_ref().err().copied();
        let edit = undo.ok().map(|edit| edit.edit);
        if Btn::new("artifacts.history.undo", "Undo last agent edit")
            .action(ARTIFACT_UNDO)
            .off(off)
            .clicked(ui, theme)
            && let Some(edit) = edit
        {
            todo.push(Do::Undo(edit));
        }
        session_button(ui, state, theme, todo);
    });
}

fn session_button(ui: &mut Ui, state: &ArtifactsState, theme: &Theme, todo: &mut Vec<Do>) {
    let session = state.agent_session();
    let label = session.map_or_else(
        || "Open session".to_owned(),
        |session| format!("Open session #{}", session.0),
    );
    if Btn::new("artifacts.history.session", &label)
        .off(
            session
                .is_none()
                .then_some("no agent has edited this canvas"),
        )
        .clicked(ui, theme)
        && let Some(session) = session
    {
        todo.push(Do::Session(session));
    }
}

fn agent(ui: &mut Ui, state: &mut ArtifactsState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let input_height = theme.sizes.button + theme.space.s14;
    let area_height = (ui.available_height() - input_height - theme.space.s12).max(60.0);
    let cards: Vec<EditRow> = state
        .history
        .iter()
        .filter(|edit| {
            state.board.as_ref() == Some(&edit.board) && matches!(edit.by, EditBy::Session(_))
        })
        .take(3)
        .cloned()
        .collect();
    let area = ScrollArea::vertical()
        .id_salt("artifacts.agent")
        .max_height(area_height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if cards.is_empty() {
                ui.label(
                    RichText::new(NO_AGENT_EDITS)
                        .font(font_regular(theme.text.base))
                        .color(c.text_muted),
                );
            }
            for edit in cards.iter().rev() {
                let width = ui.available_width();
                let (rect, _) =
                    ui.allocate_exact_size(vec2(width, theme.sizes.button), Sense::hover());
                ui.painter().rect(
                    rect,
                    CornerRadius::same(theme.radii.r10),
                    c.surface,
                    Stroke::new(1.0, c.border),
                    StrokeKind::Inside,
                );
                let galley = ellipsis(
                    ui,
                    &edit.what,
                    egui::FontId::monospace(theme.text.small),
                    c.text_2,
                    width - 2.0 * theme.space.s12,
                );
                ui.painter().galley(
                    pos2(
                        rect.left() + theme.space.s12,
                        rect.center().y - galley.size().y / 2.0,
                    ),
                    galley,
                    c.text_2,
                );
                ui.add_space(theme.space.s6);
            }
            if let Some(latest) = cards.first() {
                ui.add_space(theme.space.s6);
                card(
                    ui,
                    theme,
                    &format!("This edit: {}", tokens_label(latest.tokens)),
                    &format!("{}. {NOTHING_WRITTEN}", latest.what),
                );
                ui.add_space(theme.space.s8);
                ui.horizontal(|ui| {
                    let undo = state.undoable_agent_edit();
                    let off = undo.as_ref().err().copied();
                    let edit = undo.ok().map(|edit| edit.edit);
                    if Btn::new("artifacts.agent.undo", "Undo")
                        .small()
                        .action(ARTIFACT_UNDO)
                        .off(off)
                        .clicked(ui, theme)
                        && let Some(edit) = edit
                    {
                        todo.push(Do::Undo(edit));
                    }
                    if Btn::new("artifacts.agent.handoff", "Hand off to IDE")
                        .small()
                        .action(ARTIFACT_HANDOFF)
                        .clicked(ui, theme)
                    {
                        todo.push(Do::Handoff);
                    }
                });
            }
        });
    scroll_bars(ui, area.id);
    ui.add_space(theme.space.s8);
    let send_width = Btn::new("artifacts.agent.send", "Send").natural_width(ui, theme);
    let mut text = std::mem::take(&mut state.agent_input);
    let submitted = ui
        .horizontal(|ui| {
            let response = TextBox::new("artifacts.agent.input", "Ask the design agent")
                .hint(AGENT_HINT)
                .width(ui.available_width() - send_width - theme.space.s6)
                .show(ui, theme, &mut text);
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            let click = Btn::new("artifacts.agent.send", "Send")
                .off(text.trim().is_empty().then_some("type a message first"))
                .action("session.send")
                .clicked(ui, theme);
            enter || click
        })
        .inner;
    state.agent_input = text;
    if submitted && !state.agent_input.trim().is_empty() {
        todo.push(Do::AgentSend);
    }
}

fn comments(ui: &mut Ui, state: &mut ArtifactsState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let now = now_ms();
    if let Some(board) = &state.board {
        let on = state
            .selected
            .as_ref()
            .filter(|(have, _)| have == board)
            .map_or_else(
                || state.board_title(board),
                |(_, node)| format!("the selected element ({node})"),
            );
        ui.label(
            RichText::new(format!("Commenting on {on}"))
                .font(font_regular(theme.text.small))
                .color(c.text_2),
        );
        ui.add_space(theme.space.s6);
    }
    let input_height = theme.sizes.button + theme.space.s14;
    let list_height = (ui.available_height() - input_height - theme.space.s12).max(60.0);
    let total = state.comments.len();
    let row = 54.0;
    let area = ScrollArea::vertical()
        .id_salt("artifacts.comments")
        .max_height(list_height)
        .auto_shrink([false, false])
        .show_rows(ui, row, total, |ui, range| {
            agent_list(
                ui,
                ui.unique_id(),
                total,
                range.start + 1,
                range.end.min(total),
            );
            if total == 0 {
                ui.label(
                    RichText::new(NO_COMMENTS)
                        .font(font_regular(theme.text.dense))
                        .color(c.text_muted),
                );
            }
            for comment in &state.comments[range] {
                let width = ui.available_width();
                let (rect, _) = ui.allocate_exact_size(vec2(width, row - 6.0), Sense::hover());
                let ink = if comment.resolved {
                    c.text_muted
                } else {
                    c.text
                };
                let galley = ellipsis(
                    ui,
                    &comment.text,
                    font_regular(theme.text.small),
                    ink,
                    width - 80.0,
                );
                ui.painter().galley(rect.min, galley, ink);
                let mut meta = format!(
                    "{} \u{b7} {} \u{b7} {}",
                    state.board_title(&comment.board),
                    who_of(&comment.by),
                    ago_label(comment.at_ms, now)
                );
                if let Some(node) = &comment.node {
                    meta.push_str(&format!(" \u{b7} {node}"));
                }
                ui.painter().text(
                    pos2(rect.left(), rect.top() + theme.text.small + theme.space.s8),
                    Align2::LEFT_TOP,
                    meta,
                    font_regular(theme.text.chip_small),
                    c.text_muted,
                );
                let label = if comment.resolved {
                    "Reopen"
                } else {
                    "Resolve"
                };
                let id = format!("artifacts.comment.resolve:{}", comment.id);
                let button = Rect::from_min_size(
                    pos2(rect.right() - 68.0, rect.top()),
                    vec2(68.0, theme.sizes.small_btn),
                );
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(button));
                if Btn::new(&id, label)
                    .small()
                    .action(ARTIFACT_COMMENT_RESOLVE)
                    .width(68.0)
                    .clicked(&mut child, theme)
                {
                    todo.push(Do::Resolve(comment.id, !comment.resolved));
                }
            }
        });
    scroll_bars(ui, area.id);
    ui.add_space(theme.space.s8);
    let send_width = Btn::new("artifacts.comment.add", "Comment").natural_width(ui, theme);
    let mut text = std::mem::take(&mut state.comment_input);
    let submitted = ui
        .horizontal(|ui| {
            let response = TextBox::new("artifacts.comment.input", "Add a comment")
                .hint("Add a comment")
                .width(ui.available_width() - send_width - theme.space.s6)
                .show(ui, theme, &mut text);
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            let click = Btn::new("artifacts.comment.add", "Comment")
                .off(text.trim().is_empty().then_some("type a comment first"))
                .action(ARTIFACT_COMMENT_ADD)
                .clicked(ui, theme);
            enter || click
        })
        .inner;
    state.comment_input = text;
    if submitted && !state.comment_input.trim().is_empty() {
        todo.push(Do::CommentSend);
    }
}

fn export(ui: &mut Ui, state: &mut ArtifactsState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let title = state
        .board
        .as_ref()
        .map_or_else(String::new, |board| state.board_title(board));
    ui.label(
        RichText::new(format!("EXPORT \u{b7} {title}"))
            .font(font_semibold(theme.text.micro))
            .color(c.text_muted),
    );
    ui.add_space(theme.space.s10);
    ui.horizontal(|ui| {
        for (id, label, format, off) in [
            ("artifacts.export.html", "HTML", ExportFormat::Html, None),
            (
                "artifacts.export.png",
                "PNG",
                ExportFormat::Png,
                Some(PLATFORM_NOTE),
            ),
            (
                "artifacts.export.pdf",
                "PDF",
                ExportFormat::Pdf,
                Some(PLATFORM_NOTE),
            ),
        ] {
            if Btn::new(id, label)
                .action(ARTIFACT_EXPORT)
                .off(off)
                .clicked(ui, theme)
            {
                todo.push(Do::Export(format));
            }
        }
    });
    ui.add_space(theme.space.s8);
    ui.label(
        RichText::new(PLATFORM_NOTE)
            .font(font_regular(theme.text.small))
            .color(c.text_muted),
    );
    ui.add_space(theme.space.s8);
    match &state.export_note {
        Some(note) => match &note.result {
            Ok(path) => {
                ui.label(
                    RichText::new(format!("Exported to {path}"))
                        .font(font_regular(theme.text.small))
                        .color(c.ok),
                );
                ui.add_space(theme.space.s6);
                if Btn::new("artifacts.export.folder", "Show in folder")
                    .small()
                    .clicked(ui, theme)
                {
                    todo.push(Do::ShowFolder(path.clone()));
                }
            }
            Err(message) => {
                ui.label(
                    RichText::new(message)
                        .font(font_regular(theme.text.small))
                        .color(c.error),
                );
            }
        },
        None => {
            ui.label(
                RichText::new("Exports go to the canvas folder under exports.")
                    .font(font_regular(theme.text.small))
                    .color(c.text_muted),
            );
        }
    }
}
