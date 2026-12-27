//! The two side columns: which brain is shown, and what changed in it.

use egui::accesskit::Role;
use egui::text::LayoutJob;
use egui::{Align, Align2, Layout, Rect, ScrollArea, Sense, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use forge_core::brain::{BrainScope, Change, ChangeKind, LessonState};
use forge_core::ipc_brain::BrainPage;
use forge_core::surface::brain::{BRAIN_DELETE, BRAIN_LEARNING};

use super::{BrainState, Do, Section, inside, kinds, words};
use crate::drive::AgentControl;
use crate::icons::{self, Icon};
use crate::kit::{Btn, Switch, card_frame, soft_fade};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

pub(super) fn nav(ui: &mut Ui, state: &BrainState, theme: &Theme, rect: Rect, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let inner = rect.shrink(theme.space.s8);
    let mut ui = inside(ui, inner, "brain.nav");
    let ui = &mut ui;
    ui.spacing_mut().item_spacing = vec2(0.0, theme.space.s2);
    let (header, _) =
        ui.allocate_exact_size(vec2(inner.width(), theme.title_row()), Sense::hover());
    ui.painter().text(
        pos2(header.left() + theme.space.s10, header.center().y),
        Align2::LEFT_CENTER,
        "Brain",
        font_semibold(theme.text.session_title),
        c.text,
    );

    let page = state.shown();
    let scope = state.scope();
    let on_project = matches!(scope, BrainScope::Project(_));
    let counts = page.map(|page| page.counts);
    let project = match (state.project, state.project_name.as_deref()) {
        (Some(_), Some(name)) => name,
        (Some(_), None) => "This project",
        (None, _) => "No project open",
    };
    let row = NavRow {
        id: "brain.scope.project",
        icon: Some(icons::FOLDER),
        label: project,
        count: counts
            .filter(|_| state.project.is_some())
            .map(|counts| counts.project),
        waiting: state.project.is_some() && counts.is_some_and(|counts| counts.project_waiting > 0),
        selected: on_project,
        off: state.project.is_none(),
    };
    if row.show(ui, theme) {
        todo.push(Do::Scope { forge: false });
    }
    let row = NavRow {
        id: "brain.scope.forge",
        icon: Some(icons::BROWSER),
        label: "All of Forge",
        count: counts.map(|counts| counts.forge),
        waiting: counts.is_some_and(|counts| counts.forge_waiting > 0),
        selected: !on_project,
        off: false,
    };
    if row.show(ui, theme) {
        todo.push(Do::Scope { forge: true });
    }

    let foot = theme.sizes.row * 2.0;
    if let Some(page) = page {
        let sections = sections(page);
        if !sections.is_empty() {
            ui.add_space(theme.space.s14);
            let (label, _) =
                ui.allocate_exact_size(vec2(inner.width(), theme.sizes.pill), Sense::hover());
            ui.painter().text(
                pos2(label.left() + theme.space.s10, label.center().y),
                Align2::LEFT_CENTER,
                "On this page",
                font_medium(theme.text.small),
                c.text_muted,
            );
        }
        for (section, count) in sections {
            if ui.cursor().top() + theme.sizes.row > inner.bottom() - foot {
                break;
            }
            let id = format!("brain.section:{}", section.slug());
            let row = NavRow {
                id: &id,
                icon: None,
                label: section.short(),
                count: Some(count),
                waiting: section == Section::Waiting,
                selected: false,
                off: false,
            };
            if row.show(ui, theme) {
                todo.push(Do::Jump(section));
            }
        }
    }
    learning(ui, state, theme, inner, todo);
}

/// The sections the page has, with how many lessons each holds.
fn sections(page: &BrainPage) -> Vec<(Section, u32)> {
    let count = |section: Section| {
        page.lessons
            .iter()
            .filter(|view| section_of(view.lesson.state, view.lesson.kind) == section)
            .count() as u32
    };
    [Section::Waiting]
        .into_iter()
        .chain(kinds(page.scope).map(Section::Kind))
        .chain([Section::Asleep, Section::Off])
        .filter_map(|section| Some((section, count(section))).filter(|(_, n)| *n > 0))
        .collect()
}

pub(super) fn section_of(state: LessonState, kind: forge_core::brain::LessonKind) -> Section {
    match state {
        LessonState::Waiting => Section::Waiting,
        LessonState::Active => Section::Kind(kind),
        LessonState::Asleep => Section::Asleep,
        LessonState::Off => Section::Off,
    }
}

struct NavRow<'a> {
    id: &'a str,
    icon: Option<Icon>,
    label: &'a str,
    count: Option<u32>,
    /// Something here waits for the person.
    waiting: bool,
    selected: bool,
    off: bool,
}

