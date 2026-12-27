use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Align2, Color32, CornerRadius, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
    pos2, vec2,
};

use forge_core::hydra::{HeadDiff, HeadId};

use super::patch::{self, FileSection, PatchRow};
use crate::drive::AgentControl;
use crate::drive::mark::{agent_list, scroll_bars};
use crate::ide::agent_id::fnv_hex;
use crate::ide::diff_tab::LineKind;
use crate::settings::kit::{self, Btn, Check};
use crate::syntax::HighlightedCode;
use crate::theme::{Theme, font_regular, font_semibold};

pub const FOLD_ALL: &str = "Fold all";
pub const UNFOLD_ALL: &str = "Unfold all";
pub const OPEN_FOLDER: &str = "Open folder";
pub const TOO_LARGE: &str = "Diff too large; open the folder for the full diff.";
const LIST_MIN: f32 = 460.0;
const HIGHLIGHT_LINES: usize = 2_000;

#[derive(Clone, Debug, Default)]
pub struct DiffMarks {
    viewed: HashMap<String, u64>,
    folded: HashSet<String>,
}

impl DiffMarks {
    fn is_viewed(&self, file: &FileSection) -> bool {
        self.viewed.get(&file.path) == Some(&file.hash)
    }

    fn set_viewed(&mut self, file: &FileSection, on: bool) {
        if on {
            self.viewed.insert(file.path.clone(), file.hash);
            self.folded.insert(file.path.clone());
        } else {
            self.viewed.remove(&file.path);
            self.folded.remove(&file.path);
        }
    }

    fn forget_changed(&mut self, files: &[FileSection]) {
        for file in files {
            if self
                .viewed
                .get(&file.path)
                .is_some_and(|hash| *hash != file.hash)
            {
                self.set_viewed(file, false);
            }
        }
    }
}

pub type SharedMarks = Arc<Mutex<DiffMarks>>;

#[derive(Clone, Debug)]
pub struct DiffViewState {
    diff: HeadDiff,
    sections: Vec<FileSection>,
    code: HashMap<usize, Arc<HighlightedCode>>,
    marks: SharedMarks,
    scope: &'static str,
    selected: usize,
    jump: Option<usize>,
    scrolled: f32,
    role: Option<String>,
    branch: Option<String>,
}

impl DiffViewState {
    pub fn new(diff: HeadDiff) -> Self {
        Self {
            sections: patch::sections(&diff.patch, &diff.files),
            diff,
            code: HashMap::new(),
            marks: SharedMarks::default(),
            scope: "head.diff",
            selected: 0,
            jump: None,
            scrolled: 0.0,
            role: None,
            branch: None,
        }
    }

    /// [`Self::with_head_row`], with the agent's name in place of its id where known.
    pub fn with_head(self, head: &crate::heads::model::HeadUi) -> Self {
        let mut view = self.with_head_row(&head.row);
        view.role = Some(head.role_word().to_owned());
        view
    }

    pub fn with_head_row(mut self, row: &forge_core::hydra::HeadRow) -> Self {
        self.role = Some(row.role.as_str().to_owned());
        self.branch = row.branch.clone();
        self
    }

    pub fn with_marks(mut self, marks: SharedMarks) -> Self {
        marks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .forget_changed(&self.sections);
        self.marks = marks;
        self
    }

    pub fn in_scope(mut self, scope: &'static str) -> Self {
        self.scope = scope;
        self
    }

    pub fn files(&self) -> &[forge_core::hydra::HeadDiffFile] {
        &self.diff.files
    }

    pub fn patch(&self) -> &str {
        &self.diff.patch
    }

    pub fn truncated(&self) -> bool {
        self.diff.truncated
    }

    pub fn head(&self) -> HeadId {
        self.diff.head
    }

    pub fn show_file(&mut self, path: &str) {
        let Some(index) = self.sections.iter().position(|file| file.path == path) else {
            return;
        };
        self.marks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .folded
            .remove(path);
        self.selected = index;
        self.jump = Some(index);
    }

