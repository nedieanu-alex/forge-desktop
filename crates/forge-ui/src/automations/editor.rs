use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Layout, Margin, Popup,
    PopupCloseBehavior, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
    UiBuilder, pos2, vec2,
};
use forge_auto::form::{Doc, TriggerDoc};
use forge_auto::templates::{self, NeedKind};
use forge_core::ipc_workflow::{StepId, TriggerKind, WfState};
use forge_core::surface::workflows::{
    WORKFLOW_DELETE, WORKFLOW_DISABLE, WORKFLOW_ENABLE, WORKFLOW_GATE_DECIDE, WORKFLOW_SAVE,
    WORKFLOW_START, WORKFLOW_STOP,
};
use forge_core::{ProjectId, now_ms};

use super::edit::STEP_KINDS;
use super::fields::Fields;
use super::{
    AutomationsState, Do, ERROR_CAP, Mode, NAME_CAP, NEEDS_FIX, NEEDS_PROJECT, NEEDS_SAVE,
    NEW_AUTOMATION, PEOPLE_ONLY_GATE, PEOPLE_ONLY_GATE_PHONE, Pending, RUN_NOW, RUNS_HEAD,
    TEMPLATES_BUTTON, clean, duration_text, look,
};
use crate::approvals::PEOPLE_ONLY;
use crate::artifacts::ago_label;
use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::kit::{Block, PopupSolid, gap};
use crate::settings::kit::{self, Btn, Switch, interaction, state_fill};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

const LIST: f32 = 240.0;
const LIST_NARROW: f32 = 200.0;
const FORM: f32 = 300.0;
const FORM_NARROW: f32 = 280.0;
const MIDDLE_MIN: f32 = 500.0;
const LIST_ROW: f32 = 46.0;
const CARD: f32 = 58.0;
const CARD_ICON: f32 = 36.0;
const LINK: f32 = 28.0;
const PLUS: f32 = 22.0;
const BAR_W: f32 = 9.0;
const RUNS_HEIGHT: f32 = 46.0;
const BAR_H: f32 = 22.0;
const BARS: usize = 24;
const MENU_WIDTH: f32 = 220.0;
const TAIL_LINES: usize = 10;

pub(super) fn show(
    ui: &mut Ui,
    state: &mut AutomationsState,
    theme: &Theme,
    full: Rect,
) -> Vec<Do> {
    let mut todo = Vec::new();
    let space = gap(theme);
    let (mut list_w, mut form_w) = (LIST, FORM);
    if full.width() - list_w - form_w - space * 2.0 < MIDDLE_MIN {
        (list_w, form_w) = (LIST_NARROW, FORM_NARROW);
    }
    let left = Rect::from_min_size(full.min, vec2(list_w, full.height()));
    Block::new(theme)
        .pad(0.0)
        .salt("automations.editor.list")
        .show(ui, left, |ui| list(ui, state, theme, &mut todo));
    if state.mode == Mode::Yaml {
        let rest = Rect::from_min_max(pos2(left.right() + space, full.top()), full.max);
        Block::new(theme)
            .pad(0.0)
            .salt("automations.editor.yaml")
            .show(ui, rest, |ui| {
                ui.add_space(theme.space.s14);
                Frame::new()
                    .inner_margin(Margin::symmetric(theme.space.s18 as i8, 0))
                    .show(ui, |ui| head(ui, state, theme, &mut todo));
                super::yaml::body(ui, state, theme, &mut todo);
            });
        return todo;
    }
    let right = Rect::from_min_max(pos2(full.right() - form_w, full.top()), full.max);
    let middle = Rect::from_min_max(
        pos2(left.right() + space, full.top()),
        pos2(right.left() - space, full.bottom()),
    );
    Block::new(theme)
        .pad(0.0)
        .salt("automations.editor.steps")
        .show(ui, middle, |ui| steps(ui, state, theme, &mut todo));
    Block::new(theme)
        .pad(0.0)
        .salt("automations.editor.form")
        .show(ui, right, |ui| form(ui, state, theme, &mut todo));
    todo
}

fn list_items(state: &AutomationsState) -> usize {
    state.entries.len() + usize::from(state.yaml.new)
}

fn list(ui: &mut Ui, state: &AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let rect = ui.max_rect();
    let inner = rect.shrink2(vec2(theme.space.s8, theme.space.s10));
    let head = Rect::from_min_size(inner.min, vec2(inner.width(), theme.sizes.icon_button));
    let mut head_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(head)
            .layout(Layout::left_to_right(Align::Center)),
    );
    head_ui.spacing_mut().item_spacing.x = theme.space.s4;
    if Btn::new("automations.home", "Back to all automations")
        .quiet()
        .icon(crate::icons::BACK)
        .clicked(&mut head_ui, theme)
    {
        todo.push(Do::Home);
    }
    head_ui.label(
        RichText::new(super::HEAD)
            .font(font_semibold(theme.text.base))
            .color(c.text),
    );
    kit::right(&mut head_ui, |ui| {
        if Btn::new("automations.add", NEW_AUTOMATION)
            .icon(crate::icons::PLUS)
            .off((!state.target_project_known()).then_some(NEEDS_PROJECT))
            .clicked(ui, theme)
        {
            todo.push(Do::NewOpen);
        }
    });

    let foot = Rect::from_min_max(
        pos2(inner.left(), inner.bottom() - theme.sizes.button),
        inner.max,
    );
    let body = Rect::from_min_max(
        pos2(inner.left(), head.bottom() + theme.space.s8),
        pos2(inner.right(), foot.top() - theme.space.s8),
    );
    let mut body_ui = super::child(ui, body);
    body_ui.spacing_mut().item_spacing.y = theme.space.s2;
    let total = list_items(state);
    let area = ScrollArea::vertical()
        .id_salt("automations.editor.rows")
        .auto_shrink([false, false])
        .show_rows(&mut body_ui, LIST_ROW, total, |ui, range| {
            agent_list(
                ui,
                ui.scope_id().with("automations.editor.list"),
                total,
                range.start + 1,
                range.end,
            );
            for index in range {
                let new = state.yaml.new && index == 0;
                if new {
                    list_new(ui, state, theme);
                } else {
                    list_row(ui, state, theme, index - usize::from(state.yaml.new), todo);
                }
            }
        });
    scroll_bars(ui, area.id);

    let mut foot_ui = super::child(ui, foot);
    if Btn::new("automations.templates", TEMPLATES_BUTTON)
        .width(foot.width())
        .clicked(&mut foot_ui, theme)
    {
        todo.push(Do::ShowTemplates);
    }
}

