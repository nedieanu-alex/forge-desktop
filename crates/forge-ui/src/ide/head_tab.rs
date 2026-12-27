use egui::text::LayoutJob;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Layout, Rect, ScrollArea, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};

use forge_core::SessionId;
use forge_core::hydra::{HeadId, HeadPhase, HeadRow};

use crate::agent::state::{AgentState, RevealRequest};
use crate::artifacts::ago_label;
use crate::composer::agent_picker::{agent_short_name, model_name};
use crate::composer::head::{HeadComposer, composer_height};
use crate::drive::AgentControl;
use crate::drive::mark::{agent_list, scroll_bars};
use crate::elide::one_line;
use crate::head_view::{head_message, head_transcript};
use crate::heads::diff_view::show_diff_body;
use crate::heads::model::{NO_CHANGES_NOTE, age_label, head_display_name};
use crate::icons::{FILES, Icon, MERGE};
use crate::ide::agent_id::fnv_hex;
use crate::ide::head_page::{HEAD_GONE, PageTab};
use crate::kit::{Seg, StateDot};
use crate::team_panel::{HeadsAction, engine_effort, paint_role_chip, role_chip_width};
use crate::theme::{Theme, font_regular, font_semibold, text_width};

pub const MERGE_LABEL: &str = "Merge into lead";
const READ_ONLY_NOTE: &str = "This head only reads. It changes no files.";
const UNCOMMITTED_NOTE: &str = "Nothing is committed yet. Its files show here when the turn ends.";
const MERGE_ICON: f32 = 15.0;
const INFO_LABEL: f32 = 110.0;

#[derive(Clone, Debug, Default)]
pub struct HeadPageOutput {
    pub actions: Vec<HeadsAction>,
    pub reveal: Option<RevealRequest>,
}

struct Facts {
    lead: SessionId,
    id: HeadId,
    row: HeadRow,
    /// What to call the head's agent.
    role: String,
    present: bool,
    dot: StateDot,
    engine: String,
}

impl Facts {
    fn of(state: &AgentState, id: HeadId) -> Option<Facts> {
        let page = state.head_pages.get(&id)?;
        let lead = page.lead;
        let live = state.heads.get(&lead).and_then(|model| model.head(id));
        let row = live
            .map(|head| head.row.clone())
            .or_else(|| page.last.clone())?;
        let role = live.map_or_else(|| row.role.as_str(), crate::heads::model::HeadUi::role_word);
        Some(Facts {
            lead,
            id,
            role: role.to_owned(),
            present: live.is_some(),
            dot: live.map_or(StateDot::Idle, crate::team_panel::head_dot),
            engine: engine_effort(&row, &state.engines),
            row,
        })
    }

    fn running(&self) -> bool {
        self.present && !self.row.merged && self.row.phase == HeadPhase::Running
    }

    fn state_text(&self, theme: &Theme, now: i64) -> (String, Color32) {
        let c = theme.colors;
        if !self.present {
            return ("removed".to_owned(), c.warn);
        }
        if self.row.merged {
            return ("merged".to_owned(), c.text_muted);
        }
        match self.row.phase {
            HeadPhase::Running if self.row.created_ms > 0 => (
                format!("running {}", age_label((now - self.row.created_ms).max(0))),
                c.ok,
            ),
            HeadPhase::Running => ("running".to_owned(), c.ok),
            HeadPhase::Paused => ("waiting".to_owned(), c.warn),
            HeadPhase::Done => ("done".to_owned(), c.text_muted),
            HeadPhase::Failed => ("failed".to_owned(), c.error),
            HeadPhase::Escaped => ("escaped".to_owned(), c.error),
            HeadPhase::Closed => ("closed".to_owned(), c.text_muted),
        }
    }

