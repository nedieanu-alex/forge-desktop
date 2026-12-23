use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Layout, Rect, ScrollArea, Sense,
    Shape, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, pos2, vec2,
};
use forge_auto::templates::TEMPLATES;
use forge_core::ipc_workflow::{WfState, WorkflowRow};
use forge_core::surface::Class;
use forge_core::surface::workflows::{
    WORKFLOW_DISABLE, WORKFLOW_DRAFT, WORKFLOW_ENABLE, WORKFLOW_FROM_TEMPLATE,
    WORKFLOW_GATE_DECIDE, WORKFLOW_START, WORKFLOW_STOP,
};

use super::{
    AutomationsState, BUILD_WORKFLOW, DESCRIBE_HINT, DESCRIBE_LABEL, Do, Entry, Group, HEAD,
    NAME_CAP, NEEDS_ON, NEEDS_PROJECT, NEEDS_TEXT, NEW_AUTOMATION, NO_PROJECT_BODY, NO_WORKFLOWS,
    NO_WORKFLOWS_BODY, Pending, RUN_ACTIVE, TEMPLATES_HEAD, YOURS_HEAD, clean, is_active, look,
};
use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::settings::kit::{self, Btn, Chip, Switch, interaction, state_fill};
use crate::theme::{Theme, font_regular, font_semibold};

const COLUMN: f32 = 980.0;
const SIDE: f32 = 28.0;
pub const ROW_HEIGHT: f32 = 56.0;
const GROUP_HEIGHT: f32 = 28.0;
const FIELD_HEIGHT: f32 = 42.0;
const RUN_SIDE: f32 = 28.0;
const STATUS_WIDTH: f32 = 150.0;
const CARD_BASE: f32 = 87.0;
const CARD_GAP: f32 = 10.0;
const NARROW: f32 = 640.0;

pub fn show(ui: &mut Ui, state: &mut AutomationsState, theme: &Theme, full: Rect) -> Vec<Do> {
    let mut todo = Vec::new();
    ui.painter().rect_filled(
        full,
        CornerRadius::same(theme.radii.r12),
        theme.colors.panel,
    );
    let mut body = super::child(ui, full);
    let area = ScrollArea::vertical()
        .id_salt("automations.home")
        .auto_shrink([false, false])
        .show(&mut body, |ui| {
            let room = ui.available_width();
            let width = (room - SIDE * 2.0).clamp(1.0, COLUMN);
            let left = ((room - width) / 2.0).max(0.0);
            let origin = ui.cursor().min + vec2(left, 0.0);
            let column = Rect::from_min_size(origin, vec2(width, ui.available_height()));
            let mut inner = ui.new_child(
                UiBuilder::new()
                    .max_rect(column)
                    .layout(Layout::top_down(Align::LEFT)),
            );
            inner.spacing_mut().item_spacing.y = theme.space.s12;
            inner.add_space(theme.space.s16);
            page(&mut inner, state, theme, &mut todo);
            inner.add_space(theme.space.s16);
            let used = inner.min_rect().height();
            ui.allocate_exact_size(vec2(room, used), Sense::hover());
        });
    scroll_bars(ui, area.id);
    todo
}

fn page(ui: &mut Ui, state: &mut AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    head(ui, state, theme, todo);
    if state.focus_project.is_some() || state.focus_site.is_some() {
        filter_line(ui, state, theme, todo);
    }
    if let Some(message) = state.beside.get("list")
        && kit::banner(ui, theme, message, Some(("automations.retry", "Try again")))
    {
        todo.push(Do::Retry);
    }
    waiting(ui, state, theme, todo);
    describe(ui, state, theme, todo);
    if !state.target_project_known() {
        notice(ui, theme, "No project open", NO_PROJECT_BODY);
        templates(ui, state, theme, todo);
        return;
    }
    if !state.loaded {
        notice(ui, theme, "Loading\u{2026}", "Reading your automations.");
        return;
    }
    let drafting_new = state.yaml.new;
    if state.entries.is_empty() && !drafting_new {
        templates(ui, state, theme, todo);
        notice(ui, theme, NO_WORKFLOWS, NO_WORKFLOWS_BODY);
        return;
    }
    yours(ui, state, theme, todo);
    templates(ui, state, theme, todo);
}