fn list_cell(
    ui: &mut Ui,
    theme: &Theme,
    on: bool,
    dot: Color32,
    name: &str,
    sub: &str,
) -> (Rect, egui::Response) {
    let c = theme.colors;
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), LIST_ROW), Sense::click());
    let fill = if on {
        c.selected
    } else {
        state_fill(theme, Some(interaction(&response)), Color32::TRANSPARENT)
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme.radii.r9), fill);
    ui.painter().circle_filled(
        pos2(rect.left() + theme.space.s10 + 4.0, rect.center().y),
        theme.sizes.chip_dot / 2.0 + 0.5,
        dot,
    );
    let left = rect.left() + theme.space.s10 + 18.0;
    let width = rect.right() - left - theme.space.s8;
    let font = if on {
        font_semibold(theme.text.button)
    } else {
        font_medium(theme.text.button)
    };
    let title = crate::elide::one_line(ui.painter(), name, font, c.text, width);
    ui.painter()
        .galley(pos2(left, rect.top() + 6.0), title, c.text);
    let line = crate::elide::one_line(
        ui.painter(),
        sub,
        font_regular(theme.text.small),
        c.text_muted,
        width,
    );
    ui.painter()
        .galley(pos2(left, rect.top() + 25.0), line, c.text_muted);
    (rect, response)
}

fn list_new(ui: &mut Ui, state: &AutomationsState, theme: &Theme) {
    let name = state.form.doc.as_ref().map_or_else(
        || NEW_AUTOMATION.to_owned(),
        |doc| clean(&doc.name, NAME_CAP),
    );
    let (_, response) = list_cell(
        ui,
        theme,
        true,
        theme.colors.text_disabled,
        &name,
        "not saved yet",
    );
    AgentControl::row("automations.unsaved", name.as_str())
        .selected(true)
        .attach(ui, &response);
}

fn list_row(
    ui: &mut Ui,
    state: &AutomationsState,
    theme: &Theme,
    index: usize,
    todo: &mut Vec<Do>,
) {
    let Some(entry) = state.entries.get(index) else {
        return;
    };
    let row = &entry.row;
    let on = !state.yaml.new
        && state
            .open
            .as_ref()
            .is_some_and(|(project, slug)| *project == entry.project && *slug == row.slug);
    let name = clean(&row.name, NAME_CAP);
    let status = look::list_status(row);
    let sub = if state.projects.len() > 1 {
        format!("{} \u{b7} {status}", state.project_name(entry.project))
    } else {
        status
    };
    let (_, response) = list_cell(ui, theme, on, look::status_dot(theme, row), &name, &sub);
    AgentControl::row(
        format!(
            "automations.workflow:{}_{}",
            entry.project.0,
            row.slug.as_str()
        ),
        name.as_str(),
    )
    .selected(on)
    .attach(ui, &response);
    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        todo.push(Do::Select(entry.project, row.slug.clone()));
    }
}

fn menu_item(
    ui: &mut Ui,
    theme: &Theme,
    id: &str,
    label: &str,
    action: Option<&'static str>,
    protected: bool,
    off: Option<&str>,
) -> bool {
    let c = theme.colors;
    let height = theme.sizes.seg_item + theme.space.s2;
    let sense = if off.is_some() {
        Sense::hover()
    } else {
        Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), sense);
    if off.is_none() && (response.hovered() || response.is_pointer_button_down_on()) {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.hover_strong);
    }
    ui.painter().text(
        pos2(rect.left() + theme.space.s10, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font_regular(theme.text.dense),
        if off.is_some() {
            c.text_disabled
        } else {
            c.text_2
        },
    );
    let mut control = AgentControl::menu_item(id, label);
    if let Some(action) = action {
        control = control.action(action);
    }
    if let Some(reason) = off {
        control = control.disabled(reason);
    }
    if protected {
        control = control.protected();
        response.clone().on_hover_text(PEOPLE_ONLY);
    }
    control.attach(ui, &response);
    off.is_none() && response.clicked()
}

fn popup(theme: &Theme, button: &egui::Response, add: impl FnOnce(&mut Ui) -> bool) {
    let mut close = false;
    Popup::menu(button)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .gap(theme.space.s4)
        .frame(crate::sessions::popup_frame(theme))
        .width(MENU_WIDTH)
        .show_solid(&button.ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, theme.space.s2);
            ui.set_width(MENU_WIDTH - 2.0 * (theme.space.s6 + 1.0));
            close = add(ui);
        });
    if close {
        Popup::close_id(&button.ctx, Popup::default_response_id(button));
    }
}

