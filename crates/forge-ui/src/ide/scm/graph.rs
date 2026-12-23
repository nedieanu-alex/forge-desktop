use std::collections::HashSet;

use egui::epaint::CubicBezierShape;
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use forge_core::UnixMs;
use forge_core::hydra::HeadId;
use forge_core::ipc_repo::{CommitLog, LogEntry};

use crate::artifacts::left::ellipsis;
use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::kit::Btn;
use crate::theme::{Theme, font_medium, font_regular};

pub const LOG_LIMIT: u32 = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphHead {
    pub id: HeadId,
    pub branch: String,
    pub label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GraphRow {
    pub lane: usize,
    pub through: Vec<usize>,
    pub from_above: bool,
    pub to_below: bool,
    pub merges_in: Vec<usize>,
    pub forks_out: Vec<usize>,
    pub head: Option<HeadId>,
}

impl GraphRow {
    pub fn widest(&self) -> usize {
        self.through
            .iter()
            .chain(&self.merges_in)
            .chain(&self.forks_out)
            .copied()
            .max()
            .map_or(self.lane, |lane| lane.max(self.lane))
            + 1
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefKind {
    Current,
    Local,
    Remote,
    Head(HeadId),
    Tag,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefBadge {
    pub name: String,
    pub kind: RefKind,
}

fn clean_ref(raw: &str) -> (&str, bool) {
    let raw = raw.trim();
    match raw.strip_prefix("HEAD -> ") {
        Some(name) => (name, true),
        None => (raw, false),
    }
}

pub fn ref_badges(refs: &[String], heads: &[GraphHead], branch: Option<&str>) -> Vec<RefBadge> {
    let mut badges = Vec::new();
    for raw in refs {
        let (name, arrow) = clean_ref(raw);
        let current = arrow || branch == Some(name);
        if name == "HEAD" || name.is_empty() {
            continue;
        }
        let kind = if let Some(tag) = name.strip_prefix("tag: ") {
            badges.push(RefBadge {
                name: tag.to_owned(),
                kind: RefKind::Tag,
            });
            continue;
        } else if let Some(head) = heads.iter().find(|head| head.branch == name) {
            RefKind::Head(head.id)
        } else if current {
            RefKind::Current
        } else if name.starts_with("origin/") || name.contains('/') && name.starts_with("remotes/")
        {
            RefKind::Remote
        } else {
            RefKind::Local
        };
        badges.push(RefBadge {
            name: name.to_owned(),
            kind,
        });
    }
    badges
}

pub fn head_of(entry: &LogEntry, heads: &[GraphHead]) -> Option<HeadId> {
    entry.refs.iter().find_map(|raw| {
        let (name, _) = clean_ref(raw);
        heads
            .iter()
            .find(|head| head.branch == name)
            .map(|head| head.id)
    })
}

pub fn layout_lanes(entries: &[LogEntry], heads: &[GraphHead]) -> Vec<GraphRow> {
    let mut lanes: Vec<Option<&str>> = Vec::new();
    let mut rows = Vec::with_capacity(entries.len());
    for entry in entries {
        let hits: Vec<usize> = lanes
            .iter()
            .enumerate()
            .filter(|(_, expected)| **expected == Some(entry.oid.as_str()))
            .map(|(index, _)| index)
            .collect();
        let lane = match hits.first() {
            Some(first) => *first,
            None => free_lane(&mut lanes),
        };
        let through: Vec<usize> = lanes
            .iter()
            .enumerate()
            .filter(|(index, expected)| expected.is_some() && !hits.contains(index))
            .map(|(index, _)| index)
            .collect();
        for hit in &hits {
            lanes[*hit] = None;
        }
        let mut row = GraphRow {
            lane,
            through,
            from_above: !hits.is_empty(),
            merges_in: hits.iter().skip(1).copied().collect(),
            head: head_of(entry, heads),
            ..GraphRow::default()
        };
        let mut parents = entry.parents.iter();
        if let Some(first) = parents.next() {
            lanes[lane] = Some(first.as_str());
            row.to_below = true;
        }
        for parent in parents {
            match lanes
                .iter()
                .position(|expected| *expected == Some(parent.as_str()))
            {
                Some(other) => row.forks_out.push(other),
                None => {
                    let slot = free_lane(&mut lanes);
                    lanes[slot] = Some(parent.as_str());
                    row.forks_out.push(slot);
                }
            }
        }
        while lanes.last().is_some_and(Option::is_none) {
            lanes.pop();
        }
        rows.push(row);
    }
    rows
}

fn free_lane(lanes: &mut Vec<Option<&str>>) -> usize {
    match lanes.iter().position(Option::is_none) {
        Some(index) => index,
        None => {
            lanes.push(None);
            lanes.len() - 1
        }
    }
}

pub fn unpushed(entries: &[LogEntry], branch: Option<&str>, ahead: u32) -> HashSet<String> {
    let mut set = HashSet::new();
    let Some(branch) = branch else {
        return set;
    };
    let Some(mut at) = entries
        .iter()
        .position(|entry| entry.refs.iter().any(|raw| clean_ref(raw).0 == branch))
    else {
        return set;
    };
    for _ in 0..ahead {
        let entry = &entries[at];
        set.insert(entry.oid.clone());
        let Some(parent) = entry.parents.first() else {
            break;
        };
        match entries.iter().position(|next| &next.oid == parent) {
            Some(next) => at = next,
            None => break,
        }
    }
    set
}

pub fn ago(now_ms: UnixMs, then_ms: UnixMs) -> String {
    let minutes = (now_ms - then_ms).max(0) / 60_000;
    match minutes {
        0 => "now".to_owned(),
        1..=59 => format!("{minutes} min"),
        60..=1439 => format!("{} h", minutes / 60),
        _ => format!("{} d", minutes / 1440),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphAction {
    OpenHead(HeadId),
    Select(String),
}

#[derive(Default)]
pub struct GraphModel {
    entries: Vec<LogEntry>,
    rows: Vec<GraphRow>,
    badges: Vec<Vec<RefBadge>>,
    unpushed: HashSet<String>,
    lanes: usize,
    heads: Vec<GraphHead>,
    pub truncated: bool,
    pub loaded: bool,
    pub stale: bool,
    pub wanted: bool,
    pub error: Option<String>,
    pub selected: Option<String>,
    branch: Option<String>,
    ahead: u32,
}

impl GraphModel {
    pub fn rows(&self) -> &[GraphRow] {
        &self.rows
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn apply(&mut self, log: CommitLog, branch: Option<&str>, ahead: u32) {
        self.entries = log.entries;
        self.truncated = log.truncated;
        self.branch = branch.map(str::to_owned);
        self.ahead = ahead;
        self.loaded = true;
        self.stale = false;
        self.error = None;
        self.rebuild();
    }

    pub fn set_heads(&mut self, heads: Vec<GraphHead>) {
        if self.heads != heads {
            self.heads = heads;
            self.rebuild();
        }
    }

    pub fn set_ahead(&mut self, branch: Option<&str>, ahead: u32) {
        if self.ahead != ahead || self.branch.as_deref() != branch {
            self.branch = branch.map(str::to_owned);
            self.ahead = ahead;
            self.unpushed = unpushed(&self.entries, self.branch.as_deref(), self.ahead);
        }
    }

    fn rebuild(&mut self) {
        self.rows = layout_lanes(&self.entries, &self.heads);
        self.badges = self
            .entries
            .iter()
            .map(|entry| ref_badges(&entry.refs, &self.heads, self.branch.as_deref()))
            .collect();
        self.unpushed = unpushed(&self.entries, self.branch.as_deref(), self.ahead);
        self.lanes = self
            .rows
            .iter()
            .map(GraphRow::widest)
            .max()
            .unwrap_or(1)
            .max(3);
    }

    pub fn column_width(&self, theme: &Theme, available: f32) -> f32 {
        self.lanes.min(lane_cap(theme, available)) as f32 * theme.sizes.graph_lane + theme.space.s4
    }

    pub fn head_row_branch(&self, head: HeadId) -> Option<&str> {
        self.heads
            .iter()
            .find(|known| known.id == head)
            .map(|known| known.branch.as_str())
    }

    #[doc(hidden)]
    pub fn unpushed_for_test(&self) -> &HashSet<String> {
        &self.unpushed
    }
}

struct Ink {
    line: Color32,
    accent: Color32,
    head: Color32,
    hollow: Color32,
}

const MAX_LANES: usize = 12;

pub fn lane_cap(theme: &Theme, width: f32) -> usize {
    let room = (width * 0.4 / theme.sizes.graph_lane).floor().max(1.0);
    MAX_LANES.min(room as usize)
}

fn lane_x(theme: &Theme, left: f32, lane: usize, cap: usize) -> f32 {
    left + theme.space.s6
        + theme.space.s10
        + lane.min(cap.saturating_sub(1)) as f32 * theme.sizes.graph_lane
}

fn curve(painter: &egui::Painter, from: Pos2, to: Pos2, stroke: Stroke, downward: bool) {
    let half = (to.y - from.y).abs();
    let (c1, c2) = if downward {
        (
            pos2(from.x, from.y + half * 0.75),
            pos2(to.x, to.y - half * 0.625),
        )
    } else {
        (
            pos2(from.x, from.y + half * 0.375),
            pos2(to.x, to.y - half * 0.25),
        )
    };
    painter.add(Shape::CubicBezier(CubicBezierShape::from_points_stroke(
        [from, c1, c2, to],
        false,
        Color32::TRANSPARENT,
        stroke,
    )));
}

fn paint_lanes(
    ui: &Ui,
    theme: &Theme,
    slot: Rect,
    row: &GraphRow,
    badges: &[RefBadge],
    ink: &Ink,
    cap: usize,
) {
    let painter = ui.painter_at(slot);
    let stroke = Stroke::new(1.75, ink.line);
    let top = slot.top();
    let mid = slot.center().y;
    let bottom = slot.bottom();
    for lane in &row.through {
        let x = lane_x(theme, slot.left(), *lane, cap);
        painter.line_segment([pos2(x, top), pos2(x, bottom)], stroke);
    }
    let here = pos2(lane_x(theme, slot.left(), row.lane, cap), mid);
    if row.from_above {
        painter.line_segment([pos2(here.x, top), here], stroke);
    }
    if row.to_below {
        painter.line_segment([here, pos2(here.x, bottom)], stroke);
    }
    for lane in &row.merges_in {
        let x = lane_x(theme, slot.left(), *lane, cap);
        curve(&painter, pos2(x, top), here, stroke, true);
    }
    for lane in &row.forks_out {
        let x = lane_x(theme, slot.left(), *lane, cap);
        curve(&painter, pos2(x, bottom), here, stroke, false);
    }
    let current = badges.iter().any(|badge| badge.kind == RefKind::Current);
    let radius = theme.sizes.graph_dot;
    if current {
        painter.circle(here, radius, ink.accent, Stroke::new(1.75, ink.accent));
    } else if row.head.is_some() {
        painter.circle(here, radius, ink.head, Stroke::new(1.75, ink.head));
    } else {
        painter.circle(here, radius, ink.hollow, stroke);
    }
}

fn badge_colors(theme: &Theme, kind: &RefKind) -> (Color32, Color32) {
    let c = theme.colors;
    match kind {
        RefKind::Current => (theme.accent_tint(c.panel), c.accent_ink),
        _ => (c.surface, c.text),
    }
}

impl GraphModel {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        now_ms: UnixMs,
        empty: &str,
    ) -> Option<GraphAction> {
        self.wanted = true;
        let c = theme.colors;
        if self.error.is_some() || self.entries.is_empty() {
            let text = self.error.as_deref().unwrap_or(empty);
            let failed = self.error.is_some();
            let mut retry = false;
            ui.add_space(theme.space.s10);
            ui.horizontal(|ui| {
                ui.add_space(theme.space.s12);
                ui.label(
                    egui::RichText::new(text)
                        .font(font_regular(theme.text.small))
                        .color(if failed { c.error } else { c.text_muted }),
                );
                if failed {
                    retry = Btn::new("git.graph.retry", "Retry")
                        .small()
                        .clicked(ui, theme);
                }
            });
            if retry {
                self.error = None;
                self.stale = true;
            }
            if self.entries.is_empty() {
                return None;
            }
        }
        let ink = Ink {
            line: c.text_muted,
            accent: c.accent,
            head: c.ok,
            hollow: c.panel,
        };
        let row_h = theme.sizes.graph_row;
        let total = self.entries.len();
        let cap = lane_cap(theme, ui.available_width());
        let graph_w = self.column_width(theme, ui.available_width());
        let mut action = None;
        let area = egui::ScrollArea::vertical()
            .id_salt("git.graph")
            .auto_shrink([false, false])
            .show_rows(ui, row_h, total, |ui, range| {
                agent_list(
                    ui,
                    ui.unique_id(),
                    total,
                    range.start + 1,
                    range.end.min(total),
                );
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                for index in range {
                    let entry = &self.entries[index];
                    let (slot, response) =
                        ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
                    let selected = self.selected.as_deref() == Some(entry.oid.as_str());
                    let short = &entry.oid[..entry.oid.len().min(7)];
                    AgentControl::row(format!("git.graph.row:{short}"), entry.subject.as_str())
                        .selected(selected)
                        .attach(ui, &response);
                    if selected {
                        ui.painter().rect_filled(
                            slot,
                            CornerRadius::same(theme.radii.r6),
                            c.selected,
                        );
                    } else if response.hovered() {
                        ui.painter()
                            .rect_filled(slot, CornerRadius::same(theme.radii.r6), c.hover);
                    }
                    let row = &self.rows[index];
                    let badges = &self.badges[index];
                    paint_lanes(ui, theme, slot, row, badges, &ink, cap);
                    self.paint_text(ui, theme, slot, index, graph_w, now_ms);
                    if response.clicked() {
                        action = Some(match row.head {
                            Some(head) => GraphAction::OpenHead(head),
                            None => GraphAction::Select(entry.oid.clone()),
                        });
                    }
                }
            });
        scroll_bars(ui, area.id);
        if let Some(GraphAction::Select(oid)) = &action {
            self.selected = Some(oid.clone());
        }
        action
    }

    fn paint_text(
        &self,
        ui: &Ui,
        theme: &Theme,
        slot: Rect,
        index: usize,
        graph_w: f32,
        now_ms: UnixMs,
    ) {
        let c = theme.colors;
        let entry = &self.entries[index];
        let row = &self.rows[index];
        let painter = ui.painter_at(slot);
        let small = font_regular(theme.text.dense);
        let mono = egui::FontId::monospace(theme.text.chip);
        let right = slot.right() - theme.space.s12;
        let y = slot.center().y;
        let short = &entry.oid[..entry.oid.len().min(7)];
        let oid = painter.layout_no_wrap(short.to_owned(), mono.clone(), c.text_muted);
        let mut x = right - oid.size().x;
        painter.galley(pos2(x, y - oid.size().y / 2.0), oid, c.text_muted);
        let who = match row.head {
            Some(head) => self
                .heads
                .iter()
                .find(|known| known.id == head)
                .map_or_else(|| entry.author.clone(), |known| known.label.clone()),
            None => entry.author.clone(),
        };
        let meta = format!("{who} · {}", ago(now_ms, entry.when_ms));
        let meta_galley = painter.layout_no_wrap(meta, small.clone(), c.text_muted);
        x -= theme.space.s8 + meta_galley.size().x;
        painter.galley(
            pos2(x, y - meta_galley.size().y / 2.0),
            meta_galley,
            c.text_muted,
        );
        if self.unpushed.contains(&entry.oid) {
            let galley = painter.layout_no_wrap("not pushed".to_owned(), small.clone(), c.warn);
            x -= theme.space.s8 + galley.size().x;
            painter.galley(pos2(x, y - galley.size().y / 2.0), galley, c.warn);
        }
        let mut left = slot.left() + theme.space.s6 + graph_w + theme.space.s8;
        for badge in self.badges[index].iter().take(3) {
            let (fill, ink) = badge_colors(theme, &badge.kind);
            let galley = painter.layout_no_wrap(badge.name.clone(), mono.clone(), ink);
            let width = galley.size().x + theme.space.s6 * 2.0 + 1.0;
            let rect = Rect::from_min_size(
                pos2(left, y - galley.size().y / 2.0 - theme.space.s2),
                vec2(width, galley.size().y + theme.space.s4),
            );
            if left + width > x - theme.space.s8 {
                break;
            }
            painter.rect_filled(rect, CornerRadius::same(theme.radii.r6), fill);
            painter.galley(
                pos2(
                    rect.left() + theme.space.s6 + 0.5,
                    y - galley.size().y / 2.0,
                ),
                galley,
                ink,
            );
            left += width + theme.space.s6;
        }
        let room = (x - theme.space.s8 - left).max(0.0);
        let galley = ellipsis(
            ui,
            &entry.subject,
            font_medium(theme.text.dense),
            c.text,
            room,
        );
        painter.galley(pos2(left, y - galley.size().y / 2.0), galley, c.text);
    }
}