impl NavRow<'_> {
    fn show(self, ui: &mut Ui, theme: &Theme) -> bool {
        let c = theme.colors;
        let sense = if self.off {
            Sense::hover()
        } else {
            Sense::click()
        };
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), theme.sizes.row), sense);
        if self.selected {
            ui.painter().rect_filled(rect, theme.radii.r9, c.selected);
        } else if (response.hovered() || response.has_focus()) && !self.off {
            ui.painter().rect_filled(rect, theme.radii.r9, c.hover);
        }
        let ink = if self.off {
            c.text_disabled
        } else if self.selected {
            c.text
        } else {
            c.text_2
        };
        let mut left = rect.left() + theme.space.s10;
        if let Some(icon) = self.icon {
            let size = theme.sizes.icon_inline;
            icon.paint(
                ui,
                Rect::from_center_size(pos2(left + size / 2.0, rect.center().y), vec2(size, size)),
                ink,
            );
            left += size + theme.space.s8;
        }
        let mut right = rect.right() - theme.space.s10;
        if let Some(count) = self.count {
            let ink = if self.waiting {
                c.accent_ink
            } else {
                c.text_muted
            };
            let drawn = ui.painter().text(
                pos2(right, rect.center().y),
                Align2::RIGHT_CENTER,
                count,
                font_regular(theme.text.small),
                ink,
            );
            right = drawn.left() - theme.space.s8;
        }
        let font = if self.selected {
            font_medium(theme.text.button)
        } else {
            font_regular(theme.text.button)
        };
        let galley =
            crate::elide::one_line(ui.painter(), self.label, font, ink, (right - left).max(0.0));
        ui.painter().galley(
            pos2(left, rect.center().y - galley.size().y / 2.0),
            galley,
            ink,
        );
        let label = match self.count {
            Some(count) => format!("{}, {count}", self.label),
            None => self.label.to_owned(),
        };
        response.widget_info(|| WidgetInfo::labeled(Role::Button, !self.off, &label));
        let mut control = AgentControl::button(self.id, label.as_str()).selected(self.selected);
        if self.off {
            control = control.disabled("Open a project first");
        }
        control.attach(ui, &response);
        !self.off && response.clicked()
    }
}

fn learning(ui: &mut Ui, state: &BrainState, theme: &Theme, inner: Rect, todo: &mut Vec<Do>) {
    let c = theme.colors;
    // A switch drawn before the page is read would say "off".
    let Some(page) = state.shown() else {
        return;
    };
    let row = Rect::from_min_max(
        pos2(inner.left(), inner.bottom() - theme.sizes.row),
        inner.max,
    );
    ui.painter().text(
        pos2(row.left() + theme.space.s10, row.center().y),
        Align2::LEFT_CENTER,
        "Learning",
        font_regular(theme.text.button),
        c.text_2,
    );
    let on = page.learning;
    let size = Switch::size(theme);
    let place = Rect::from_min_size(
        pos2(
            row.right() - size.x - theme.space.s10,
            row.center().y - size.y / 2.0,
        ),
        size,
    );
    let response = Switch::new("brain.learning", "Learning", on)
        .protected()
        .action(BRAIN_LEARNING)
        .show_at(ui, theme, place);
    if response.clicked() {
        todo.push(Do::Learning(!on));
    }
    let forge_off =
        matches!(page.scope, BrainScope::Project(_)) && page.learning && !page.forge_learning;
    if forge_off {
        let drawn = ui.painter().text(
            pos2(row.left() + theme.space.s10, row.top() - theme.space.s4),
            Align2::LEFT_BOTTOM,
            "Off for all of Forge",
            font_regular(theme.text.small),
            c.warn,
        );
        let response = ui.interact(drawn, ui.scope_id().with("brain.forge_off"), Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(Role::Label, true, "Off for all of Forge"));
    }
}

fn glyph(change: &Change, theme: &Theme) -> (Icon, egui::Color32) {
    let c = theme.colors;
    if words::replaced(change) {
        return (icons::PENCIL, c.text_2);
    }
    match change.kind {
        ChangeKind::Learned => (icons::PLUS, c.ok),
        ChangeKind::Kept => (icons::CHECK, c.ok),
        ChangeKind::Helped => (icons::CHECK, c.text_2),
        ChangeKind::Corrected | ChangeKind::Edited => (icons::PENCIL, c.text_2),
        ChangeKind::Dropped => (icons::CLOSE, c.error),
        ChangeKind::Asleep => (icons::MOON, c.text_muted),
    }
}

fn change_galley(
    ui: &Ui,
    theme: &Theme,
    change: &Change,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::simple(
        words::change_line(change),
        font_regular(theme.text.dense),
        theme.colors.text,
        width,
    );
    job.wrap.max_rows = 3;
    ui.painter().layout_job(job)
}

fn change_text_width(theme: &Theme, width: f32) -> f32 {
    (width - theme.sizes.icon_inline - theme.space.s10).max(0.0)
}

pub(super) fn change_height(
    ui: &Ui,
    theme: &Theme,
    change: &Change,
    undo: bool,
    width: f32,
) -> f32 {
    let text = change_galley(ui, theme, change, change_text_width(theme, width));
    let button = if undo {
        theme.space.s8 + theme.sizes.pill
    } else {
        0.0
    };
    text.size().y + theme.space.s2 + theme.text.small * theme.text.line + button + theme.space.s14
}

