use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Layout, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use forge_core::voice_pack::{VoicePackState, VoicePackView, VoicePart, VoicePartView};
use std::path::Path;

use super::shape::Place;
use crate::drive::AgentControl;
use crate::icons::{self, Icon};
use crate::kit::{Btn, bytes_text};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

const COLUMN: f32 = 560.0;
const BALL: f32 = 67.5;
const HIT: f32 = 1.33;
const SMALL_BALL: f32 = 28.0;
const COMPACT: f32 = 680.0;
const CHOOSE: &str = "Choose folder";
const WAITING: &str = "Forge is asking what is already there\u{2026}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupAction {
    Back,
    Folder,
    Download,
    DownloadHere,
    Stop,
    Talk,
}

pub struct SetupView<'a> {
    pub pack: Option<&'a VoicePackView>,
    pub folder: Option<&'a Path>,
    pub system_drive: bool,
    pub name: &'a str,
    pub problem: Option<&'a str>,
    pub engine: &'a str,
    pub too_old: bool,
}

pub struct SetupPlan {
    pub ball: Option<Place>,
    compact: bool,
    column: Rect,
}

pub fn plan(theme: &Theme, area: Rect, content: f32) -> SetupPlan {
    let top = area.top() + theme.space.s10 + theme.sizes.button;
    let room = area.bottom() - top - theme.space.s16 - theme.space.s14 - content;
    let radius = (room / (2.0 * HIT)).min(BALL);
    let ball = radius >= SMALL_BALL;
    let radius = if ball { radius } else { 0.0 };
    let slack = (room - 2.0 * HIT * radius).max(0.0) * 0.3;
    let centre = pos2(area.center().x, top + slack + HIT * radius);
    let width = COLUMN.min(area.width() - 2.0 * theme.space.s22);
    let start = centre.y + HIT * radius + theme.space.s16;
    SetupPlan {
        ball: ball.then_some(Place { centre, radius }),
        compact: area.height() < COMPACT,
        column: Rect::from_min_max(
            pos2(area.center().x - width / 2.0, start),
            pos2(
                area.center().x + width / 2.0,
                area.bottom() - theme.space.s14,
            ),
        ),
    }
}

pub fn missing_space(pack: &VoicePackView) -> Option<u64> {
    let left = pack.bytes().saturating_sub(pack.have());
    pack.free_bytes
        .and_then(|free| left.checked_sub(free))
        .filter(|short| *short > 0)
}

fn asks_for_folder(pack: &VoicePackView, picked: Option<&Path>, system_drive: bool) -> bool {
    system_drive
        && picked.is_none()
        && pack.have() == 0
        && !matches!(
            pack.state,
            VoicePackState::Downloading | VoicePackState::Ready
        )
}

fn drive_words(pack: &VoicePackView) -> String {
    let folder = pack.folder.to_string_lossy();
    let drive = match folder.get(..2) {
        Some(letter) if letter.ends_with(':') => format!("your {letter} drive"),
        _ => "your system drive".to_owned(),
    };
    format!(
        "{} would go on {drive}. Choose a folder on another drive to keep it free.",
        bytes_text(pack.bytes())
    )
}

fn about(part: VoicePart) -> (Icon, &'static str, &'static str) {
    match part {
        VoicePart::Words => (
            icons::MIC,
            "Understands you",
            "Shows your words while you speak. English works best.",
        ),
        VoicePart::Voice => (
            icons::SOUND,
            "Speaks like a person",
            "Twelve voices to choose from.",
        ),
        VoicePart::Turns => (
            icons::WAVE,
            "Knows when you are done",
            "Waits while you think, and ignores its own voice.",
        ),
    }
}

pub fn show(
    ui: &mut Ui,
    theme: &Theme,
    plan: &SetupPlan,
    view: &SetupView<'_>,
) -> (Option<SetupAction>, f32) {
    let mut column = ui.new_child(
        UiBuilder::new()
            .max_rect(plan.column)
            .id_salt("assistant-setup")
            .layout(Layout::top_down(Align::Center)),
    );
    let mut action = None;
    let mut height = 0.0;
    egui::ScrollArea::vertical()
        .id_salt("assistant-setup-scroll")
        .auto_shrink([false, false])
        .show(&mut column, |ui| {
            let top = ui.cursor().top();
            action = content(ui, theme, view, plan.compact);
            height = ui.min_rect().bottom() - top;
        });
    (action, height)
}

fn text(ui: &mut Ui, words: &str, font: egui::FontId, ink: Color32) {
    ui.add(
        egui::Label::new(RichText::new(words).font(font).color(ink))
            .selectable(false)
            .halign(Align::Center),
    );
}

