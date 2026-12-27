use crate::kit::PopupSolid;
use std::collections::HashMap;
use std::sync::Arc;

use egui::epaint::StrokeKind;
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Galley, Id, Key,
    Layout, Margin, Rect, Response, RichText, Sense, Shape, Stroke, TextEdit, Ui, UiBuilder, pos2,
    vec2,
};

use crate::approvals::PEOPLE_ONLY;
use crate::drive::mark::AgentControl;
use crate::icons::{CHEVRON_DOWN, Icon};
use crate::theme::{IMAGE_UNTINTED, Theme, font_medium, font_regular, font_semibold};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Primary,
    Quiet,
    Danger,
}

#[derive(Clone, Copy)]
pub struct Btn<'a> {
    id: &'a str,
    label: &'a str,
    tone: Tone,
    off: Option<&'a str>,
    protected: bool,
    action: Option<&'static str>,
    small: bool,
    width: Option<f32>,
    selected: Option<bool>,
    icon: Option<Icon>,
    height: Option<f32>,
    name: Option<&'a str>,
    lead: Option<Icon>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Face {
    pub fill: Color32,
    pub stroke: Color32,
    pub ink: Color32,
}

pub fn face(theme: &Theme, tone: Tone, state: Option<Interaction>) -> Face {
    let c = theme.colors;
    let Some(state) = state else {
        let clear = tone == Tone::Quiet;
        return Face {
            fill: Color32::TRANSPARENT,
            stroke: if clear {
                Color32::TRANSPARENT
            } else {
                c.selected
            },
            ink: disabled_ink(theme),
        };
    };
    let lift = |rest: f32, hovered: f32, pressed: f32| match state {
        Interaction::Rest => rest,
        Interaction::Hovered => hovered,
        Interaction::Pressed => pressed,
    };
    match tone {
        Tone::Primary => {
            let fill = match state {
                Interaction::Pressed => c.accent.lerp_to_gamma(c.primary_text, 0.14),
                Interaction::Hovered => c.accent.lerp_to_gamma(IMAGE_UNTINTED, 0.14),
                Interaction::Rest => c.accent,
            };
            Face {
                fill,
                stroke: fill,
                ink: c.primary_text,
            }
        }
        Tone::Plain => {
            let rest = if theme.dark { 0.06 } else { 0.0 };
            Face {
                fill: c
                    .surface_2
                    .lerp_to_gamma(c.text, lift(rest, rest + 0.05, rest + 0.09)),
                stroke: c.border.lerp_to_gamma(c.text, lift(0.13, 0.26, 0.26)),
                ink: c.text,
            }
        }
        Tone::Quiet => Face {
            fill: state_fill(theme, Some(state), Color32::TRANSPARENT),
            stroke: Color32::TRANSPARENT,
            ink: if state == Interaction::Rest {
                c.text_2
            } else {
                c.text
            },
        },
        Tone::Danger => Face {
            fill: c.surface_2.lerp_to_gamma(c.error, lift(0.03, 0.06, 0.08)),
            stroke: c.surface_2.lerp_to_gamma(c.error, lift(0.45, 0.7, 0.7)),
            ink: c.error,
        },
    }
}

pub fn well_fill(theme: &Theme) -> Color32 {
    if theme.dark {
        theme.colors.seg_bg
    } else {
        theme.colors.hover
    }
}

pub fn paint_face(painter: &egui::Painter, theme: &Theme, rect: Rect, face: Face) {
    painter.rect(
        rect,
        CornerRadius::same(theme.radii.r8),
        face.fill,
        Stroke::new(1.0, face.stroke),
        StrokeKind::Inside,
    );
}

pub struct Push<'a> {
    theme: &'a Theme,
    label: String,
    tone: Tone,
    min: egui::Vec2,
}

impl<'a> Push<'a> {
    pub fn new(theme: &'a Theme, label: &str, tone: Tone) -> Self {
        Push {
            theme,
            label: label.to_owned(),
            tone,
            min: vec2(0.0, theme.sizes.button),
        }
    }

    pub fn min_width(mut self, width: f32) -> Self {
        self.min.x = width;
        self
    }
}

impl egui::Widget for Push<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let theme = self.theme;
        let font = font_medium(theme.text.button);
        let width = text_width(ui, &self.label, font.clone()) + 2.0 * theme.space.s14;
        let size = vec2(width.max(self.min.x), self.min.y);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let enabled = ui.is_enabled();
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, enabled, self.label.as_str())
        });
        let look = face(theme, self.tone, enabled.then(|| interaction(&response)));
        paint_face(ui.painter(), theme, rect, look);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            &self.label,
            font,
            look.ink,
        );
        response.on_hover_cursor(CursorIcon::PointingHand)
    }
}

