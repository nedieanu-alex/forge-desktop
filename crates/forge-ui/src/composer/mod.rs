//! The composer: status slot, text area, attachment chips, engine/model/effort pickers,
//! mode switch, context ring and the Send ↔ Stop button.

pub mod agent_picker;
pub mod allow;
pub mod assist;
pub mod context;
pub mod head;
pub mod images;
pub mod lead_strip;
pub mod pair;
pub mod place;
pub mod question;

use crate::kit::PopupSolid;
use std::path::PathBuf;

use egui::{
    Color32, CornerRadius, Frame, Key, Margin, Pos2, RichText, Sense, Stroke, StrokeKind, Ui, vec2,
};

use forge_core::acp::{AgentId, ConfigOption, UserAgent};
use forge_core::agent::{AgentMode, SessionRow, SessionSettings, SessionStatus};
use forge_core::ipc::EngineInfo;
use forge_core::ui_drive::UiRegion;

use crate::agent::pairs::PairBook;
use crate::agent::state::{
    AgentLists, SessionUi, StatusSlot, hydra_status_text, queue_held_text, status_slot,
};
use crate::agent::switcher::LinkRow;
use crate::approvals::{ApprovalsState, show_stack};
use crate::drive::{AgentControl, agent_region};
use crate::heads::model::HeadsModel;
use crate::sessions::{SessionMenuOutput, session_menu_contents};
use crate::settings::kit::{Tone, face, interaction, paint_face};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentRequest {
    ReadOptions(AgentId),
    Add(UserAgent),
    Remove(AgentId),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComposerOutput {
    pub frame: Option<egui::Rect>,
    pub send: bool,
    pub talk: bool,
    /// The turn is running: put the draft in the session's queue instead of sending it.
    pub queue: bool,
    /// Send the oldest queued message (the queue waits after a failed or stopped turn).
    pub send_queued: bool,
    pub queue_remove: Option<usize>,
    pub queue_clear: bool,
    pub dismiss_error: bool,
    pub stop: bool,
    pub stop_all: bool,
    pub settings_changed: bool,
    pub settings: Option<SessionSettings>,
    pub attach_file: bool,
    pub remove_attachment: Option<PathBuf>,
    pub menu: SessionMenuOutput,
    pub model_updates: Option<bool>,
    pub agent_requests: Vec<AgentRequest>,
    pub open_session: Option<forge_core::SessionId>,
    pub decide: Option<crate::approvals::Decision>,
    pub open_pairs: bool,
    pub goal: Option<GoalRequest>,
    pub question: Option<question::QuestionRequest>,
    pub rewind: Option<u32>,
    pub allow: Option<allow::AllowAll>,
    pub his: Option<allow::His>,
    pub context: Option<context::ContextAsk>,
}

pub const CHAT_HINT: &str = "Describe the change… @ file";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mic {
    None,
    Offer,
    Talk,
    Unmute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    Chat,
    Assistant(Mic),
}

impl Host {
    fn hint(self) -> &'static str {
        match self {
            Host::Chat => CHAT_HINT,
            Host::Assistant(_) => crate::assistant::HINT,
        }
    }

    fn slot(self, slot: Option<StatusSlot>) -> Option<StatusSlot> {
        if self == Host::Chat {
            return slot;
        }
        match slot? {
            StatusSlot::Running { .. } | StatusSlot::Error(_) => None,
            StatusSlot::QueueHeld { count, .. } => {
                Some(StatusSlot::QueueHeld { count, error: None })
            }
            StatusSlot::Hydra { text, .. } => Some(StatusSlot::Hydra { text, error: None }),
            other => Some(other),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoalRequest {
    Open,
    Clear,
    Resume,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnterAction {
    Send,
    Newline,
}

pub fn enter_action(shift: bool) -> EnterAction {
    if shift {
        EnterAction::Newline
    } else {
        EnterAction::Send
    }
}

/// The warning shown while images are attached for an engine that cannot take them.
pub fn image_warning(
    attachments: &[PathBuf],
    engine: forge_core::engine::EngineKind,
    engine_label: &str,
) -> Option<String> {
    let has_image = attachments
        .iter()
        .any(|path| forge_core::attach::is_image_path(path));
    (has_image
        && forge_core::attach::image_support(engine) == forge_core::attach::ImageSupport::None)
        .then(|| forge_core::attach::unsupported_notice(engine_label))
}

/// Height the composer needs beyond the base reserve for the attachment thumbnails, the
/// notice under them and the drop hint, so the host can leave room and the composer never
/// runs under the status bar. `width` is the width the host gives the composer.
pub fn extra_height(
    ui: &Ui,
    theme: &Theme,
    settings: &SessionSettings,
    pairs: &PairBook,
    session_ui: &SessionUi,
    width: f32,
) -> f32 {
    let inner = width.min(theme.sizes.composer_max_width).max(240.0) - 22.0;
    let gap = theme.space.s8;
    let mut extra = 0.0;
    let tiles = session_ui.attachments.len();
    if tiles > 0 || session_ui.images.pending() {
        let side = theme.sizes.attach_thumb;
        let per_row = (((inner + gap) / (side + gap)).floor() as usize).max(1);
        let rows = tiles.div_ceil(per_row).max(1) as f32;
        extra += rows * side + (rows - 1.0) * gap + 4.0;
    }
    let notice = session_ui.images.notice.clone().or_else(|| {
        let engine = pairs.lead_spec(settings).engine;
        image_warning(&session_ui.attachments, engine, "this engine")
    });
    if let Some(text) = notice {
        let galley = ui.painter().layout(
            text,
            font_regular(theme.text.small),
            theme.colors.text_muted,
            inner,
        );
        extra += galley.size().y + 4.0;
    }
    if images::files_hovering(ui.ctx()) {
        extra += theme.text.small * theme.text.line + theme.space.s4;
    }
    let goal_row = matches!(status_slot(session_ui, 0), Some(StatusSlot::Goal(_)));
    if let Some(question) = &session_ui.question {
        extra += question::card_height(ui, theme, question, inner) - SLOT_ROW_HEIGHT;
    }
    extra
        + queue_height(theme, session_ui.queue.len())
        + if session_ui.queue_edit.is_some() {
            queue_edit_extra(ui, theme)
        } else {
            0.0
        }
        + session_ui.input_extra
        + if goal_row { GOAL_ROW_EXTRA } else { 0.0 }
}

pub const QUEUE_VISIBLE_ROWS: usize = 3;

fn queue_summary_height(theme: &Theme) -> f32 {
    theme.text.small * theme.text.line
}

/// Height of the queued-message rows above the input, one chip-sized row each and a summary
/// line for what does not fit.
pub fn queue_height(theme: &Theme, queued: usize) -> f32 {
    if queued == 0 {
        return 0.0;
    }
    let shown = queued.min(QUEUE_VISIBLE_ROWS) as f32;
    let mut height = shown * (theme.sizes.small_btn + theme.space.s4);
    if queued > QUEUE_VISIBLE_ROWS {
        height += queue_summary_height(theme) + theme.space.s4;
    }
    height
}

fn queue_images_label(images: usize) -> String {
    match images {
        1 => "1 image".to_owned(),
        n => format!("{n} images"),
    }
}

/// The queued messages, oldest first, one truncated line each with a remove control.
fn queue_rows(ui: &mut Ui, theme: &Theme, session_ui: &mut SessionUi, output: &mut ComposerOutput) {
    let total = session_ui.queue.len();
    let queued: Vec<crate::agent::queue::QueuedMessage> = session_ui
        .queue
        .messages()
        .iter()
        .take(QUEUE_VISIBLE_ROWS)
        .cloned()
        .collect();
    if total == 0 {
        session_ui.queue_edit = None;
        return;
    }
    if let Some(edit) = &session_ui.queue_edit
        && session_ui
            .queue
            .messages()
            .get(edit.index)
            .is_none_or(|message| message.prompt != edit.original)
    {
        session_ui.queue_edit = None;
    }
    let c = theme.colors;
    let spacing = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;
    for (index, message) in queued.iter().enumerate() {
        if session_ui
            .queue_edit
            .as_ref()
            .is_some_and(|edit| edit.index == index)
        {
            queue_edit_block(ui, theme, session_ui, index);
            ui.add_space(theme.space.s4);
            continue;
        }
        let (rect, row) = ui.allocate_exact_size(
            vec2(ui.available_width(), theme.sizes.small_btn),
            Sense::hover(),
        );
        let remove_rect = egui::Rect::from_center_size(
            egui::pos2(rect.right() - theme.sizes.small_btn / 2.0, rect.center().y),
            vec2(theme.sizes.small_btn, theme.sizes.small_btn),
        );
        let remove = ui.interact(
            remove_rect,
            ui.scope_id().with(("queue-remove", index)),
            Sense::click(),
        );
        let edit_rect = remove_rect.translate(vec2(-theme.sizes.small_btn, 0.0));
        let edit = ui.interact(
            edit_rect,
            ui.scope_id().with(("queue-edit", index)),
            Sense::click(),
        );
        let fill = if row.hovered() || remove.hovered() || edit.hovered() {
            c.hover
        } else {
            c.surface
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(theme.radii.r7),
            fill,
            Stroke::new(1.0, c.border),
            StrokeKind::Inside,
        );
        let images = message.images();
        let mut text_right = edit_rect.left();
        if images > 0 {
            let galley = ui.painter().layout_no_wrap(
                queue_images_label(images),
                font_regular(theme.text.meta),
                c.text_muted,
            );
            text_right -= galley.size().x + theme.space.s6;
            ui.painter().galley(
                egui::pos2(text_right, rect.center().y - galley.size().y / 2.0),
                galley,
                c.text_muted,
            );
            text_right -= theme.space.s6;
        }
        let text_left = rect.left() + 7.0;
        let mut job = egui::text::LayoutJob::simple_singleline(
            message.prompt.replace('\n', " "),
            font_regular(theme.text.chip),
            c.text_2,
        );
        job.wrap = egui::text::TextWrapping {
            max_width: (text_right - text_left).max(0.0),
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let galley = ui.painter().layout_job(job);
        ui.painter().galley(
            egui::pos2(text_left, rect.center().y - galley.size().y / 2.0),
            galley,
            c.text_2,
        );
        let pencil = if edit.hovered() { c.text } else { c.text_muted };
        let side = theme.sizes.icon_inline;
        crate::icons::PENCIL.paint(
            ui,
            egui::Rect::from_center_size(edit_rect.center(), vec2(side, side)),
            pencil,
        );
        ui.painter().text(
            remove_rect.center(),
            egui::Align2::CENTER_CENTER,
            "×",
            font_regular(theme.text.base),
            if remove.hovered() {
                c.text
            } else {
                c.text_muted
            },
        );
        let label = if images > 0 {
            format!("{} ({})", message.prompt, queue_images_label(images))
        } else {
            message.prompt.clone()
        };
        AgentControl::info(format!("composer.queue.item:{index}"), label.as_str()).attach(ui, &row);
        AgentControl::button(
            format!("composer.queue.remove:{index}"),
            "Remove queued message",
        )
        .attach(ui, &remove);
        AgentControl::button(
            format!("composer.queue.edit:{index}"),
            "Edit queued message",
        )
        .attach(ui, &edit);
        if remove.clicked() {
            output.queue_remove = Some(index);
        }
        if edit.clicked() {
            session_ui.queue_edit = Some(crate::agent::state::QueueEdit {
                index,
                original: message.prompt.clone(),
                text: message.prompt.clone(),
                fresh: true,
            });
        }
        row.on_hover_text(message.prompt.as_str());
        ui.add_space(theme.space.s4);
    }
    if total > QUEUE_VISIBLE_ROWS {
        let more = total - QUEUE_VISIBLE_ROWS;
        let (rect, _) = ui.allocate_exact_size(
            vec2(ui.available_width(), queue_summary_height(theme)),
            Sense::hover(),
        );
        ui.painter().text(
            egui::pos2(rect.left() + 7.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            format!("+{more} more queued"),
            font_regular(theme.text.small),
            c.text_muted,
        );
        ui.add_space(theme.space.s4);
    }
    ui.spacing_mut().item_spacing.y = spacing;
}

const QUEUE_EDIT_ROWS: f32 = 2.0;
const QUEUE_EDIT_FOOT: f32 = 24.0;

fn queue_edit_row(ui: &Ui, theme: &Theme) -> f32 {
    ui.painter()
        .layout_no_wrap(
            "M".to_owned(),
            font_regular(theme.text.chip),
            theme.colors.text,
        )
        .size()
        .y
}

pub fn queue_edit_extra(ui: &Ui, theme: &Theme) -> f32 {
    QUEUE_EDIT_ROWS * queue_edit_row(ui, theme) + QUEUE_EDIT_FOOT + theme.space.s6 * 3.0
        - theme.sizes.small_btn
}

fn queue_edit_block(ui: &mut Ui, theme: &Theme, session_ui: &mut SessionUi, index: usize) {
    let c = theme.colors;
    let row = queue_edit_row(ui, theme);
    let height = queue_edit_extra(ui, theme) + theme.sizes.small_btn;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r7),
        c.surface,
        Stroke::new(1.0, c.border_focus),
        StrokeKind::Inside,
    );
    let pad = theme.space.s6;
    let text_rect = egui::Rect::from_min_size(
        rect.min + vec2(pad + 2.0, pad),
        vec2(rect.width() - 2.0 * pad - 4.0, QUEUE_EDIT_ROWS * row),
    );
    let Some(edit) = session_ui.queue_edit.as_mut() else {
        return;
    };
    let mut text_ui = ui.new_child(egui::UiBuilder::new().max_rect(text_rect));
    let field = egui::ScrollArea::vertical()
        .id_salt(("queue-edit-scroll", index))
        .max_height(text_rect.height())
        .show(&mut text_ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut edit.text)
                    .id_salt(("queue-edit", index))
                    .font(font_regular(theme.text.chip))
                    .frame(egui::Frame::NONE)
                    .margin(Margin::ZERO)
                    .desired_rows(QUEUE_EDIT_ROWS as usize)
                    .return_key(egui::KeyboardShortcut::new(
                        egui::Modifiers::SHIFT,
                        Key::Enter,
                    ))
                    .desired_width(f32::INFINITY),
            )
        })
        .inner;
    AgentControl::text_input("composer.queue.edit.input", "Edit queued message").attach(ui, &field);
    if edit.fresh {
        edit.fresh = false;
        field.request_focus();
    }
    let save_key = field.has_focus()
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Enter));
    let cancel_key = ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape));
    let foot_y = rect.bottom() - pad - QUEUE_EDIT_FOOT / 2.0;
    let hint_room = rect.width() - 2.0 * pad - 2.0 - 2.0 * 52.0 - 2.0 * theme.space.s6;
    let hint = queue_edit_hint(hint_room, |text| {
        crate::theme::text_width(ui.painter(), text, font_regular(theme.text.meta))
    });
    if let Some(hint) = hint {
        ui.painter().text(
            egui::pos2(rect.left() + pad + 2.0, foot_y),
            egui::Align2::LEFT_CENTER,
            hint,
            font_regular(theme.text.meta),
            c.text_muted,
        );
    }
    let button = |ui: &mut Ui, label: &str, id: &str, right: f32, primary: bool| {
        let width = 52.0;
        let button_rect = egui::Rect::from_center_size(
            egui::pos2(right - width / 2.0, foot_y),
            vec2(width, QUEUE_EDIT_FOOT - 2.0),
        );
        let response = ui.interact(button_rect, ui.scope_id().with(id), Sense::click());
        AgentControl::button(id.to_owned(), label.to_owned()).attach(ui, &response);
        let tone = if primary { Tone::Primary } else { Tone::Plain };
        let look = face(theme, tone, Some(interaction(&response)));
        paint_face(ui.painter(), theme, button_rect, look);
        ui.painter().text(
            button_rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            font_medium(theme.text.meta),
            look.ink,
        );
        response.clicked()
    };
    let save_click = button(
        ui,
        "Save",
        "composer.queue.edit.save",
        rect.right() - pad,
        true,
    );
    let cancel_click = button(
        ui,
        "Cancel",
        "composer.queue.edit.cancel",
        rect.right() - pad - 52.0 - theme.space.s6,
        false,
    );
    if save_key || save_click {
        let text = edit.text.clone();
        if session_ui.queue.edit(index, &text) {
            session_ui.queue_edit = None;
        }
    } else if cancel_key || cancel_click {
        session_ui.queue_edit = None;
    }
}

