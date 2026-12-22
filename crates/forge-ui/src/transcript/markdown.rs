//! Markdown parsing and egui rendering for assistant messages.
//!
//! `MdDoc` is a cached, theme-independent document. Rendering reads the active theme
//! every frame; parsing and syntax highlighting happen once per assistant block.

use egui::text::{LayoutJob, TextFormat};
use egui::text_selection::LabelSelectionState;
use egui::{
    CornerRadius, FontId, Frame, Margin, Rect, RichText, Sense, Stroke, Ui, WidgetInfo, pos2, vec2,
};
use std::sync::atomic::{AtomicU64, Ordering};

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::theme::{Theme, font_medium, font_semibold};
use crate::transcript::copy::copy_labelled;
use crate::transcript::highlight::{HighlightedCode, SyntaxToken, highlight};
use crate::transcript::paths::{FileRef, FileState, PathChecker, find_paths};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdInline {
    pub text: String,
    pub strong: bool,
    pub emphasis: bool,
    pub code: bool,
    pub link: Option<String>,
    pub file: Option<FileRef>,
}

impl MdInline {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            strong: false,
            emphasis: false,
            code: false,
            link: None,
            file: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MdListItem {
    pub blocks: Vec<MdBlock>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MdTable {
    pub head: Vec<Vec<MdInline>>,
    pub rows: Vec<Vec<Vec<MdInline>>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MdBlock {
    Paragraph(Vec<MdInline>),
    Heading {
        level: u8,
        inline: Vec<MdInline>,
    },
    Code {
        language: Option<String>,
        code: String,
        highlighted: HighlightedCode,
    },
    List {
        start: Option<u64>,
        items: Vec<MdListItem>,
    },
    Quote(Vec<MdBlock>),
    Table(MdTable),
    Rule,
}

/// A parsed markdown document.
///
/// Streaming deltas mutate `source` and only mark the document dirty; the blocks are
/// reparsed lazily by `sync`, at most once per frame from the render path.
#[derive(Debug, Clone)]
pub struct MdDoc {
    pub source: String,
    pub blocks: Vec<MdBlock>,
    dirty: bool,
}

impl PartialEq for MdDoc {
    fn eq(&self, other: &Self) -> bool {
        // Dirtyness is a cache detail, not document content.
        self.source == other.source && self.blocks == other.blocks
    }
}

/// Total markdown parses ever run, for tests that count parse work.
#[doc(hidden)]
pub static PARSE_COUNT: AtomicU64 = AtomicU64::new(0);

impl MdDoc {
    pub fn parse(source: &str) -> Self {
        let blocks = parse_markdown(source);
        MdDoc {
            source: source.to_owned(),
            blocks,
            dirty: false,
        }
    }

    pub fn append_str(&mut self, delta: &str) {
        self.source.push_str(delta);
        self.dirty = true;
    }

    pub fn replace_source(&mut self, text: &str) {
        self.source.clear();
        self.source.push_str(text);
        self.dirty = true;
    }

    pub fn sync(&mut self) -> bool {
        if !self.dirty {
            return false;
        }
        self.blocks = parse_markdown(&self.source);
        self.dirty = false;
        true
    }
}

fn parse_markdown(source: &str) -> Vec<MdBlock> {
    PARSE_COUNT.fetch_add(1, Ordering::SeqCst);
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    let events: Vec<Event<'static>> = Parser::new_ext(source, options)
        .map(Event::into_static)
        .collect();
    let mut pos = 0usize;
    parse_blocks(&events, &mut pos, None)
}

fn parse_blocks(events: &[Event<'static>], pos: &mut usize, end: Option<TagEnd>) -> Vec<MdBlock> {
    let mut out = Vec::new();
    while *pos < events.len() {
        if let Event::End(tag) = &events[*pos]
            && Some(*tag) == end
        {
            *pos += 1;
            break;
        }
        match &events[*pos] {
            Event::Start(Tag::Paragraph) => {
                *pos += 1;
                out.push(MdBlock::Paragraph(parse_inlines(
                    events,
                    pos,
                    Some(TagEnd::Paragraph),
                )));
            }
            Event::Start(Tag::Heading { level, .. }) => {
                let tag_level = *level;
                let level = heading_level(tag_level);
                *pos += 1;
                let inline = parse_inlines(events, pos, Some(TagEnd::Heading(tag_level)));
                out.push(MdBlock::Heading { level, inline });
            }
            Event::Start(Tag::BlockQuote(_)) => {
                *pos += 1;
                out.push(MdBlock::Quote(parse_blocks(
                    events,
                    pos,
                    Some(TagEnd::BlockQuote(None)),
                )));
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                let language = match kind {
                    CodeBlockKind::Fenced(lang) if !lang.is_empty() => Some(lang.to_string()),
                    _ => None,
                };
                *pos += 1;
                let mut code = String::new();
                while *pos < events.len() {
                    match &events[*pos] {
                        Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                            code.push_str(text);
                            *pos += 1;
                        }
                        Event::End(TagEnd::CodeBlock) => {
                            *pos += 1;
                            break;
                        }
                        _ => *pos += 1,
                    }
                }
                let highlighted = highlight(language.as_deref().unwrap_or(""), &code);
                out.push(MdBlock::Code {
                    language,
                    code,
                    highlighted,
                });
            }
            Event::Start(Tag::List(start)) => {
                let start = *start;
                *pos += 1;
                let mut items = Vec::new();
                while *pos < events.len() {
                    match &events[*pos] {
                        Event::Start(Tag::Item) => {
                            *pos += 1;
                            items.push(MdListItem {
                                blocks: parse_blocks(events, pos, Some(TagEnd::Item)),
                            });
                        }
                        Event::End(TagEnd::List(_)) => {
                            *pos += 1;
                            break;
                        }
                        _ => *pos += 1,
                    }
                }
                out.push(MdBlock::List { start, items });
            }
            Event::Start(Tag::Table(_)) => {
                *pos += 1;
                out.push(parse_table(events, pos));
            }
            Event::Start(Tag::HtmlBlock) => {
                *pos += 1;
                let mut text = String::new();
                while *pos < events.len() {
                    match &events[*pos] {
                        Event::Html(html) => {
                            text.push_str(html);
                            *pos += 1;
                        }
                        Event::End(TagEnd::HtmlBlock) => {
                            *pos += 1;
                            break;
                        }
                        _ => *pos += 1,
                    }
                }
                if !text.trim().is_empty() {
                    out.push(MdBlock::Paragraph(vec![MdInline::plain(text.trim_end())]));
                }
            }
            event if is_inline(event) => {
                let inline = parse_inlines(events, pos, None);
                if inline.iter().any(|span| !span.text.trim().is_empty()) {
                    out.push(MdBlock::Paragraph(inline));
                }
            }
            Event::Start(_) => *pos += 1,
            Event::End(_) => *pos += 1,
            Event::Rule => {
                out.push(MdBlock::Rule);
                *pos += 1;
            }
            Event::Html(html) => {
                out.push(MdBlock::Paragraph(vec![MdInline::plain(html.to_string())]));
                *pos += 1;
            }
            _ => *pos += 1,
        }
    }
    out
}

fn parse_table(events: &[Event<'static>], pos: &mut usize) -> MdBlock {
    let mut head = Vec::new();
    let mut rows = Vec::new();
    while *pos < events.len() {
        match &events[*pos] {
            Event::Start(Tag::TableHead) => {
                *pos += 1;
                head = parse_table_row(events, pos, TagEnd::TableHead);
            }
            Event::Start(Tag::TableRow) => {
                *pos += 1;
                rows.push(parse_table_row(events, pos, TagEnd::TableRow));
            }
            Event::End(TagEnd::Table) => {
                *pos += 1;
                break;
            }
            _ => *pos += 1,
        }
    }
    MdBlock::Table(MdTable { head, rows })
}

fn parse_table_row(
    events: &[Event<'static>],
    pos: &mut usize,
    row_end: TagEnd,
) -> Vec<Vec<MdInline>> {
    let mut cells = Vec::new();
    while *pos < events.len() {
        match &events[*pos] {
            Event::Start(Tag::TableCell) => {
                *pos += 1;
                cells.push(parse_inlines(events, pos, Some(TagEnd::TableCell)));
            }
            Event::End(tag) if *tag == row_end => {
                *pos += 1;
                break;
            }
            _ => *pos += 1,
        }
    }
    cells
}

#[derive(Clone, Default)]
struct InlineStyle {
    strong: bool,
    emphasis: bool,
    link: Option<String>,
}

fn push_inline(out: &mut Vec<MdInline>, text: &str, style: &InlineStyle, code: bool) {
    if text.is_empty() {
        return;
    }
    let inline = MdInline {
        text: text.to_owned(),
        strong: style.strong,
        emphasis: style.emphasis,
        code,
        link: style.link.clone(),
        file: None,
    };
    if let Some(last) = out.last_mut()
        && last.strong == inline.strong
        && last.emphasis == inline.emphasis
        && last.code == inline.code
        && last.link == inline.link
    {
        last.text.push_str(&inline.text);
    } else {
        out.push(inline);
    }
}

fn is_inline(event: &Event<'_>) -> bool {
    matches!(
        event,
        Event::Text(_)
            | Event::Code(_)
            | Event::SoftBreak
            | Event::HardBreak
            | Event::InlineHtml(_)
            | Event::Start(
                Tag::Strong
                    | Tag::Emphasis
                    | Tag::Strikethrough
                    | Tag::Link { .. }
                    | Tag::Image { .. }
            )
            | Event::End(
                TagEnd::Strong
                    | TagEnd::Emphasis
                    | TagEnd::Strikethrough
                    | TagEnd::Link
                    | TagEnd::Image
            )
    )
}

fn parse_inlines(events: &[Event<'static>], pos: &mut usize, end: Option<TagEnd>) -> Vec<MdInline> {
    split_paths(parse_inline_runs(events, pos, end))
}

fn split_paths(spans: Vec<MdInline>) -> Vec<MdInline> {
    let mut out = Vec::with_capacity(spans.len());
    for span in spans {
        if span.link.is_some() {
            out.push(span);
            continue;
        }
        let hits = find_paths(&span.text);
        if hits.is_empty() {
            out.push(span);
            continue;
        }
        let piece = |text: &str, file: Option<FileRef>| MdInline {
            text: text.to_owned(),
            file,
            ..span.clone()
        };
        let mut at = 0;
        for hit in hits {
            if hit.start > at {
                out.push(piece(&span.text[at..hit.start], None));
            }
            out.push(piece(&span.text[hit.start..hit.end], Some(hit.file)));
            at = hit.end;
        }
        if at < span.text.len() {
            out.push(piece(&span.text[at..], None));
        }
    }
    out
}

fn parse_inline_runs(
    events: &[Event<'static>],
    pos: &mut usize,
    end: Option<TagEnd>,
) -> Vec<MdInline> {
    let mut out = Vec::new();
    let mut style = InlineStyle::default();
    let mut stack = Vec::new();
    while *pos < events.len() {
        if end.is_none() && !is_inline(&events[*pos]) {
            break;
        }
        match &events[*pos] {
            Event::End(tag) if Some(*tag) == end => {
                *pos += 1;
                break;
            }
            Event::Start(Tag::Strong) => {
                stack.push(style.clone());
                style.strong = true;
                *pos += 1;
            }
            Event::Start(Tag::Emphasis) => {
                stack.push(style.clone());
                style.emphasis = true;
                *pos += 1;
            }
            Event::Start(Tag::Strikethrough) => {
                stack.push(style.clone());
                *pos += 1;
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                stack.push(style.clone());
                style.link = Some(dest_url.to_string());
                *pos += 1;
            }
            Event::Start(Tag::Image { .. }) => {
                stack.push(style.clone());
                *pos += 1;
            }
            Event::End(TagEnd::Strong)
            | Event::End(TagEnd::Emphasis)
            | Event::End(TagEnd::Strikethrough)
            | Event::End(TagEnd::Link)
            | Event::End(TagEnd::Image) => {
                style = stack.pop().unwrap_or_default();
                *pos += 1;
            }
            Event::Text(text) => {
                push_inline(&mut out, text, &style, false);
                *pos += 1;
            }
            Event::Code(code) => {
                push_inline(&mut out, code, &style, true);
                *pos += 1;
            }
            Event::SoftBreak | Event::HardBreak => {
                push_inline(&mut out, "\n", &style, false);
                *pos += 1;
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                push_inline(&mut out, html, &style, false);
                *pos += 1;
            }
            _ => *pos += 1,
        }
    }
    out
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

pub fn is_clickable_link(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

fn syntax_colour(token: SyntaxToken, theme: &Theme) -> egui::Color32 {
    let s = theme.syntax;
    match token {
        SyntaxToken::Keyword => s.keyword,
        SyntaxToken::String => s.string,
        SyntaxToken::Function => s.function,
        SyntaxToken::Comment => s.comment,
        SyntaxToken::Number => s.number,
        SyntaxToken::Text => s.text,
    }
}

#[derive(Debug, Clone)]
enum LinkTarget {
    Url(String),
    File { path: String, line: Option<u32> },
}

fn inline_job(
    inline: &[MdInline],
    theme: &Theme,
    size: f32,
    plain: fn(f32) -> FontId,
    env: &mut MdEnv<'_>,
    ctx: &egui::Context,
) -> (LayoutJob, Vec<(std::ops::Range<usize>, LinkTarget)>) {
    let mut job = LayoutJob::default();
    let mut links = Vec::new();
    for span in inline {
        let (font_id, color) = if span.code {
            (FontId::monospace(theme.text.mono), theme.colors.text_2)
        } else if span.strong {
            (font_semibold(size), theme.colors.text)
        } else {
            (plain(size), theme.colors.text)
        };
        let clickable = span.link.as_deref().filter(|url| is_clickable_link(url));
        let mut format = TextFormat {
            font_id,
            color,
            italics: span.emphasis,
            ..Default::default()
        };
        let file = span.file.as_ref().filter(|file| {
            env.files
                .as_deref_mut()
                .is_some_and(|files| files.state(ctx, &file.path) == FileState::Exists)
        });
        if clickable.is_some() || file.is_some() {
            format.underline = Stroke::new(1.0, theme.colors.text);
        }
        let start = job.text.chars().count();
        job.append(&span.text, 0.0, format);
        let range = start..start + span.text.chars().count();
        if let Some(url) = clickable {
            links.push((range, LinkTarget::Url(url.to_owned())));
        } else if let Some(file) = file {
            links.push((
                range,
                LinkTarget::File {
                    path: file.path.clone(),
                    line: file.line,
                },
            ));
        }
    }
    (job, links)
}

fn render_inline(
    ui: &mut Ui,
    inline: &[MdInline],
    theme: &Theme,
    size: f32,
    wrap: bool,
    plain: fn(f32) -> FontId,
    env: &mut MdEnv<'_>,
) {
    let (job, links) = inline_job(inline, theme, size, plain, env, ui.ctx());
    let mode = if wrap {
        egui::TextWrapMode::Wrap
    } else {
        egui::TextWrapMode::Extend
    };
    let label = egui::Label::new(job).wrap_mode(mode).selectable(false);
    let (pos, galley, label_response) = label.layout_in_ui(ui);
    label_response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, galley.text()));
    if !ui.is_rect_visible(label_response.rect) {
        return;
    }
    let reach = Rect::from_min_max(
        label_response.rect.min,
        pos2(
            label_response.rect.right().max(ui.max_rect().right()),
            label_response.rect.bottom() + ui.spacing().item_spacing.y,
        ),
    );
    let response = ui.interact(reach, label_response.id, Sense::CLICK | Sense::DRAG);
    let target = response.hover_pos().and_then(|at| {
        let inside = at - pos;
        let hit = galley
            .rows
            .iter()
            .any(|row| row.rect().contains(inside.to_pos2()));
        let index = galley.cursor_from_pos(inside).index.0;
        links
            .iter()
            .find(|(range, _)| hit && range.contains(&index))
            .map(|(_, target)| target.clone())
    });
    LabelSelectionState::label_text_selection(
        ui,
        &response,
        pos,
        galley,
        theme.colors.text,
        Stroke::NONE,
    );
    match target {
        Some(LinkTarget::Url(url)) => {
            ui.set_cursor_icon(egui::CursorIcon::PointingHand);
            if response.clicked() {
                ui.open_url(egui::OpenUrl::new_tab(url));
            }
        }
        Some(LinkTarget::File { path, line }) => {
            ui.set_cursor_icon(egui::CursorIcon::PointingHand);
            let full = env
                .files
                .as_deref()
                .and_then(|files| files.absolute(&path))
                .map_or_else(|| path.clone(), |full| full.display().to_string());
            if response.clicked() {
                env.opened = Some((path, line));
            }
            response.on_hover_text(full);
        }
        None => {}
    }
}

fn scroll_sideways(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::horizontal()
        .id_salt(ui.next_auto_id())
        .auto_shrink([false, true])
        .show(ui, add);
}

#[derive(Debug)]
pub struct MdEnv<'a> {
    pub block: usize,
    code: usize,
    pub files: Option<&'a mut PathChecker>,
    pub opened: Option<(String, Option<u32>)>,
}

impl<'a> MdEnv<'a> {
    pub fn new(block: usize) -> Self {
        MdEnv {
            block,
            code: 0,
            files: None,
            opened: None,
        }
    }

    pub fn with_files(block: usize, files: &'a mut PathChecker) -> Self {
        MdEnv {
            files: Some(files),
            ..MdEnv::new(block)
        }
    }
}

fn render_code(
    ui: &mut Ui,
    code: &str,
    language: Option<&str>,
    highlighted: &HighlightedCode,
    theme: &Theme,
    env: &mut MdEnv<'_>,
) {
    let control = format!("transcript.copy_code:{}-{}", env.block, env.code);
    env.code += 1;
    Frame::new()
        .fill(theme.colors.surface)
        .stroke(Stroke::new(1.0, theme.colors.border_strong))
        .corner_radius(CornerRadius::same(theme.radii.r8))
        .inner_margin(Margin::ZERO)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let header = ui.horizontal(|ui| {
                ui.set_min_height(24.0 + 2.0 * theme.space.s4);
                ui.add_space(theme.space.s10);
                let name = language.unwrap_or("text");
                ui.label(
                    RichText::new(name)
                        .monospace()
                        .size(theme.text.meta)
                        .color(theme.colors.text_muted),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(theme.space.s6);
                    copy_labelled(ui, theme, &control, "Copy code", code);
                });
            });
            let bar = header.response.rect;
            ui.painter().hline(
                bar.x_range(),
                bar.bottom(),
                Stroke::new(1.0, theme.colors.border_strong),
            );
            Frame::new()
                .inner_margin(Margin::symmetric(
                    theme.space.s10 as i8,
                    theme.space.s8 as i8,
                ))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    scroll_sideways(ui, |ui| {
                        for (line, spans) in code.lines().zip(&highlighted.lines) {
                            let mut job = LayoutJob::default();
                            for span in &spans.spans {
                                let text = line.get(span.start..span.end).unwrap_or("");
                                let color = syntax_colour(span.token, theme);
                                job.append(
                                    text,
                                    0.0,
                                    TextFormat::simple(FontId::monospace(theme.text.mono), color),
                                );
                            }
                            if line.is_empty() {
                                let font = FontId::monospace(theme.text.mono);
                                job.append(" ", 0.0, TextFormat::simple(font, theme.colors.text));
                            }
                            ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Extend));
                        }
                    });
                });
        });
}