fn notice(ui: &mut Ui, theme: &Theme, title: &str, body: &str) {
    let c = theme.colors;
    ui.add_space(theme.space.s16);
    ui.vertical_centered(|ui| {
        ui.label(
            egui::RichText::new(title)
                .font(font_semibold(theme.text.base))
                .color(c.text),
        );
        ui.label(
            egui::RichText::new(body)
                .font(font_regular(theme.text.dense))
                .color(c.text_muted),
        );
    });
}

fn head(ui: &mut Ui, state: &AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        ui.label(
            egui::RichText::new(HEAD)
                .font(font_semibold(theme.text.page_title))
                .color(c.text),
        );
        if state.sample {
            Chip::new("sample data").small().show(ui, theme);
        }
        kit::right(ui, |ui| {
            if Btn::new("automations.new", NEW_AUTOMATION)
                .primary()
                .off((!state.target_project_known()).then_some(NEEDS_PROJECT))
                .clicked(ui, theme)
            {
                todo.push(Do::NewOpen);
            }
        });
    });
}

fn filter_line(ui: &mut Ui, state: &AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    let text = match (state.focus_project, state.focus_site) {
        (_, Some(site)) => format!("Only {}", state.site_name(site)),
        (Some(project), None) => format!("Only {}", state.project_name(project)),
        (None, None) => return,
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        kit::muted(ui, theme, &clean(&text, NAME_CAP));
        if Btn::new("automations.filter.clear", "Show all")
            .small()
            .clicked(ui, theme)
        {
            todo.push(Do::ClearFilter);
        }
    });
}

fn key_of(entry: &Entry) -> String {
    format!("{}_{}", entry.project.0, entry.row.slug.as_str())
}

fn waiting(ui: &mut Ui, state: &AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    for entry in &state.entries {
        let Some(gate) = &entry.row.waiting else {
            continue;
        };
        waiting_card(ui, state, theme, entry, gate, todo);
    }
}

fn waiting_card(
    ui: &mut Ui,
    state: &AutomationsState,
    theme: &Theme,
    entry: &Entry,
    gate: &forge_core::ipc_workflow::WaitingGate,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let key = key_of(entry);
    let of = (entry.project, entry.row.slug.clone());
    Frame::new()
        .fill(c.surface)
        .stroke(Stroke::new(1.0, c.warn))
        .corner_radius(CornerRadius::same(theme.radii.r10))
        .inner_margin(egui::Margin::symmetric(
            theme.space.s14 as i8,
            theme.space.s12 as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let width = ui.available_width();
            let narrow = width < NARROW;
            let buttons_w = 280.0;
            let text_w = if narrow {
                width - theme.space.s16
            } else {
                width - buttons_w - theme.space.s16 - theme.space.s12
            };
            let title = format!("{} is waiting for you", clean(&entry.row.name, NAME_CAP));
            let buttons = |ui: &mut Ui, todo: &mut Vec<Do>| {
                let busy = state.busy();
                let off = busy.then_some("deciding");
                ui.spacing_mut().item_spacing.x = theme.space.s8;
                if Btn::new(&format!("automations.waiting.approve:{key}"), "Approve")
                    .primary()
                    .protected()
                    .action(WORKFLOW_GATE_DECIDE)
                    .off(off)
                    .clicked(ui, theme)
                {
                    todo.push(Do::Decide {
                        of: of.clone(),
                        run: gate.run,
                        step: gate.step.clone(),
                        pass: true,
                    });
                }
                if Btn::new(&format!("automations.waiting.stop:{key}"), "Stop")
                    .action(WORKFLOW_STOP)
                    .clicked(ui, theme)
                {
                    todo.push(Do::StopAsk(of.clone(), gate.run));
                }
                let notes = gate.notes.clone();
                if Btn::new(
                    &format!("automations.waiting.notes:{key}"),
                    "Read the notes",
                )
                .quiet()
                .off(notes.is_none().then_some("no earlier step to read"))
                .clicked(ui, theme)
                    && let Some(step) = notes
                {
                    todo.push(Do::Notes {
                        of: of.clone(),
                        run: gate.run,
                        step,
                    });
                }
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s12;
                let (dot, _) = ui.allocate_exact_size(vec2(9.0, 38.0), Sense::hover());
                ui.painter()
                    .circle_filled(dot.center(), theme.sizes.chip_dot / 2.0, c.warn);
                ui.allocate_ui_with_layout(
                    vec2(text_w.max(1.0), 38.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(text_w.max(1.0));
                        ui.spacing_mut().item_spacing.y = theme.space.s2;
                        ui.label(
                            egui::RichText::new(title)
                                .font(font_semibold(theme.text.base))
                                .color(c.text),
                        );
                        ui.label(
                            egui::RichText::new(clean(&gate.message, 240))
                                .font(font_regular(theme.text.small))
                                .color(c.text_2),
                        );
                    },
                );
                if !narrow {
                    kit::right(ui, |ui| buttons(ui, todo));
                }
            });
            if narrow {
                ui.add_space(theme.space.s8);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| buttons(ui, todo));
            }
        });
}