fn dots(ui: &mut Ui, theme: &Theme, id: &str, label: &str) -> egui::Response {
    let c = theme.colors;
    let side = theme.sizes.icon_button;
    let (rect, response) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme.radii.r8),
        state_fill(theme, Some(interaction(&response)), Color32::TRANSPARENT),
    );
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        "\u{2026}",
        font_medium(theme.text.base),
        c.text_muted,
    );
    AgentControl::button(id, label).attach(ui, &response);
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(label)
}

fn open_row_menu(ui: &mut Ui, state: &AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    let button = dots(ui, theme, "automations.menu", "More");
    popup(theme, &button, |ui| {
        let mut close = false;
        let mut push = |action: Do| {
            todo.push(action);
            close = true;
        };
        if state.mode == Mode::Yaml {
            if menu_item(
                ui,
                theme,
                "automations.mode.flow",
                "Back to steps",
                None,
                false,
                None,
            ) {
                push(Do::SetMode(Mode::Flow));
            }
        } else if menu_item(
            ui,
            theme,
            "automations.mode.yaml",
            "Edit as YAML",
            None,
            false,
            None,
        ) {
            push(Do::SetMode(Mode::Yaml));
        }
        if menu_item(
            ui,
            theme,
            "automations.menu.touches",
            "What it can touch\u{2026}",
            None,
            false,
            state.view.is_none().then_some(NEEDS_SAVE),
        ) {
            push(Do::TouchesOpen);
        }
        let Some(entry) = state.current().filter(|_| !state.yaml.new) else {
            return close;
        };
        let row = &entry.row;
        if row.state == WfState::On {
            if menu_item(
                ui,
                theme,
                "automations.menu.turn_off",
                "Turn off",
                Some(WORKFLOW_DISABLE),
                false,
                None,
            ) {
                push(Do::TurnOff);
            }
            if row.triggers.contains(&TriggerKind::Webhook)
                && menu_item(
                    ui,
                    theme,
                    "automations.menu.new_token",
                    "New token\u{2026}",
                    Some(WORKFLOW_ENABLE),
                    true,
                    None,
                )
            {
                push(Do::TurnOnOpen {
                    project: entry.project,
                    slug: row.slug.clone(),
                    rotate: true,
                });
            }
        } else if menu_item(
            ui,
            theme,
            "automations.menu.turn_on",
            "Turn on\u{2026}",
            Some(WORKFLOW_ENABLE),
            true,
            None,
        ) {
            push(Do::TurnOnOpen {
                project: entry.project,
                slug: row.slug.clone(),
                rotate: false,
            });
        }
        if let Some(run) = state.active_run().map(|summary| summary.n)
            && menu_item(
                ui,
                theme,
                "automations.menu.stop",
                "Stop run\u{2026}",
                Some(WORKFLOW_STOP),
                false,
                None,
            )
        {
            push(Do::StopAsk((entry.project, row.slug.clone()), run));
        }
        if menu_item(
            ui,
            theme,
            "automations.menu.delete",
            "Delete\u{2026}",
            Some(WORKFLOW_DELETE),
            true,
            None,
        ) {
            push(Do::DeleteAsk);
        }
        close
    });
}

fn head(ui: &mut Ui, state: &mut AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let row = state.current().filter(|_| !state.yaml.new).cloned();
    let edited = state.yaml.edited();
    let new = state.yaml.new;
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        ui.spacing_mut().item_spacing.x = theme.space.s10;
        let run_w = Btn::new("automations.run_now", RUN_NOW).natural_width(ui, theme);
        let fixed =
            24.0 + theme.sizes.switch_w + run_w + theme.sizes.icon_button + theme.space.s10 * 4.0;
        let room = (ui.available_width() - fixed).max(60.0);
        let shown = state.form.doc.as_ref().map(|doc| doc.name.clone());
        if let Some(name) = shown
            && state.mode == Mode::Flow
        {
            let font = font_semibold(theme.text.page_title);
            let wanted = kit::text_width(ui, &name, font.clone()) + theme.space.s12;
            let width = wanted.clamp(60.0, room);
            let mut typed = name.clone();
            let response = ui.add(
                TextEdit::singleline(&mut typed)
                    .id_salt("automations.name")
                    .frame(Frame::NONE)
                    .font(font)
                    .text_color(c.text)
                    .hint_text(RichText::new("Name it").color(c.text_disabled))
                    .desired_width(width),
            );
            AgentControl::text_input("automations.name", "Name").attach(ui, &response);
            if typed != name
                && let Some(mut doc) = state.form.doc.clone()
            {
                doc.name = typed;
                state.commit(doc);
            }
        } else {
            let name = row.as_ref().map_or_else(
                || NEW_AUTOMATION.to_owned(),
                |entry| clean(&entry.row.name, NAME_CAP),
            );
            let galley = crate::elide::one_line(
                ui.painter(),
                &name,
                font_semibold(theme.text.page_title),
                c.text,
                room,
            );
            let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
            ui.painter().galley(rect.min, galley, c.text);
        }
        let state_now = row.as_ref().map(|entry| entry.row.state);
        let on = state_now == Some(WfState::On);
        let (word, ink) = match state_now {
            Some(WfState::On) => ("on", c.ok),
            Some(WfState::Changed) => ("changed", c.warn),
            Some(WfState::Invalid) => ("problem", c.error),
            Some(WfState::Off) => ("off", c.text_muted),
            None => ("new", c.text_muted),
        };
        ui.label(
            RichText::new(word)
                .font(font_regular(theme.text.button))
                .color(ink),
        );
        let off = if new || row.is_none() || (!on && edited) {
            Some(NEEDS_SAVE)
        } else if state_now == Some(WfState::Invalid) {
            Some(NEEDS_FIX)
        } else if state.busy() {
            Some("working")
        } else {
            None
        };
        let label = format!("This automation is {word}");
        let mut toggle = Switch::new("automations.editor.switch", &label, on).off(off);
        toggle = if on {
            toggle.action(WORKFLOW_DISABLE)
        } else {
            toggle.action(WORKFLOW_ENABLE).protected()
        };
        if toggle.show(ui, theme).clicked()
            && let Some(entry) = &row
        {
            todo.push(if on {
                Do::TurnOff
            } else {
                Do::TurnOnOpen {
                    project: entry.project,
                    slug: entry.row.slug.clone(),
                    rotate: false,
                }
            });
        }
        kit::right(ui, |ui| {
            open_row_menu(ui, state, theme, todo);
            let off = if new || edited {
                Some(NEEDS_SAVE)
            } else {
                state.run_now_off()
            };
            let mut run = Btn::new("automations.run_now", RUN_NOW)
                .primary()
                .action(WORKFLOW_START)
                .off(off);
            if off.is_none() && state.run_now_protected() {
                run = run.protected();
            }
            if run.clicked(ui, theme) {
                todo.push(Do::RunNow);
            }
        });
    });
}