impl<'a> Btn<'a> {
    pub fn new(id: &'a str, label: &'a str) -> Self {
        Btn {
            name: None,
            height: None,
            id,
            label,
            tone: Tone::Plain,
            off: None,
            protected: false,
            action: None,
            small: false,
            width: None,
            selected: None,
            icon: None,
            lead: None,
        }
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    pub fn primary(self) -> Self {
        self.tone(Tone::Primary)
    }

    pub fn quiet(self) -> Self {
        self.tone(Tone::Quiet)
    }

    pub fn danger(self) -> Self {
        self.tone(Tone::Danger)
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// An icon before the label.
    pub fn lead(mut self, icon: Icon) -> Self {
        self.lead = Some(icon);
        self
    }

    /// The name a screen reader and an agent get, where the label alone says too little.
    pub fn named(mut self, name: &'a str) -> Self {
        self.name = Some(name);
        self
    }

    pub fn off(mut self, reason: Option<&'a str>) -> Self {
        self.off = reason;
        self
    }

    pub fn disabled(self, reason: &'a str) -> Self {
        self.off(Some(reason))
    }

    pub fn protected(mut self) -> Self {
        self.protected = true;
        self
    }

    pub fn action(mut self, action: &'static str) -> Self {
        self.action = Some(action);
        self
    }

    pub fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub fn selected(mut self, on: bool) -> Self {
        self.selected = Some(on);
        self
    }

    fn font(&self, theme: &Theme) -> FontId {
        if self.tone == Tone::Primary {
            font_semibold(theme.text.button)
        } else {
            font_medium(theme.text.button)
        }
    }

    pub fn natural_width(&self, ui: &Ui, theme: &Theme) -> f32 {
        if self.icon.is_some() {
            return theme.sizes.icon_button;
        }
        let pad = if self.tone == Tone::Quiet {
            theme.space.s12
        } else {
            theme.space.s14
        };
        let lead = self
            .lead
            .map_or(0.0, |_| theme.sizes.icon_small + theme.space.s6);
        text_width(ui, self.label, self.font(theme)) + pad * 2.0 + lead
    }

    pub fn clicked(self, ui: &mut Ui, theme: &Theme) -> bool {
        self.show(ui, theme).clicked()
    }

    pub fn show(self, ui: &mut Ui, theme: &Theme) -> Response {
        let enabled = self.off.is_none();
        let height = match (self.height, self.small) {
            (Some(height), _) => height,
            (None, true) => theme.sizes.small_btn,
            (None, false) => theme.sizes.button,
        };
        let width = self.width.unwrap_or_else(|| self.natural_width(ui, theme));
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
        let look = face(theme, self.tone, enabled.then(|| interaction(&response)));
        paint_face(ui.painter(), theme, rect, look);
        let ink = look.ink;
        match self.icon {
            Some(icon) => {
                let side = theme.sizes.icon_button_glyph;
                icon.paint(
                    ui,
                    Rect::from_center_size(rect.center(), vec2(side, side)),
                    ink,
                );
            }
            None => {
                let mut middle = rect.center();
                if let Some(icon) = self.lead {
                    let side = theme.sizes.icon_small;
                    let text = text_width(ui, self.label, self.font(theme));
                    let left = rect.center().x - (side + theme.space.s6 + text) / 2.0;
                    let at = Rect::from_center_size(
                        pos2(left + side / 2.0, rect.center().y),
                        vec2(side, side),
                    );
                    icon.paint(ui, at, ink);
                    middle.x = left + side + theme.space.s6 + text / 2.0;
                }
                ui.painter().text(
                    middle,
                    Align2::CENTER_CENTER,
                    self.label,
                    self.font(theme),
                    ink,
                );
            }
        }
        let mut control = AgentControl::button(self.id, self.name.unwrap_or(self.label));
        if let Some(on) = self.selected {
            control = control.selected(on);
        }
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
            Some(reason) => response.on_hover_text(reason),
            None if self.protected => response
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(crate::approvals::protected_note(self.action)),
            None if self.icon.is_some() => response
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(self.label),
            None => response.on_hover_cursor(CursorIcon::PointingHand),
        }
    }
}

pub struct Seg<'a> {
    prefix: &'a str,
    items: &'a [(&'a str, &'a str)],
    selected: Option<usize>,
    off: Option<&'a str>,
    item_off: Vec<(usize, &'a str)>,
    action: Option<&'static str>,
    protected: bool,
    inset: bool,
    pad: Option<f32>,
}

impl<'a> Seg<'a> {
    pub fn new(prefix: &'a str, items: &'a [(&'a str, &'a str)], selected: Option<usize>) -> Self {
        Seg {
            prefix,
            items,
            selected,
            off: None,
            item_off: Vec::new(),
            action: None,
            protected: false,
            inset: false,
            pad: None,
        }
    }

    pub fn pad(mut self, pad: f32) -> Self {
        self.pad = Some(pad);
        self
    }

    pub fn off(mut self, reason: Option<&'a str>) -> Self {
        self.off = reason;
        self
    }

    pub fn item_off(mut self, index: usize, reason: &'a str) -> Self {
        self.item_off.push((index, reason));
        self
    }

    pub fn action(mut self, action: &'static str) -> Self {
        self.action = Some(action);
        self
    }

    pub fn on_panel(mut self) -> Self {
        self.inset = true;
        self
    }

    pub fn protected(mut self) -> Self {
        self.protected = true;
        self
    }

    pub fn natural_width(&self, ui: &Ui, theme: &Theme) -> f32 {
        let font = font_medium(theme.text.button);
        let pad = self.pad.unwrap_or(theme.space.s10 + 1.0);
        let widths: f32 = self
            .items
            .iter()
            .map(|(_, label)| text_width(ui, label, font.clone()) + pad * 2.0)
            .sum();
        widths
            + theme.space.s2 * self.items.len().saturating_sub(1) as f32
            + theme.sizes.seg_pad * 2.0
    }

    pub fn show(self, ui: &mut Ui, theme: &Theme) -> Option<usize> {
        let c = theme.colors;
        let font = font_medium(theme.text.button);
        let pad = self.pad.unwrap_or(theme.space.s10 + 1.0);
        let inset = theme.sizes.seg_pad;
        let widths: Vec<f32> = self
            .items
            .iter()
            .map(|(_, label)| text_width(ui, label, font.clone()) + pad * 2.0)
            .collect();
        let gap = theme.space.s2;
        let total: f32 =
            widths.iter().sum::<f32>() + gap * widths.len().saturating_sub(1) as f32 + inset * 2.0;
        let height = theme.sizes.seg_item + inset * 2.0;
        let (outer, _) = ui.allocate_exact_size(vec2(total, height), Sense::hover());
        let on_panel = self.inset || ui.stack().bg_color() == c.panel;
        let track = if on_panel { c.seg_bg } else { c.panel };
        ui.painter()
            .rect_filled(outer, CornerRadius::same(theme.radii.r10), track);
        let mut x = outer.left() + inset;
        let mut picked = None;
        for (index, ((id, label), width)) in self.items.iter().zip(&widths).enumerate() {
            let cell = Rect::from_min_size(
                pos2(x, outer.top() + inset),
                vec2(*width, theme.sizes.seg_item),
            );
            x += width + gap;
            let off = self.off.or_else(|| {
                self.item_off
                    .iter()
                    .find(|(at, _)| *at == index)
                    .map(|(_, reason)| *reason)
            });
            let response = ui.interact(
                cell,
                ui.scope_id().with((self.prefix, *id)),
                if off.is_some() {
                    Sense::hover()
                } else {
                    Sense::click()
                },
            );
            let on = self.selected == Some(index);
            let state = off.is_none().then(|| interaction(&response));
            let round = CornerRadius::same(theme.radii.r7);
            if on || matches!(state, Some(Interaction::Pressed)) {
                ui.painter()
                    .rect_filled(cell, round, theme.segment_fill(track));
            } else if matches!(state, Some(Interaction::Hovered)) {
                ui.painter().rect_filled(cell, round, c.hover);
            }
            let ink = match (on, off.is_some()) {
                (true, true) => c.text_2,
                (true, false) => c.text,
                (false, true) => c.text_disabled,
                (false, false)
                    if matches!(state, Some(Interaction::Hovered | Interaction::Pressed)) =>
                {
                    c.text
                }
                (false, false) => c.text_muted,
            };
            ui.painter().text(
                cell.center(),
                Align2::CENTER_CENTER,
                label,
                font.clone(),
                ink,
            );
            let control_id = if self.prefix.is_empty() {
                (*id).to_owned()
            } else {
                format!("{}.{id}", self.prefix)
            };
            let mut control = AgentControl::tab(control_id, *label).selected(on);
            if let Some(reason) = off {
                control = control.disabled(reason);
            }
            if let Some(action) = self.action {
                control = control.action(action);
            }
            if self.protected {
                control = control.protected();
            }
            control.attach(ui, &response);
            let response = match off {
                Some(reason) => response.on_hover_text(reason),
                None => response.on_hover_cursor(CursorIcon::PointingHand),
            };
            if response.clicked() {
                picked = Some(index);
            }
        }
        picked
    }
}

pub fn seg(
    ui: &mut Ui,
    theme: &Theme,
    prefix: &str,
    items: &[(&str, &str)],
    selected: usize,
    off: Option<&str>,
) -> Option<usize> {
    Seg::new(prefix, items, Some(selected))
        .off(off)
        .show(ui, theme)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub key: String,
    pub label: String,
    pub dot: Option<Color32>,
}

impl Choice {
    pub fn new(key: &str, label: &str) -> Self {
        Choice {
            key: key.to_owned(),
            label: label.to_owned(),
            dot: None,
        }
    }