fn describe(ui: &mut Ui, state: &mut AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let off = if !state.target_project_known() {
        Some(NEEDS_PROJECT)
    } else if state.describe.trim().is_empty() {
        Some(NEEDS_TEXT)
    } else if state.waiting(|kind| matches!(kind, Pending::Draft)) {
        Some("drafting")
    } else {
        None
    };
    let create = Btn::new("automations.build", BUILD_WORKFLOW)
        .action(WORKFLOW_DRAFT)
        .off(off)
        .height(FIELD_HEIGHT);
    let create_w = create.natural_width(ui, theme);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, FIELD_HEIGHT), Sense::hover());
    let field = Rect::from_min_max(
        rect.min,
        pos2(rect.right() - create_w - theme.space.s8, rect.bottom()),
    );
    let edit_id = ui.scope_id().with("automations.describe");
    let focused = ui.memory(|memory| memory.has_focus(edit_id));
    ui.painter().rect(
        field,
        CornerRadius::same(theme.radii.r9),
        c.surface,
        if focused {
            Stroke::new(2.0, c.accent)
        } else {
            Stroke::new(1.0, c.border)
        },
        StrokeKind::Inside,
    );
    let glyph = Rect::from_center_size(
        pos2(field.left() + theme.space.s14 + 7.0, field.center().y),
        vec2(15.0, 15.0),
    );
    crate::icons::BOLT.paint(ui, glyph, c.text_muted);
    let text = Rect::from_min_max(
        pos2(
            glyph.right() + theme.space.s10,
            field.top() + theme.space.s2,
        ),
        pos2(
            field.right() - theme.space.s10,
            field.bottom() - theme.space.s2,
        ),
    );
    let mut inside = ui.new_child(
        UiBuilder::new()
            .max_rect(text)
            .layout(Layout::left_to_right(Align::Center)),
    );
    inside.shrink_clip_rect(text);
    let response = inside.add(
        TextEdit::singleline(&mut state.describe)
            .id(edit_id)
            .frame(Frame::NONE)
            .font(font_regular(theme.text.button))
            .text_color(c.text)
            .hint_text(egui::RichText::new(DESCRIBE_HINT).color(c.text_disabled))
            .desired_width(text.width())
            .min_size(vec2(text.width(), text.height()))
            .align(Align2::LEFT_CENTER),
    );
    AgentControl::text_input("automations.describe", DESCRIBE_LABEL).attach(&inside, &response);
    let enter = kit::entered(&response);
    let slot = Rect::from_min_size(
        pos2(rect.right() - create_w, rect.top()),
        vec2(create_w, FIELD_HEIGHT),
    );
    let mut button_ui = ui.new_child(UiBuilder::new().max_rect(slot));
    if create.clicked(&mut button_ui, theme) || (enter && off.is_none()) {
        todo.push(Do::Describe);
    }
    if let Some(session) = state.last_draft {
        ui.horizontal(|ui| {
            kit::muted_sized(
                ui,
                theme,
                &format!(
                    "Session #{} is drafting it. The draft stays off until you turn it on.",
                    session.0
                ),
                theme.text.meta,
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

#[derive(Clone, Copy)]
enum Item {
    Group(Group),
    Row(usize),
    New,
}

fn items(state: &AutomationsState) -> Vec<Item> {
    let mut out = Vec::new();
    if state.yaml.new {
        out.push(Item::New);
    }
    let several = state.projects.len() > 1;
    if !several {
        out.extend((0..state.entries.len()).map(Item::Row));
        return out;
    }
    for group in Group::ALL {
        let before = out.len();
        out.push(Item::Group(group));
        out.extend(
            state
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| Group::of(&entry.row) == group)
                .map(|(index, _)| Item::Row(index)),
        );
        if out.len() == before + 1 {
            out.pop();
        }
    }
    out
}

fn yours(ui: &mut Ui, state: &AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s10;
        ui.label(
            egui::RichText::new(YOURS_HEAD)
                .font(font_semibold(theme.text.base))
                .color(c.text),
        );
        kit::muted_sized(
            ui,
            theme,
            &format!("{} on", state.workflows_on()),
            theme.text.small,
        );
    });
    let items = items(state);
    let height: f32 = items
        .iter()
        .map(|item| match item {
            Item::Group(_) => GROUP_HEIGHT,
            Item::Row(_) | Item::New => ROW_HEIGHT,
        })
        .sum();
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let total = state.entries.len() + usize::from(state.yaml.new);
    agent_list(ui, ui.scope_id().with("automations.rows"), total, 1, total);
    let mut y = rect.top();
    for (at, item) in items.iter().enumerate() {
        let h = match item {
            Item::Group(_) => GROUP_HEIGHT,
            Item::Row(_) | Item::New => ROW_HEIGHT,
        };
        let slot = Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), h));
        y += h;
        if !ui.is_rect_visible(slot) {
            continue;
        }
        match item {
            Item::Group(group) => {
                ui.painter().text(
                    pos2(
                        slot.left() + theme.space.s14,
                        slot.bottom() - theme.space.s6,
                    ),
                    Align2::LEFT_BOTTOM,
                    group.title(),
                    font_semibold(theme.text.meta),
                    c.text_muted,
                );
            }
            Item::Row(index) => row(ui, state, theme, slot, &state.entries[*index], todo),
            Item::New => new_row(ui, state, theme, slot, todo),
        }
        if at + 1 < items.len() && !matches!(item, Item::Group(_)) {
            ui.painter().hline(
                slot.x_range().shrink(theme.space.s14),
                slot.bottom() - 0.5,
                Stroke::new(1.0, c.border),
            );
        }
    }
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(theme.radii.r10),
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
}

