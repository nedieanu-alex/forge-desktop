use egui::{
    Align, Align2, CornerRadius, CursorIcon, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, pos2, vec2,
};
use forge_voice::VoiceInfo;

use super::setup::Big;
use super::shape::Place;
use super::voice::{FIRST_HUMAN, HUMAN};
use crate::drive::AgentControl;
use crate::icons;
use crate::kit::Btn;
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

pub const SAMPLE: &str = "Good evening. Three agents are working, and one of them needs you.";
const WIDE: f32 = 1080.0;
const BALL: f32 = 102.0;
const HIT: f32 = 1.33;
const SMALL_BALL: f32 = 48.0;
const LEFT: f32 = 420.0;
const RIGHT: f32 = 640.0;
const ROW: f32 = 52.0;
const TWO_COLUMNS: f32 = 420.0;

struct Person {
    id: &'static str,
    name: &'static str,
    kind: &'static str,
}

const fn person(id: &'static str, name: &'static str, kind: &'static str) -> Person {
    Person { id, name, kind }
}

const BRITISH: [Person; 8] = [
    person("charles", "Charles", "Man"),
    person("paul", "Paul", "Man"),
    person("peter_yearsley", "Peter", "Man"),
    person("stuart_bell", "Stuart", "Man"),
    person("anna", "Anna", "Woman"),
    person("vera", "Vera", "Woman"),
    person("fantine", "Fantine", "Woman"),
    person("eponine", "Eponine", "Woman, Scottish"),
];
const AMERICAN: [Person; 4] = [
    person("george", "George", "Man"),
    person("michael", "Michael", "Man"),
    person("jane", "Jane", "Woman"),
    person("mary", "Mary", "Woman"),
];

const RATES: [(&str, &str, u16); 3] = [
    ("85", "Calm", 85),
    ("100", "Normal", 100),
    ("120", "Quick", 120),
];

pub fn voice_name<'a>(name: Option<&'a str>, computer: &'a [VoiceInfo], human: bool) -> &'a str {
    let id = match name {
        Some(name) => match name.strip_prefix(HUMAN) {
            Some(id) => id,
            None => {
                let found = computer.iter().find(|voice| voice.id == name);
                return found.map_or("Chosen for you", |voice| voice.name.as_str());
            }
        },
        None if human => FIRST_HUMAN,
        None => return "Chosen for you",
    };
    BRITISH
        .iter()
        .chain(&AMERICAN)
        .find(|person| person.id == id)
        .map_or("Chosen for you", |person| person.name)
}

#[derive(Debug, Clone, PartialEq)]
pub struct VoicesPage {
    pub picked: Option<String>,
    pub rate: u16,
    pub playing: Option<String>,
    pub computer: bool,
    pub removing: bool,
}

impl VoicesPage {
    pub fn new(picked: Option<String>, rate: u16, human: bool) -> Self {
        VoicesPage {
            picked: picked.or_else(|| human.then(|| format!("{HUMAN}{FIRST_HUMAN}"))),
            rate,
            playing: None,
            computer: !human,
            removing: false,
        }
    }
}

pub struct VoicesView<'a> {
    pub computer: &'a [VoiceInfo],
    pub human: bool,
    pub problem: Option<&'a str>,
    pub in_use: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoicesAction {
    Hear(String),
    Rate(u16),
    Use,
    Download,
    Remove,
}

pub struct VoicesPlan {
    pub ball: Place,
    left: Rect,
    right: Rect,
    wide: bool,
}

fn left_height(theme: &Theme) -> f32 {
    theme.text.title * theme.text.line
        + 2.0 * theme.text.session_title * theme.text.line
        + 3.0 * theme.space.s22
        + 36.0
        + theme.sizes.talk_pill
}

pub fn plan(theme: &Theme, area: Rect) -> VoicesPlan {
    let head = area.top() + theme.space.s10 + theme.sizes.button + theme.space.s10;
    if area.width() >= WIDE {
        let below = theme.space.s18 + left_height(theme);
        let room = area.bottom() - head - below - theme.space.s14;
        let radius = (room / (2.0 * HIT)).clamp(SMALL_BALL, BALL);
        let tall = 2.0 * HIT * radius + below;
        let top = head.max(area.center().y - tall / 2.0);
        let spare = ((area.width() - LEFT - RIGHT) / 3.0).max(theme.space.s14);
        let left = area.left() + spare;
        let centre = pos2(left + LEFT / 2.0, top + HIT * radius);
        let list = left + LEFT + spare;
        return VoicesPlan {
            ball: Place { centre, radius },
            left: Rect::from_min_max(
                pos2(left, centre.y + HIT * radius + theme.space.s18),
                pos2(left + LEFT, area.bottom()),
            ),
            right: Rect::from_min_max(
                pos2(list, area.top() + 84.0_f32.min(area.height() * 0.1)),
                pos2(
                    (list + RIGHT).min(area.right() - theme.space.s14),
                    area.bottom() - theme.space.s14,
                ),
            ),
            wide: true,
        };
    }
    let radius = SMALL_BALL;
    let width = RIGHT.min(area.width() - 2.0 * theme.space.s22);
    let start = area.center().x - width / 2.0;
    let centre = pos2(start + HIT * radius, head + HIT * radius + theme.space.s14);
    let top = Rect::from_min_max(
        pos2(centre.x + HIT * radius + theme.space.s22, head),
        pos2(
            start + width,
            head + 2.0 * HIT * radius + 2.0 * theme.space.s14,
        ),
    );
    VoicesPlan {
        ball: Place { centre, radius },
        left: top,
        right: Rect::from_min_max(
            pos2(start, top.bottom() + theme.space.s14),
            pos2(start + width, area.bottom() - theme.space.s14),
        ),
        wide: false,
    }
}

