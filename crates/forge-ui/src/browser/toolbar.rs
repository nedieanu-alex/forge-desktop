use egui::{
    Align2, CornerRadius, CursorIcon, Frame, Margin, Rect, Sense, Stroke, StrokeKind, Ui, pos2,
    vec2,
};
use forge_core::browser::{BrowserTabView, Control, DevicePreset, HttpUrl, TabOwner};
use forge_core::ipc_browser::HistoryStep;

use super::switcher::{self, ChipFit};
use super::{BrowserAction, BrowserOutput, BrowserPane};
use crate::drive::AgentControl;
use crate::icons::{self, Icon};
use crate::kit::surface::PopupSolid;
use crate::theme::{Theme, font_regular, text_width};

pub fn display_url(url: &str) -> &str {
    if url.starts_with("about:blank") {
        ""
    } else {
        url
    }
}

pub fn typed_address(text: &str) -> Option<HttpUrl> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    let delimiter = text.find(['/', '?', '#']);
    if text
        .find("://")
        .is_some_and(|scheme| delimiter.is_none_or(|delimiter| scheme < delimiter))
    {
        return HttpUrl::new(text).ok();
    }
    let lower = text.to_ascii_lowercase();
    let local = ["localhost", "127.0.0.1", "[::1]"].iter().any(|host| {
        lower
            .strip_prefix(host)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/', '?', '#']))
    });
    let scheme = if local { "http" } else { "https" };
    HttpUrl::new(format!("{scheme}://{text}")).ok()
}

fn history_name(step: HistoryStep) -> (&'static str, &'static str) {
    match step {
        HistoryStep::Back => ("browser.back", "Back"),
        HistoryStep::Forward => ("browser.forward", "Forward"),
        HistoryStep::Reload => ("browser.reload", "Reload"),
    }
}

const AGENT_HAS_TAB: &str = "the agent has this tab; take over first";
const NO_PAGE: &str = "no page is open";

fn icon_button(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    id: egui::Id,
    icon: Icon,
    selected: bool,
    enabled: bool,
) -> egui::Response {
    let c = theme.colors;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    let hovered = enabled && response.hovered();
    if selected {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r8), c.selected);
    } else if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r8), c.hover);
    }
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let tint = if !enabled {
        c.text_disabled
    } else if selected || hovered {
        c.text_strong
    } else {
        c.text_muted
    };
    icon.paint(
        ui,
        Rect::from_center_size(rect.center(), vec2(theme.space.s16, theme.space.s16)),
        tint,
    );
    response
}

fn history_button(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    tab: Option<&BrowserTabView>,
    (icon, step, availability): (Icon, HistoryStep, Result<(), &'static str>),
    out: &mut BrowserOutput,
) {
    let enabled = availability.is_ok();
    let (id, label) = history_name(step);
    let response = icon_button(
        ui,
        theme,
        rect,
        ui.scope_id()
            .with(("browser_history", tab.map(|tab| tab.id), step)),
        icon,
        false,
        enabled,
    );
    AgentControl::button(id, label)
        .enabled(enabled, availability.err().unwrap_or_default())
        .attach(ui, &response);
    if let (true, true, Some(tab)) = (enabled, response.clicked(), tab) {
        out.actions
            .push(BrowserAction::History { tab: tab.id, step });
    }
}

fn device_label(preset: DevicePreset) -> &'static str {
    match preset {
        DevicePreset::Desktop => "Desktop",
        DevicePreset::Laptop => "Laptop",
        DevicePreset::Tablet => "Tablet",
        DevicePreset::Phone => "Phone",
    }
}

fn device_slug(preset: DevicePreset) -> &'static str {
    match preset {
        DevicePreset::Desktop => "desktop",
        DevicePreset::Laptop => "laptop",
        DevicePreset::Tablet => "tablet",
        DevicePreset::Phone => "phone",
    }
}

fn device_width(ui: &Ui, theme: &Theme) -> f32 {
    let widest = DevicePreset::ALL
        .iter()
        .map(|preset| {
            text_width(
                ui.painter(),
                device_label(*preset),
                font_regular(theme.text.dense),
            )
        })
        .fold(0.0, f32::max);
    widest + theme.space.s8 * 2.0 + theme.space.s6 + theme.sizes.icon_small
}