const INPUT_MAX_ROWS: f32 = 8.0;
const INPUT_MARGIN: Margin = Margin::symmetric(4, 2);

fn input_heights(ui: &Ui, font: &egui::FontId, colour: Color32) -> (f32, f32, f32) {
    let row = ui
        .painter()
        .layout_no_wrap("M".to_owned(), font.clone(), colour)
        .size()
        .y;
    let margin = f32::from(INPUT_MARGIN.top) + f32::from(INPUT_MARGIN.bottom);
    (2.0 * row + margin, INPUT_MAX_ROWS * row, row)
}

fn mic_button(
    ui: &Ui,
    theme: &Theme,
    rect: egui::Rect,
    response: &egui::Response,
    mic: Mic,
) -> bool {
    let c = theme.colors;
    let (id, label, icon) = match mic {
        Mic::Unmute => ("assistant.unmute", "Unmute", crate::icons::MIC_OFF),
        _ => ("assistant.talk", "Talk", crate::icons::MIC),
    };
    let mut control = AgentControl::button(id, label);
    let hint = if mic == Mic::Offer {
        "Talk instead of typing"
    } else {
        control = control.protected();
        crate::approvals::PEOPLE_ONLY
    };
    control.attach(ui, response);
    let look = crate::kit::face(
        theme,
        crate::kit::Tone::Primary,
        Some(crate::kit::interaction(response)),
    );
    ui.painter()
        .circle_filled(rect.center(), rect.width() / 2.0, look.fill);
    let side = theme.space.s16;
    let place = egui::Rect::from_center_size(rect.center(), vec2(side, side));
    icon.paint(ui, place, look.ink);
    if response.has_focus() {
        ui.painter().circle_stroke(
            rect.center(),
            rect.width() / 2.0 + theme.space.s2,
            Stroke::new(1.0, c.border_focus),
        );
    }
    response
        .clone()
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(hint)
        .clicked()
}

