//! Drawing the page shares: the team's cards and tree, menus, and the engine pickers.

use egui::epaint::StrokeKind;
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Frame, Margin, Pos2, Rect, Response, ScrollArea,
    Sense, Shape, Stroke, Ui, UiKind, UiStackInfo, pos2, vec2,
};
use forge_core::agent::ModelId;
use forge_core::ipc::EngineInfo;

use super::model::{EFFORTS, ENGINES, Spec};
use crate::composer::agent_picker::{engine_dot, model_efforts};
use crate::drive::mark::{AgentControl, SCROLLED};
use crate::icons::{self, Icon};
use crate::kit::PopupSolid;
use crate::settings::kit::{self, Choice, Dropdown, TextBox};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

const EFFORT_SHARE: f32 = 86.0 / 452.0;

/// The height of one line of text of `size`.
pub fn line(theme: &Theme, size: f32) -> f32 {
    (size * theme.text.line).round()
}

/// One line of text, cut to `width`, with its top left corner at `at`.
pub fn text_at(ui: &Ui, at: Pos2, text: &str, font: egui::FontId, color: Color32, width: f32) {
    let galley = kit::elided(ui, text, font, color, width);
    ui.painter().galley(at, galley, color);
}

pub struct Card<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub sub: &'a str,
    pub warning: Option<&'a str>,
    pub dot: Color32,
    pub engine: &'a str,
    pub selected: bool,
}

/// The lead or an agent of the pair: what it is on the left, what it runs on the right.
pub fn card(ui: &mut Ui, theme: &Theme, card: &Card<'_>) -> Response {
    let c = theme.colors;
    let width = ui.available_width();
    let pad = vec2(theme.space.s14, theme.space.s10);
    let engine_font = font_regular(theme.text.dense);
    let dot = theme.sizes.chip_dot;
    let engine_width = kit::text_width(ui, card.engine, engine_font.clone()) + dot + theme.space.s8;
    let under = width < theme.sizes.agent_card_wide;
    let name_h = line(theme, theme.text.session_title);
    let text_h = line(theme, theme.text.dense);
    let lines = 1 + usize::from(card.warning.is_some()) + usize::from(under);
    let content = name_h + text_h * lines as f32;
    let height = theme.sizes.agent_card.max(content + 2.0 * pad.y);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let state = Some(kit::interaction(&response));
    let fill = match state {
        Some(kit::Interaction::Rest) | None => c.surface,
        other => kit::state_fill(theme, other, c.surface),
    };
    let edge = if card.selected { c.accent } else { c.border };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r10),
        fill,
        Stroke::new(1.0, edge),
        StrokeKind::Inside,
    );
    let left = rect.left() + pad.x;
    let room = if under {
        width - 2.0 * pad.x
    } else {
        (width - 2.0 * pad.x - engine_width - theme.space.s12).max(0.0)
    };
    let mut y = rect.center().y - content / 2.0;
    text_at(
        ui,
        pos2(left, y),
        card.name,
        font_semibold(theme.text.session_title),
        c.text,
        room,
    );
    y += name_h;
    text_at(
        ui,
        pos2(left, y),
        card.sub,
        engine_font.clone(),
        c.text_muted,
        room,
    );
    y += text_h;
    if let Some(warning) = card.warning {
        let side = theme.sizes.icon_small + theme.space.s2;
        icons::WARNING.paint(
            ui,
            Rect::from_min_size(pos2(left, y + (text_h - side) / 2.0), vec2(side, side)),
            c.warn,
        );
        let at = left + side + theme.space.s6;
        text_at(
            ui,
            pos2(at, y),
            warning,
            engine_font.clone(),
            c.warn,
            (left + room - at).max(0.0),
        );
        y += text_h;
    }
    let (at, middle, fits) = if under {
        (left, y + text_h / 2.0, room)
    } else {
        (
            rect.right() - pad.x - engine_width,
            rect.center().y,
            engine_width,
        )
    };
    ui.painter()
        .circle_filled(pos2(at + dot / 2.0, middle), dot / 2.0, card.dot);
    let words = kit::elided(
        ui,
        card.engine,
        engine_font,
        c.text_2,
        (fits - dot - theme.space.s8).max(0.0) + 1.0,
    );
    ui.painter().galley(
        pos2(at + dot + theme.space.s8, middle - words.size().y / 2.0),
        words,
        c.text_2,
    );
    AgentControl::row(card.id, card.name)
        .selected(card.selected)
        .attach(ui, &response);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// The dashed row under the team that opens the list of agents to add.
