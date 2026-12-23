use egui::{
    Align, Align2, Color32, Event, FontId, Key, Pos2, Rect, RichText, ScrollArea, Sense, Stroke,
    Ui, pos2, vec2,
};

use crate::cells;
use crate::drive::AgentControl;
use crate::editor::find::replace_all;
use crate::editor::gutter::GutterMark;
use crate::editor::state::Editor;
use crate::syntax::{HighlightSpan, SyntaxToken};
use crate::theme::Theme;

#[derive(Debug, Clone, Default)]
pub struct EditorOutput {
    pub laid_out_lines: usize,
    pub save_outcome: Option<crate::editor::document::SaveOutcome>,
    pub save_error: Option<String>,
}

pub struct EditorView;

#[derive(Clone, Copy)]
struct Geometry {
    content_top: f32,
    text_x: f32,
    line_height: f32,
    char_width: f32,
}

struct PaintInput<'a> {
    ui: &'a Ui,
    editor: &'a Editor,
    theme: &'a Theme,
    font: &'a FontId,
    geometry: Geometry,
}

impl EditorView {
    pub fn show(ui: &mut Ui, editor: &mut Editor, theme: &Theme) -> EditorOutput {
        editor.sync_background();
        if editor.gutter_needs_wakeup() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(30));
        }
        let mut output = EditorOutput::default();
        show_find_bar(ui, editor, theme);

        let c = theme.colors;
        let font = FontId::monospace(theme.text.editor);
        let line_height = theme.text.editor_line;
        let char_width = ui
            .painter()
            .layout_no_wrap("0".to_owned(), font.clone(), c.text)
            .size()
            .x
            .max(1.0);
        let lines = editor.document().len_lines();
        let total_height = lines as f32 * line_height + theme.space.s8;
        let scroll_id = ui
            .scope_id()
            .with(("forge-editor", editor.document().path()));
        let mut area = ScrollArea::vertical()
            .id_salt(scroll_id)
            .auto_shrink([false, false]);
        if let Some(offset) = editor.take_pending_scroll() {
            area = area.vertical_scroll_offset(offset);
        }
        let scrolled = area.show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let width = ui.available_width().max(1.0);
            let (_, rect) = ui.allocate_space(vec2(width, total_height));
            let response = ui.interact(
                rect,
                ui.scope_id().with("editor-text"),
                Sense::click_and_drag(),
            );
            AgentControl::text_input("editor.text", "Editor").attach(ui, &response);
            if response.clicked()
                || response.drag_started()
                || std::mem::take(&mut editor.find.focus_editor)
            {
                response.request_focus();
            }

            let number_width = theme.sizes.line_number_col;
            let gutter_width = theme.sizes.gutter;
            let text_x = rect.left() + number_width + gutter_width + theme.space.s12;
            let geometry = Geometry {
                content_top: rect.top(),
                text_x,
                line_height,
                char_width,
            };
            editor.had_focus = response.has_focus();
            editor.page_lines = (ui.clip_rect().height() / line_height).floor().max(1.0) as usize;
            if response.has_focus() {
                ui.memory_mut(|memory| {
                    memory.set_focus_lock_filter(
                        response.id,
                        egui::EventFilter {
                            tab: true,
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            escape: false,
                        },
                    );
                });
            }
            handle_pointer(ui, &response, editor, geometry);
            let changed = handle_keyboard(ui, &response, editor, line_height);
            let reveal = editor.take_reveal();
            if editor.reveal_pending() {
                ui.ctx().request_repaint();
            }
            if changed || reveal {
                let (line, column) = editor.document().line_col(editor.cursor());
                let cursor_rect = Rect::from_min_size(
                    pos2(
                        x_at(editor, geometry, line, column),
                        rect.top() + line as f32 * line_height,
                    ),
                    vec2(2.0, line_height),
                );
                ui.scroll_to_rect(cursor_rect, reveal.then_some(Align::Center));
            }
            if ui.input(|input| input.key_pressed(Key::S) && input.modifiers.command) {
                match editor.save() {
                    Ok(outcome) => output.save_outcome = Some(outcome),
                    Err(err) => output.save_error = Some(err.to_string()),
                }
            }

            let clip = ui.clip_rect();
            let first = ((clip.top() - rect.top()) / line_height).floor().max(0.0) as usize;
            let last = ((clip.bottom() - rect.top()) / line_height).ceil() as usize;
            let first = first.min(lines);
            let last = last.min(lines).max(first);
            output.laid_out_lines = last - first;

            let visible_cols = ((clip.right() - text_x).max(0.0) / char_width).ceil() as usize + 2;
            update_horizontal_window(editor, visible_cols);
            let paint = PaintInput {
                ui,
                editor,
                theme,
                font: &font,
                geometry,
            };
            paint_visible(&paint, rect, clip, first..last, visible_cols);
        });
        editor.note_scroll_y(scrolled.state.clamped_offset().y);
        output
    }
}