pub fn send_button_is_stop(ui: &SessionUi) -> bool {
    ui.running_turn.is_some()
}

pub fn draft_has_content(ui: &SessionUi) -> bool {
    forge_core::attach::prompt_for_send(&ui.draft, ui.attachments.len()).is_some()
}

pub fn engine_chip_label(
    settings: &SessionSettings,
    engines: &[EngineInfo],
    pairs: &PairBook,
) -> String {
    let spec = pairs.lead_spec(settings);
    let engine = agent_picker::agent_short_name(engines, spec.engine, spec.agent.as_ref());
    match &spec.model {
        Some(model) => format!("{} · {}", engine, model.as_str()),
        None => engine,
    }
}

fn chip(
    ui: &mut Ui,
    theme: &Theme,
    label: &str,
    enabled: bool,
    dot: Option<Color32>,
    max_width: f32,
) -> egui::Response {
    tipped_chip(ui, theme, label, enabled, dot, max_width, None)
}

fn tipped_chip(
    ui: &mut Ui,
    theme: &Theme,
    label: &str,
    enabled: bool,
    dot: Option<Color32>,
    max_width: f32,
    tip: Option<String>,
) -> egui::Response {
    let c = theme.colors;
    let colour = if enabled { c.text_2 } else { c.text_disabled };
    let dot_w = dot.map_or(0.0, |_| theme.sizes.chip_dot_small + 4.0);
    let mut job = egui::text::LayoutJob::simple_singleline(
        label.to_owned(),
        font_regular(theme.text.chip),
        colour,
    );
    if max_width.is_finite() {
        job.wrap = egui::text::TextWrapping::truncate_at_width((max_width - dot_w - 14.0).max(0.0));
    }
    let galley = ui.painter().layout_job(job);
    let width = galley.size().x + dot_w + 14.0;
    let height = theme.sizes.small_btn;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let fill = if response.hovered() && enabled {
        c.hover
    } else {
        c.surface
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r7),
        fill,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let mut x = rect.left() + 7.0;
    if let Some(dot) = dot {
        ui.painter().circle_filled(
            Pos2::new(x + theme.sizes.chip_dot_small / 2.0, rect.center().y),
            theme.sizes.chip_dot_small / 2.0,
            dot,
        );
        x += theme.sizes.chip_dot_small + 4.0;
    }
    let elided = galley.elided;
    ui.painter().galley(
        Pos2::new(x, rect.center().y - galley.size().y / 2.0),
        galley,
        colour,
    );
    match tip {
        Some(tip) if elided || tip != label => response.on_hover_text(tip),
        None if elided => response.on_hover_text(label),
        _ => response,
    }
}

/// Responsive footer plan for the composer. The IDE right panel is narrower than the
/// agentic composer's canvas width, so secondary chips collapse before they overlap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComposerFooterLayout {
    pub compact: bool,
    pub show_context: bool,
}

pub fn composer_footer_layout(width: f32) -> ComposerFooterLayout {
    let compact = width < 460.0;
    ComposerFooterLayout {
        compact,
        show_context: width >= 600.0,
    }
}

struct ModeEntry {
    label: String,
    hover: Option<String>,
    active: bool,
}

struct Modes {
    agent: Option<ConfigOption>,
    entries: Vec<ModeEntry>,
}

const FORGE_MODES: [(AgentMode, &str); 3] = [
    (AgentMode::Build, "Build"),
    (AgentMode::Plan, "Plan"),
    (AgentMode::Ask, "Ask"),
];

fn mode_entries(engines: &[EngineInfo], settings: &SessionSettings) -> Modes {
    let agent = settings
        .pair
        .is_none()
        .then(|| agent_picker::mode_option(agent_picker::session_engine(engines, settings)))
        .flatten()
        .cloned();
    let entries = match &agent {
        Some(option) => {
            let active =
                agent_picker::active_mode(option, settings).map(|value| value.value.clone());
            option
                .values
                .iter()
                .map(|value| ModeEntry {
                    label: agent_picker::mode_label(&value.name).to_owned(),
                    hover: Some(
                        value
                            .description
                            .clone()
                            .unwrap_or_else(|| value.name.clone()),
                    ),
                    active: active.as_deref() == Some(value.value.as_str()),
                })
                .collect()
        }
        None => FORGE_MODES
            .iter()
            .map(|(mode, label)| ModeEntry {
                label: (*label).to_owned(),
                hover: None,
                active: settings.mode == *mode,
            })
            .collect(),
    };
    Modes { agent, entries }
}

fn mode_agent_id(label: &str, index: usize) -> String {
    let slug: String = label
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if slug.is_empty() {
        format!("composer.mode.item{index}")
    } else {
        format!("composer.mode.{slug}")
    }
}

const NO_ENGINE_REASON: &str = "no agent engine is installed";

struct ForgeReady {
    running: bool,
    checkpoint: bool,
    session: bool,
}

impl ForgeReady {
    fn allows(&self, command: assist::ForgeCommand) -> bool {
        match command {
            assist::ForgeCommand::Stop => self.running,
            assist::ForgeCommand::Rewind => self.checkpoint,
            assist::ForgeCommand::Goal => self.session,
            _ => true,
        }
    }
}