fn error_line(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.label(
        RichText::new(clean(text, ERROR_CAP))
            .font(font_regular(theme.text.small))
            .color(theme.colors.error),
    );
}

fn banners(ui: &mut Ui, state: &AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    if state.yaml.stale
        && kit::banner(
            ui,
            theme,
            "The file changed since you read it. Your edits are kept until you reload.",
            Some(("automations.yaml.reload", "Reload")),
        )
    {
        todo.push(Do::YamlReload);
    }
    if let Some(error) = &state.form.error
        && kit::banner(
            ui,
            theme,
            &format!("These steps cannot be shown: {}", clean(error, ERROR_CAP)),
            Some(("automations.form.yaml", "Edit as YAML")),
        )
    {
        todo.push(Do::SetMode(Mode::Yaml));
    }
    for key in ["view", "runs", "run"] {
        if let Some(message) = state.beside.get(key) {
            error_line(ui, theme, message);
        }
    }
    if let Some(message) = &state.yaml.error {
        error_line(ui, theme, message);
    }
    for problem in state.form.problems_for(&state.yaml.text) {
        if !problem.path.starts_with("steps[") && !problem.path.starts_with("triggers") {
            error_line(ui, theme, &format!("{} {}", problem.path, problem.why));
        }
    }
    if state.form.lost.any() {
        ui.label(
            RichText::new(format!(
                "This file has {}. Saving from these fields drops them.",
                clean(&state.form.lost.words(), ERROR_CAP)
            ))
            .font(font_regular(theme.text.small))
            .color(theme.colors.warn),
        );
    }
    if let Some(entry) = state.current().filter(|_| !state.yaml.new)
        && entry.row.state == WfState::Off
        && let Some(session) = AutomationsState::drafted_by(&entry.row)
    {
        ui.horizontal_wrapped(|ui| {
            kit::note(
                ui,
                theme,
                &format!(
                    "Drafted by session #{}. It stays off until you turn it on.",
                    session.0
                ),
            );
            if Btn::new("automations.draft.open_session", "Open session")
                .small()
                .clicked(ui, theme)
            {
                todo.push(Do::OpenSession(session));
            }
        });
    }
}

fn needs(ui: &mut Ui, state: &mut AutomationsState, theme: &Theme) {
    let c = theme.colors;
    if !state.yaml.new {
        return;
    }
    let Some((id, values)) = state.form.template.clone() else {
        return;
    };
    let Some(template) = templates::find(&id) else {
        return;
    };
    let mut changed = Vec::new();
    Frame::new()
        .fill(c.surface)
        .stroke(Stroke::new(1.0, c.border))
        .corner_radius(CornerRadius::same(theme.radii.r12))
        .inner_margin(Margin::same(theme.space.s12 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("Fill in first")
                    .font(font_semibold(theme.text.base))
                    .color(c.text),
            );
            let mut buffers = std::mem::take(&mut state.form.buffers);
            let mut fields = Fields::new(theme, &[], &mut buffers, &state.sites, None);
            for need in template.needs {
                let mut value = values.get(need.key).cloned().unwrap_or_default();
                let id = format!("automations.need:{}", need.key);
                let edited = match need.kind {
                    NeedKind::Site => fields.need_site(ui, &id, &mut value),
                    NeedKind::Command => {
                        fields.need_command(ui, &id, need.label, need.hint, &mut value)
                    }
                    NeedKind::Text => fields.need_text(ui, &id, need.label, need.hint, &mut value),
                };
                if edited {
                    changed.push((need.key, value));
                }
            }
            state.form.buffers = buffers;
        });
    for (key, value) in changed {
        state.set_need(key, value);
    }
}

fn card(
    ui: &mut Ui,
    theme: &Theme,
    selected: bool,
    icon: crate::icons::Icon,
    title: &str,
    sub: &str,
    right: Option<(String, Color32)>,
) -> (Rect, egui::Response) {
    let c = theme.colors;
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), CARD), Sense::click());
    let fill = state_fill(theme, Some(interaction(&response)), c.surface);
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r12),
        fill,
        Stroke::new(1.0, if selected { c.accent } else { c.border }),
        StrokeKind::Inside,
    );
    let mark = Rect::from_min_size(
        pos2(
            rect.left() + theme.space.s14,
            rect.center().y - CARD_ICON / 2.0,
        ),
        vec2(CARD_ICON, CARD_ICON),
    );
    look::icon_box(ui, theme, mark, icon, selected);
    let left = mark.right() + theme.space.s12;
    let mut edge = rect.right() - theme.space.s14;
    if let Some((text, ink)) = right {
        let galley = crate::elide::one_line(
            ui.painter(),
            &text,
            font_regular(theme.text.small),
            ink,
            rect.width() * 0.34,
        );
        edge -= galley.size().x;
        ui.painter().galley(
            pos2(edge, rect.center().y - galley.size().y / 2.0),
            galley,
            ink,
        );
        edge -= theme.space.s10;
    }
    let width = (edge - left).max(1.0);
    let name = crate::elide::one_line(
        ui.painter(),
        title,
        font_semibold(theme.text.base),
        c.text,
        width,
    );
    ui.painter()
        .galley(pos2(left, rect.top() + 10.0), name, c.text);
    let line = crate::elide::one_line(
        ui.painter(),
        &clean(sub, 160),
        font_regular(theme.text.small),
        c.text_2,
        width,
    );
    ui.painter()
        .galley(pos2(left, rect.top() + 32.0), line, c.text_2);
    (rect, response)
}