    pub fn dot(mut self, dot: Color32) -> Self {
        self.dot = Some(dot);
        self
    }
}

pub struct Dropdown<'a> {
    id: &'a str,
    current: usize,
    choices: &'a [Choice],
    off: Option<&'a str>,
    width: Option<f32>,
    protected: bool,
    focus: bool,
    fixed: bool,
    height: Option<f32>,
}

impl<'a> Dropdown<'a> {
    pub fn new(id: &'a str, choices: &'a [Choice], current: usize) -> Self {
        Dropdown {
            id,
            current,
            choices,
            off: None,
            width: None,
            protected: false,
            focus: false,
            fixed: false,
            height: None,
        }
    }

    /// Exactly this wide: a label that does not fit is cut short.
    pub fn fixed(mut self, width: f32) -> Self {
        self.width = Some(width);
        self.fixed = true;
        self
    }

    pub fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    pub fn focus(mut self, focus: bool) -> Self {
        self.focus = focus;
        self
    }

    pub fn off(mut self, reason: Option<&'a str>) -> Self {
        self.off = reason;
        self
    }

    pub fn protected(mut self) -> Self {
        self.protected = true;
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub fn natural_width(&self, ui: &Ui, theme: &Theme) -> f32 {
        let label = self
            .choices
            .get(self.current)
            .map_or("", |choice| choice.label.as_str());
        let dot = self.choices.get(self.current).and_then(|choice| choice.dot);
        let dot_w = theme.sizes.chip_dot_small + theme.space.s6;
        text_width(ui, label, font_regular(theme.text.button))
            + theme.sizes.icon_small
            + 1.0
            + theme.space.s10 * 2.0
            + theme.space.s6
            + dot.map_or(0.0, |_| dot_w)
    }

    pub fn show(self, ui: &mut Ui, theme: &Theme) -> Option<usize> {
        let c = theme.colors;
        let font = font_regular(theme.text.button);
        let pad = theme.space.s10;
        let dot_size = theme.sizes.chip_dot_small;
        let dot_w = dot_size + theme.space.s6;
        let current = self.choices.get(self.current);
        let label = current.map_or("", |choice| choice.label.as_str());
        let dot = current.and_then(|choice| choice.dot);
        let chevron = theme.sizes.icon_small + 1.0;
        let natural = text_width(ui, label, font.clone())
            + chevron
            + pad * 2.0
            + theme.space.s6
            + dot.map_or(0.0, |_| dot_w);
        let width = if self.fixed {
            self.width.unwrap_or(natural)
        } else {
            self.width.unwrap_or(natural).max(natural)
        };
        let enabled = self.off.is_none();
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let height = self.height.unwrap_or(theme.sizes.button);
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
        let state = enabled.then(|| interaction(&response));
        paint_face(ui.painter(), theme, rect, face(theme, Tone::Plain, state));
        let ink = if enabled { c.text } else { disabled_ink(theme) };
        let mut x = rect.left() + pad;
        if let Some(dot) = dot {
            ui.painter().circle_filled(
                pos2(x + dot_size / 2.0, rect.center().y),
                dot_size / 2.0,
                dot,
            );
            x += dot_w;
        }
        let room = rect.right() - pad - chevron - theme.space.s6 - x;
        let galley = elided(ui, label, font.clone(), ink, room);
        ui.painter().galley(
            pos2(x, rect.center().y - galley.size().y / 2.0),
            galley,
            ink,
        );
        CHEVRON_DOWN.paint(
            ui,
            Rect::from_center_size(
                pos2(rect.right() - pad - chevron / 2.0, rect.center().y),
                vec2(chevron, chevron),
            ),
            if enabled {
                c.text_muted
            } else {
                disabled_ink(theme)
            },
        );
        let mut control = AgentControl::button(self.id, label);
        if let Some(reason) = self.off {
            control = control.disabled(reason);
        }
        if self.protected {
            control = control.protected();
        }
        control.attach(ui, &response);
        if self.focus && enabled {
            response.request_focus();
        }
        let response = match self.off {
            Some(reason) => response.on_hover_text(reason),
            None => response.on_hover_cursor(CursorIcon::PointingHand),
        };
        if !enabled {
            return None;
        }
        let mut picked = None;
        let row_h = theme.text.dense * theme.text.line + theme.space.s8;
        let rows_max = 8.0;
        let menu_w = width.max(theme.space.s22 * 8.0);
        let frame = Frame::new()
            .fill(c.surface_2)
            .stroke(Stroke::new(1.0, c.border))
            .corner_radius(CornerRadius::same(theme.radii.r10))
            .shadow(ui.visuals().popup_shadow)
            .inner_margin(Margin::same(theme.space.s4 as i8));
        egui::Popup::menu(&response)
            .gap(theme.space.s4)
            .frame(frame)
            .width(menu_w)
            .show_solid(&response.ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.set_width(menu_w - 2.0 * (theme.space.s4 + 1.0));
                egui::ScrollArea::vertical()
                    .id_salt((self.id, "options"))
                    .max_height(row_h * rows_max)
                    .auto_shrink([false, true])
                    .show_rows(ui, row_h, self.choices.len(), |ui, range| {
                        for index in range {
                            let choice = &self.choices[index];
                            let (cell, item) = ui.allocate_exact_size(
                                vec2(ui.available_width(), row_h),
                                Sense::click(),
                            );
                            let on = index == self.current;
                            let round = CornerRadius::same(theme.radii.r7);
                            if on {
                                ui.painter().rect_filled(cell, round, c.selected);
                            } else if item.hovered() {
                                ui.painter().rect_filled(cell, round, c.hover);
                            }
                            let mut x = cell.left() + theme.space.s8;
                            if let Some(dot) = choice.dot {
                                ui.painter().circle_filled(
                                    pos2(x + dot_size / 2.0, cell.center().y),
                                    dot_size / 2.0,
                                    dot,
                                );
                                x += dot_w;
                            }
                            let ink = if on || item.hovered() {
                                c.text_strong
                            } else {
                                c.text_2
                            };
                            ui.painter().text(
                                pos2(x, cell.center().y),
                                Align2::LEFT_CENTER,
                                &choice.label,
                                font_regular(theme.text.dense),
                                ink,
                            );
                            let mut option = AgentControl::menu_item(
                                format!("{}.option.{}", self.id, choice.key),
                                choice.label.as_str(),
                            )
                            .selected(on);
                            if self.protected {
                                option = option.protected();
                            }
                            option.attach(ui, &item);
                            if item.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                picked = Some(index);
                            }
                        }
                    });
            });
        picked
    }
}