fn render_blocks(ui: &mut Ui, blocks: &[MdBlock], theme: &Theme, env: &mut MdEnv<'_>, gap: f32) {
    let between = (gap - ui.spacing().item_spacing.y).max(0.0);
    for (at, block) in blocks.iter().enumerate() {
        if at > 0 {
            ui.add_space(between);
        }
        match block {
            MdBlock::Paragraph(inline) => {
                render_inline(
                    ui,
                    inline,
                    theme,
                    theme.text.base,
                    true,
                    FontId::proportional,
                    env,
                );
            }
            MdBlock::Heading { level, inline } => {
                let size = match level {
                    1 => theme.text.page_title,
                    2 => theme.text.session_title,
                    _ => theme.text.base,
                };
                ui.add_space(theme.space.s4);
                render_inline(ui, inline, theme, size, true, FontId::proportional, env);
            }
            MdBlock::Code {
                code,
                language,
                highlighted,
            } => {
                render_code(ui, code, language.as_deref(), highlighted, theme, env);
            }
            MdBlock::List { start, items } => {
                for (index, item) in items.iter().enumerate() {
                    ui.horizontal_top(|ui| {
                        ui.add_space(theme.space.s10);
                        let marker = start.map_or_else(
                            || "•".to_owned(),
                            |first| format!("{}.", first + index as u64),
                        );
                        ui.label(RichText::new(marker).color(theme.colors.text_muted));
                        ui.add_space(theme.space.s6);
                        ui.vertical(|ui| {
                            render_blocks(ui, &item.blocks, theme, env, theme.space.s2)
                        });
                    });
                }
            }
            MdBlock::Quote(blocks) => {
                let shown = Frame::new()
                    .inner_margin(Margin {
                        left: theme.space.s12 as i8,
                        right: 0,
                        top: theme.space.s4 as i8,
                        bottom: theme.space.s4 as i8,
                    })
                    .show(ui, |ui| {
                        render_blocks(ui, blocks, theme, env, theme.space.s4)
                    });
                let rect = shown.response.rect;
                ui.painter().vline(
                    rect.left() + 1.0,
                    rect.y_range(),
                    Stroke::new(2.0, theme.colors.border_strong),
                );
            }
            MdBlock::Table(table) => {
                let id = ui.next_auto_id();
                scroll_sideways(ui, |ui| {
                    let mut rules = Vec::new();
                    let grid = egui::Grid::new(id)
                        .num_columns(table.head.len().max(1))
                        .spacing(vec2(theme.space.s16, theme.space.s4))
                        .show(ui, |ui| {
                            for cell in &table.head {
                                render_inline(
                                    ui,
                                    cell,
                                    theme,
                                    theme.text.small,
                                    false,
                                    font_medium,
                                    env,
                                );
                            }
                            ui.end_row();
                            rules.push((ui.min_rect().bottom(), theme.colors.border_strong));
                            for row in &table.rows {
                                for cell in row {
                                    render_inline(
                                        ui,
                                        cell,
                                        theme,
                                        theme.text.small,
                                        false,
                                        FontId::proportional,
                                        env,
                                    );
                                }
                                ui.end_row();
                                rules.push((ui.min_rect().bottom(), theme.colors.border));
                            }
                            if !table.rows.is_empty() {
                                rules.pop();
                            }
                        });
                    for (bottom, color) in rules {
                        ui.painter().hline(
                            grid.response.rect.x_range(),
                            bottom + theme.space.s2,
                            Stroke::new(1.0, color),
                        );
                    }
                });
            }
            MdBlock::Rule => {
                ui.separator();
            }
        }
    }
}

