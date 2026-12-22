use egui::{Align2, CornerRadius, Id, LayerId, Pos2, Rect, Sense, Ui, pos2, vec2};

use super::Page;
use crate::drive::AgentControl;
use crate::theme::{Theme, font_medium, font_regular};

pub const TITLE: &str = "On this page";
pub const GAP: f32 = 48.0;
const WIDTH: f32 = 200.0;
pub const SPACE: f32 = GAP + WIDTH;
const COLLECTING: &str = "forge.settings.outline";

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub title: String,
    pub top: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Outline {
    pub sections: Vec<Section>,
    page: Option<Page>,
    jump: Option<f32>,
    picked: Option<(usize, Option<f32>)>,
}

#[derive(Clone)]
struct Collector {
    layer: LayerId,
    found: Vec<Section>,
}

pub(super) fn begin(ui: &Ui) {
    let collector = Collector {
        layer: ui.layer_id(),
        found: Vec::new(),
    };
    ui.ctx()
        .data_mut(|data| data.insert_temp(Id::unique(COLLECTING), collector));
}

pub(super) fn note(ui: &Ui, title: &str, top: f32) {
    let layer = ui.layer_id();
    ui.ctx().data_mut(|data| {
        if let Some(mut collector) = data.get_temp::<Collector>(Id::unique(COLLECTING))
            && collector.layer == layer
        {
            collector.found.push(Section {
                title: title.to_owned(),
                top,
            });
            data.insert_temp(Id::unique(COLLECTING), collector);
        }
    });
}

pub(super) fn take(ui: &Ui, content_top: f32) -> Vec<Section> {
    let collector = ui.ctx().data_mut(|data| {
        let found = data.get_temp::<Collector>(Id::unique(COLLECTING));
        data.remove::<Collector>(Id::unique(COLLECTING));
        found
    });
    collector
        .into_iter()
        .flat_map(|collector| collector.found)
        .map(|section| Section {
            top: section.top - content_top,
            ..section
        })
        .collect()
}

fn reading(sections: &[Section], offset: f32, slack: f32) -> usize {
    let passed = sections
        .iter()
        .rposition(|section| section.top <= offset + slack)
        .unwrap_or(0);
    let top = sections.get(passed).map_or(0.0, |section| section.top);
    sections
        .iter()
        .position(|section| (section.top - top).abs() < 1.0)
        .unwrap_or(0)
}

impl Outline {
    pub(super) fn jump_for(&mut self, page: Page) -> Option<f32> {
        if self.page != Some(page) {
            self.page = Some(page);
            self.jump = None;
            self.picked = None;
        }
        self.jump.take()
    }

    pub(super) fn show(&mut self, ui: &mut Ui, theme: &Theme, at: Pos2, offset: f32, limit: f32) {
        if self.sections.len() < 2 {
            return;
        }
        let c = theme.colors;
        match &mut self.picked {
            Some((_, landed @ None)) => *landed = Some(offset),
            Some((_, Some(landed))) if (*landed - offset).abs() > 0.5 => self.picked = None,
            _ => {}
        }
        let slack = theme.space.s22 * 2.0;
        let active = self.picked.map_or_else(
            || reading(&self.sections, offset, slack),
            |(index, _)| index,
        );
        let top = at.y + theme.space.s22 * 5.0;
        ui.painter().text(
            pos2(at.x + theme.space.s10, top),
            Align2::LEFT_CENTER,
            TITLE,
            font_regular(theme.text.small),
            c.text_muted,
        );
        let row_h = theme.sizes.button;
        for (index, section) in self.sections.iter().enumerate() {
            let row = Rect::from_min_size(
                pos2(at.x, top + theme.space.s14 + row_h * index as f32),
                vec2(WIDTH, row_h - theme.space.s2),
            );
            let response = ui.interact(row, ui.scope_id().with(("outline", index)), Sense::click());
            let on = index == active;
            let id = format!("settings.outline:{index}");
            AgentControl::tab(id, section.title.as_str())
                .selected(on)
                .attach(ui, &response);
            let fill = if on || response.is_pointer_button_down_on() {
                c.selected
            } else if response.hovered() {
                c.hover
            } else {
                egui::Color32::TRANSPARENT
            };
            ui.painter()
                .rect_filled(row, CornerRadius::same(theme.radii.r7), fill);
            let (font, ink) = if on {
                (font_medium(theme.text.button), c.text)
            } else {
                (font_regular(theme.text.button), c.text_2)
            };
            crate::elide::paint_left(
                ui.painter(),
                pos2(row.left() + theme.space.s10, row.center().y),
                &section.title,
                font,
                ink,
                WIDTH - theme.space.s10 * 2.0,
            );
            if response.clicked() {
                let target = (section.top - theme.space.s22).clamp(0.0, limit.max(0.0));
                self.jump = Some(target);
                self.picked = Some((index, None));
                ui.ctx().request_repaint();
            }
        }
    }
}
