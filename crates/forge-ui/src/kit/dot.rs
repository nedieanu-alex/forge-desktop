use egui::{Color32, Painter, Pos2, Response, Sense, Stroke, Ui, vec2};

use crate::theme::Theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateDot {
    Running,
    Waiting,
    Failed,
    Idle,
    Done,
}

impl StateDot {
    pub fn label(self) -> &'static str {
        match self {
            StateDot::Running => "running",
            StateDot::Waiting => "waiting, or needs you",
            StateDot::Failed => "failed",
            StateDot::Idle => "idle",
            StateDot::Done => "done",
        }
    }

    pub fn size(theme: &Theme) -> f32 {
        theme.sizes.chip_dot_large
    }

    pub fn ink(self, theme: &Theme) -> Color32 {
        let c = theme.colors;
        match self {
            StateDot::Running => c.ok,
            StateDot::Waiting => c.warn,
            StateDot::Failed => c.error,
            StateDot::Idle | StateDot::Done => c.text_disabled,
        }
    }

    pub fn paint(self, painter: &Painter, center: Pos2, theme: &Theme) {
        let side = Self::size(theme);
        let ring = |width: f32| (side - width) / 2.0;
        match self {
            StateDot::Running | StateDot::Failed => {
                painter.circle_filled(center, side / 2.0, self.ink(theme));
            }
            StateDot::Waiting => {
                painter.circle_stroke(center, ring(2.0), Stroke::new(2.0, self.ink(theme)));
            }
            StateDot::Idle | StateDot::Done => {
                painter.circle_stroke(center, ring(1.5), Stroke::new(1.5, self.ink(theme)));
            }
        }
    }

    pub fn show(self, ui: &mut Ui, theme: &Theme) -> Response {
        let side = Self::size(theme);
        let (rect, response) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
        self.paint(ui.painter(), rect.center(), theme);
        response
    }
}
