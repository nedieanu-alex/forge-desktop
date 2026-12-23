use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, pos2, vec2,
};

use crate::icons::{self, Icon};
use crate::kit::{
    Block, Btn, Chip, Choice, Dropdown, Seg, StateDot, Switch, TextBox, card_frame, text_width,
};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

const MODES: [(&str, &str); 3] = [("build", "Build"), ("plan", "Plan"), ("ask", "Ask")];
const SWATCH_COLUMNS: usize = 11;
const LABEL_COLUMN: f32 = 92.0;
const SWATCH_LABEL_GAP: f32 = 18.0;

pub fn show(ui: &mut Ui, theme: &Theme) {
    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, 0.0, theme.colors.bg);
    let pad_x = theme.space.s22 + theme.space.s2;
    let pad_y = theme.space.s22;
    let gap = theme.space.s14;
    let inner = full.shrink2(vec2(pad_x, pad_y));
    let column = ((inner.width() - gap * 2.0) / 2.0).min(theme.sizes.palette_width);
    let left = Rect::from_min_size(inner.min, vec2(column, inner.height()));
    let right = Rect::from_min_size(
        pos2(inner.left() + column + gap * 2.0, inner.top()),
        vec2(column, inner.height()),
    );
    ui.scope_builder(UiBuilder::new().max_rect(left), |ui| {
        ui.spacing_mut().item_spacing = vec2(theme.space.s6, gap);
        title(ui, theme);
        swatches(ui, theme);
        type_scale(ui, theme);
        rail(ui, theme);
    });
    ui.scope_builder(UiBuilder::new().max_rect(right), |ui| {
        ui.spacing_mut().item_spacing = vec2(theme.space.s8, gap);
        controls(ui, theme);
        inputs(ui, theme);
        cards(ui, theme);
    });
    footer(ui, theme, inner);
    ui.advance_cursor_after_rect(full);
}

fn text(ui: &mut Ui, value: &str, font: FontId, color: Color32) {
    ui.label(RichText::new(value).font(font).color(color));
}

fn title(ui: &mut Ui, theme: &Theme) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s10;
        text(
            ui,
            "Forge \u{b7} Ember",
            font_semibold(theme.text.page_title),
            theme.colors.text,
        );
        text(
            ui,
            "warm, rounded, panels with gaps",
            font_regular(theme.text.dense),
            theme.colors.text_muted,
        );
    });
}

fn swatches(ui: &mut Ui, theme: &Theme) {
    let c = theme.colors;
    let cells: [(&str, Color32, bool); SWATCH_COLUMNS] = [
        ("window", c.bg, true),
        ("panel", c.panel, true),
        ("raised", c.surface, true),
        ("selected", c.selected, false),
        ("text", c.text, false),
        ("muted", c.text_muted, false),
        ("accent", c.accent, false),
        ("ok", c.ok, false),
        ("warn", c.warn, false),
        ("error", c.error, false),
        ("review", c.review, false),
    ];
    let gap = theme.space.s6;
    let width = ui.available_width();
    let cell = (width - gap * (SWATCH_COLUMNS - 1) as f32) / SWATCH_COLUMNS as f32;
    let height = theme.sizes.input + theme.space.s4 + SWATCH_LABEL_GAP;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    for (index, (name, fill, outlined)) in cells.into_iter().enumerate() {
        let x = rect.left() + (cell + gap) * index as f32;
        let chip = Rect::from_min_size(
            pos2(x, rect.top()),
            vec2(cell, theme.sizes.input + theme.space.s4),
        );
        let round = CornerRadius::same(theme.radii.r8);
        ui.painter().rect_filled(chip, round, fill);
        if outlined {
            ui.painter()
                .rect_stroke(chip, round, Stroke::new(1.0, c.border), StrokeKind::Inside);
        }
        ui.painter().text(
            pos2(chip.center().x, chip.bottom() + theme.space.s4),
            Align2::CENTER_TOP,
            name,
            font_regular(theme.text.rail_label),
            c.text_muted,
        );
    }
}

