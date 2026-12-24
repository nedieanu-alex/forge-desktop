use egui::{Context, Id, Rect, Ui, vec2};
use forge_core::SessionId;

use crate::theme::Theme;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub block: Rect,
    pub frame: Rect,
}

fn reserve_id(kind: &str, session: SessionId) -> Id {
    Id::NULL.with(("forge.composer.reserve", kind, session.0))
}

fn placed_id(kind: &str) -> Id {
    Id::NULL.with(("forge.composer.placed", kind))
}

fn covered_id() -> Id {
    Id::NULL.with("forge.composer.covered")
}

pub fn cover(ctx: &Context, block: Rect) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|data| {
        let (at, blocks) = data.get_temp_mut_or_default::<(u64, Vec<Rect>)>(covered_id());
        if *at != pass {
            *at = pass;
            blocks.clear();
        }
        blocks.push(block);
    });
}

pub fn covered(ctx: &Context) -> Vec<Rect> {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|data| data.get_temp::<(u64, Vec<Rect>)>(covered_id()))
        .filter(|(at, _)| *at == pass)
        .map(|(_, blocks)| blocks)
        .unwrap_or_default()
}

pub const BASE_ESTIMATE: f32 = 144.4;

pub fn side_pad(theme: &Theme) -> f32 {
    theme.space.s12
}

pub fn bottom_pad(theme: &Theme) -> f32 {
    theme.space.s12
}

pub fn inset(theme: &Theme, rect: Rect) -> Rect {
    rect.shrink2(vec2(side_pad(theme), 0.0))
}

#[derive(Clone, Copy, Debug)]
pub struct Reserve {
    pub height: f32,
    estimate: f32,
}

pub fn reserve(ctx: &Context, kind: &str, session: SessionId, estimate: f32) -> Reserve {
    let height = ctx
        .data(|data| data.get_temp::<(f32, f32)>(reserve_id(kind, session)))
        .map_or(estimate, |(used, then)| (used + estimate - then).max(0.0));
    Reserve { height, estimate }
}

pub fn settle(
    ctx: &Context,
    theme: &Theme,
    kind: &str,
    session: SessionId,
    drawn: &Ui,
    top: f32,
    reserved: Reserve,
) {
    cover(ctx, drawn.min_rect());
    let used = (drawn.min_rect().bottom() - top).max(0.0) + bottom_pad(theme);
    if (used - reserved.height).abs() > 0.5 {
        ctx.data_mut(|data| {
            data.insert_temp(reserve_id(kind, session), (used, reserved.estimate));
        });
        ctx.request_repaint();
    }
}

pub fn record(ctx: &Context, kind: &str, block: Rect, frame: Option<Rect>) {
    if let Some(frame) = frame {
        ctx.data_mut(|data| data.insert_temp(placed_id(kind), Placed { block, frame }));
    }
}

pub fn placed(ctx: &Context, kind: &str) -> Option<Placed> {
    ctx.data(|data| data.get_temp::<Placed>(placed_id(kind)))
}
