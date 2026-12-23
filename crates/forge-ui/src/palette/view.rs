use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Id, Key, Margin, Modifiers, Rect, RichText,
    ScrollArea, Sense, Shadow, Stroke, StrokeKind, Ui, pos2, vec2,
};
use forge_core::surface::Class;

use super::items::{Item, Kind, class_chip};
use super::{Line, Palette, PaletteRun, PendingRun};
use crate::copy;
use crate::drive::{AgentControl, agent_list};
use crate::icons;
use crate::popups::{self, DialogChoice};
use crate::theme::{Theme, font_medium, font_regular};

#[derive(Default)]
struct ViewOut {
    changed: bool,
    enter: bool,
    ask: bool,
    activate: Option<usize>,
    cursor: Option<usize>,
}

fn group_top(theme: &Theme) -> f32 {
    theme.space.s8 + theme.space.s2 / 2.0
}

fn group_height(theme: &Theme) -> f32 {
    group_top(theme) + theme.space.s2 + theme.space.s2 / 2.0 + theme.text.micro * theme.text.line
}

fn class_color(theme: &Theme, class: Class) -> Color32 {
    let c = theme.colors;
    match class {
        Class::Read => c.text_muted,
        Class::Write => c.text_2,
        Class::External => c.warn,
        Class::Destructive | Class::Admin => c.error,
    }
}

fn one_line(text: String, font: FontId, color: Color32, max_width: f32) -> LayoutJob {
    let mut job = LayoutJob::simple_singleline(text, font, color);
    job.wrap = TextWrapping {
        max_width: max_width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    job
}

fn paint_row(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    item: &Item,
    selected: bool,
) -> egui::Response {
    let c = theme.colors;
    let response = ui.interact(
        rect,
        ui.scope_id().with(("palette-row", &item.key)),
        Sense::click(),
    );
    let mut control =
        AgentControl::row(item.agent_id.as_str(), item.label.as_str()).selected(selected);
    if let Some(reason) = &item.off {
        control = control.disabled(reason.as_str());
    }
    if let Some(action) = item.action {
        control = control.action(action);
    }
    if item.asks_first() {
        control = control.protected();
    }
    control.attach(ui, &response);

    let off = item.off.is_some();
    if selected {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r8), c.selected);
    } else if response.hovered() && !off {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r8), c.hover);
    }
    let ink = if off { c.text_muted } else { c.text };
    let gap = theme.space.s8 + theme.space.s2 / 2.0;
    let icon = theme.text.base + theme.space.s2;
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + theme.space.s8 + icon / 2.0, rect.center().y),
        vec2(icon, icon),
    );
    item.icon.paint(ui, icon_rect, ink.gamma_multiply(0.8));

    let mut right = rect.right() - theme.space.s8;
    if let Some(class) = item.class {
        let galley = ui.painter().layout_no_wrap(
            class_chip(class).to_owned(),
            font_regular(theme.text.chip_small),
            class_color(theme, class),
        );
        let chip = Rect::from_center_size(
            pos2(
                right - (galley.size().x + theme.space.s6 * 2.0) / 2.0,
                rect.center().y,
            ),
            vec2(
                galley.size().x + theme.space.s6 * 2.0,
                theme.text.chip_small * theme.text.line + theme.space.s4,
            ),
        );
        ui.painter().rect_stroke(
            chip,
            CornerRadius::same(theme.radii.r6),
            Stroke::new(1.0, c.border_strong),
            StrokeKind::Inside,
        );
        ui.painter().galley(
            chip.center() - galley.size() / 2.0,
            galley,
            class_color(theme, class),
        );
        right = chip.left() - gap;
    }

    let label_x = icon_rect.right() + gap;
    let label_job = one_line(
        item.label.clone(),
        font_regular(theme.text.dense),
        ink,
        (rect.width() * 0.55).min(right - label_x),
    );
    let label = ui.painter().layout_job(label_job);
    let label_right = label_x + label.size().x;
    ui.painter().galley(
        pos2(label_x, rect.center().y - label.size().y / 2.0),
        label,
        ink,
    );

    let mono = !off && matches!(item.kind, Kind::Action | Kind::Window);
    let sub_font = if mono {
        FontId::monospace(theme.text.micro)
    } else {
        font_regular(theme.text.micro)
    };
    let sub_x = label_right + gap;
    let sub = ui.painter().layout_job(one_line(
        item.sub.clone(),
        sub_font,
        c.text_muted,
        right - sub_x,
    ));
    ui.painter().galley(
        pos2(sub_x, rect.center().y - sub.size().y / 2.0),
        sub,
        c.text_muted,
    );
    response
}

