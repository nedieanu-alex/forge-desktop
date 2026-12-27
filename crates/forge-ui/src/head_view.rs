use std::sync::Arc;

use egui::{
    Align, Color32, CornerRadius, CursorIcon, Galley, Layout, Rect, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, pos2, vec2,
};

use forge_core::SessionId;
use forge_core::hydra::{HeadId, HeadPhase};

use crate::agent::state::{AgentState, RevealRequest, TranscriptLoad};
use crate::composer::head::{
    ComposerTarget, HeadComposer, HeadComposerOutput, TargetChoice, composer_height,
    show_head_composer,
};
use crate::drive::AgentControl;
use crate::elide::one_line;
use crate::heads::diff_view::show_diff_body;
use crate::heads::model::{HeadTab, HeadUi, age_label, head_display_name};
use crate::icons::{BACK, OPEN_EXTERNAL, PAUSE};
use crate::team_panel::{
    HeadsAction, engine_effort, head_dot, open_off_reason, paint_role_chip, role_chip_width,
    row_height, state_sentence,
};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};
use crate::transcript::{TranscriptAction, show_transcript};

pub const HEADER_HEIGHT: f32 = 50.0;
const PAD_X: f32 = 12.0;
const GAP: f32 = 9.0;
const CONTROL_HEIGHT: f32 = 30.0;
const SWITCH_ITEM: f32 = 24.0;
const SWITCH_PAD: f32 = 3.0;
const NOW_PAD_Y: f32 = 9.0;
const NOW_PAD_X: f32 = 16.0;
const ICON: f32 = 15.0;

#[derive(Clone, Debug, Default)]
pub struct HeadViewOutput {
    pub actions: Vec<HeadsAction>,
    pub reveal: Option<RevealRequest>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Interrupt {
    Full,
    Icon,
    Hidden,
}

#[derive(Clone, Copy)]
struct Plan {
    engine: bool,
    chip: bool,
    counts: bool,
    interrupt: Interrupt,
}

const PLANS: [Plan; 6] = [
    Plan {
        engine: true,
        chip: true,
        counts: true,
        interrupt: Interrupt::Full,
    },
    Plan {
        engine: false,
        chip: true,
        counts: true,
        interrupt: Interrupt::Full,
    },
    Plan {
        engine: false,
        chip: false,
        counts: true,
        interrupt: Interrupt::Full,
    },
    Plan {
        engine: false,
        chip: false,
        counts: false,
        interrupt: Interrupt::Full,
    },
    Plan {
        engine: false,
        chip: false,
        counts: false,
        interrupt: Interrupt::Icon,
    },
    Plan {
        engine: false,
        chip: false,
        counts: false,
        interrupt: Interrupt::Hidden,
    },
];

struct Spans {
    parts: Vec<(Arc<Galley>, Color32)>,
    gap: f32,
}

impl Spans {
    fn width(&self) -> f32 {
        self.parts.iter().map(|(g, _)| g.size().x).sum::<f32>()
            + self.gap * self.parts.len().saturating_sub(1) as f32
    }

