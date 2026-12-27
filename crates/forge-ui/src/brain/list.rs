//! The middle column: the lessons as sections that are read, with one changed in place.
//! Rows have their own heights, measured once per page and width, and only the rows in
//! view are drawn.

use std::sync::Arc;

use egui::accesskit::Role;
use egui::style::ScrollAnimation;
use egui::text::LayoutJob;
use egui::{
    Align, Align2, Color32, CornerRadius, Galley, Layout as Flow, Rect, RichText, ScrollArea,
    Sense, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use forge_core::brain::{BrainScope, LessonId, LessonState};
use forge_core::ipc_brain::{BrainPage, LessonView};
use forge_core::surface::brain::{
    BRAIN_CORRECT, BRAIN_DELETE, BRAIN_KEEP, BRAIN_LEARN, BRAIN_REFUSE, BRAIN_SWITCH,
};

use super::side::{change_height, change_row, section_of, week_card, week_height};
use super::{BrainState, Do, Editor, Section, inside, kinds, words};
use crate::drive::AgentControl;
use crate::drive::mark::{agent_list, scroll_bars};
use crate::icons;
use crate::kit::{Btn, PopupSolid, Seg, TextBox, card_frame, soft_fade};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Item {
    NewEditor,
    WaitingHead(usize),
    Card(usize),
    Heading(Section),
    Row(usize),
    RowEditor(usize),
    ChangesHead,
    Change(usize),
    Week,
}

/// What the measured heights hold for: the page's version, the width, where the changes are,
/// and the text and row sizes.
type Measured = (u64, u32, bool, u32, u32);

#[derive(Debug, Default)]
pub(super) struct Layout {
    key: Option<Measured>,
    items: Vec<(Item, f32, f32)>,
    total: f32,
    editor_height: f32,
}

fn head_line(theme: &Theme) -> f32 {
    theme.text.session_title * theme.text.line
}

fn row_pad(theme: &Theme) -> f32 {
    theme.space.s6
}

fn wrapped(ui: &Ui, text: &str, font: egui::FontId, color: Color32, width: f32) -> Arc<Galley> {
    ui.painter().layout_job(LayoutJob::simple(
        text.to_owned(),
        font,
        color,
        width.max(1.0),
    ))
}

struct Row {
    text: Arc<Galley>,
    why: Option<Arc<Galley>>,
    meta: Arc<Galley>,
    chip: Option<Arc<Galley>>,
}

impl Row {
    fn of(ui: &Ui, theme: &Theme, view: &LessonView, width: f32) -> Row {
        let c = theme.colors;
        let off = matches!(view.lesson.state, LessonState::Off | LessonState::Asleep);
        let meta = ui.painter().layout_no_wrap(
            words::use_count(view),
            font_regular(theme.text.small),
            c.text_muted,
        );
        let chip = view.new.then(|| {
            ui.painter().layout_no_wrap(
                "new".to_owned(),
                font_regular(theme.text.meta),
                c.accent_ink,
            )
        });
        let room = width - meta.size().x - theme.space.s16;
        let chip_room = chip.as_ref().map_or(0.0, |chip| {
            chip.size().x + theme.space.s6 * 2.0 + theme.space.s8
        });
        let ink = if off { c.text_2 } else { c.text };
        let text = wrapped(
            ui,
            &view.lesson.text,
            font_regular(theme.text.base),
            ink,
            room - chip_room,
        );
        let why = words::why_line(view)
            .map(|why| wrapped(ui, &why, font_regular(theme.text.dense), c.text_muted, room));
        Row {
            text,
            why,
            meta,
            chip,
        }
    }

    fn height(&self, theme: &Theme) -> f32 {
        let why = self
            .why
            .as_ref()
            .map_or(0.0, |why| theme.space.s2 + why.size().y);
        self.text.size().y + why + 2.0 * row_pad(theme)
    }
}

/// The buttons of a waiting card, and whether they sit under its text.
struct Card {
    text: Arc<Galley>,
    why: Option<Arc<Galley>>,
    replaces: Option<Arc<Galley>>,
    reason: Arc<Galley>,
    below: bool,
}

fn card_buttons(id: LessonId) -> [(String, &'static str, Do); 2] {
    [
        (
            format!("brain.lesson.refuse:{}", id.0),
            "Not this",
            Do::Refuse(id),
        ),
        (format!("brain.lesson.keep:{}", id.0), "Keep", Do::Keep(id)),
    ]
}

impl Card {
    fn of(ui: &Ui, theme: &Theme, view: &LessonView, all: &[LessonView], width: f32) -> Card {
        let c = theme.colors;
        let inside = width - 2.0 * theme.space.s12;
        let buttons: f32 = card_buttons(view.lesson.id)
            .iter()
            .map(|(id, label, _)| Btn::new(id, label).natural_width(ui, theme) + theme.space.s8)
            .sum();
        let below = inside - buttons - theme.space.s12 < theme.sizes.sessions_panel;
        let room = if below {
            inside
        } else {
            inside - buttons - theme.space.s12
        };
        let why = view.lesson.why.trim();
        let quiet = |text: &str, ink| wrapped(ui, text, font_regular(theme.text.dense), ink, room);
        Card {
            text: wrapped(
                ui,
                &view.lesson.text,
                font_medium(theme.text.card_title),
                c.text,
                room,
            ),
            why: (!why.is_empty()).then(|| quiet(why, c.text_2)),
            replaces: replaced_text(view, all)
                .map(|old| quiet(&words::replaces_line(old), c.text_2)),
            reason: wrapped(
                ui,
                &words::waiting_reason(view),
                font_regular(theme.text.small),
                c.text_muted,
                room,
            ),
            below,
        }
    }

    /// The lines of the card, top down, without its reason.
    fn above_reason(&self) -> impl Iterator<Item = &Arc<Galley>> {
        [Some(&self.text), self.why.as_ref(), self.replaces.as_ref()]
            .into_iter()
            .flatten()
    }

    fn words_height(&self, theme: &Theme) -> f32 {
        self.above_reason()
            .map(|line| line.size().y + theme.space.s2)
            .sum::<f32>()
            + self.reason.size().y
    }

    fn height(&self, theme: &Theme) -> f32 {
        let words = self.words_height(theme);
        let buttons = if self.below {
            theme.space.s8 + theme.sizes.pill
        } else {
            0.0
        };
        words.max(theme.sizes.pill) + buttons + 2.0 * theme.space.s10 + theme.space.s8
    }
}

/// The text of the lesson a waiting one would take the place of.
fn replaced_text<'a>(view: &LessonView, all: &'a [LessonView]) -> Option<&'a str> {
    let old = view.lesson.replaces?;
    all.iter()
        .find(|other| other.lesson.id == old)
        .map(|other| other.lesson.text.as_str())
}

