use egui::text::LayoutJob;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Id, Layout, Margin, RichText, ScrollArea,
    Sense, Stroke, TextFormat, Ui, vec2,
};
use forge_core::ipc_plugins::{EntryRow, GrantRow, PluginRow, Trust};
use forge_core::surface::Class;
use forge_core::surface::plugins::{PLUGIN_ENABLE, PLUGIN_GRANT};

use super::kit::{self, Btn, Chip};
use crate::drive::mark::{scroll_bars, view_only};
use crate::theme::{Theme, font_regular, font_semibold};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetKind {
    Allow,
    Approve,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Open,
    Cancel,
    Confirm,
}

pub struct Sheet<'a> {
    pub row: &'a PluginRow,
    pub kind: SheetKind,
    pub keys: &'a [String],
    pub busy: bool,
}

pub fn class_ink(theme: &Theme, class: Class) -> Color32 {
    match class {
        Class::Read => theme.colors.text_muted,
        Class::Write => theme.colors.text_2,
        Class::External => theme.colors.warn,
        Class::Destructive | Class::Admin => theme.colors.error,
    }
}

pub fn class_name(class: Class) -> &'static str {
    match class {
        Class::Read => "Read",
        Class::Write => "Write",
        Class::External => "External",
        Class::Destructive => "Destructive",
        Class::Admin => "Admin",
    }
}

fn class_when(class: Class) -> &'static str {
    match class {
        Class::Read => "runs without asking",
        Class::Write => "Build turns, in reach",
        Class::External | Class::Destructive | Class::Admin => "asks you each call",
    }
}

pub fn dialog_width(theme: &Theme) -> f32 {
    theme.sizes.palette_width * 0.75
}

#[allow(deprecated)]
pub fn modal<R>(
    ctx: &egui::Context,
    theme: &Theme,
    name: &'static str,
    width: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let c = theme.colors;
    super::kit::holds_escape(ctx);
    let screen = ctx.input(|input| input.viewport_rect());
    crate::kit::popup_area(Id::new((name, "dim")))
        .sense(Sense::hover())
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let response = ui.allocate_rect(screen, Sense::click());
            ui.painter().rect_filled(screen, 0, c.shadow);
            view_only(ui, &response, "Dialog backdrop");
        });
    crate::kit::popup_area(Id::new(name))
        .sense(Sense::hover())
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            Frame::new()
                .fill(c.surface_2)
                .stroke(Stroke::new(1.0, c.border_strong))
                .corner_radius(CornerRadius::same(theme.radii.r12))
                .inner_margin(Margin::same(theme.space.s18 as i8))
                .show(ui, |ui| {
                    ui.set_width(width);
                    add(ui)
                })
                .inner
        })
        .inner
}

fn rich(text: impl Into<String>, font: FontId, color: Color32) -> RichText {
    RichText::new(text).font(font).color(color)
}

fn rule(ui: &mut Ui, theme: &Theme) {
    let rect = ui.min_rect();
    ui.painter().hline(
        rect.x_range(),
        rect.bottom(),
        Stroke::new(1.0, theme.colors.border),
    );
}

fn lead(ui: &mut Ui, theme: &Theme, bold: &str, rest: &str) {
    let c = theme.colors;
    let mut job = LayoutJob::default();
    job.wrap.max_width = ui.available_width();
    job.append(
        bold,
        0.0,
        TextFormat::simple(font_semibold(theme.text.small), c.text),
    );
    job.append(
        rest,
        0.0,
        TextFormat::simple(font_regular(theme.text.small), c.text_2),
    );
    ui.label(job);
}

pub fn glyph(ui: &mut Ui, theme: &Theme, name: &str, side: f32) {
    let c = theme.colors;
    let letters: String = name
        .split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    let (rect, _) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme.radii.r8), c.hover_strong);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        letters,
        FontId::monospace(theme.text.meta),
        c.text_2,
    );
}

fn kind_of(key: &str) -> &'static str {
    match key.split(':').next().unwrap_or_default() {
        "net" => "Network",
        "secret" => "Saved login",
        "project" => "Files",
        "mcp" => "MCP server",
        "events" => "Events",
        "prompts" => "Prompts",
        _ => "Other",
    }
}

fn note_of(key: &str) -> &'static str {
    match key.split(':').next().unwrap_or_default() {
        "net" => "Also needs \"Plugins may use the network\", which is off.",
        "secret" => "Forge puts it into requests; the plugin never sees it.",
        "project" => "Only the project you have open.",
        _ => "",
    }
}