pub fn show(
    ui: &mut Ui,
    theme: &Theme,
    plan: &VoicesPlan,
    page: &mut VoicesPage,
    view: &VoicesView<'_>,
) -> Option<VoicesAction> {
    let mut action = chosen(ui, theme, plan, page, view);
    let mut list = ui.new_child(
        UiBuilder::new()
            .max_rect(plan.right)
            .id_salt("assistant-voices")
            .ui_stack_info(crate::kit::stack_fill(theme.colors.panel)),
    );
    crate::kit::soft_fade(&mut list, theme);
    egui::ScrollArea::vertical()
        .id_salt("assistant-voices-list")
        .auto_shrink([false, false])
        .show(&mut list, |ui| {
            if let Some(picked) = voices(ui, theme, page, view) {
                action = Some(picked);
            }
        });
    action
}

fn chosen(
    ui: &mut Ui,
    theme: &Theme,
    plan: &VoicesPlan,
    page: &VoicesPage,
    view: &VoicesView<'_>,
) -> Option<VoicesAction> {
    let c = theme.colors;
    let mut action = None;
    let align = if plan.wide { Align::Center } else { Align::Min };
    let mut side = ui.new_child(
        UiBuilder::new()
            .max_rect(plan.left)
            .id_salt("assistant-voice-chosen")
            .layout(Layout::top_down(align)),
    );
    side.spacing_mut().item_spacing = vec2(0.0, 0.0);
    let label = |ui: &mut Ui, words: &str, font: egui::FontId, ink: egui::Color32| {
        ui.add(
            egui::Label::new(RichText::new(words).font(font).color(ink))
                .selectable(false)
                .halign(align),
        );
    };
    let name = voice_name(page.picked.as_deref(), view.computer, view.human);
    label(&mut side, name, font_semibold(theme.text.title), c.text);
    side.add_space(theme.space.s6);
    let (words, ink) = match view.problem {
        Some(why) => (why.to_owned(), c.error),
        None => (format!("\u{201c}{SAMPLE}\u{201d}"), c.text_2),
    };
    label(
        &mut side,
        &words,
        font_regular(theme.text.session_title),
        ink,
    );
    side.add_space(if plan.wide {
        theme.space.s22
    } else {
        theme.space.s10
    });
    let use_it = Big {
        id: "assistant.voice.use",
        label: "Use this voice",
        primary: true,
        protected: false,
        off: view.in_use.then_some("He speaks with this voice already"),
    };
    if plan.wide {
        if let Some(rate) = rates(&mut side, theme, page.rate) {
            action = Some(VoicesAction::Rate(rate));
        }
        side.add_space(theme.space.s22);
        if use_it.show(&mut side, theme) {
            action = Some(VoicesAction::Use);
        }
    } else {
        let size = vec2(side.available_width(), theme.sizes.talk_pill);
        let row = Layout::left_to_right(Align::Center);
        side.allocate_ui_with_layout(size, row, |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s14;
            if let Some(rate) = rates(ui, theme, page.rate) {
                action = Some(VoicesAction::Rate(rate));
            }
            if use_it.show(ui, theme) {
                action = Some(VoicesAction::Use);
            }
        });
    }
    action
}