fn build(
    ui: &Ui,
    theme: &Theme,
    page: &BrainPage,
    editor: Option<&Editor>,
    width: f32,
    changes_inside: bool,
    editor_height: f32,
) -> Vec<(Item, f32)> {
    let mut items = Vec::new();
    let editing = editor.and_then(|editor| editor.target);
    if editor.is_some_and(|editor| editor.target.is_none()) {
        items.push((Item::NewEditor, editor_height));
    }
    let in_section = |section: Section| {
        page.lessons
            .iter()
            .enumerate()
            .filter(move |(_, view)| section_of(view.lesson.state, view.lesson.kind) == section)
    };
    let waiting = in_section(Section::Waiting).count();
    if waiting > 0 {
        items.push((
            Item::WaitingHead(waiting),
            theme.text.base * theme.text.line + theme.space.s8,
        ));
        for (index, view) in in_section(Section::Waiting) {
            items.push((
                Item::Card(index),
                Card::of(ui, theme, view, &page.lessons, width).height(theme),
            ));
        }
    }
    let sections = kinds(page.scope)
        .map(Section::Kind)
        .into_iter()
        .chain([Section::Asleep, Section::Off]);
    for section in sections {
        let mut rows = in_section(section).peekable();
        if rows.peek().is_none() {
            continue;
        }
        let above = if items.is_empty() {
            0.0
        } else {
            theme.space.s14
        };
        items.push((
            Item::Heading(section),
            above + head_line(theme) + theme.space.s6,
        ));
        for (index, view) in rows {
            if editing == Some(view.lesson.id) {
                items.push((Item::RowEditor(index), editor_height));
            } else {
                items.push((
                    Item::Row(index),
                    Row::of(ui, theme, view, width).height(theme),
                ));
            }
        }
    }
    if changes_inside && !page.changes.is_empty() {
        items.push((Item::ChangesHead, head_line(theme) + theme.space.s22));
        for (index, change) in page.changes.iter().enumerate() {
            let undo = words::can_undo(change, &page.lessons);
            items.push((
                Item::Change(index),
                change_height(ui, theme, change, undo, width),
            ));
        }
        items.push((Item::Week, week_height(theme)));
    }
    items
}