pub fn add_row(ui: &mut Ui, theme: &Theme, open: bool, off: Option<&str>) -> Response {
    let c = theme.colors;
    let height = theme.sizes.input + theme.space.s12;
    let sense = if off.is_none() {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), sense);
    let hot = off.is_none() && response.hovered();
    let (edge, ink) = match (off.is_some(), open || hot) {
        (true, _) => (c.border, c.text_disabled),
        (false, true) => (c.accent, c.accent_ink),
        (false, false) => (c.text_disabled, c.text_2),
    };
    dashed(ui, theme, rect.shrink(0.5), edge);
    let side = theme.sizes.icon_inline;
    let x = rect.left() + theme.space.s14;
    icons::PLUS.paint(
        ui,
        Rect::from_center_size(pos2(x + side / 2.0, rect.center().y), vec2(side, side)),
        ink,
    );
    ui.painter().text(
        pos2(x + side + theme.space.s10, rect.center().y),
        Align2::LEFT_CENTER,
        "Add an agent",
        font_medium(theme.text.base),
        ink,
    );
    let mut control = AgentControl::button("pairs.add", "Add an agent").selected(open);
    if let Some(reason) = off {
        control = control.disabled(reason);
    }
    control.attach(ui, &response);
    match off {
        Some(reason) => response.on_hover_text(reason),
        None => response.on_hover_cursor(CursorIcon::PointingHand),
    }
}

/// A dashed rounded rectangle.
fn dashed(ui: &Ui, theme: &Theme, rect: Rect, color: Color32) {
    let radius = f32::from(theme.radii.r10);
    let corners = [
        (rect.right_top() + vec2(-radius, radius), -90.0_f32),
        (rect.right_bottom() + vec2(-radius, -radius), 0.0),
        (rect.left_bottom() + vec2(radius, -radius), 90.0),
        (rect.left_top() + vec2(radius, radius), 180.0),
    ];
    let mut points = Vec::new();
    for (centre, from) in corners {
        for step in 0..=6 {
            let angle = (from + 15.0 * step as f32).to_radians();
            points.push(centre + radius * vec2(angle.cos(), angle.sin()));
        }
    }
    if let Some(first) = points.first().copied() {
        points.push(first);
    }
    ui.painter().extend(Shape::dashed_line(
        &points,
        Stroke::new(1.0, color),
        theme.space.s4,
        theme.space.s4,
    ));
}

/// Run a scrolling part wider than the content around it by the width of its bar, so the bar
/// stands in the margin and never over a field. `add` gets the content's width.
pub fn gutter(ui: &mut Ui, theme: &Theme, add: impl FnOnce(&mut Ui, f32)) {
    let area = ui.available_rect_before_wrap();
    let wide = area.with_max_x(area.right() + theme.space.s10);
    let scrolled = UiStackInfo::new(UiKind::GenericArea).with_tag(SCROLLED);
    let builder = egui::UiBuilder::new()
        .max_rect(wide)
        .ui_stack_info(scrolled);
    let mut child = ui.new_child(builder);
    add(&mut child, area.width());
    let used = Rect::from_min_max(area.min, pos2(area.right(), child.min_rect().bottom()));
    ui.advance_cursor_after_rect(used);
}

/// A menu that opens under `response`.
pub fn menu(theme: &Theme, response: &Response, width: f32, add: impl FnOnce(&mut Ui)) {
    let c = theme.colors;
    let frame = Frame::new()
        .fill(c.surface_2)
        .stroke(Stroke::new(1.0, c.border))
        .corner_radius(CornerRadius::same(theme.radii.r10))
        .inner_margin(Margin::same(theme.space.s4 as i8));
    egui::Popup::menu(response)
        .gap(theme.space.s4)
        .frame(frame)
        .width(width)
        .show_solid(&response.ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.set_width(width - 2.0 * (theme.space.s4 + 1.0));
            add(ui);
        });
}