fn type_scale(ui: &mut Ui, theme: &Theme) {
    let c = theme.colors;
    let rows = 6.0;
    let row = theme.sizes.row - theme.space.s6;
    let pad = theme.space.s14;
    let height = pad * 2.0 + row * rows + theme.space.s4 * (rows - 1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let mono = FontId::monospace(theme.text.mono);
    Block::new(theme).pad(pad).show(ui, rect, |ui| {
        ui.spacing_mut().item_spacing.y = theme.space.s4;
        let label = |ui: &mut Ui, name: &str| {
            let (cell, _) = ui.allocate_exact_size(vec2(LABEL_COLUMN, row), Sense::hover());
            ui.painter().text(
                pos2(cell.left(), cell.center().y),
                Align2::LEFT_CENTER,
                name,
                FontId::monospace(theme.text.meta),
                c.text_muted,
            );
        };
        ui.horizontal(|ui| {
            label(ui, "title 22/600");
            text(ui, "Engines", font_semibold(theme.text.page_title), c.text);
        });
        ui.horizontal(|ui| {
            label(ui, "head 15/600");
            text(
                ui,
                "Found on this PC",
                font_semibold(theme.text.session_title),
                c.text,
            );
        });
        ui.horizontal(|ui| {
            label(ui, "body 14/400");
            text(
                ui,
                "Forge starts them with your own sign-in.",
                font_regular(theme.text.base),
                c.text,
            );
        });
        ui.horizontal(|ui| {
            label(ui, "small 12.5");
            text(
                ui,
                "Last checked just now",
                font_regular(theme.text.dense),
                c.text_2,
            );
        });
        ui.horizontal(|ui| {
            label(ui, "meta 11.5");
            text(
                ui,
                "running \u{b7} 4 min \u{b7} Codex \u{b7} medium",
                font_regular(theme.text.meta),
                c.text_muted,
            );
        });
        ui.horizontal(|ui| {
            label(ui, "mono 12.5");
            ui.spacing_mut().item_spacing.x = theme.space.s4;
            text(ui, "src/lib/posts.ts", mono.clone(), c.text);
            text(ui, "+31", mono.clone(), c.ok);
            text(ui, "\u{2212}4", mono, c.error);
        });
    });
}

fn rail(ui: &mut Ui, theme: &Theme) {
    let c = theme.colors;
    let items: [(&str, Icon); 6] = [
        ("Sessions", icons::SESSIONS),
        ("Files", icons::FILES),
        ("Git", icons::GIT),
        ("Planner", icons::PLANNER),
        ("Browser", icons::BROWSER),
        ("Settings", icons::SETTINGS),
    ];
    let item_w = theme.sizes.activity_bar;
    let pad = theme.space.s10;
    let height = (theme.sizes.rail_pill_h + theme.space.s22 + theme.space.s6 + theme.space.s2)
        .max(theme.text.small * theme.text.line * 5.0 + theme.space.s10 * 2.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    Block::new(theme).pad(pad).show(ui, rect, |ui| {
        let top = rect.top() + theme.space.s8;
        for (index, (label, icon)) in items.into_iter().enumerate() {
            let on = index == 0;
            let left = rect.left() + pad + item_w * index as f32;
            let pill = Rect::from_min_size(
                pos2(left + (item_w - theme.sizes.rail_pill_w) / 2.0, top),
                vec2(theme.sizes.rail_pill_w, theme.sizes.rail_pill_h),
            );
            if on {
                ui.painter().rect_filled(
                    pill,
                    CornerRadius::same(theme.radii.r8),
                    theme.accent_tint(c.panel),
                );
            }
            let side = theme.sizes.rail_icon;
            icon.paint(
                ui,
                Rect::from_center_size(pill.center(), vec2(side, side)),
                if on { c.accent_ink } else { c.text_muted },
            );
            ui.painter().text(
                pos2(left + item_w / 2.0, pill.bottom() + theme.space.s2 + 1.0),
                Align2::CENTER_TOP,
                label,
                font_medium(theme.text.rail_label),
                if on { c.text } else { c.text_muted },
            );
        }
        let note_left = rect.left() + pad + item_w * 6.0 + theme.space.s12;
        let note = Rect::from_min_max(
            pos2(note_left, rect.top() + theme.space.s10),
            pos2(
                rect.right() - pad - theme.space.s4,
                rect.bottom() - theme.space.s10,
            ),
        );
        if note.width() > theme.sizes.icon_card {
            ui.scope_builder(UiBuilder::new().max_rect(note), |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Icons: 19 px, 1.75 px round stroke, always with a label. \
                             Settings is a sliders glyph, so it cannot be read as a theme switch.",
                        )
                        .font(font_regular(theme.text.small))
                        .color(c.text_muted),
                    )
                    .wrap(),
                );
            });
        }
    });
}