pub(super) fn show(
    ui: &mut Ui,
    state: &mut BrainState,
    theme: &Theme,
    rect: Rect,
    changes_inside: bool,
    todo: &mut Vec<Do>,
) {
    let pad = vec2(theme.space.s22, theme.space.s18);
    let inner = Rect::from_min_max(rect.min + pad, pos2(rect.right() - pad.x, rect.bottom()));
    // Escape with a menu or a question open belongs to it, not to the line being written.
    if state.editor.is_some()
        && !state.modal_open()
        && !egui::Popup::is_any_open(ui.ctx())
        && crate::settings::kit::form_escape(ui)
    {
        todo.push(Do::CloseEditor);
    }
    let scope = state.scope();
    let Some(page) = state.page.take().filter(|page| page.scope == scope) else {
        match &state.failed {
            Some(problem) => failed(ui, theme, inner, problem, todo),
            None => centred_note(ui, theme, inner, "Loading\u{2026}"),
        }
        return;
    };
    if page.lessons.is_empty() && page.changes.is_empty() && state.editor.is_none() {
        empty(ui, theme, inner, &page, todo);
    } else {
        let bottom = header(ui, state, theme, inner, &page, todo);
        let area = Rect::from_min_max(
            pos2(inner.left() - theme.space.s8, bottom + theme.space.s16),
            pos2(
                inner.right() + theme.space.s8,
                rect.bottom() - theme.space.s4,
            ),
        );
        rows(ui, state, theme, area, &page, changes_inside, todo);
    }
    state.page = Some(page);
}

fn header(
    ui: &mut Ui,
    state: &BrainState,
    theme: &Theme,
    inner: Rect,
    page: &BrainPage,
    todo: &mut Vec<Do>,
) -> f32 {
    let c = theme.colors;
    let add = "Add a line";
    let add_width = Btn::new("brain.add", add).natural_width(ui, theme);
    let buttons = add_width + theme.space.s8 + theme.sizes.icon_button;
    let room = (inner.width() - buttons - theme.space.s16).max(1.0);
    let (title, sub) = match page.scope {
        BrainScope::Project(_) => (
            format!(
                "What agents know about {}",
                state.project_name.as_deref().unwrap_or("this project")
            ),
            "Click a line to change it. Agents get only the lines that fit their task.",
        ),
        BrainScope::Forge => (
            "What agents know in every project".to_owned(),
            "Holds in every project. No project names or code in here.",
        ),
    };
    let title_galley = wrapped(ui, &title, font_semibold(theme.text.heading), c.text, room);
    let sub_galley = wrapped(ui, sub, font_regular(theme.text.dense), c.text_muted, room);
    let off = words::learning_off(page);
    let off_galley = off.map(|off| wrapped(ui, off, font_medium(theme.text.dense), c.warn, room));
    let title_height = title_galley.size().y;
    let sub_height = title_height + theme.space.s4 + sub_galley.size().y;
    let height = sub_height
        + off_galley
            .as_ref()
            .map_or(0.0, |off| theme.space.s6 + off.size().y);
    let words_rect = Rect::from_min_size(inner.min, vec2(room, height));
    ui.painter().galley(inner.min, title_galley, c.text);
    ui.painter().galley(
        pos2(inner.left(), inner.top() + title_height + theme.space.s4),
        sub_galley,
        c.text_muted,
    );
    if let Some(galley) = off_galley {
        ui.painter().galley(
            pos2(inner.left(), inner.top() + sub_height + theme.space.s6),
            galley,
            c.warn,
        );
    }
    let response = ui.interact(
        words_rect,
        ui.scope_id().with("brain.header"),
        Sense::hover(),
    );
    let mut said = format!("{title}. {sub}");
    if let Some(off) = off {
        said = format!("{said} {off}");
    }
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &said));

    let place = Rect::from_min_max(
        pos2(inner.right() - buttons, inner.top()),
        pos2(inner.right(), inner.top() + theme.sizes.button),
    );
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(place)
            .layout(Flow::left_to_right(Align::Center))
            .id_salt("brain.header.buttons"),
    );
    row.spacing_mut().item_spacing.x = theme.space.s8;
    if Btn::new("brain.add", add).clicked(&mut row, theme) {
        todo.push(Do::Add);
    }
    let more = Btn::new("brain.more", "More: export, delete all")
        .icon(icons::MORE)
        .show(&mut row, theme);
    egui::Popup::menu(&more)
        .gap(theme.space.s4)
        .frame(crate::sessions::popup_frame(theme))
        .style(crate::sessions::menu_rows(theme))
        .width(theme.sizes.brain_nav)
        .show_solid(&more.ctx, |ui| {
            let export = ui.button(
                RichText::new("Export to a file\u{2026}")
                    .font(font_regular(theme.text.dense))
                    .color(c.text_2),
            );
            AgentControl::menu_item("brain.export", "Export to a file\u{2026}").attach(ui, &export);
            if export.clicked() {
                todo.push(Do::Export);
                ui.close();
            }
            let forget = ui.button(
                RichText::new("Forget everything")
                    .font(font_regular(theme.text.dense))
                    .color(c.error),
            );
            AgentControl::menu_item("brain.forget", "Forget everything")
                .action(BRAIN_DELETE)
                .protected()
                .attach(ui, &forget);
            if forget.clicked() {
                todo.push(Do::AskForget);
                ui.close();
            }
        });
    inner.top() + height.max(theme.sizes.button)
}