fn content(ui: &mut Ui, theme: &Theme, view: &SetupView<'_>, compact: bool) -> Option<SetupAction> {
    let c = theme.colors;
    let pad = if compact {
        theme.space.s8
    } else {
        theme.space.s14
    };
    let mut action = None;
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    text(
        ui,
        &format!("Talk to {}", view.name),
        font_semibold(theme.text.title),
        c.text,
    );
    ui.add_space(theme.space.s8);
    let promise = format!(
        "After one download, listening and speaking happen on this PC. \
         Your voice is never recorded or sent. \
         Only the text goes to {}, like a typed message.",
        view.engine
    );
    text(ui, &promise, font_regular(theme.text.base), c.text_2);
    ui.add_space(theme.space.s18);
    let Some(pack) = view.pack else {
        text(
            ui,
            view.problem.unwrap_or(WAITING),
            font_regular(theme.text.base),
            c.text_muted,
        );
        return None;
    };
    for part in &pack.parts {
        part_row(ui, theme, part, pack.have() > 0, pad);
    }
    let ask = asks_for_folder(pack, view.folder, view.system_drive);
    if folder_row(ui, theme, pack, view.folder, ask, pad) {
        action = Some(SetupAction::Folder);
    }
    ui.add_space(theme.space.s14);
    let elsewhere = view.folder.is_some_and(|folder| folder != pack.folder);
    let short = missing_space(pack).filter(|_| !elsewhere);
    let begun = pack.have() > 0 && pack.state != VoicePackState::Ready;
    if begun || pack.state == VoicePackState::Downloading {
        progress(ui, theme, pack);
        ui.add_space(theme.space.s14);
    }
    let trouble = match (&pack.state, short) {
        _ if view.too_old => Some(forge_voice::helper::TOO_OLD.to_owned()),
        (VoicePackState::Ready | VoicePackState::Downloading, _) => None,
        (_, Some(short)) => Some(format!(
            "This drive needs {} more free space. Free some, or choose another folder.",
            bytes_text(short)
        )),
        (VoicePackState::Failed(why), None) if !ask => Some(why.clone()),
        _ => None,
    };
    if let Some(trouble) = trouble.as_deref().or(view.problem) {
        let response = ui.add(
            egui::Label::new(
                RichText::new(trouble)
                    .font(font_regular(theme.text.card_title))
                    .color(c.error),
            )
            .halign(Align::Center),
        );
        AgentControl::info("assistant.setup.problem", trouble).attach(ui, &response);
        ui.add_space(theme.space.s14);
    }
    if ask && short.is_none() {
        let words = drive_words(pack);
        let response = ui.add(
            egui::Label::new(
                RichText::new(words.as_str())
                    .font(font_regular(theme.text.base))
                    .color(c.warn),
            )
            .halign(Align::Center),
        );
        AgentControl::info("assistant.setup.drive", words.as_str()).attach(ui, &response);
        ui.add_space(theme.space.s14);
    }
    let off = if view.too_old {
        Some("This processor is too old")
    } else {
        short.map(|_| "There is not enough free space")
    };
    if let Some(pressed) = buttons(ui, theme, pack, view.name, off, ask) {
        action = Some(pressed);
    }
    if pack.state == VoicePackState::Downloading {
        ui.add_space(theme.space.s18);
        text(
            ui,
            "You can go on working. The download continues while Forge is open.",
            font_regular(theme.text.dense),
            c.text_muted,
        );
    }
    action
}

fn line(ui: &mut Ui, theme: &Theme, rect: Rect) {
    ui.painter().hline(
        rect.x_range(),
        rect.top() + 0.5,
        Stroke::new(1.0, theme.colors.border),
    );
}

fn part_row(ui: &mut Ui, theme: &Theme, part: &VoicePartView, begun: bool, pad: f32) {
    let c = theme.colors;
    let (icon, title, detail) = about(part.part);
    let first = theme.text.base * theme.text.line;
    let second = theme.text.card_title * theme.text.line;
    let width = ui.available_width();
    let side = 20.0;
    let left = side + theme.space.s14;
    let size = if part.ready {
        "Ready".to_owned()
    } else if begun && part.have > 0 {
        format!("{} of {}", bytes_text(part.have), bytes_text(part.bytes))
    } else {
        bytes_text(part.bytes)
    };
    let size = ui.painter().layout_no_wrap(
        size,
        font_regular(theme.text.card_title),
        if part.ready { c.ok } else { c.text_2 },
    );
    let room = width - left - size.size().x - theme.space.s14;
    let detail = ui.painter().layout(
        detail.to_owned(),
        font_regular(theme.text.card_title),
        c.text_muted,
        room,
    );
    let height = 2.0 * pad + first + detail.size().y.max(second);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    AgentControl::info(
        format!("assistant.setup.{:?}", part.part).to_lowercase(),
        format!("{title}: {}", size.text()),
    )
    .attach(ui, &response);
    line(ui, theme, rect);
    let top = rect.top() + pad;
    icon.paint(
        ui,
        Rect::from_min_size(pos2(rect.left(), top + 1.0), vec2(side, side)),
        c.accent_ink,
    );
    ui.painter().text(
        pos2(rect.left() + left, top + first / 2.0),
        Align2::LEFT_CENTER,
        title,
        font_semibold(theme.text.base),
        c.text,
    );
    ui.painter()
        .galley(pos2(rect.left() + left, top + first), detail, c.text_muted);
    let at = pos2(
        rect.right() - size.size().x,
        top + (first - size.size().y) / 2.0,
    );
    ui.painter().galley(at, size, c.text_2);
}

