use std::path::Path;

use egui::{Align2, CornerRadius, Rect, RichText, Sense, Ui, pos2, vec2};

use crate::drive::AgentControl;
use crate::editor::breadcrumbs::show_breadcrumbs;
use crate::editor::document::OpenError;
use crate::editor::state::Editor;
use crate::editor::view::{EditorOutput, EditorView};
use crate::icons::Icon;
use crate::ide::agent_id::path_hex;
use crate::ide::file_icons::{Entry, FileIcons};
use crate::kit::StateDot;
use crate::theme::{Theme, font_medium, font_regular};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VirtualId {
    Diff(u64),
    Head(forge_core::hydra::HeadId),
    Browser,
}

impl VirtualId {
    pub fn key(self) -> String {
        match self {
            VirtualId::Diff(hash) => format!("diff-{hash:016x}"),
            VirtualId::Head(head) => format!("head-{}", head.0),
            VirtualId::Browser => "browser".to_owned(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct VirtualTab {
    pub id: VirtualId,
    pub label: String,
    pub dot: Option<StateDot>,
    pub icon: Option<Icon>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabSel {
    File(usize),
    Virtual(VirtualId),
}

#[derive(Debug, Default)]
pub struct TabsOutput {
    pub editor: EditorOutput,
    pub activated: Option<usize>,
    pub close_requested: Option<usize>,
    pub reordered: bool,
    pub virtual_activated: Option<VirtualId>,
    pub virtual_closed: Option<VirtualId>,
}

pub struct Tabs {
    editors: Vec<Editor>,
    active: usize,
    virtuals: Vec<VirtualTab>,
    virtual_active: Option<VirtualId>,
    reveal_active: bool,
    drag: Option<usize>,
    revealed: Option<(usize, i32, usize)>,
}

const DRAG_EDGE: f32 = 28.0;
const DRAG_SCROLL_MAX: f32 = 18.0;

impl Tabs {
    pub fn new() -> Self {
        Self {
            editors: Vec::new(),
            active: 0,
            virtuals: Vec::new(),
            virtual_active: None,
            reveal_active: false,
            drag: None,
            revealed: None,
        }
    }

    pub fn open(&mut self, path: impl AsRef<Path>) -> Result<usize, OpenError> {
        let path = path.as_ref();
        if let Some(index) = self
            .editors
            .iter()
            .position(|e| e.document().path() == path)
        {
            self.active = index;
            self.virtual_active = None;
            self.reveal_active = true;
            return Ok(index);
        }
        let editor = Editor::open(path)?;
        self.editors.push(editor);
        self.active = self.editors.len() - 1;
        self.virtual_active = None;
        self.reveal_active = true;
        Ok(self.active)
    }

    pub fn push(&mut self, editor: Editor) -> usize {
        self.editors.push(editor);
        self.active = self.editors.len() - 1;
        self.virtual_active = None;
        self.reveal_active = true;
        self.active
    }

    pub fn selection(&self) -> TabSel {
        match self.virtual_active {
            Some(id) => TabSel::Virtual(id),
            None => TabSel::File(self.active),
        }
    }

    pub fn virtual_tabs(&self) -> &[VirtualTab] {
        &self.virtuals
    }

    pub fn has_virtual(&self, id: VirtualId) -> bool {
        self.virtuals.iter().any(|tab| tab.id == id)
    }

    pub fn open_virtual(&mut self, tab: VirtualTab, activate: bool) {
        let id = tab.id;
        match self.virtuals.iter_mut().find(|known| known.id == id) {
            Some(known) => *known = tab,
            None => self.virtuals.push(tab),
        }
        if activate {
            self.virtual_active = Some(id);
            self.reveal_active = true;
        }
    }

    pub fn select_virtual(&mut self, id: VirtualId) -> bool {
        if !self.has_virtual(id) {
            return false;
        }
        self.virtual_active = Some(id);
        self.reveal_active = true;
        true
    }

    pub fn close_virtual(&mut self, id: VirtualId) -> bool {
        let Some(index) = self.virtuals.iter().position(|tab| tab.id == id) else {
            return false;
        };
        self.virtuals.remove(index);
        if self.virtual_active == Some(id) {
            self.virtual_active = if self.editors.is_empty() {
                self.virtuals.get(index.saturating_sub(1)).map(|tab| tab.id)
            } else {
                None
            };
            self.reveal_active = true;
        }
        true
    }

    /// Insert an editor at `position` (past the end appends). `activate` focuses it; otherwise
    /// the tab that was active stays active.
    pub fn insert_at(&mut self, position: usize, editor: Editor, activate: bool) -> usize {
        let position = position.min(self.editors.len());
        self.editors.insert(position, editor);
        if activate {
            self.active = position;
            self.virtual_active = None;
            self.reveal_active = true;
        } else if self.active >= position && self.editors.len() > 1 {
            self.active += 1;
        }
        position
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn active_editor(&mut self) -> Option<&mut Editor> {
        self.editors.get_mut(self.active)
    }

    pub fn active_editor_ref(&self) -> Option<&Editor> {
        self.editors.get(self.active)
    }

    pub fn editor(&self, index: usize) -> Option<&Editor> {
        self.editors.get(index)
    }

    pub fn editor_mut(&mut self, index: usize) -> Option<&mut Editor> {
        self.editors.get_mut(index)
    }

    pub fn len(&self) -> usize {
        self.editors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.editors.is_empty()
    }

    pub fn activate_path(&mut self, path: &Path) -> Option<usize> {
        let index = self
            .editors
            .iter()
            .position(|editor| editor.document().path() == path)?;
        self.active = index;
        self.virtual_active = None;
        self.reveal_active = true;
        Some(index)
    }

    pub fn active_path(&self) -> Option<&Path> {
        self.editors
            .get(self.active)
            .map(|editor| editor.document().path())
    }

    pub fn editors(&self) -> &[Editor] {
        &self.editors
    }

    pub fn close(&mut self, index: usize) -> Option<Editor> {
        if index >= self.editors.len() {
            return None;
        }
        let editor = self.editors.remove(index);
        if self.active >= self.editors.len() {
            self.active = self.editors.len().saturating_sub(1);
        } else if self.active > index {
            self.active -= 1;
        }
        Some(editor)
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        project_root: Option<&Path>,
        icons: Option<&FileIcons>,
    ) -> TabsOutput {
        self.show_with(ui, theme, project_root, icons, &mut |_, _| {}, &mut |_| {})
    }

    pub fn show_with(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        project_root: Option<&Path>,
        icons: Option<&FileIcons>,
        body: &mut dyn FnMut(&mut Ui, VirtualId),
        under_strip: &mut dyn FnMut(&mut Ui),
    ) -> TabsOutput {
        let mut output = TabsOutput::default();
        if self.editors.is_empty() && self.virtuals.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("Open a file from the Explorer\nCtrl+N new file")
                        .color(theme.colors.text_muted)
                        .size(theme.text.small),
                );
            });
            return output;
        }
        self.tab_strip(ui, theme, project_root, icons, &mut output);
        under_strip(ui);
        if let Some(id) = self.virtual_active {
            body(ui, id);
        } else if let Some(editor) = self.editors.get_mut(self.active) {
            ui.add_space(theme.space.s2);
            let _ = show_breadcrumbs(ui, editor.document().path(), project_root, theme);
            ui.add_space(theme.space.s2);
            output.editor = EditorView::show(ui, editor, theme);
        }
        output
    }

    fn virtual_tab(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        tab: &VirtualTab,
        reveal: bool,
        output: &mut TabsOutput,
    ) {
        let active = self.virtual_active == Some(tab.id);
        let spec = TabSpec {
            label: &tab.label,
            active,
            dirty: false,
            dot: tab.dot,
            icon: tab.icon,
            file_icon: None,
        };
        let (_, response, close) = tab_chrome(ui, theme, &spec, ("virtual-tab", tab.id));
        let key = tab.id.key();
        AgentControl::tab(format!("editor.vtab:{key}"), &tab.label)
            .selected(active)
            .attach(ui, &response);
        if let Some(close) = &close {
            AgentControl::button(
                format!("editor.vtab.close:{key}"),
                format!("Close {}", tab.label),
            )
            .attach(ui, close);
        }
        if reveal && active {
            response.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
        }
        if response.clicked() {
            self.virtual_active = Some(tab.id);
            output.virtual_activated = Some(tab.id);
        }
        if response.middle_clicked() || pressed(close.as_ref()) {
            output.virtual_closed = Some(tab.id);
        }
    }

    fn tab_strip(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        project_root: Option<&Path>,
        icons: Option<&FileIcons>,
        output: &mut TabsOutput,
    ) {
        let height = theme.sizes.editor_strip;
        let strip = egui::Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), height));
        let icons = icons.filter(|icons| icons.is_active());
        let key = (
            self.active
                + self.virtual_active.map_or(0, |id| {
                    1 + self.virtuals.iter().position(|t| t.id == id).unwrap_or(0)
                }),
            strip.width().round() as i32,
            self.editors.len() + self.virtuals.len(),
        );
        let key_changed = self.revealed != Some(key);
        self.revealed = Some(key);
        let reveal = std::mem::take(&mut self.reveal_active) || key_changed;
        let mut rects: Vec<egui::Rect> = Vec::with_capacity(self.editors.len());
        let fade = ui.spacing().scroll.fade;
        ui.spacing_mut().scroll.fade.strength = 0.0;
        let scroll = egui::ScrollArea::horizontal()
            .id_salt("editor-tab-strip")
            .max_height(height)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(theme.space.s4, 0.0);
                    ui.add_space(theme.space.s8 - theme.space.s4);
                    for index in 0..self.editors.len() {
                        let editor = &self.editors[index];
                        let name = editor
                            .document()
                            .path()
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "untitled".to_owned());
                        let active = index == self.active && self.virtual_active.is_none();
                        let spec = TabSpec {
                            label: &name,
                            active,
                            dirty: editor.document().is_dirty(),
                            dot: None,
                            icon: None,
                            file_icon: icons,
                        };
                        let (rect, response, close) =
                            tab_chrome(ui, theme, &spec, ("editor-tab", editor.document().path()));
                        rects.push(rect);
                        let hex = path_hex(editor.document().path(), project_root);
                        AgentControl::tab(format!("editor.tab:{hex}"), &name)
                            .selected(active)
                            .attach(ui, &response);
                        if reveal && active {
                            response
                                .scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
                        }
                        if response.clicked() {
                            self.active = index;
                            self.virtual_active = None;
                            output.activated = Some(index);
                        }
                        if response.drag_started_by(egui::PointerButton::Primary) {
                            crate::drag_cancel::begin(
                                ui.ctx(),
                                crate::drag_cancel::editor_tabs(),
                                index as f32,
                            );
                            self.drag = Some(index);
                            self.active = index;
                            self.virtual_active = None;
                            output.activated = Some(index);
                        }
                        if let Some(close) = &close {
                            AgentControl::button(
                                format!("editor.tab.close:{hex}"),
                                format!("Close {name}"),
                            )
                            .attach(ui, close);
                        }
                        if response.middle_clicked() || pressed(close.as_ref()) {
                            output.close_requested = Some(index);
                        }
                    }
                    let virtuals = self.virtuals.clone();
                    for tab in &virtuals {
                        self.virtual_tab(ui, theme, tab, reveal, output);
                    }
                });
                self.drag_in_strip(ui, strip, &rects, output);
            });
        ui.spacing_mut().scroll.fade = fade;
        strip_fades(ui, theme, &scroll);
    }

    fn drag_in_strip(
        &mut self,
        ui: &mut Ui,
        strip: egui::Rect,
        rects: &[egui::Rect],
        output: &mut TabsOutput,
    ) {
        let Some(from) = self.drag else {
            return;
        };
        if let Some(start) =
            crate::drag_cancel::take_cancel(ui.ctx(), crate::drag_cancel::editor_tabs())
        {
            self.move_tab(from, start as usize);
            self.drag = None;
            output.reordered = true;
            return;
        }
        let pos = ui.input(|input| input.pointer.interact_pos());
        let Some(pos) = pos.filter(|_| ui.input(|input| input.pointer.any_down())) else {
            crate::drag_cancel::end(ui.ctx(), crate::drag_cancel::editor_tabs());
            self.drag = None;
            return;
        };
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        let last = rects.len().saturating_sub(1);
        let target = rects
            .iter()
            .position(|rect| pos.x < rect.right())
            .unwrap_or(last);
        if target != from && from < rects.len() {
            self.move_tab(from, target);
            self.drag = Some(target);
            output.reordered = true;
        }
        let speed = if pos.x < strip.left() + DRAG_EDGE {
            (strip.left() + DRAG_EDGE - pos.x).min(DRAG_EDGE) / DRAG_EDGE * DRAG_SCROLL_MAX
        } else if pos.x > strip.right() - DRAG_EDGE {
            -(pos.x - (strip.right() - DRAG_EDGE)).min(DRAG_EDGE) / DRAG_EDGE * DRAG_SCROLL_MAX
        } else {
            0.0
        };
        if speed != 0.0 {
            ui.scroll_with_delta(vec2(speed, 0.0));
            ui.ctx().request_repaint();
        }
    }

    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from >= self.editors.len() || to >= self.editors.len() || from == to {
            return;
        }
        let editor = self.editors.remove(from);
        self.editors.insert(to, editor);
        self.active = if self.active == from {
            to
        } else if from < self.active && self.active <= to {
            self.active - 1
        } else if to <= self.active && self.active < from {
            self.active + 1
        } else {
            self.active
        };
    }

    pub fn cycle(&mut self, forward: bool) -> Option<usize> {
        let count = self.editors.len();
        if count < 2 {
            return None;
        }
        self.active = if forward {
            (self.active + 1) % count
        } else {
            (self.active + count - 1) % count
        };
        self.virtual_active = None;
        self.reveal_active = true;
        Some(self.active)
    }
}