    fn paint(self, ui: &Ui, left: f32, centre_y: f32) {
        let mut x = left;
        for (galley, ink) in self.parts {
            let width = galley.size().x;
            let top = centre_y - galley.size().y / 2.0;
            ui.painter().galley(pos2(x, top), galley, ink);
            x += width + self.gap;
        }
    }
}

fn diff_spans(ui: &Ui, theme: &Theme, head: &HeadUi, counts: bool, ink: Color32) -> Spans {
    let c = theme.colors;
    let font = font_medium(theme.text.dense);
    let painter = ui.painter();
    let mut parts = vec![(
        painter.layout_no_wrap("Diff".to_owned(), font.clone(), ink),
        ink,
    )];
    if counts && crate::team_panel::has_changes(head) {
        parts.push((
            painter.layout_no_wrap(format!("+{}", head.row.added), font.clone(), c.ok),
            c.ok,
        ));
        parts.push((
            painter.layout_no_wrap(format!("−{}", head.row.removed), font, c.error),
            c.error,
        ));
    }
    Spans {
        parts,
        gap: theme.space.s4,
    }
}

fn switch_width(ui: &Ui, theme: &Theme, head: &HeadUi, counts: bool) -> f32 {
    let font = font_medium(theme.text.dense);
    let activity = crate::theme::text_width(ui.painter(), "Activity", font);
    let diff = diff_spans(ui, theme, head, counts, theme.colors.text).width();
    activity + diff + theme.space.s10 * 4.0 + theme.space.s2 + SWITCH_PAD * 2.0
}

fn interrupt_width(ui: &Ui, theme: &Theme, mode: Interrupt) -> f32 {
    match mode {
        Interrupt::Hidden => 0.0,
        Interrupt::Icon => CONTROL_HEIGHT,
        Interrupt::Full => {
            let text =
                crate::theme::text_width(ui.painter(), "Stop", font_regular(theme.text.button));
            theme.space.s10 * 2.0 + ICON - 1.0 + theme.space.s6 - 1.0 + text
        }
    }
}

fn back_width(ui: &Ui, theme: &Theme) -> f32 {
    let text = crate::theme::text_width(ui.painter(), "Lead", font_medium(theme.text.button));
    theme.space.s8 + ICON + theme.space.s6 + text + theme.space.s10
}

fn pick_plan(
    ui: &Ui,
    theme: &Theme,
    head: &HeadUi,
    engine_text: &str,
    name_width: f32,
    room: f32,
) -> Plan {
    let painter = ui.painter();
    let dot = crate::kit::StateDot::size(theme);
    let chip = role_chip_width(painter, theme, head.role_word());
    let engine = crate::theme::text_width(painter, engine_text, font_regular(theme.text.dense));
    for plan in PLANS {
        let mut left = back_width(ui, theme) + GAP + dot + theme.space.s6 + 1.0 + name_width;
        if plan.chip {
            left += GAP + chip;
        }
        if plan.engine {
            left += GAP + engine;
        }
        let mut right = switch_width(ui, theme, head, plan.counts);
        if plan.interrupt != Interrupt::Hidden {
            right += GAP + interrupt_width(ui, theme, plan.interrupt);
        }
        if left + GAP + right <= room {
            return plan;
        }
    }
    PLANS[PLANS.len() - 1]
}

fn control(ui: &Ui, rect: Rect, id: String, enabled: bool) -> egui::Response {
    ui.interact(
        rect,
        ui.scope_id().with(id),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    )
}

fn show_header(
    ui: &mut Ui,
    theme: &Theme,
    head: &HeadUi,
    lead: SessionId,
    engines: &[forge_core::ipc::EngineInfo],
    header: Rect,
    out: &mut HeadViewOutput,
) -> Option<HeadTab> {
    let c = theme.colors;
    let hid = head.row.id.0;
    let cy = header.center().y;
    ui.painter().hline(
        header.x_range(),
        header.bottom() - 0.5,
        Stroke::new(1.0, c.border),
    );
    let name = head_display_name(&head.row);
    let name_galley = ui.painter().layout_no_wrap(
        name.clone(),
        font_semibold(theme.text.session_title),
        c.text,
    );
    let engine_text = engine_effort(&head.row, engines);
    let inner = Rect::from_min_max(
        pos2(header.left() + PAD_X, header.top()),
        pos2(header.right() - PAD_X, header.bottom()),
    );
    let plan = pick_plan(
        ui,
        theme,
        head,
        &engine_text,
        name_galley.size().x,
        inner.width(),
    );

    let back_w = back_width(ui, theme);
    let back_rect = Rect::from_center_size(
        pos2(inner.left() + back_w / 2.0, cy),
        vec2(back_w, CONTROL_HEIGHT),
    );
    let back = control(ui, back_rect, format!("head-back-{hid}"), true);
    ui.painter().rect(
        back_rect,
        CornerRadius::same(theme.radii.r8),
        if back.hovered() { c.hover } else { c.surface },
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    BACK.paint(
        ui,
        Rect::from_center_size(
            pos2(back_rect.left() + theme.space.s8 + ICON / 2.0, cy),
            vec2(ICON, ICON),
        ),
        c.text,
    );
    let back_text =
        ui.painter()
            .layout_no_wrap("Lead".to_owned(), font_medium(theme.text.button), c.text);
    ui.painter().galley(
        pos2(
            back_rect.left() + theme.space.s8 + ICON + theme.space.s6,
            cy - back_text.size().y / 2.0,
        ),
        back_text,
        c.text,
    );
    AgentControl::button("lead.back", "Lead").attach(ui, &back);
    if back.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        out.actions.push(HeadsAction::Focus { lead, head: None });
    }

    let mut x = back_rect.right() + GAP;
    let dot = crate::kit::StateDot::size(theme);
    head_dot(head).paint(ui.painter(), pos2(x + dot / 2.0, cy), theme);
    x += dot + theme.space.s6 + 1.0;
    let right_room = {
        let mut right = switch_width(ui, theme, head, plan.counts);
        if plan.interrupt != Interrupt::Hidden {
            right += GAP + interrupt_width(ui, theme, plan.interrupt);
        }
        right
    };
    let name_room = (inner.right() - right_room - GAP - x).max(40.0);
    let galley = if name_galley.size().x <= name_room {
        name_galley
    } else {
        one_line(
            ui.painter(),
            &name,
            font_semibold(theme.text.session_title),
            c.text,
            name_room,
        )
    };
    let name_w = galley.size().x;
    ui.painter()
        .galley(pos2(x, cy - galley.size().y / 2.0), galley, c.text);
    x += name_w;
    if plan.chip {
        x += GAP;
        x += paint_role_chip(
            ui.painter(),
            theme,
            pos2(x, cy),
            head.role_word(),
            c.surface,
        );
    }
    if plan.engine {
        x += GAP;
        let galley =
            ui.painter()
                .layout_no_wrap(engine_text, font_regular(theme.text.dense), c.text_muted);
        ui.painter()
            .galley(pos2(x, cy - galley.size().y / 2.0), galley, c.text_muted);
    }

    let mut right = inner.right();
    if plan.interrupt != Interrupt::Hidden {
        let width = interrupt_width(ui, theme, plan.interrupt);
        let rect = Rect::from_min_size(
            pos2(right - width, cy - CONTROL_HEIGHT / 2.0),
            vec2(width, CONTROL_HEIGHT),
        );
        right = rect.left() - GAP;
        let running = head.row.phase == HeadPhase::Running;
        let response = control(ui, rect, format!("head-stop-{hid}"), running);
        let hot = running && response.hovered();
        ui.painter().rect(
            rect,
            CornerRadius::same(theme.radii.r8),
            if hot { c.hover } else { c.surface },
            Stroke::new(1.0, c.border),
            StrokeKind::Inside,
        );
        let ink = if running { c.text } else { c.text_disabled };
        let icon_left = if plan.interrupt == Interrupt::Full {
            rect.left() + theme.space.s10 - 1.0
        } else {
            rect.center().x - (ICON - 1.0) / 2.0
        };
        PAUSE.paint(
            ui,
            Rect::from_center_size(
                pos2(icon_left + (ICON - 1.0) / 2.0, cy),
                vec2(ICON - 1.0, ICON - 1.0),
            ),
            ink,
        );
        if plan.interrupt == Interrupt::Full {
            let text = ui.painter().layout_no_wrap(
                "Stop".to_owned(),
                font_regular(theme.text.button),
                ink,
            );
            ui.painter().galley(
                pos2(
                    icon_left + ICON - 1.0 + theme.space.s6 - 1.0,
                    cy - text.size().y / 2.0,
                ),
                text,
                ink,
            );
        }
        let mut mark = AgentControl::button(format!("head.stop:{hid}"), "Stop");
        if !running {
            mark = mark.disabled("the head is not running");
        }
        mark.attach(ui, &response);
        let response = if running {
            response.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            response.on_hover_text("the head is not running")
        };
        if response.clicked() {
            out.actions.push(HeadsAction::Interrupt {
                lead,
                head: head.row.id,
            });
        }
    }

    let total = switch_width(ui, theme, head, plan.counts);
    let track = Rect::from_min_size(
        pos2(right - total, cy - (SWITCH_ITEM + SWITCH_PAD * 2.0) / 2.0),
        vec2(total, SWITCH_ITEM + SWITCH_PAD * 2.0),
    );
    ui.painter()
        .rect_filled(track, CornerRadius::same(theme.radii.r9), c.bg);
    let font = font_medium(theme.text.dense);
    let activity_w =
        crate::theme::text_width(ui.painter(), "Activity", font.clone()) + theme.space.s10 * 2.0;
    let activity_rect = Rect::from_min_size(
        pos2(track.left() + SWITCH_PAD, track.top() + SWITCH_PAD),
        vec2(activity_w, SWITCH_ITEM),
    );
    let diff_rect = Rect::from_min_max(
        pos2(activity_rect.right() + theme.space.s2, activity_rect.top()),
        pos2(track.right() - SWITCH_PAD, activity_rect.bottom()),
    );
    let mut picked = None;
    for (tab, rect, id, label) in [
        (HeadTab::Activity, activity_rect, "activity", "Activity"),
        (HeadTab::Diff, diff_rect, "diff", "Diff"),
    ] {
        let on = head.tab == tab;
        let response = control(ui, rect, format!("head-tab-{id}-{hid}"), true);
        if on {
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(theme.radii.r7),
                theme.segment_fill(c.bg),
            );
        } else if response.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.hover);
        }
        let ink = if on { c.text } else { c.text_muted };
        if tab == HeadTab::Activity {
            let galley = ui
                .painter()
                .layout_no_wrap(label.to_owned(), font.clone(), ink);
            ui.painter()
                .galley(rect.center() - galley.size() / 2.0, galley, ink);
        } else {
            let spans = diff_spans(ui, theme, head, plan.counts, ink);
            let left = rect.center().x - spans.width() / 2.0;
            spans.paint(ui, left, rect.center().y);
        }
        AgentControl::tab(format!("head.tab.{id}:{hid}"), label)
            .selected(on)
            .attach(ui, &response);
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() && !on {
            picked = Some(tab);
        }
    }
    picked
}