fn device_chip(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    icon_only: bool,
    tab: Option<&BrowserTabView>,
    out: &mut BrowserOutput,
) {
    let c = theme.colors;
    let active = tab.map_or(DevicePreset::Desktop, |tab| tab.device);
    let enabled = tab.is_some();
    let response = ui.interact(
        rect,
        ui.make_persistent_id("browser_device"),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let mut control = AgentControl::button("browser.device", device_label(active));
    if !enabled {
        control = control.disabled(NO_PAGE);
    }
    control.attach(ui, &response);
    let fill = if enabled && response.hovered() {
        c.hover
    } else {
        c.surface
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r8),
        fill,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let ink = if enabled { c.text } else { c.text_disabled };
    let response = if icon_only {
        icons::DEVICE.paint(
            ui,
            Rect::from_center_size(rect.center(), vec2(theme.space.s16, theme.space.s16)),
            if enabled {
                c.text_muted
            } else {
                c.text_disabled
            },
        );
        response.on_hover_text(device_label(active))
    } else {
        ui.painter().text(
            pos2(rect.left() + theme.space.s8, rect.center().y),
            Align2::LEFT_CENTER,
            device_label(active),
            font_regular(theme.text.dense),
            ink,
        );
        response
    };
    if !icon_only {
        icons::CHEVRON_DOWN.paint(
            ui,
            Rect::from_center_size(
                pos2(
                    rect.right() - theme.space.s8 - theme.sizes.icon_small / 2.0,
                    rect.center().y,
                ),
                vec2(theme.sizes.icon_small, theme.sizes.icon_small),
            ),
            if enabled {
                c.text_muted
            } else {
                c.text_disabled
            },
        );
    }
    let Some(tab) = tab else {
        return;
    };
    let frame = Frame::new()
        .fill(c.surface_2)
        .stroke(Stroke::new(1.0, c.border_strong))
        .corner_radius(CornerRadius::same(theme.radii.r10))
        .shadow(ui.visuals().popup_shadow)
        .inner_margin(Margin::same(theme.space.s4 as i8));
    let menu_w = rect.width().max(theme.space.s22 * 5.0);
    egui::Popup::menu(&response)
        .gap(theme.space.s4)
        .frame(frame)
        .width(menu_w)
        .show_solid(ui.ctx(), |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.set_width(menu_w - 2.0 * (theme.space.s4 + 1.0));
            let row_h = theme.text.dense * theme.text.line + theme.space.s8;
            for preset in DevicePreset::ALL {
                let (cell, item) =
                    ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
                let on = preset == tab.device;
                let round = CornerRadius::same(theme.radii.r7);
                if on {
                    ui.painter().rect_filled(cell, round, c.selected);
                } else if item.hovered() {
                    ui.painter().rect_filled(cell, round, c.hover);
                }
                ui.painter().text(
                    pos2(cell.left() + theme.space.s8, cell.center().y),
                    Align2::LEFT_CENTER,
                    device_label(preset),
                    font_regular(theme.text.dense),
                    if on || item.hovered() {
                        c.text_strong
                    } else {
                        c.text_2
                    },
                );
                AgentControl::menu_item(
                    format!("browser.device.option.{}", device_slug(preset)),
                    device_label(preset),
                )
                .selected(on)
                .attach(ui, &item);
                if item.on_hover_cursor(CursorIcon::PointingHand).clicked() && !on {
                    out.actions.push(BrowserAction::SetDevice {
                        tab: tab.id,
                        preset,
                    });
                }
            }
        });
}

#[derive(Clone, Copy)]
struct Fit {
    device_icon: bool,
    chip: ChipFit,
    tight: bool,
}