fn ask_row(ui: &mut Ui, theme: &Theme, kind: &str, what: &str, note: &str, key: &str) {
    let c = theme.colors;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s10;
        ui.allocate_ui_with_layout(
            vec2(theme.space.s22 * 4.0, 0.0),
            Layout::top_down(Align::Min),
            |ui| ui.label(rich(kind, font_regular(theme.text.dense), c.text_muted)),
        );
        let key_w = theme.space.s22 * 8.0;
        let width = (ui.available_width() - key_w - theme.space.s10).max(0.0);
        ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            ui.label(rich(what, font_regular(theme.text.dense), c.text));
            if !note.is_empty() {
                ui.label(rich(note, font_regular(theme.text.meta), c.text_muted));
            }
        });
        ui.label(rich(key, FontId::monospace(theme.text.micro), c.text_muted));
    });
    rule(ui, theme);
}

fn entry_id(row: &PluginRow, entry: &EntryRow) -> String {
    if row.commands.iter().any(|other| other.key == entry.key) {
        return format!("command · {}", entry.id);
    }
    match row
        .panels
        .iter()
        .find(|panel| panel.actions.iter().any(|other| other.key == entry.key))
    {
        Some(panel) => format!("{} · {}", panel.id, entry.id),
        None => entry.id.clone(),
    }
}

pub fn entries(row: &PluginRow) -> impl Iterator<Item = &EntryRow> {
    row.tools
        .iter()
        .chain(row.commands.iter())
        .chain(row.panels.iter().flat_map(|panel| panel.actions.iter()))
}

fn tool_row(ui: &mut Ui, theme: &Theme, row: &PluginRow, entry: &EntryRow) {
    let c = theme.colors;
    let ink = class_ink(theme, entry.class);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s10;
        let (chip_w, when_w) = (theme.space.s22 * 4.0, theme.space.s22 * 7.0);
        let width = (ui.available_width() - chip_w - when_w - theme.space.s10 * 2.0).max(0.0);
        ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add(
                egui::Label::new(rich(
                    entry_id(row, entry),
                    FontId::monospace(theme.text.meta),
                    c.text,
                ))
                .truncate(),
            );
            ui.add(
                egui::Label::new(rich(
                    entry.title.as_str(),
                    font_regular(theme.text.micro),
                    c.text_muted,
                ))
                .truncate(),
            );
        });
        ui.allocate_ui_with_layout(vec2(chip_w, 0.0), Layout::top_down(Align::Center), |ui| {
            Chip::new(class_name(entry.class)).ink(ink).show(ui, theme);
        });
        ui.allocate_ui_with_layout(vec2(when_w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.label(rich(
                class_when(entry.class),
                font_regular(theme.text.meta),
                ink,
            ));
        });
    });
    rule(ui, theme);
}

fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

pub fn also_adds(row: &PluginRow) -> Vec<String> {
    let mut parts = Vec::new();
    if !row.panels.is_empty() {
        parts.push(plural(row.panels.len(), "panel"));
    }
    if !row.commands.is_empty() {
        parts.push(plural(row.commands.len(), "command"));
    }
    if !row.mcp_servers.is_empty() {
        parts.push(format!(
            "{} (off)",
            plural(row.mcp_servers.len(), "MCP server")
        ));
    }
    parts.extend(row.shown_only.iter().cloned());
    parts
}

fn grant_rows<'a>(row: &'a PluginRow, keys: &[String]) -> (Vec<&'a GrantRow>, Vec<&'a GrantRow>) {
    let shown = row
        .grants
        .iter()
        .filter(|grant| grant.active && keys.contains(&grant.key))
        .collect();
    let inactive = row.grants.iter().filter(|grant| !grant.active).collect();
    (shown, inactive)
}