fn rates(ui: &mut Ui, theme: &Theme, rate: u16) -> Option<u16> {
    let c = theme.colors;
    let near = RATES
        .iter()
        .enumerate()
        .min_by_key(|(_, (_, _, pct))| pct.abs_diff(rate))
        .map(|(index, _)| index);
    let width = 270.0_f32.min(ui.available_width());
    let (rect, _) = ui.allocate_exact_size(vec2(width, 36.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, theme.radii.r10, crate::kit::well_fill(theme));
    let inner = rect.shrink(3.0);
    let step = inner.width() / RATES.len() as f32;
    let mut picked = None;
    for (index, (key, label, pct)) in RATES.into_iter().enumerate() {
        let cell = Rect::from_min_size(
            pos2(inner.left() + index as f32 * step, inner.top()),
            vec2(step, inner.height()),
        );
        let on = near == Some(index);
        let id = format!("assistant.voice.rate:{key}");
        let response = ui.interact(cell, egui::Id::unique(&id), Sense::click());
        AgentControl::tab(id, label)
            .selected(on)
            .attach(ui, &response);
        if on {
            let fill = theme.segment_fill(crate::kit::well_fill(theme));
            ui.painter().rect_filled(cell, theme.radii.r8, fill);
        }
        if response.has_focus() {
            ui.painter().rect_stroke(
                cell,
                theme.radii.r8,
                Stroke::new(1.0, c.border_focus),
                StrokeKind::Inside,
            );
        }
        ui.painter().text(
            cell.center(),
            Align2::CENTER_CENTER,
            label,
            font_medium(theme.text.button),
            if on || response.hovered() || response.has_focus() {
                c.text
            } else {
                c.text_muted
            },
        );
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            picked = Some(pct);
        }
    }
    picked
}

struct Cell<'a> {
    id: String,
    name: &'a str,
    kind: &'a str,
}

fn voices(
    ui: &mut Ui,
    theme: &Theme,
    page: &mut VoicesPage,
    view: &VoicesView<'_>,
) -> Option<VoicesAction> {
    let c = theme.colors;
    let mut action = None;
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    let line = |ui: &mut Ui, words: &str, font: egui::FontId, ink: egui::Color32| {
        ui.add(egui::Label::new(RichText::new(words).font(font).color(ink)).selectable(false));
    };
    line(
        ui,
        "Pick a voice",
        font_semibold(theme.text.heading),
        c.text,
    );
    ui.add_space(theme.space.s4);
    let note = if view.human {
        "Click one to hear it. They all run on this PC."
    } else {
        "Click one to hear it. Twelve voices that sound like a person come with one download."
    };
    line(ui, note, font_regular(theme.text.base), c.text_muted);
    if view.human {
        for (title, people) in [("British", &BRITISH[..]), ("American", &AMERICAN[..])] {
            ui.add_space(theme.space.s22);
            let cells: Vec<Cell<'_>> = people
                .iter()
                .map(|person| Cell {
                    id: format!("{HUMAN}{}", person.id),
                    name: person.name,
                    kind: person.kind,
                })
                .collect();
            action = group(ui, theme, title, &cells, page).or(action);
        }
    } else {
        ui.add_space(theme.space.s18);
        let offer = Big {
            id: "assistant.voice.download",
            label: "See the download\u{2026}",
            primary: false,
            protected: false,
            off: None,
        };
        if offer.show(ui, theme) {
            action = Some(VoicesAction::Download);
        }
    }
    if view.human {
        ui.add_space(theme.space.s22);
        if fold(ui, theme, page.computer) {
            page.computer = !page.computer;
        }
    }
    if page.computer {
        ui.add_space(if view.human {
            theme.space.s6
        } else {
            theme.space.s22
        });
        let cells: Vec<Cell<'_>> = view
            .computer
            .iter()
            .map(|voice| Cell {
                id: voice.id.clone(),
                name: &voice.name,
                kind: &voice.language,
            })
            .collect();
        let title = if view.human {
            "You press the ball to interrupt these; talking over them does not work"
        } else {
            "Voices that came with this computer"
        };
        if cells.is_empty() {
            line(
                ui,
                "This computer has no voices of its own.",
                font_regular(theme.text.card_title),
                c.text_muted,
            );
        } else {
            action = group(ui, theme, title, &cells, page).or(action);
        }
    }
    if view.human {
        ui.add_space(theme.space.s22);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if page.removing {
                line(
                    ui,
                    "Delete the downloaded files? You can download them again.",
                    font_regular(theme.text.card_title),
                    c.text_2,
                );
                if Btn::new("assistant.voice.remove.yes", "Delete")
                    .danger()
                    .protected()
                    .clicked(ui, theme)
                {
                    page.removing = false;
                    action = Some(VoicesAction::Remove);
                }
                if Btn::new("assistant.voice.remove.no", "Keep").clicked(ui, theme) {
                    page.removing = false;
                }
            } else if Btn::new("assistant.voice.remove", "Remove the download\u{2026}")
                .quiet()
                .protected()
                .clicked(ui, theme)
            {
                page.removing = true;
            }
        });
        ui.add_space(theme.space.s14);
    }
    action
}