fn run_forge_command(
    command: assist::ForgeCommand,
    row: &SessionRow,
    engines: &[EngineInfo],
    settings: &mut SessionSettings,
    output: &mut ComposerOutput,
) {
    use assist::ForgeCommand as Command;
    let mode = match command {
        Command::Plan => Some("Plan"),
        Command::Build => Some("Build"),
        Command::Ask => Some("Ask"),
        _ => None,
    };
    if let Some(label) = mode {
        let modes = mode_entries(engines, settings);
        if let Some(index) = modes.entries.iter().position(|entry| entry.label == label) {
            pick_mode(&modes, index, settings, output);
        }
    }
    match command {
        Command::Goal => output.goal = Some(GoalRequest::Open),
        Command::Stop => output.stop = true,
        Command::Rewind => output.rewind = row.checkpoint,
        _ => {}
    }
}

fn pick_mode(
    modes: &Modes,
    index: usize,
    settings: &mut SessionSettings,
    output: &mut ComposerOutput,
) {
    match &modes.agent {
        Some(option) => {
            if let Some(value) = option.values.get(index) {
                agent_picker::pick_agent_mode(settings, option, value);
                output.settings_changed = true;
            }
        }
        None => {
            if let Some((mode, _)) = FORGE_MODES.get(index) {
                settings.mode = *mode;
                output.settings_changed = true;
            }
        }
    }
}

fn segment_min_width(compact: bool) -> f32 {
    if compact { 30.0 } else { 40.0 }
}

fn segment_width(ui: &Ui, theme: &Theme, modes: &Modes, compact: bool) -> f32 {
    let padding = ui.spacing().button_padding.x;
    let buttons: f32 = modes
        .entries
        .iter()
        .map(|entry| {
            let text = ui.painter().layout_no_wrap(
                entry.label.clone(),
                font_medium(theme.text.chip),
                theme.colors.text_strong,
            );
            (text.size().x + 2.0 * padding).max(segment_min_width(compact))
        })
        .sum();
    let gaps = 2.0 * modes.entries.len().saturating_sub(1) as f32;
    buttons + gaps + 6.0
}

fn mode_menu_label(modes: &Modes) -> String {
    let active = modes
        .entries
        .iter()
        .find(|entry| entry.active)
        .or_else(|| modes.entries.first())
        .map_or("Mode", |entry| entry.label.as_str());
    format!("{active} ⌄")
}

fn mode_menu(
    ui: &mut Ui,
    theme: &Theme,
    modes: &Modes,
    settings: &mut SessionSettings,
    output: &mut ComposerOutput,
) {
    let c = theme.colors;
    let button = chip(
        ui,
        theme,
        &mode_menu_label(modes),
        true,
        None,
        f32::INFINITY,
    );
    AgentControl::button("composer.mode", mode_menu_label(modes)).attach(ui, &button);
    egui::Popup::menu(&button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(theme.space.s4)
        .frame(crate::sessions::popup_frame(theme))
        .style(crate::sessions::menu_rows(theme))
        .show_solid(&button.ctx, |ui| {
            for (index, entry) in modes.entries.iter().enumerate() {
                let text = RichText::new(&entry.label)
                    .font(if entry.active {
                        font_medium(theme.text.dense)
                    } else {
                        font_regular(theme.text.dense)
                    })
                    .color(if entry.active {
                        c.text_strong
                    } else {
                        c.text_2
                    });
                let item = ui.add(
                    egui::Button::new(text)
                        .fill(if entry.active {
                            c.border_strong
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(theme.radii.r6)),
                );
                let item = match &entry.hover {
                    Some(hover) => item.on_hover_text(hover),
                    None => item,
                };
                AgentControl::menu_item(mode_agent_id(&entry.label, index), entry.label.as_str())
                    .selected(entry.active)
                    .protected()
                    .attach(ui, &item);
                if item.clicked() {
                    if !entry.active {
                        pick_mode(modes, index, settings, output);
                    }
                    egui::Popup::close_all(ui.ctx());
                }
            }
        });
}

fn right_group_width(ui: &Ui, theme: &Theme, label: Option<&str>) -> f32 {
    let dots = ui.painter().layout_no_wrap(
        "⋯".to_owned(),
        egui::TextStyle::Button.resolve(ui.style()),
        theme.colors.text_muted,
    );
    let gap = ui.spacing().item_spacing.x;
    theme.sizes.send_btn
        + gap
        + dots.size().x
        + 2.0 * ui.spacing().button_padding.x
        + gap
        + context::chip_width(ui, theme, label)
}

fn mode_segment(
    ui: &mut Ui,
    theme: &Theme,
    modes: &Modes,
    settings: &mut SessionSettings,
    output: &mut ComposerOutput,
    compact: bool,
) {
    let c = theme.colors;
    let on_fill = if theme.dark {
        c.border_strong
    } else {
        theme.segment_fill(c.seg_bg)
    };
    let segment_button = |ui: &mut Ui, label: &str, active: bool| {
        let text = RichText::new(label)
            .font(if active {
                font_medium(theme.text.chip)
            } else {
                font_regular(theme.text.chip)
            })
            .color(if active { c.text_strong } else { c.text_muted });
        let button = egui::Button::new(text)
            .fill(if active {
                on_fill
            } else {
                Color32::TRANSPARENT
            })
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(theme.radii.r6))
            .min_size(vec2(
                segment_min_width(compact),
                theme.sizes.small_btn - 4.0,
            ));
        ui.add(button)
    };
    Frame::new()
        .fill(c.seg_bg)
        .stroke(Stroke::new(1.0, c.border_strong))
        .corner_radius(CornerRadius::same(theme.radii.r8))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (index, entry) in modes.entries.iter().enumerate() {
                let button = segment_button(ui, &entry.label, entry.active);
                let button = match &entry.hover {
                    Some(hover) => button.on_hover_text(hover),
                    None => button,
                };
                AgentControl::tab(mode_agent_id(&entry.label, index), entry.label.as_str())
                    .selected(entry.active)
                    .protected()
                    .attach(ui, &button);
                if button.clicked() && !entry.active {
                    pick_mode(modes, index, settings, output);
                }
            }
        });
}