pub struct Switch<'a> {
    id: &'a str,
    label: &'a str,
    on: bool,
    off: Option<&'a str>,
    action: Option<&'static str>,
    protected: bool,
}

impl<'a> Switch<'a> {
    pub fn new(id: &'a str, label: &'a str, on: bool) -> Self {
        Switch {
            id,
            label,
            on,
            off: None,
            action: None,
            protected: false,
        }
    }

    pub fn off(mut self, reason: Option<&'a str>) -> Self {
        self.off = reason;
        self
    }

    pub fn action(mut self, action: &'static str) -> Self {
        self.action = Some(action);
        self
    }

    pub fn protected(mut self) -> Self {
        self.protected = true;
        self
    }

    pub fn size(theme: &Theme) -> egui::Vec2 {
        vec2(theme.sizes.switch_w, theme.sizes.switch_h)
    }

    pub fn show(self, ui: &mut Ui, theme: &Theme) -> Response {
        let (rect, _) = ui.allocate_exact_size(Self::size(theme), Sense::hover());
        self.show_at(ui, theme, rect)
    }

    pub fn show_at(self, ui: &mut Ui, theme: &Theme, rect: Rect) -> Response {
        let c = theme.colors;
        let sense = if self.off.is_some() {
            Sense::hover()
        } else {
            Sense::click()
        };
        let response = ui.interact(rect, ui.scope_id().with(self.id), sense);
        let size = Self::size(theme);
        let track = Rect::from_center_size(rect.center(), size);
        let hot =
            self.off.is_none() && (response.hovered() || response.is_pointer_button_down_on());
        let (fill, knob) = match (self.on, self.off.is_some()) {
            (_, true) => (c.border, c.text_disabled),
            (true, false) if hot => (c.accent.lerp_to_gamma(IMAGE_UNTINTED, 0.14), c.primary_text),
            (true, false) => (c.accent, c.primary_text),
            (false, false) if hot => (c.selected, c.text),
            (false, false) => (c.selected, c.text_muted),
        };
        ui.painter().rect_filled(track, size.y / 2.0, fill);
        let radius = theme.sizes.switch_knob / 2.0;
        let inset = (size.y - theme.sizes.switch_knob) / 2.0 + radius;
        let x = if self.on {
            track.right() - inset
        } else {
            track.left() + inset
        };
        ui.painter()
            .circle_filled(pos2(x, track.center().y), radius, knob);
        let mut control = AgentControl::switch(self.id, self.label).selected(self.on);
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
            Some(reason) => response.on_hover_text(reason),
            None => response.on_hover_cursor(CursorIcon::PointingHand),
        }
    }
}

pub fn switch(
    ui: &mut Ui,
    theme: &Theme,
    id: &str,
    label: &str,
    on: bool,
    off: Option<&str>,
) -> Response {
    Switch::new(id, label, on).off(off).show(ui, theme)
}

/// The square of a checkbox, with its tick.
pub fn paint_check(
    ui: &Ui,
    theme: &Theme,
    boxed: Rect,
    on: bool,
    enabled: bool,
    response: &Response,
) {
    let c = theme.colors;
    let side = boxed.width();
    let hot = enabled && response.hovered();
    let fill = if on && enabled {
        c.primary_bg
    } else if enabled && response.is_pointer_button_down_on() {
        c.selected
    } else if hot {
        c.hover
    } else {
        c.surface
    };
    let edge = if hot { c.text_muted } else { c.text_disabled };
    ui.painter().rect(
        boxed,
        CornerRadius::same(theme.radii.r6 / 2),
        fill,
        Stroke::new(1.0, if enabled { edge } else { c.selected }),
        StrokeKind::Inside,
    );
    if on {
        let tick = if enabled {
            c.primary_text
        } else {
            c.text_muted
        };
        let at = |x: f32, y: f32| pos2(boxed.left() + side * x, boxed.top() + side * y);
        ui.painter().add(Shape::line(
            vec![at(0.25, 0.55), at(0.43, 0.72), at(0.76, 0.3)],
            Stroke::new(1.5, tick),
        ));
    }
}

pub struct Check<'a> {
    id: &'a str,
    label: &'a str,
    on: bool,
    off: Option<&'a str>,
    action: Option<&'static str>,
    note_off: bool,
    protected: bool,
    text: Option<&'a str>,
}

impl<'a> Check<'a> {
    pub fn new(id: &'a str, label: &'a str, on: bool) -> Self {
        Check {
            id,
            label,
            on,
            off: None,
            action: None,
            note_off: false,
            protected: false,
            text: None,
        }
    }

    pub fn protected(mut self) -> Self {
        self.protected = true;
        self
    }

    pub fn text(mut self, text: &'a str) -> Self {
        self.text = Some(text);
        self
    }

    pub fn off(mut self, reason: Option<&'a str>) -> Self {
        self.off = reason;
        self
    }

    pub fn action(mut self, action: &'static str) -> Self {
        self.action = Some(action);
        self
    }

    pub fn note_off(mut self) -> Self {
        self.note_off = true;
        self
    }

    pub fn show(self, ui: &mut Ui, theme: &Theme) -> bool {
        let c = theme.colors;
        let enabled = self.off.is_none();
        let font = font_regular(theme.text.dense);
        let ink = if enabled { c.text } else { c.text_muted };
        let galley =
            ui.painter()
                .layout_no_wrap(self.text.unwrap_or(self.label).to_owned(), font, ink);
        let note = self.off.filter(|_| self.note_off).map(|reason| {
            ui.painter().layout_no_wrap(
                reason.to_owned(),
                font_regular(theme.text.micro),
                c.text_disabled,
            )
        });
        let side = theme.sizes.check_box;
        let note_width = note
            .as_ref()
            .map_or(0.0, |note| note.size().x + theme.space.s8);
        let gap = if galley.size().x > 0.0 {
            theme.space.s8
        } else {
            0.0
        };
        let width = side + gap + galley.size().x + note_width;
        let height = galley.size().y.max(side);
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
        let boxed = Rect::from_min_size(
            pos2(rect.left(), rect.center().y - side / 2.0),
            vec2(side, side),
        );
        paint_check(ui, theme, boxed, self.on, enabled, &response);
        let text_x = boxed.right() + theme.space.s8;
        let text_end = text_x + galley.size().x;
        ui.painter().galley(
            pos2(text_x, rect.center().y - galley.size().y / 2.0),
            galley,
            ink,
        );
        if let Some(note) = note {
            let at = pos2(
                text_end + theme.space.s8,
                rect.center().y - note.size().y / 2.0,
            );
            ui.painter().galley(at, note, c.text_disabled);
        }
        let mut control = AgentControl::checkbox(self.id, self.label).selected(self.on);
        if let Some(reason) = self.off {
            control = control.disabled(reason);
        } else if let Some(action) = self.action {
            control = control.action(action);
        }
        if self.protected {
            control = control.protected();
        }
        control.attach(ui, &response);
        enabled && response.on_hover_cursor(CursorIcon::PointingHand).clicked()
    }
}

