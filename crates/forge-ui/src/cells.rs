use egui::epaint::text::has_emoji_presentation;
use egui::{Color32, FontId, Painter, Pos2, vec2};
use unicode_segmentation::UnicodeSegmentation;

use crate::lazy_fonts::Script;

pub fn char_cells(c: char) -> usize {
    match c as u32 {
        0x200B..=0x200F | 0xFE00..=0xFE0F | 0x20E3 | 0x0300..=0x036F | 0x1F3FB..=0x1F3FF => 0,
        _ => 1 + usize::from(is_wide(c)),
    }
}

pub fn is_wide(c: char) -> bool {
    if c.is_ascii() {
        return false;
    }
    if matches!(c as u32, 0xFF66..=0xFF9F) {
        return false;
    }
    if matches!(
        Script::of(c),
        Some(Script::Han | Script::Kana | Script::Hangul)
    ) {
        return true;
    }
    let mut buf = [0_u8; 4];
    has_emoji_presentation(c.encode_utf8(&mut buf))
}

pub fn cluster_cells(cluster: &str) -> usize {
    let mut chars = cluster.chars();
    let Some(first) = chars.next() else {
        return 0;
    };
    if chars.next().is_none() {
        return char_cells(first).max(1);
    }
    if has_emoji_presentation(cluster) || is_wide(first) {
        return 2;
    }
    cluster.chars().map(char_cells).sum::<usize>().max(1)
}

pub fn text_cells(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    text.graphemes(true).map(cluster_cells).sum()
}

pub fn cells_before(line: &str, col: usize) -> usize {
    if line.is_ascii() {
        return col.min(line.len());
    }
    let mut cells = 0;
    let mut chars_seen = 0;
    for cluster in line.graphemes(true) {
        let len = cluster.chars().count();
        if chars_seen + len > col {
            break;
        }
        chars_seen += len;
        cells += cluster_cells(cluster);
    }
    cells
}

pub fn col_at_cells(line: &str, cell: usize) -> usize {
    if line.is_ascii() {
        return cell.min(line.len());
    }
    let mut cells = 0;
    let mut col = 0;
    for cluster in line.graphemes(true) {
        let width = cluster_cells(cluster);
        let len = cluster.chars().count();
        if cell < cells + width {
            return if (cell - cells) * 2 < width {
                col
            } else {
                col + len
            };
        }
        cells += width;
        col += len;
    }
    col
}

pub struct CellText<'a> {
    pub painter: &'a Painter,
    pub font: &'a FontId,
    pub cell: f32,
}

impl CellText<'_> {
    pub fn paint(&self, origin: Pos2, text: &str, color: Color32) -> usize {
        if text.is_ascii() {
            self.run(origin, text, color);
            return text.len();
        }
        let mut cells = 0;
        let mut plain = String::new();
        let mut plain_at = 0;
        for cluster in text.graphemes(true) {
            let width = cluster_cells(cluster);
            if width == 1 && !has_emoji_presentation(cluster) {
                if plain.is_empty() {
                    plain_at = cells;
                }
                plain.push_str(cluster);
            } else {
                self.flush(origin, &mut plain, plain_at, color);
                self.wide(origin, cluster, cells, width, color);
            }
            cells += width;
        }
        self.flush(origin, &mut plain, plain_at, color);
        cells
    }

    fn flush(&self, origin: Pos2, plain: &mut String, at: usize, color: Color32) {
        if !plain.is_empty() {
            self.run(origin + vec2(at as f32 * self.cell, 0.0), plain, color);
            plain.clear();
        }
    }

    fn run(&self, at: Pos2, text: &str, color: Color32) {
        let galley = self
            .painter
            .layout_no_wrap(text.to_owned(), self.font.clone(), color);
        self.painter.galley(at, galley, color);
    }

    fn wide(&self, origin: Pos2, cluster: &str, at: usize, width: usize, color: Color32) {
        let galley = self
            .painter
            .layout_no_wrap(cluster.to_owned(), self.font.clone(), color);
        let slack = (width as f32 * self.cell - galley.size().x) / 2.0;
        let x = origin.x + at as f32 * self.cell + slack.max(0.0);
        self.painter.galley(Pos2::new(x, origin.y), galley, color);
    }
}