pub struct Item<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub note: &'a str,
    pub checked: bool,
    pub off: Option<&'a str>,
    pub protected: bool,
    pub action: Option<&'static str>,
}

impl<'a> Item<'a> {
    pub fn new(id: &'a str, label: &'a str) -> Self {
        Item {
            id,
            label,
            note: "",
            checked: false,
            off: None,
            protected: false,
            action: None,
        }
    }

    pub fn row_height(theme: &Theme) -> f32 {
        theme.sizes.button
    }

    /// Returns whether it was picked.
    pub fn show(self, ui: &mut Ui, theme: &Theme) -> bool {
        let c = theme.colors;
        let sense = if self.off.is_none() {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (cell, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), Self::row_height(theme)), sense);
        let round = CornerRadius::same(theme.radii.r7);
        if self.off.is_none() && response.hovered() {
            ui.painter().rect_filled(cell, round, c.hover);
        }
        let ink = if self.off.is_some() {
            c.text_disabled
        } else {
            c.text
        };
        let left = cell.left() + theme.space.s10;
        let right = cell.right() - theme.space.s10;
        let note_font = font_regular(theme.text.small);
        let note_width = kit::text_width(ui, self.note, note_font.clone());
        let side = theme.sizes.icon_small + theme.space.s2;
        if self.checked {
            icons::CHECK.paint(
                ui,
                Rect::from_center_size(pos2(right - side / 2.0, cell.center().y), vec2(side, side)),
                c.accent_ink,
            );
        }
        let tail = if self.checked {
            side + theme.space.s8
        } else {
            note_width + theme.space.s8
        };
        if !self.note.is_empty() && !self.checked {
            ui.painter().text(
                pos2(right, cell.center().y),
                Align2::RIGHT_CENTER,
                self.note,
                note_font,
                c.text_muted,
            );
        }
        let galley = kit::elided(
            ui,
            self.label,
            font_regular(theme.text.dense),
            ink,
            (right - left - tail).max(0.0),
        );
        ui.painter().galley(
            pos2(left, cell.center().y - galley.size().y / 2.0),
            galley,
            ink,
        );
        let mut control = AgentControl::menu_item(self.id, self.label).selected(self.checked);
        if let Some(reason) = self.off {
            control = control.disabled(reason);
        }
        if let Some(action) = self.action {
            control = control.action(action);
        }
        if self.protected {
            control = control.protected();
        }
        control.attach(ui, &response);
        match self.off {
            Some(reason) => {
                response.on_hover_text(reason);
                false
            }
            None => response.on_hover_cursor(CursorIcon::PointingHand).clicked(),
        }
    }
}

/// A list of menu rows that only draws what is on screen.
pub fn menu_list(
    ui: &mut Ui,
    theme: &Theme,
    salt: &str,
    rows: usize,
    add: impl FnMut(&mut Ui, usize),
) {
    let height = Item::row_height(theme);
    let mut add = add;
    ScrollArea::vertical()
        .id_salt(salt)
        .max_height(height * 8.0)
        .auto_shrink([false, true])
        .show_rows(ui, height, rows, |ui, range| {
            for index in range {
                add(ui, index);
            }
        });
}

pub fn menu_line(ui: &mut Ui, theme: &Theme) {
    ui.add_space(theme.space.s4);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme.colors.border);
    ui.add_space(theme.space.s4);
}

/// A square button with an icon.
pub fn square<'a>(id: &'a str, name: &'a str, icon: Icon, side: f32) -> kit::Btn<'a> {
    kit::Btn::new(id, name).icon(icon).height(side).width(side)
}

/// A one-line search field.
pub fn search(ui: &mut Ui, theme: &Theme, id: &str, hint: &str, query: &mut String) -> Response {
    TextBox::new(id, hint)
        .hint(hint)
        .lead(icons::SEARCH)
        .fill(theme.colors.bg)
        .show(ui, theme, query)
}