pub struct TextBox<'a> {
    id: &'a str,
    label: &'a str,
    hint: Option<&'a str>,
    width: Option<f32>,
    off: Option<&'a str>,
    mono: bool,
    secret: bool,
    protected: bool,
    rows: usize,
    prose: bool,
    lead: Option<Icon>,
    tall: Option<f32>,
    fill: Option<Color32>,
}

impl<'a> TextBox<'a> {
    pub fn new(id: &'a str, label: &'a str) -> Self {
        TextBox {
            id,
            label,
            hint: None,
            width: None,
            off: None,
            mono: false,
            secret: false,
            protected: false,
            rows: 0,
            prose: false,
            lead: None,
            tall: None,
            fill: None,
        }
    }

    pub fn hint(mut self, hint: &'a str) -> Self {
        self.hint = Some(hint);
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub fn off(mut self, reason: Option<&'a str>) -> Self {
        self.off = reason;
        self
    }

    pub fn mono(mut self, mono: bool) -> Self {
        self.mono = mono;
        self
    }

    pub fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    pub fn protected(mut self) -> Self {
        self.protected = true;
        self
    }

    pub fn rows(mut self, rows: usize) -> Self {
        self.rows = rows;
        self
    }

    /// An icon before the text of a one-line field.
    pub fn lead(mut self, icon: Icon) -> Self {
        self.lead = Some(icon);
        self
    }

    /// A field of several rows this tall that scrolls, however much is written.
    pub fn tall(mut self, height: f32) -> Self {
        self.tall = Some(height);
        self
    }

    pub fn fill(mut self, fill: Color32) -> Self {
        self.fill = Some(fill);
        self
    }

    /// Several rows of sentences rather than code.
    pub fn prose(mut self) -> Self {
        self.prose = true;
        self
    }

    pub fn show(self, ui: &mut Ui, theme: &Theme, buf: &mut String) -> Response {
        let c = theme.colors;
        let pad_x = theme.space.s10;
        let outer = self.width.unwrap_or_else(|| ui.available_width());
        let inner = (outer - pad_x * 2.0).max(0.0);
        let font = if self.prose {
            font_regular(theme.text.card_title)
        } else if self.rows > 0 {
            FontId::monospace(theme.text.meta)
        } else if self.mono {
            FontId::monospace(theme.text.mono)
        } else {
            font_regular(theme.text.button)
        };
        let edit_id = ui.scope_id().with(("kit.textbox", self.id));
        let focused = ui.memory(|memory| memory.has_focus(edit_id));
        let multiline = self.rows > 0;
        let pad_y = if multiline { theme.space.s6 } else { 0.0 };
        let lead = self.lead.map(|icon| (icon, theme.sizes.icon_inline));
        let inner = lead.map_or(inner, |(_, side)| (inner - side - theme.space.s8).max(0.0));
        let framed = Frame::new()
            .fill(self.fill.unwrap_or(c.surface_2))
            .corner_radius(CornerRadius::same(theme.radii.r9))
            .inner_margin(Margin::symmetric(pad_x as i8, pad_y as i8))
            .show(ui, |ui| {
                let mut edit = if multiline {
                    TextEdit::multiline(buf).desired_rows(self.rows)
                } else {
                    TextEdit::singleline(buf)
                };
                edit = edit
                    .id(edit_id)
                    .font(font)
                    .text_color(c.text)
                    .password(self.secret)
                    .desired_width(inner)
                    .frame(Frame::NONE);
                if let Some(hint) = self.hint {
                    edit = edit.hint_text(RichText::new(hint).color(c.text_disabled));
                }
                let enabled = self.off.is_none();
                if let Some(height) = self.tall {
                    egui::ScrollArea::vertical()
                        .id_salt((self.id, "scroll"))
                        .max_height(height)
                        .min_scrolled_height(height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add_enabled(enabled, edit.min_size(vec2(inner, height)))
                        })
                        .inner
                } else if multiline {
                    ui.add_enabled(enabled, edit)
                } else if let Some((icon, side)) = lead {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = theme.space.s8;
                        let (cell, _) =
                            ui.allocate_exact_size(vec2(side, theme.sizes.button), Sense::hover());
                        icon.paint(
                            ui,
                            Rect::from_center_size(cell.center(), vec2(side, side)),
                            c.text_muted,
                        );
                        let edit = edit
                            .min_size(vec2(inner, theme.sizes.button))
                            .align(Align2::LEFT_CENTER);
                        ui.add_enabled(enabled, edit)
                    })
                    .inner
                } else {
                    ui.allocate_ui_with_layout(
                        vec2(inner, theme.sizes.button),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            let edit = edit
                                .min_size(vec2(inner, theme.sizes.button))
                                .align(Align2::LEFT_CENTER);
                            ui.add_enabled(enabled, edit)
                        },
                    )
                    .inner
                }
            });
        let over = self.off.is_none() && ui.rect_contains_pointer(framed.response.rect);
        let stroke = if focused {
            Stroke::new(2.0, c.accent)
        } else if over {
            Stroke::new(1.0, c.text_disabled)
        } else if self.off.is_some() {
            Stroke::new(1.0, c.selected)
        } else {
            Stroke::new(1.0, c.border)
        };
        ui.painter().rect_stroke(
            framed.response.rect,
            CornerRadius::same(theme.radii.r9),
            stroke,
            StrokeKind::Inside,
        );
        let response = framed.inner;
        let mut control = AgentControl::text_input(self.id, self.label);
        if let Some(reason) = self.off {
            control = control.disabled(reason);
        }
        if self.secret || self.protected {
            control = control.protected();
        }
        control.attach(ui, &response);
        if self.secret {
            ui.ctx().accesskit_node_builder(response.id, |node| {
                node.clear_value();
                node.set_description(PEOPLE_ONLY);
            });
        }
        response
    }
}