impl Default for Tabs {
    fn default() -> Self {
        Self::new()
    }
}

struct TabSpec<'a> {
    label: &'a str,
    active: bool,
    dirty: bool,
    dot: Option<StateDot>,
    icon: Option<Icon>,
    file_icon: Option<&'a FileIcons>,
}

fn strip_fades<R>(ui: &Ui, theme: &Theme, scroll: &egui::scroll_area::ScrollAreaOutput<R>) {
    let reach = theme.space.s22;
    let offset = scroll.state.clamped_offset().x;
    let hidden = scroll.content_size.x - scroll.inner_rect.width() - offset;
    let rect = scroll.inner_rect;
    let fill = theme.colors.panel;
    let clear = fill.gamma_multiply(0.0);
    if offset > 0.5 {
        let edge = egui::Rect::from_min_size(rect.min, vec2(reach, rect.height()));
        ui.painter().add(egui::Shape::gradient_rect(
            edge,
            egui::epaint::Direction::LeftToRight,
            [fill, clear],
        ));
    }
    if hidden > 0.5 {
        let edge = egui::Rect::from_min_size(
            egui::pos2(rect.right() - reach, rect.top()),
            vec2(reach, rect.height()),
        );
        ui.painter().add(egui::Shape::gradient_rect(
            edge,
            egui::epaint::Direction::RightToLeft,
            [fill, clear],
        ));
    }
}