fn link(ui: &mut Ui, theme: &Theme, at: usize, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), LINK), Sense::hover());
    let x = rect.left() + theme.space.s14 + CARD_ICON / 2.0;
    ui.painter()
        .vline(x, rect.y_range(), Stroke::new(1.0, c.border));
    let plus = Rect::from_center_size(pos2(x, rect.center().y), vec2(PLUS, PLUS));
    let response = ui.interact(
        plus,
        ui.scope_id().with(("automations.insert", at)),
        Sense::click(),
    );
    let fill = state_fill(theme, Some(interaction(&response)), c.panel);
    ui.painter()
        .circle(plus.center(), PLUS / 2.0, fill, Stroke::new(1.0, c.border));
    crate::icons::PLUS.paint(
        ui,
        Rect::from_center_size(plus.center(), vec2(12.0, 12.0)),
        c.text_2,
    );
    AgentControl::button(format!("automations.insert:{at}"), "Add a step here")
        .attach(ui, &response);
    let response = response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("Add a step here");
    popup(theme, &response, |ui| {
        let mut close = false;
        for (kind, label) in STEP_KINDS {
            if menu_item(
                ui,
                theme,
                &format!("automations.kind.{kind}"),
                label,
                None,
                false,
                None,
            ) {
                todo.push(Do::AddStep(at, kind));
                close = true;
            }
        }
        close
    });
}

fn gate_box(
    ui: &mut Ui,
    state: &AutomationsState,
    theme: &Theme,
    step: &StepId,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let Some(gate) = state
        .run
        .as_ref()
        .and_then(|run| run.gate.as_ref())
        .filter(|gate| gate.step == *step)
    else {
        return;
    };
    ui.add_space(theme.space.s4);
    Frame::new()
        .fill(c.ask_bg)
        .corner_radius(CornerRadius::same(theme.radii.r10))
        .inner_margin(Margin::symmetric(
            theme.space.s12 as i8,
            theme.space.s10 as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = theme.space.s8;
            ui.label(
                RichText::new(clean(&gate.message, 600))
                    .font(font_regular(theme.text.small))
                    .color(c.needs_text),
            );
            let off = state.busy().then_some("deciding");
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s6;
                if Btn::new("automations.gate.pass", "Approve")
                    .primary()
                    .protected()
                    .action(WORKFLOW_GATE_DECIDE)
                    .off(off)
                    .clicked(ui, theme)
                {
                    todo.push(Do::GatePass(gate.step.clone()));
                }
                if Btn::new("automations.gate.fail", "Reject")
                    .danger()
                    .protected()
                    .action(WORKFLOW_GATE_DECIDE)
                    .off(off)
                    .clicked(ui, theme)
                {
                    todo.push(Do::GateFail(gate.step.clone()));
                }
                let previous = state.previous_step(&gate.step);
                if Btn::new("automations.gate.notes", "Read the notes")
                    .quiet()
                    .off(previous.is_none().then_some("no earlier step to read"))
                    .clicked(ui, theme)
                    && let Some(previous) = previous
                {
                    todo.push(Do::ReadNotes(previous));
                }
                kit::note(
                    ui,
                    theme,
                    if state.phone_gate {
                        PEOPLE_ONLY_GATE_PHONE
                    } else {
                        PEOPLE_ONLY_GATE
                    },
                );
            });
        });
}

fn steps(ui: &mut Ui, state: &mut AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    Frame::new()
        .inner_margin(Margin {
            left: theme.space.s18 as i8,
            right: theme.space.s18 as i8,
            top: theme.space.s14 as i8,
            bottom: 0,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            head(ui, state, theme, todo);
        });
    let footer = if state.yaml.new || state.form.doc.is_none() {
        0.0
    } else {
        RUNS_HEIGHT
    };
    let area = ScrollArea::vertical()
        .id_salt("automations.steps")
        .auto_shrink([false, false])
        .max_height((ui.available_height() - footer).max(0.0))
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin {
                    left: theme.space.s18 as i8,
                    right: theme.space.s18 as i8,
                    top: theme.space.s12 as i8,
                    bottom: theme.space.s14 as i8,
                })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = theme.space.s6;
                    banners(ui, state, theme, todo);
                    needs(ui, state, theme);
                    let Some(doc) = state.form.doc.clone() else {
                        if state.form.error.is_none() {
                            let text = if state.open.is_none() && !state.yaml.new {
                                "Pick an automation on the left."
                            } else {
                                "Reading the automation\u{2026}"
                            };
                            kit::muted(ui, theme, text);
                        }
                        return;
                    };
                    ui.spacing_mut().item_spacing.y = 0.0;
                    cards(ui, state, theme, &doc, todo);
                    ui.spacing_mut().item_spacing.y = theme.space.s8;
                    rollback(ui, theme, &doc);
                });
        });
    scroll_bars(ui, area.id);
    if footer > 0.0 {
        Frame::new()
            .inner_margin(Margin {
                left: theme.space.s18 as i8,
                right: theme.space.s18 as i8,
                top: theme.space.s6 as i8,
                bottom: theme.space.s8 as i8,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                runs(ui, state, theme, todo);
            });
    }
}