/// Enter in a single-line field: the field gives up focus on Enter. A multi-line field keeps
/// focus on Enter and never reports it.
pub fn entered(response: &Response) -> bool {
    response.lost_focus() && response.ctx.input(|input| input.key_pressed(Key::Enter))
}

const FORM_OPEN: &str = "forge.settings.form_open";

/// A form or its confirmation is on screen this frame, so Escape belongs to it. The shell
/// reads this to keep Escape from also leaving Settings; it sees the last frame's value because
/// it decides before the page is drawn.
pub fn holds_escape(ctx: &Context) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|data| data.insert_temp(Id::unique(FORM_OPEN), pass));
}

pub fn escape_held(ctx: &Context) -> bool {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|data| data.get_temp::<u64>(Id::unique(FORM_OPEN)))
        .is_some_and(|seen| seen + 1 >= pass)
}

pub fn form_escape(ui: &Ui) -> bool {
    holds_escape(ui.ctx());
    let pressed = ui.input(|input| input.key_pressed(Key::Escape));
    if pressed {
        ui.ctx()
            .data_mut(|data| data.remove_temp::<u64>(Id::unique(FORM_OPEN)));
    }
    pressed
}

pub struct Chip<'a> {
    text: &'a str,
    ink: Option<Color32>,
    mono: bool,
    active: bool,
    small: bool,
}

impl<'a> Chip<'a> {
    pub fn new(text: &'a str) -> Self {
        Chip {
            text,
            ink: None,
            mono: false,
            active: false,
            small: false,
        }
    }

    pub fn ink(mut self, ink: Color32) -> Self {
        self.ink = Some(ink);
        self
    }