fn update_horizontal_window(editor: &mut Editor, visible_cols: usize) {
    let (_, column) = editor.document().line_col(editor.cursor());
    if column < editor.x_scroll_chars {
        editor.x_scroll_chars = column;
    }
    if visible_cols > 0 && column > editor.x_scroll_chars + visible_cols {
        editor.x_scroll_chars = column.saturating_sub(visible_cols);
    }
}

const EDGE_SCROLL_MAX: f32 = 36.0;

fn handle_pointer(ui: &Ui, response: &egui::Response, editor: &mut Editor, geometry: Geometry) {
    let Some(pos) = response.interact_pointer_pos() else {
        if !response.dragged() {
            editor.drag_anchor = None;
        }
        return;
    };
    let clip = ui.clip_rect();
    let inside = pos2(
        pos.x.clamp(clip.left(), clip.right() - 1.0),
        pos.y.clamp(clip.top(), clip.bottom() - 1.0),
    );
    let index = hit_index(editor, geometry, inside);
    let shift = ui.input(|input| {
        input.modifiers.shift
            || input.events.iter().any(|event| {
                matches!(
                    event,
                    Event::PointerButton { modifiers, .. } if modifiers.shift
                )
            })
    });
    if response.drag_started() {
        let origin = ui
            .input(|input| input.pointer.press_origin())
            .unwrap_or(pos);
        let anchor = if shift {
            editor
                .selection_range()
                .map_or(editor.cursor(), |_| editor.drag_anchor.unwrap_or(index))
        } else {
            hit_index(editor, geometry, origin)
        };
        editor.drag_anchor = Some(anchor);
        editor.set_cursor(anchor, false);
        editor.set_cursor(index, true);
    } else if response.dragged()
        && let Some(anchor) = editor.drag_anchor
    {
        let target = index_past_edge(editor, geometry, clip, pos, index);
        editor.set_cursor(anchor, false);
        editor.set_cursor(target, true);
        edge_scroll(ui, clip, pos);
    } else if response.triple_clicked() {
        editor.select_line_at(index);
    } else if response.double_clicked() {
        editor.select_word_at(index);
    } else if response.clicked() {
        editor.set_cursor(index, shift);
        editor.drag_anchor = Some(editor.cursor());
    }
    if response.drag_stopped() {
        editor.drag_anchor = None;
    }
}

fn index_past_edge(
    editor: &Editor,
    geometry: Geometry,
    clip: Rect,
    pos: Pos2,
    index: usize,
) -> usize {
    let over = if pos.x > clip.right() {
        pos.x - clip.right()
    } else if pos.x < geometry.text_x && editor.x_scroll_chars > 0 {
        pos.x - geometry.text_x
    } else {
        return index;
    };
    let steps = (over.abs() / geometry.char_width).ceil().clamp(1.0, 6.0) as usize;
    let (line, column) = editor.document().line_col(index);
    let (_, cursor_column) = editor.document().line_col(editor.cursor());
    let column = if over > 0.0 {
        cursor_column.max(column) + steps
    } else {
        cursor_column.min(column).saturating_sub(steps)
    };
    editor.document().char_index(line, column)
}

