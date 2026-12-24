use egui::{
    Align2, CornerRadius, CursorIcon, Frame, Margin, Rect, Response, RichText, Sense, Stroke, Ui,
    pos2, vec2,
};
use forge_core::settings::ASSISTANT_NAME_MAX;
use forge_voice::talk::Microphone;

use crate::drive::AgentControl;
use crate::icons::{self, Icon};
use crate::kit::{PopupSolid, Switch};
use crate::theme::{Theme, font_medium, font_regular};

pub const DEFAULT_MICROPHONE: &str = "The computer's own choice";
const NAME_EMPTY: &str = "He needs a name.";
const MIC_ROWS: f32 = 5.0;
const ROW: f32 = 40.0;

#[derive(Debug, Default)]
pub struct NameMenu {
    pub name: String,
    pub microphones: bool,
    open: bool,
}

pub struct MenuView<'a> {
    pub name: &'a str,
    pub voice: &'a str,
    pub microphone: Option<&'a str>,
    pub microphones: &'a [Microphone],
    pub can_talk: bool,
    pub say_done: bool,
    pub catch_up: bool,
    pub idle_off: bool,
    pub days: usize,
    pub alone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    Rename(String),
    Voice,
    ListMicrophones,
    Microphone(Option<String>),
    SayDone(bool),
    CatchUp(bool),
    IdleOff(bool),
    Alone(bool),
    Days,
    Notes,
    StopAll,
}

pub fn valid_name(text: &str) -> Option<&str> {
    let name = text.trim();
    let fits = (1..=ASSISTANT_NAME_MAX as usize).contains(&name.chars().count());
    (fits && !name.chars().any(char::is_control)).then_some(name)
}

pub fn show(
    theme: &Theme,
    chip: &Response,
    menu: &mut NameMenu,
    view: &MenuView<'_>,
) -> Option<MenuAction> {
    let c = theme.colors;
    let mut action = None;
    let frame = Frame::new()
        .fill(c.surface_2)
        .stroke(Stroke::new(1.0, c.edge))
        .corner_radius(theme.radii.r14)
        .shadow(chip.ctx.global_style().visuals.popup_shadow)
        .inner_margin(Margin {
            left: theme.space.s18 as i8,
            right: theme.space.s4 as i8,
            top: theme.space.s16 as i8,
            bottom: theme.space.s10 as i8,
        });
    let popup = egui::Popup::menu(chip)
        .gap(theme.space.s8)
        .align(egui::RectAlign::BOTTOM_END)
        .frame(frame)
        .width(theme.sizes.talk_menu)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let below = chip.ctx.content_rect().bottom() - theme.sizes.status_bar - chip.rect.bottom();
    let foot = 2.0 * theme.space.s4 + 1.0 + ROW;
    let room = below - 2.0 * theme.space.s8 - theme.space.s16 - theme.space.s10 - foot;
    let shown = popup.show_solid(&chip.ctx, |ui| {
        if !std::mem::replace(&mut menu.open, true) {
            view.name.clone_into(&mut menu.name);
            menu.microphones = false;
        }
        let width = theme.sizes.talk_menu - 2.0 * theme.space.s18;
        ui.set_width(theme.sizes.talk_menu - theme.space.s18 - theme.space.s4);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(room)
            .show(ui, |ui| {
                ui.scope(|ui| {
                    ui.set_max_width(width);
                    content(ui, theme, menu, view)
                })
                .inner
            })
            .inner
            .or(ui
                .scope(|ui| {
                    ui.set_max_width(width);
                    stop_row(ui, theme)
                })
                .inner)
    });
    match shown {
        Some(shown) => action = action.or(shown.inner),
        None => {
            if std::mem::take(&mut menu.open) {
                action = renamed(menu, view);
            }
        }
    }
    action
}

fn renamed(menu: &NameMenu, view: &MenuView<'_>) -> Option<MenuAction> {
    valid_name(&menu.name)
        .filter(|name| *name != view.name)
        .map(|name| MenuAction::Rename(name.to_owned()))
}

fn caption(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(font_regular(theme.text.dense))
                .color(theme.colors.text_muted),
        )
        .selectable(false),
    );
}

fn rule(ui: &mut Ui, theme: &Theme) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme.colors.border);
}

