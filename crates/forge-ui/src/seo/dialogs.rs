use egui::{Align, Align2, CornerRadius, Frame, Id, Layout, Margin, RichText, Stroke, Ui, vec2};
use forge_core::ProjectId;
use forge_core::surface::seo::{SEO_SITE_ADD, SEO_SITE_LINK, SEO_SITE_REMOVE};

use super::{AddForm, Dialog, Do, LinkForm, NAME_CAP, SeoState, clean, host_of};
use crate::settings::kit::{self, Btn, Choice, Dropdown, TextBox};
use crate::theme::{Theme, font_regular, font_semibold};

pub const ADD_TITLE: &str = "Add a website";
pub const ADD_BLURB: &str = "Forge crawls only this site's own address, and only when you run an audit. Nothing is sent anywhere else.";
pub const ADD_HINT: &str = "https://example.com";
pub const LINK_TITLE: &str = "Link a project";
pub const LINK_BLURB: &str = "A linked site gets fix branches in that project's repo. A monitor-only site has no source code, so agents cannot fix it.";
pub const REMOVE_TITLE: &str = "Remove this website?";
pub const REMOVE_BODY: &str = "Its audits, pages, findings, keywords and reports are removed from Forge. The website itself is not touched. This cannot be undone.";
pub const MONITOR_CHOICE: &str = "Monitor only \u{b7} no source code";

pub fn show(ui: &mut Ui, state: &mut SeoState, theme: &Theme) -> Vec<Do> {
    let mut todo = Vec::new();
    let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
    let busy = state.busy_dialog();
    let projects = state.projects.clone();
    let sites: Vec<(forge_core::ipc_seo::SiteId, String)> = state
        .sites
        .iter()
        .map(|row| (row.id, clean(&row.name, NAME_CAP)))
        .collect();
    let remove_error = state.beside.get("remove").cloned();
    let remove_name = match &state.dialog {
        Some(Dialog::Remove(site)) => Some(state.site_name(*site)),
        _ => None,
    };
    match &mut state.dialog {
        Some(Dialog::Add(form)) => add(ui, theme, form, &projects, busy, &mut todo),
        Some(Dialog::Link(form)) => link(ui, theme, form, &projects, &sites, busy, &mut todo),
        Some(Dialog::Remove(_)) => remove(
            ui,
            theme,
            remove_name.as_deref().unwrap_or_default(),
            remove_error.as_deref(),
            busy,
            &mut todo,
        ),
        None => return todo,
    }
    if escape {
        todo.push(Do::DialogCancel);
    }
    todo
}

#[allow(deprecated)]
pub(super) fn modal(ui: &Ui, theme: &Theme, id: &'static str, add: impl FnOnce(&mut Ui)) {
    let c = theme.colors;
    crate::backdrop::dim(ui.ctx(), theme, Id::new((id, "dim")), ui.max_rect());
    crate::kit::popup_area(Id::new(id))
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ui.ctx(), |ui| {
            Frame::new()
                .fill(c.surface_2)
                .stroke(Stroke::new(1.0, c.border_strong))
                .corner_radius(CornerRadius::same(theme.radii.r12))
                .shadow(ui.visuals().popup_shadow)
                .inner_margin(Margin::same(theme.space.s18 as i8))
                .show(ui, |ui| {
                    ui.set_width(theme.sizes.palette_width - 120.0);
                    ui.spacing_mut().item_spacing.y = theme.space.s8;
                    add(ui);
                });
        });
}

fn title(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.label(
        RichText::new(text)
            .font(font_semibold(theme.text.base))
            .color(theme.colors.text),
    );
}

fn error_line(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.label(
        RichText::new(text)
            .font(font_regular(theme.text.meta))
            .color(theme.colors.error),
    );
}

fn label(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.label(
        RichText::new(text)
            .font(font_regular(theme.text.meta))
            .color(theme.colors.text_muted),
    );
}

fn project_choices(projects: &[(ProjectId, String)]) -> Vec<Choice> {
    std::iter::once(Choice::new("", MONITOR_CHOICE))
        .chain(
            projects
                .iter()
                .map(|(id, name)| Choice::new(&id.0.to_string(), &clean(name, NAME_CAP))),
        )
        .collect()
}

fn project_index(projects: &[(ProjectId, String)], current: Option<ProjectId>) -> usize {
    current
        .and_then(|id| projects.iter().position(|(have, _)| *have == id))
        .map_or(0, |index| index + 1)
}

fn pick_project(
    ui: &mut Ui,
    theme: &Theme,
    id: &str,
    projects: &[(ProjectId, String)],
    current: &mut Option<ProjectId>,
) {
    let choices = project_choices(projects);
    let at = project_index(projects, *current);
    if let Some(index) = Dropdown::new(id, &choices, at)
        .width(ui.available_width())
        .show(ui, theme)
    {
        *current = index
            .checked_sub(1)
            .and_then(|slot| projects.get(slot))
            .map(|(project, _)| *project);
    }
}