fn edge_scroll(ui: &Ui, clip: Rect, pos: Pos2) {
    let over = if pos.y < clip.top() {
        pos.y - clip.top()
    } else if pos.y > clip.bottom() {
        pos.y - clip.bottom()
    } else {
        0.0
    };
    if over != 0.0 {
        let speed = (over.abs() * 0.4 + 4.0).min(EDGE_SCROLL_MAX);
        ui.scroll_with_delta(vec2(0.0, -over.signum() * speed));
    }
    if over != 0.0 || pos.x > clip.right() || pos.x < clip.left() {
        ui.ctx().request_repaint();
    }
}

fn hit_index(editor: &Editor, geometry: Geometry, pos: Pos2) -> usize {
    let line = ((pos.y - geometry.content_top) / geometry.line_height)
        .floor()
        .max(0.0) as usize;
    let line = line.min(editor.document().len_lines().saturating_sub(1));
    let cell = ((pos.x - geometry.text_x) / geometry.char_width)
        .round()
        .max(0.0) as usize;
    let text = editor.document().line(line);
    let cell = cell + cells::cells_before(&text, editor.x_scroll_chars);
    editor
        .document()
        .char_index(line, cells::col_at_cells(&text, cell))
}

fn word_modifier(modifiers: &egui::Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        modifiers.alt
    } else {
        modifiers.command
    }
}

fn handle_keyboard(
    ui: &Ui,
    response: &egui::Response,
    editor: &mut Editor,
    line_height: f32,
) -> bool {
    if !response.has_focus() {
        return false;
    }
    let events = ui.input(|input| input.events.clone());
    let cursor_before = editor.cursor();
    let mut changed = false;
    for event in events {
        match event {
            Event::Text(text) | Event::Paste(text) => {
                if editor.insert_text(&text).is_ok() {
                    changed = true;
                }
            }
            Event::Copy => {
                ui.ctx().copy_text(editor.selected_text());
            }
            Event::Cut if editor.selection_range().is_some() => {
                ui.ctx().copy_text(editor.selected_text());
                if editor.delete_forward().is_ok() {
                    changed = true;
                }
            }
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                let command = modifiers.command;
                let shift = modifiers.shift;
                let word = word_modifier(&modifiers);
                let mac_line = cfg!(target_os = "macos") && modifiers.command;
                let edit = match key {
                    Key::Backspace if word => editor.delete_word(false).is_ok(),
                    Key::Delete if word => editor.delete_word(true).is_ok(),
                    Key::Backspace => editor.backspace().is_ok(),
                    Key::Delete => editor.delete_forward().is_ok(),
                    Key::Enter => editor.insert_newline_with_indent().is_ok(),
                    Key::Tab if !command => editor.tab(shift).is_ok(),
                    Key::ArrowLeft if mac_line => {
                        editor.move_home_end(false, shift);
                        false
                    }
                    Key::ArrowRight if mac_line => {
                        editor.move_home_end(true, shift);
                        false
                    }
                    Key::ArrowUp if mac_line => {
                        editor.move_document_edge(false, shift);
                        false
                    }
                    Key::ArrowDown if mac_line => {
                        editor.move_document_edge(true, shift);
                        false
                    }
                    Key::ArrowLeft if word => {
                        editor.move_word(false, shift);
                        false
                    }
                    Key::ArrowRight if word => {
                        editor.move_word(true, shift);
                        false
                    }
                    Key::ArrowLeft => {
                        editor.move_left(shift);
                        false
                    }
                    Key::ArrowRight => {
                        editor.move_right(shift);
                        false
                    }
                    Key::ArrowUp => {
                        editor.move_vertical(-1, shift);
                        false
                    }
                    Key::ArrowDown => {
                        editor.move_vertical(1, shift);
                        false
                    }
                    Key::PageUp => {
                        editor.move_page(false, shift);
                        ui.scroll_with_delta(vec2(0.0, editor.page_lines as f32 * line_height));
                        false
                    }
                    Key::PageDown => {
                        editor.move_page(true, shift);
                        ui.scroll_with_delta(vec2(0.0, -(editor.page_lines as f32 * line_height)));
                        false
                    }
                    Key::Home if command => {
                        editor.move_document_edge(false, shift);
                        false
                    }
                    Key::End if command => {
                        editor.move_document_edge(true, shift);
                        false
                    }
                    Key::Home => {
                        editor.move_home_end(false, shift);
                        false
                    }
                    Key::End => {
                        editor.move_home_end(true, shift);
                        false
                    }
                    Key::Slash if command => editor.toggle_line_comment().is_ok(),
                    Key::A if command => {
                        editor.select_all();
                        false
                    }
                    Key::Z if command && shift => {
                        editor.redo();
                        true
                    }
                    Key::Z if command => {
                        editor.undo();
                        true
                    }
                    Key::Y if command => {
                        editor.redo();
                        true
                    }
                    Key::F if command => {
                        editor.find.open = true;
                        editor.find.replace_open = false;
                        editor.find.focus_query = true;
                        false
                    }
                    Key::H if command => {
                        editor.find.open = true;
                        editor.find.replace_open = true;
                        editor.find.focus_query = true;
                        false
                    }
                    Key::Escape => {
                        editor.find.open = false;
                        false
                    }
                    _ => false,
                };
                changed |= edit;
            }
            _ => {}
        }
    }
    changed || editor.cursor() != cursor_before
}