fn content(
    ui: &mut Ui,
    theme: &Theme,
    menu: &mut NameMenu,
    view: &MenuView<'_>,
) -> Option<MenuAction> {
    let mut action = None;
    caption(ui, theme, "Name");
    ui.add_space(theme.space.s6);
    if name_field(ui, theme, &mut menu.name) {
        action = renamed(menu, view);
    }
    ui.add_space(theme.space.s6);
    let note = if menu.name.trim().is_empty() {
        NAME_EMPTY
    } else {
        "Or just tell him his new name."
    };
    caption(ui, theme, note);
    ui.add_space(theme.space.s10);
    rule(ui, theme);
    ui.add_space(theme.space.s4);
    let voice = Row {
        id: "assistant.menu.voice",
        label: "Voice",
        value: view.voice,
        icon: Some(icons::CHEVRON_RIGHT),
        protected: false,
    };
    if voice.show(ui, theme).clicked() {
        action = Some(MenuAction::Voice);
        ui.close();
    }
    let known = |id: &str| {
        let found = view.microphones.iter().find(|mic| mic.id == id);
        found.map_or("The one you chose", |mic| mic.name.as_str())
    };
    let microphone = Row {
        id: "assistant.menu.microphone",
        label: "Microphone",
        value: match view.microphone {
            _ if !view.can_talk => "After the download",
            Some(id) => known(id),
            None => DEFAULT_MICROPHONE,
        },
        icon: Some(icons::CHEVRON_DOWN),
        protected: false,
    };
    if microphone.show(ui, theme).clicked() && view.can_talk {
        menu.microphones = !menu.microphones;
        if menu.microphones {
            action = Some(MenuAction::ListMicrophones);
        }
    }
    if menu.microphones
        && let Some(picked) = microphones(ui, theme, view)
    {
        menu.microphones = false;
        action = Some(MenuAction::Microphone(picked));
    }
    let count = match view.days {
        0 => "None yet".to_owned(),
        days => days.to_string(),
    };
    for (id, label, value, wish) in [
        (
            "assistant.menu.days",
            super::pages::DAYS_TITLE,
            count.as_str(),
            MenuAction::Days,
        ),
        (
            "assistant.menu.notes",
            super::pages::NOTES_TITLE,
            "Notes",
            MenuAction::Notes,
        ),
    ] {
        let row = Row {
            id,
            label,
            value,
            icon: Some(icons::CHEVRON_RIGHT),
            protected: false,
        };
        if row.show(ui, theme).clicked() {
            action = Some(wish);
            ui.close();
        }
    }
    ui.add_space(theme.space.s4);
    rule(ui, theme);
    ui.add_space(theme.space.s4);
    let mut toggle = |id, label, detail, on, protected| {
        switch_row(ui, theme, id, label, detail, on, protected).then_some(!on)
    };
    if let Some(on) = toggle(
        "assistant.menu.alone",
        "Work alone",
        "He goes on without you and reports after",
        view.alone,
        true,
    ) {
        action = Some(MenuAction::Alone(on));
    }
    if let Some(on) = toggle(
        "assistant.menu.say_done",
        "Say when work is done",
        "Also while you are muted",
        view.say_done,
        false,
    ) {
        action = Some(MenuAction::SayDone(on));
    }
    if let Some(on) = toggle(
        "assistant.menu.catch_up",
        "Catch me up when I come back",
        "What ended, what needs you",
        view.catch_up,
        false,
    ) {
        action = Some(MenuAction::CatchUp(on));
    }
    if let Some(on) = toggle(
        "assistant.menu.idle_off",
        "Turn my microphone off",
        "After 5 minutes without a word",
        view.idle_off,
        true,
    ) {
        action = Some(MenuAction::IdleOff(on));
    }
    action
}

fn stop_row(ui: &mut Ui, theme: &Theme) -> Option<MenuAction> {
    ui.add_space(theme.space.s4);
    rule(ui, theme);
    ui.add_space(theme.space.s4);
    let stop = Row {
        id: "assistant.menu.stop_all",
        label: "Stop everything",
        value: "Every agent, now",
        icon: None,
        protected: true,
    };
    let pressed = stop.show(ui, theme).clicked();
    if pressed {
        ui.close();
    }
    pressed.then_some(MenuAction::StopAll)
}

fn name_field(ui: &mut Ui, theme: &Theme, name: &mut String) -> bool {
    let c = theme.colors;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
    let id = egui::Id::unique("assistant.menu.name");
    let focused = ui.memory(|memory| memory.has_focus(id));
    let line = if focused { c.accent } else { c.border_strong };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r9),
        c.bg,
        Stroke::new(1.0, line),
        egui::StrokeKind::Inside,
    );
    let edit = egui::TextEdit::singleline(name)
        .id(id)
        .char_limit(ASSISTANT_NAME_MAX as usize)
        .font(font_medium(theme.text.base))
        .text_color(c.text)
        .align(Align2::LEFT_CENTER)
        .frame(Frame::NONE);
    let response = ui.put(rect.shrink2(vec2(theme.space.s12, 1.0)), edit);
    AgentControl::text_input("assistant.menu.name", "Name").attach(ui, &response);
    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter))
}

struct Row<'a> {
    id: &'a str,
    label: &'a str,
    value: &'a str,
    icon: Option<Icon>,
    protected: bool,
}