fn link_slot_row(ui: &mut Ui, theme: &Theme, link: LinkRow, output: &mut ComposerOutput) {
    let c = theme.colors;
    let (dot, lead, id, tail, button, button_id, target, primary) = match link {
        LinkRow::Continued { to, status, unread } => {
            let (dot, state) = match status {
                SessionStatus::Running => (c.ok, "running"),
                SessionStatus::PlanWaiting => (c.warn, "needs you"),
                SessionStatus::Idle => (c.dot_idle, "idle"),
            };
            let tail = if unread > 0 {
                format!(" · {state} · {unread} new")
            } else {
                format!(" · {state}")
            };
            (
                Some(dot),
                "Continued in ",
                format!("#{}", to.0),
                tail,
                "Follow".to_owned(),
                "composer.link.follow",
                to,
                true,
            )
        }
        LinkRow::ForkedFrom { from } => (
            None,
            "Forked from ",
            format!("#{}", from.0),
            String::new(),
            format!("Open #{}", from.0),
            "composer.link.open",
            from,
            false,
        ),
    };
    let width = ui.available_width();
    let rect = egui::Rect::from_min_size(ui.cursor().min, vec2(width, 30.0));
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r12),
        c.panel,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let mut text_left = rect.left() + theme.space.s12;
    if let Some(dot) = dot {
        ui.painter().circle_filled(
            egui::pos2(rect.left() + theme.space.s12, rect.center().y),
            theme.sizes.chip_dot_small / 2.0,
            dot,
        );
        text_left = rect.left() + theme.space.s12 + theme.space.s10;
    }
    let button_font = font_medium(theme.text.meta);
    let button_galley =
        ui.painter()
            .layout_no_wrap(button.clone(), button_font.clone(), c.primary_text);
    let button_rect = egui::Rect::from_center_size(
        egui::pos2(
            rect.right() - theme.space.s6 - (button_galley.size().x + theme.space.s18) / 2.0,
            rect.center().y,
        ),
        vec2(
            button_galley.size().x + theme.space.s18,
            theme.sizes.small_btn - theme.space.s2,
        ),
    );
    let response = ui.interact(
        button_rect,
        ui.scope_id().with(("link-slot-button", target)),
        Sense::click(),
    );
    AgentControl::button(button_id, button.as_str()).attach(ui, &response);
    let fill = match (primary, response.hovered()) {
        (true, _) => c.primary_bg,
        (false, true) => c.hover_strong,
        (false, false) => c.surface_2,
    };
    ui.painter().rect(
        button_rect,
        CornerRadius::same(theme.radii.r6),
        fill,
        Stroke::new(
            1.0,
            if primary {
                c.primary_bg
            } else {
                c.border_strong
            },
        ),
        StrokeKind::Inside,
    );
    ui.painter().text(
        button_rect.center(),
        egui::Align2::CENTER_CENTER,
        button.as_str(),
        button_font,
        if primary { c.primary_text } else { c.text },
    );
    if response.clicked() {
        output.open_session = Some(target);
    }
    let quiet = if tail.is_empty() {
        c.text_muted
    } else {
        c.text
    };
    let mut job = egui::text::LayoutJob::default();
    for (text, font, colour) in [
        (lead, font_regular(theme.text.small), quiet),
        (id.as_str(), font_medium(theme.text.small), quiet),
        (tail.as_str(), font_regular(theme.text.small), c.text_muted),
    ] {
        job.append(
            text,
            0.0,
            egui::text::TextFormat {
                font_id: font,
                color: colour,
                ..Default::default()
            },
        );
    }
    job.wrap = egui::text::TextWrapping {
        max_width: (button_rect.left() - theme.space.s8 - text_left).max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        egui::pos2(text_left, rect.center().y - galley.size().y / 2.0),
        galley,
        c.text,
    );
    ui.allocate_rect(rect, Sense::hover());
    ui.add_space(theme.space.s6);
}

pub(crate) fn working_time(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds} s"),
        _ => crate::heads::model::age_label(seconds.saturating_mul(1000) as i64),
    }
}

fn status_slot_row(ui: &mut Ui, theme: &Theme, slot: &StatusSlot, output: &mut ComposerOutput) {
    let c = theme.colors;
    let (dot, text, colour) = match slot {
        StatusSlot::Question(_) => return,
        StatusSlot::Link(link) => return link_slot_row(ui, theme, *link, output),
        StatusSlot::Goal(goal) => return goal_slot_row(ui, theme, goal, output),
        StatusSlot::PlanWaiting => (
            c.warn,
            "Plan ready — approve it in the chat".to_owned(),
            c.text_2,
        ),
        StatusSlot::Running {
            seconds,
            tool_calls,
        } => (
            c.ok,
            format!(
                "Working · {} · {}",
                working_time(*seconds),
                crate::copy::plural(*tool_calls, "tool call", "tool calls")
            ),
            c.text_2,
        ),
        StatusSlot::Hydra {
            text,
            error: Some(error),
            ..
        } => (c.error, format!("{error} · {text}"), c.error),
        StatusSlot::Hydra {
            text, error: None, ..
        } => (c.ok, text.clone(), c.text_2),
        StatusSlot::Error(message) => (c.error, message.clone(), c.error),
        StatusSlot::QueueHeld {
            count,
            error: Some(error),
        } => (
            c.error,
            format!("{error} · {}", queue_held_text(*count)),
            c.error,
        ),
        StatusSlot::QueueHeld { count, error: None } => (c.warn, queue_held_text(*count), c.text_2),
    };
    let width = ui.available_width();
    let height = 30.0;
    let rect = egui::Rect::from_min_size(ui.cursor().min, vec2(width, height));
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r12),
        c.panel,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    ui.painter().circle_filled(
        rect.left_center() + vec2(12.0, 0.0),
        theme.sizes.chip_dot_small / 2.0,
        dot,
    );
    let button_label = match slot {
        StatusSlot::Hydra { .. } => Some(("Stop all", "composer.stop_all", "hydra-stop-all")),
        StatusSlot::QueueHeld { .. } => Some(("Clear", "composer.queue.clear", "queue-clear")),
        StatusSlot::Error(_) => Some(("Dismiss", "composer.error.dismiss", "error-dismiss")),
        _ => None,
    };
    let has_button = button_label.is_some();
    let button_rect =
        egui::Rect::from_center_size(rect.right_center() - vec2(48.0, 0.0), vec2(72.0, 22.0));
    let text_left = rect.left() + 22.0;
    let text_right = if has_button {
        button_rect.left() - theme.space.s8
    } else {
        rect.right() - theme.space.s12
    };
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.replace('\n', " "),
        font_regular(theme.text.small),
        colour,
    );
    job.wrap = egui::text::TextWrapping {
        max_width: (text_right - text_left).max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.painter().layout_job(job);
    let elided = galley.elided;
    ui.painter().galley(
        egui::pos2(text_left, rect.center().y - galley.size().y / 2.0),
        galley,
        colour,
    );
    if let Some((label, agent_id, salt)) = button_label {
        let response = ui.interact(button_rect, ui.scope_id().with(salt), Sense::click());
        let control = AgentControl::button(agent_id, label);
        if agent_id == "composer.stop_all" {
            control.protected().attach(ui, &response);
        } else {
            control.attach(ui, &response);
        }
        let look = face(theme, Tone::Plain, Some(interaction(&response)));
        paint_face(ui.painter(), theme, button_rect, look);
        ui.painter().text(
            button_rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            font_medium(theme.text.meta),
            look.ink,
        );
        if response.clicked() {
            match slot {
                StatusSlot::QueueHeld { .. } => output.queue_clear = true,
                StatusSlot::Error(_) => output.dismiss_error = true,
                _ => output.stop_all = true,
            }
        }
    }
    let response = ui.allocate_rect(rect, Sense::hover());
    if elided {
        response.on_hover_text(text);
    }
    ui.add_space(6.0);
}

const GOAL_DRAFT_REASON: &str = "send a first message to start the session";
const GOAL_ROW_HEIGHT: f32 = 52.0;
const SLOT_ROW_HEIGHT: f32 = 30.0;
const GOAL_BUTTON_HEIGHT: f32 = 22.0;

pub const GOAL_ROW_EXTRA: f32 = GOAL_ROW_HEIGHT - SLOT_ROW_HEIGHT;

fn slot_button(
    ui: &mut Ui,
    theme: &Theme,
    rect: egui::Rect,
    label: &str,
    agent_id: &str,
    action: &'static str,
) -> bool {
    let response = ui.interact(rect, ui.scope_id().with(agent_id), Sense::click());
    AgentControl::button(agent_id, label)
        .action(action)
        .attach(ui, &response);
    let look = face(theme, Tone::Plain, Some(interaction(&response)));
    paint_face(ui.painter(), theme, rect, look);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        font_medium(theme.text.meta),
        look.ink,
    );
    response.clicked()
}

