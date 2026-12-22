use std::path::{Path, PathBuf};

use egui::{RichText, Sense, Stroke, Ui, vec2};

use crate::drive::AgentControl;
use crate::theme::Theme;

pub fn show_breadcrumbs(
    ui: &mut Ui,
    path: &Path,
    project_root: Option<&Path>,
    theme: &Theme,
) -> Option<PathBuf> {
    let display = project_root
        .and_then(|root| path.strip_prefix(root).ok())
        .unwrap_or(path);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, theme.sizes.breadcrumb), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme.colors.hover),
    );
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.spacing_mut().item_spacing.x = theme.space.s4;
    row.add_space(theme.space.s16);
    let mut clicked = None;
    let mut prefix = PathBuf::new();
    let count = display.components().count();
    for (index, component) in display.components().enumerate() {
        prefix.push(component.as_os_str());
        let text = component.as_os_str().to_string_lossy();
        let link = row.link(
            RichText::new(&*text)
                .color(theme.colors.text_muted)
                .size(theme.text.meta),
        );
        AgentControl::link(format!("editor.crumb:{index}"), &*text).attach(&row, &link);
        if link.clicked() {
            clicked = Some(prefix.clone());
        }
        if index + 1 < count {
            row.label(
                RichText::new("›")
                    .color(theme.colors.text_muted)
                    .size(theme.text.meta),
            );
        }
    }
    clicked
}