fn two_lines(ui: &Ui, theme: &Theme, rect: Rect, name: &str, job: egui::text::LayoutJob) {
    let c = theme.colors;
    let title = crate::elide::one_line(
        ui.painter(),
        name,
        font_semibold(theme.text.base),
        c.text,
        rect.width(),
    );
    ui.painter()
        .galley(pos2(rect.left(), rect.top() + 10.0), title, c.text);
    let sub = ui.painter().layout_job(job);
    ui.painter()
        .galley(pos2(rect.left(), rect.top() + 31.0), sub, c.text_2);
}

fn new_row(ui: &mut Ui, state: &AutomationsState, theme: &Theme, slot: Rect, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let response = ui.interact(
        slot,
        ui.scope_id().with("automations.unsaved"),
        Sense::click(),
    );
    if response.hovered() {
        ui.painter().rect_filled(
            slot.shrink(2.0),
            CornerRadius::same(theme.radii.r8),
            c.hover,
        );
    }
    let icon = Rect::from_min_size(
        pos2(
            slot.left() + theme.space.s14,
            slot.center().y - look::ICON_BOX / 2.0,
        ),
        vec2(look::ICON_BOX, look::ICON_BOX),
    );
    look::icon_box(ui, theme, icon, crate::icons::PENCIL, false);
    let left = icon.right() + theme.space.s12;
    let text = Rect::from_min_max(pos2(left, slot.top()), pos2(slot.right(), slot.bottom()));
    let name = state.form.doc.as_ref().map_or_else(
        || NEW_AUTOMATION.to_owned(),
        |doc| clean(&doc.name, NAME_CAP),
    );
    let parts = ["Not saved yet. Press to go on editing.".to_owned()];
    let job = look::sentence_job(theme, &parts, c.text_2, text.width() - theme.space.s14);
    two_lines(ui, theme, text, &name, job);
    AgentControl::row("automations.unsaved", name.as_str()).attach(ui, &response);
    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        todo.push(Do::OpenNew);
    }
}