    pub fn viewed(&self) -> usize {
        let marks = self.marks.lock().unwrap_or_else(PoisonError::into_inner);
        self.sections
            .iter()
            .filter(|file| marks.is_viewed(file))
            .count()
    }

    fn code(&mut self, index: usize) -> Arc<HighlightedCode> {
        let file = &self.sections[index];
        Arc::clone(self.code.entry(index).or_insert_with(|| {
            let source: String = file
                .rows
                .iter()
                .map(|row| match row {
                    PatchRow::Line { text, .. } => format!("{text}\n"),
                    PatchRow::Fold(_) => "\n".to_owned(),
                })
                .collect();
            let language = crate::syntax::language_for_path(std::path::Path::new(&file.path));
            Arc::new(crate::syntax::highlight_source(
                language.unwrap_or_default(),
                &source,
                Some(HIGHLIGHT_LINES),
            ))
        }))
    }
}

pub fn show_diff_view(ui: &mut Ui, theme: &Theme, view: &mut DiffViewState) -> bool {
    let c = theme.colors;
    let mut close = false;
    ui.add_space(theme.space.s6);
    ui.horizontal(|ui| {
        ui.add_space(theme.space.s18);
        let back = ui.add(
            egui::Button::new(
                RichText::new("← Back")
                    .font(font_regular(theme.text.meta))
                    .color(c.text_muted),
            )
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE),
        );
        AgentControl::button(format!("head.diff.back:{}", view.diff.head.0), "Back")
            .attach(ui, &back);
        if back.clicked() {
            close = true;
        }
        let mut title = format!("Head {}", view.diff.head.0);
        if let Some(role) = &view.role {
            title.push_str(" · ");
            title.push_str(role);
        }
        if let Some(branch) = &view.branch {
            title.push_str(" · ");
            title.push_str(branch);
        }
        ui.label(
            RichText::new(title)
                .font(font_semibold(theme.text.dense))
                .color(c.text),
        );
        ui.label(
            RichText::new("Read only. The lead merges.")
                .font(font_regular(theme.text.meta))
                .color(c.text_muted),
        );
    });
    ui.add_space(theme.space.s4);
    show_diff_body(ui, theme, view, false);
    close
}

struct Metrics {
    line: f32,
    fold: f32,
    head: f32,
    gap: f32,
    char_w: f32,
    number_w: f32,
    code_x: f32,
}

impl Metrics {
    fn of(ui: &Ui, theme: &Theme) -> Self {
        let mono = egui::FontId::monospace(theme.text.mono);
        let char_w = ui
            .painter()
            .layout_no_wrap("0".to_owned(), mono, theme.colors.text)
            .size()
            .x;
        let number_w = char_w * 4.0;
        Metrics {
            line: theme.text.editor_line,
            fold: theme.text.editor_line + theme.space.s4,
            head: theme.sizes.button + theme.space.s4,
            gap: theme.space.s8,
            char_w,
            number_w,
            code_x: theme.space.s6 + number_w * 2.0 + theme.space.s12,
        }
    }

    fn body(&self, file: &FileSection) -> f32 {
        file.y_of(file.rows.len(), self.line, self.fold)
    }
}