fn centred_note(ui: &mut Ui, theme: &Theme, rect: Rect, text: &str) {
    let drawn = ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        font_regular(theme.text.button),
        theme.colors.text_muted,
    );
    let response = ui.interact(drawn, ui.scope_id().with("brain.note"), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
}

/// A title, a line of explanation and one button in the middle of `rect`.
fn centred(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    icon: bool,
    title: &str,
    body: &str,
    button: Btn<'_>,
) -> bool {
    let c = theme.colors;
    let width = rect.width().min(2.0 * theme.sizes.brain_nav);
    let title_galley = ui.painter().layout(
        title.to_owned(),
        font_semibold(theme.text.session_title),
        c.text,
        width,
    );
    let mut job = LayoutJob::simple(
        body.to_owned(),
        font_regular(theme.text.card_title),
        c.text_2,
        width,
    );
    job.halign = Align::Center;
    let body_galley = ui.painter().layout_job(job);
    let mark = if icon {
        theme.sizes.pill + theme.space.s6
    } else {
        0.0
    };
    let glyph = if icon { mark + theme.space.s12 } else { 0.0 };
    let total = glyph
        + title_galley.size().y
        + theme.space.s10
        + body_galley.size().y
        + theme.space.s14
        + theme.sizes.button;
    let mut y = (rect.center().y - total / 2.0).max(rect.top());
    if icon {
        icons::BRAIN.paint(
            ui,
            Rect::from_center_size(pos2(rect.center().x, y + mark / 2.0), vec2(mark, mark)),
            c.text_muted,
        );
        y += glyph;
    }
    let title_size = title_galley.size();
    let title_at = pos2(rect.center().x - title_size.x / 2.0, y);
    ui.painter().galley(title_at, title_galley, c.text);
    y += title_size.y + theme.space.s10;
    let body_height = body_galley.size().y;
    ui.painter()
        .galley(pos2(rect.center().x, y), body_galley, c.text_2);
    let words_rect = Rect::from_min_max(
        pos2(rect.center().x - width / 2.0, title_at.y),
        pos2(rect.center().x + width / 2.0, y + body_height),
    );
    let response = ui.interact(words_rect, ui.scope_id().with("brain.note"), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{title}. {body}")));
    y += body_height + theme.space.s14;
    let size = vec2(button.natural_width(ui, theme), theme.sizes.button);
    let place = Rect::from_min_size(pos2(rect.center().x - size.x / 2.0, y), size);
    let mut corner = ui.new_child(UiBuilder::new().max_rect(place).id_salt("brain.centred"));
    button.clicked(&mut corner, theme)
}

fn empty(ui: &mut Ui, theme: &Theme, rect: Rect, page: &BrainPage, todo: &mut Vec<Do>) {
    let scope = page.scope;
    let learns = match scope {
        BrainScope::Project(_) => {
            "When an agent fixes something that was hard, or you correct it, the lesson \
             appears here. The next agent reads it before it starts."
        }
        BrainScope::Forge => {
            "What holds in every project appears here: how you like things, which agent is \
             good at what, and ideas for Forge."
        }
    };
    // With learning off nothing will appear, so the page says that instead.
    let body = words::learning_off(page).unwrap_or(learns);
    let title = match scope {
        BrainScope::Project(_) => "Nothing learned here yet",
        BrainScope::Forge => "Nothing learned yet",
    };
    let button = Btn::new("brain.add", "Write one myself");
    if centred(ui, theme, rect, true, title, body, button) {
        todo.push(Do::Add);
    }
}

fn failed(ui: &mut Ui, theme: &Theme, rect: Rect, problem: &str, todo: &mut Vec<Do>) {
    let button = Btn::new("brain.retry", "Try again");
    if centred(
        ui,
        theme,
        rect,
        false,
        "The brain could not be read",
        problem,
        button,
    ) {
        todo.push(Do::Retry);
    }
}

fn rows(
    ui: &mut Ui,
    state: &mut BrainState,
    theme: &Theme,
    area: Rect,
    page: &BrainPage,
    changes_inside: bool,
    todo: &mut Vec<Do>,
) {
    let mut body = inside(ui, area, "brain.list");
    soft_fade(&mut body, theme);
    let mut layout = std::mem::take(&mut state.layout);
    let version = state.version;
    let jump = state.jump.take();
    let editor = &mut state.editor;
    if layout.editor_height <= 0.0 {
        layout.editor_height = theme.sizes.sessions_panel;
    }
    let scrolled = ScrollArea::vertical()
        .id_salt(("brain.list", page.scope == BrainScope::Forge))
        .auto_shrink([false, false])
        .show_viewport(&mut body, |ui, viewport| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let full = ui.available_width();
            let width = full - 2.0 * theme.space.s8;
            let key = (
                version,
                width.to_bits(),
                changes_inside,
                theme.text.base.to_bits(),
                theme.sizes.row.to_bits(),
            );
            if layout.key != Some(key) {
                let built = build(
                    ui,
                    theme,
                    page,
                    editor.as_ref(),
                    width,
                    changes_inside,
                    layout.editor_height,
                );
                layout.items.clear();
                let mut top = 0.0;
                for (item, height) in built {
                    layout.items.push((item, top, height));
                    top += height;
                }
                layout.total = top + theme.space.s14;
                layout.key = Some(key);
            }
            ui.set_height(layout.total);
            let origin = ui.max_rect().min + vec2(theme.space.s8, 0.0);
            if let Some(section) = jump {
                let top = layout.items.iter().find_map(|(item, top, _)| match item {
                    Item::Heading(at) if *at == section => Some(*top),
                    Item::WaitingHead(_) if section == Section::Waiting => Some(*top),
                    _ => None,
                });
                if let Some(top) = top {
                    let to = Rect::from_min_size(
                        pos2(origin.x, origin.y + top),
                        vec2(width, viewport.height()),
                    );
                    ui.scroll_to_rect_animation(to, Some(Align::TOP), ScrollAnimation::none());
                }
            }
            // A little past both edges, so that Tab reaches the next row.
            let slack = 2.0 * theme.sizes.row;
            let from = viewport.top() - slack;
            let to = viewport.bottom() + slack;
            let first = layout.items.partition_point(|(_, top, h)| top + h < from);
            let mut taller = None;
            let mut seen: Option<(usize, usize)> = None;
            for (at, &(item, top, height)) in layout.items.iter().enumerate() {
                let editor_item = matches!(item, Item::NewEditor | Item::RowEditor(_));
                if (at < first || top > to) && !editor_item {
                    continue;
                }
                let rect = Rect::from_min_size(pos2(origin.x, origin.y + top), vec2(width, height));
                match item {
                    Item::NewEditor | Item::RowEditor(_) => {
                        let view = match item {
                            Item::RowEditor(index) => page.lessons.get(index),
                            _ => None,
                        };
                        if let Some(editor) = editor.as_mut() {
                            let used = edit(ui, theme, editor, view, page.scope, rect, todo);
                            if (used - height).abs() > 0.5 {
                                taller = Some(used);
                            }
                        }
                    }
                    Item::WaitingHead(count) => waiting_head(ui, theme, rect, count),
                    Item::Card(index) => {
                        if let Some(view) = page.lessons.get(index) {
                            card(ui, theme, rect, view, &page.lessons, todo);
                        }
                    }
                    Item::Heading(section) => heading(ui, theme, rect, section.title()),
                    Item::Row(index) => {
                        if let Some(view) = page.lessons.get(index) {
                            let (lo, hi) = seen.unwrap_or((index, index));
                            seen = Some((lo.min(index), hi.max(index)));
                            row(ui, theme, rect, view, todo);
                        }
                    }
                    Item::ChangesHead => heading(ui, theme, rect, "What changed"),
                    Item::Change(index) => {
                        if let Some(change) = page.changes.get(index) {
                            let undo = words::can_undo(change, &page.lessons);
                            change_row(ui, theme, change, undo, rect, todo);
                        }
                    }
                    Item::Week => week_card(ui, theme, page, rect),
                }
            }
            if let Some(height) = taller {
                layout.editor_height = height;
                layout.key = None;
                ui.ctx().request_repaint();
            }
            seen
        });
    let (first, last) = scrolled.inner.map_or((0, 0), |(lo, hi)| (lo + 1, hi + 1));
    agent_list(&body, scrolled.id, page.lessons.len(), first, last);
    scroll_bars(&body, scrolled.id);
    state.layout = layout;
}