fn run_off(row: &WorkflowRow) -> Option<&'static str> {
    if row.state != WfState::On {
        Some(NEEDS_ON)
    } else if row
        .last_run
        .as_ref()
        .is_some_and(|run| is_active(run.state))
    {
        Some(RUN_ACTIVE)
    } else {
        None
    }
}

fn play(ui: &mut Ui, theme: &Theme, rect: Rect, entry: &Entry, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let off = run_off(&entry.row);
    let key = key_of(entry);
    let response = ui.interact(
        rect,
        ui.scope_id().with(("automations.row.run", &key)),
        if off.is_some() {
            Sense::hover()
        } else {
            Sense::click()
        },
    );
    let fill = if off.is_some() {
        Color32::TRANSPARENT
    } else {
        state_fill(theme, Some(interaction(&response)), Color32::TRANSPARENT)
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r8),
        fill,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let ink = if off.is_some() {
        c.text_disabled
    } else {
        c.text_2
    };
    let centre = rect.center();
    ui.painter().add(Shape::convex_polygon(
        vec![
            centre + vec2(-3.5, -5.0),
            centre + vec2(5.0, 0.0),
            centre + vec2(-3.5, 5.0),
        ],
        ink,
        Stroke::NONE,
    ));
    let label = format!("Run {} now", clean(&entry.row.name, NAME_CAP));
    let mut control = AgentControl::button(format!("automations.row.run:{key}"), label.as_str())
        .action(WORKFLOW_START);
    if let Some(reason) = off {
        control = control.disabled(reason);
    }
    if off.is_none() && !matches!(entry.row.class, Class::Read | Class::Write) {
        control = control.protected();
    }
    control.attach(ui, &response);
    let response = response.on_hover_text(off.unwrap_or(&label));
    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        todo.push(Do::RunRow((entry.project, entry.row.slug.clone())));
    }
}