fn add(
    ui: &mut Ui,
    theme: &Theme,
    form: &mut AddForm,
    projects: &[(ProjectId, String)],
    busy: bool,
    todo: &mut Vec<Do>,
) {
    modal(ui, theme, "seo.add", |ui| {
        title(ui, theme, ADD_TITLE);
        kit::muted_sized(ui, theme, ADD_BLURB, theme.text.dense);
        label(ui, theme, "Website address");
        let first = TextBox::new("seo.add.url", "Website address")
            .hint(ADD_HINT)
            .mono(true)
            .off(busy.then_some("adding"))
            .show(ui, theme, &mut form.url);
        label(ui, theme, "Name (optional)");
        let name = TextBox::new("seo.add.name", "Name")
            .hint("Shown in the list; the address is used when empty")
            .off(busy.then_some("adding"))
            .show(ui, theme, &mut form.name);
        if !form.focused {
            form.focused = true;
            if form.url.trim().is_empty() || !form.name.trim().is_empty() {
                first.request_focus();
            } else {
                name.request_focus();
            }
        }
        label(ui, theme, "Link to project");
        pick_project(ui, theme, "seo.add.project", projects, &mut form.project);
        if let Some(message) = &form.error {
            error_line(ui, theme, message);
        }
        ui.add_space(theme.space.s8);
        let empty = form.url.trim().is_empty();
        let off = if busy {
            Some("adding")
        } else if empty {
            Some("type the website's address first")
        } else {
            None
        };
        let submit = first.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if Btn::new("seo.add.submit", "Add website")
                .primary()
                .protected()
                .action(SEO_SITE_ADD)
                .off(off)
                .clicked(ui, theme)
                || (submit && off.is_none())
            {
                todo.push(Do::AddSubmit);
            }
            if Btn::new("seo.add.cancel", "Cancel").clicked(ui, theme) {
                todo.push(Do::DialogCancel);
            }
        });
    });
}

fn link(
    ui: &mut Ui,
    theme: &Theme,
    form: &mut LinkForm,
    projects: &[(ProjectId, String)],
    sites: &[(forge_core::ipc_seo::SiteId, String)],
    busy: bool,
    todo: &mut Vec<Do>,
) {
    modal(ui, theme, "seo.link", |ui| {
        title(ui, theme, LINK_TITLE);
        kit::muted_sized(ui, theme, LINK_BLURB, theme.text.dense);
        label(ui, theme, "Website");
        let choices: Vec<Choice> = sites
            .iter()
            .map(|(id, name)| Choice::new(&id.0.to_string(), name))
            .collect();
        let at = form
            .site
            .and_then(|site| sites.iter().position(|(have, _)| *have == site))
            .unwrap_or(0);
        let first = !form.focused;
        form.focused = true;
        if let Some(index) = Dropdown::new("seo.link.site", &choices, at)
            .width(ui.available_width())
            .off(busy.then_some("saving"))
            .focus(first)
            .show(ui, theme)
        {
            form.site = sites.get(index).map(|(id, _)| *id);
        }
        label(ui, theme, "Project");
        pick_project(ui, theme, "seo.link.project", projects, &mut form.project);
        if let Some(message) = &form.error {
            error_line(ui, theme, message);
        }
        ui.add_space(theme.space.s8);
        let off = if busy {
            Some("saving")
        } else if sites.is_empty() {
            Some("add a website first")
        } else {
            None
        };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if Btn::new("seo.link.submit", "Save")
                .primary()
                .protected()
                .action(SEO_SITE_LINK)
                .off(off)
                .clicked(ui, theme)
            {
                if form.site.is_none() {
                    form.site = sites.first().map(|(id, _)| *id);
                }
                todo.push(Do::LinkSubmit);
            }
            if Btn::new("seo.link.cancel", "Cancel").clicked(ui, theme) {
                todo.push(Do::DialogCancel);
            }
        });
    });
}

fn remove(
    ui: &mut Ui,
    theme: &Theme,
    name: &str,
    error: Option<&str>,
    busy: bool,
    todo: &mut Vec<Do>,
) {
    modal(ui, theme, "seo.remove", |ui| {
        title(ui, theme, REMOVE_TITLE);
        if !name.is_empty() {
            kit::body(ui, theme, &clean(host_of(name), NAME_CAP));
        }
        kit::muted_sized(ui, theme, REMOVE_BODY, theme.text.dense);
        if let Some(message) = error {
            error_line(ui, theme, message);
        }
        ui.add_space(theme.space.s8);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if Btn::new("seo.remove.confirm", "Remove")
                .danger()
                .protected()
                .action(SEO_SITE_REMOVE)
                .off(busy.then_some("removing"))
                .clicked(ui, theme)
            {
                todo.push(Do::RemoveConfirm);
            }
            if Btn::new("seo.remove.cancel", "Cancel").clicked(ui, theme) {
                todo.push(Do::DialogCancel);
            }
        });
    });
}