fn cards(ui: &mut Ui, state: &mut AutomationsState, theme: &Theme, doc: &Doc, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let problems = state.form.problems_for(&state.yaml.text).to_vec();
    let when = when_of(state, &doc.triggers);
    let trigger_wrong = problems
        .iter()
        .any(|problem| problem.path.starts_with("triggers"));
    let (_, response) = card(
        ui,
        theme,
        state.trigger_pick,
        look::trigger_icon(&doc.triggers),
        &when,
        look::trigger_sub(&doc.triggers),
        trigger_wrong.then(|| ("needs fixing".to_owned(), c.error)),
    );
    AgentControl::row("automations.step:when", when.as_str())
        .selected(state.trigger_pick)
        .attach(ui, &response);
    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        todo.push(Do::PickTrigger);
    }
    link(ui, theme, 0, todo);
    let selected = state.selected_step().filter(|_| !state.trigger_pick);
    let count = doc.steps.len();
    for (index, step) in doc.steps.iter().enumerate() {
        let id = StepId::try_from(step.id.as_str()).ok();
        let prefix = format!("steps[{index}]");
        let wrong = problems.iter().any(|problem| {
            problem
                .path
                .strip_prefix(&prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        });
        let run_row = id.as_ref().and_then(|id| state.run_row(id));
        let status = if wrong {
            Some(("needs fixing".to_owned(), c.error))
        } else {
            look::step_status(theme, run_row)
        };
        let title = clean(&look::step_title(step), NAME_CAP);
        let sub = look::step_line(state, step, look::on_own_branch(&doc.steps[..index]));
        let on = selected == Some(index);
        let (rect, response) = card(
            ui,
            theme,
            on,
            look::body_icon(&step.body),
            &title,
            &sub,
            status,
        );
        AgentControl::row(format!("automations.step:{}", step.id), title.as_str())
            .selected(on)
            .attach(ui, &response);
        if on && std::mem::take(&mut state.form.scroll_to_step) {
            ui.scroll_to_rect(rect, Some(Align::Center));
        }
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            todo.push(Do::Pick(index));
        }
        if let Some(id) = &id {
            gate_box(ui, state, theme, id, todo);
        }
        link(ui, theme, index + 1, todo);
    }
    if count == 0 {
        kit::muted(ui, theme, "No steps yet. Press + to add the first one.");
    }
}

fn when_of(state: &AutomationsState, triggers: &[TriggerDoc]) -> String {
    let model: Vec<forge_auto::model::Trigger> =
        triggers.iter().filter_map(model_trigger).collect();
    forge_auto::plain::when(&model, &|site| Some(state.site_name(site)))
}

fn model_trigger(trigger: &TriggerDoc) -> Option<forge_auto::model::Trigger> {
    use forge_auto::model::{Schedule, Trigger};
    Some(match trigger {
        TriggerDoc::Manual => Trigger::Manual,
        TriggerDoc::Webhook => Trigger::Webhook,
        TriggerDoc::Every { every } => Trigger::Schedule(Schedule {
            every: Some(forge_auto::validate::parse_duration(every)?),
            at: None,
            days: Schedule::EVERY_DAY,
        }),
        TriggerDoc::At { at, days } => {
            let (hour, minute) = at.split_once(':')?;
            let at = (hour.trim().parse().ok()?, minute.trim().parse().ok()?);
            let mask = forge_auto::schedule::DAY_NAMES
                .iter()
                .enumerate()
                .filter(|(_, name)| days.iter().any(|day| day == *name))
                .fold(0u8, |mask, (bit, _)| mask | (1 << bit));
            Trigger::Schedule(Schedule {
                every: None,
                at: Some(at),
                days: if mask == 0 { Schedule::EVERY_DAY } else { mask },
            })
        }
        TriggerDoc::Branch { branch } => Trigger::GitBranch(branch.clone()),
        TriggerDoc::Tag { tag } => Trigger::GitTag(tag.clone()),
        TriggerDoc::Seo { site, min_errors } => Trigger::Seo {
            site: forge_core::ipc_seo::SiteId(site.parse().ok()?),
            min_errors: min_errors.parse().unwrap_or(0),
        },
    })
}

fn rollback(ui: &mut Ui, theme: &Theme, doc: &Doc) {
    let c = theme.colors;
    let Some(rollback) = &doc.rollback else {
        return;
    };
    let after = doc
        .steps
        .iter()
        .find(|step| step.id == rollback.after)
        .map_or_else(|| rollback.after.clone(), look::step_title);
    let what: Vec<String> = rollback.steps.iter().map(look::step_title).collect();
    let text = format!(
        "If \u{201c}{}\u{201d} or a later step fails, undo with: {}.",
        clean(&after, NAME_CAP),
        clean(&what.join(", "), ERROR_CAP)
    );
    let shown = Frame::new()
        .inner_margin(Margin::symmetric(
            theme.space.s12 as i8,
            theme.space.s8 as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(text)
                    .font(font_regular(theme.text.small))
                    .color(c.text_muted),
            );
        });
    let rect = shown.response.rect;
    let corners = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
        rect.left_top(),
    ];
    ui.painter().extend(egui::Shape::dashed_line(
        &corners,
        Stroke::new(1.0, c.border),
        4.0,
        3.0,
    ));
}