fn show_now_row(
    ui: &mut Ui,
    theme: &Theme,
    head: &HeadUi,
    lead: SessionId,
    now: i64,
    row: Rect,
    out: &mut HeadViewOutput,
) {
    let c = theme.colors;
    let hid = head.row.id.0;
    let cy = row.center().y;
    let mut right = row.right() - NOW_PAD_X;
    let info = if head.row.phase == HeadPhase::Running && head.row.created_ms > 0 {
        format!("own worktree · running {}", age_label(head.age_ms(now)))
    } else {
        "own worktree".to_owned()
    };
    let label_left = row.left() + NOW_PAD_X;
    let now_label = ui.painter().layout_no_wrap(
        "Now".to_owned(),
        font_regular(theme.text.button),
        c.text_muted,
    );
    let text_left = label_left + now_label.size().x + theme.space.s8;
    ui.painter().galley(
        pos2(label_left, cy - now_label.size().y / 2.0),
        now_label,
        c.text_muted,
    );
    let min_text = 80.0;
    let info_galley =
        ui.painter()
            .layout_no_wrap(info, font_regular(theme.text.small), c.text_muted);
    if right - info_galley.size().x - GAP >= text_left + min_text {
        let width = info_galley.size().x;
        ui.painter().galley(
            pos2(right - width, cy - info_galley.size().y / 2.0),
            info_galley,
            c.text_muted,
        );
        right -= width + GAP;
    }
    let off = open_off_reason(head);
    let open_text = ui.painter().layout_no_wrap(
        "Open folder".to_owned(),
        font_regular(theme.text.small),
        if off.is_some() {
            c.text_disabled
        } else {
            c.text_2
        },
    );
    let open_w = open_text.size().x + theme.space.s8 * 2.0 + theme.space.s6 + ICON - 2.0;
    if right - open_w >= text_left + min_text {
        let rect = Rect::from_min_size(pos2(right - open_w, cy - 12.0), vec2(open_w, 24.0));
        let response = control(ui, rect, format!("head-open-{hid}"), off.is_none());
        if off.is_none() && response.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.hover);
        }
        let ink = if off.is_some() {
            c.text_disabled
        } else {
            c.text_2
        };
        OPEN_EXTERNAL.paint(
            ui,
            Rect::from_center_size(
                pos2(rect.left() + theme.space.s8 + (ICON - 2.0) / 2.0, cy),
                vec2(ICON - 2.0, ICON - 2.0),
            ),
            ink,
        );
        ui.painter().galley(
            pos2(
                rect.left() + theme.space.s8 + ICON - 2.0 + theme.space.s6,
                cy - open_text.size().y / 2.0,
            ),
            open_text,
            ink,
        );
        let mut mark = AgentControl::button(format!("head.open:{hid}"), "Open folder").protected();
        if let Some(reason) = off {
            mark = mark.disabled(reason);
        }
        mark.attach(ui, &response);
        let response = match off {
            Some(reason) => response.on_hover_text(reason),
            None => response
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Opens the head's folder in your file manager"),
        };
        if response.clicked() {
            out.actions.push(HeadsAction::Open {
                lead,
                head: head.row.id,
            });
        }
        right -= open_w + GAP;
    }
    let (text, ink) = match head.row.phase {
        HeadPhase::Running => (
            head.row
                .now
                .clone()
                .unwrap_or_else(|| "starting".to_owned()),
            c.text,
        ),
        phase => (
            state_sentence(phase).unwrap_or_default().to_owned(),
            if phase == HeadPhase::Escaped {
                c.error
            } else {
                c.text_muted
            },
        ),
    };
    let room = (right - text_left).max(0.0);
    let galley = one_line(
        ui.painter(),
        &text,
        font_medium(theme.text.button),
        ink,
        room,
    );
    let elided = galley.elided;
    let rect = Rect::from_min_size(pos2(text_left, cy - galley.size().y / 2.0), galley.size());
    ui.painter().galley(rect.min, galley, ink);
    if elided {
        ui.interact(rect, ui.scope_id().with(("head-now", hid)), Sense::hover())
            .on_hover_text(text);
    }
}