    fn no_changes(&self) -> &'static str {
        if self.running() && self.row.files > 0 {
            UNCOMMITTED_NOTE
        } else {
            NO_CHANGES_NOTE
        }
    }

    fn note(&self) -> Option<&'static str> {
        if !self.present {
            return Some(
                "This head was removed. What it wrote stays here until you close the tab.",
            );
        }
        if self.row.merged {
            return Some("This head is merged. Its changes are in your checkout.");
        }
        match self.row.phase {
            HeadPhase::Running => None,
            HeadPhase::Done => Some("Done. Nothing is running."),
            phase => crate::team_panel::state_sentence(phase),
        }
    }

    fn send_off(&self) -> Option<&'static str> {
        if !self.present {
            Some("This head was removed, so it cannot get messages.")
        } else if self.row.merged {
            Some("This head is merged, so it cannot get messages.")
        } else if self.row.phase == HeadPhase::Closed {
            Some("This head is closed, so it cannot get messages.")
        } else if self.row.phase == HeadPhase::Escaped {
            Some("This head left its folder, so it cannot be resumed.")
        } else {
            None
        }
    }
}

pub fn merge_off(state: &AgentState, lead: SessionId, head: HeadId) -> Option<&'static str> {
    let page = state.head_pages.get(&head);
    let Some(entry) = state.heads.get(&lead).and_then(|model| model.head(head)) else {
        return Some("This head was removed.");
    };
    let row = &entry.row;
    if page.is_some_and(|page| page.merge_command.is_some()) {
        Some("Merging now.")
    } else if row.merged {
        Some("This head is already merged.")
    } else if row.phase == HeadPhase::Closed {
        Some("This head is closed.")
    } else if row.branch.is_none() {
        Some("This head only reads, so there is nothing to merge.")
    } else if row.phase == HeadPhase::Running {
        Some("The head is still running. Merge when it stops.")
    } else if row.phase == HeadPhase::Escaped {
        Some("This head wrote outside its folder, so it cannot be merged.")
    } else if state
        .session_ui
        .get(&lead)
        .is_some_and(|ui| ui.running_turn.is_some())
    {
        Some("The lead is working. Merge when its turn ends.")
    } else if page.is_some_and(|page| page.empty) {
        Some("This head has no changes to merge.")
    } else {
        None
    }
}

pub fn show_head_page(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut AgentState,
    id: HeadId,
) -> HeadPageOutput {
    let mut out = HeadPageOutput::default();
    let area = ui.available_rect_before_wrap();
    let Some(facts) = Facts::of(state, id) else {
        centred_note(ui, theme, area, HEAD_GONE);
        return out;
    };
    if facts.running() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(20));
    }
    let header_bottom = header(ui, theme, state, &facts, area, &mut out);
    let top = note_line(ui, theme, state, &facts, area, header_bottom);
    let body = Rect::from_min_max(pos2(area.left(), top), area.max);
    let on = state
        .head_pages
        .get(&id)
        .map_or(PageTab::Conversation, |page| page.tab);
    match on {
        PageTab::Conversation => conversation(ui, theme, state, &facts, area, body, &mut out),
        PageTab::Changes => changes(ui, theme, state, &facts, body),
        PageTab::Files => files(ui, theme, state, &facts, body),
        PageTab::Info => info(ui, theme, state, &facts, body),
    }
    out
}

#[derive(Clone, Copy)]
struct Fit {
    engine: bool,
    chip: bool,
    merge_text: bool,
}

const FITS: [Fit; 4] = [
    Fit {
        engine: true,
        chip: true,
        merge_text: true,
    },
    Fit {
        engine: false,
        chip: true,
        merge_text: true,
    },
    Fit {
        engine: false,
        chip: false,
        merge_text: true,
    },
    Fit {
        engine: false,
        chip: false,
        merge_text: false,
    },
];

struct HeadButton<'a> {
    id: String,
    label: &'a str,
    text: Option<&'a str>,
    icon: Option<Icon>,
    off: Option<&'a str>,
    protected: bool,
}

