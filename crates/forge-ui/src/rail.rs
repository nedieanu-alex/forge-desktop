use egui::{
    Color32, CornerRadius, CursorIcon, Pos2, Rect, Sense, Stroke, Ui, epaint::PathShape, pos2, vec2,
};

use crate::drive::AgentControl;
use crate::icons::{self, Icon};
use crate::theme::{Theme, font_medium};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RailItem {
    Sessions,
    Files,
    Search,
    Git,
    Planner,
    Artifacts,
    Evidence,
    Brain,
    Usage,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailKind {
    Side,
    Command,
    Screen,
    Popover,
}

impl RailItem {
    pub const ALL: [RailItem; 10] = [
        RailItem::Sessions,
        RailItem::Files,
        RailItem::Search,
        RailItem::Git,
        RailItem::Planner,
        RailItem::Artifacts,
        RailItem::Evidence,
        RailItem::Brain,
        RailItem::Usage,
        RailItem::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RailItem::Sessions => "Sessions",
            RailItem::Files => "Files",
            RailItem::Search => "Search",
            RailItem::Git => "Git",
            RailItem::Planner => "Planner",
            RailItem::Artifacts => "Artifacts",
            RailItem::Evidence => "Evidence",
            RailItem::Brain => "Brain",
            RailItem::Usage => "Usage",
            RailItem::Settings => "Settings",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            RailItem::Sessions => "sessions",
            RailItem::Files => "files",
            RailItem::Search => "search",
            RailItem::Git => "git",
            RailItem::Planner => "planner",
            RailItem::Artifacts => "artifacts",
            RailItem::Evidence => "evidence",
            RailItem::Brain => "brain",
            RailItem::Usage => "usage",
            RailItem::Settings => "settings",
        }
    }

    pub fn from_slug(slug: &str) -> Option<RailItem> {
        RailItem::ALL.into_iter().find(|item| item.slug() == slug)
    }

    pub fn icon(self) -> Icon {
        match self {
            RailItem::Sessions => icons::SESSIONS,
            RailItem::Files => icons::FILES,
            RailItem::Search => icons::SEARCH,
            RailItem::Git => icons::GIT,
            RailItem::Planner => icons::PLANNER,
            RailItem::Artifacts => icons::ARTIFACTS,
            RailItem::Evidence => icons::EVIDENCE,
            RailItem::Brain => icons::BRAIN,
            RailItem::Usage => icons::SESSIONS,
            RailItem::Settings => icons::SETTINGS,
        }
    }

    pub fn kind(self) -> RailKind {
        match self {
            RailItem::Sessions | RailItem::Files | RailItem::Git => RailKind::Side,
            RailItem::Search => RailKind::Command,
            RailItem::Planner
            | RailItem::Artifacts
            | RailItem::Evidence
            | RailItem::Brain
            | RailItem::Settings => RailKind::Screen,
            RailItem::Usage => RailKind::Popover,
        }
    }

    fn at_bottom(self) -> bool {
        matches!(self, RailItem::Usage | RailItem::Settings)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct UsageRing {
    pub fraction: Option<f32>,
    pub sample: bool,
    pub open: bool,
}

const RING_STEPS: usize = 28;

fn item_height(theme: &Theme, item: RailItem) -> f32 {
    if item == RailItem::Usage {
        theme.sizes.rail_item - theme.space.s4
    } else {
        theme.sizes.rail_item
    }
}

pub fn layout(theme: &Theme, rect: Rect) -> [(RailItem, Rect); 10] {
    let gap = theme.space.s2;
    let heights: f32 = RailItem::ALL
        .iter()
        .map(|&item| item_height(theme, item))
        .sum();
    let gaps = gap * (RailItem::ALL.len() - 1) as f32;
    // A short window makes every item a little lower so the two ends never meet.
    let squeeze = ((rect.height() - gaps) / heights).clamp(0.0, 1.0);
    let mut top = rect.top();
    let mut bottom = rect.bottom();
    let mut out = [(RailItem::Sessions, Rect::NOTHING); 10];
    for (slot, item) in out.iter_mut().zip(RailItem::ALL) {
        let height = item_height(theme, item) * squeeze;
        let cell = if item.at_bottom() {
            Rect::NOTHING
        } else {
            let cell = Rect::from_min_size(pos2(rect.left(), top), vec2(rect.width(), height));
            top += height + gap;
            cell
        };
        *slot = (item, cell);
    }
    for (slot, item) in out.iter_mut().zip(RailItem::ALL).rev() {
        if item.at_bottom() {
            let height = item_height(theme, item) * squeeze;
            slot.1 = Rect::from_min_size(
                pos2(rect.left(), bottom - height),
                vec2(rect.width(), height),
            );
            bottom -= height + gap;
        }
    }
    out
}

fn paint_ring(ui: &Ui, theme: &Theme, center: Pos2, ring: UsageRing) {
    let c = theme.colors;
    let side = theme.sizes.ring;
    let width = side * 3.0 / 24.0;
    let radius = side * 8.5 / 24.0;
    ui.painter()
        .circle_stroke(center, radius, Stroke::new(width, c.border));
    if let Some(fraction) = ring.fraction {
        let points: Vec<Pos2> = (0..=RING_STEPS)
            .map(|step| {
                let t = step as f32 / RING_STEPS as f32 * fraction.clamp(0.0, 1.0);
                let angle = -std::f32::consts::FRAC_PI_2 + t * std::f32::consts::TAU;
                center + vec2(angle.cos(), angle.sin()) * radius
            })
            .collect();
        ui.painter()
            .add(PathShape::line(points, Stroke::new(width, c.accent)));
    }
}

fn usage_tooltip(ring: UsageRing) -> String {
    match ring.fraction {
        _ if ring.sample => "Plan usage (sample value)".to_owned(),
        Some(left) => format!("Plan usage: {:.0}% left", left * 100.0),
        None => "Plan usage".to_owned(),
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Look {
    pill: Option<Color32>,
    pub(crate) icon: Color32,
    label: Color32,
}

impl Look {
    pub(crate) fn of(theme: &Theme, selected: bool, hot: bool, backing: Color32) -> Self {
        let c = theme.colors;
        let pill = if selected {
            Some(theme.accent_tint(backing))
        } else {
            hot.then_some(c.hover)
        };
        let icon = if selected {
            c.accent_ink
        } else if hot {
            c.text
        } else {
            c.text_muted
        };
        Look {
            pill,
            icon,
            label: if selected || hot {
                c.text
            } else {
                c.text_muted
            },
        }
    }
}

pub(crate) fn paint_item(ui: &Ui, theme: &Theme, cell: Rect, label: &str, look: Look) -> Rect {
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        font_medium(theme.text.rail_label),
        look.label,
    );
    let pill_h = theme.sizes.rail_pill_h;
    let label_gap = theme.space.s6 / 2.0;
    let total = pill_h + label_gap + galley.size().y;
    let top = cell.center().y - total / 2.0;
    let pill = Rect::from_min_size(
        pos2(cell.center().x - theme.sizes.rail_pill_w / 2.0, top),
        vec2(theme.sizes.rail_pill_w, pill_h),
    );
    if let Some(fill) = look.pill {
        ui.painter()
            .rect_filled(pill, CornerRadius::same(theme.radii.r8), fill);
    }
    ui.painter().galley(
        pos2(
            cell.center().x - galley.size().x / 2.0,
            pill.bottom() + label_gap,
        ),
        galley,
        look.label,
    );
    pill
}

pub fn show_rail(
    ui: &mut Ui,
    theme: &Theme,
    active: Option<RailItem>,
    ring: UsageRing,
) -> Option<RailItem> {
    let c = theme.colors;
    let rect = ui.max_rect();
    let mut clicked = None;
    for (item, cell) in layout(theme, rect) {
        let usage = item == RailItem::Usage;
        let response = ui.interact(
            cell,
            ui.scope_id().with(("rail", item.slug())),
            Sense::click(),
        );
        let selected = active == Some(item) || (usage && ring.open);
        let hot = response.hovered();
        AgentControl::tab(format!("rail.{}", item.slug()), item.label())
            .selected(selected)
            .attach(ui, &response);
        if hot {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let mut look = Look::of(theme, selected, hot, c.bg);
        if usage && ring.open {
            ui.painter()
                .rect_filled(cell, CornerRadius::same(theme.radii.r10), c.panel);
            look.pill = None;
            look.icon = c.text;
        }
        let pill = paint_item(ui, theme, cell, item.label(), look);
        if usage {
            paint_ring(ui, theme, pill.center(), ring);
            response.clone().on_hover_text(usage_tooltip(ring));
        } else {
            let side = theme.sizes.rail_icon;
            item.icon().paint(
                ui,
                Rect::from_center_size(pill.center(), vec2(side, side)),
                look.icon,
            );
        }
        if response.clicked() {
            clicked = Some(item);
        }
    }
    clicked
}
