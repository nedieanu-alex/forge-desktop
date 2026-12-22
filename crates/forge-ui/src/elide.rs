//! One line of text that ends in an ellipsis instead of running into its neighbour.

use std::sync::Arc;

use egui::text::{LayoutJob, TextWrapping};
use egui::{Color32, FontId, Galley, Painter};

pub fn one_line(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
) -> Arc<Galley> {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut job = LayoutJob::simple_singleline(flat, font, color);
    job.wrap = TextWrapping {
        max_width: width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('\u{2026}'),
    };
    painter.layout_job(job)
}

pub fn middle(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
) -> Arc<Galley> {
    let whole = painter.layout_no_wrap(text.to_owned(), font.clone(), color);
    if whole.size().x <= width {
        return whole;
    }
    let chars: Vec<char> = text.chars().collect();
    let cut = |kept: usize| {
        let head = kept / 2;
        let mut shortened: String = chars[..head].iter().collect();
        shortened.push('\u{2026}');
        shortened.extend(&chars[chars.len() - (kept - head)..]);
        painter.layout_no_wrap(shortened, font.clone(), color)
    };
    let (mut low, mut high) = (0, chars.len().saturating_sub(1));
    while low < high {
        let mid = (low + high).div_ceil(2);
        if cut(mid).size().x <= width {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    cut(low)
}

/// Paint `text` with its left-centre at `pos`, cut to `width`. Returns whether it was cut, so
/// the caller can show the full text on hover.
pub fn paint_left(
    painter: &Painter,
    pos: egui::Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
) -> bool {
    let galley = one_line(painter, text, font, color, width);
    let elided = galley.elided;
    let top = egui::pos2(pos.x, pos.y - galley.size().y / 2.0);
    painter.galley(top, galley, color);
    elided
}