    pub fn mono(mut self, mono: bool) -> Self {
        self.mono = mono;
        self
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    fn font(&self, theme: &Theme) -> FontId {
        let size = if self.small {
            theme.text.chip_small
        } else {
            theme.text.chip
        };
        if self.mono {
            FontId::monospace(size)
        } else {
            font_regular(size)
        }
    }

    fn pad(&self, theme: &Theme) -> egui::Vec2 {
        let x = if self.small {
            theme.space.s6
        } else {
            theme.space.s8
        };
        vec2(x, theme.space.s2)
    }

    pub fn width(&self, ui: &Ui, theme: &Theme) -> f32 {
        text_width(ui, self.text, self.font(theme)) + self.pad(theme).x * 2.0
    }

    pub fn show(self, ui: &mut Ui, theme: &Theme) -> f32 {
        let c = theme.colors;
        let ink = self.ink.unwrap_or(c.text_2);
        let galley = ui
            .painter()
            .layout_no_wrap(self.text.to_owned(), self.font(theme), ink);
        let pad = self.pad(theme);
        let size = galley.size() + pad * 2.0;
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let (fill, stroke) = if self.active {
            (c.selected, Stroke::new(1.0, c.text_muted))
        } else {
            (c.seg_bg, Stroke::NONE)
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(theme.radii.r6),
            fill,
            stroke,
            StrokeKind::Inside,
        );
        ui.painter()
            .galley(rect.center() - galley.size() / 2.0, galley, ink);
        size.x
    }
}

pub fn chip(ui: &mut Ui, theme: &Theme, text: &str, ink: Color32) -> f32 {
    Chip::new(text).ink(ink).show(ui, theme)
}

pub fn chip_width(ui: &Ui, theme: &Theme, text: &str) -> f32 {
    Chip::new(text).width(ui, theme)
}

pub fn page_header(ui: &mut Ui, theme: &Theme, title: &str, summary: &str) {
    ui.label(
        RichText::new(super::parts::title(ui).unwrap_or(title))
            .font(font_semibold(theme.text.page_title))
            .color(theme.colors.text),
    );
    super::parts::row(ui, theme);
    ui.add_space(theme.space.s2);
    ui.label(
        RichText::new(summary)
            .font(font_regular(theme.text.base))
            .color(theme.colors.text_2),
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interaction {
    Rest,
    Hovered,
    Pressed,
}

pub fn interaction(response: &Response) -> Interaction {
    if response.is_pointer_button_down_on() {
        Interaction::Pressed
    } else if response.hovered() {
        Interaction::Hovered
    } else {
        Interaction::Rest
    }
}

pub fn radio(painter: &egui::Painter, theme: &Theme, center: egui::Pos2, on: bool) {
    let c = theme.colors;
    let ink = if on { c.accent } else { c.text_disabled };
    let radius = theme.sizes.radio / 2.0 - 0.75;
    painter.circle_stroke(center, radius, Stroke::new(1.5, ink));
    if on {
        painter.circle_filled(center, theme.sizes.radio_dot / 2.0, ink);
    }
}

pub fn state_fill(theme: &Theme, state: Option<Interaction>, rest: Color32) -> Color32 {
    match state {
        Some(Interaction::Pressed) => theme.colors.selected,
        Some(Interaction::Hovered) => theme.colors.hover,
        Some(Interaction::Rest) | None => rest,
    }
}

pub fn disabled_ink(theme: &Theme) -> Color32 {
    let c = theme.colors;
    c.text_disabled.lerp_to_gamma(c.text_muted, 0.5)
}

pub fn soft_fade(ui: &mut Ui, theme: &Theme) {
    ui.spacing_mut().scroll.fade = egui::style::ScrollFadeStyle {
        strength: 1.0,
        size: theme.sizes.row,
    };
}

pub fn columns(ui: &mut Ui, count: usize, gap: f32, mut add: impl FnMut(&mut Ui, usize)) {
    let count = count.max(1);
    let origin = ui.cursor().min;
    let total = ui.available_width();
    let width = (total - gap * (count - 1) as f32) / count as f32;
    let bottom = ui.max_rect().bottom().max(origin.y);
    let mut height: f32 = 0.0;
    for index in 0..count {
        let left = origin.x + index as f32 * (width + gap);
        let rect = Rect::from_min_max(pos2(left, origin.y), pos2(left + width, bottom));
        let mut column = ui.new_child(
            UiBuilder::new()
                .max_rect(rect)
                .id_salt(("kit.column", index))
                .layout(Layout::top_down(Align::LEFT)),
        );
        column.set_width(width);
        add(&mut column, index);
        height = height.max(column.min_rect().height());
    }
    ui.advance_cursor_after_rect(Rect::from_min_size(origin, vec2(total, height)));
}

pub fn section_font(theme: &Theme) -> FontId {
    font_semibold(theme.text.base)
}

pub fn group_font(theme: &Theme) -> FontId {
    font_medium(theme.text.meta)
}

pub fn section_title(ui: &mut Ui, theme: &Theme, text: &str) -> Response {
    ui.label(
        RichText::new(text)
            .font(section_font(theme))
            .color(theme.colors.text),
    )
}

pub fn group_label(ui: &mut Ui, theme: &Theme, text: &str) -> Response {
    ui.label(
        RichText::new(text)
            .font(group_font(theme))
            .color(theme.colors.text_muted),
    )
}

pub fn heading(ui: &mut Ui, theme: &Theme, text: &str) {
    end_row_group(ui);
    let label = ui.label(
        RichText::new(text)
            .font(font_semibold(theme.text.session_title))
            .color(theme.colors.text),
    );
    super::outline::note(ui, text, label.rect.top());
}

#[derive(Clone, Copy)]
struct RowGroup {
    pass: u64,
    layer: egui::LayerId,
    clip: Rect,
    shape: egui::layers::ShapeIdx,
    rect: Rect,
}

fn row_group_id() -> Id {
    Id::unique("kit_row_group")
}

pub fn end_row_group(ui: &Ui) {
    ui.ctx()
        .data_mut(|data| data.remove::<RowGroup>(row_group_id()));
}

fn open_row_group(ui: &mut Ui, at: Rect) -> (RowGroup, bool) {
    let pass = ui.ctx().cumulative_pass_nr();
    let layer = ui.layer_id();
    let clip = ui.clip_rect();
    let open = ui
        .ctx()
        .data(|data| data.get_temp::<RowGroup>(row_group_id()))
        .filter(|group| group.pass == pass && group.layer == layer && group.clip == clip);
    let group = open.unwrap_or_else(|| RowGroup {
        pass,
        layer,
        clip,
        shape: ui.painter().add(Shape::Noop),
        rect: Rect::from_min_size(at.min, vec2(at.width(), 0.0)),
    });
    (group, open.is_some())
}

fn extend_row_group(ui: &mut Ui, theme: &Theme, mut group: RowGroup, total: Rect) {
    group.rect = group.rect.union(total);
    let card = egui::epaint::RectShape::new(
        group.rect,
        CornerRadius::same(theme.radii.r10),
        theme.colors.card_bg(),
        Stroke::new(1.0, theme.colors.border),
        StrokeKind::Inside,
    );
    ui.painter().set(group.shape, Shape::Rect(card));
    ui.ctx()
        .data_mut(|data| data.insert_temp(row_group_id(), group));
}

pub fn note(ui: &mut Ui, theme: &Theme, text: &str) {
    muted_sized(ui, theme, text, theme.text.meta);
}

pub fn muted(ui: &mut Ui, theme: &Theme, text: &str) {
    muted_sized(ui, theme, text, theme.text.small);
}

pub fn muted_sized(ui: &mut Ui, theme: &Theme, text: &str, size: f32) {
    ui.label(
        RichText::new(text)
            .font(font_regular(size))
            .color(theme.colors.text_muted),
    );
}

pub fn body(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.label(
        RichText::new(text)
            .font(font_regular(theme.text.dense))
            .color(theme.colors.text),
    );
}

pub fn mono(ui: &mut Ui, theme: &Theme, text: &str, color: Color32) {
    ui.label(
        RichText::new(text)
            .font(FontId::monospace(theme.text.meta))
            .color(color),
    );
}

pub fn dot(ui: &mut Ui, theme: &Theme, color: Color32) {
    let size = theme.sizes.chip_dot;
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    ui.painter().circle_filled(rect.center(), size / 2.0, color);
}

pub fn card_frame(theme: &Theme, border: Option<Color32>) -> Frame {
    Frame::new()
        .fill(theme.colors.card_bg())
        .stroke(Stroke::new(1.0, border.unwrap_or(theme.colors.border)))
        .corner_radius(CornerRadius::same(theme.radii.r10))
}

pub fn card<R>(
    ui: &mut Ui,
    theme: &Theme,
    border: Option<Color32>,
    pad: i8,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let key = in_card_id();
    let outer = ui.ctx().data(|data| data.get_temp::<bool>(key));
    ui.ctx().data_mut(|data| data.insert_temp(key, true));
    let result = card_frame(theme, border)
        .inner_margin(Margin::same(pad))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner;
    ui.ctx().data_mut(|data| {
        if let Some(value) = outer {
            data.insert_temp(key, value);
        } else {
            data.remove::<bool>(key);
        }
    });
    result
}

fn in_card_id() -> Id {
    Id::unique("kit_in_card")
}

pub fn banner(ui: &mut Ui, theme: &Theme, text: &str, retry: Option<(&str, &str)>) -> bool {
    let mut clicked = false;
    card_frame(theme, None)
        .fill(theme.colors.surface)
        .inner_margin(Margin::same(theme.space.s10 as i8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let button = retry.map_or(0.0, |(_, label)| {
                    Btn::new("", label).natural_width(ui, theme) + theme.space.s8
                });
                ui.scope(|ui| {
                    ui.set_max_width((ui.available_width() - button).max(0.0));
                    ui.add(
                        egui::Label::new(
                            RichText::new(text)
                                .font(font_regular(theme.text.small))
                                .color(theme.colors.warn),
                        )
                        .wrap(),
                    );
                });
                if let Some((id, label)) = retry {
                    right_row(ui, theme, |ui| {
                        clicked = Btn::new(id, label).clicked(ui, theme);
                    });
                }
            });
        });
    clicked
}

pub fn row_line(ui: &mut Ui, theme: &Theme) {
    let rect = ui.available_rect_before_wrap();
    ui.painter().hline(
        rect.x_range(),
        rect.top(),
        Stroke::new(1.0, theme.colors.border),
    );
}

pub fn right<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.with_layout(Layout::right_to_left(Align::Center), add)
        .inner
}

pub fn right_row(ui: &mut Ui, theme: &Theme, add: impl FnOnce(&mut Ui)) {
    let size = vec2(ui.available_width(), theme.sizes.button);
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), add);
}

pub fn row(
    ui: &mut Ui,
    theme: &Theme,
    right_width: f32,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) {
    row_min(ui, theme, theme.sizes.button, right_width, left, right);
}