fn show_find_bar(ui: &mut Ui, editor: &mut Editor, theme: &Theme) {
    if !editor.find.open {
        return;
    }
    let c = theme.colors;
    egui::Frame::new()
        .fill(c.surface)
        .stroke(Stroke::new(1.0, c.border_strong))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s6;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Find")
                        .color(c.text_muted)
                        .size(theme.text.small),
                );
                let query = ui.add(
                    egui::TextEdit::singleline(&mut editor.find.query)
                        .desired_width(160.0)
                        .font(FontId::monospace(theme.text.small)),
                );
                AgentControl::text_input("editor.find", "Find").attach(ui, &query);
                if std::mem::take(&mut editor.find.focus_query) {
                    query.request_focus();
                }
                if query.changed() {
                    editor.find.error = None;
                }
                if (query.has_focus() || query.lost_focus())
                    && ui.input(|input| input.key_pressed(Key::Escape))
                {
                    editor.find.open = false;
                    editor.find.focus_editor = true;
                }
                let submitted =
                    query.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                toggle(
                    ui,
                    ("editor.find.case", "Aa", "Match case"),
                    &mut editor.find.options.case_sensitive,
                    theme,
                );
                toggle(
                    ui,
                    ("editor.find.regex", ".*", "Regular expression"),
                    &mut editor.find.options.regex,
                    theme,
                );
                toggle(
                    ui,
                    ("editor.find.word", "W", "Whole word"),
                    &mut editor.find.options.whole_word,
                    theme,
                );
                let match_count = editor.find_match_count();
                if !editor.find.query.is_empty() {
                    ui.label(
                        RichText::new(crate::copy::plural(match_count, "match", "matches"))
                            .color(c.text_muted)
                            .size(theme.text.micro),
                    );
                }
                let next = ui.button("↓");
                AgentControl::button("editor.find.next", "Next match").attach(ui, &next);
                if next.clicked() || submitted {
                    editor.select_find_match(true);
                    if submitted {
                        query.request_focus();
                    }
                }
                let previous = ui.button("↑");
                AgentControl::button("editor.find.previous", "Previous match")
                    .attach(ui, &previous);
                if previous.clicked() {
                    editor.select_find_match(false);
                }
                let close = ui.button("×");
                AgentControl::button("editor.find.close", "Close find").attach(ui, &close);
                if close.clicked() {
                    editor.find.open = false;
                    editor.find.focus_editor = true;
                }
            });
            if editor.find.replace_open {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Replace")
                            .color(c.text_muted)
                            .size(theme.text.small),
                    );
                    let replacement = ui.add(
                        egui::TextEdit::singleline(&mut editor.find.replacement)
                            .desired_width(160.0)
                            .font(FontId::monospace(theme.text.small)),
                    );
                    AgentControl::text_input("editor.replace", "Replace").attach(ui, &replacement);
                    let all = ui.button("All");
                    AgentControl::button("editor.replace.all", "Replace all").attach(ui, &all);
                    if all.clicked() {
                        let query = editor.find.query.clone();
                        let replacement = editor.find.replacement.clone();
                        let options = editor.find.options;
                        editor.find.error =
                            replace_all(editor.document_mut(), &query, &replacement, options)
                                .err()
                                .map(|err| err.to_string());
                    }
                });
            }
            if let Some(error) = &editor.find.error {
                ui.label(RichText::new(error).color(c.error).size(theme.text.small));
            }
        });
}