fn row(
    ui: &mut Ui,
    state: &AutomationsState,
    theme: &Theme,
    slot: Rect,
    entry: &Entry,
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let key = key_of(entry);
    let row = &entry.row;
    let name = clean(&row.name, NAME_CAP);
    let response = ui.interact(
        slot,
        ui.scope_id().with(("automations.row", &key)),
        Sense::click(),
    );
    AgentControl::row(format!("automations.workflow:{key}"), name.as_str()).attach(ui, &response);
    if response.hovered() {
        ui.painter().rect_filled(
            slot.shrink(2.0),
            CornerRadius::same(theme.radii.r8),
            c.hover,
        );
    }
    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        todo.push(Do::Select(entry.project, row.slug.clone()));
    }
    let draft = row.state == WfState::Off && AutomationsState::drafted_by(row).is_some();
    let icon = Rect::from_min_size(
        pos2(
            slot.left() + theme.space.s14,
            slot.center().y - look::ICON_BOX / 2.0,
        ),
        vec2(look::ICON_BOX, look::ICON_BOX),
    );
    look::icon_box(ui, theme, icon, look::row_icon(row), false);

    let switch = Switch::size(theme);
    let switch_rect = Rect::from_min_size(
        pos2(
            slot.right() - theme.space.s14 - switch.x,
            slot.center().y - switch.y / 2.0,
        ),
        switch,
    );
    let run_rect = Rect::from_min_size(
        pos2(
            switch_rect.left() - theme.space.s12 - RUN_SIDE,
            slot.center().y - RUN_SIDE / 2.0,
        ),
        vec2(RUN_SIDE, RUN_SIDE),
    );
    let status_right = run_rect.left() - theme.space.s12;
    let review_w = if draft { 70.0 } else { 0.0 };
    let narrow = slot.width() < NARROW;
    let status_w = if narrow { 0.0 } else { STATUS_WIDTH };
    if !narrow {
        let status = look::row_status(row);
        let ink = if row.waiting.is_some() {
            c.warn
        } else if row.state == WfState::Invalid {
            c.error
        } else {
            c.text_muted
        };
        let galley = crate::elide::one_line(
            ui.painter(),
            &status,
            font_regular(theme.text.small),
            ink,
            status_w,
        );
        ui.painter().galley(
            pos2(
                status_right - galley.size().x,
                slot.center().y - galley.size().y / 2.0,
            ),
            galley,
            ink,
        );
    }
    let text_left = icon.right() + theme.space.s12;
    let text_right = status_right - status_w - review_w - theme.space.s10;
    let text = Rect::from_min_max(
        pos2(text_left, slot.top()),
        pos2(text_right.max(text_left), slot.bottom()),
    );
    let (parts, ink) = if let Some(problem) = &row.problem {
        (
            vec![format!(
                "This file has a problem: {} {}",
                problem.path, problem.why
            )],
            c.error,
        )
    } else if let Some(session) = AutomationsState::drafted_by(row).filter(|_| draft) {
        (
            vec![format!(
                "Drafted by session #{} \u{b7} off until you turn it on",
                session.0
            )],
            c.text_2,
        )
    } else {
        (row.about.clone(), c.text_2)
    };
    let job = look::sentence_job(theme, &parts, ink, text.width());
    let shown_name = if state.projects.len() > 1 {
        format!("{name} \u{b7} {}", state.project_name(entry.project))
    } else {
        name.clone()
    };
    two_lines(ui, theme, text, &shown_name, job);

    if draft {
        let review = Rect::from_min_size(
            pos2(
                status_right - status_w - review_w,
                slot.center().y - theme.sizes.small_btn / 2.0,
            ),
            vec2(review_w, theme.sizes.small_btn),
        );
        let mut review_ui = ui.new_child(UiBuilder::new().max_rect(review));
        if Btn::new(&format!("automations.draft.review:{key}"), "Review")
            .small()
            .width(review_w - theme.space.s8)
            .clicked(&mut review_ui, theme)
        {
            todo.push(Do::Review(entry.project, row.slug.clone()));
        }
    }
    play(ui, theme, run_rect, entry, todo);

    let on = row.state == WfState::On;
    let id = if draft {
        format!("automations.draft.turn_on:{key}")
    } else {
        format!("automations.switch:{key}")
    };
    let label = format!("{name} is {}", if on { "on" } else { "off" });
    let off = if row.state == WfState::Invalid {
        Some(super::NEEDS_FIX)
    } else if state.busy() {
        Some("working")
    } else {
        None
    };
    let mut toggle = Switch::new(&id, &label, on).off(off);
    toggle = if on {
        toggle.action(WORKFLOW_DISABLE)
    } else {
        toggle.action(WORKFLOW_ENABLE).protected()
    };
    if toggle.show_at(ui, theme, switch_rect).clicked() {
        todo.push(if on {
            Do::TurnOffRow((entry.project, row.slug.clone()))
        } else {
            Do::TurnOnOpen {
                project: entry.project,
                slug: row.slug.clone(),
                rotate: false,
            }
        });
    }
}