fn centred_note(ui: &Ui, theme: &Theme, rect: Rect, text: &str) {
    let c = theme.colors;
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        font_regular(theme.text.dense),
        c.text_muted,
    );
}

pub(crate) fn head_transcript(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut AgentState,
    session: SessionId,
    body: Rect,
) -> Option<RevealRequest> {
    let mut reveal = None;
    let mut body_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(body)
            .layout(Layout::top_down(Align::LEFT))
            .ui_stack_info(crate::kit::stack_fill(theme.colors.panel)),
    );
    body_ui.set_clip_rect(body.intersect(ui.clip_rect()));
    let project_root = state.project.as_ref().map(|project| project.root.clone());
    let session_ui = state.ui_for(session);
    session_ui.model.set_project_root(project_root.as_deref());
    if session_ui.model.blocks().is_empty() {
        let note = if session_ui.transcript_load == TranscriptLoad::Loaded {
            "This head has not written anything yet."
        } else {
            "Loading the stream…"
        };
        centred_note(ui, theme, body, note);
    } else {
        let shown = show_transcript(
            &mut body_ui,
            &mut session_ui.model,
            &mut session_ui.list,
            theme,
        );
        for action in shown.actions {
            match action {
                TranscriptAction::OpenFile { path, line } => {
                    reveal = Some(RevealRequest { path, line });
                }
                TranscriptAction::Lesson(call) => state.lesson_calls.push(call),
                TranscriptAction::TurnOnSkills(gaps) => state.skill_calls.asks.push(gaps),
                _ => {}
            }
        }
    }
    reveal
}