fn runs(ui: &mut Ui, state: &AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        ui.spacing_mut().item_spacing.x = theme.space.s6;
        kit::muted(ui, theme, RUNS_HEAD);
        if state.runs.is_empty() {
            kit::note(ui, theme, "No runs yet");
            return;
        }
        let shown = state.shown_run();
        let room = ((ui.available_width() - 280.0) / (BAR_W + theme.space.s6)).max(8.0) as usize;
        let count = state.runs.len().min(room.min(BARS));
        for run in state.runs[..count].iter().rev() {
            let (rect, response) = ui.allocate_exact_size(vec2(BAR_W, BAR_H), Sense::click());
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(3),
                look::run_colour(theme, run.state),
            );
            let on = shown == Some(run.n);
            if on {
                ui.painter().rect_stroke(
                    rect.expand(2.0),
                    CornerRadius::same(4),
                    Stroke::new(1.0, c.text),
                    StrokeKind::Inside,
                );
            }
            let words = format!(
                "Run #{}, {} {}",
                run.n.0,
                super::run_label(run.state),
                ago_label(run.started_ms, now_ms())
            );
            AgentControl::row(format!("automations.run:{}", run.n.0), words.as_str())
                .selected(on)
                .attach(ui, &response);
            if response
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(words)
                .clicked()
            {
                todo.push(Do::PickRun(run.n));
            }
        }
        let latest = state.runs.first().map(|run| run.n);
        let words = state
            .runs
            .iter()
            .find(|run| shown == Some(run.n))
            .map(|run| {
                let ago = ago_label(run.started_ms, now_ms());
                let took = run
                    .finished_ms
                    .map(|end| format!(", {}", duration_text((end - run.started_ms).max(0) as u64)))
                    .unwrap_or_default();
                if Some(run.n) == latest {
                    format!("{ago}{took}")
                } else {
                    format!("#{} {}, {ago}{took}", run.n.0, super::run_label(run.state))
                }
            });
        kit::right(ui, |ui| {
            let step = state.tail_wanted().map(|(_, step)| step);
            if Btn::new("automations.step.log", "Open the log")
                .quiet()
                .small()
                .off(step.is_none().then_some("this step has not run"))
                .clicked(ui, theme)
                && let Some(step) = step
            {
                todo.push(Do::LogOpen(step));
            }
            if state.runs_more.is_some()
                && state.runs.len() < room.min(BARS)
                && Btn::new("automations.runs.more", "More runs")
                    .quiet()
                    .small()
                    .off(
                        state
                            .waiting(|kind| matches!(kind, Pending::Runs { append: true, .. }))
                            .then_some("loading"),
                    )
                    .clicked(ui, theme)
            {
                todo.push(Do::RunsMore);
            }
            if let Some(words) = words {
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(words)
                                .font(font_regular(theme.text.small))
                                .color(c.text_2),
                        )
                        .truncate(),
                    );
                });
            }
        });
    });
}

fn form(ui: &mut Ui, state: &mut AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    let rect = ui
        .max_rect()
        .shrink2(vec2(theme.space.s16, theme.space.s14));
    let doc = state.form.doc.clone();
    let selected = state
        .selected_step()
        .filter(|_| !state.trigger_pick)
        .filter(|index| doc.as_ref().is_some_and(|doc| *index < doc.steps.len()));
    let head = Rect::from_min_size(rect.min, vec2(rect.width(), look::ICON_BOX));
    let mut head_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(head)
            .layout(Layout::left_to_right(Align::Center)),
    );
    form_head(&mut head_ui, theme, doc.as_ref(), selected, todo);

    let undo = state.removed_title();
    let undo_h = if undo.is_some() {
        theme.sizes.small_btn + theme.space.s6
    } else {
        0.0
    };
    let foot_h = theme.sizes.button + undo_h;
    let foot = Rect::from_min_max(pos2(rect.left(), rect.bottom() - foot_h), rect.max);
    let body = Rect::from_min_max(
        pos2(rect.left(), head.bottom() + theme.space.s14),
        pos2(rect.right(), foot.top() - theme.space.s10),
    );
    let mut body_ui = super::child(ui, body);
    let area = ScrollArea::vertical()
        .id_salt(("automations.form", selected))
        .auto_shrink([false, false])
        .show(&mut body_ui, |ui| {
            ui.set_width(ui.available_width() - theme.space.s4);
            ui.spacing_mut().item_spacing.y = theme.space.s14;
            let Some(mut doc) = doc.clone() else {
                return;
            };
            let problems = state.form.problems_for(&state.yaml.text).to_vec();
            let mut buffers = std::mem::take(&mut state.form.buffers);
            let off = state.busy().then_some("saving");
            let mut fields = Fields::new(theme, &problems, &mut buffers, &state.sites, off);
            match selected {
                Some(index) => {
                    fields.step(ui, &mut doc, index);
                    fields.leftovers(ui, &format!("steps[{index}]"));
                }
                None => {
                    fields.triggers(ui, &mut doc);
                    fields.leftovers(ui, "triggers");
                }
            }
            let changed = state.form.doc.as_ref() != Some(&doc);
            state.form.buffers = buffers;
            if changed {
                state.commit(doc);
            }
            last_output(ui, state, theme);
        });
    scroll_bars(ui, area.id);

    let mut foot_ui = super::child(ui, foot);
    foot_ui.spacing_mut().item_spacing.y = theme.space.s6;
    if let Some(title) = undo {
        foot_ui.horizontal(|ui| {
            let room = ui.available_width() - 70.0;
            let galley = crate::elide::one_line(
                ui.painter(),
                &format!("Removed {title}"),
                font_regular(theme.text.small),
                theme.colors.text_muted,
                room,
            );
            let (at, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
            ui.painter().galley(at.min, galley, theme.colors.text_muted);
            if Btn::new("automations.undo", "Undo")
                .small()
                .clicked(ui, theme)
            {
                todo.push(Do::UndoRemove);
            }
        });
    }
    foot_ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        if let Some(index) = selected
            && Btn::new("automations.step.remove", "Remove step")
                .quiet()
                .clicked(ui, theme)
        {
            todo.push(Do::RemoveStep(index));
        }
        kit::right(ui, |ui| {
            let saving = state.waiting(|kind| matches!(kind, Pending::Save { .. }));
            let wrong = !state.form.problems_for(&state.yaml.text).is_empty();
            let off = if saving {
                Some("saving")
            } else if !state.yaml.new && !state.yaml.dirty() {
                Some("nothing to save")
            } else if state.target_project().is_none() {
                Some(NEEDS_PROJECT)
            } else if wrong {
                Some(NEEDS_FIX)
            } else {
                None
            };
            if Btn::new("automations.save", "Save")
                .primary()
                .action(WORKFLOW_SAVE)
                .off(off)
                .clicked(ui, theme)
            {
                todo.push(Do::Save);
            }
            if (state.yaml.edited() || state.yaml.new)
                && Btn::new("automations.discard", "Discard")
                    .quiet()
                    .protected()
                    .clicked(ui, theme)
            {
                todo.push(Do::Revert);
            }
        });
    });
}