impl HeadButton<'_> {
    fn width(&self, ui: &Ui, theme: &Theme) -> f32 {
        let text = self.text.map_or(0.0, |text| {
            text_width(ui.painter(), text, font_regular(theme.text.button))
        });
        match (self.icon, self.text) {
            (Some(_), Some(_)) => theme.space.s12 * 2.0 + MERGE_ICON + theme.space.s6 + text,
            (Some(_), None) => theme.sizes.button,
            _ => theme.space.s12 * 2.0 + text,
        }
    }

    fn show(self, ui: &mut Ui, theme: &Theme, rect: Rect) -> bool {
        let c = theme.colors;
        let enabled = self.off.is_none();
        let response = ui.interact(
            rect,
            ui.scope_id().with(self.id.as_str()),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        ui.painter().rect(
            rect,
            CornerRadius::same(theme.radii.r8),
            if enabled && response.hovered() {
                c.hover
            } else {
                c.surface
            },
            Stroke::new(1.0, c.border),
            StrokeKind::Inside,
        );
        let ink = if enabled { c.text } else { c.text_disabled };
        let mut x = rect.left() + theme.space.s12;
        if let Some(icon) = self.icon {
            let left = if self.text.is_some() {
                x
            } else {
                rect.center().x - MERGE_ICON / 2.0
            };
            icon.paint(
                ui,
                Rect::from_min_size(
                    pos2(left, rect.center().y - MERGE_ICON / 2.0),
                    vec2(MERGE_ICON, MERGE_ICON),
                ),
                ink,
            );
            x += MERGE_ICON + theme.space.s6;
        }
        if let Some(text) = self.text {
            ui.painter().text(
                pos2(x, rect.center().y),
                Align2::LEFT_CENTER,
                text,
                font_regular(theme.text.button),
                ink,
            );
        }
        let mut control = AgentControl::button(self.id.clone(), self.label);
        if let Some(reason) = self.off {
            control = control.disabled(reason);
        }
        if self.protected {
            control = control.protected();
        }
        control.attach(ui, &response);
        let response = match self.off {
            Some(reason) => response.on_hover_text(reason),
            None => {
                let response = response.on_hover_cursor(CursorIcon::PointingHand);
                if self.text.is_none() {
                    response.on_hover_text(self.label)
                } else {
                    response
                }
            }
        };
        response.clicked()
    }
}

