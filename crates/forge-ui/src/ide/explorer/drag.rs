use std::path::{Path, PathBuf};

use egui::{CornerRadius, Key, LayerId, Order, Pos2, Rect, Stroke, Ui, vec2};

use super::ops::FileRequest;
use super::{Explorer, ExplorerAction};
use crate::theme::{Theme, font_regular};

pub(super) const EXPAND_AFTER_SECONDS: f64 = 0.6;
const EDGE: f32 = 28.0;
const EDGE_SPEED: f32 = 520.0;

pub(super) struct Drag {
    pub path: PathBuf,
    pub is_dir: bool,
    pub target: Option<PathBuf>,
    pub refused: Option<&'static str>,
    pub over: Option<(PathBuf, f64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Landing {
    Fine,
    SameFolder,
    IntoItself,
}

pub(super) fn landing(source: &Path, target: &Path) -> Landing {
    if target.starts_with(source) {
        Landing::IntoItself
    } else if source.parent() == Some(target) {
        Landing::SameFolder
    } else {
        Landing::Fine
    }
}

pub(super) fn drop_folder(
    rows: &[(PathBuf, Rect, bool)],
    list: Rect,
    root: &Path,
    pos: Pos2,
) -> Option<PathBuf> {
    if !list.contains(pos) {
        return None;
    }
    let hit = rows.iter().find(|(_, rect, _)| rect.contains(pos));
    Some(match hit {
        Some((path, _, true)) => path.clone(),
        Some((path, _, false)) => path.parent().unwrap_or(root).to_path_buf(),
        None => root.to_path_buf(),
    })
}

pub(super) fn edge_scroll(list: Rect, pos: Pos2, dt: f32) -> f32 {
    if pos.x < list.left() || pos.x > list.right() {
        return 0.0;
    }
    let from_top = pos.y - list.top();
    let from_bottom = list.bottom() - pos.y;
    if (0.0..EDGE).contains(&from_top) {
        -(1.0 - from_top / EDGE) * EDGE_SPEED * dt
    } else if (0.0..EDGE).contains(&from_bottom) {
        (1.0 - from_bottom / EDGE) * EDGE_SPEED * dt
    } else {
        0.0
    }
}

impl Explorer {
    pub(super) fn start_drag(&mut self, path: PathBuf, is_dir: bool) {
        if self.is_editing_name() || self.drag.is_some() {
            return;
        }
        self.drag = Some(Drag {
            path,
            is_dir,
            target: None,
            refused: None,
            over: None,
        });
    }

    pub(super) fn drag_wants_scroll(&self, ui: &Ui) -> Option<f32> {
        self.drag.as_ref()?;
        let list = self.list_rect?;
        let pos = ui.input(|input| input.pointer.hover_pos())?;
        let dt = ui.input(|input| input.stable_dt);
        let delta = edge_scroll(list, pos, dt);
        (delta != 0.0).then_some(delta)
    }

    pub(super) fn is_drop_target(&self, path: &Path) -> bool {
        self.drag
            .as_ref()
            .and_then(|drag| drag.target.as_deref())
            .is_some_and(|target| target == path)
    }

    pub(super) fn drag_active(&self) -> bool {
        self.drag.is_some()
    }

    pub(super) fn drive_drag(&mut self, ui: &mut Ui, theme: &Theme) -> Option<ExplorerAction> {
        let drag = self.drag.as_mut()?;
        let escape = ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape));
        if escape {
            self.drag = None;
            return None;
        }
        let (pos, released, down, time) = ui.input(|input| {
            (
                input.pointer.hover_pos(),
                input.pointer.primary_released(),
                input.pointer.primary_down(),
                input.time,
            )
        });
        let root = self.root.clone().unwrap_or_default();
        let folder = match (pos, self.list_rect) {
            (Some(pos), Some(list)) => drop_folder(&self.row_rects, list, &root, pos),
            _ => None,
        };
        drag.target = None;
        drag.refused = None;
        if let Some(folder) = &folder {
            match landing(&drag.path, folder) {
                Landing::Fine => drag.target = Some(folder.clone()),
                Landing::IntoItself => {
                    drag.refused = Some("A folder cannot be moved into itself.");
                }
                Landing::SameFolder => {}
            }
        }
        let hovered_dir = pos.and_then(|pos| {
            self.row_rects
                .iter()
                .find(|(_, rect, is_dir)| *is_dir && rect.contains(pos))
                .map(|(path, _, _)| path.clone())
        });
        let mut expand = None;
        match hovered_dir {
            Some(dir) if !self.expanded.contains(&dir) && dir != drag.path => {
                match &drag.over {
                    Some((over, since)) if *over == dir => {
                        if time - since >= EXPAND_AFTER_SECONDS {
                            expand = Some(dir);
                        }
                    }
                    _ => drag.over = Some((dir, time)),
                }
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(100));
            }
            _ => drag.over = None,
        }
        if let Some(dir) = expand {
            drag.over = None;
            self.expanded.insert(dir.clone());
            if !self.listings.contains_key(&dir) {
                self.request_scan(&dir);
            }
            self.send_watch_list();
        }
        let drag = self.drag.as_ref()?;
        self.paint_ghost(ui, theme, drag, pos);
        ui.ctx().set_cursor_icon(if drag.refused.is_some() {
            egui::CursorIcon::NotAllowed
        } else {
            egui::CursorIcon::Grabbing
        });
        if released || !down {
            let drag = self.drag.take()?;
            if let Some(message) = drag.refused {
                self.ops.error = Some(message.to_owned());
                return None;
            }
            let target = drag.target?;
            return self.begin_move(drag.path, drag.is_dir, &target);
        }
        ui.ctx().request_repaint();
        None
    }

    fn paint_ghost(&self, ui: &Ui, theme: &Theme, drag: &Drag, pos: Option<Pos2>) {
        let Some(pos) = pos else {
            return;
        };
        let c = theme.colors;
        let name = drag
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let painter = ui.ctx().layer_painter(LayerId::new(
            Order::Tooltip,
            ui.scope_id().with("explorer-drag"),
        ));
        let font = font_regular(theme.text.small);
        let galley = painter.layout_no_wrap(name, font, c.text_strong);
        let at = pos + vec2(theme.space.s12, theme.space.s12);
        let rect =
            Rect::from_min_size(at, galley.size()).expand2(vec2(theme.space.s6, theme.space.s4));
        painter.rect(
            rect,
            CornerRadius::same(theme.radii.r6),
            c.surface_2,
            Stroke::new(1.0, c.border_strong),
            egui::StrokeKind::Inside,
        );
        painter.galley(at, galley, c.text_strong);
    }

    fn begin_move(&mut self, from: PathBuf, is_dir: bool, target: &Path) -> Option<ExplorerAction> {
        let name = from.file_name()?.to_owned();
        let to = target.join(&name);
        let lower = name.to_string_lossy().to_lowercase();
        let clash = self.listings.get(target).is_some_and(|listing| {
            listing
                .entries
                .iter()
                .any(|entry| entry.name.to_lowercase() == lower)
        });
        if clash {
            self.ask_replace(from, to, is_dir);
            return None;
        }
        self.ops.error = None;
        self.ops.waiting = true;
        Some(ExplorerAction::File(FileRequest::Move { from, to, is_dir }))
    }
}