pub fn show_toolbar(
    ui: &mut Ui,
    theme: &Theme,
    bar: Rect,
    pane: &mut BrowserPane,
    out: &mut BrowserOutput,
) {
    let c = theme.colors;
    let tab = pane.selected_tab();
    let (name, detail) = switcher::chip_label(pane);
    let control = theme.sizes.browser_control;
    let spacing = |fit: Fit| {
        if fit.tight {
            (theme.space.s2, theme.space.s4)
        } else {
            (theme.space.s6, theme.space.s8)
        }
    };
    let cy = bar.center().y;
    let device_w = device_width(ui, theme);
    let measure = ui.painter().clone();
    let chip_w = |fit| switcher::chip_width(&measure, theme, &name, &detail, fit);
    let device_icon_w = theme.sizes.icon_button;
    let device_for = |fit: Fit| {
        if fit.device_icon {
            device_icon_w
        } else {
            device_w
        }
    };
    let others = |fit: Fit| {
        let (gap, pad) = spacing(fit);
        let toggles_w = control * 2.0 + gap;
        pad * 2.0
            + control * 3.0
            + gap * 3.0
            + chip_w(fit.chip)
            + gap
            + gap
            + toggles_w
            + device_for(fit)
            + gap
    };
    let candidates = [
        Fit {
            device_icon: false,
            chip: ChipFit::Full,
            tight: false,
        },
        Fit {
            device_icon: true,
            chip: ChipFit::Full,
            tight: false,
        },
        Fit {
            device_icon: true,
            chip: ChipFit::Short,
            tight: false,
        },
        Fit {
            device_icon: true,
            chip: ChipFit::Tiny,
            tight: false,
        },
    ];
    let tightest = Fit {
        device_icon: true,
        chip: ChipFit::Dot,
        tight: true,
    };
    let fit = candidates
        .into_iter()
        .find(|fit| bar.width() - others(*fit) >= theme.sizes.browser_address_min)
        .unwrap_or_else(|| {
            if bar.width() - others(candidates[3]) >= theme.sizes.browser_address_floor {
                candidates[3]
            } else {
                tightest
            }
        });
    let (gap, pad) = spacing(fit);
    let address_w = (bar.width() - others(fit)).max(0.0);

    let editable = tab
        .as_ref()
        .is_none_or(|tab| matches!(tab.owner, TabOwner::User) || tab.control == Control::User);
    let step_availability: Result<(), &'static str> = match (&tab, editable) {
        (None, _) => Err(NO_PAGE),
        (Some(_), true) => Ok(()),
        (Some(_), false) => Err(AGENT_HAS_TAB),
    };
    let can_back = tab
        .as_ref()
        .and_then(|tab| pane.can_back.get(&tab.id).copied())
        .unwrap_or(true);
    let back_availability = if can_back {
        step_availability
    } else {
        step_availability.and(Err("there is no earlier page"))
    };

    let mut x = bar.left() + pad;
    let slot = |x: f32, w: f32, h: f32| Rect::from_min_size(pos2(x, cy - h / 2.0), vec2(w, h));
    for (icon, step, availability) in [
        (icons::BACK, HistoryStep::Back, back_availability),
        (icons::FORWARD, HistoryStep::Forward, step_availability),
        (icons::RELOAD, HistoryStep::Reload, step_availability),
    ] {
        history_button(
            ui,
            theme,
            slot(x, control, control),
            tab.as_ref(),
            (icon, step, availability),
            out,
        );
        x += control + gap;
    }

    let width = chip_w(fit.chip);
    switcher::show_chip(
        ui,
        theme,
        slot(x, width, control),
        pane,
        &name,
        &detail,
        fit.chip,
        out,
    );
    x += width + gap;

    let address_rect = slot(x, address_w, control);
    show_address(
        ui,
        theme,
        address_rect,
        fit.tight,
        pane,
        tab.as_ref(),
        editable,
        out,
    );
    x += address_w + gap;

    let device_height = if fit.device_icon {
        device_icon_w
    } else {
        control
    };
    device_chip(
        ui,
        theme,
        slot(x, device_for(fit), device_height),
        fit.device_icon,
        tab.as_ref(),
        out,
    );
    x += device_for(fit) + gap;

    let toggles = [
        (
            icons::DEVTOOLS,
            "browser.devtools.toggle",
            "DevTools",
            pane.drawers.devtools,
        ),
        (
            icons::ACTIVITY,
            "browser.side.toggle",
            "Activity",
            pane.drawers.activity,
        ),
    ];
    for (index, (icon, id, label, on)) in toggles.into_iter().enumerate() {
        let enabled = tab.is_some();
        let response = icon_button(
            ui,
            theme,
            slot(x, control, control),
            ui.make_persistent_id(("browser_toggle", id)),
            icon,
            on && enabled,
            enabled,
        );
        let mut mark = AgentControl::button(id, label).selected(on && enabled);
        if !enabled {
            mark = mark.disabled(NO_PAGE);
        }
        mark.attach(ui, &response);
        if enabled && response.clicked() {
            if index == 0 {
                pane.drawers.devtools = !pane.drawers.devtools;
            } else {
                pane.drawers.activity = !pane.drawers.activity;
            }
        }
        x += control + gap;
    }
    ui.painter()
        .hline(bar.x_range(), bar.top(), Stroke::new(1.0, c.border));
}