fn header(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut AgentState,
    facts: &Facts,
    area: Rect,
    out: &mut HeadPageOutput,
) -> f32 {
    let c = theme.colors;
    let hid = facts.id.0;
    let pad = theme.space.s18.min(area.width() * 0.04).max(theme.space.s8);
    let left = area.left() + pad;
    let right = area.right() - pad;
    let row_h = theme.sizes.button;
    let cy = area.top() + theme.space.s12 + row_h / 2.0;
    let name = head_display_name(&facts.row);
    let role = facts.role.as_str();
    let (word, word_ink) = facts.state_text(theme, forge_core::now_ms());
    let name_font = font_semibold(theme.text.session_title);
    let dense = font_regular(theme.text.dense);
    let gap = theme.space.s8;
    let dot = StateDot::size(theme);
    let merge_reason = merge_off(state, facts.lead, facts.id);
    let button = |with_text: bool| HeadButton {
        id: format!("head.merge:{hid}"),
        label: MERGE_LABEL,
        text: with_text.then_some(MERGE_LABEL),
        icon: Some(MERGE),
        off: merge_reason,
        protected: true,
    };
    let stop = facts.running().then(|| HeadButton {
        id: format!("head.stop:{hid}"),
        label: "Stop",
        text: Some("Stop"),
        icon: None,
        off: None,
        protected: false,
    });
    let stop_w = stop.as_ref().map_or(0.0, |b| b.width(ui, theme));
    let width_of = |ui: &Ui, text: &str, font: FontId| text_width(ui.painter(), text, font);
    let name_w = width_of(ui, &name, name_font.clone());
    let engine_w =
        width_of(ui, &facts.engine, dense.clone()) + gap + width_of(ui, "·", dense.clone());
    let word_w = width_of(ui, &word, dense.clone());
    let chip_w = role_chip_width(ui.painter(), theme, role);
    let fit = FITS
        .into_iter()
        .find(|fit| {
            let mut need = dot + gap + name_w + gap + word_w;
            if fit.chip {
                need += gap + chip_w;
            }
            if fit.engine {
                need += gap + engine_w;
            }
            need += theme.space.s12 + button(fit.merge_text).width(ui, theme);
            if stop_w > 0.0 {
                need += stop_w + gap;
            }
            need <= right - left
        })
        .unwrap_or(FITS[FITS.len() - 1]);

    let merge = button(fit.merge_text);
    let merge_w = merge.width(ui, theme);
    let merge_rect = Rect::from_min_size(
        pos2(right - merge_w, cy - row_h / 2.0),
        vec2(merge_w, row_h),
    );
    if merge.show(ui, theme, merge_rect) {
        out.actions.push(HeadsAction::Merge {
            lead: facts.lead,
            head: facts.id,
        });
    }
    let mut edge = merge_rect.left() - gap;
    if let Some(stop) = stop {
        let rect = Rect::from_min_size(pos2(edge - stop_w, cy - row_h / 2.0), vec2(stop_w, row_h));
        if stop.show(ui, theme, rect) {
            out.actions.push(HeadsAction::Interrupt {
                lead: facts.lead,
                head: facts.id,
            });
        }
        edge = rect.left() - gap;
    }

    facts
        .dot
        .paint(ui.painter(), pos2(left + dot / 2.0, cy), theme);
    let mut x = left + dot + gap;
    let paint = |ui: &Ui, x: &mut f32, text: &str, font: FontId, ink: Color32| {
        let galley = one_line(ui.painter(), text, font, ink, (edge - *x).max(0.0));
        let width = galley.size().x;
        ui.painter()
            .galley(pos2(*x, cy - galley.size().y / 2.0), galley, ink);
        *x += width + gap;
    };
    paint(ui, &mut x, &name, name_font, c.text);
    if fit.chip {
        x += paint_role_chip(ui.painter(), theme, pos2(x, cy), role, c.surface) + gap;
    }
    if fit.engine {
        paint(ui, &mut x, &facts.engine, dense.clone(), c.text_muted);
        paint(ui, &mut x, "·", dense.clone(), c.text_muted);
    }
    paint(ui, &mut x, &word, dense, word_ink);
    let title = Rect::from_min_max(
        pos2(left, cy - row_h / 2.0),
        pos2(x.min(edge).max(left), cy + row_h / 2.0),
    );
    let response = ui.interact(
        title,
        ui.scope_id().with(("head-title", hid)),
        Sense::hover(),
    );
    let label = format!("{name}, {role}, {}, {word}", facts.engine);
    AgentControl::info(format!("head.title:{hid}"), label.clone()).attach(ui, &response);
    if !fit.engine || !fit.chip {
        response.on_hover_text(label);
    }

    let seg_top = cy + row_h / 2.0 + theme.space.s10;
    let bottom = pages(ui, theme, state, facts, seg_top, (left, right)) + theme.space.s10;
    ui.painter()
        .hline(area.x_range(), bottom, Stroke::new(1.0, c.border));
    bottom + 1.0
}

fn totals(state: &AgentState, facts: &Facts) -> (u32, u32) {
    state
        .head_pages
        .get(&facts.id)
        .and_then(|page| page.view.as_ref())
        .map_or((facts.row.added, facts.row.removed), |view| {
            view.files().iter().fold((0, 0), |(added, removed), file| {
                (added + file.added, removed + file.removed)
            })
        })
}

