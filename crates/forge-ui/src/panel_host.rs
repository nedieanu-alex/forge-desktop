use egui::{Context, CornerRadius, Id, Rect, Ui, UiBuilder, emath::easing, vec2};

use crate::ide::LayoutMode;
use crate::kit::round_corners;
use crate::rail::RailItem;
use crate::theme::Theme;

pub const SLIDE_SECONDS: f32 = 0.12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostChange {
    Opened(RailItem),
    Swapped(RailItem),
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostFrame {
    pub taken: f32,
    pub rect: Option<Rect>,
}

#[derive(Clone, Debug)]
pub struct PanelHost {
    open: [Option<RailItem>; 2],
    last: [RailItem; 2],
    shown: [Option<RailItem>; 2],
}

impl Default for PanelHost {
    fn default() -> Self {
        PanelHost {
            open: [Some(RailItem::Sessions), Some(RailItem::Files)],
            last: [RailItem::Sessions, RailItem::Files],
            shown: [None, None],
        }
    }
}

fn index(mode: LayoutMode) -> usize {
    match mode {
        LayoutMode::Agentic => 0,
        LayoutMode::Ide => 1,
    }
}

impl PanelHost {
    pub fn open_item(&self, mode: LayoutMode) -> Option<RailItem> {
        self.open[index(mode)]
    }

    pub fn is_open(&self, mode: LayoutMode) -> bool {
        self.open_item(mode).is_some()
    }

    pub fn last_item(&self, mode: LayoutMode) -> RailItem {
        self.last[index(mode)]
    }

    pub fn set(&mut self, mode: LayoutMode, item: Option<RailItem>) {
        let at = index(mode);
        self.open[at] = item;
        if let Some(item) = item {
            self.last[at] = item;
        }
    }

    pub fn toggle(&mut self, mode: LayoutMode, item: RailItem) -> HostChange {
        let at = index(mode);
        let change = match self.open[at] {
            Some(open) if open == item => HostChange::Closed,
            Some(_) => HostChange::Swapped(item),
            None => HostChange::Opened(item),
        };
        match change {
            HostChange::Closed => self.open[at] = None,
            HostChange::Opened(item) | HostChange::Swapped(item) => self.set(mode, Some(item)),
        }
        change
    }

    pub fn toggle_panel(&mut self, mode: LayoutMode) -> HostChange {
        let at = index(mode);
        if self.open[at].is_some() {
            self.open[at] = None;
            HostChange::Closed
        } else {
            let item = self.last[at];
            self.set(mode, Some(item));
            HostChange::Opened(item)
        }
    }

    fn slide_time(ctx: &Context) -> f32 {
        if ctx.global_style().animation_time <= 0.0 {
            0.0
        } else {
            SLIDE_SECONDS
        }
    }

    pub fn fraction(&self, ctx: &Context, mode: LayoutMode) -> f32 {
        ctx.animate_bool_with_time_and_easing(
            Id::NULL.with(("panel-host", index(mode))),
            self.is_open(mode),
            Self::slide_time(ctx),
            easing::cubic_out,
        )
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        mode: LayoutMode,
        area: Rect,
        width: f32,
        content: impl FnOnce(RailItem, &mut Ui),
    ) -> HostFrame {
        let at = index(mode);
        if let Some(item) = self.open[at] {
            self.shown[at] = Some(item);
        }
        let frac = self.fraction(ui.ctx(), mode);
        if frac <= 0.0 && self.open[at].is_none() {
            self.shown[at] = None;
            return HostFrame {
                taken: 0.0,
                rect: None,
            };
        }
        let Some(item) = self.shown[at] else {
            return HostFrame {
                taken: 0.0,
                rect: None,
            };
        };
        let gap = theme.sizes.panel_gap;
        let visible = (width * frac).round();
        let full = Rect::from_min_size(area.min, vec2(width, area.height()));
        let rect = Rect::from_min_size(area.min, vec2(visible, area.height()));
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(theme.radii.r12),
            theme.colors.panel,
        );
        let mut child = ui.new_child(UiBuilder::new().max_rect(full).id_salt(("panel-host", at)));
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        content(item, &mut child);
        round_corners(
            ui.painter(),
            rect,
            f32::from(theme.radii.r12).min(visible / 2.0),
            theme.colors.bg,
        );
        HostFrame {
            taken: visible + gap * frac,
            rect: Some(rect),
        }
    }
}
