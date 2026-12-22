use egui::{Align2, CornerRadius, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use forge_core::hydra::HeadId;
use forge_core::ipc_repo::{DiffSide, FileDiff, HunkRef, RepoAt};

use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::editor::VirtualId;
use crate::ide::agent_id::fnv_u64;
use crate::theme::{Theme, font_medium, font_regular};

pub const HEAD_READ_ONLY: &str = "The lead merges this head";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DiffSource {
    pub at: RepoAt,
    pub path: String,
    pub staged: bool,
}

impl DiffSource {
    pub fn checkout(path: impl Into<String>, staged: bool) -> Self {
        DiffSource {
            at: RepoAt::Checkout,
            path: path.into(),
            staged,
        }
    }

    pub fn head(head: HeadId, path: impl Into<String>, staged: bool) -> Self {
        DiffSource {
            at: RepoAt::Head(head),
            path: path.into(),
            staged,
        }
    }

    pub fn side(&self) -> DiffSide {
        if self.staged {
            DiffSide::Staged
        } else {
            DiffSide::Unstaged
        }
    }

    pub fn head_id(&self) -> Option<HeadId> {
        match self.at {
            RepoAt::Head(head) => Some(head),
            RepoAt::Checkout => None,
        }
    }

    pub fn id(&self) -> VirtualId {
        let mut key = Vec::new();
        match self.at {
            RepoAt::Checkout => key.push(b'c'),
            RepoAt::Head(head) => {
                key.push(b'h');
                key.extend_from_slice(&head.0.to_le_bytes());
            }
        }
        key.push(u8::from(self.staged));
        key.extend_from_slice(self.path.as_bytes());
        VirtualId::Diff(fnv_u64(&key))
    }

    pub fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    pub fn label(&self, head_label: Option<&str>) -> String {
        match head_label {
            Some(head) => format!("{head} · {} · diff", self.file_name()),
            None => format!("{} · diff", self.file_name()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Add,
    Del,
    Meta,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffRow {
    Hunk {
        index: usize,
        header: String,
    },
    Line {
        kind: LineKind,
        old: Option<u32>,
        new: Option<u32>,
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffRows {
    pub rows: Vec<DiffRow>,
    pub hunks: Vec<String>,
    pub hunk_starts: Vec<usize>,
    pub added: u32,
    pub removed: u32,
    pub binary: bool,
    pub side: DiffSide,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffAction {
    Stage(HunkRef),
    Unstage(HunkRef),
    Discard(HunkRef),
}

fn header_starts(header: &str) -> (u32, u32) {
    let number = |sign: char| {
        header
            .split_whitespace()
            .find_map(|part| part.strip_prefix(sign))
            .and_then(|part| part.split(',').next())
            .and_then(|part| part.parse::<u32>().ok())
            .unwrap_or(1)
    };
    (number('-'), number('+'))
}

impl DiffRows {
    pub fn from_diff(diff: &FileDiff) -> Self {
        let mut rows = Vec::new();
        let mut hunks = Vec::new();
        let mut hunk_starts = Vec::new();
        let (mut added, mut removed) = (0, 0);
        for (index, hunk) in diff.hunks.iter().enumerate() {
            hunks.push(hunk.hash.clone());
            hunk_starts.push(rows.len());
            rows.push(DiffRow::Hunk {
                index,
                header: hunk.header.clone(),
            });
            let (mut old, mut new) = header_starts(&hunk.header);
            for line in &hunk.lines {
                if line.starts_with("@@") {
                    continue;
                }
                let text = line.trim_end_matches(['\n', '\r']).replace('\t', "    ");
                let mut chars = text.chars();
                let sign = chars.next();
                let body: String = chars.collect();
                match sign {
                    Some('+') => {
                        added += 1;
                        rows.push(DiffRow::Line {
                            kind: LineKind::Add,
                            old: None,
                            new: Some(new),
                            text: body,
                        });
                        new += 1;
                    }
                    Some('-') => {
                        removed += 1;
                        rows.push(DiffRow::Line {
                            kind: LineKind::Del,
                            old: Some(old),
                            new: None,
                            text: body,
                        });
                        old += 1;
                    }
                    Some('\\') => rows.push(DiffRow::Line {
                        kind: LineKind::Meta,
                        old: None,
                        new: None,
                        text,
                    }),
                    _ => {
                        rows.push(DiffRow::Line {
                            kind: LineKind::Context,
                            old: Some(old),
                            new: Some(new),
                            text: body,
                        });
                        old += 1;
                        new += 1;
                    }
                }
            }
        }
        DiffRows {
            rows,
            hunks,
            hunk_starts,
            added,
            removed,
            binary: diff.binary,
            side: diff.side,
            path: diff.path.clone(),
        }
    }

    fn y_of(&self, index: usize, line_h: f32, hunk_h: f32) -> f32 {
        let hunks_before = self.hunk_starts.partition_point(|start| *start < index);
        index as f32 * line_h + hunks_before as f32 * (hunk_h - line_h)
    }

    fn first_visible(&self, top: f32, line_h: f32, hunk_h: f32) -> usize {
        let (mut low, mut high) = (0, self.rows.len());
        while low < high {
            let mid = (low + high) / 2;
            let bottom = self.y_of(mid + 1, line_h, hunk_h);
            if bottom < top {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        low
    }

    pub fn height(&self, line_h: f32, hunk_h: f32) -> f32 {
        self.y_of(self.rows.len(), line_h, hunk_h)
    }
}

pub struct DiffTabView<'a> {
    pub source: &'a DiffSource,
    pub rows: Option<&'a DiffRows>,
    pub branch: Option<&'a str>,
    pub head_label: Option<&'a str>,
    pub error: Option<&'a str>,
}

fn crumbs(path: &str) -> String {
    path.split('/').collect::<Vec<_>>().join(" › ")
}

fn context_line(view: &DiffTabView<'_>) -> String {
    match (view.head_label, view.source.staged) {
        (Some(head), _) => format!("{head}, read only. {HEAD_READ_ONLY}."),
        (None, true) => format!("Staged, against {}", view.branch.unwrap_or("HEAD")),
        (None, false) => "Not staged yet, against the index".to_owned(),
    }
}

#[allow(clippy::too_many_arguments)]
fn hunk_button(
    ui: &mut Ui,
    theme: &Theme,
    at: egui::Pos2,
    id: String,
    label: &str,
    protected: bool,
    action: &'static str,
    loud: bool,
) -> (bool, f32) {
    let c = theme.colors;
    let font = font_medium(theme.text.dense);
    let width = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), c.text)
        .size()
        .x
        + theme.space.s10 * 2.0;
    let rect = Rect::from_min_size(
        pos2(
            at.x - width,
            at.y - theme.sizes.small_btn / 2.0 + theme.space.s2,
        ),
        vec2(width, theme.sizes.small_btn - theme.space.s2),
    );
    let response = ui.interact(rect, ui.scope_id().with(&id), Sense::click());
    let mut control = AgentControl::button(id, label).action(action);
    if protected {
        control = control.protected();
    }
    control.attach(ui, &response);
    let loud = loud || response.hovered() || response.has_focus();
    let fill = if response.is_pointer_button_down_on() {
        c.selected
    } else if response.hovered() {
        c.hover
    } else if loud {
        c.surface
    } else {
        egui::Color32::TRANSPARENT
    };
    let stroke = if response.has_focus() {
        Stroke::new(1.0, c.border_focus)
    } else if loud {
        Stroke::new(1.0, c.border)
    } else {
        Stroke::NONE
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r7),
        fill,
        stroke,
        StrokeKind::Inside,
    );
    let ink = if loud { c.text } else { c.text_muted };
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, ink);
    (response.clicked(), width)
}

pub fn show_diff_tab(ui: &mut Ui, theme: &Theme, view: &DiffTabView<'_>) -> Vec<DiffAction> {
    let c = theme.colors;
    let mut actions = Vec::new();
    let bar_h = theme.sizes.hunk_bar;
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), bar_h), Sense::hover());
    let painter = ui.painter_at(bar);
    painter.hline(bar.x_range(), bar.top() + 0.5, Stroke::new(1.0, c.border));
    painter.hline(
        bar.x_range(),
        bar.bottom() - 0.5,
        Stroke::new(1.0, c.border),
    );
    let font = font_regular(theme.text.dense);
    let mut x = bar.left() + theme.space.s14;
    for text in [crumbs(&view.source.path), context_line(view)] {
        let galley = painter.layout_no_wrap(text, font.clone(), c.text_muted);
        let width = galley.size().x;
        painter.galley(
            pos2(x, bar.center().y - galley.size().y / 2.0),
            galley,
            c.text_muted,
        );
        x += width + theme.space.s10;
    }
    let body = ui.available_rect_before_wrap();
    let Some(rows) = view.rows else {
        let note = view.error.unwrap_or("Loading diff…");
        ui.painter().text(
            pos2(body.left() + theme.space.s14, body.top() + theme.space.s14),
            Align2::LEFT_TOP,
            note,
            font_regular(theme.text.small),
            if view.error.is_some() {
                c.error
            } else {
                c.text_muted
            },
        );
        return actions;
    };
    if rows.binary || rows.rows.is_empty() {
        let note = if rows.binary {
            "Binary file, no textual diff"
        } else if view.source.staged {
            "No staged textual changes"
        } else {
            "No unstaged textual changes"
        };
        ui.painter().text(
            pos2(body.left() + theme.space.s14, body.top() + theme.space.s14),
            Align2::LEFT_TOP,
            note,
            font_regular(theme.text.small),
            c.text_muted,
        );
        return actions;
    }
    let mono = egui::FontId::monospace(theme.text.mono);
    let line_h = theme.text.editor_line;
    let hunk_h = theme.sizes.small_btn + theme.space.s6;
    let char_w = ui
        .painter()
        .layout_no_wrap("0".to_owned(), mono.clone(), c.text)
        .size()
        .x;
    let number_w = char_w * 4.0;
    let text_left = theme.space.s14 + number_w * 2.0 + theme.space.s12;
    let hunk_actions = view.source.at.is_checkout();
    let total = rows.rows.len();
    let area = egui::ScrollArea::vertical()
        .id_salt(("diff-tab", view.source.id()))
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            agent_list(ui, ui.unique_id(), total, 1, total);
            let width = ui.available_width();
            let (canvas, _) = ui.allocate_exact_size(
                vec2(width, rows.height(line_h, hunk_h) + theme.space.s6),
                Sense::hover(),
            );
            let first = rows.first_visible(viewport.top(), line_h, hunk_h);
            let painter = ui.painter_at(canvas);
            for index in first..total {
                let top = canvas.top() + theme.space.s6 + rows.y_of(index, line_h, hunk_h);
                if top - canvas.top() > viewport.bottom() {
                    break;
                }
                match &rows.rows[index] {
                    DiffRow::Hunk {
                        index: hunk,
                        header,
                    } => {
                        let slot =
                            Rect::from_min_size(pos2(canvas.left(), top), vec2(width, hunk_h));
                        painter.text(
                            pos2(slot.left() + theme.space.s14, slot.center().y),
                            Align2::LEFT_CENTER,
                            header,
                            mono.clone(),
                            c.review,
                        );
                        let Some(hash) = rows.hunks.get(*hunk) else {
                            continue;
                        };
                        if !hunk_actions {
                            continue;
                        }
                        let at = pos2(slot.right() - theme.space.s14, slot.center().y);
                        let reference = HunkRef {
                            path: rows.path.clone(),
                            side: rows.side,
                            hash: hash.clone(),
                        };
                        let next = rows.hunk_starts.get(*hunk + 1).copied().unwrap_or(total);
                        let end = canvas.top() + theme.space.s6 + rows.y_of(next, line_h, hunk_h);
                        let loud = ui.rect_contains_pointer(Rect::from_min_max(
                            slot.min,
                            pos2(slot.right(), end),
                        )) || ["stage", "discard", "unstage"].iter().any(|verb| {
                            let id = ui.scope_id().with(format!("scm.hunk.{verb}:{hash}"));
                            ui.memory(|memory| memory.has_focus(id))
                        });
                        if rows.side == DiffSide::Unstaged {
                            let (clicked, width) = hunk_button(
                                ui,
                                theme,
                                at,
                                format!("scm.hunk.discard:{hash}"),
                                "Discard hunk",
                                true,
                                "repo.discard",
                                loud,
                            );
                            if clicked {
                                actions.push(DiffAction::Discard(reference.clone()));
                            }
                            let (clicked, _) = hunk_button(
                                ui,
                                theme,
                                pos2(at.x - width - theme.space.s6, at.y),
                                format!("scm.hunk.stage:{hash}"),
                                "Stage hunk",
                                false,
                                "repo.stage",
                                loud,
                            );
                            if clicked {
                                actions.push(DiffAction::Stage(reference));
                            }
                        } else {
                            let (clicked, _) = hunk_button(
                                ui,
                                theme,
                                at,
                                format!("scm.hunk.unstage:{hash}"),
                                "Unstage hunk",
                                false,
                                "repo.unstage",
                                loud,
                            );
                            if clicked {
                                actions.push(DiffAction::Unstage(reference));
                            }
                        }
                    }
                    DiffRow::Line {
                        kind,
                        old,
                        new,
                        text,
                    } => {
                        let slot =
                            Rect::from_min_size(pos2(canvas.left(), top), vec2(width, line_h));
                        let (fill, sign) = match kind {
                            LineKind::Add => (Some(c.on_panel(c.diff_add)), "+"),
                            LineKind::Del => (Some(c.on_panel(c.diff_del)), "-"),
                            LineKind::Context => (None, " "),
                            LineKind::Meta => (None, ""),
                        };
                        if let Some(fill) = fill {
                            painter.rect_filled(slot, 0.0, fill);
                        }
                        let number_ink = if fill.is_some() {
                            c.text_muted
                        } else {
                            c.text_disabled
                        };
                        let put = |value: Option<u32>, right: f32| {
                            if let Some(value) = value {
                                painter.text(
                                    pos2(right, slot.center().y),
                                    Align2::RIGHT_CENTER,
                                    value.to_string(),
                                    mono.clone(),
                                    number_ink,
                                );
                            }
                        };
                        put(*old, slot.left() + theme.space.s14 + number_w);
                        put(*new, slot.left() + theme.space.s14 + number_w * 2.0);
                        let clip = Rect::from_min_max(
                            pos2(slot.left() + text_left, slot.top()),
                            slot.right_bottom(),
                        );
                        let ink = match kind {
                            LineKind::Meta => c.text_muted,
                            _ => c.text,
                        };
                        let line = painter.with_clip_rect(clip);
                        line.text(
                            pos2(slot.left() + text_left, slot.center().y),
                            Align2::LEFT_CENTER,
                            sign,
                            mono.clone(),
                            ink,
                        );
                        line.text(
                            pos2(slot.left() + text_left + char_w * 2.0, slot.center().y),
                            Align2::LEFT_CENTER,
                            text,
                            mono.clone(),
                            ink,
                        );
                    }
                }
            }
        });
    scroll_bars(ui, area.id);
    actions
}
