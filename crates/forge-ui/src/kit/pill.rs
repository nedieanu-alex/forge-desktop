use egui::{Align2, CornerRadius, Pos2, Response, Sense, Ui, pos2, vec2};

use super::dot::StateDot;
use crate::settings::kit::text_width;
use crate::theme::{Theme, font_regular};

pub struct Pill<'a> {
    text: &'a str,
    dot: Option<StateDot>,
}

impl<'a> Pill<'a> {
    pub fn new(text: &'a str) -> Self {
        Pill { text, dot: None }
    }

    pub fn dot(mut self, dot: StateDot) -> Self {
        self.dot = Some(dot);
        self
    }

    pub fn width(&self, ui: &Ui, theme: &Theme) -> f32 {
        let font = font_regular(theme.text.dense);
        let dot = self
            .dot
            .map_or(0.0, |_| StateDot::size(theme) + theme.space.s6 + 1.0);
        theme.space.s10 * 2.0 + dot + text_width(ui, self.text, font)
    }

    pub fn show(self, ui: &mut Ui, theme: &Theme) -> Response {
        let c = theme.colors;
        let width = self.width(ui, theme);
        let (rect, response) =
            ui.allocate_exact_size(vec2(width, theme.sizes.pill), Sense::hover());
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r14), c.panel);
        let mut x = rect.left() + theme.space.s10;
        if let Some(dot) = self.dot {
            let at: Pos2 = pos2(x + StateDot::size(theme) / 2.0, rect.center().y);
            dot.paint(ui.painter(), at, theme);
            x += StateDot::size(theme) + theme.space.s6 + 1.0;
        }
        ui.painter().text(
            pos2(x, rect.center().y),
            Align2::LEFT_CENTER,
            self.text,
            font_regular(theme.text.dense),
            c.text_2,
        );
        response
    }
}
