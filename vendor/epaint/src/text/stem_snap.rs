//! Forge patch: put the upright strokes of small text on whole pixels.
//!
//! A stroke about 1.2 px wide looks sharp when one of its sides lies on a pixel edge (one full
//! column and a faint one) and soft when it lies across two columns. Each stroke moves to the
//! nearest sharp place, less than half a pixel away; the rest of the outline follows in
//! proportion. Advances do not change, so the text layout stays the same.

use core::sync::atomic::{AtomicBool, Ordering};

use vello_cpu::kurbo::{BezPath, PathEl, Point, Shape as _, flatten};

static ON: AtomicBool = AtomicBool::new(false);

/// Largest glyph size that is snapped, in physical pixels per em. Larger strokes are wide enough.
const MAX_SIZE: f32 = 24.0;

/// From this many pixels per point on, strokes are wide enough without snapping.
const DENSE: f32 = 1.75;

/// Widest stroke that is snapped, in physical pixels.
const MAX_STROKE: f64 = 2.6;

/// How far the side of a stroke may bend and still count as straight, in physical pixels.
const BEND: f64 = 0.25;

/// A side without a straight piece of this share of its height belongs to a bowl (o, e, c).
const STRAIGHT: f64 = 0.45;

/// Farthest move of a bowl: it stays soft anyway, and a longer move makes uneven gaps.
const MAX_ROUND_MOVE: f64 = 0.2;

/// Smallest share of a narrow gap between two strokes that is left after both have moved.
const GAP_SHARE: f64 = 0.65;

/// A gap this wide, in physical pixels, stays visible whatever share of it is left.
const OPEN_GAP: f64 = 0.6;

/// Choose whether glyph outlines are snapped from now on.
///
/// Call it before the first frame: glyphs that are already in the atlas are not redrawn.
pub fn set_stem_snapping(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

pub fn stem_snapping() -> bool {
    ON.load(Ordering::Relaxed)
}

pub(crate) fn applies(size_px: f32, pixels_per_point: f32) -> bool {
    stem_snapping() && size_px <= MAX_SIZE && pixels_per_point < DENSE
}

#[derive(Clone, Copy)]
struct Side {
    x: f64,
    top: f64,
    bottom: f64,
    left: bool,
    round: bool,
}

#[derive(Clone, Copy)]
struct Anchor {
    from: f64,
    to: f64,
}

/// Move the strokes of `path` (y down, in physical pixels) to sharp places.
pub(crate) fn snap(path: &BezPath, size_px: f32) -> BezPath {
    let anchors = anchors(&sides(path, f64::from(size_px) * 0.16));
    if anchors.is_empty() {
        return path.clone();
    }
    let map = |p: Point| Point::new(remap(p.x, &anchors), p.y);
    path.elements()
        .iter()
        .map(|el| match *el {
            PathEl::MoveTo(p) => PathEl::MoveTo(map(p)),
            PathEl::LineTo(p) => PathEl::LineTo(map(p)),
            PathEl::QuadTo(a, p) => PathEl::QuadTo(map(a), map(p)),
            PathEl::CurveTo(a, b, p) => PathEl::CurveTo(map(a), map(b), map(p)),
            PathEl::ClosePath => PathEl::ClosePath,
        })
        .collect()
}

fn sides(path: &BezPath, min_height: f64) -> Vec<Side> {
    let mut contours: Vec<Vec<Point>> = Vec::new();
    flatten(path, 0.02, |el| match el {
        PathEl::MoveTo(p) => contours.push(vec![p]),
        PathEl::LineTo(p) => {
            if let Some(points) = contours.last_mut()
                && points.last() != Some(&p)
            {
                points.push(p);
            }
        }
        _ => {}
    });
    let outer_goes_up_left = path.area() > 0.0;
    let mut out = Vec::new();
    for mut points in contours {
        if points.len() < 3 {
            continue;
        }
        let lowest = (0..points.len())
            .max_by(|&a, &b| points[a].y.total_cmp(&points[b].y))
            .unwrap_or(0);
        points.rotate_left(lowest);
        points.push(points[0]);
        let mut i = 0;
        while i + 1 < points.len() {
            let down = points[i + 1].y > points[i].y;
            let (mut lo, mut hi) = (points[i].x, points[i].x);
            let mut j = i;
            while j + 1 < points.len() {
                let next = points[j + 1];
                let turns = if down {
                    next.y < points[j].y - 1e-4
                } else {
                    next.y > points[j].y + 1e-4
                };
                if turns || hi.max(next.x) - lo.min(next.x) > BEND {
                    break;
                }
                (lo, hi) = (lo.min(next.x), hi.max(next.x));
                j += 1;
            }
            let (a, b) = (points[i].y, points[j].y);
            if (b - a).abs() >= min_height {
                let left = down != outer_goes_up_left;
                out.push(Side {
                    x: x_at(&points[i..=j], (a + b) / 2.0),
                    top: a.min(b),
                    bottom: a.max(b),
                    left,
                    round: straight(&points[i..=j]) < STRAIGHT * (b - a).abs(),
                });
            }
            i = j.max(i + 1);
        }
    }
    out
}

/// Height of the longest straight piece of a side.
fn straight(run: &[Point]) -> f64 {
    run.windows(2)
        .map(|pair| (pair[1].y - pair[0].y).abs())
        .fold(0.0, f64::max)
}

/// Where a side crosses `y`: for a round side this is its outermost or innermost place.
fn x_at(run: &[Point], y: f64) -> f64 {
    for pair in run.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if (a.y.min(b.y)..=a.y.max(b.y)).contains(&y) && a.y != b.y {
            return a.x + (b.x - a.x) * (y - a.y) / (b.y - a.y);
        }
    }
    run[0].x
}