fn label_at(ui: &mut Ui, rect: Rect, salt: impl egui::AsIdSalt, text: &str) {
    let response = ui.interact(rect, ui.scope_id().with(salt), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
}

fn heading(ui: &mut Ui, theme: &Theme, rect: Rect, title: &str) {
    let at = pos2(rect.left(), rect.bottom() - theme.space.s6);
    let drawn = ui.painter().text(
        at,
        Align2::LEFT_BOTTOM,
        title,
        font_semibold(theme.text.session_title),
        theme.colors.text,
    );
    label_at(ui, drawn, ("brain.heading", title), title);
}

fn waiting_head(ui: &mut Ui, theme: &Theme, rect: Rect, count: usize) {
    let c = theme.colors;
    let base = rect.top() + theme.text.base * theme.text.line / 2.0;
    let title = ui.painter().text(
        pos2(rect.left(), base),
        Align2::LEFT_CENTER,
        "Waiting for your OK",
        font_semibold(theme.text.base),
        c.text,
    );
    let note = words::waiting_count(count);
    let room = rect.right() - title.right() - theme.space.s10;
    let galley = crate::elide::one_line(
        ui.painter(),
        &note,
        font_regular(theme.text.dense),
        c.text_muted,
        room.max(0.0),
    );
    let at = pos2(
        title.right() + theme.space.s10,
        base - galley.size().y / 2.0,
    );
    ui.painter().galley(at, galley, c.text_muted);
    label_at(
        ui,
        rect,
        "brain.waiting",
        &format!("Waiting for your OK. {note}"),
    );
}

fn card(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    view: &LessonView,
    all: &[LessonView],
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let id = view.lesson.id;
    let parts = Card::of(ui, theme, view, all, rect.width());
    let outer = Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom() - theme.space.s8));
    ui.painter()
        .add(card_frame(theme, None).paint(outer.shrink(1.0)));
    let inner = outer.shrink2(vec2(theme.space.s12, theme.space.s10));
    let words_height = parts.words_height(theme);
    let top = if parts.below {
        inner.top()
    } else {
        inner.center().y - words_height / 2.0
    };
    let mut y = top;
    for line in parts.above_reason() {
        ui.painter()
            .galley(pos2(inner.left(), y), line.clone(), c.text);
        y += line.size().y + theme.space.s2;
    }
    ui.painter()
        .galley(pos2(inner.left(), y), parts.reason.clone(), c.text_muted);
    let words_rect = Rect::from_min_size(
        pos2(inner.left(), top),
        vec2(inner.width() / 2.0, words_height),
    );
    let mut label = view.lesson.text.clone();
    let why = view.lesson.why.trim();
    if !why.is_empty() {
        label = format!("{label}. {why}");
    }
    if let Some(old) = replaced_text(view, all) {
        label = format!("{label}. {}", words::replaces_line(old));
    }
    label = format!("{label}. {}", words::waiting_reason(view));
    label_at(ui, words_rect, ("brain.card", id.0), &label);

    let buttons = card_buttons(id);
    let gap = theme.space.s8;
    let widths: f32 = buttons
        .iter()
        .map(|(id, label, _)| Btn::new(id, label).natural_width(ui, theme) + gap)
        .sum::<f32>()
        - gap;
    let height = theme.sizes.pill;
    let at = if parts.below {
        pos2(inner.left(), inner.bottom() - height)
    } else {
        pos2(inner.right() - widths, inner.center().y - height / 2.0)
    };
    let mut bar = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_size(at, vec2(widths + gap, height)))
            .layout(Flow::left_to_right(Align::Center))
            .id_salt(("brain.card.buttons", id.0)),
    );
    bar.spacing_mut().item_spacing.x = gap;
    for (control, label, action) in &buttons {
        let name = format!("{label}: {}", view.lesson.text);
        let button = Btn::new(control, label).height(height).named(&name);
        let button = match action {
            Do::Keep(_) => button.primary().protected().action(BRAIN_KEEP),
            Do::Refuse(_) => button.protected().action(BRAIN_REFUSE),
            _ => button,
        };
        if button.clicked(&mut bar, theme) {
            todo.push(*action);
        }
    }
}