fn file_count(state: &AgentState, facts: &Facts) -> usize {
    let page = state.head_pages.get(&facts.id);
    if page.is_some_and(|page| page.empty) {
        return 0;
    }
    page.and_then(|page| page.view.as_ref())
        .map_or(facts.row.files as usize, |view| view.files().len())
}

fn pages(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut AgentState,
    facts: &Facts,
    top: f32,
    (left, right): (f32, f32),
) -> f32 {
    let c = theme.colors;
    let hid = facts.id.0;
    let files = file_count(state, facts);
    let changes = if files > 0 {
        format!("Changes · {files}")
    } else {
        "Changes".to_owned()
    };
    let ids = [
        format!("activity:{hid}"),
        format!("diff:{hid}"),
        format!("files:{hid}"),
        format!("info:{hid}"),
    ];
    let items = [
        (ids[0].as_str(), "Conversation"),
        (ids[1].as_str(), changes.as_str()),
        (ids[2].as_str(), "Files"),
        (ids[3].as_str(), "Info"),
    ];
    let order = [
        PageTab::Conversation,
        PageTab::Changes,
        PageTab::Files,
        PageTab::Info,
    ];
    let on = state
        .head_pages
        .get(&facts.id)
        .map_or(PageTab::Conversation, |page| page.tab);
    let selected = order.iter().position(|tab| *tab == on);
    let height = theme.sizes.seg_item + theme.sizes.seg_pad * 2.0;
    let mut seg = Seg::new("head.tab", &items, selected).on_panel();
    if seg.natural_width(ui, theme) > right - left {
        seg = seg.pad(theme.space.s6);
    }
    let seg_w = seg.natural_width(ui, theme);
    let mut row = ui.new_child(
        UiBuilder::new()
            .id_salt(("head-pages", hid))
            .max_rect(Rect::from_min_max(
                pos2(left, top),
                pos2(right.max(left + seg_w), top + height),
            ))
            .layout(Layout::left_to_right(Align::Center)),
    );
    if let Some(picked) = seg.show(&mut row, theme)
        && let Some(page) = state.head_pages.get_mut(&facts.id)
    {
        page.tab = order[picked];
        page.want_working = page.tab == PageTab::Changes;
    }
    let (added, removed) = totals(state, facts);
    if added > 0 || removed > 0 {
        let font = FontId::monospace(theme.text.chip);
        let plus = ui
            .painter()
            .layout_no_wrap(format!("+{added}"), font.clone(), c.ok);
        let minus = ui
            .painter()
            .layout_no_wrap(format!("−{removed}"), font, c.error);
        let width = plus.size().x + theme.space.s6 + minus.size().x;
        if left + seg_w + theme.space.s8 + width <= right {
            let y = top + height / 2.0 - plus.size().y / 2.0;
            let x = right - width;
            let plus_w = plus.size().x;
            ui.painter().galley(pos2(x, y), plus, c.ok);
            ui.painter()
                .galley(pos2(x + plus_w + theme.space.s6, y), minus, c.error);
        }
    }
    top + height
}