fn folder_row(
    ui: &mut Ui,
    theme: &Theme,
    pack: &VoicePackView,
    picked: Option<&Path>,
    ask: bool,
    pad: f32,
) -> bool {
    let c = theme.colors;
    let font = font_regular(theme.text.card_title);
    let height = 2.0 * pad + theme.text.card_title * theme.text.line;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    line(ui, theme, rect);
    let label = ui.painter().text(
        rect.left_center(),
        Align2::LEFT_CENTER,
        "Saved in",
        font.clone(),
        c.text_muted,
    );
    let mut end = rect.right();
    let mut clicked = false;
    if !ask && pack.have() == 0 && pack.state != VoicePackState::Downloading {
        let words = CHOOSE;
        let galley = ui.painter().layout_no_wrap(
            words.to_owned(),
            font_semibold(theme.text.card_title),
            c.text_2,
        );
        let place = Rect::from_min_max(
            pos2(end - galley.size().x - theme.space.s8, rect.top() + 6.0),
            pos2(end + theme.space.s8, rect.bottom() - 6.0),
        );
        let response = ui.interact(
            place,
            egui::Id::unique("assistant.setup.folder"),
            Sense::click(),
        );
        AgentControl::button("assistant.setup.folder", CHOOSE)
            .protected()
            .attach(ui, &response);
        if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(place, theme.radii.r8, c.hover);
        }
        let at = pos2(
            end - galley.size().x,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(at, galley, c.text_2);
        clicked = response.on_hover_cursor(CursorIcon::PointingHand).clicked();
        end = place.left();
    }
    let left = label.right() + theme.space.s10;
    let folder = picked.unwrap_or(&pack.folder).display().to_string();
    let path = crate::elide::middle(
        ui.painter(),
        &folder,
        font,
        c.text,
        end - left - theme.space.s8,
    );
    let place = Rect::from_min_size(
        pos2(left, rect.center().y - path.size().y / 2.0),
        path.size(),
    );
    let response = ui.interact(
        place,
        egui::Id::unique("assistant.setup.path"),
        Sense::hover(),
    );
    AgentControl::info("assistant.setup.path", folder.as_str()).attach(ui, &response);
    ui.painter().galley(place.min, path, c.text);
    response.on_hover_text(folder);
    clicked
}

fn progress(ui: &mut Ui, theme: &Theme, pack: &VoicePackView) {
    let c = theme.colors;
    let share = pack.have() as f64 / pack.bytes().max(1) as f64;
    let share = share.clamp(0.0, 1.0) as f32;
    let font = font_regular(theme.text.card_title);
    let words = format!(
        "{} of {}",
        bytes_text(pack.have()),
        bytes_text(pack.bytes())
    );
    let state = match pack.state {
        VoicePackState::Downloading if share >= 1.0 => "Checking the files",
        VoicePackState::Downloading => "Downloading",
        VoicePackState::Failed(_) => "Not finished",
        _ => "Stopped",
    };
    let height = theme.text.card_title * theme.text.line + theme.space.s8 + theme.space.s6;
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    AgentControl::info("assistant.setup.progress", format!("{state}, {words}"))
        .attach(ui, &response);
    ui.painter().text(
        rect.left_top(),
        Align2::LEFT_TOP,
        state,
        font.clone(),
        c.text,
    );
    ui.painter().text(
        rect.right_top(),
        Align2::RIGHT_TOP,
        format!("{words} \u{b7} {}%", (share * 100.0) as u32),
        font,
        c.text_muted,
    );
    let track = Rect::from_min_max(pos2(rect.left(), rect.bottom() - theme.space.s6), rect.max);
    let round = track.height() / 2.0;
    ui.painter().rect_filled(track, round, c.selected);
    let fill = if matches!(pack.state, VoicePackState::Downloading) {
        c.accent
    } else {
        c.text_muted
    };
    let done = Rect::from_min_size(
        track.min,
        vec2((track.width() * share).max(track.height()), track.height()),
    );
    ui.painter().rect_filled(done, round, fill);
}

pub(super) struct Big<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub primary: bool,
    pub protected: bool,
    pub off: Option<&'a str>,
}