fn toggle(ui: &mut Ui, (id, label, name): (&str, &str, &str), value: &mut bool, theme: &Theme) {
    let color = if *value {
        theme.colors.text_strong
    } else {
        theme.colors.text_muted
    };
    let response = ui.button(RichText::new(label).color(color).size(theme.text.micro));
    AgentControl::switch(id, name)
        .selected(*value)
        .attach(ui, &response);
    if response.clicked() {
        *value = !*value;
    }
}

fn paint_visible(
    input: &PaintInput<'_>,
    content: Rect,
    clip: Rect,
    range: std::ops::Range<usize>,
    visible_cols: usize,
) {
    let c = input.theme.colors;
    let painter = input.ui.painter().with_clip_rect(clip);
    let editor = input.editor;
    let theme = input.theme;
    let geometry = input.geometry;
    let font = input.font;
    let (cursor_line, cursor_col) = editor.document().line_col(editor.cursor());
    for line in range {
        let y = content.top() + line as f32 * geometry.line_height;
        let row = Rect::from_min_size(
            pos2(content.left(), y),
            vec2(content.width(), geometry.line_height),
        );
        if line == cursor_line {
            painter.rect_filled(row, 0.0, c.line_highlight);
        }
        paint_selection(editor, theme, &painter, geometry, row, line);
        painter.text(
            pos2(
                content.left() + theme.sizes.line_number_col - theme.space.s14,
                y + 2.0,
            ),
            Align2::RIGHT_TOP,
            (line + 1).to_string(),
            font.clone(),
            c.line_number,
        );
        if let Some(mark) = editor.gutter_marks().and_then(|marks| marks.at(line)) {
            let color = match mark {
                GutterMark::Agent => c.ok,
                GutterMark::User => c.warn,
                GutterMark::Deleted => c.error,
            };
            painter.rect_filled(
                Rect::from_min_size(
                    pos2(content.left() + theme.sizes.line_number_col, y),
                    vec2(theme.sizes.gutter, geometry.line_height),
                ),
                0.0,
                color,
            );
        }
        paint_text_line(input, line, y, visible_cols, cursor_col);
    }
}

fn x_at(editor: &Editor, geometry: Geometry, line: usize, col: usize) -> f32 {
    let text = editor.document().line(line);
    let cells = cells::cells_before(&text, col)
        .saturating_sub(cells::cells_before(&text, editor.x_scroll_chars));
    geometry.text_x + cells as f32 * geometry.char_width
}

fn paint_selection(
    editor: &Editor,
    theme: &Theme,
    painter: &egui::Painter,
    geometry: Geometry,
    row: Rect,
    line: usize,
) {
    let Some((start, end)) = editor.selection_range() else {
        return;
    };
    let line_start = editor.document().char_index(line, 0);
    let line_end = line_start + editor.document().line_len_chars(line);
    let sel_start = start.max(line_start);
    let sel_end = end.min(line_end.max(line_start + usize::from(end > line_start)));
    if sel_start >= sel_end {
        return;
    }
    let start_col = sel_start - line_start;
    let end_col = sel_end - line_start;
    let x0 = x_at(editor, geometry, line, start_col);
    let x1 = x_at(editor, geometry, line, end_col);
    painter.rect_filled(
        Rect::from_min_max(pos2(x0, row.top()), pos2(x1.max(x0 + 2.0), row.bottom())),
        0.0,
        theme.colors.selected,
    );
}