#[allow(clippy::too_many_arguments)]
fn show_address(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    bare: bool,
    pane: &mut BrowserPane,
    tab: Option<&BrowserTabView>,
    editable: bool,
    out: &mut BrowserOutput,
) {
    let c = theme.colors;
    let shown_url = tab
        .map(|tab| display_url(&tab.url).to_owned())
        .unwrap_or_default();
    let edit_id = ui.make_persistent_id(("browser_address", tab.map(|tab| tab.id)));
    let focused = editable && ui.memory(|memory| memory.has_focus(edit_id));
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r8),
        c.bg,
        Stroke::new(1.0, if focused { c.border_focus } else { c.border }),
        StrokeKind::Inside,
    );
    let globe = Rect::from_min_size(
        pos2(
            rect.left() + theme.space.s10,
            rect.center().y - theme.sizes.icon_small / 2.0,
        ),
        vec2(theme.sizes.icon_small, theme.sizes.icon_small),
    );
    let (left, inset) = if bare {
        (rect.left() + theme.space.s8, theme.space.s8)
    } else {
        icons::BROWSER.paint(ui, globe, c.text_muted);
        (globe.right() + theme.space.s6, theme.space.s10)
    };
    let text_rect = Rect::from_min_max(
        pos2(left, rect.top()),
        pos2(rect.right() - inset, rect.bottom()),
    );
    if !editable {
        let response = ui.interact(
            rect,
            ui.make_persistent_id("browser_address_readonly"),
            Sense::hover(),
        );
        AgentControl::text_input("browser.address", "Address")
            .disabled(AGENT_HAS_TAB)
            .attach(ui, &response);
        let galley = crate::elide::one_line(
            ui.painter(),
            &shown_url,
            egui::FontId::monospace(theme.text.dense),
            c.text_2,
            text_rect.width(),
        );
        ui.painter().galley(
            pos2(text_rect.left(), rect.center().y - galley.size().y / 2.0),
            galley,
            c.text_2,
        );
        return;
    }
    let tab_id = tab.map(|tab| tab.id);
    let editing = ui.memory(|memory| memory.has_focus(edit_id));
    if pane.address_tab != tab_id || (pane.address_url != shown_url && !editing) {
        pane.address_tab = tab_id;
        pane.address_url.clone_from(&shown_url);
        pane.address_draft.clone_from(&shown_url);
    }
    if tab.is_none() && !pane.empty_focus_done {
        if ui.memory(|memory| memory.focused().is_none()) {
            ui.memory_mut(|memory| memory.request_focus(edit_id));
        }
        pane.empty_focus_done = true;
    } else if tab.is_some() {
        pane.empty_focus_done = false;
    }
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(text_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.set_clip_rect(text_rect.intersect(child.clip_rect()));
    let edit = egui::TextEdit::singleline(&mut pane.address_draft)
        .id(edit_id)
        .hint_text("Type an address")
        .desired_width(text_rect.width())
        .frame(egui::Frame::NONE)
        .font(egui::TextStyle::Monospace)
        .text_color(c.text_2);
    let response = child.add(edit);
    AgentControl::text_input("browser.address", "Address").attach(&child, &response);
    if response.lost_focus()
        && child.input(|input| input.key_pressed(egui::Key::Enter))
        && !pane.address_draft.trim().is_empty()
    {
        match typed_address(&pane.address_draft) {
            Some(url) => {
                pane.blocked_notice = None;
                match tab_id {
                    Some(tab) => out.actions.push(BrowserAction::Navigate { tab, url }),
                    None => {
                        pane.opening_tab = true;
                        out.actions
                            .push(BrowserAction::OpenUserTab { url: Some(url) });
                    }
                }
            }
            None => {
                let text = pane.address_draft.trim();
                let blocked = text.contains("://") && !text.contains(char::is_whitespace);
                pane.blocked_notice = Some(
                    if blocked {
                        "That address is blocked. Browser tabs allow only http:// and https://."
                    } else {
                        "That is not a web address. Type one like example.com or http://localhost:3000."
                    }
                    .to_owned(),
                );
            }
        }
    }
}