pub(crate) fn head_message(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut AgentState,
    session: SessionId,
    input: &HeadComposer<'_>,
    (area, composer_rect): (Rect, Rect),
) -> HeadComposerOutput {
    let mut composer_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(composer_rect)
            .layout(Layout::top_down(Align::LEFT)),
    );
    let sent = show_head_composer(&mut composer_ui, theme, state.ui_for(session), input);
    crate::composer::place::cover(ui.ctx(), composer_ui.min_rect());
    crate::composer::place::record(
        ui.ctx(),
        "head",
        area,
        Some(Rect::from_min_max(
            pos2(
                composer_rect.left() + crate::composer::head::SIDE_MARGIN,
                composer_rect.top() + crate::composer::head::TOP_MARGIN,
            ),
            pos2(
                composer_rect.right() - crate::composer::head::SIDE_MARGIN,
                composer_rect.bottom() - crate::composer::head::BOTTOM_MARGIN,
            ),
        )),
    );
    sent
}

pub fn show_head_view(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut AgentState,
    lead: SessionId,
    head_id: HeadId,
) -> HeadViewOutput {
    let mut out = HeadViewOutput::default();
    let area = ui.max_rect();
    let Some(head) = state
        .heads
        .get(&lead)
        .and_then(|model| model.head(head_id))
        .cloned()
    else {
        out.actions.push(HeadsAction::Focus { lead, head: None });
        return out;
    };
    let now = forge_core::now_ms();
    if head.row.phase == HeadPhase::Running {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(20));
    }

    let header = Rect::from_min_size(area.min, vec2(area.width(), HEADER_HEIGHT));
    let picked = show_header(ui, theme, &head, lead, &state.engines, header, &mut out);

    let now_height = row_height(theme, theme.text.button) + NOW_PAD_Y * 2.0;
    let now_row = Rect::from_min_size(
        pos2(area.left(), header.bottom()),
        vec2(area.width(), now_height),
    );
    show_now_row(ui, theme, &head, lead, now, now_row, &mut out);

    let session = head.row.session;
    let composer_h = composer_height(theme, state.ui_for(session));
    let composer_rect = Rect::from_min_max(
        pos2(
            area.left(),
            (area.bottom() - composer_h).max(now_row.bottom()),
        ),
        area.max,
    );
    let body = Rect::from_min_max(
        pos2(area.left(), now_row.bottom()),
        pos2(area.right(), composer_rect.top()),
    );

    let mut want_diff = false;
    if head.tab == HeadTab::Activity {
        out.reveal = head_transcript(ui, theme, state, session, body);
    } else {
        let mut diff_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(body)
                .layout(Layout::top_down(Align::LEFT)),
        );
        diff_ui.set_clip_rect(body.intersect(ui.clip_rect()));
        diff_ui.add_space(theme.space.s8);
        match state.diff_view.as_mut() {
            Some(view) if view.head() == head_id => {
                show_diff_body(&mut diff_ui, theme, view, false);
            }
            _ => {
                let note = head.empty_diff_note().unwrap_or(if head.diff_asked {
                    "Loading the diff…"
                } else {
                    "Reading the diff…"
                });
                centred_note(ui, theme, body, note);
            }
        }
        want_diff = !head.diff_asked;
    }

    let choices: Vec<TargetChoice> = std::iter::once(TargetChoice {
        target: ComposerTarget::Lead,
        label: "Lead".to_owned(),
    })
    .chain(
        state
            .heads
            .get(&lead)
            .into_iter()
            .flat_map(|model| model.rows())
            .filter(|other| other.is_open() || other.row.id == head_id)
            .map(|other| TargetChoice {
                target: ComposerTarget::Head(other.row.id),
                label: head_display_name(&other.row),
            }),
    )
    .collect();
    let error = state
        .session_ui
        .get(&lead)
        .and_then(|lead_ui| lead_ui.head_error.clone());
    let name = head_display_name(&head.row);
    let off = (!head.is_open() || head.row.merged).then_some("the head is closed");
    let sent = head_message(
        ui,
        theme,
        state,
        session,
        &HeadComposer {
            lead,
            head: head_id,
            name: &name,
            choices: &choices,
            off,
            error: error.as_deref(),
            engine: None,
        },
        (area, composer_rect),
    );
    if let Some(message) = sent.send {
        out.actions.push(HeadsAction::Send {
            lead,
            head: head_id,
            message,
        });
    }
    if let Some(target) = sent.retarget {
        let draft = std::mem::take(&mut state.ui_for(session).draft);
        let (destination, focus) = match target {
            ComposerTarget::Lead => (lead, None),
            ComposerTarget::Head(other) => {
                let dest = state
                    .heads
                    .get(&lead)
                    .and_then(|model| model.head(other))
                    .map_or(session, |other| other.row.session);
                (dest, Some(other))
            }
        };
        let dest_ui = state.ui_for(destination);
        if dest_ui.draft.is_empty() {
            dest_ui.draft = draft;
        } else if !draft.is_empty() {
            dest_ui.draft.push('\n');
            dest_ui.draft.push_str(&draft);
        }
        out.actions.push(HeadsAction::Focus { lead, head: focus });
    }

    if picked == Some(HeadTab::Diff) {
        want_diff = true;
    }
    let mut asked = false;
    if want_diff {
        out.actions.push(HeadsAction::Diff {
            lead,
            head: head_id,
        });
        asked = true;
    }
    if (picked.is_some() || asked)
        && let Some(entry) = state
            .heads
            .get_mut(&lead)
            .and_then(|model| model.head_mut(head_id))
    {
        if let Some(tab) = picked {
            entry.tab = tab;
            entry.diff_asked = false;
        }
        if asked {
            entry.diff_asked = true;
        }
    }
    out
}
