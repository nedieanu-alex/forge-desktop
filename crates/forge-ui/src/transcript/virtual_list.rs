//! Pure virtual layout for transcript blocks.
//!
//! The list owns no egui state. It caches measured block heights per width, computes
//! prefix sums lazily, and returns the visible index range so only those blocks are laid out.

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollAnchor {
    pub index: usize,
    pub offset_in_block: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisibleRange {
    pub start: usize,
    pub end: usize,
    pub start_y: f32,
    pub total_height: f32,
    pub laid_out: usize,
}

const KEPT_WIDTHS: usize = 4;

#[derive(Debug, Default)]
struct WidthLayout {
    heights: HashMap<usize, f32>,
    guesses: HashMap<usize, f32>,
    prefix: Vec<f32>,
    dirty: bool,
    last_used: u64,
}

#[derive(Debug)]
pub struct VirtualList {
    len: usize,
    estimated_height: f32,
    layouts: HashMap<u64, WidthLayout>,
    use_clock: u64,
    scroll_offset: f32,
    stick_to_bottom: bool,
    away: Option<Away>,
    focused: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Away {
    len: usize,
    revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unseen {
    pub blocks: usize,
}

impl VirtualList {
    pub fn new(estimated_height: f32) -> Self {
        Self {
            len: 0,
            estimated_height: estimated_height.max(1.0),
            layouts: HashMap::new(),
            use_clock: 0,
            scroll_offset: 0.0,
            stick_to_bottom: true,
            away: None,
            focused: false,
        }
    }

    pub fn scroll_by(&mut self, delta: f32) {
        self.scroll_offset = (self.scroll_offset + delta).max(0.0);
        self.stick_to_bottom = false;
    }

    pub fn jump_to_latest(&mut self) {
        self.stick_to_bottom = true;
        self.away = None;
    }

    pub fn jump_to_first(&mut self) {
        self.scroll_offset = 0.0;
        self.stick_to_bottom = false;
    }

    pub fn is_at_bottom(&self) -> bool {
        self.stick_to_bottom
    }

    pub fn is_focused(&self) -> bool {
        self.focused
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    pub fn track_away(&mut self, len: usize, revision: u64) {
        if self.stick_to_bottom {
            self.away = None;
        } else if self.away.is_none() {
            self.away = Some(Away { len, revision });
        }
    }

    pub fn unseen(&self, len: usize, revision: u64) -> Option<Unseen> {
        let away = self.away?;
        (len > away.len || revision != away.revision).then(|| Unseen {
            blocks: len.saturating_sub(away.len),
        })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Change the number of blocks. Appending keeps all existing measurements.
    pub fn set_len(&mut self, len: usize) {
        if len == self.len {
            return;
        }
        self.len = len;
        for layout in self.layouts.values_mut() {
            layout.heights.retain(|index, _| *index < len);
            layout.dirty = true;
        }
    }

    pub fn measured_widths(&self) -> usize {
        self.layouts.len()
    }

    pub fn scroll_offset(&self) -> f32 {
        self.scroll_offset
    }

    pub fn set_scroll_offset(&mut self, offset: f32) {
        self.scroll_offset = offset.max(0.0);
    }

    pub fn stick_to_bottom(&self) -> bool {
        self.stick_to_bottom
    }

    pub fn set_stick_to_bottom(&mut self, stick: bool) {
        self.stick_to_bottom = stick;
    }

    /// Update stickiness from the user's current position. Near-bottom means sticky.
    pub fn update_stickiness(&mut self, width: f32, viewport_height: f32) {
        let max = self.max_scroll(width, viewport_height);
        self.stick_to_bottom = max - self.scroll_offset <= self.estimated_height;
    }

    pub fn measure(&mut self, index: usize, width: f32, height: f32) {
        if index >= self.len || !(height.is_finite() && height > 0.0) {
            return;
        }
        let layout = self.layout_for(width);
        let old = layout.heights.insert(index, height);
        if old != Some(height) {
            layout.dirty = true;
        }
    }

    /// Measure a batch of blocks and invalidate their width layout once.
    pub fn measure_many(&mut self, width: f32, measurements: &[(usize, f32)]) {
        let len = self.len;
        let layout = self.layout_for(width);
        let mut changed = false;
        for (index, height) in measurements {
            if *index < len && height.is_finite() && *height > 0.0 {
                changed |= layout.heights.insert(*index, *height) != Some(*height);
            }
        }
        layout.dirty |= changed;
    }

    pub fn guess_many(&mut self, width: f32, guesses: HashMap<usize, f32>) {
        let layout = self.layout_for(width);
        layout.guesses = guesses;
        layout.dirty = true;
    }

    pub fn is_measured(&self, width: f32, index: usize) -> bool {
        self.layouts
            .get(&width_key(width))
            .is_some_and(|layout| layout.heights.contains_key(&index))
    }

    /// Measure one block while preserving the visual position of `scroll_offset` when
    /// content above the anchor changes height. Returns the adjusted scroll offset.
    pub fn measure_anchored(
        &mut self,
        index: usize,
        width: f32,
        height: f32,
        scroll_offset: f32,
    ) -> f32 {
        let anchor = self.anchor_at(width, scroll_offset);
        self.measure(index, width, height);
        self.scroll_for_anchor(width, anchor)
    }

    /// Capture the first visible block and its intra-block offset.
    pub fn anchor_at(&mut self, width: f32, scroll_offset: f32) -> ScrollAnchor {
        if self.len == 0 {
            return ScrollAnchor {
                index: 0,
                offset_in_block: 0.0,
            };
        }
        let len = self.len;
        let prefix = self.prefix(width);
        let scroll = scroll_offset.max(0.0);
        let index = prefix[1..=len]
            .partition_point(|bottom| *bottom <= scroll)
            .min(len - 1);
        ScrollAnchor {
            index,
            offset_in_block: (scroll - prefix[index]).max(0.0),
        }
    }

    pub fn scroll_for_anchor(&mut self, width: f32, anchor: ScrollAnchor) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        let len = self.len;
        let prefix = self.prefix(width);
        let index = anchor.index.min(len - 1);
        (prefix[index] + anchor.offset_in_block).max(0.0)
    }

    /// Visible block range for a viewport. Only `[start, end)` needs egui layout.
    pub fn visible_range(
        &mut self,
        width: f32,
        scroll_offset: f32,
        viewport_height: f32,
    ) -> VisibleRange {
        if self.len == 0 || viewport_height <= 0.0 {
            return VisibleRange {
                start: 0,
                end: 0,
                start_y: 0.0,
                total_height: 0.0,
                laid_out: 0,
            };
        }
        let len = self.len;
        let prefix = self.prefix(width);
        let total = prefix[len];
        let scroll = scroll_offset.clamp(0.0, total.max(0.0));
        let bottom = scroll + viewport_height.max(0.0);
        let start = prefix[1..=len]
            .partition_point(|block_bottom| *block_bottom <= scroll)
            .min(len - 1);
        let mut end = prefix[..len].partition_point(|block_top| *block_top < bottom);
        if end <= start {
            end = (start + 1).min(len);
        }
        VisibleRange {
            start,
            end,
            start_y: prefix[start],
            total_height: total,
            laid_out: end - start,
        }
    }

    pub fn height_at(&mut self, width: f32, index: usize) -> f32 {
        if index >= self.len {
            return 0.0;
        }
        let prefix = self.prefix(width);
        prefix[index + 1] - prefix[index]
    }

    pub fn max_scroll(&mut self, width: f32, viewport_height: f32) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        let len = self.len;
        let total = self.prefix(width)[len];
        (total - viewport_height).max(0.0)
    }

    /// Scroll position after content was appended. Sticky viewports jump to the bottom;
    /// non-sticky viewports keep their existing offset clamped to the new maximum.
    pub fn scroll_after_append(&mut self, width: f32, viewport_height: f32) -> f32 {
        let max = self.max_scroll(width, viewport_height);
        if self.stick_to_bottom {
            max
        } else {
            self.scroll_offset.min(max)
        }
    }

    pub fn invalidate_width(&mut self, width: f32) {
        self.layouts.remove(&width_key(width));
    }

    fn layout_for(&mut self, width: f32) -> &mut WidthLayout {
        let key = width_key(width);
        self.use_clock += 1;
        let now = self.use_clock;
        if !self.layouts.contains_key(&key) && self.layouts.len() >= KEPT_WIDTHS {
            let oldest = self
                .layouts
                .iter()
                .min_by_key(|(_, layout)| layout.last_used)
                .map(|(key, _)| *key);
            if let Some(oldest) = oldest {
                self.layouts.remove(&oldest);
            }
        }
        let layout = self.layouts.entry(key).or_default();
        layout.last_used = now;
        layout
    }

    fn prefix(&mut self, width: f32) -> &[f32] {
        let len = self.len;
        let estimated = self.estimated_height;
        let layout = self.layout_for(width);
        if layout.dirty || layout.prefix.len() != len + 1 {
            let mut prefix = Vec::with_capacity(len + 1);
            prefix.push(0.0);
            let mut sum = 0.0;
            for index in 0..len {
                let known = layout.heights.get(&index);
                let height = known.or_else(|| layout.guesses.get(&index));
                sum += height.copied().unwrap_or(estimated);
                prefix.push(sum);
            }
            layout.prefix = prefix;
            layout.dirty = false;
        }
        &layout.prefix
    }
}

fn width_key(width: f32) -> u64 {
    width.max(0.0).to_bits() as u64
}
