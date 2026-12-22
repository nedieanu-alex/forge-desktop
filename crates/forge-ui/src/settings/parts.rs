use egui::{Id, LayerId, Ui};
use forge_core::settings_pages::SettingsSection;

use super::{Page, kit};
use crate::theme::Theme;

const HERE: &str = "forge.settings.parts";

#[derive(Clone, Copy)]
struct Here {
    layer: LayerId,
    section: &'static SettingsSection,
    page: Page,
    picked: Option<Page>,
}

fn here(ui: &Ui) -> Option<Here> {
    let layer = ui.layer_id();
    ui.ctx()
        .data(|data| data.get_temp::<Here>(Id::unique(HERE)))
        .filter(|here| here.layer == layer)
}

pub(super) fn begin(ui: &Ui, page: Page) {
    let section = page.section();
    let layer = ui.layer_id();
    ui.ctx().data_mut(|data| {
        if section.parts.len() > 1 {
            data.insert_temp(
                Id::unique(HERE),
                Here {
                    layer,
                    section,
                    page,
                    picked: None,
                },
            );
        } else {
            data.remove::<Here>(Id::unique(HERE));
        }
    });
}

pub(super) fn take(ui: &Ui) -> Option<Page> {
    let picked = here(ui).and_then(|here| here.picked);
    ui.ctx()
        .data_mut(|data| data.remove::<Here>(Id::unique(HERE)));
    picked
}

pub(super) fn title(ui: &Ui) -> Option<&'static str> {
    here(ui).map(|here| here.section.title)
}

pub(super) fn row(ui: &mut Ui, theme: &Theme) {
    let Some(mut here) = here(ui) else {
        return;
    };
    let items: Vec<(String, &str, Page)> = here
        .section
        .parts
        .iter()
        .enumerate()
        .filter_map(|(at, slug)| {
            let page = Page::from_slug(slug)?;
            let id = if at == 0 {
                format!("settings.part.{slug}")
            } else {
                format!("settings.nav.{slug}")
            };
            Some((id, page.title(), page))
        })
        .collect();
    let selected = items.iter().position(|(_, _, page)| *page == here.page);
    let labels: Vec<(&str, &str)> = items
        .iter()
        .map(|(id, label, _)| (id.as_str(), *label))
        .collect();
    ui.add_space(theme.space.s10);
    let picked = kit::Seg::new("", &labels, selected).show(ui, theme);
    ui.add_space(theme.space.s4);
    if let Some((_, _, page)) = picked.and_then(|at| items.get(at)) {
        here.picked = Some(*page);
        ui.ctx()
            .data_mut(|data| data.insert_temp(Id::unique(HERE), here));
        ui.ctx().request_repaint();
    }
}