fn note_line(
    ui: &mut Ui,
    theme: &Theme,
    state: &AgentState,
    facts: &Facts,
    area: Rect,
    top: f32,
) -> f32 {
    let c = theme.colors;
    let merge = state
        .head_pages
        .get(&facts.id)
        .and_then(|page| page.merge_note.as_ref());
    let (text, ink) = match (merge, facts.note()) {
        (Some(note), _) => (
            note.text.as_str(),
            if note.failed { c.error } else { c.text_2 },
        ),
        (None, Some(text)) => (
            text,
            match facts.row.phase {
                HeadPhase::Failed | HeadPhase::Escaped => c.error,
                _ => c.text_muted,
            },
        ),
        (None, None) => return top,
    };
    let pad = theme.space.s18.min(area.width() * 0.04).max(theme.space.s8);
    let galley = wrapped(ui, text, ink, theme.text.dense, area.width() - pad * 2.0, 3);
    let height = galley.size().y + theme.space.s8 * 2.0;
    let rect = Rect::from_min_size(pos2(area.left(), top), vec2(area.width(), height));
    let elided = galley.elided;
    ui.painter()
        .galley(pos2(area.left() + pad, top + theme.space.s8), galley, ink);
    let response = ui.interact(
        rect,
        ui.scope_id().with(("head-note", facts.id.0)),
        Sense::hover(),
    );
    AgentControl::info(format!("head.note:{}", facts.id.0), text).attach(ui, &response);
    if elided {
        response.on_hover_text(text);
    }
    ui.painter()
        .hline(area.x_range(), rect.bottom(), Stroke::new(1.0, c.border));
    rect.bottom() + 1.0
}

fn conversation(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut AgentState,
    facts: &Facts,
    area: Rect,
    body: Rect,
    out: &mut HeadPageOutput,
) {
    let session = facts.row.session;
    let composer_h = composer_height(theme, state.ui_for(session));
    let composer_rect = Rect::from_min_max(
        pos2(body.left(), (body.bottom() - composer_h).max(body.top())),
        body.max,
    );
    let transcript = Rect::from_min_max(body.min, pos2(body.right(), composer_rect.top()));
    if transcript.height() > 1.0 {
        out.reveal = head_transcript(ui, theme, state, session, transcript);
    }
    let name = head_display_name(&facts.row);
    let error = state
        .session_ui
        .get(&facts.lead)
        .and_then(|lead| lead.head_error.clone());
    let sent = head_message(
        ui,
        theme,
        state,
        session,
        &HeadComposer {
            lead: facts.lead,
            head: facts.id,
            name: &name,
            choices: &[],
            off: facts.send_off(),
            error: error.as_deref(),
            engine: Some(&facts.engine),
        },
        (area, composer_rect),
    );
    if let Some(message) = sent.send {
        out.actions.push(HeadsAction::Send {
            lead: facts.lead,
            head: facts.id,
            message,
        });
    }
}

fn wrapped(
    ui: &Ui,
    text: &str,
    ink: Color32,
    size: f32,
    width: f32,
    rows: usize,
) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::simple(text.to_owned(), font_regular(size), ink, width.max(1.0));
    job.wrap.max_rows = rows;
    ui.painter().layout_job(job)
}

fn centred_note(ui: &Ui, theme: &Theme, rect: Rect, text: &str) {
    let c = theme.colors;
    let width = rect.width() - theme.space.s22 * 2.0;
    let galley = wrapped(ui, text, c.text_muted, theme.text.dense, width, 4);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, c.text_muted);
}

fn changes(ui: &mut Ui, theme: &Theme, state: &mut AgentState, facts: &Facts, body: Rect) {
    let Some(page) = state.head_pages.get_mut(&facts.id) else {
        return;
    };
    if page.error.is_none()
        && let Some(view) = page.view.as_mut()
    {
        let mut inner = ui.new_child(
            UiBuilder::new()
                .max_rect(body)
                .layout(Layout::top_down(Align::LEFT)),
        );
        inner.shrink_clip_rect(body);
        inner.add_space(theme.space.s8);
        page.open_folder |= show_diff_body(&mut inner, theme, view, true);
        return;
    }
    let c = theme.colors;
    let waiting = if !facts.present {
        HEAD_GONE
    } else if facts.row.branch.is_none() {
        READ_ONLY_NOTE
    } else if page.empty {
        facts.no_changes()
    } else {
        "Loading diff…"
    };
    match &page.error {
        Some(error) => {
            ui.painter().text(
                body.center(),
                Align2::CENTER_CENTER,
                error,
                font_regular(theme.text.small),
                c.error,
            );
        }
        None => centred_note(ui, theme, body, waiting),
    }
}