pub fn show_diff_body(ui: &mut Ui, theme: &Theme, view: &mut DiffViewState, folder: bool) -> bool {
    let c = theme.colors;
    let marks = Arc::clone(&view.marks);
    let mut marks = marks.lock().unwrap_or_else(PoisonError::into_inner);
    let mut open_folder = false;
    let area = Rect::from_min_max(
        ui.cursor().min + vec2(theme.space.s12, 0.0),
        ui.max_rect().max - vec2(theme.space.s12, 0.0),
    );
    let bar = Rect::from_min_size(area.min, vec2(area.width(), theme.sizes.button));
    let all_folded = !view.sections.is_empty()
        && view
            .sections
            .iter()
            .all(|file| marks.folded.contains(&file.path));
    kit::in_cell(ui, bar, "bar", Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        if folder
            && Btn::new(&format!("{}.folder", view.scope), OPEN_FOLDER)
                .small()
                .clicked(ui, theme)
        {
            open_folder = true;
        }
        let label = if all_folded { UNFOLD_ALL } else { FOLD_ALL };
        if Btn::new(&format!("{}.fold_all", view.scope), label)
            .small()
            .quiet()
            .clicked(ui, theme)
        {
            for file in &view.sections {
                if all_folded {
                    marks.folded.remove(&file.path);
                } else {
                    marks.folded.insert(file.path.clone());
                }
            }
        }
        let count = view.sections.len();
        let viewed = view
            .sections
            .iter()
            .filter(|file| marks.is_viewed(file))
            .count();
        let mut job = LayoutJob::default();
        job.append(
            &format!(
                "{count} {} changed",
                if count == 1 { "file" } else { "files" }
            ),
            0.0,
            TextFormat::simple(font_semibold(theme.text.dense), c.text),
        );
        job.append(
            &format!("{viewed} of {count} viewed"),
            theme.space.s10,
            TextFormat::simple(font_regular(theme.text.dense), c.text_muted),
        );
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.add(egui::Label::new(job).truncate());
        });
    });
    let mut top = bar.bottom() + theme.space.s6;
    ui.painter()
        .hline(ui.max_rect().x_range(), top, Stroke::new(1.0, c.border));
    top += theme.space.s8;
    if view.diff.truncated {
        crate::elide::paint_left(
            ui.painter(),
            pos2(area.left(), top + theme.space.s8),
            TOO_LARGE,
            font_regular(theme.text.small),
            c.warn,
            area.width(),
        );
        top += theme.space.s22;
    }
    let below = Rect::from_min_max(pos2(area.left(), top), area.max);
    let pages = if below.width() >= LIST_MIN {
        let list_w = (below.width() * 0.28).clamp(130.0, 190.0);
        let list = Rect::from_min_size(below.min, vec2(list_w, below.height()));
        file_list(ui, theme, view, &mut marks, list);
        Rect::from_min_max(pos2(list.right() + theme.space.s10, below.top()), below.max)
    } else {
        below
    };
    file_page(ui, theme, view, &mut marks, pages);
    open_folder
}

fn child(ui: &mut Ui, rect: Rect, salt: &str) -> Ui {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(salt)
            .max_rect(rect)
            .layout(Layout::top_down(Align::LEFT)),
    );
    child.shrink_clip_rect(rect);
    child
}