fn row(ui: &mut Ui, theme: &Theme, rect: Rect, view: &LessonView, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let id = view.lesson.id;
    let parts = Row::of(ui, theme, view, rect.width());
    // The focus ring follows the response, so it takes the highlight's room, not the text's.
    let lit = rect.expand2(vec2(theme.space.s8, -theme.space.s2));
    let response = ui.interact(
        lit,
        ui.scope_id().with(("brain.lesson", id.0)),
        Sense::click(),
    );
    if response.gained_focus() {
        ui.scroll_to_rect_animation(rect, None, ScrollAnimation::none());
    }
    let hot = response.hovered() || response.has_focus();
    if hot {
        ui.painter()
            .rect_filled(lit, CornerRadius::same(theme.radii.r9), c.hover);
    }
    let top = rect.top() + row_pad(theme);
    let text_at = pos2(rect.left(), top);
    let text_height = parts.text.size().y;
    if let Some(chip) = &parts.chip
        && let Some(last) = parts.text.rows.last()
    {
        let end = last.rect().translate(text_at.to_vec2());
        let size = vec2(
            chip.size().x + theme.space.s6 * 2.0,
            chip.size().y + theme.space.s2,
        );
        let place = Rect::from_min_size(
            pos2(end.right() + theme.space.s8, end.center().y - size.y / 2.0),
            size,
        );
        ui.painter()
            .rect_filled(place, CornerRadius::same(theme.radii.r6), c.surface_2);
        ui.painter().galley(
            place.center() - chip.size() / 2.0,
            chip.clone(),
            c.accent_ink,
        );
    }
    let meta_at = pos2(
        rect.right() - parts.meta.size().x,
        top + (theme.text.base * theme.text.line - parts.meta.size().y) / 2.0,
    );
    ui.painter()
        .galley(meta_at, parts.meta.clone(), c.text_muted);
    ui.painter().galley(text_at, parts.text.clone(), c.text);
    if let Some(why) = &parts.why {
        ui.painter().galley(
            pos2(rect.left(), top + text_height + theme.space.s2),
            why.clone(),
            c.text_muted,
        );
    }
    let mut label = view.lesson.text.clone();
    if view.new {
        label.push_str(", new");
    }
    label.push_str(", ");
    label.push_str(&words::use_count(view));
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
    AgentControl::button(format!("brain.lesson:{}", id.0), label.as_str()).attach(ui, &response);
    if response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
    {
        todo.push(Do::Edit(id));
    }
}