fn controls(ui: &mut Ui, theme: &Theme) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(theme.space.s8, theme.space.s8);
        Btn::new("sheet.primary", "Primary")
            .primary()
            .show(ui, theme);
        Btn::new("sheet.secondary", "Secondary").show(ui, theme);
        Btn::new("sheet.quiet", "Quiet").quiet().show(ui, theme);
        Btn::new("sheet.stop_all", "Stop all")
            .danger()
            .show(ui, theme);
        Btn::new("sheet.interrupt", "Stop")
            .icon(icons::PAUSE)
            .show(ui, theme);
        Seg::new("sheet.mode", &MODES, Some(0)).show(ui, theme);
        Switch::new("sheet.switch_on", "Switch, on", true).show(ui, theme);
        Switch::new("sheet.switch_off", "Switch, off", false).show(ui, theme);
    });
}

fn inputs(ui: &mut Ui, theme: &Theme) {
    let gap = theme.space.s8;
    let width = ui.available_width();
    let each = (width - gap * 2.0) / 3.0;
    let choices = [Choice::new("claude", "Claude Code")];
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        let mut filter = String::new();
        TextBox::new("sheet.filter", "Filter sessions")
            .hint("Filter sessions")
            .width(each)
            .show(ui, theme, &mut filter);
        let mut typed = "pagination".to_owned();
        TextBox::new("sheet.focus", "Search")
            .width(each)
            .show(ui, theme, &mut typed);
        Dropdown::new("sheet.engine", &choices, 0)
            .width(each)
            .show(ui, theme);
    });
}

fn cards(ui: &mut Ui, theme: &Theme) {
    let c = theme.colors;
    let gap = theme.space.s10;
    let width = ui.available_width();
    let half = (width - gap) / 2.0;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.allocate_ui_with_layout(vec2(half, 0.0), Layout::top_down(Align::LEFT), |ui| {
            ui.set_width(half);
            card_frame(theme, None)
                .inner_margin(Margin::symmetric(
                    theme.space.s12 as i8,
                    theme.space.s10 as i8,
                ))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = theme.space.s4;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = theme.space.s6 + 1.0;
                        StateDot::Running.show(ui, theme);
                        text(ui, "Head 2", font_semibold(theme.text.card_title), c.text);
                        Chip::new("tester").show(ui, theme);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let mono = FontId::monospace(theme.text.meta);
                            ui.spacing_mut().item_spacing.x = theme.space.s4;
                            text(ui, "\u{2212}0", mono.clone(), c.error);
                            text(ui, "+64", mono, c.ok);
                        });
                    });
                    text(ui, "Running tests", font_regular(theme.text.dense), c.text);
                    text(
                        ui,
                        "running \u{b7} 6 min \u{b7} Codex \u{b7} medium",
                        font_regular(theme.text.meta),
                        c.text_muted,
                    );
                });
        });
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = theme.space.s6 + 1.0;
            for (state, name) in [
                (StateDot::Running, "running"),
                (StateDot::Waiting, "waiting, or needs you"),
                (StateDot::Failed, "failed"),
                (StateDot::Idle, "idle or done"),
            ] {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme.space.s6 + 1.0;
                    state.show(ui, theme);
                    text(ui, name, font_regular(theme.text.small), c.text);
                });
            }
        });
    });
}

fn footer(ui: &mut Ui, theme: &Theme, inner: Rect) {
    let c = theme.colors;
    let font = font_regular(theme.text.small);
    let tag = "sample data";
    let tag_w = text_width(ui, tag, font.clone()) + theme.space.s6 * 2.0;
    let tag_h = theme.text.small + theme.space.s4;
    let y = inner.bottom() - tag_h;
    let tag_rect = Rect::from_min_size(pos2(inner.right() - tag_w, y), vec2(tag_w, tag_h));
    ui.painter().rect_stroke(
        tag_rect,
        CornerRadius::same(theme.radii.r6),
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    ui.painter().text(
        tag_rect.center(),
        Align2::CENTER_CENTER,
        tag,
        font.clone(),
        c.text_muted,
    );
    ui.painter().text(
        pos2(inner.left(), tag_rect.center().y),
        Align2::LEFT_CENTER,
        "Title bar 44 \u{b7} rail 60 with labels \u{b7} panel gap 8 \u{b7} panel radius 12 \u{b7} control radius 8 \u{b7} row 34 \u{b7} button 32 \u{b7} body 14 px",
        font,
        c.text_muted,
    );
}
