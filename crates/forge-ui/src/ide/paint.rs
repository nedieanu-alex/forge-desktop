//! Small geometric icons for IDE controls whose glyphs are outside the shipped fonts.

use egui::{Color32, Pos2, Rect, Shape, Stroke, Ui, vec2};

fn point(rect: Rect, x: f32, y: f32) -> Pos2 {
    Pos2::new(
        rect.left() + rect.width() * x,
        rect.top() + rect.height() * y,
    )
}

fn polyline(ui: &Ui, rect: Rect, points: &[(f32, f32)], color: Color32, width: f32) {
    let pts: Vec<Pos2> = points.iter().map(|(x, y)| point(rect, *x, *y)).collect();
    ui.painter()
        .add(Shape::line(pts, Stroke::new(width, color)));
}

pub fn branch(ui: &Ui, rect: Rect, color: Color32) {
    for (x, y) in [(0.25, 0.18), (0.25, 0.82), (0.75, 0.28)] {
        ui.painter().circle_stroke(
            point(rect, x, y),
            rect.width() * 0.13,
            Stroke::new(1.2, color),
        );
    }
    polyline(ui, rect, &[(0.25, 0.31), (0.25, 0.69)], color, 1.2);
    polyline(ui, rect, &[(0.34, 0.73), (0.65, 0.36)], color, 1.2);
}

/// A circular arrow. `clockwise` is used for refresh; counter-clockwise reads as undo/discard.
pub fn circular_arrow(ui: &Ui, rect: Rect, color: Color32, clockwise: bool) {
    let center = rect.center();
    let radius = rect.width().min(rect.height()) * 0.31;
    let start = -2.25_f32;
    let sweep = 4.65_f32 * if clockwise { 1.0 } else { -1.0 };
    let steps = 22;
    let mut points = Vec::with_capacity(steps + 1);
    for step in 0..=steps {
        let angle = start + sweep * step as f32 / steps as f32;
        points.push(center + vec2(angle.cos(), angle.sin()) * radius);
    }
    ui.painter()
        .add(Shape::line(points.clone(), Stroke::new(1.35, color)));
    if let (Some(end), Some(before_end)) = (
        points.last().copied(),
        points.get(points.len().saturating_sub(2)).copied(),
    ) {
        let tangent = (end - before_end).normalized();
        let normal = vec2(-tangent.y, tangent.x);
        let head = 3.4;
        ui.painter().line_segment(
            [end, end - tangent * head + normal * head * 0.55],
            Stroke::new(1.35, color),
        );
        ui.painter().line_segment(
            [end, end - tangent * head - normal * head * 0.55],
            Stroke::new(1.35, color),
        );
    }
}

pub fn expansion_triangle(ui: &Ui, center: Pos2, expanded: bool, size: f32, color: Color32) {
    let w = size;
    let h = size;
    let points = if expanded {
        vec![
            center + vec2(-w / 2.0, -h / 2.0 + 1.0),
            center + vec2(w / 2.0, -h / 2.0 + 1.0),
            center + vec2(0.0, h / 2.0),
        ]
    } else {
        vec![
            center + vec2(-w / 2.0 + 1.0, -h / 2.0),
            center + vec2(-w / 2.0 + 1.0, h / 2.0),
            center + vec2(w / 2.0, 0.0),
        ]
    };
    ui.painter()
        .add(Shape::convex_polygon(points, color, Stroke::NONE));
}