impl Palette {
    #[allow(deprecated)]
    pub fn show(&mut self, ui: &mut Ui, theme: &Theme) -> Option<PaletteRun> {
        if !self.open {
            return None;
        }
        let ctx = ui.ctx().clone();
        let (esc, down, up, enter) = ctx.input_mut(|input| {
            (
                input.consume_key(Modifiers::NONE, Key::Escape),
                input.consume_key(Modifiers::NONE, Key::ArrowDown),
                input.consume_key(Modifiers::NONE, Key::ArrowUp),
                input.consume_key(Modifiers::NONE, Key::Enter),
            )
        });
        if esc {
            self.close();
            return None;
        }
        let count = self.flat.len();
        if count > 0 && down {
            self.cursor = (self.cursor + 1).min(count - 1);
            self.scroll_to_cursor = true;
        }
        if count > 0 && up {
            self.cursor = self.cursor.saturating_sub(1);
            self.scroll_to_cursor = true;
        }
        let mut out = ViewOut {
            enter,
            ..ViewOut::default()
        };
        let shown = crate::kit::popup_area(Id::new("forge-palette"))
            .anchor(
                Align2::CENTER_TOP,
                vec2(0.0, theme.sizes.title_bar + self.drop + theme.space.s6),
            )
            .show(&ctx, |ui| self.paint(ui, theme, &mut out));
        let outside = ctx.input(|input| {
            input.pointer.any_pressed()
                && input.pointer.interact_pos().is_some_and(|at| {
                    !shown.response.rect.contains(at)
                        && !self.title_search.is_some_and(|rect| rect.contains(at))
                })
        });
        if outside {
            self.close();
            return None;
        }
        if let Some(pos) = out.cursor {
            self.cursor = pos;
        }
        if out.ask {
            return self.ask_agent();
        }
        if let Some(at) = out.activate {
            return self.activate(at);
        }
        if out.enter {
            return match self.flat.get(self.cursor).copied() {
                Some(at) => self.activate(at),
                None => self.ask_agent(),
            };
        }
        None
    }

    fn paint(&mut self, ui: &mut Ui, theme: &Theme, out: &mut ViewOut) {
        let c = theme.colors;
        Frame::new()
            .fill(c.surface_2)
            .stroke(Stroke::new(1.0, c.border_strong))
            .corner_radius(CornerRadius::same(theme.radii.r12))
            .shadow(Shadow {
                offset: [0, 16],
                blur: 48,
                spread: 0,
                color: c.shadow,
            })
            .inner_margin(Margin::ZERO)
            .show(ui, |ui| {
                ui.set_width(theme.sizes.palette_width);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                self.paint_header(ui, theme, out);
                if out.changed {
                    self.refilter();
                }
                self.paint_list(ui, theme, out);
                self.paint_footer(ui, theme);
            });
    }

    fn paint_header(&mut self, ui: &mut Ui, theme: &Theme, out: &mut ViewOut) {
        let c = theme.colors;
        let height = theme.space.s10 * 2.0 + theme.text.session_title * theme.text.line;
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            Stroke::new(1.0, c.border),
        );
        let icon = theme.text.base + theme.space.s2;
        let icon_rect = Rect::from_center_size(
            pos2(rect.left() + theme.space.s12 + icon / 2.0, rect.center().y),
            vec2(icon, icon),
        );
        icons::SEARCH.paint(ui, icon_rect, c.text_muted);