fn pressed(close: Option<&egui::Response>) -> bool {
    close.is_some_and(|close| close.clicked() || close.middle_clicked())
}

fn tab_chrome(
    ui: &mut Ui,
    theme: &Theme,
    spec: &TabSpec<'_>,
    id: impl std::hash::Hash + std::fmt::Debug,
) -> (Rect, egui::Response, Option<egui::Response>) {
    let c = theme.colors;
    let font = if spec.active {
        font_medium(theme.text.button)
    } else {
        font_regular(theme.text.button)
    };
    let label_width = ui
        .painter()
        .layout_no_wrap(spec.label.to_owned(), font.clone(), c.text)
        .size()
        .x;
    let glyph = theme.sizes.icon_small;
    let dot = theme.sizes.chip_dot_large;
    let file_glyph = theme.sizes.icon_inline;
    let mut lead = 0.0;
    if spec.dot.is_some() {
        lead += dot + theme.space.s6;
    }
    if spec.icon.is_some() {
        lead += glyph + theme.space.s6;
    } else if spec.file_icon.is_some() {
        lead += file_glyph + theme.space.s6;
    }
    let pad = theme.space.s10;
    let width = pad + lead + label_width + theme.space.s8 + glyph + pad;
    let (slot, _) = ui.allocate_exact_size(vec2(width, theme.sizes.editor_strip), Sense::hover());
    let rect = Rect::from_center_size(slot.center(), vec2(width, theme.sizes.editor_tab));
    let response = ui.interact(rect, ui.scope_id().with(&id), Sense::click_and_drag());
    let close_rect = Rect::from_center_size(
        pos2(rect.right() - pad - glyph / 2.0, rect.center().y),
        vec2(theme.space.s16, theme.space.s16),
    );
    // A close button the strip's edge cuts through is a sliver that would close a file the
    // person barely sees, so it is offered only whole.
    let view = ui.clip_rect().x_range();
    let cut = view.intersects(close_rect.x_range())
        && !(view.min <= close_rect.left() + 0.5 && close_rect.right() <= view.max + 0.5);
    let close = (!cut).then(|| {
        ui.interact(
            close_rect,
            ui.scope_id().with((&id, "close")),
            Sense::click(),
        )
    });
    let over_close = close.as_ref().is_some_and(egui::Response::hovered);
    let hot = response.hovered() || over_close;
    let painter = ui.painter_at(rect);
    if spec.active {
        painter.rect_filled(rect, CornerRadius::same(theme.radii.r8), c.surface);
    } else if hot {
        painter.rect_filled(rect, CornerRadius::same(theme.radii.r8), c.hover);
    }
    let ink = if spec.active { c.text } else { c.text_muted };
    let mut x = rect.left() + pad;
    if let Some(state) = spec.dot {
        state.paint(&painter, pos2(x + dot / 2.0, rect.center().y), theme);
        x += dot + theme.space.s6;
    }
    if let Some(icon) = spec.icon {
        icon.paint(
            ui,
            Rect::from_min_size(pos2(x, rect.center().y - glyph / 2.0), vec2(glyph, glyph)),
            ink,
        );
        x += glyph + theme.space.s6;
    } else if let Some(icons) = spec.file_icon {
        if ui.is_rect_visible(rect) {
            let at = pos2(x, rect.center().y);
            icons.paint(
                &painter,
                theme,
                Entry::File(spec.label),
                at,
                file_glyph,
                false,
            );
        }
        x += file_glyph + theme.space.s6;
    }
    painter.text(
        pos2(x, rect.center().y),
        Align2::LEFT_CENTER,
        spec.label,
        font,
        ink,
    );
    if spec.dirty {
        painter.circle_filled(
            close_rect.center(),
            theme.sizes.chip_dot_small / 2.0,
            c.text_2,
        );
    } else if spec.active || hot {
        crate::icons::CLOSE.paint(
            ui,
            Rect::from_center_size(close_rect.center(), vec2(glyph, glyph)),
            if over_close { c.text } else { c.text_muted },
        );
    }
    (rect, response, close)
}