fn split_path(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn counts(ui: &Ui, theme: &Theme, right: egui::Pos2, added: u32, removed: u32) -> f32 {
    let font = egui::FontId::monospace(theme.text.micro);
    let minus = ui.painter().text(
        right,
        Align2::RIGHT_CENTER,
        format!("−{removed}"),
        font.clone(),
        theme.colors.error,
    );
    ui.painter()
        .text(
            pos2(minus.left() - theme.space.s6, right.y),
            Align2::RIGHT_CENTER,
            format!("+{added}"),
            font,
            theme.colors.ok,
        )
        .left()
}

fn file_list(
    ui: &mut Ui,
    theme: &Theme,
    view: &mut DiffViewState,
    marks: &mut DiffMarks,
    rect: Rect,
) {
    let c = theme.colors;
    let row_h = theme.sizes.button + theme.space.s12;
    let mut list = child(ui, rect, "files");
    list.spacing_mut().item_spacing.y = theme.space.s2;
    let total = view.sections.len();
    let area = egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(&mut list, row_h, total, |ui, range| {
            agent_list(
                ui,
                ui.unique_id(),
                total,
                range.start + 1,
                range.end.min(total),
            );
            for index in range {
                let file = &view.sections[index];
                let active = index == view.selected;
                let (row, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
                let fill = if active {
                    c.selected
                } else if response.hovered() {
                    c.hover
                } else {
                    Color32::TRANSPARENT
                };
                ui.painter()
                    .rect_filled(row, CornerRadius::same(theme.radii.r7), fill);
                let (folder, name) = split_path(&file.path);
                let left = row.left() + theme.space.s8;
                let right = row.right() - theme.space.s8;
                let first = row.top() + row_h * 0.32;
                let from = counts(ui, theme, pos2(right, first), file.added, file.removed);
                let ink = if marks.is_viewed(file) && !active {
                    c.text_muted
                } else {
                    c.text
                };
                let cut = crate::elide::paint_left(
                    ui.painter(),
                    pos2(left, first),
                    name,
                    font_regular(theme.text.dense),
                    ink,
                    from - theme.space.s6 - left,
                );
                let cut_folder = crate::elide::paint_left(
                    ui.painter(),
                    pos2(left, row.top() + row_h * 0.7),
                    folder,
                    font_regular(theme.text.meta),
                    if active { c.text_2 } else { c.text_muted },
                    right - left,
                );
                AgentControl::row(
                    format!("{}.file:{}", view.scope, fnv_hex(file.path.as_bytes())),
                    file.path.as_str(),
                )
                .selected(active)
                .attach(ui, &response);
                if response.clicked() {
                    marks.folded.remove(&file.path);
                    view.selected = index;
                    view.jump = Some(index);
                }
                if cut || cut_folder {
                    response.on_hover_text(&file.path);
                }
            }
        });
    scroll_bars(&list, area.id);
}

fn file_page(
    ui: &mut Ui,
    theme: &Theme,
    view: &mut DiffViewState,
    marks: &mut DiffMarks,
    rect: Rect,
) {
    let m = Metrics::of(ui, theme);
    let mut tops = Vec::with_capacity(view.sections.len());
    let mut height = 0.0;
    let mut longest = 0;
    for file in &view.sections {
        tops.push(height);
        let open = !marks.folded.contains(&file.path) && !file.rows.is_empty();
        height += m.head + m.gap;
        if open {
            height += m.body(file) + theme.space.s4;
            longest = longest.max(file.longest);
        }
    }
    let mut page = child(ui, rect, "page");
    page.spacing_mut().scroll.fade.strength = 0.0;
    let width = rect.width().max(m.code_x + (longest + 4) as f32 * m.char_w);
    let mut area = egui::ScrollArea::both()
        .id_salt((view.scope, view.diff.head))
        .auto_shrink([false, false]);
    let jumped = view.jump.take();
    if let Some(index) = jumped
        && let Some(top) = tops.get(index)
    {
        area = area.vertical_scroll_offset(*top);
    }
    let total = view.sections.len();
    let shown = area.show_viewport(&mut page, |ui, seen| {
        agent_list(ui, ui.unique_id(), total, 1, total);
        let (canvas, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let x = canvas.left() + seen.left();
        let window = Rect::from_min_size(pos2(x, canvas.top() + seen.top()), seen.size());
        for index in 0..total {
            let file = &view.sections[index];
            let open = !marks.folded.contains(&file.path) && !file.rows.is_empty();
            let top = canvas.top() + tops[index];
            let body = if open {
                m.body(file) + theme.space.s4
            } else {
                0.0
            };
            let card = Rect::from_min_size(pos2(x, top), vec2(seen.width(), m.head + body));
            if card.bottom() < window.top() {
                continue;
            }
            if card.top() > window.bottom() {
                break;
            }
            let head_top = window.top().max(top).min(card.bottom() - m.head);
            let head = Rect::from_min_size(pos2(x, head_top), vec2(card.width(), m.head));
            if open {
                let code = view.code(index);
                let clip = Rect::from_min_max(head.left_bottom(), card.right_bottom());
                file_rows(
                    ui,
                    theme,
                    &m,
                    &view.sections[index],
                    &code,
                    card,
                    clip,
                    seen.left(),
                );
            }
            file_head(ui, theme, view, marks, index, head, open);
            ui.painter().rect_stroke(
                card,
                CornerRadius::same(theme.radii.r10),
                Stroke::new(1.0, theme.colors.border),
                StrokeKind::Inside,
            );
        }
    });
    let offset = shown.state.clamped_offset().y;
    if jumped.is_none() && (offset - view.scrolled).abs() > 0.5 {
        let at = tops.partition_point(|top| *top <= offset + m.head);
        view.selected = at.saturating_sub(1);
    }
    view.scrolled = offset;
    scroll_bars(&page, shown.id);
}

#[allow(clippy::too_many_arguments)]
fn file_rows(
    ui: &Ui,
    theme: &Theme,
    m: &Metrics,
    file: &FileSection,
    code: &HighlightedCode,
    card: Rect,
    clip: Rect,
    scrolled_x: f32,
) {
    let c = theme.colors;
    let painter = ui.painter_at(clip.intersect(ui.clip_rect()));
    let origin = card.top() + m.head;
    let first = file.first_visible(painter.clip_rect().top() - origin, m.line, m.fold);
    let mono = egui::FontId::monospace(theme.text.mono);
    let code_clip = Rect::from_min_max(
        pos2(card.left() + m.code_x, clip.top()),
        clip.right_bottom(),
    );
    let code_painter = painter.with_clip_rect(code_clip.intersect(painter.clip_rect()));
    for index in first..file.rows.len() {
        let top = origin + file.y_of(index, m.line, m.fold);
        if top > painter.clip_rect().bottom() {
            break;
        }
        match &file.rows[index] {
            PatchRow::Fold(count) => {
                let slot = Rect::from_min_size(pos2(card.left(), top), vec2(card.width(), m.fold));
                painter.rect_filled(slot, 0.0, c.bg);
                painter.text(
                    pos2(card.left() + m.code_x, slot.center().y),
                    Align2::LEFT_CENTER,
                    format!(
                        "{count} unchanged {}",
                        if *count == 1 { "line" } else { "lines" }
                    ),
                    font_regular(theme.text.small),
                    c.text_muted,
                );
            }
            PatchRow::Line {
                kind,
                old,
                new,
                text,
            } => {
                let slot = Rect::from_min_size(pos2(card.left(), top), vec2(card.width(), m.line));
                let (fill, sign, sign_ink) = match kind {
                    LineKind::Add => (Some(c.on_panel(c.diff_add)), "+", c.ok),
                    LineKind::Del => (Some(c.on_panel(c.diff_del)), "-", c.error),
                    LineKind::Context | LineKind::Meta => (None, " ", c.text_muted),
                };
                if let Some(fill) = fill {
                    painter.rect_filled(slot, 0.0, fill);
                }
                let mut right = card.left() + theme.space.s6;
                for number in [old, new] {
                    right += m.number_w;
                    if let Some(number) = number {
                        painter.text(
                            pos2(right, slot.center().y),
                            Align2::RIGHT_CENTER,
                            number,
                            mono.clone(),
                            c.text_muted,
                        );
                    }
                }
                let mut job = LayoutJob::default();
                job.append(
                    &format!("{sign} "),
                    0.0,
                    TextFormat::simple(mono.clone(), sign_ink),
                );
                let spans = code.lines.get(index).map(|line| line.spans.as_slice());
                let coloured = !code.plain && *kind != LineKind::Meta;
                match spans.filter(|spans| coloured && !spans.is_empty()) {
                    Some(spans) => {
                        for span in spans {
                            job.append(
                                text.get(span.start..span.end).unwrap_or_default(),
                                0.0,
                                TextFormat::simple(
                                    mono.clone(),
                                    crate::editor::token_color(span.token, theme),
                                ),
                            );
                        }
                    }
                    None => job.append(
                        text,
                        0.0,
                        TextFormat::simple(
                            mono.clone(),
                            if *kind == LineKind::Meta {
                                c.text_muted
                            } else {
                                c.text
                            },
                        ),
                    ),
                }
                let galley = code_painter.layout_job(job);
                code_painter.galley(
                    pos2(
                        card.left() + m.code_x - scrolled_x,
                        slot.center().y - galley.size().y / 2.0,
                    ),
                    galley,
                    c.text,
                );
            }
        }
    }
}

fn file_head(
    ui: &mut Ui,
    theme: &Theme,
    view: &DiffViewState,
    marks: &mut DiffMarks,
    index: usize,
    rect: Rect,
    open: bool,
) {
    let c = theme.colors;
    let file = &view.sections[index];
    let key = fnv_hex(file.path.as_bytes());
    let foldable = !file.rows.is_empty();
    let response = ui.interact(
        rect,
        ui.scope_id().with(("fold", index)),
        if foldable {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let radius = theme.radii.r10;
    let corners = if open {
        CornerRadius {
            nw: radius,
            ne: radius,
            sw: 0,
            se: 0,
        }
    } else {
        CornerRadius::same(radius)
    };
    ui.painter().rect_filled(rect, 0.0, c.panel);
    ui.painter().rect_filled(
        rect,
        corners,
        if foldable && response.hovered() {
            c.hover
        } else {
            c.surface
        },
    );
    let mid = rect.center().y;
    let mut left = rect.left() + theme.space.s10;
    if foldable {
        let label = if open { "Fold" } else { "Unfold" };
        AgentControl::button(
            format!("{}.fold:{key}", view.scope),
            format!("{label} {}", file.path),
        )
        .attach(ui, &response);
        let side = theme.sizes.icon_small;
        let icon = if open {
            crate::icons::CHEVRON_DOWN
        } else {
            crate::icons::CHEVRON_RIGHT
        };
        icon.paint(
            ui,
            Rect::from_center_size(pos2(left + side / 2.0, mid), vec2(side, side)),
            c.text_muted,
        );
        left += side + theme.space.s6;
    }
    let viewed = marks.is_viewed(file);
    let check_w = kit::text_width(ui, "Viewed", font_regular(theme.text.dense))
        + theme.sizes.check_box
        + theme.space.s8;
    let check = Rect::from_min_max(
        pos2(rect.right() - theme.space.s10 - check_w, rect.top()),
        pos2(rect.right() - theme.space.s10, rect.bottom()),
    );
    let ticked = kit::in_cell(
        ui,
        check,
        ("viewed", index),
        Layout::left_to_right(Align::Center),
        |ui| {
            Check::new(
                &format!("{}.viewed:{key}", view.scope),
                &format!("Viewed {}", file.path),
                viewed,
            )
            .text("Viewed")
            .show(ui, theme)
        },
    );
    let mut right = counts(
        ui,
        theme,
        pos2(check.left() - theme.space.s12, mid),
        file.added,
        file.removed,
    ) - theme.space.s10;
    if let Some(note) = file.note {
        right = ui
            .painter()
            .text(
                pos2(right, mid),
                Align2::RIGHT_CENTER,
                note,
                font_regular(theme.text.meta),
                c.text_muted,
            )
            .left()
            - theme.space.s10;
    }
    let (folder, name) = split_path(&file.path);
    let mut job = LayoutJob::default();
    if !folder.is_empty() {
        job.append(
            &format!("{folder}/"),
            0.0,
            TextFormat::simple(font_regular(theme.text.dense), c.text_muted),
        );
    }
    job.append(
        name,
        0.0,
        TextFormat::simple(font_semibold(theme.text.dense), c.text),
    );
    let galley = ui.painter().layout_job(job);
    let room = right - left;
    if galley.size().x <= room {
        ui.painter()
            .galley(pos2(left, mid - galley.size().y / 2.0), galley, c.text);
    } else {
        let galley = crate::elide::middle(
            ui.painter(),
            &file.path,
            font_semibold(theme.text.dense),
            c.text,
            room.max(0.0),
        );
        ui.painter()
            .galley(pos2(left, mid - galley.size().y / 2.0), galley, c.text);
    }
    if ticked {
        marks.set_viewed(file, !viewed);
    } else if foldable && response.clicked() && !marks.folded.remove(&file.path) {
        marks.folded.insert(file.path.clone());
    }
}