fn paint_text_line(
    input: &PaintInput<'_>,
    line: usize,
    y: f32,
    visible_cols: usize,
    cursor_col: usize,
) {
    let editor = input.editor;
    let theme = input.theme;
    let font = input.font;
    let geometry = input.geometry;
    let c = theme.colors;
    let painter = input.ui.painter();
    let full_line = editor.document().line(line);
    let start_col = editor.x_scroll_chars.min(full_line.chars().count());
    let end_col = (start_col + visible_cols.max(1)).min(full_line.chars().count());
    let visible: String = full_line
        .chars()
        .skip(start_col)
        .take(end_col.saturating_sub(start_col))
        .collect();
    let segments = if start_col == 0 && end_col == full_line.chars().count() {
        highlighted_segments(editor, line, &visible, theme)
    } else {
        vec![(visible.clone(), theme.syntax.text)]
    };
    let text_y = y + (geometry.line_height - theme.text.editor) / 2.0 - 1.0;
    let cell_text = cells::CellText {
        painter,
        font,
        cell: geometry.char_width,
    };
    let mut cells_done = 0;
    for (text, color) in segments {
        if text.is_empty() {
            continue;
        }
        let at = pos2(
            geometry.text_x + cells_done as f32 * geometry.char_width,
            text_y,
        );
        cells_done += cell_text.paint(at, &text, color);
    }
    let (cursor_line, _) = editor.document().line_col(editor.cursor());
    if cursor_line == line {
        let cursor_x = x_at(editor, geometry, line, cursor_col);
        painter.line_segment(
            [
                pos2(cursor_x, y + 2.0),
                pos2(cursor_x, y + geometry.line_height - 2.0),
            ],
            Stroke::new(1.0, c.text),
        );
    }
}

fn highlighted_segments(
    editor: &Editor,
    line: usize,
    text: &str,
    theme: &Theme,
) -> Vec<(String, Color32)> {
    let Some(highlighted) = editor.highlighted() else {
        return vec![(text.to_owned(), theme.syntax.text)];
    };
    let Some(line) = highlighted.lines.get(line) else {
        return vec![(text.to_owned(), theme.syntax.text)];
    };
    spans_to_segments(text, &line.spans, theme)
}

fn spans_to_segments(text: &str, spans: &[HighlightSpan], theme: &Theme) -> Vec<(String, Color32)> {
    if spans.is_empty() {
        return vec![(text.to_owned(), theme.syntax.text)];
    }
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for span in spans {
        let start = span.start.min(text.len());
        let end = span.end.min(text.len()).max(start);
        if cursor < start
            && let Some(gap) = text.get(cursor..start)
        {
            out.push((gap.to_owned(), theme.syntax.text));
        }
        if let Some(part) = text.get(start..end) {
            out.push((part.to_owned(), token_color(span.token, theme)));
        }
        cursor = end;
    }
    if cursor < text.len()
        && let Some(rest) = text.get(cursor..)
    {
        out.push((rest.to_owned(), theme.syntax.text));
    }
    if out.is_empty() {
        out.push((text.to_owned(), theme.syntax.text));
    }
    out
}

pub(crate) fn token_color(token: SyntaxToken, theme: &Theme) -> Color32 {
    match token {
        SyntaxToken::Keyword => theme.syntax.keyword,
        SyntaxToken::String => theme.syntax.string,
        SyntaxToken::Function => theme.syntax.function,
        SyntaxToken::Comment => theme.syntax.comment,
        SyntaxToken::Number => theme.syntax.number,
        SyntaxToken::Text => theme.syntax.text,
    }
}