fn files(ui: &mut Ui, theme: &Theme, state: &mut AgentState, facts: &Facts, body: Rect) {
    let c = theme.colors;
    let hid = facts.id.0;
    let Some(page) = state.head_pages.get_mut(&facts.id) else {
        return;
    };
    let Some(view) = page.view.as_mut() else {
        let text = if let Some(error) = &page.error {
            error.as_str()
        } else if facts.row.branch.is_none() {
            READ_ONLY_NOTE
        } else if page.empty {
            facts.no_changes()
        } else if facts.present {
            "Loading the files…"
        } else {
            HEAD_GONE
        };
        centred_note(ui, theme, body, text);
        return;
    };
    let mut list = ui.new_child(
        UiBuilder::new()
            .id_salt(("head-files", hid))
            .max_rect(body.shrink2(vec2(theme.space.s10, theme.space.s8)))
            .layout(Layout::top_down(Align::LEFT)),
    );
    list.shrink_clip_rect(body);
    list.spacing_mut().item_spacing.y = theme.space.s2;
    let total = view.files().len();
    let row_h = theme.sizes.row;
    let mut picked = None;
    let area = ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(&mut list, row_h, total, |ui, range| {
            agent_list(
                ui,
                ui.unique_id(),
                total,
                range.start + 1,
                range.end.min(total),
            );
            for index in range {
                let file = &view.files()[index];
                let (row, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
                if response.hovered() {
                    ui.painter()
                        .rect_filled(row, CornerRadius::same(theme.radii.r7), c.hover);
                }
                let side = theme.sizes.icon_inline;
                FILES.paint(
                    ui,
                    Rect::from_center_size(
                        pos2(row.left() + theme.space.s8 + side / 2.0, row.center().y),
                        vec2(side, side),
                    ),
                    c.text_muted,
                );
                let font = FontId::monospace(theme.text.chip);
                let minus = ui.painter().text(
                    pos2(row.right() - theme.space.s8, row.center().y),
                    Align2::RIGHT_CENTER,
                    format!("−{}", file.removed),
                    font.clone(),
                    c.error,
                );
                let plus = ui.painter().text(
                    pos2(minus.left() - theme.space.s6, row.center().y),
                    Align2::RIGHT_CENTER,
                    format!("+{}", file.added),
                    font,
                    c.ok,
                );
                let start = row.left() + theme.space.s8 + side + theme.space.s8;
                let name = crate::elide::middle(
                    ui.painter(),
                    &file.path,
                    font_regular(theme.text.button),
                    c.text,
                    (plus.left() - theme.space.s10 - start).max(0.0),
                );
                let cut = name.elided;
                ui.painter().galley(
                    pos2(start, row.center().y - name.size().y / 2.0),
                    name,
                    c.text,
                );
                AgentControl::row(
                    format!("head.file:{}", fnv_hex(file.path.as_bytes())),
                    file.path.as_str(),
                )
                .attach(ui, &response);
                let response = response.on_hover_cursor(CursorIcon::PointingHand);
                if response.clicked() {
                    picked = Some(file.path.clone());
                }
                if cut {
                    response.on_hover_text(&file.path);
                }
            }
        });
    scroll_bars(&list, area.id);
    if let Some(path) = picked {
        view.show_file(&path);
        page.tab = PageTab::Changes;
        ui.ctx().request_repaint();
    }
}

fn short(tokens: u64) -> String {
    if tokens >= 1000 {
        format!("{:.1}k", tokens as f64 / 1000.0)
    } else {
        tokens.to_string()
    }
}

fn info_rows(state: &AgentState, facts: &Facts) -> Vec<(&'static str, &'static str, String)> {
    let row = &facts.row;
    let mut rows: Vec<(&'static str, &'static str, String)> = Vec::new();
    let word = if !facts.present {
        "removed"
    } else if row.merged {
        "merged"
    } else {
        match row.phase {
            HeadPhase::Running => "running",
            HeadPhase::Paused => "waiting",
            HeadPhase::Done => "done",
            HeadPhase::Failed => "failed",
            HeadPhase::Escaped => "escaped",
            HeadPhase::Closed => "closed",
        }
    };
    rows.push(("state", "State", word.to_owned()));
    rows.push(("role", "Role", facts.role.clone()));
    let engine = row.spec.engine;
    let agent = row.spec.agent.as_ref();
    rows.push((
        "engine",
        "Engine",
        agent_short_name(&state.engines, engine, agent),
    ));
    if let Some(model) = &row.spec.model {
        let known = state.engines.iter().find(|info| info.is(engine, agent));
        rows.push(("model", "Model", model_name(known, model)));
    }
    if let Some(effort) = &row.spec.effort {
        rows.push(("effort", "Effort", effort.as_str().to_owned()));
    }
    if let Some(branch) = &row.branch {
        rows.push(("branch", "Branch", branch.clone()));
    }
    let folder = state
        .head_pages
        .get(&facts.id)
        .and_then(|page| page.folder.as_ref());
    if let Some(folder) = folder.filter(|_| row.branch.is_none() || row.phase != HeadPhase::Closed)
    {
        let mut text = folder.display().to_string();
        if row.branch.is_none() {
            text.push_str(" (project folder, read only)");
        }
        rows.push(("folder", "Folder", text));
    }
    if row.created_ms > 0 {
        rows.push((
            "started",
            "Started",
            ago_label(row.created_ms, forge_core::now_ms()),
        ));
    }
    if let Some(ui) = state.session_ui.get(&row.session)
        && ui.input_tokens + ui.output_tokens > 0
    {
        rows.push((
            "tokens",
            "Tokens used",
            format!(
                "{} in, {} out",
                short(ui.input_tokens),
                short(ui.output_tokens)
            ),
        ));
    }
    let parent = state
        .sessions
        .iter()
        .find(|known| known.session.id == facts.lead)
        .map(|known| known.session.title.as_str())
        .filter(|title| !title.is_empty())
        .map_or_else(|| "Lead".to_owned(), |title| format!("Lead · {title}"));
    rows.push(("parent", "Parent", parent));
    rows
}

fn info(ui: &mut Ui, theme: &Theme, state: &AgentState, facts: &Facts, body: Rect) {
    let c = theme.colors;
    let rows = info_rows(state, facts);
    let mut page = ui.new_child(
        UiBuilder::new()
            .id_salt(("head-info", facts.id.0))
            .max_rect(body.shrink2(vec2(theme.space.s18, theme.space.s10)))
            .layout(Layout::top_down(Align::LEFT)),
    );
    page.shrink_clip_rect(body);
    page.spacing_mut().item_spacing.y = 0.0;
    let area = ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(&mut page, |ui| {
            for (key, label, value) in &rows {
                let (row, response) = ui.allocate_exact_size(
                    vec2(ui.available_width(), theme.sizes.tree_row),
                    Sense::hover(),
                );
                ui.painter().text(
                    pos2(row.left(), row.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    font_regular(theme.text.button),
                    c.text_muted,
                );
                let start = row.left() + INFO_LABEL;
                let room = (row.right() - start).max(0.0);
                let galley = crate::elide::middle(
                    ui.painter(),
                    value,
                    font_regular(theme.text.button),
                    c.text,
                    room,
                );
                let cut = galley.elided;
                ui.painter().galley(
                    pos2(start, row.center().y - galley.size().y / 2.0),
                    galley,
                    c.text,
                );
                AgentControl::info(
                    format!("head.info.{key}:{}", facts.id.0),
                    format!("{label}: {value}"),
                )
                .attach(ui, &response);
                if cut {
                    response.on_hover_text(value);
                }
            }
        });
    scroll_bars(&page, area.id);
}