fn one_line_job(
    text: String,
    font: egui::FontId,
    colour: Color32,
    max_width: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::simple_singleline(text, font, colour);
    job.wrap = egui::text::TextWrapping {
        max_width: max_width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    job
}

fn goal_slot_row(
    ui: &mut Ui,
    theme: &Theme,
    goal: &forge_core::goal::Goal,
    output: &mut ComposerOutput,
) {
    use forge_core::goal::GoalState;
    let c = theme.colors;
    let rect =
        egui::Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), GOAL_ROW_HEIGHT));
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r12),
        c.panel,
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    ui.allocate_rect(rect, Sense::hover());
    let first_y = rect.top() + 15.0;
    let second_y = rect.bottom() - 15.0;
    let dot = if goal.state == GoalState::Paused {
        c.warn
    } else {
        c.ok
    };
    ui.painter().circle_filled(
        egui::pos2(rect.left() + 12.0, first_y),
        theme.sizes.chip_dot_small / 2.0,
        dot,
    );
    let text_left = rect.left() + 22.0;
    let right = rect.right() - theme.space.s12;
    let shown = goal.text.replace('\n', " ");
    let galley = ui.painter().layout_job(one_line_job(
        shown.clone(),
        font_regular(theme.text.small),
        c.text_2,
        right - text_left,
    ));
    let cut = galley.elided || shown != goal.text;
    ui.painter().galley(
        egui::pos2(text_left, first_y - galley.size().y / 2.0),
        galley,
        c.text_2,
    );
    let first_line = egui::Rect::from_min_max(
        egui::pos2(text_left, rect.top()),
        egui::pos2(right, first_y + 8.0),
    );
    let first = ui.interact(first_line, ui.scope_id().with("goal-text"), Sense::hover());
    if cut {
        first.on_hover_text(goal.text.as_str());
    }
    let button_at = |left_of: f32, width: f32| {
        egui::Rect::from_min_size(
            egui::pos2(left_of - width, second_y - GOAL_BUTTON_HEIGHT / 2.0),
            vec2(width, GOAL_BUTTON_HEIGHT),
        )
    };
    let clear = button_at(right, 52.0);
    if slot_button(
        ui,
        theme,
        clear,
        "Clear",
        "composer.goal.clear",
        "session.goal.clear",
    ) {
        output.goal = Some(GoalRequest::Clear);
    }
    let mut state_right = clear.left() - theme.space.s8;
    if goal.state == GoalState::Paused {
        let resume = button_at(state_right, 64.0);
        if slot_button(
            ui,
            theme,
            resume,
            "Resume",
            "composer.goal.resume",
            "session.goal.resume",
        ) {
            output.goal = Some(GoalRequest::Resume);
        }
        state_right = resume.left() - theme.space.s8;
    }
    let state = crate::agent::state::goal_state_text(goal);
    let galley = ui.painter().layout_job(one_line_job(
        state.clone(),
        font_regular(theme.text.small),
        c.text_muted,
        state_right - text_left,
    ));
    let state_cut = galley.elided;
    ui.painter().galley(
        egui::pos2(text_left, second_y - galley.size().y / 2.0),
        galley,
        c.text_muted,
    );
    let state_line = egui::Rect::from_min_max(
        egui::pos2(text_left, second_y - 8.0),
        egui::pos2(state_right.max(text_left), second_y + 8.0),
    );
    let state_hover = ui.interact(state_line, ui.scope_id().with("goal-state"), Sense::hover());
    if state_cut {
        state_hover.on_hover_text(state);
    }
    ui.add_space(6.0);
}

fn plus_menu(
    button: &egui::Response,
    theme: &Theme,
    output: &mut ComposerOutput,
    ui_insert: &mut bool,
    goal_ready: bool,
) {
    let c = theme.colors;
    egui::Popup::menu(button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(theme.space.s4)
        .frame(crate::sessions::popup_frame(theme))
        .style(crate::sessions::menu_rows(theme))
        .width(180.0)
        .show_solid(&button.ctx, |ui| {
            let attach = ui.add(
                egui::Button::new(
                    RichText::new("Attach file…")
                        .size(theme.text.dense)
                        .color(c.text_2),
                )
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::NONE),
            );
            AgentControl::menu_item("composer.plus.attach", "Attach file…").attach(ui, &attach);
            if attach.clicked() {
                output.attach_file = true;
                egui::Popup::close_all(ui.ctx());
            }
            let mention = ui.add(
                egui::Button::new(
                    RichText::new("Mention file")
                        .size(theme.text.dense)
                        .color(c.text_2),
                )
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::NONE),
            );
            AgentControl::menu_item("composer.plus.mention", "Mention file").attach(ui, &mention);
            if mention.clicked() {
                *ui_insert = true;
                egui::Popup::close_all(ui.ctx());
            }
            let goal = ui.add_enabled(
                goal_ready,
                egui::Button::new(RichText::new("Set goal…").size(theme.text.dense).color(
                    if goal_ready {
                        c.text_2
                    } else {
                        c.text_disabled
                    },
                ))
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::NONE),
            );
            AgentControl::menu_item("composer.goal", "Set goal…")
                .enabled(goal_ready, GOAL_DRAFT_REASON)
                .attach(ui, &goal);
            if goal.clicked() {
                output.goal = Some(GoalRequest::Open);
                egui::Popup::close_all(ui.ctx());
            }
        });
}