fn fold(ui: &mut Ui, theme: &Theme, open: bool) -> bool {
    let c = theme.colors;
    let words = "Voices that came with this computer";
    let galley = ui.painter().layout_no_wrap(
        words.to_owned(),
        font_medium(theme.text.card_title),
        c.text_2,
    );
    let side = 15.0;
    let pad = theme.space.s12;
    let size = vec2(
        galley.size().x + side + theme.space.s6 + 2.0 * pad,
        theme.sizes.button,
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    AgentControl::button("assistant.voice.computer", words)
        .selected(open)
        .attach(ui, &response);
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, theme.radii.r8, c.hover);
    }
    let icon = Rect::from_center_size(
        pos2(rect.right() - pad - side / 2.0, rect.center().y),
        vec2(side, side),
    );
    let arrow = if open {
        icons::CHEVRON_DOWN
    } else {
        icons::CHEVRON_RIGHT
    };
    arrow.paint(ui, icon, c.text_2);
    let at = pos2(rect.left() + pad, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, c.text_2);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn group(
    ui: &mut Ui,
    theme: &Theme,
    title: &str,
    cells: &[Cell<'_>],
    page: &VoicesPage,
) -> Option<VoicesAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        ui.add_space(theme.space.s12);
        ui.add(
            egui::Label::new(
                RichText::new(title)
                    .font(font_regular(theme.text.dense))
                    .color(theme.colors.text_muted),
            )
            .truncate()
            .selectable(false),
        );
    });
    ui.add_space(theme.space.s8);
    let gap = vec2(theme.space.s12, theme.space.s6);
    let columns = if ui.available_width() >= TWO_COLUMNS {
        2
    } else {
        1
    };
    let width = (ui.available_width() - gap.x * (columns - 1) as f32) / columns as f32;
    let rows = cells.len().div_ceil(columns);
    let size = vec2(ui.available_width(), rows as f32 * (ROW + gap.y) - gap.y);
    let (all, _) = ui.allocate_exact_size(size, Sense::hover());
    for (index, cell) in cells.iter().enumerate() {
        let (column, row) = (index % columns, index / columns);
        let rect = Rect::from_min_size(
            pos2(
                all.left() + column as f32 * (width + gap.x),
                all.top() + row as f32 * (ROW + gap.y),
            ),
            vec2(width, ROW),
        );
        if voice(ui, theme, rect, cell, page) {
            action = Some(VoicesAction::Hear(cell.id.clone()));
        }
    }
    action
}

fn voice(ui: &mut Ui, theme: &Theme, rect: Rect, cell: &Cell<'_>, page: &VoicesPage) -> bool {
    let c = theme.colors;
    let key = format!("assistant.voice.name:{}", cell.id);
    let on = page.picked.as_deref() == Some(&cell.id);
    let playing = page.playing.as_deref() == Some(&cell.id);
    let response = ui.interact(rect, egui::Id::unique(&key), Sense::click());
    AgentControl::button(key, format!("Hear {}", cell.name))
        .selected(on)
        .attach(ui, &response);
    let focused = response.has_focus();
    if on || response.hovered() || focused {
        let (fill, edge) = match (on, focused) {
            (true, false) => (c.selected, c.accent),
            (true, true) => (c.selected, c.border_focus),
            (false, true) => (c.hover, c.border_focus),
            (false, false) => (c.hover, c.hover),
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(theme.radii.r10),
            fill,
            Stroke::new(1.0, edge),
            StrokeKind::Inside,
        );
    }
    let round = pos2(
        rect.left() + theme.space.s12 + theme.space.s14,
        rect.center().y,
    );
    ui.painter().circle_filled(
        round,
        theme.space.s14,
        if on { c.panel } else { c.surface_2 },
    );
    let (icon, side, ink) = if playing {
        (icons::WAVE, 15.0, c.accent_ink)
    } else {
        (icons::PLAY, 14.0, c.text)
    };
    icon.paint(ui, Rect::from_center_size(round, vec2(side, side)), ink);
    let mut right = rect.right() - theme.space.s12;
    if on {
        let side = 17.0;
        let mark =
            Rect::from_center_size(pos2(right - side / 2.0, rect.center().y), vec2(side, side));
        icons::CHECK.paint(ui, mark, c.accent_ink);
        right = mark.left() - theme.space.s8;
    }
    let left = round.x + theme.space.s14 + theme.space.s12;
    let name = crate::elide::one_line(
        ui.painter(),
        cell.name,
        font_semibold(theme.text.base),
        c.text,
        right - left,
    );
    let after = left + name.size().x + theme.space.s12;
    let at = pos2(left, rect.center().y - name.size().y / 2.0);
    ui.painter().galley(at, name, c.text);
    if right > after {
        crate::elide::paint_left(
            ui.painter(),
            pos2(after, rect.center().y),
            cell.kind,
            font_regular(theme.text.button),
            c.text_muted,
            right - after,
        );
    }
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}