impl Row<'_> {
    fn show(&self, ui: &mut Ui, theme: &Theme) -> Response {
        let c = theme.colors;
        let size = vec2(ui.available_width(), ROW);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let control = AgentControl::button(self.id, format!("{}: {}", self.label, self.value));
        if self.protected {
            control.protected().attach(ui, &response);
        } else {
            control.attach(ui, &response);
        }
        if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(
                rect.expand2(vec2(theme.space.s8, 0.0)),
                theme.radii.r8,
                c.hover,
            );
        }
        let side = 15.0;
        let icon = Rect::from_center_size(
            pos2(rect.right() - side / 2.0, rect.center().y),
            vec2(side, side),
        );
        if let Some(drawn) = self.icon {
            drawn.paint(ui, icon, c.text_2);
        }
        let label = ui.painter().text(
            rect.left_center(),
            Align2::LEFT_CENTER,
            self.label,
            font_medium(theme.text.base),
            c.text,
        );
        let end = match self.icon {
            Some(_) => icon.left() - theme.space.s6,
            None => rect.right(),
        };
        let value = crate::elide::one_line(
            ui.painter(),
            self.value,
            font_regular(theme.text.base),
            c.text_2,
            end - label.right() - theme.space.s16,
        );
        let at = pos2(end - value.size().x, rect.center().y - value.size().y / 2.0);
        ui.painter().galley(at, value, c.text_2);
        response.on_hover_cursor(CursorIcon::PointingHand)
    }
}

fn microphones(ui: &mut Ui, theme: &Theme, view: &MenuView<'_>) -> Option<Option<String>> {
    let mut picked = None;
    let row = theme.sizes.row;
    if view.microphones.is_empty() {
        ui.allocate_ui(vec2(ui.available_width(), row), |ui| {
            ui.centered_and_justified(|ui| caption(ui, theme, "Looking for microphones\u{2026}"));
        });
        return None;
    }
    egui::ScrollArea::vertical()
        .id_salt("assistant-microphones")
        .max_height(row * MIC_ROWS)
        .auto_shrink([false, true])
        .show_rows(ui, row, view.microphones.len() + 1, |ui, range| {
            for index in range {
                let mic = index.checked_sub(1).and_then(|at| view.microphones.get(at));
                let id = mic.map(|mic| mic.id.as_str());
                let name = mic.map_or(DEFAULT_MICROPHONE, |mic| mic.name.as_str());
                if microphone_row(ui, theme, id, name, view.microphone == id) {
                    picked = Some(id.map(str::to_owned));
                }
            }
        });
    ui.add_space(theme.space.s4);
    picked
}

fn microphone_row(ui: &mut Ui, theme: &Theme, id: Option<&str>, name: &str, on: bool) -> bool {
    let c = theme.colors;
    let size = vec2(ui.available_width(), theme.sizes.row);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    AgentControl::menu_item(
        format!("assistant.menu.microphone:{}", id.unwrap_or("auto")),
        name,
    )
    .selected(on)
    .protected()
    .attach(ui, &response);
    if on || response.hovered() || response.has_focus() {
        let fill = if on { c.selected } else { c.hover };
        ui.painter().rect_filled(rect, theme.radii.r8, fill);
    }
    let inner = rect.shrink2(vec2(theme.space.s10, 0.0));
    let mut room = inner.width();
    if on {
        let side = 15.0;
        let mark = Rect::from_center_size(
            pos2(inner.right() - side / 2.0, rect.center().y),
            vec2(side, side),
        );
        icons::CHECK.paint(ui, mark, c.accent_ink);
        room -= side + theme.space.s8;
    }
    crate::elide::paint_left(
        ui.painter(),
        inner.left_center(),
        name,
        font_regular(theme.text.card_title),
        if on { c.text } else { c.text_2 },
        room,
    );
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(crate::approvals::PEOPLE_ONLY)
        .clicked()
}

fn switch_row(
    ui: &mut Ui,
    theme: &Theme,
    id: &str,
    label: &str,
    detail: &str,
    on: bool,
    protected: bool,
) -> bool {
    let c = theme.colors;
    let line = theme.text.base * theme.text.line;
    let small = theme.text.dense * theme.text.line;
    let height = line + small + 2.0 * theme.space.s8;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let size = Switch::size(theme);
    let place = Align2::RIGHT_CENTER.align_size_within_rect(size, rect);
    let mut switch = Switch::new(id, label, on);
    if protected {
        switch = switch.protected();
    }
    let room = place.left() - rect.left() - theme.space.s12;
    let top = rect.top() + theme.space.s8;
    crate::elide::paint_left(
        ui.painter(),
        pos2(rect.left(), top + line / 2.0),
        label,
        font_medium(theme.text.base),
        c.text,
        room,
    );
    crate::elide::paint_left(
        ui.painter(),
        pos2(rect.left(), top + line + small / 2.0),
        detail,
        font_regular(theme.text.dense),
        c.text_muted,
        room,
    );
    switch.show_at(ui, theme, place).clicked()
}