/// Draw the composer for the selected session. `engines` feeds the pickers; `installed`
/// false means no engine is usable and the box renders disabled.
#[allow(clippy::too_many_arguments)]
pub fn show_composer(
    ui: &mut Ui,
    theme: &Theme,
    row: &SessionRow,
    session_ui: &mut SessionUi,
    engines: &[EngineInfo],
    model_updates: bool,
    lists: &AgentLists,
    pairs: &PairBook,
    any_installed: bool,
    focus: bool,
    heads: Option<&HeadsModel>,
    approvals: Option<&mut ApprovalsState>,
) -> ComposerOutput {
    show_composer_hinted(
        ui,
        Host::Chat,
        theme,
        row,
        session_ui,
        engines,
        model_updates,
        lists,
        pairs,
        any_installed,
        focus,
        heads,
        approvals,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn show_composer_hinted(
    ui: &mut Ui,
    host: Host,
    theme: &Theme,
    row: &SessionRow,
    session_ui: &mut SessionUi,
    engines: &[EngineInfo],
    model_updates: bool,
    lists: &AgentLists,
    pairs: &PairBook,
    any_installed: bool,
    focus: bool,
    heads: Option<&HeadsModel>,
    mut approvals: Option<&mut ApprovalsState>,
) -> ComposerOutput {
    let c = theme.colors;
    let mut output = ComposerOutput::default();
    agent_region(ui, UiRegion::Composer);
    let mut settings = row.settings.clone();
    let width = theme
        .sizes
        .composer_max_width
        .min(ui.available_width())
        .max(240.0);
    let footer = composer_footer_layout(width);

    ui.vertical_centered(|ui| {
        ui.set_width(width);
        if let Some(approvals) = approvals.as_deref_mut() {
            output.decide = show_stack(
                ui,
                theme,
                approvals,
                Some(row.session.id),
                &row.session.title,
            );
        }
        let now = forge_core::now_ms().max(0) as u64;
        let strip_shown = lead_strip::is_shown(heads);
        let lead_runs = session_ui.running_turn.is_some();
        let team = heads.filter(|model| !strip_shown && (lead_runs || model.running_count() > 0));
        let hydra = team.and_then(|model| {
            hydra_status_text(lead_runs, model).map(|text| {
                let text = if session_ui.queue.held() {
                    format!("{} · {text}", queue_held_text(session_ui.queue.len()))
                } else {
                    text
                };
                StatusSlot::Hydra {
                    text,
                    error: session_ui.last_error.clone(),
                }
            })
        });
        let slot = match status_slot(session_ui, now) {
            Some(goal @ StatusSlot::Goal(_)) => Some(goal),
            other => hydra.or(other),
        };
        let slot = host.slot(slot);
        if session_ui.running_since_ms.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        }
        if session_ui.question.is_some() {
            output.question = question::show(ui, theme, session_ui);
            ui.add_space(6.0);
        } else if let Some(slot) = slot {
            status_slot_row(ui, theme, &slot, &mut output);
        }
        let mut input_focused = false;
        let framed = Frame::new()
            .fill(c.surface)
            .stroke(Stroke::new(1.0, c.border))
            .corner_radius(CornerRadius::same(theme.radii.r12))
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(width - 22.0);
                session_ui.images.drain(&mut session_ui.attachments);
                let session_id = row.session.id;
                if !session_ui.attachments.is_empty() || session_ui.images.pending() {
                    let mut remove = None;
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(theme.space.s8, theme.space.s8);
                        for (index, path) in session_ui.attachments.iter().enumerate() {
                            let name = path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            let label = format!("{name} ×");
                            if forge_core::attach::is_image_path(path) {
                                if images::thumb_tile(ui, theme, path, Some((index, &label))) {
                                    remove = Some(path.clone());
                                }
                            } else {
                                let attachment = chip(ui, theme, &label, true, None, f32::INFINITY);
                                AgentControl::button(
                                    format!("composer.attachment.remove:{index}"),
                                    label.as_str(),
                                )
                                .attach(ui, &attachment);
                                if attachment.clicked() {
                                    remove = Some(path.clone());
                                }
                            }
                        }
                        if session_ui.images.pending() {
                            ui.label(
                                RichText::new("Saving image…")
                                    .font(font_regular(theme.text.small))
                                    .color(c.text_muted),
                            );
                        }
                    });
                    if let Some(path) = remove {
                        session_ui.images.remove(&mut session_ui.attachments, &path);
                    }
                    ui.add_space(4.0);
                }
                let image_engine = pairs.lead_spec(&row.settings);
                let mut notice = session_ui.images.notice.clone().map(|text| (text, false));
                if notice.is_none() {
                    let label = agent_picker::agent_short_name(
                        engines,
                        image_engine.engine,
                        image_engine.agent.as_ref(),
                    );
                    notice = image_warning(&session_ui.attachments, image_engine.engine, &label)
                        .map(|text| (text, true));
                }
                if let Some((text, warning)) = notice {
                    if images::notice_line(ui, theme, &text, warning) && !warning {
                        session_ui.images.notice = None;
                    }
                    ui.add_space(4.0);
                }
                if images::files_hovering(ui.ctx()) {
                    ui.label(
                        RichText::new("Drop images to attach them")
                            .font(font_regular(theme.text.small))
                            .color(c.text_muted),
                    );
                }
                queue_rows(ui, theme, session_ui, &mut output);
                // Text area: Enter sends, Shift+Enter newlines. A long draft grows the input up to
                // `INPUT_MAX_ROWS` rows and then scrolls inside it, so Send never leaves the window.
                let forge_ready = ForgeReady {
                    running: send_button_is_stop(session_ui),
                    checkpoint: row.checkpoint.is_some(),
                    session: row.session.id.0 != 0,
                };
                let ready = |command| forge_ready.allows(command);
                let key_pick =
                    session_ui
                        .assist
                        .consume_keys(ui.ctx(), &mut session_ui.draft, &ready);
                let input_font = font_regular(theme.text.base);
                let (base_height, max_height, row_height) = input_heights(ui, &input_font, c.text);
                let text_edit = egui::TextEdit::multiline(&mut session_ui.draft)
                    .id(egui::Id::unique(("composer.field", row.session.id)))
                    .desired_rows(2)
                    .hint_text(RichText::new(host.hint()).color(c.text_disabled))
                    .frame(egui::Frame::NONE)
                    .margin(INPUT_MARGIN)
                    .return_key(egui::KeyboardShortcut::new(
                        egui::Modifiers::SHIFT,
                        Key::Enter,
                    ))
                    .font(input_font)
                    .desired_width(f32::INFINITY);
                let input_room = base_height + session_ui.input_extra;
                let snap_id = ui.scope_id().with("composer-input-snap");
                let mut area = egui::ScrollArea::vertical()
                    .id_salt("composer-input")
                    .max_height(input_room)
                    .auto_shrink([false, true]);
                if let Some(offset) = ui.data_mut(|data| data.remove_temp::<f32>(snap_id)) {
                    area = area.vertical_scroll_offset(offset);
                }
                let scrolled = area.show(ui, |ui| ui.add_enabled(any_installed, text_edit));
                let content = scrolled.content_size.y;
                let wanted_extra = (content.min(max_height) - base_height).max(0.0);
                if (wanted_extra - session_ui.input_extra).abs() > 0.5 {
                    session_ui.input_extra = wanted_extra;
                    ui.ctx().request_repaint();
                }
                let idle = ui.input(|i| !i.pointer.any_down() && i.smooth_scroll_delta.y == 0.0);
                if content > max_height + 0.5 && idle {
                    let rows = (content / row_height).round();
                    let first = (scrolled.state.clamped_offset().y / row_height)
                        .round()
                        .clamp(0.0, (rows - INPUT_MAX_ROWS).max(0.0));
                    let snapped = first * row_height;
                    if (snapped - scrolled.state.clamped_offset().y).abs() > 0.5 {
                        ui.data_mut(|data| data.insert_temp(snap_id, snapped));
                        ui.ctx().request_repaint();
                    }
                }
                let response = scrolled.inner;
                session_ui
                    .assist
                    .track(ui.ctx(), &session_ui.draft, &response, &ready);
                let anchor = egui::pos2(
                    ui.min_rect().left() - theme.space.s10,
                    ui.min_rect().top() - theme.space.s10,
                );
                let shown =
                    assist::show_popup(ui.ctx(), theme, &mut session_ui.assist, anchor, width);
                let mut forge_pick = key_pick;
                if let Some(index) = shown.clicked {
                    forge_pick =
                        session_ui
                            .assist
                            .pick(ui.ctx(), &mut session_ui.draft, index, &ready);
                    response.request_focus();
                }
                if let Some(assist::Picked::Forge(command)) = forge_pick {
                    run_forge_command(command, row, engines, &mut settings, &mut output);
                }
                AgentControl::text_input("composer.input", host.hint())
                    .enabled(any_installed, NO_ENGINE_REASON)
                    .attach(ui, &response);
                if focus {
                    response.request_focus();
                }
                let composer_focused = response.has_focus();
                input_focused = composer_focused;
                ui.data_mut(|data| {
                    data.insert_temp(question::message_box_focus(), composer_focused);
                });
                if any_installed {
                    let paste_wanted = composer_focused || !ui.ctx().egui_wants_keyboard_input();
                    let incoming = images::incoming(ui.ctx(), paste_wanted);
                    for image in incoming.pasted {
                        session_ui.images.paste(
                            ui.ctx(),
                            session_ui.attachments.len(),
                            image,
                            session_id,
                        );
                    }
                    if !incoming.dropped.is_empty() {
                        session_ui
                            .images
                            .add_paths(&mut session_ui.attachments, incoming.dropped);
                    }
                    session_ui
                        .images
                        .vet_new(ui.ctx(), &mut session_ui.attachments, session_id);
                }
                let enter = composer_focused && ui.input(|i| i.key_pressed(Key::Enter));
                let shift = ui.input(|i| i.modifiers.shift);
                let working = send_button_is_stop(session_ui) || session_ui.queue.in_flight();
                if enter
                    && enter_action(shift) == EnterAction::Send
                    && !session_ui.sending
                    && !session_ui.images.pending()
                    && draft_has_content(session_ui)
                {
                    if working {
                        output.queue = true;
                    } else {
                        output.send = true;
                    }
                    // Swallow the key so no newline is inserted.
                    ui.input_mut(|i| {
                        i.consume_key(egui::Modifiers::NONE, Key::Enter);
                    });
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = if footer.compact {
                        theme.space.s4
                    } else {
                        theme.space.s6
                    };
                    let gap = ui.spacing().item_spacing.x;
                    let context_text = session_ui.context.label().filter(|_| footer.show_context);
                    let mut right_width = right_group_width(ui, theme, context_text.as_deref());
                    let plus = chip(ui, theme, "+", any_installed, None, f32::INFINITY);
                    AgentControl::button("composer.plus", "Add to message")
                        .enabled(any_installed, NO_ENGINE_REASON)
                        .attach(ui, &plus);
                    let mut insert_at = false;
                    plus_menu(&plus, theme, &mut output, &mut insert_at, session_id.0 != 0);
                    if insert_at {
                        if !session_ui.draft.is_empty()
                            && !session_ui.draft.ends_with(char::is_whitespace)
                        {
                            session_ui.draft.push(' ');
                        }
                        session_ui.draft.push('@');
                        let end = session_ui.draft.chars().count();
                        let mut state =
                            egui::TextEdit::load_state(ui.ctx(), response.id).unwrap_or_default();
                        state
                            .cursor
                            .set_char_range(Some(egui::text::CCursorRange::one(
                                egui::text::CCursor::new(end),
                            )));
                        state.store(ui.ctx(), response.id);
                        response.request_focus();
                    }

                    // One agent chip: engine, model and effort, or a Hydra pair.
                    let agent_label =
                        agent_picker::agent_chip_label(&settings, engines, pairs, footer.compact);
                    let dot = agent_picker::agent_chip_dot(&c, &settings, pairs);
                    let modes = mode_entries(engines, &settings);
                    let menu_width = ui
                        .painter()
                        .layout_no_wrap(
                            mode_menu_label(&modes),
                            font_regular(theme.text.chip),
                            c.text_2,
                        )
                        .size()
                        .x
                        + 14.0;
                    let allow_mode = approvals.as_deref().map(|approvals| {
                        approvals
                            .allow
                            .mode(row.session.project, session_id, forge_core::now_ms())
                    });
                    let his = approvals
                        .as_deref()
                        .and_then(|approvals| approvals.allow.his_of(session_id));
                    let allow_width = match (his, allow_mode) {
                        (Some(his), _) => allow::his_chip_width(ui, theme, his) + gap,
                        (None, Some(mode)) => allow::chip_width(ui, theme, mode) + gap,
                        (None, None) => 0.0,
                    };
                    let mut agent_room =
                        ui.available_width() - menu_width - allow_width - right_width - 3.0 * gap;
                    let agent_natural = crate::theme::text_width(
                        ui.painter(),
                        &agent_label,
                        font_regular(theme.text.chip),
                    ) + theme.sizes.chip_dot_small
                        + 4.0
                        + 14.0;
                    let ring_shown = !footer.compact || agent_room >= agent_natural;
                    if !ring_shown {
                        right_width -= theme.sizes.ring + gap;
                        agent_room += theme.sizes.ring + gap;
                    }
                    let agent_button = tipped_chip(
                        ui,
                        theme,
                        &agent_label,
                        any_installed,
                        Some(dot),
                        agent_room.max(theme.sizes.small_btn),
                        Some(agent_picker::agent_chip_label(
                            &settings, engines, pairs, false,
                        )),
                    );
                    AgentControl::button("composer.agent", agent_label.as_str())
                        .enabled(any_installed, NO_ENGINE_REASON)
                        .attach(ui, &agent_button);
                    if any_installed {
                        agent_picker::agent_picker(
                            &agent_button,
                            theme,
                            agent_picker::PickerData {
                                engines,
                                model_updates,
                                lists,
                                pairs,
                            },
                            &mut settings,
                            &mut output,
                        );
                    }

                    let modes = mode_entries(engines, &settings);
                    let room = ui.available_width() - allow_width - right_width - gap;
                    if segment_width(ui, theme, &modes, footer.compact) <= room {
                        mode_segment(
                            ui,
                            theme,
                            &modes,
                            &mut settings,
                            &mut output,
                            footer.compact,
                        );
                    } else {
                        mode_menu(ui, theme, &modes, &mut settings, &mut output);
                    }
                    if let Some(his) = his {
                        output.his = allow::show_his(ui, theme, his);
                    } else if let (Some(approvals), Some(mode)) = (approvals.as_deref(), allow_mode)
                    {
                        let engine = pairs.lead_spec(&settings).engine;
                        output.allow = allow::show(
                            ui,
                            theme,
                            &approvals.allow,
                            mode,
                            engine,
                            pairs.other_engine_heads(&settings),
                        );
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if footer.compact {
                            ui.spacing_mut().item_spacing.x = theme.space.s2;
                        }
                        let running = send_button_is_stop(session_ui);
                        let send_size = theme.sizes.send_btn;
                        let (rect, send) =
                            ui.allocate_exact_size(vec2(send_size, send_size), Sense::click());
                        let can_send = running
                            || (any_installed
                                && !session_ui.sending
                                && !session_ui.images.pending()
                                && !session_ui.queue.in_flight()
                                && (draft_has_content(session_ui) || session_ui.queue.held()));
                        let mic = match host {
                            Host::Assistant(mic) if !can_send && mic != Mic::None => {
                                let idle = any_installed
                                    && !session_ui.sending
                                    && !session_ui.images.pending();
                                idle.then_some(mic)
                            }
                            _ => None,
                        };
                        if let Some(mic) = mic {
                            output.talk = mic_button(ui, theme, rect, &send, mic);
                        } else if running {
                            AgentControl::button("composer.stop", "Stop")
                                .action("session.interrupt")
                                .attach(ui, &send);
                        } else {
                            let reason = if !any_installed {
                                NO_ENGINE_REASON
                            } else if session_ui.sending {
                                "a message is already sending"
                            } else if session_ui.images.pending() {
                                "an image is still being saved"
                            } else if session_ui.queue.in_flight() {
                                "the next queued message is starting"
                            } else {
                                "type a message first"
                            };
                            AgentControl::button("composer.send", "Send")
                                .action("session.send")
                                .enabled(can_send, reason)
                                .attach(ui, &send);
                        }
                        let fill = if mic.is_some() {
                            Color32::TRANSPARENT
                        } else if running {
                            c.error
                        } else if can_send {
                            c.primary_bg
                        } else {
                            c.border
                        };
                        ui.painter()
                            .circle_filled(rect.center(), send_size / 2.0, fill);
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            match (mic.is_some(), running) {
                                (true, _) => "",
                                (_, true) => "■",
                                _ => "↑",
                            },
                            font_semibold(theme.text.small),
                            theme.send_ink(can_send),
                        );
                        if send.clicked() && can_send {
                            if running {
                                output.stop = true;
                            } else if draft_has_content(session_ui) {
                                output.send = true;
                            } else {
                                output.send_queued = true;
                            }
                        }
                        let dots = ui.add(
                            egui::Button::new(RichText::new("⋯").color(c.text_muted))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE),
                        );
                        AgentControl::button("composer.menu", "Session menu").attach(ui, &dots);
                        egui::Popup::menu(&dots)
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                            .gap(4.0)
                            .frame(crate::sessions::popup_frame(theme))
                            .style(crate::sessions::menu_rows(theme))
                            .width(190.0)
                            .show_solid(&dots.ctx, |ui| {
                                let preset = ui.add_enabled(
                                    false,
                                    egui::Button::new(
                                        RichText::new("Agent: default")
                                            .font(font_regular(theme.text.dense)),
                                    ),
                                );
                                AgentControl::menu_item("composer.agent.default", "Agent: default")
                                    .disabled("agent presets are not built yet")
                                    .attach(ui, &preset);
                                session_menu_contents(ui, theme, row, engines, &mut output.menu);
                            });
                        if ring_shown || ui.available_width() >= theme.sizes.ring {
                            output.context = context::show(
                                ui,
                                theme,
                                &mut session_ui.context,
                                context_text.as_deref(),
                                running,
                            );
                        }
                    });
                });
            });
        output.frame = Some(framed.response.rect);
        if input_focused {
            ui.painter().rect_stroke(
                framed.response.rect,
                CornerRadius::same(theme.radii.r12),
                Stroke::new(1.0, c.border_focus),
                StrokeKind::Inside,
            );
        }
    });

    if output.settings_changed {
        output.settings = Some(settings);
    }
    output
}

fn queue_edit_hint(room: f32, width_of: impl Fn(&str) -> f32) -> Option<&'static str> {
    [
        "Editing · Enter saves · Esc cancels",
        "Enter saves · Esc cancels",
        "Editing",
    ]
    .into_iter()
    .find(|text| width_of(text) <= room)
}