/// One line of "What changed", drawn into `rect` as tall as [`change_height`].
pub(super) fn change_row(
    ui: &mut Ui,
    theme: &Theme,
    change: &Change,
    undo: bool,
    rect: Rect,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let size = theme.sizes.icon_inline;
    let left = rect.left() + size + theme.space.s10;
    let text = change_galley(ui, theme, change, change_text_width(theme, rect.width()));
    let (icon, ink) = glyph(change, theme);
    let first_line = theme.text.dense * theme.text.line;
    icon.paint(
        ui,
        Rect::from_min_size(
            pos2(rect.left(), rect.top() + (first_line - size) / 2.0),
            vec2(size, size),
        ),
        ink,
    );
    let height = text.size().y;
    ui.painter().galley(pos2(left, rect.top()), text, c.text);
    let meta = words::change_meta(change, forge_core::now_ms());
    let meta_top = rect.top() + height + theme.space.s2;
    let meta_galley = crate::elide::one_line(
        ui.painter(),
        &meta,
        font_regular(theme.text.small),
        c.text_muted,
        (rect.right() - left).max(0.0),
    );
    ui.painter()
        .galley(pos2(left, meta_top), meta_galley, c.text_muted);
    let words_rect = Rect::from_min_max(
        rect.min,
        pos2(rect.right(), meta_top + theme.text.small * theme.text.line),
    );
    let response = ui.interact(
        words_rect,
        ui.scope_id().with(("brain.change", change.id)),
        Sense::hover(),
    );
    let label = format!("{}. {meta}", words::change_line(change));
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
    response.on_hover_text(words::change_line(change));
    if undo {
        let place = Rect::from_min_max(pos2(left, words_rect.bottom() + theme.space.s8), rect.max);
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(place)
                .layout(Layout::left_to_right(Align::Min))
                .id_salt(("brain.change.undo", change.id)),
        );
        let id = format!("brain.change.undo:{}", change.id);
        let name = format!("Undo: {}", change.text);
        if Btn::new(&id, "Undo")
            .named(&name)
            .height(theme.sizes.pill)
            .protected()
            .action(BRAIN_DELETE)
            .clicked(&mut child, theme)
        {
            todo.push(Do::Undo(change.lesson));
        }
    }
}

pub(super) fn week_height(theme: &Theme) -> f32 {
    (theme.text.small + theme.text.card_title) * theme.text.line + 2.0 * theme.space.s12
}

pub(super) fn week_card(ui: &mut Ui, theme: &Theme, page: &BrainPage, rect: Rect) {
    let c = theme.colors;
    ui.painter()
        .add(card_frame(theme, None).paint(rect.shrink(1.0)));
    let inner = rect.shrink(theme.space.s12);
    ui.painter().text(
        inner.left_top(),
        Align2::LEFT_TOP,
        "This week",
        font_regular(theme.text.small),
        c.text_muted,
    );
    let line = words::week_line(&page.week);
    let galley = crate::elide::one_line(
        ui.painter(),
        &line,
        font_medium(theme.text.card_title),
        c.text,
        inner.width(),
    );
    ui.painter().galley(
        pos2(
            inner.left(),
            inner.top() + theme.text.small * theme.text.line,
        ),
        galley,
        c.text,
    );
    let response = ui.interact(rect, ui.scope_id().with("brain.week"), Sense::hover());
    let label = format!("This week: {line}");
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
}

pub(super) fn changes(
    ui: &mut Ui,
    state: &BrainState,
    theme: &Theme,
    rect: Rect,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let inner = rect.shrink(theme.space.s16);
    let mut body = inside(ui, inner, "brain.changes");
    let ui = &mut body;
    let (header, _) = ui.allocate_exact_size(vec2(inner.width(), theme.sizes.pill), Sense::hover());
    let drawn = ui.painter().text(
        header.left_center(),
        Align2::LEFT_CENTER,
        "What changed",
        font_semibold(theme.text.base),
        c.text,
    );
    let response = ui.interact(drawn, ui.scope_id().with("brain.changed"), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, "What changed"));
    let Some(page) = state.shown() else {
        return;
    };
    let week = Rect::from_min_max(
        pos2(inner.left(), inner.bottom() - week_height(theme)),
        inner.max,
    );
    week_card(ui, theme, page, week);
    let area = Rect::from_min_max(
        pos2(inner.left(), header.bottom() + theme.space.s10),
        pos2(inner.right(), week.top() - theme.space.s12),
    );
    let mut list = inside(ui, area, "brain.changes.list");
    soft_fade(&mut list, theme);
    ScrollArea::vertical()
        .id_salt("brain.changes.scroll")
        .auto_shrink([false, false])
        .show(&mut list, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if page.changes.is_empty() {
                ui.label(
                    egui::RichText::new("Nothing has changed yet.")
                        .font(font_regular(theme.text.dense))
                        .color(c.text_muted),
                );
            }
            let width = ui.available_width();
            for change in &page.changes {
                let undo = words::can_undo(change, &page.lessons);
                let height = change_height(ui, theme, change, undo, width);
                let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
                if ui.is_rect_visible(rect) {
                    change_row(ui, theme, change, undo, rect, todo);
                }
            }
        });
}