pub fn render_markdown(ui: &mut Ui, doc: &MdDoc, theme: &Theme) {
    render_markdown_in(ui, doc, theme, &mut MdEnv::new(usize::MAX));
}

pub fn render_markdown_in(ui: &mut Ui, doc: &MdDoc, theme: &Theme, env: &mut MdEnv<'_>) {
    render_blocks(ui, &doc.blocks, theme, env, theme.space.s8);
}

fn inline_text(inline: &[MdInline]) -> usize {
    inline.iter().map(|span| span.text.chars().count()).sum()
}

fn estimated_lines(chars: usize, width: f32, theme: &Theme) -> f32 {
    let usable = width.max(1.0);
    let chars_per_line = (usable / (theme.text.base * 0.55)).max(1.0);
    (chars as f32 / chars_per_line).ceil().max(1.0)
}

pub fn estimate_height(doc: &MdDoc, width: f32, theme: &Theme) -> f32 {
    let line_height = theme.text.base * theme.text.line;
    let mut height = 0.0;
    for block in &doc.blocks {
        height += match block {
            MdBlock::Paragraph(inline) => {
                estimated_lines(inline_text(inline), width, theme) * line_height
            }
            MdBlock::Heading { inline, .. } => {
                estimated_lines(inline_text(inline), width, theme) * line_height + theme.space.s4
            }
            MdBlock::Code { code, .. } => {
                code.lines().count().max(1) as f32 * theme.text.mono * theme.text.line
                    + 2.0 * theme.space.s8
                    + 24.0
                    + 2.0 * theme.space.s4
            }
            MdBlock::List { items, .. } => items
                .iter()
                .map(|item| {
                    item.blocks
                        .iter()
                        .map(|nested| match nested {
                            MdBlock::Paragraph(inline) => {
                                estimated_lines(inline_text(inline), width, theme) * line_height
                            }
                            _ => line_height,
                        })
                        .sum::<f32>()
                })
                .sum(),
            MdBlock::Quote(blocks) => blocks.len().max(1) as f32 * line_height,
            MdBlock::Table(table) => (table.rows.len() + 1) as f32 * line_height,
            MdBlock::Rule => theme.space.s12,
        } + theme.space.s8;
    }
    height.max(line_height)
}