fn templates(ui: &mut Ui, state: &mut AutomationsState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    ui.add_space(theme.space.s4);
    let title = ui.label(
        egui::RichText::new(TEMPLATES_HEAD)
            .font(font_semibold(theme.text.base))
            .color(c.text),
    );
    let width = ui.available_width();
    let columns = if width < NARROW { 2 } else { 4 };
    let rows = TEMPLATES.len().div_ceil(columns);
    let card_w = (width - CARD_GAP * (columns as f32 - 1.0)) / columns as f32;
    let text_w = card_w - theme.space.s12 * 2.0;
    let blurbs: Vec<_> = TEMPLATES
        .iter()
        .map(|template| {
            ui.painter().layout(
                template.blurb.to_owned(),
                font_regular(theme.text.small),
                c.text_muted,
                text_w,
            )
        })
        .collect();
    let tallest = blurbs.iter().fold(0.0_f32, |max, g| max.max(g.size().y));
    let card_h = CARD_BASE + tallest;
    let height = card_h * rows as f32 + CARD_GAP * (rows as f32 - 1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    if std::mem::take(&mut state.scroll_templates) {
        ui.scroll_to_rect(title.rect.union(rect), Some(Align::Min));
    }
    let off = (!state.target_project_known()).then_some(NEEDS_PROJECT);
    for (index, template) in TEMPLATES.iter().enumerate() {
        let cell = Rect::from_min_size(
            rect.min
                + vec2(
                    (index % columns) as f32 * (card_w + CARD_GAP),
                    (index / columns) as f32 * (card_h + CARD_GAP),
                ),
            vec2(card_w, card_h),
        );
        let response = ui.interact(
            cell,
            ui.scope_id().with(("automations.template", template.id)),
            if off.is_some() {
                Sense::hover()
            } else {
                Sense::click()
            },
        );
        let fill = if off.is_none() {
            state_fill(theme, Some(interaction(&response)), Color32::TRANSPARENT)
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect(
            cell,
            CornerRadius::same(theme.radii.r10),
            fill,
            Stroke::new(1.0, c.border),
            StrokeKind::Inside,
        );
        let pad = vec2(theme.space.s12, theme.space.s12);
        let icon = Rect::from_min_size(cell.min + pad, vec2(look::ICON_BOX, look::ICON_BOX));
        look::icon_box(ui, theme, icon, look::template_icon(template.id), false);
        let name = crate::elide::one_line(
            ui.painter(),
            template.title,
            font_semibold(theme.text.card_title),
            c.text,
            text_w,
        );
        let name_at = pos2(icon.left(), icon.bottom() + 9.0);
        ui.painter().galley(name_at, name, c.text);
        ui.painter().galley(
            pos2(icon.left(), name_at.y + 20.0),
            blurbs[index].clone(),
            c.text_muted,
        );
        let mut control = AgentControl::button(
            format!("automations.template:{}", template.id),
            template.title,
        )
        .action(WORKFLOW_FROM_TEMPLATE);
        if let Some(reason) = off {
            control = control.disabled(reason);
        }
        control.attach(ui, &response);
        let response = match off {
            Some(reason) => response.on_hover_text(reason),
            None => response.on_hover_cursor(CursorIcon::PointingHand),
        };
        if response.clicked() {
            todo.push(Do::Template(template.id));
        }
    }
}