/// The editor of one lesson, drawn from the top of `rect`; returns the height it took.
fn edit(
    ui: &mut Ui,
    theme: &Theme,
    editor: &mut Editor,
    view: Option<&LessonView>,
    scope: BrainScope,
    rect: Rect,
    todo: &mut Vec<Do>,
) -> f32 {
    let c = theme.colors;
    let room = Rect::from_min_size(
        rect.min,
        vec2(rect.width(), 4.0 * theme.sizes.sessions_panel),
    );
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(room)
            .layout(Flow::top_down(Align::LEFT))
            .id_salt(("brain.editor", editor.target.map(|id| id.0))),
    );
    let ui = &mut child;
    let drawn = card_frame(theme, Some(c.border_strong))
        .inner_margin(theme.space.s12 as i8)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(theme.space.s8, theme.space.s8);
            if editor.target.is_none() {
                let kinds = kinds(scope);
                let items = kinds.map(|kind| (kind.word(), words::kind_choice(kind)));
                let current = kinds.iter().position(|kind| *kind == editor.kind);
                if let Some(picked) = Seg::new("brain.editor.kind", &items, current).show(ui, theme)
                    && let Some(kind) = kinds.get(picked)
                {
                    editor.kind = *kind;
                }
            }
            let text = TextBox::new("brain.editor.text", "Lesson")
                .hint("One or two short sentences")
                .rows(2)
                .prose()
                .show(ui, theme, &mut editor.text);
            if std::mem::take(&mut editor.focus) {
                text.request_focus();
                ui.scroll_to_rect_animation(rect, None, ScrollAnimation::none());
            }
            TextBox::new("brain.editor.why", "Why")
                .hint("Why (optional)")
                .rows(1)
                .prose()
                .show(ui, theme, &mut editor.why);
            let problem = words::draft_problem(&editor.text, &editor.why);
            ui.horizontal_wrapped(|ui| {
                let off = if editor.sending {
                    Some("Saving")
                } else {
                    problem
                };
                let writes = if editor.target.is_some() {
                    BRAIN_CORRECT
                } else {
                    BRAIN_LEARN
                };
                if Btn::new("brain.editor.save", "Save")
                    .primary()
                    .protected()
                    .action(writes)
                    .off(off)
                    .height(theme.sizes.pill)
                    .clicked(ui, theme)
                {
                    todo.push(Do::Save);
                }
                if Btn::new("brain.editor.cancel", "Cancel")
                    .quiet()
                    .height(theme.sizes.pill)
                    .clicked(ui, theme)
                {
                    todo.push(Do::CloseEditor);
                }
                let Some(view) = view else {
                    return;
                };
                let id = view.lesson.id;
                let delete = format!("brain.lesson.delete:{}", id.0);
                let switch = format!("brain.lesson.switch:{}", id.0);
                if view.lesson.state != LessonState::Waiting {
                    let on = view.lesson.state == LessonState::Off;
                    let label = if on { "Turn on" } else { "Switch off" };
                    if Btn::new(&switch, label)
                        .height(theme.sizes.pill)
                        .protected()
                        .action(BRAIN_SWITCH)
                        .clicked(ui, theme)
                    {
                        todo.push(Do::Switch(id, on));
                    }
                }
                if Btn::new(&delete, "Delete")
                    .danger()
                    .height(theme.sizes.pill)
                    .protected()
                    .action(BRAIN_DELETE)
                    .clicked(ui, theme)
                {
                    todo.push(Do::Delete(id));
                }
            });
            // The counter's room is only taken when there is something to say.
            let told = editor
                .problem
                .as_deref()
                .map(|problem| (problem, c.error))
                .or_else(|| {
                    problem
                        .filter(|_| !editor.text.trim().is_empty())
                        .map(|problem| (problem, c.warn))
                });
            if let Some((told, ink)) = told {
                ui.label(
                    RichText::new(told)
                        .font(font_regular(theme.text.small))
                        .color(ink),
                );
            }
            if let Some(view) = view {
                ui.label(
                    RichText::new(words::source_line(view, forge_core::now_ms()))
                        .font(font_regular(theme.text.small))
                        .color(c.text_muted),
                );
            }
        });
    drawn.response.rect.height() + theme.space.s10
}