fn row_min(
    ui: &mut Ui,
    theme: &Theme,
    min_height: f32,
    right_width: f32,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) {
    let pad_y = theme.space.s10;
    let nested = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(in_card_id()))
        .unwrap_or(false);
    let pad_x = if nested { 0.0 } else { theme.space.s14 };
    let outer = ui.available_rect_before_wrap();
    let full = Rect::from_min_max(
        pos2(outer.left() + pad_x, outer.top()),
        pos2(outer.right() - pad_x, outer.bottom()),
    );
    let grouped = if nested {
        None
    } else {
        Some(open_row_group(ui, outer))
    };
    let gap = theme.space.s12;
    let left_key = ui.next_auto_id().with("row.left");
    let known_left = ui.ctx().data(|data| data.get_temp::<f32>(left_key));
    let centred = known_left.map_or(0.0, |left| ((min_height - left) / 2.0).max(0.0));
    let left_rect = Rect::from_min_max(
        pos2(full.left(), full.top() + pad_y + centred),
        pos2(
            (full.right() - right_width - gap).max(full.left() + theme.space.s22 * 2.0),
            full.bottom(),
        ),
    );
    let mut left_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(left_rect)
            .layout(Layout::top_down(Align::LEFT)),
    );
    left(&mut left_ui);
    let left_height = left_ui.min_rect().height();
    if known_left != Some(left_height) {
        ui.ctx()
            .data_mut(|data| data.insert_temp(left_key, left_height));
        ui.ctx().request_repaint();
    }
    let height = left_height.max(min_height);
    let right_rect = Rect::from_min_size(
        pos2(full.right() - right_width, full.top() + pad_y),
        vec2(right_width, height),
    );
    let mut right_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(right_rect)
            .layout(Layout::right_to_left(Align::Center)),
    );
    right(&mut right_ui);
    let total = Rect::from_min_size(outer.min, vec2(outer.width(), height + pad_y * 2.0));
    match grouped {
        Some((group, continued)) => {
            extend_row_group(ui, theme, group, total);
            if continued {
                ui.painter().hline(
                    total.left() + 1.0..=total.right() - 1.0,
                    total.top() + 0.5,
                    Stroke::new(1.0, theme.colors.border),
                );
            }
        }
        None => {
            ui.painter().hline(
                total.x_range(),
                total.bottom() - 0.5,
                Stroke::new(1.0, theme.colors.border),
            );
        }
    }
    ui.advance_cursor_after_rect(total);
}

pub fn title_desc(ui: &mut Ui, theme: &Theme, title: &str, description: &str) {
    ui.label(
        RichText::new(title)
            .font(font_regular(theme.text.dense))
            .color(theme.colors.text),
    );
    if !description.is_empty() {
        ui.label(
            RichText::new(description)
                .font(font_regular(theme.text.meta))
                .color(theme.colors.text_muted),
        );
    }
}

pub fn form_row(ui: &mut Ui, theme: &Theme, label_w: f32, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        ui.spacing_mut().item_spacing.x = theme.space.s12;
        let cell = vec2(label_w, theme.sizes.button);
        ui.allocate_ui_with_layout(cell, Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(label_w);
            ui.add_space(theme.space.s6);
            ui.label(
                RichText::new(label)
                    .font(font_regular(theme.text.dense))
                    .color(theme.colors.text),
            );
        });
        add(ui);
    });
}

pub fn text_width(ui: &Ui, text: &str, font: FontId) -> f32 {
    crate::theme::text_width(ui.painter(), text, font)
}

pub fn elided(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(width.max(0.0));
    ui.painter().layout_job(job)
}

pub fn split(rect: Rect, fr: &[f32], tail: f32, gap: f32) -> Vec<Rect> {
    let count = fr.len() + usize::from(tail > 0.0);
    let gaps = gap * count.saturating_sub(1) as f32;
    let flexible = (rect.width() - gaps - tail).max(0.0);
    let total: f32 = fr.iter().sum();
    let mut x = rect.left();
    let mut out = Vec::with_capacity(count);
    for share in fr {
        let width = flexible * share / total.max(f32::EPSILON);
        out.push(Rect::from_min_size(
            pos2(x, rect.top()),
            vec2(width, rect.height()),
        ));
        x += width + gap;
    }
    if tail > 0.0 {
        out.push(Rect::from_min_max(pos2(x, rect.top()), rect.right_bottom()));
    }
    out
}

pub fn cell(ui: &Ui, rect: Rect, text: &str, font: FontId, color: Color32) {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap.max_width = rect.width();
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    let pos = pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(pos, galley, color);
}

pub fn header_row(ui: &mut Ui, theme: &Theme, fr: &[f32], tail: f32, labels: &[&str]) {
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme.sizes.button),
        Sense::hover(),
    );
    for (cell_rect, label) in split(rect, fr, tail, theme.space.s10)
        .into_iter()
        .zip(labels)
    {
        cell(
            ui,
            cell_rect,
            label,
            font_regular(theme.text.micro),
            theme.colors.text_muted,
        );
    }
}

pub fn rows(
    ui: &mut Ui,
    theme: &Theme,
    count: usize,
    row_height: f32,
    mut draw: impl FnMut(&mut Ui, usize, Rect),
) {
    let width = ui.available_width();
    let top = ui.cursor().top();
    let clip = ui.clip_rect();
    let first = (((clip.top() - top) / row_height).floor().max(0.0) as usize).min(count);
    let last = (((clip.bottom() - top) / row_height).ceil().max(0.0) as usize).min(count);
    let (all, _) = ui.allocate_exact_size(vec2(width, row_height * count as f32), Sense::hover());
    for index in first..last {
        let rect = Rect::from_min_size(
            pos2(all.left(), all.top() + row_height * index as f32),
            vec2(width, row_height),
        );
        ui.painter().hline(
            rect.x_range(),
            rect.top(),
            Stroke::new(1.0, theme.colors.border),
        );
        draw(ui, index, rect);
    }
}

pub fn virtual_row(
    ui: &mut Ui,
    heights: &mut HashMap<String, f32>,
    key: &str,
    draw: impl FnOnce(&mut Ui),
) {
    let top = ui.cursor().top();
    let width = ui.available_width();
    if let Some(&height) = heights.get(key) {
        let rect = Rect::from_min_size(pos2(ui.cursor().left(), top), vec2(width, height));
        if !ui.is_rect_visible(rect) {
            ui.add_space(height);
            return;
        }
    }
    draw(ui);
    heights.insert(key.to_owned(), ui.cursor().top() - top);
}

pub fn in_cell<R>(
    ui: &mut Ui,
    rect: Rect,
    salt: impl std::hash::Hash + std::fmt::Debug,
    layout: Layout,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    ui.scope_builder(
        UiBuilder::new().max_rect(rect).id_salt(salt).layout(layout),
        add,
    )
    .inner
}

pub fn cell_wrapped(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(font_regular(theme.text.small))
                .color(theme.colors.text_2),
        )
        .truncate(),
    );
}

pub fn thousands(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

pub fn tokens_text(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.2} M", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{} k", count / 1_000)
    } else {
        count.to_string()
    }
}

pub fn bytes_text(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{} MB", bytes.div_ceil(MB))
    } else if bytes >= KB {
        format!("{} KB", bytes.div_ceil(KB))
    } else {
        format!("{bytes} B")
    }
}

pub fn revisited(ui: &Ui, seen: &mut u64) -> bool {
    let pass = ui.ctx().cumulative_pass_nr();
    let gone = pass.saturating_sub(*seen) > 3;
    *seen = pass;
    gone
}