impl Big<'_> {
    fn pad(&self, theme: &Theme) -> f32 {
        if self.primary {
            theme.space.s22 + theme.space.s2
        } else {
            theme.space.s18 + theme.space.s2
        }
    }

    pub fn width(&self, ui: &Ui, theme: &Theme) -> f32 {
        let font = self.font(theme);
        crate::theme::text_width(ui.painter(), self.label, font) + 2.0 * self.pad(theme)
    }

    fn font(&self, theme: &Theme) -> egui::FontId {
        if self.primary {
            font_semibold(theme.text.base)
        } else {
            font_medium(theme.text.base)
        }
    }

    pub fn show(&self, ui: &mut Ui, theme: &Theme) -> bool {
        let c = theme.colors;
        let sense = if self.off.is_none() {
            Sense::click()
        } else {
            Sense::hover()
        };
        let size = vec2(self.width(ui, theme), theme.sizes.talk_pill);
        let (rect, response) = ui.allocate_exact_size(size, sense);
        let mut control = AgentControl::button(self.id, self.label);
        if self.protected {
            control = control.protected();
        }
        if let Some(why) = self.off {
            control = control.disabled(why);
        }
        control.attach(ui, &response);
        let hot = response.hovered() || response.has_focus();
        let (fill, edge, ink) = match (self.off.is_some(), self.primary) {
            (true, _) => (c.selected, c.selected, c.text_muted),
            (false, true) => {
                let tone = crate::kit::Tone::Primary;
                let look = crate::kit::face(theme, tone, Some(crate::kit::interaction(&response)));
                (look.fill, look.fill, look.ink)
            }
            (false, false) => (if hot { c.hover } else { c.surface_2 }, c.border, c.text),
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(theme.radii.r12),
            fill,
            Stroke::new(1.0, edge),
            StrokeKind::Inside,
        );
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            self.label,
            self.font(theme),
            ink,
        );
        match self.off {
            Some(why) => {
                response.on_hover_text(why);
                false
            }
            None if self.protected => response
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(crate::approvals::PEOPLE_ONLY)
                .clicked(),
            None => response.on_hover_cursor(CursorIcon::PointingHand).clicked(),
        }
    }
}

fn buttons(
    ui: &mut Ui,
    theme: &Theme,
    pack: &VoicePackView,
    name: &str,
    off: Option<&str>,
    ask: bool,
) -> Option<SetupAction> {
    let left = bytes_text(pack.bytes().saturating_sub(pack.have()));
    let (label, action) = match pack.state {
        VoicePackState::Ready => (format!("Talk to {name}"), SetupAction::Talk),
        VoicePackState::Downloading => ("Stop".to_owned(), SetupAction::Stop),
        _ if ask => (CHOOSE.to_owned(), SetupAction::Folder),
        _ if pack.have() > 0 => (format!("Download the last {left}"), SetupAction::Download),
        _ => (format!("Download {left}"), SetupAction::Download),
    };
    let stop = action == SetupAction::Stop;
    let main = Big {
        id: match action {
            SetupAction::Stop => "assistant.setup.stop",
            SetupAction::Talk => "assistant.talk",
            SetupAction::Folder => "assistant.setup.folder",
            _ => "assistant.setup.download",
        },
        label: &label,
        primary: !stop,
        protected: true,
        off: off.filter(|_| action == SetupAction::Download),
    };
    let here = Big {
        id: "assistant.setup.here",
        label: "Download here",
        primary: false,
        protected: true,
        off,
    };
    let other = Big {
        id: "assistant.setup.later",
        label: if stop { "Back to work" } else { "Not now" },
        primary: false,
        protected: false,
        off: None,
    };
    let gap = theme.space.s10;
    let ready = action == SetupAction::Talk;
    let mut width = main.width(ui, theme);
    if ask {
        width += gap + here.width(ui, theme);
    }
    if !ready {
        width += gap + other.width(ui, theme);
    }
    let mut pressed = None;
    ui.allocate_ui_with_layout(
        vec2(width, theme.sizes.talk_pill),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            if main.show(ui, theme) {
                pressed = Some(action);
            }
            if ask && here.show(ui, theme) {
                pressed = Some(SetupAction::DownloadHere);
            }
            if !ready && other.show(ui, theme) {
                pressed = Some(SetupAction::Back);
            }
        },
    );
    pressed
}

pub fn back(ui: &mut Ui, theme: &Theme, area: Rect) -> bool {
    let place = Rect::from_min_size(
        area.min + vec2(theme.space.s14, theme.space.s10),
        vec2(theme.sizes.icon_button, theme.sizes.button),
    );
    let mut bar = ui.new_child(
        UiBuilder::new()
            .max_rect(place)
            .id_salt("assistant-page-back"),
    );
    Btn::new("assistant.back", "Back")
        .quiet()
        .icon(icons::BACK)
        .clicked(&mut bar, theme)
}
