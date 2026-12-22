use egui::{Context, Id, Rect, Sense};

use crate::drive::mark::view_only;
use crate::theme::Theme;

/// Dims the whole window behind a centred dialog. Clicks are taken only inside `block`, the screen's own area, so the title bar stays usable.
#[allow(deprecated)]
pub fn dim(ctx: &Context, theme: &Theme, id: Id, block: Rect) {
    let screen = ctx.input(|input| input.viewport_rect());
    crate::kit::popup_area(id)
        .sense(Sense::hover())
        .fixed_pos(block.min)
        .show(ctx, |ui| {
            ui.painter().rect_filled(screen, 0, theme.colors.shadow);
            let response = ui.allocate_rect(block, Sense::click());
            view_only(ui, &response, "Dialog backdrop");
        });
}