/// Engine, model and effort side by side, for one place in a pair.
pub fn places(
    ui: &mut Ui,
    theme: &Theme,
    engines: &[EngineInfo],
    prefix: &str,
    spec: &mut Spec,
    off: Option<&str>,
) {
    let colors = theme.colors;
    let gap = theme.space.s8;
    let height = theme.sizes.input;
    let width = ui.available_width();
    let effort_width = (width * EFFORT_SHARE).max(theme.space.s22 * 4.0).round();
    let other = ((width - effort_width - 2.0 * gap) / 2.0).floor().max(0.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;

        let mut values: Vec<&str> = ENGINES.iter().map(|(slug, _)| *slug).collect();
        let current = spec.engine.clone();
        if !values.contains(&current.as_str()) {
            values.push(&current);
        }
        let at = values.iter().position(|value| *value == current);
        let choices: Vec<Choice> = values
            .iter()
            .map(|value| {
                let named = if *value == current {
                    spec.engine_name(engines)
                } else {
                    Spec::of(value).engine_name(engines)
                };
                let choice = Choice::new(value, &named);
                match Spec::of(value).engine_kind() {
                    Some(kind) => choice.dot(engine_dot(&colors, kind)),
                    None => choice,
                }
            })
            .collect();
        let picked = Dropdown::new(&format!("{prefix}.engine"), &choices, at.unwrap_or(0))
            .fixed(other)
            .height(height)
            .off(off)
            .show(ui, theme);
        if let Some(engine) = picked.and_then(|index| values.get(index)) {
            spec.change_engine(engine);
        }

        let info = spec.info(engines);
        let model_id = format!("{prefix}.model");
        match info.filter(|info| !info.models.is_empty()) {
            None => {
                TextBox::new(&model_id, "Model")
                    .hint("default model")
                    .width(other)
                    .off(off)
                    .show(ui, theme, &mut spec.model);
            }
            Some(info) => {
                let mut values: Vec<&str> = vec![""];
                values.extend(info.models.iter().map(|row| row.id.as_str()));
                let current = spec.model.clone();
                if !values.contains(&current.as_str()) {
                    values.push(&current);
                }
                let at = values.iter().position(|value| *value == current);
                let choices: Vec<Choice> = values
                    .iter()
                    .map(|value| {
                        let name = info
                            .models
                            .iter()
                            .find(|row| row.id.as_str() == *value)
                            .map_or(*value, |row| row.name.as_str());
                        if value.is_empty() {
                            Choice::new("default", "default model")
                        } else {
                            Choice::new(value, name)
                        }
                    })
                    .collect();
                let picked = Dropdown::new(&model_id, &choices, at.unwrap_or(0))
                    .fixed(other)
                    .height(height)
                    .off(off)
                    .show(ui, theme);
                if let Some(model) = picked.and_then(|index| values.get(index)) {
                    let model = (*model).to_owned();
                    spec.change_model(&model, Some(info));
                }
            }
        }

        let info = spec.info(engines);
        let known = ModelId::try_from(spec.model.as_str()).ok();
        let levels: Vec<String> = match info {
            Some(info) => model_efforts(info, known.as_ref())
                .iter()
                .map(|level| level.as_str().to_owned())
                .collect(),
            None => EFFORTS.iter().map(|level| (*level).to_owned()).collect(),
        };
        let mut values: Vec<String> = vec![String::new()];
        values.extend(levels);
        if !values.contains(&spec.effort) {
            values.push(spec.effort.clone());
        }
        let at = values.iter().position(|value| *value == spec.effort);
        let choices: Vec<Choice> = values
            .iter()
            .map(|value| {
                if value.is_empty() {
                    Choice::new("default", "default")
                } else {
                    Choice::new(value, value)
                }
            })
            .collect();
        let none = (values.len() == 1).then_some("This engine takes no effort setting");
        let picked = Dropdown::new(&format!("{prefix}.effort"), &choices, at.unwrap_or(0))
            .fixed(effort_width)
            .height(height)
            .off(off.or(none))
            .show(ui, theme);
        if let Some(effort) = picked.and_then(|index| values.get(index)) {
            spec.effort.clone_from(effort);
        }
    });
}
