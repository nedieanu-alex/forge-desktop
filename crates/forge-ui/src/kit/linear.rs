use egui::epaint::{Mesh, Shape, Vertex};
use egui::layers::ShapeIdx;
use egui::{Color32, Context, TextureId, pos2};

fn to_linear(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn to_gamma(channel: f32) -> f32 {
    if channel <= 0.003_130_8 {
        channel * 12.92
    } else {
        1.055 * channel.powf(1.0 / 2.4) - 0.055
    }
}

pub fn for_linear_blend(color: Color32) -> Color32 {
    let alpha = color.a();
    if alpha == 0 || alpha == 255 {
        return color;
    }
    let coverage = f32::from(alpha) / 255.0;
    let encode = |channel: u8| {
        let straight = (f32::from(channel) / f32::from(alpha)).min(1.0);
        let weighted = to_linear(straight) * coverage;
        (to_gamma(weighted) * 255.0).round().clamp(0.0, 255.0) as u8
    };
    crate::theme::premultiplied(
        encode(color.r()),
        encode(color.g()),
        encode(color.b()),
        alpha,
    )
}

const STEPS: usize = 8;

fn lerp_colour(from: Color32, to: Color32, t: f32) -> Color32 {
    let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
    crate::theme::premultiplied(
        mix(from.r(), to.r()),
        mix(from.g(), to.g()),
        mix(from.b(), to.b()),
        mix(from.a(), to.a()),
    )
}

fn gradient_quad(mesh: &Mesh) -> Option<Mesh> {
    let [lt, rt, lb, rb] = mesh.vertices.as_slice() else {
        return None;
    };
    if mesh.indices != [0, 1, 2, 2, 1, 3] || mesh.texture_id != TextureId::default() {
        return None;
    }
    let vertical = lt.color == rt.color && lb.color == rb.color;
    let horizontal = lt.color == lb.color && rt.color == rb.color;
    if vertical == horizontal {
        return None;
    }
    let mut out = Mesh::default();
    for step in 0..=STEPS {
        let t = step as f32 / STEPS as f32;
        let (a, b, from, to) = if vertical {
            (lt.pos, rt.pos, lt.color, lb.color)
        } else {
            (lt.pos, lb.pos, lt.color, rt.color)
        };
        let colour = for_linear_blend(lerp_colour(from, to, t));
        let (near, far) = if vertical {
            let y = lt.pos.y + (lb.pos.y - lt.pos.y) * t;
            (pos2(a.x, y), pos2(b.x, y))
        } else {
            let x = lt.pos.x + (rt.pos.x - lt.pos.x) * t;
            (pos2(x, a.y), pos2(x, b.y))
        };
        out.vertices.push(Vertex::untextured(near, colour));
        out.vertices.push(Vertex::untextured(far, colour));
        if step > 0 {
            let i = (step * 2) as u32;
            out.indices.extend([i - 2, i - 1, i, i, i - 1, i + 1]);
        }
    }
    Some(out)
}

fn fix(shape: &mut Shape) {
    match shape {
        Shape::Vec(shapes) => shapes.iter_mut().for_each(fix),
        Shape::Mesh(mesh) => {
            if let Some(split) = gradient_quad(mesh)
                && mesh.vertices.iter().any(|vertex| vertex.color.a() != 255)
            {
                *shape = Shape::mesh(split);
            }
        }
        _ => {}
    }
}

pub fn linear_gradients(ctx: &Context) {
    let layers: Vec<_> = ctx.memory(|memory| memory.layer_ids().collect());
    ctx.graphics_mut(|graphics| {
        for layer in layers {
            if let Some(list) = graphics.get_mut(layer) {
                let count = list.all_entries().len();
                for index in 0..count {
                    list.mutate_shape(ShapeIdx(index), |clipped| fix(&mut clipped.shape));
                }
            }
        }
    });
}