fn anchors(sides: &[Side]) -> Vec<Anchor> {
    let mut lefts: Vec<&Side> = sides.iter().filter(|side| side.left).collect();
    lefts.sort_by(|a, b| a.x.total_cmp(&b.x));
    let mut out: Vec<Anchor> = Vec::new();
    for left in lefts {
        let right = sides
            .iter()
            .filter(|side| !side.left)
            .filter(|side| (0.3..=MAX_STROKE).contains(&(side.x - left.x)))
            .filter(|side| {
                let shared = side.bottom.min(left.bottom) - side.top.max(left.top);
                let shorter = (side.bottom - side.top).min(left.bottom - left.top);
                shared >= 0.4 * shorter
            })
            .min_by(|a, b| a.x.total_cmp(&b.x));
        let Some(right) = right else { continue };
        if out.last().is_some_and(|last| left.x < last.from + 0.5) {
            continue;
        }
        let mut shift = shift(left.x, right.x);
        if left.round && right.round {
            shift = shift.clamp(-MAX_ROUND_MOVE, MAX_ROUND_MOVE);
        }
        if let Some(last) = out.last() {
            let gap = (GAP_SHARE * (left.x - last.from)).min(OPEN_GAP);
            let least = last.to + gap - left.x;
            if shift < least {
                shift = [left.x, right.x]
                    .map(|x| x.round() - x)
                    .into_iter()
                    .filter(|other| *other >= least && !left.round)
                    .min_by(|a, b| a.abs().total_cmp(&b.abs()))
                    .unwrap_or(least);
            }
        }
        out.push(Anchor {
            from: left.x,
            to: left.x + shift,
        });
        out.push(Anchor {
            from: right.x,
            to: right.x + shift,
        });
    }
    out
}

/// The smallest move that leaves the stroke with at most one soft side.
fn shift(left: f64, right: f64) -> f64 {
    let whole = (right - left).floor();
    if whole < 1.0 && left.floor() == (right - 1e-6).floor() {
        return 0.0;
    }
    let to_left_edge = left.round() - left;
    let to_right_edge = right.round() - right;
    if to_left_edge.abs() <= to_right_edge.abs() {
        to_left_edge
    } else {
        to_right_edge
    }
}

fn remap(x: f64, anchors: &[Anchor]) -> f64 {
    let (Some(first), Some(last)) = (anchors.first(), anchors.last()) else {
        return x;
    };
    if x <= first.from {
        return x + first.to - first.from;
    }
    if x >= last.from {
        return x + last.to - last.from;
    }
    for pair in anchors.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if x <= b.from {
            return a.to + (x - a.from) * (b.to - a.to) / (b.from - a.from).max(1e-6);
        }
    }
    x
}