pub fn show(ctx: &egui::Context, theme: &Theme, sheet: &Sheet<'_>) -> Choice {
    let c = theme.colors;
    let row = sheet.row;
    let approve = sheet.kind == SheetKind::Approve;
    let to = row
        .held
        .as_ref()
        .map_or(row.version.as_str(), |held| held.to.as_str());
    let mut choice = Choice::Open;
    let max_body = ctx.input(|input| input.viewport_rect().height()) * 0.6;
    modal(
        ctx,
        theme,
        "plugins_consent_sheet",
        theme.sizes.palette_width,
        |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s12;
                glyph(ui, theme, &row.display_name, theme.sizes.icon_button);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let title = if approve {
                        format!("Approve {} {}?", row.display_name, to)
                    } else {
                        format!("Turn on {}?", row.display_name)
                    };
                    ui.label(rich(title, font_semibold(theme.text.base), c.text));
                    let mut sub = Vec::new();
                    if approve {
                        let from = row.held.as_ref().map_or("", |held| held.from.as_str());
                        sub.push(format!("{from} keeps working until you approve"));
                    } else {
                        sub.push(row.version.clone());
                    }
                    sub.extend(row.publisher.clone());
                    sub.push(format!("from folder {}", row.source.display()));
                    ui.label(rich(
                        sub.join(" · "),
                        font_regular(theme.text.meta),
                        c.text_muted,
                    ));
                });
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    match &row.trust {
                        Trust::Unsigned => Chip::new("Unsigned").ink(c.warn).show(ui, theme),
                        Trust::Signed { name, .. } => {
                            Chip::new(&format!("Signed by {name}")).show(ui, theme)
                        }
                    };
                });
            });
            ui.add_space(theme.space.s12);
            let scroll = ScrollArea::vertical()
                .id_salt("plugins_consent_scroll")
                .max_height(max_body)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = theme.space.s10;
                    warning(ui, theme, row, approve, to);
                    asks(ui, theme, row, sheet.keys, approve);
                    let listed: Vec<&EntryRow> = entries(row)
                        .filter(|entry| sheet.keys.contains(&entry.key))
                        .collect();
                    if !listed.is_empty() {
                        ui.horizontal(|ui| {
                            kit::heading(ui, theme, "Tools agents could call");
                            ui.label(rich(
                                "the plugin declares each class; Forge never lets a plugin declare admin",
                                font_regular(theme.text.micro),
                                c.text_muted,
                            ));
                        });
                        kit::card(ui, theme, Some(c.border), 0.0 as i8, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for entry in listed {
                                Frame::new()
                                    .inner_margin(Margin::symmetric(
                                        theme.space.s10 as i8,
                                        theme.space.s6 as i8,
                                    ))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        tool_row(ui, theme, row, entry);
                                    });
                            }
                        });
                    }
                    let adds = also_adds(row);
                    if !adds.is_empty() && !approve {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(rich(
                                "Also adds",
                                font_regular(theme.text.small),
                                c.text_muted,
                            ));
                            for text in &adds {
                                Chip::new(text).show(ui, theme);
                            }
                        });
                    }
                    ui.label(rich(
                        "You can revoke any of this later.",
                        font_regular(theme.text.micro),
                        c.text_muted,
                    ));
                });
            scroll_bars(ui, scroll.id);
            ui.add_space(theme.space.s12);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (label, id, action) = if approve {
                        (
                            format!("Approve {to}"),
                            "plugins.sheet.confirm",
                            PLUGIN_GRANT,
                        )
                    } else {
                        (
                            "Allow and turn on".to_owned(),
                            "plugins.sheet.confirm",
                            PLUGIN_ENABLE,
                        )
                    };
                    let confirm = Btn::new(id, &label)
                        .primary()
                        .protected()
                        .action(action)
                        .off(sheet.busy.then_some("waiting for Forge"));
                    if confirm.clicked(ui, theme) {
                        choice = Choice::Confirm;
                    }
                    let cancel = if approve { "Not now" } else { "Keep it off" };
                    if Btn::new("plugins.sheet.cancel", cancel).clicked(ui, theme)
                        || ui.input(|input| input.key_pressed(egui::Key::Escape))
                    {
                        choice = Choice::Cancel;
                    }
                });
            });
        },
    );
    choice
}

fn warning(ui: &mut Ui, theme: &Theme, row: &PluginRow, approve: bool, to: &str) {
    let c = theme.colors;
    kit::card(
        ui,
        theme,
        Some(c.border_strong),
        theme.space.s10 as i8,
        |ui| {
            ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s10;
            kit::dot(ui, theme, c.warn);
            ui.vertical(|ui| {
                if approve {
                    lead(
                        ui,
                        theme,
                        &format!("{to} asks for more. "),
                        "What you already allowed keeps working. Nothing below runs until you approve it.",
                    );
                    return;
                }
                let rest = match &row.trust {
                    Trust::Unsigned => {
                        "Forge hands it only what you allow below, but the program itself runs as you on this PC. Nobody has signed it: turn it on only if you trust where it came from."
                    }
                    Trust::Signed { .. } => {
                        "Forge hands it only what you allow below, but the program itself runs as you on this PC. It is signed, which says who made it, not that it is safe."
                    }
                };
                lead(ui, theme, "It runs with your access. ", rest);
            });
        });
        },
    );
}

fn asks(ui: &mut Ui, theme: &Theme, row: &PluginRow, keys: &[String], approve: bool) {
    let (shown, inactive) = grant_rows(row, keys);
    let none_files = !row
        .grants
        .iter()
        .any(|grant| grant.key.starts_with("project:"));
    if shown.is_empty() && !(none_files && !approve) {
        return;
    }
    kit::heading(ui, theme, "It asks for");
    ui.spacing_mut().item_spacing.y = 0.0;
    for grant in shown {
        ask_row(
            ui,
            theme,
            kind_of(&grant.key),
            &grant.what,
            note_of(&grant.key),
            &grant.key,
        );
    }
    if none_files && !approve {
        ask_row(
            ui,
            theme,
            "Files",
            "None",
            "It cannot read or change your projects.",
            "—",
        );
    }
    if !approve && !inactive.is_empty() {
        ui.add_space(theme.space.s10);
        kit::heading(ui, theme, "Not used by this Forge yet");
        for grant in inactive {
            ask_row(
                ui,
                theme,
                kind_of(&grant.key),
                &grant.what,
                "Listed so you know; nothing is granted for it.",
                &grant.key,
            );
        }
    }
}
