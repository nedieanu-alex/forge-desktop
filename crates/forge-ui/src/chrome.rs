use egui::{CursorIcon, Pos2, Rect, ResizeDirection, Sense, Ui, ViewportCommand};

pub const RESIZE_BORDER: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowButton {
    Minimize,
    Maximize,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromeRegion {
    Content,
    Drag,
    Resize(ResizeDirection),
    WindowButton(WindowButton),
}

#[derive(Clone, Copy, Debug)]
pub struct ChromeLayout<'a> {
    pub window: Rect,
    pub title_bar: Rect,
    pub window_buttons: [Rect; 3],
    pub controls: &'a [Rect],
}

pub fn region_at(pos: Pos2, layout: &ChromeLayout<'_>, maximized: bool) -> ChromeRegion {
    for (index, rect) in layout.window_buttons.iter().enumerate() {
        if rect.contains(pos) {
            return ChromeRegion::WindowButton(match index {
                0 => WindowButton::Minimize,
                1 => WindowButton::Maximize,
                _ => WindowButton::Close,
            });
        }
    }
    if let Some(direction) = resize_direction_at(pos, layout.window, maximized) {
        return ChromeRegion::Resize(direction);
    }
    if layout.title_bar.contains(pos) && !layout.controls.iter().any(|rect| rect.contains(pos)) {
        return ChromeRegion::Drag;
    }
    ChromeRegion::Content
}

pub fn resize_direction_at(pos: Pos2, window: Rect, maximized: bool) -> Option<ResizeDirection> {
    if maximized || !window.contains(pos) {
        return None;
    }
    let b = RESIZE_BORDER;
    let corner = b * 2.0;
    let west = pos.x < window.left() + b;
    let east = pos.x >= window.right() - b;
    let north = pos.y < window.top() + b;
    let south = pos.y >= window.bottom() - b;
    if west && pos.y < window.top() + corner {
        return Some(ResizeDirection::NorthWest);
    }
    if east && pos.y < window.top() + corner {
        return Some(ResizeDirection::NorthEast);
    }
    if west && pos.y >= window.bottom() - corner {
        return Some(ResizeDirection::SouthWest);
    }
    if east && pos.y >= window.bottom() - corner {
        return Some(ResizeDirection::SouthEast);
    }
    match (west, east, north, south) {
        (true, _, _, _) => Some(ResizeDirection::West),
        (_, true, _, _) => Some(ResizeDirection::East),
        (_, _, true, _) => Some(ResizeDirection::North),
        (_, _, _, true) => Some(ResizeDirection::South),
        _ => None,
    }
}

pub fn resize_rects(window: Rect) -> [(ResizeDirection, Rect); 8] {
    let b = RESIZE_BORDER;
    let c = b * 2.0;
    let left = window.left();
    let right = window.right();
    let top = window.top();
    let bottom = window.bottom();
    [
        (
            ResizeDirection::NorthWest,
            Rect::from_min_max(window.min, egui::pos2(left + c, top + c)),
        ),
        (
            ResizeDirection::North,
            Rect::from_min_max(egui::pos2(left + c, top), egui::pos2(right - c, top + b)),
        ),
        (
            ResizeDirection::NorthEast,
            Rect::from_min_max(egui::pos2(right - c, top), egui::pos2(right, top + c)),
        ),
        (
            ResizeDirection::East,
            Rect::from_min_max(
                egui::pos2(right - b, top + c),
                egui::pos2(right, bottom - c),
            ),
        ),
        (
            ResizeDirection::SouthEast,
            Rect::from_min_max(egui::pos2(right - c, bottom - c), window.max),
        ),
        (
            ResizeDirection::South,
            Rect::from_min_max(
                egui::pos2(left + c, bottom - b),
                egui::pos2(right - c, bottom),
            ),
        ),
        (
            ResizeDirection::SouthWest,
            Rect::from_min_max(egui::pos2(left, bottom - c), egui::pos2(left + c, bottom)),
        ),
        (
            ResizeDirection::West,
            Rect::from_min_max(egui::pos2(left, top + c), egui::pos2(left + b, bottom - c)),
        ),
    ]
}

fn cursor(direction: ResizeDirection) -> CursorIcon {
    match direction {
        ResizeDirection::North => CursorIcon::ResizeNorth,
        ResizeDirection::South => CursorIcon::ResizeSouth,
        ResizeDirection::East => CursorIcon::ResizeEast,
        ResizeDirection::West => CursorIcon::ResizeWest,
        ResizeDirection::NorthEast => CursorIcon::ResizeNorthEast,
        ResizeDirection::SouthEast => CursorIcon::ResizeSouthEast,
        ResizeDirection::NorthWest => CursorIcon::ResizeNorthWest,
        ResizeDirection::SouthWest => CursorIcon::ResizeSouthWest,
    }
}

pub fn handle_resize(ui: &mut Ui, window: Rect, maximized: bool) {
    if maximized {
        return;
    }
    for (index, (direction, rect)) in resize_rects(window).into_iter().enumerate() {
        let response = ui.interact(
            rect,
            ui.scope_id().with(("forge-window-resize", index)),
            Sense::drag(),
        );
        crate::drive::view_only(ui, &response, "window edge");
        if response.hovered() || response.dragged() {
            ui.ctx().set_cursor_icon(cursor(direction));
        }
        if response.drag_started() {
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::BeginResize(direction));
        }
    }
}