        let esc = ui.painter().layout_no_wrap(
            "Esc".to_owned(),
            FontId::monospace(theme.text.chip_small),
            c.text_2,
        );
        let chip_w = esc.size().x + theme.space.s6 * 2.0 + 2.0;
        let chip = Rect::from_center_size(
            pos2(
                rect.right() - theme.space.s12 - chip_w / 2.0,
                rect.center().y,
            ),
            vec2(
                chip_w,
                theme.text.chip_small * theme.text.line + theme.space.s2,
            ),
        );
        ui.painter().rect(
            chip,
            CornerRadius::same(theme.radii.r6),
            c.surface,
            Stroke::new(1.0, c.border_strong),
            StrokeKind::Inside,
        );
        ui.painter()
            .galley(chip.center() - esc.size() / 2.0, esc, c.text_2);

        let field = Rect::from_min_max(
            pos2(icon_rect.right() + theme.space.s8, rect.top()),
            pos2(chip.left() - theme.space.s8, rect.bottom()),
        );
        let mut edit_ui = ui
            .new_child(egui::UiBuilder::new().max_rect(field.shrink2(vec2(0.0, theme.space.s10))));
        let edit = egui::TextEdit::singleline(&mut self.query)
            .hint_text(RichText::new(copy::PALETTE_HINT).color(c.text_muted))
            .frame(Frame::NONE)
            .font(font_regular(theme.text.session_title))
            .desired_width(f32::INFINITY);
        let response = edit_ui.add(edit);
        AgentControl::text_input("palette.query", copy::PALETTE_LABEL).attach(&edit_ui, &response);
        response.request_focus();
        if response.changed() {
            out.changed = true;
        }
    }

    fn paint_list(&mut self, ui: &mut Ui, theme: &Theme, out: &mut ViewOut) {
        if self.lines.is_empty() {
            if !self.symbols.waiting() && !self.query.trim_start().starts_with('@') {
                self.paint_empty(ui, theme, out);
            }
            return;
        }
        let row_h = theme.sizes.palette_row;
        let head_h = group_height(theme);
        if self.line_y.is_empty() {
            let mut y = 0.0;
            for line in &self.lines {
                self.line_y.push(y);
                y += match line {
                    Line::Header { .. } => head_h,
                    Line::Row { .. } => row_h,
                };
            }
            self.line_y.push(y);
        }
        let total = self.line_y.last().copied().unwrap_or(0.0);
        let target = if self.scroll_to_cursor {
            self.lines
                .iter()
                .position(|line| matches!(line, Line::Row { pos, .. } if *pos == self.cursor))
        } else {
            None
        };
        self.scroll_to_cursor = false;

        let c = theme.colors;
        let pad = theme.space.s6;
        let max_h = theme.sizes.palette_list_max - theme.space.s2 - theme.space.s6;
        ui.add_space(theme.space.s2);
        let list_id = ui.scope_id().with("palette-list");
        ScrollArea::vertical()
            .id_salt(list_id)
            .max_height(max_h)
            .auto_shrink([false, true])
            .show_viewport(ui, |ui, viewport| {
                ui.set_height(total);
                let origin = ui.max_rect().min;
                let row_w = ui.available_width() - pad * 2.0;
                let rect_of = |at: usize, height: f32| {
                    Rect::from_min_size(
                        pos2(origin.x + pad, origin.y + self.line_y[at]),
                        vec2(row_w, height),
                    )
                };
                if let Some(at) = target {
                    ui.scroll_to_rect(rect_of(at, row_h), None);
                }
                let first = self
                    .line_y
                    .partition_point(|&y| y <= viewport.min.y)
                    .saturating_sub(1);
                let mut first_pos = None;
                let mut last_pos = 0;
                for at in first..self.lines.len() {
                    if self.line_y[at] >= viewport.max.y {
                        break;
                    }
                    match self.lines[at] {
                        Line::Header { name, count } => {
                            let rect = rect_of(at, head_h);
                            let font = font_regular(theme.text.micro);
                            let top = rect.top() + group_top(theme);
                            ui.painter().text(
                                pos2(rect.left() + theme.space.s8, top),
                                Align2::LEFT_TOP,
                                name,
                                font.clone(),
                                c.text_muted,
                            );
                            if let Some(count) = count {
                                ui.painter().text(
                                    pos2(rect.right() - theme.space.s8, top),
                                    Align2::RIGHT_TOP,
                                    count.to_string(),
                                    font,
                                    c.text_muted,
                                );
                            }
                        }
                        Line::Row { item, pos } => {
                            let rect = rect_of(at, row_h);
                            let response =
                                paint_row(ui, theme, rect, &self.items[item], pos == self.cursor);
                            if first_pos.is_none() {
                                first_pos = Some(pos);
                            }
                            last_pos = pos;
                            if response.clicked() {
                                if self.items[item].enabled() {
                                    out.activate = Some(item);
                                } else {
                                    out.cursor = Some(pos);
                                }
                            }
                        }
                    }
                }
                agent_list(
                    ui,
                    list_id,
                    self.flat.len(),
                    first_pos.map_or(0, |pos| pos + 1),
                    last_pos + 1,
                );
            });
        ui.add_space(theme.space.s6);
    }

    fn paint_empty(&mut self, ui: &mut Ui, theme: &Theme, out: &mut ViewOut) {
        let c = theme.colors;
        let width = ui.available_width();
        let title_h = theme.text.dense * theme.text.line;
        let hint_h = theme.text.meta * theme.text.line;
        let button_h = theme.sizes.button;
        let gap = theme.space.s8;
        let height = theme.space.s22 * 2.0 + title_h + hint_h + button_h + gap * 2.0;
        let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let quoted: String = self.query.trim().chars().take(48).collect();
        let mut y = rect.top() + theme.space.s22;
        ui.painter().text(
            pos2(rect.center().x, y),
            Align2::CENTER_TOP,
            format!("No matches for “{quoted}”"),
            font_regular(theme.text.dense),
            c.text,
        );
        y += title_h + gap;
        ui.painter().text(
            pos2(rect.center().x, y),
            Align2::CENTER_TOP,
            copy::PALETTE_NONE_HINT,
            font_regular(theme.text.meta),
            c.text_muted,
        );
        y += hint_h + gap;

        let label = format!("Ask the agent: “{quoted}”");
        let can_ask = self.selected_session.is_some();
        let ink = if can_ask { c.text } else { c.text_muted };
        let label_galley =
            ui.painter()
                .layout_no_wrap(label.clone(), font_medium(theme.text.small), ink);
        let note_galley = ui.painter().layout_no_wrap(
            copy::PALETTE_ASK_NOTE.to_owned(),
            font_regular(theme.text.micro),
            c.text_muted,
        );
        let button_w = label_galley.size().x
            + note_galley.size().x
            + theme.space.s6
            + theme.space.s10 * 2.0
            + 2.0;
        let button = Rect::from_min_size(
            pos2(rect.center().x - button_w / 2.0, y),
            vec2(button_w, button_h),
        );
        let response = ui.interact(button, ui.scope_id().with("palette-ask"), Sense::click());
        let mut control =
            AgentControl::button("palette.ask", label.as_str()).action("session.send");
        if !can_ask {
            control = control.disabled("select a session first");
        }
        control.attach(ui, &response);
        let fill = if can_ask && response.hovered() {
            c.hover_strong
        } else {
            c.surface_2
        };
        ui.painter().rect(
            button,
            CornerRadius::same(theme.radii.r7),
            fill,
            Stroke::new(1.0, c.border_strong),
            StrokeKind::Inside,
        );
        let text_x = button.left() + theme.space.s10 + 1.0;
        let label_width = label_galley.size().x;
        ui.painter().galley(
            pos2(text_x, button.center().y - label_galley.size().y / 2.0),
            label_galley,
            ink,
        );
        ui.painter().galley(
            pos2(
                text_x + label_width + theme.space.s6,
                button.center().y - note_galley.size().y / 2.0,
            ),
            note_galley,
            c.text_muted,
        );
        if can_ask && response.clicked() {
            out.ask = true;
        }
    }

    fn paint_footer(&self, ui: &mut Ui, theme: &Theme) {
        let c = theme.colors;
        let selected = self
            .flat
            .get(self.cursor)
            .and_then(|&at| self.items.get(at));
        let sig = selected.and_then(|item| item.sig.as_deref());
        let line = theme.text.micro * theme.text.line;
        let pad = theme.space.s6 + theme.space.s2 / 2.0;
        let rows = if sig.is_some() { 2.0 } else { 1.0 };
        let (rect, _) = ui.allocate_exact_size(
            vec2(ui.available_width(), pad * 2.0 + line * rows),
            Sense::hover(),
        );
        ui.painter()
            .hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, c.border));
        let keys = ui.painter().layout_no_wrap(
            copy::PALETTE_KEYS.to_owned(),
            font_regular(theme.text.micro),
            c.text_muted,
        );
        let left = rect.left() + theme.space.s12;
        let room = rect.width() - theme.space.s12 * 3.0 - keys.size().x;
        let first = selected.map_or("nothing selected", |item| item.id_line.as_str());
        let galley = ui.painter().layout_job(one_line(
            first.to_owned(),
            FontId::monospace(theme.text.micro),
            c.text_2,
            room,
        ));
        let top = rect.top() + pad;
        ui.painter().galley(pos2(left, top), galley, c.text_2);
        if let Some(sig) = sig {
            let galley = ui.painter().layout_job(one_line(
                sig.to_owned(),
                FontId::monospace(theme.text.micro),
                c.text_muted,
                rect.width() - theme.space.s12 * 2.0,
            ));
            ui.painter()
                .galley(pos2(left, top + line), galley, c.text_muted);
        }
        let keys_at = pos2(rect.right() - theme.space.s12 - keys.size().x, top);
        ui.painter().galley(keys_at, keys, c.text_muted);
    }

    pub fn show_confirm(&mut self, ui: &mut Ui, theme: &Theme) -> Option<PaletteRun> {
        let pending = self.confirm.as_ref()?;
        match popups::action_dialog(ui, theme, &pending.title, &pending.body, &pending.verb) {
            DialogChoice::Confirmed => self.confirm.take().map(|pending| match pending.run {
                PendingRun::Act { id, input, person } => PaletteRun::Act {
                    id,
                    input,
                    person,
                    label: pending.label,
                },
                PendingRun::Plugin {
                    plugin,
                    command,
                    project,
                } => PaletteRun::Plugin {
                    plugin,
                    command,
                    project,
                    label: pending.label,
                },
            }),
            DialogChoice::Cancelled => {
                self.confirm = None;
                None
            }
            DialogChoice::Pending => None,
        }
    }

    #[allow(deprecated)]
    pub fn show_notice(&mut self, ui: &mut Ui, theme: &Theme) {
        let Some((text, error, until)) = self
            .notice
            .as_ref()
            .map(|notice| (notice.text.clone(), notice.error, notice.until))
        else {
            return;
        };
        let now = std::time::Instant::now();
        if now >= until {
            self.notice = None;
            return;
        }
        let c = theme.colors;
        ui.ctx().request_repaint_after(until - now);
        let ink = if error { c.error } else { c.text };
        crate::kit::popup_area(Id::new("forge-palette-notice"))
            .anchor(
                Align2::CENTER_BOTTOM,
                vec2(0.0, -(theme.sizes.status_bar + theme.space.s12)),
            )
            .show(ui.ctx(), |ui| {
                Frame::new()
                    .fill(c.surface_2)
                    .stroke(Stroke::new(1.0, c.border_strong))
                    .corner_radius(CornerRadius::same(theme.radii.r8))
                    .inner_margin(Margin::symmetric(
                        theme.space.s12 as i8,
                        theme.space.s8 as i8,
                    ))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(text)
                                .font(font_regular(theme.text.dense))
                                .color(ink),
                        );
                    });
            });
    }
}
