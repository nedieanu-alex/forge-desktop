use egui::epaint::Mesh;
use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Ui, UiBuilder, pos2, vec2};

use crate::theme::Theme;

const CORNER_STEPS: usize = 12;

pub fn gap(theme: &Theme) -> f32 {
    theme.sizes.panel_gap
}

pub struct Block<'a> {
    theme: &'a Theme,
    fill: Option<Color32>,
    pad: Option<f32>,
    salt: Option<&'static str>,
}

impl<'a> Block<'a> {
    pub fn new(theme: &'a Theme) -> Self {
        Block {
            theme,
            fill: None,
            pad: None,
            salt: None,
        }
    }

    pub fn fill(mut self, fill: Color32) -> Self {
        self.fill = Some(fill);
        self
    }

    pub fn salt(mut self, salt: &'static str) -> Self {
        self.salt = Some(salt);
        self
    }

    pub fn pad(mut self, pad: f32) -> Self {
        self.pad = Some(pad);
        self
    }

    pub fn show<R>(self, ui: &mut Ui, rect: Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
        let theme = self.theme;
        let radius = f32::from(theme.radii.r12);
        let pad = self.pad.unwrap_or(theme.sizes.panel_pad);
        let fill = self.fill.unwrap_or(theme.colors.panel);
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r12), fill);
        let mut builder = UiBuilder::new()
            .max_rect(rect.shrink(pad))
            .ui_stack_info(egui::UiStackInfo::default().with_frame(egui::Frame::new().fill(fill)));
        if let Some(salt) = self.salt {
            builder = builder.id_salt(salt);
        }
        let mut child = ui.new_child(builder);
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        let result = add(&mut child);
        round_corners(ui.painter(), rect, radius, theme.colors.bg);
        result
    }
}

pub fn round_corners(painter: &Painter, rect: Rect, radius: f32, window: Color32) {
    let corners = [
        (
            rect.left_top(),
            pos2(rect.left() + radius, rect.top() + radius),
            2.0,
        ),
        (
            rect.right_top(),
            pos2(rect.right() - radius, rect.top() + radius),
            3.0,
        ),
        (
            rect.right_bottom(),
            pos2(rect.right() - radius, rect.bottom() - radius),
            0.0,
        ),
        (
            rect.left_bottom(),
            pos2(rect.left() + radius, rect.bottom() - radius),
            1.0,
        ),
    ];
    for (corner, centre, quarter) in corners {
        painter.add(Shape::mesh(corner_mask(
            corner, centre, radius, quarter, window,
        )));
    }
}

fn corner_mask(corner: Pos2, centre: Pos2, radius: f32, quarter: f32, color: Color32) -> Mesh {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(corner, color);
    let start = quarter * std::f32::consts::FRAC_PI_2;
    for step in 0..=CORNER_STEPS {
        let angle = start + std::f32::consts::FRAC_PI_2 * step as f32 / CORNER_STEPS as f32;
        let offset = vec2(angle.cos(), angle.sin()) * radius;
        mesh.colored_vertex(centre + offset, color);
    }
    for step in 0..CORNER_STEPS as u32 {
        mesh.add_triangle(0, step + 1, step + 2);
    }
    mesh
}