fn form_head(
    ui: &mut Ui,
    theme: &Theme,
    doc: Option<&Doc>,
    selected: Option<usize>,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let Some(doc) = doc else {
        return;
    };
    let (icon, title) = match selected.and_then(|index| doc.steps.get(index)) {
        Some(step) => (look::body_icon(&step.body), look::step_title(step)),
        None => (look::trigger_icon(&doc.triggers), "When it runs".to_owned()),
    };
    let (mark, _) = ui.allocate_exact_size(vec2(look::ICON_BOX, look::ICON_BOX), Sense::hover());
    look::icon_box(ui, theme, mark, icon, true);
    let room = ui.available_width() - theme.sizes.icon_button - theme.space.s8 * 2.0;
    let galley = crate::elide::one_line(
        ui.painter(),
        &clean(&title, NAME_CAP),
        font_semibold(theme.text.base),
        c.text,
        room,
    );
    let (at, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(at.min, galley, c.text);
    let Some(index) = selected else {
        return;
    };
    let count = doc.steps.len();
    kit::right(ui, |ui| {
        let button = dots(
            ui,
            theme,
            "automations.step.menu",
            "Move or remove this step",
        );
        popup(theme, &button, |ui| {
            let mut close = false;
            if menu_item(
                ui,
                theme,
                "automations.step.up",
                "Move up",
                None,
                false,
                (index == 0).then_some("it is the first step"),
            ) {
                todo.push(Do::MoveStep(index, index - 1));
                close = true;
            }
            if menu_item(
                ui,
                theme,
                "automations.step.down",
                "Move down",
                None,
                false,
                (index + 1 >= count).then_some("it is the last step"),
            ) {
                todo.push(Do::MoveStep(index, index + 1));
                close = true;
            }
            if menu_item(
                ui,
                theme,
                "automations.step.delete",
                "Remove step",
                None,
                false,
                None,
            ) {
                todo.push(Do::RemoveStep(index));
                close = true;
            }
            close
        });
    });
}

fn last_output(ui: &mut Ui, state: &AutomationsState, theme: &Theme) {
    let c = theme.colors;
    let Some((run, step)) = state.tail_wanted() else {
        return;
    };
    let Some((_, _, text)) = state
        .tail
        .as_ref()
        .filter(|(n, id, _)| *n == run && *id == step)
    else {
        return;
    };
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return;
    }
    let shown = lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n");
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = theme.space.s4;
        ui.horizontal(|ui| {
            kit::muted(ui, theme, "Last output");
            if let Some(summary) = state.run.as_ref().map(|run| &run.summary) {
                kit::right(ui, |ui| {
                    kit::note(ui, theme, &ago_label(summary.started_ms, now_ms()));
                });
            }
        });
        Frame::new()
            .fill(c.bg)
            .corner_radius(CornerRadius::same(theme.radii.r9))
            .inner_margin(Margin::same(theme.space.s10 as i8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(clean_lines(&shown))
                        .font(egui::FontId::monospace(theme.text.chip))
                        .color(c.text_2),
                );
            });
    });
}

fn clean_lines(text: &str) -> String {
    text.lines()
        .map(|line| clean(line, 120))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn touches_text(state: &AutomationsState) -> Vec<String> {
    let Some(view) = &state.view else {
        return Vec::new();
    };
    let touches = &view.row.touches;
    let mut out = Vec::new();
    for project in &touches.projects {
        out.push(format!(
            "Code: {}",
            state.project_name(ProjectId(project.0))
        ));
    }
    for site in &touches.sites {
        out.push(format!("Website: {}", state.site_name(*site)));
    }
    for server in &touches.servers {
        let how = server
            .ssh
            .as_ref()
            .map(|ssh| format!(", ssh {}", clean(ssh, 40)))
            .or_else(|| {
                server
                    .url
                    .as_ref()
                    .map(|url| format!(", {}", clean(url, 40)))
            })
            .unwrap_or_default();
        out.push(format!("Server: {}{how}", clean(&server.name, 28)));
    }
    for name in &touches.vault {
        out.push(format!("Vault secret: {}", clean(name.as_str(), 28)));
    }
    if out.is_empty() {
        out.push("Nothing outside its own project".to_owned());
    }
    out
}
