//! The composer's one agent chip: a single agent (its model, effort and selects) or a Hydra pair.

use crate::kit::PopupSolid;
use egui::{
    Color32, CornerRadius, CursorIcon, Frame, Margin, Pos2, Rect, Response, Role, Sense, Stroke,
    StrokeKind, Ui, WidgetInfo, vec2,
};

use forge_core::UnixMs;
use forge_core::acp::{
    AcpSelection, AgentId, AgentOrigin, AgentState, ConfigOption, ConfigValue, UserAgent,
};
use forge_core::agent::{AgentMode, EffortLevel, ModelId, SessionSettings};
use forge_core::engine::EngineKind;
use forge_core::hydra::{
    EngineSpec, HeadsConfig, HydraPair, RecipeId, builtin_recipe, builtin_recipes,
};
use forge_core::ipc::{EngineInfo, ModelInfo, ModelSource};

use crate::agent::pairs::PairBook;
use crate::agent::state::{AgentLists, effort_levels};
use crate::composer::pair::{pair_lead_supported, spec_name};
use crate::composer::{AgentRequest, ComposerOutput};
use crate::drive::AgentControl;
use crate::theme::{Colors, Theme, font_medium, font_regular};

const MENU_WIDTH: f32 = 360.0;
/// Tallest the model list grows before it scrolls (about seven rows).
const MODEL_LIST_MAX: f32 = 176.0;
const DAY_MS: UnixMs = 24 * 60 * 60 * 1000;
const MODEL_CATEGORY: &str = "model";
const EFFORT_CATEGORY: &str = "thought_level";
const MODE_CATEGORY: &str = "mode";
const REASON_MAX: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentTab {
    Single,
    Hydra,
}

pub fn opening_tab(settings: &SessionSettings) -> AgentTab {
    if settings.pair.is_some() {
        AgentTab::Hydra
    } else {
        AgentTab::Single
    }
}

pub fn engine_row_name(kind: EngineKind) -> &'static str {
    match kind {
        EngineKind::Claude => "Claude Code",
        EngineKind::Codex => "Codex",
        EngineKind::CursorAgent => "Cursor",
        EngineKind::Opencode => "OpenCode",
        EngineKind::AnthropicApi => "Anthropic API",
        EngineKind::OpenAiApi => "OpenAI API",
        EngineKind::Ollama => "Ollama",
        EngineKind::Acp => "Agent",
    }
}

fn engine_slug(kind: EngineKind) -> &'static str {
    match kind {
        EngineKind::Claude => "claude",
        EngineKind::Codex => "codex",
        EngineKind::CursorAgent => "cursor_agent",
        EngineKind::Opencode => "opencode",
        EngineKind::AnthropicApi => "anthropic_api",
        EngineKind::OpenAiApi => "openai_api",
        EngineKind::Ollama => "ollama",
        EngineKind::Acp => "acp",
    }
}

fn agent_row_id(info: &EngineInfo) -> String {
    let key = info
        .acp
        .as_ref()
        .map_or_else(|| engine_slug(info.kind), |acp| acp.agent.as_str());
    format!("composer.agent.{key}")
}

fn name_agent_row(ui: &Ui, info: &EngineInfo, active: bool, response: &Response) {
    AgentControl::button(agent_row_id(info), info_name(info))
        .selected(active)
        .enabled(info.installed, "not installed")
        .attach(ui, response);
}

fn engine_short_name(kind: EngineKind) -> &'static str {
    match kind {
        EngineKind::Claude => "Claude",
        other => engine_row_name(other),
    }
}

pub fn info_name(info: &EngineInfo) -> &str {
    info.acp
        .as_ref()
        .map_or(engine_row_name(info.kind), |acp| acp.name.as_str())
}

pub fn agent_short_name(
    engines: &[EngineInfo],
    kind: EngineKind,
    agent: Option<&AgentId>,
) -> String {
    match agent {
        Some(agent) => engines
            .iter()
            .find(|info| info.is(kind, Some(agent)))
            .and_then(|info| info.acp.as_ref())
            .map_or_else(|| agent.as_str().to_owned(), |acp| acp.name.clone()),
        None => engine_short_name(kind).to_owned(),
    }
}

pub fn session_engine<'a>(
    engines: &'a [EngineInfo],
    settings: &SessionSettings,
) -> Option<&'a EngineInfo> {
    engines
        .iter()
        .find(|info| info.is(settings.engine, settings.agent()))
}

pub fn model_name(info: Option<&EngineInfo>, model: &ModelId) -> String {
    info.and_then(|info| info.models.iter().find(|row| &row.id == model))
        .map_or_else(|| model.as_str().to_owned(), |row| row.name.clone())
}

/// The chip label: `Claude · Opus 5.5 · high` for one agent, `Hydra · Opus leads Codex ×2`
/// for a pair. `compact` drops the engine (or the recipe name) for the narrow IDE composer.
pub fn agent_chip_label(
    settings: &SessionSettings,
    engines: &[EngineInfo],
    pairs: &PairBook,
    compact: bool,
) -> String {
    if let Some(pair) = settings.pair.as_ref().and_then(builtin_recipe) {
        return if compact {
            format!("Hydra ×{} ⌄", pair.max_heads)
        } else {
            format!("Hydra · {} ⌄", pair.label)
        };
    }
    if let Some(id) = &settings.pair {
        let name = pairs.label_of(id.as_str()).unwrap_or(id.as_str());
        return if compact {
            "Hydra ⌄".to_owned()
        } else {
            format!("Hydra · {name} ⌄")
        };
    }
    let engine = agent_short_name(engines, settings.engine, settings.agent());
    let info = session_engine(engines, settings);
    let model = settings.model.as_ref().map(|model| model_name(info, model));
    let effort = settings.effort.as_ref().map(EffortLevel::as_str);
    let mut parts: Vec<&str> = Vec::new();
    if !compact || model.is_none() {
        parts.push(&engine);
    }
    match (&model, effort) {
        (Some(model), _) => parts.push(model),
        (None, Some(_)) if !compact => parts.push("default"),
        _ => {}
    }
    parts.extend(effort);
    format!("{} ⌄", parts.join(" · "))
}

/// The picked model's effort levels, else the engine's; an ACP agent's `thought_level` values.
pub fn model_efforts(info: &EngineInfo, model: Option<&ModelId>) -> Vec<EffortLevel> {
    if !info.capabilities.effort {
        return Vec::new();
    }
    if info.acp.is_some() {
        return acp_option(info, EFFORT_CATEGORY)
            .map(|option| {
                option
                    .values
                    .iter()
                    .filter_map(|value| EffortLevel::try_from(value.value.as_str()).ok())
                    .collect()
            })
            .unwrap_or_default();
    }
    let row = model.and_then(|model| info.models.iter().find(|row| &row.id == model));
    match row {
        Some(row) if !row.efforts.is_empty() => row.efforts.clone(),
        _ => effort_levels(Some(info))
            .iter()
            .filter_map(|level| EffortLevel::try_from(*level).ok())
            .collect(),
    }
}

/// Keep the current effort when the model takes it, else the model's default, else none
/// (the CLI decides).
pub fn fit_effort(
    current: Option<&EffortLevel>,
    efforts: &[EffortLevel],
    default: Option<&EffortLevel>,
) -> Option<EffortLevel> {
    current
        .filter(|level| efforts.contains(level))
        .or_else(|| default.filter(|level| efforts.contains(level)))
        .cloned()
}

pub fn filter_models<'a>(models: &'a [ModelInfo], query: &str) -> Vec<&'a ModelInfo> {
    let query = query.trim().to_lowercase();
    models
        .iter()
        .filter(|row| {
            query.is_empty()
                || row.name.to_lowercase().contains(&query)
                || row.id.as_str().to_lowercase().contains(&query)
        })
        .collect()
}

/// A typed full model id that is not in the list, so it can still be used.
pub fn typed_model(models: &[ModelInfo], query: &str) -> Option<ModelId> {
    let query = query.trim();
    if query.is_empty()
        || query.contains(char::is_whitespace)
        || models.iter().any(|row| row.id.as_str() == query)
    {
        return None;
    }
    ModelId::try_from(query.to_owned()).ok()
}

fn age_text(at_ms: UnixMs, now_ms: UnixMs) -> String {
    match (now_ms - at_ms).max(0) / DAY_MS {
        0 => "today".to_owned(),
        1 => "yesterday".to_owned(),
        n => format!("{n} days ago"),
    }
}

/// The footer line: where this engine's model list came from.
pub fn list_source_text(info: &EngineInfo, model_updates: bool, now_ms: UnixMs) -> String {
    match info.models_source {
        Some(ModelSource::Catalogue { fetched_at_ms }) => {
            let when = age_text(fetched_at_ms, now_ms);
            if model_updates {
                format!("From models.dev · {when}")
            } else {
                format!("Kept list from {when}")
            }
        }
        Some(ModelSource::Engine) => format!("From {}'s own list", info_name(info)),
        Some(ModelSource::BuiltIn) => "Forge's built-in list".to_owned(),
        None => format!("{} list comes later", info_name(info)),
    }
}

pub fn agent_source_text(info: &EngineInfo, lists: &AgentLists, now_ms: UnixMs) -> (String, bool) {
    let Some(acp) = &info.acp else {
        return (String::new(), false);
    };
    let name = &acp.name;
    if lists.is_reading(&acp.agent) {
        return (format!("Reading {name}'s list\u{2026}"), false);
    }
    if let Some(error) = lists.read_error(&acp.agent) {
        return (format!("Couldn't read {name}'s list: {error}"), true);
    }
    match &acp.state {
        AgentState::Failed { message } => (format!("Couldn't read {name}'s list: {message}"), true),
        AgentState::NotSignedIn { methods } if methods.is_empty() => {
            (format!("{name} is not signed in"), true)
        }
        AgentState::NotSignedIn { methods } => (
            format!("{name} is not signed in ({})", methods.join(", ")),
            true,
        ),
        AgentState::NotInstalled { .. } => (format!("{name} is not installed"), false),
        AgentState::Unread => (format!("{name}'s list isn't read yet"), true),
        AgentState::Ready => match acp.options_read_at_ms {
            Some(at) => (
                format!("From {name}'s own list · {}", age_text(at, now_ms)),
                false,
            ),
            None => (format!("From {name}'s own list"), false),
        },
    }
}

pub fn acp_option<'a>(info: &'a EngineInfo, category: &str) -> Option<&'a ConfigOption> {
    info.acp.as_ref().and_then(|acp| {
        acp.options.iter().find(|option| {
            option.category.as_deref() == Some(category) && !option.values.is_empty()
        })
    })
}

pub fn mode_option(info: Option<&EngineInfo>) -> Option<&ConfigOption> {
    info.and_then(|info| acp_option(info, MODE_CATEGORY))
}

pub fn mode_label(name: &str) -> &str {
    name.strip_suffix(" Permissions").unwrap_or(name)
}

pub fn forge_mode_of(value: &ConfigValue) -> AgentMode {
    let is = |word: &str| {
        value.value.eq_ignore_ascii_case(word) || value.name.eq_ignore_ascii_case(word)
    };
    if is("plan") {
        AgentMode::Plan
    } else if is("ask") {
        AgentMode::Ask
    } else {
        AgentMode::Build
    }
}

pub fn active_mode<'a>(
    option: &'a ConfigOption,
    settings: &SessionSettings,
) -> Option<&'a ConfigValue> {
    let picked = settings
        .acp
        .as_ref()
        .and_then(|acp| acp.options.get(&option.id))
        .and_then(|picked| option.values.iter().find(|value| &value.value == picked));
    picked.or_else(|| {
        let current = option
            .values
            .iter()
            .find(|value| value.value == option.current);
        current
            .filter(|value| forge_mode_of(value) == settings.mode)
            .or_else(|| {
                option
                    .values
                    .iter()
                    .find(|value| forge_mode_of(value) == settings.mode)
            })
    })
}

pub fn pick_agent_mode(settings: &mut SessionSettings, option: &ConfigOption, value: &ConfigValue) {
    pick_option(settings, &option.id, &value.value);
    settings.mode = forge_mode_of(value);
}

pub fn pick_option(settings: &mut SessionSettings, option: &str, value: &str) {
    if let Some(acp) = settings.acp.as_mut() {
        acp.options.insert(option.to_owned(), value.to_owned());
    }
}

pub fn option_value<'a>(option: &'a ConfigOption, settings: &'a SessionSettings) -> &'a str {
    settings
        .acp
        .as_ref()
        .and_then(|acp| acp.options.get(&option.id))
        .map_or(option.current.as_str(), String::as_str)
}

pub fn extra_options(info: &EngineInfo) -> Vec<&ConfigOption> {
    info.acp.as_ref().map_or_else(Vec::new, |acp| {
        acp.options
            .iter()
            .filter(|option| {
                !option.values.is_empty()
                    && !matches!(
                        option.category.as_deref(),
                        Some(MODEL_CATEGORY | EFFORT_CATEGORY | MODE_CATEGORY)
                    )
            })
            .collect()
    })
}

pub fn options_need_read(info: &EngineInfo, now_ms: UnixMs) -> bool {
    match info.acp.as_ref() {
        Some(acp) if info.installed => match acp.state {
            AgentState::Unread => true,
            AgentState::Ready => acp
                .options_read_at_ms
                .is_none_or(|at| now_ms - at >= DAY_MS),
            _ => false,
        },
        _ => false,
    }
}

pub fn in_main_list(info: &EngineInfo, settings: &SessionSettings) -> bool {
    match &info.acp {
        None => true,
        Some(acp) => {
            (info.installed && matches!(acp.state, AgentState::Ready | AgentState::Unread))
                || (settings.pair.is_none() && info.is(settings.engine, settings.agent()))
        }
    }
}

pub fn more_row_reason(info: &EngineInfo) -> String {
    let Some(acp) = &info.acp else {
        return engine_row_hint(info);
    };
    match &acp.state {
        AgentState::NotInstalled {
            runner: Some(runner),
        } => match runner.as_str() {
            "npx" => "needs Node (npx)".to_owned(),
            "uvx" => "needs uv (uvx)".to_owned(),
            other => format!("needs {other}"),
        },
        AgentState::NotInstalled { runner: None } => "not installed".to_owned(),
        AgentState::NotSignedIn { .. } => "not signed in".to_owned(),
        AgentState::Failed { message } => {
            let reason = if message.chars().count() > REASON_MAX {
                let cut: String = message.chars().take(REASON_MAX - 1).collect();
                format!("{cut}\u{2026}")
            } else {
                message.clone()
            };
            format!("couldn't read: {reason}")
        }
        AgentState::Unread | AgentState::Ready => engine_row_hint(info),
    }
}

pub fn pick_agent(settings: &mut SessionSettings, agent: AgentId) {
    settings.pair = None;
    if settings.engine != EngineKind::Acp || settings.agent() != Some(&agent) {
        settings.engine = EngineKind::Acp;
        settings.acp = Some(AcpSelection::new(agent));
        settings.model = None;
    }
}

/// The effort header hint: the model's default, or the levels it doesn't take.
pub fn effort_hint(info: &EngineInfo, model: Option<&ModelId>) -> String {
    let Some(row) = model.and_then(|model| info.models.iter().find(|row| &row.id == model)) else {
        return String::new();
    };
    if let Some(default) = &row.default_effort {
        return format!("default {}", default.as_str());
    }
    let missing: Vec<&str> = effort_levels(Some(info))
        .iter()
        .copied()
        .filter(|level| {
            !row.efforts.is_empty() && !row.efforts.iter().any(|e| e.as_str() == *level)
        })
        .collect();
    if missing.is_empty() {
        String::new()
    } else {
        format!("{} has no {}", row.name, missing.join(", "))
    }
}

pub fn pick_engine(settings: &mut SessionSettings, engine: EngineKind) {
    settings.pair = None;
    if settings.engine != engine {
        settings.engine = engine;
        settings.model = None;
        settings.acp = None;
    }
}

/// Use this model of the session engine. Turns any pair off. The effort is kept when the
/// model takes it, else it falls back to the model's default.
pub fn pick_model(
    settings: &mut SessionSettings,
    info: Option<&EngineInfo>,
    model: Option<ModelId>,
) {
    settings.pair = None;
    if let Some(info) = info {
        let efforts = model_efforts(info, model.as_ref());
        let default = model
            .as_ref()
            .and_then(|model| info.models.iter().find(|row| &row.id == model))
            .and_then(|row| row.default_effort.as_ref());
        settings.effort = fit_effort(settings.effort.as_ref(), &efforts, default);
    }
    settings.model = model;
}

pub fn pick_effort(settings: &mut SessionSettings, effort: EffortLevel) {
    settings.pair = None;
    settings.effort = Some(effort);
}

pub fn pick_pair(settings: &mut SessionSettings, recipe: RecipeId) {
    settings.pair = Some(recipe);
}

/// The second line of a pair row: `lead Claude opus · heads 2 × Codex`.
pub fn pair_row_hint(pair: &HydraPair) -> String {
    let uniform = match &pair.heads {
        HeadsConfig::Uniform(spec) => Some(spec),
        HeadsConfig::PerRole(_) => None,
    };
    pair_hint(&pair.lead, uniform, pair.max_heads)
}

pub fn pair_hint(lead: &EngineSpec, uniform: Option<&EngineSpec>, max_heads: u8) -> String {
    let lead = match &lead.model {
        Some(model) => format!("{} {}", engine_short_name(lead.engine), model.as_str()),
        None => engine_short_name(lead.engine).to_owned(),
    };
    let heads = match uniform {
        Some(spec) => format!("{max_heads} × {}", spec_name(spec)),
        None => format!("{max_heads} by role"),
    };
    format!("lead {lead} · heads {heads}")
}

/// The right-hand hint of an agent row: its version (`· ACP` for ACP agents), or why not.
pub fn engine_row_hint(info: &EngineInfo) -> String {
    let acp = info.acp.as_ref();
    match (info.installed, &info.version, acp) {
        (true, Some(version), Some(_)) => format!("{} · ACP", version_number(version)),
        (true, None, Some(_)) => "ACP".to_owned(),
        (true, Some(version), None) => version_number(version).to_owned(),
        (true, None, None) => "installed".to_owned(),
        (false, _, _) => "not installed".to_owned(),
    }
}

/// The version number out of a CLI's `--version` line: `codex-cli 0.165.0` → `0.165.0`,
/// `2.1.280 (Claude Code)` → `2.1.280`, `opencode v2.2.5` → `2.2.5`.
pub fn version_number(line: &str) -> &str {
    line.split_whitespace()
        .map(|word| word.trim_start_matches('v'))
        .find(|word| word.starts_with(|ch: char| ch.is_ascii_digit()))
        .unwrap_or(line)
}

pub fn engine_dot(colors: &Colors, kind: EngineKind) -> Color32 {
    match kind {
        EngineKind::Claude => colors.engine_claude,
        EngineKind::Codex => colors.text,
        EngineKind::Opencode | EngineKind::Acp => colors.text_muted,
        _ => colors.dot_idle,
    }
}

/// The agent chip's dot: the engine, or the pair's lead engine.
pub fn agent_chip_dot(colors: &Colors, settings: &SessionSettings, pairs: &PairBook) -> Color32 {
    engine_dot(colors, pairs.lead_spec(settings).engine)
}

fn tab_id(button: &Response) -> egui::Id {
    button.id.with("agent-tab")
}

fn search_id(button: &Response) -> egui::Id {
    button.id.with("model-search")
}

#[derive(Clone, Copy)]
pub struct PickerData<'a> {
    pub engines: &'a [EngineInfo],
    pub model_updates: bool,
    pub lists: &'a AgentLists,
    pub pairs: &'a PairBook,
}

#[derive(Clone, Debug, Default)]
struct AddForm {
    name: String,
    command: String,
    args: String,
}

fn request_read(data: PickerData<'_>, agent: &AgentId, output: &mut ComposerOutput) {
    let queued = output
        .agent_requests
        .iter()
        .any(|request| matches!(request, AgentRequest::ReadOptions(queued) if queued == agent));
    if !queued && !data.lists.is_reading(agent) {
        output
            .agent_requests
            .push(AgentRequest::ReadOptions(agent.clone()));
    }
}

/// The popup under the agent chip. Call it every frame after drawing `button`.
pub fn agent_picker(
    button: &Response,
    theme: &Theme,
    data: PickerData<'_>,
    settings: &mut SessionSettings,
    output: &mut ComposerOutput,
) {
    let id = tab_id(button);
    if button.clicked() {
        let tab = opening_tab(settings);
        button.ctx.data_mut(|data| {
            data.insert_temp(id, tab);
            data.remove_temp::<String>(search_id(button));
        });
        if settings.pair.is_none()
            && let Some(info) = session_engine(data.engines, settings)
            && let Some(acp) = &info.acp
            && data.lists.read_error(&acp.agent).is_none()
            && options_need_read(info, forge_core::now_ms())
        {
            request_read(data, &acp.agent, output);
        }
    }
    let base = button.id;
    let frame = crate::sessions::popup_frame(theme);
    egui::Popup::menu(button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(theme.space.s4)
        .frame(frame)
        .width(MENU_WIDTH)
        .show_solid(&button.ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
            ui.set_width(MENU_WIDTH - 2.0 * (theme.space.s6 + 1.0));
            let mut tab = ui
                .ctx()
                .data(|data| data.get_temp::<AgentTab>(id))
                .unwrap_or_else(|| opening_tab(settings));
            if let Some(picked) = tabs(ui, theme, tab) {
                tab = picked;
                ui.ctx().data_mut(|data| data.insert_temp(id, tab));
            }
            ui.add_space(theme.space.s4);
            let change = match tab {
                AgentTab::Single => single_tab(ui, theme, data, base, settings, output),
                AgentTab::Hydra => hydra_tab(ui, theme, data.pairs, settings, output),
            };
            match change {
                Change::None => {}
                // An engine or model pick stays open: the model, then the effort, is next.
                Change::Keep => output.settings_changed = true,
                Change::Final => {
                    output.settings_changed = true;
                    egui::Popup::close_all(ui.ctx());
                }
            }
        });
}

/// The "Single agent | Hydra" segment. Returns the tab the user clicked.
fn tabs(ui: &mut Ui, theme: &Theme, current: AgentTab) -> Option<AgentTab> {
    let c = theme.colors;
    let height = theme.sizes.small_btn + 4.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r8),
        c.panel,
        Stroke::new(1.0, c.border_strong),
        StrokeKind::Inside,
    );
    let inner = rect.shrink(2.0);
    let half = inner.width() / 2.0;
    let mut picked = None;
    for (index, (tab, label)) in [
        (AgentTab::Single, "Single agent"),
        (AgentTab::Hydra, "Hydra"),
    ]
    .into_iter()
    .enumerate()
    {
        let cell = Rect::from_min_size(
            Pos2::new(inner.left() + half * index as f32, inner.top()),
            vec2(half, inner.height()),
        );
        let response = ui.interact(
            cell,
            ui.scope_id().with(("agent-tab", label)),
            Sense::click(),
        );
        response.widget_info(|| WidgetInfo::selected(Role::Tab, true, tab == current, label));
        let tab_id = match tab {
            AgentTab::Single => "composer.agent.tab.single",
            AgentTab::Hydra => "composer.agent.tab.hydra",
        };
        AgentControl::tab(tab_id, label)
            .selected(tab == current)
            .attach(ui, &response);
        let active = tab == current;
        if active {
            ui.painter()
                .rect_filled(cell, CornerRadius::same(theme.radii.r6), c.border_strong);
        }
        let color = if active {
            c.text_strong
        } else if response.hovered() {
            c.text
        } else {
            c.text_muted
        };
        ui.painter().text(
            cell.center(),
            egui::Align2::CENTER_CENTER,
            label,
            font_medium(theme.text.dense),
            color,
        );
        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if response.clicked() && !active {
            picked = Some(tab);
        }
    }
    picked
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    None,
    /// The engine or model changed; the popup stays open for the next choice.
    Keep,
    /// An effort or pair was picked (or a model of an engine without effort); it closes.
    Final,
}

fn single_tab(
    ui: &mut Ui,
    theme: &Theme,
    data: PickerData<'_>,
    base: egui::Id,
    settings: &mut SessionSettings,
    output: &mut ComposerOutput,
) -> Change {
    let c = theme.colors;
    let search = base.with("model-search");
    let single = settings.pair.is_none();
    let now = forge_core::now_ms();
    let mut changed = Change::None;
    let (main, more): (Vec<&EngineInfo>, Vec<&EngineInfo>) = data
        .engines
        .iter()
        .partition(|info| in_main_list(info, settings));
    for info in &main {
        let active = single && info.is(settings.engine, settings.agent());
        let user = is_user_agent(info);
        let usable = matches!(
            info.acp.as_ref().map(|acp| &acp.state),
            None | Some(AgentState::Ready | AgentState::Unread)
        );
        let hint = if usable {
            engine_row_hint(info)
        } else {
            more_row_reason(info)
        };
        let response = line_row(
            ui,
            theme,
            LineRow {
                dot: Some(engine_dot(&c, info.kind)),
                mark: false,
                title: info_name(info),
                right: &hint,
                mono_right: false,
                active,
                enabled: info.installed,
                right_inset: if user { REMOVE_WIDTH } else { 0.0 },
            },
        );
        name_agent_row(ui, info, active, &response);
        if user && remove_button(ui, theme, response.rect, info_name(info)) {
            remove_agent(info, output);
        } else if response.clicked() && info.installed && !active {
            pick_row(info, data, settings, output, now);
            ui.ctx().data_mut(|data| data.remove_temp::<String>(search));
            changed = Change::Keep;
        }
    }
    if more_section(ui, theme, data, base, &more, settings, output, now) {
        ui.ctx().data_mut(|data| data.remove_temp::<String>(search));
        changed = Change::Keep;
    }
    let Some(info) = session_engine(data.engines, settings).filter(|info| info.installed) else {
        return changed;
    };

    if info.acp.is_none() || !info.models.is_empty() {
        let picked_model = model_section(ui, theme, info, search, single, settings, &mut changed);
        let efforts = model_efforts(info, settings.model.as_ref());
        if efforts.is_empty() {
            if picked_model {
                changed = Change::Final;
            }
        } else {
            effort_section(ui, theme, info, &efforts, single, settings, &mut changed);
        }
    }
    for option in extra_options(info) {
        divider(ui, theme);
        section_label_inline(ui, theme, &option.name);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            ui.add_space(theme.space.s4);
            let current = option_value(option, settings).to_owned();
            for value in &option.values {
                let on = single && current == value.value;
                let chip = fit_chip(ui, theme, &value.name, on);
                AgentControl::button(
                    format!("composer.option.{}.{}", option.id, value.value),
                    value.name.as_str(),
                )
                .selected(on)
                .attach(ui, &chip);
                let chip = match &value.description {
                    Some(description) => chip.on_hover_text(description),
                    None => chip,
                };
                if chip.clicked() && !on {
                    pick_option(settings, &option.id, &value.value);
                    if changed == Change::None {
                        changed = Change::Keep;
                    }
                }
            }
        });
    }

    divider(ui, theme);
    footer(ui, theme, data, info, now, output);
    changed
}

const REMOVE_WIDTH: f32 = 22.0;

fn is_user_agent(info: &EngineInfo) -> bool {
    info.acp
        .as_ref()
        .is_some_and(|acp| acp.origin == AgentOrigin::User)
}

fn remove_agent(info: &EngineInfo, output: &mut ComposerOutput) {
    if let Some(acp) = &info.acp {
        output
            .agent_requests
            .push(AgentRequest::Remove(acp.agent.clone()));
    }
}

fn pick_row(
    info: &EngineInfo,
    data: PickerData<'_>,
    settings: &mut SessionSettings,
    output: &mut ComposerOutput,
    now: UnixMs,
) {
    let default = match &info.acp {
        Some(acp) => {
            pick_agent(settings, acp.agent.clone());
            if options_need_read(info, now) {
                request_read(data, &acp.agent, output);
            }
            acp_option(info, EFFORT_CATEGORY)
                .and_then(|option| EffortLevel::try_from(option.current.as_str()).ok())
        }
        None => {
            pick_engine(settings, info.kind);
            None
        }
    };
    let efforts = model_efforts(info, None);
    settings.effort = fit_effort(settings.effort.as_ref(), &efforts, default.as_ref());
}

#[allow(clippy::too_many_arguments)]
fn more_section(
    ui: &mut Ui,
    theme: &Theme,
    data: PickerData<'_>,
    base: egui::Id,
    more: &[&EngineInfo],
    settings: &mut SessionSettings,
    output: &mut ComposerOutput,
    now: UnixMs,
) -> bool {
    let c = theme.colors;
    let open_id = base.with("more-agents");
    let form_id = base.with("add-agent");
    let open = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(open_id))
        .unwrap_or(false);
    let label = if more.is_empty() {
        "More agents".to_owned()
    } else {
        format!("More agents (ACP registry, {})", more.len())
    };
    let toggle = plain_row(
        ui,
        theme,
        PlainRow {
            title: &label,
            right: if open { "\u{2303}" } else { "\u{2304}" },
            indent: 25.0,
            title_color: c.text_muted,
            enabled: true,
            right_inset: 0.0,
        },
    );
    AgentControl::button("composer.agent.more", label.as_str())
        .selected(open)
        .attach(ui, &toggle);
    if toggle.clicked() {
        ui.ctx().data_mut(|data| data.insert_temp(open_id, !open));
    }
    if !open {
        return false;
    }
    let mut picked = false;
    for info in more {
        let user = is_user_agent(info);
        let reason = more_row_reason(info);
        let response = plain_row(
            ui,
            theme,
            PlainRow {
                title: info_name(info),
                right: &reason,
                indent: 25.0,
                title_color: c.text_muted,
                enabled: info.installed,
                right_inset: if user { REMOVE_WIDTH } else { 0.0 },
            },
        );
        name_agent_row(ui, info, false, &response);
        if user && remove_button(ui, theme, response.rect, info_name(info)) {
            remove_agent(info, output);
        } else if response.clicked() && info.installed {
            pick_row(info, data, settings, output, now);
            picked = true;
        }
    }
    let mut form = ui.ctx().data(|data| data.get_temp::<AddForm>(form_id));
    let add = plain_row(
        ui,
        theme,
        PlainRow {
            title: "Add agent by command\u{2026}",
            right: "",
            indent: 25.0,
            title_color: c.text_2,
            enabled: true,
            right_inset: 0.0,
        },
    );
    AgentControl::button("composer.agent.add.open", "Add agent by command\u{2026}")
        .selected(form.is_some())
        .attach(ui, &add);
    if add.clicked() {
        form = match form {
            Some(_) => None,
            None => Some(AddForm::default()),
        };
    }
    if let Some(mut draft) = form.take() {
        let mut keep = true;
        ui.horizontal(|ui| {
            ui.add_space(25.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 4.0);
                form_field(
                    ui,
                    theme,
                    &mut draft.name,
                    "Name",
                    "composer.agent.add.name",
                );
                form_field(
                    ui,
                    theme,
                    &mut draft.command,
                    "Command",
                    "composer.agent.add.command",
                );
                form_field(
                    ui,
                    theme,
                    &mut draft.args,
                    "Args",
                    "composer.agent.add.args",
                );
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let ready = !draft.name.trim().is_empty() && !draft.command.trim().is_empty();
                    let add = ui.add_enabled(
                        ready,
                        egui::Button::new(
                            egui::RichText::new("Add")
                                .size(theme.text.chip)
                                .color(c.text_strong),
                        )
                        .fill(c.border_strong)
                        .corner_radius(CornerRadius::same(theme.radii.r6)),
                    );
                    AgentControl::button("composer.agent.add", "Add")
                        .enabled(ready, "name and command are required")
                        .protected()
                        .attach(ui, &add);
                    if add.clicked() {
                        output.agent_requests.push(AgentRequest::Add(UserAgent {
                            name: draft.name.trim().to_owned(),
                            command: draft.command.trim().to_owned(),
                            args: draft.args.split_whitespace().map(str::to_owned).collect(),
                        }));
                        keep = false;
                    }
                    let cancel = ui.add(
                        egui::Button::new(
                            egui::RichText::new("Cancel")
                                .size(theme.text.chip)
                                .color(c.text_2),
                        )
                        .fill(Color32::TRANSPARENT)
                        .corner_radius(CornerRadius::same(theme.radii.r6)),
                    );
                    AgentControl::button("composer.agent.add.cancel", "Cancel").attach(ui, &cancel);
                    if cancel.clicked() {
                        keep = false;
                    }
                });
            });
        });
        if keep {
            form = Some(draft);
        }
    }
    ui.ctx().data_mut(|data| match form {
        Some(form) => {
            data.insert_temp(form_id, form);
        }
        None => {
            data.remove_temp::<AddForm>(form_id);
        }
    });
    if let Some(error) = &data.lists.add_error {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(25.0);
            ui.label(
                egui::RichText::new(format!("Couldn't change the agent list: {error}"))
                    .size(theme.text.meta)
                    .color(c.error),
            );
        });
    }
    picked
}

fn form_field(ui: &mut Ui, theme: &Theme, text: &mut String, hint: &str, agent_id: &str) {
    let c = theme.colors;
    Frame::new()
        .fill(c.bg)
        .stroke(Stroke::new(1.0, c.border_strong))
        .corner_radius(CornerRadius::same(theme.radii.r6))
        .inner_margin(Margin::symmetric(6, 3))
        .show(ui, |ui| {
            let edit = egui::TextEdit::singleline(text)
                .hint_text(egui::RichText::new(hint).color(c.text_muted))
                .font(font_regular(theme.text.chip))
                .frame(Frame::NONE)
                .desired_width(MENU_WIDTH - 80.0);
            let response = ui.add(edit);
            let value = text.clone();
            response.widget_info(|| WidgetInfo::text_edit(true, "", &value, hint));
            AgentControl::text_input(agent_id, hint).attach(ui, &response);
        });
}

fn model_section(
    ui: &mut Ui,
    theme: &Theme,
    info: &EngineInfo,
    search: egui::Id,
    single: bool,
    settings: &mut SessionSettings,
    changed: &mut Change,
) -> bool {
    let c = theme.colors;
    divider(ui, theme);
    let mut query = ui
        .ctx()
        .data(|data| data.get_temp::<String>(search))
        .unwrap_or_default();
    ui.horizontal(|ui| {
        section_label_inline(ui, theme, "Model");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(theme.space.s4);
            Frame::new()
                .fill(c.bg)
                .stroke(Stroke::new(1.0, c.border_strong))
                .corner_radius(CornerRadius::same(theme.radii.r6))
                .inner_margin(Margin::symmetric(6, 3))
                .show(ui, |ui| {
                    let edit = egui::TextEdit::singleline(&mut query)
                        .hint_text(egui::RichText::new("Search").color(c.text_muted))
                        .font(font_regular(theme.text.chip))
                        .frame(Frame::NONE)
                        .desired_width(120.0);
                    let response = ui.add(edit);
                    response
                        .widget_info(|| WidgetInfo::text_edit(true, "", &query, "Search models"));
                    AgentControl::text_input("composer.model.search", "Search models")
                        .attach(ui, &response);
                });
        });
    });
    ui.ctx()
        .data_mut(|data| data.insert_temp(search, query.clone()));

    let shown = filter_models(&info.models, &query);
    let typed = typed_model(&info.models, &query);
    let picked = settings.model.clone();
    let default_hint = if info.acp.is_some() {
        "the agent picks"
    } else {
        "the CLI picks"
    };
    let mut pick: Option<Option<ModelId>> = None;
    egui::ScrollArea::vertical()
        .id_salt("agent-models")
        .max_height(MODEL_LIST_MAX)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 1.0);
            if query.trim().is_empty() {
                let active = single && picked.is_none();
                let row = line_row(
                    ui,
                    theme,
                    LineRow {
                        dot: None,
                        mark: active,
                        title: "Default",
                        right: default_hint,
                        mono_right: false,
                        active,
                        enabled: true,
                        right_inset: 0.0,
                    },
                );
                AgentControl::button("composer.model.default", "Default")
                    .selected(active)
                    .attach(ui, &row);
                if row.clicked() {
                    pick = Some(None);
                }
            }
            for model in &shown {
                let slot = info
                    .models
                    .iter()
                    .position(|candidate| candidate.id == model.id)
                    .unwrap_or_default();
                let active = single && picked.as_ref() == Some(&model.id);
                let row = line_row(
                    ui,
                    theme,
                    LineRow {
                        dot: None,
                        mark: active,
                        title: &model.name,
                        right: model.id.as_str(),
                        mono_right: true,
                        active,
                        enabled: true,
                        right_inset: 0.0,
                    },
                );
                AgentControl::button(format!("composer.model:{slot}"), model.name.as_str())
                    .selected(active)
                    .attach(ui, &row);
                if row.clicked() {
                    pick = Some(Some(model.id.clone()));
                }
            }
            if let Some(model) = &typed {
                let title = format!("Use \u{201c}{}\u{201d}", model.as_str());
                let row = line_row(
                    ui,
                    theme,
                    LineRow {
                        dot: None,
                        mark: false,
                        title: &title,
                        right: "full model id",
                        mono_right: false,
                        active: false,
                        enabled: true,
                        right_inset: 0.0,
                    },
                );
                AgentControl::button("composer.model.typed", title.as_str()).attach(ui, &row);
                if row.clicked() {
                    pick = Some(Some(model.clone()));
                }
            } else if shown.is_empty() && !query.trim().is_empty() {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new("No model matches.")
                        .size(theme.text.meta)
                        .color(c.text_muted),
                );
            }
        });
    let picked_model = pick.is_some();
    if let Some(model) = pick {
        let same = single && settings.model == model;
        pick_model(settings, Some(info), model);
        if !same || *changed == Change::None {
            *changed = Change::Keep;
        }
    }
    picked_model
}

fn effort_section(
    ui: &mut Ui,
    theme: &Theme,
    info: &EngineInfo,
    efforts: &[EffortLevel],
    single: bool,
    settings: &mut SessionSettings,
    changed: &mut Change,
) {
    let c = theme.colors;
    divider(ui, theme);
    let label = acp_option(info, EFFORT_CATEGORY)
        .map_or_else(|| "Effort".to_owned(), |option| option.name.clone());
    ui.horizontal(|ui| {
        section_label_inline(ui, theme, &label);
        let hint = effort_hint(info, settings.model.as_ref());
        if !hint.is_empty() {
            ui.label(
                egui::RichText::new(hint)
                    .size(theme.text.meta)
                    .color(c.text_muted),
            );
        }
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
        ui.add_space(theme.space.s4);
        let gaps = 4.0 * (efforts.len() as f32 - 1.0) + 2.0 * theme.space.s4;
        let width = ((ui.available_width() - gaps) / efforts.len() as f32).max(36.0);
        for level in efforts {
            let on = single && settings.effort.as_ref() == Some(level);
            let chip = model_chip(ui, theme, level.as_str(), on, width);
            AgentControl::button(
                format!("composer.effort.{}", level.as_str()),
                level.as_str(),
            )
            .selected(on)
            .attach(ui, &chip);
            if chip.clicked() {
                pick_effort(settings, level.clone());
                *changed = Change::Final;
            }
        }
    });
}

fn footer(
    ui: &mut Ui,
    theme: &Theme,
    data: PickerData<'_>,
    info: &EngineInfo,
    now: UnixMs,
    output: &mut ComposerOutput,
) {
    let c = theme.colors;
    let (source, retry) = match &info.acp {
        Some(_) => agent_source_text(info, data.lists, now),
        None => (list_source_text(info, data.model_updates, now), false),
    };
    if retry {
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(source.as_str())
                        .size(theme.text.meta)
                        .color(c.text_muted),
                )
                .wrap(),
            );
        });
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        ui.add_space(8.0);
        if retry {
            let link = ui.link(
                egui::RichText::new("Retry")
                    .size(theme.text.meta)
                    .color(c.text),
            );
            AgentControl::link("composer.agent.retry", "Retry").attach(ui, &link);
            if link.clicked()
                && let Some(acp) = &info.acp
            {
                request_read(data, &acp.agent, output);
            }
        } else {
            ui.label(
                egui::RichText::new(source.as_str())
                    .size(theme.text.meta)
                    .color(c.text_muted),
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(8.0);
            let updates = switch(ui, theme, data.model_updates, "Update model lists");
            AgentControl::switch("composer.model_updates", "Update model lists")
                .selected(data.model_updates)
                .protected()
                .attach(ui, &updates);
            if updates.clicked() {
                output.model_updates = Some(!data.model_updates);
            }
            ui.label(
                egui::RichText::new("Update model lists")
                    .size(theme.text.meta)
                    .color(c.text_2),
            );
        });
    });
}

/// The built-in pairs, the user's pairs, then the "Manage pairs…" row.
fn hydra_tab(
    ui: &mut Ui,
    theme: &Theme,
    pairs: &PairBook,
    settings: &mut SessionSettings,
    output: &mut ComposerOutput,
) -> Change {
    let mut changed = Change::None;
    let preselected = |id: &str, settings: &SessionSettings| {
        settings.pair.is_none() && pairs.default_id() == Some(id)
    };
    let built_in: Vec<&HydraPair> = builtin_recipes()
        .iter()
        .filter(|pair| !pairs.is_removed(pair.id.as_str()))
        .collect();
    if built_in.is_empty() && pairs.user_rows().next().is_none() {
        row(
            ui,
            theme,
            None,
            "No pairs",
            "add one in Settings",
            false,
            false,
        );
    }
    for pair in built_in {
        let supported = pair_lead_supported(pair.lead.engine);
        let active =
            settings.pair.as_ref() == Some(&pair.id) || preselected(pair.id.as_str(), settings);
        let hint = if supported {
            pair_row_hint(pair)
        } else {
            "Cursor can't lead a pair yet".to_owned()
        };
        let response = row(ui, theme, None, &pair.label, &hint, active, supported);
        AgentControl::button(
            format!("composer.pair.{}", pair.id.as_str()),
            pair.label.as_str(),
        )
        .selected(active)
        .enabled(supported, "this engine cannot lead a pair yet")
        .attach(ui, &response);
        if response.clicked() && supported && settings.pair.as_ref() != Some(&pair.id) {
            pick_pair(settings, pair.id.clone());
            changed = Change::Final;
        }
    }
    for saved in pairs.user_rows() {
        let Ok(id) = RecipeId::try_from(saved.id.as_str()) else {
            continue;
        };
        let active = settings.pair.as_ref() == Some(&id) || preselected(&saved.id, settings);
        let hint = pair_hint(&saved.lead_spec, saved.uniform_heads(), saved.max_heads);
        let response = row(ui, theme, None, &saved.label, &hint, active, true);
        AgentControl::button(format!("composer.pair.{}", saved.id), saved.label.as_str())
            .selected(active)
            .attach(ui, &response);
        if response.clicked() && settings.pair.as_ref() != Some(&id) {
            pick_pair(settings, id);
            changed = Change::Final;
        }
    }
    divider(ui, theme);
    let manage = row(
        ui,
        theme,
        None,
        "Manage pairs…",
        "opens Settings",
        false,
        true,
    );
    AgentControl::button("composer.pair.manage", "Manage pairs…").attach(ui, &manage);
    if manage.clicked() {
        output.open_pairs = true;
        egui::Popup::close_all(ui.ctx());
    }
    changed
}

/// One two-line popup row: optional dot, title, hint, and a check mark when active.
fn row(
    ui: &mut Ui,
    theme: &Theme,
    dot: Option<Color32>,
    title: &str,
    hint: &str,
    active: bool,
    enabled: bool,
) -> Response {
    let c = theme.colors;
    let t = theme.text;
    let height = (t.dense * t.line + t.meta * t.line + 10.0).round();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), sense);
    response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, active, title));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let hovered = enabled && response.hovered();
    if active {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.border_strong);
    } else if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.hover_strong);
    }
    let (title_color, hint_color) = if !enabled {
        (c.text_disabled, c.text_disabled)
    } else if active || hovered {
        (c.text_strong, c.text_muted)
    } else {
        (c.text_2, c.text_muted)
    };
    let mut x = rect.left() + 8.0;
    if let Some(dot) = dot {
        let dot = if enabled { dot } else { c.dot_idle };
        ui.painter()
            .circle_filled(Pos2::new(x + 4.0, rect.center().y), 4.0, dot);
        x += 17.0;
    }
    let painter = ui.painter();
    painter.text(
        Pos2::new(x, rect.top() + 5.0),
        egui::Align2::LEFT_TOP,
        title,
        font_regular(t.dense),
        title_color,
    );
    painter.text(
        Pos2::new(x, rect.bottom() - 5.0),
        egui::Align2::LEFT_BOTTOM,
        hint,
        font_regular(t.meta),
        hint_color,
    );
    if active {
        painter.text(
            Pos2::new(rect.right() - 8.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            "✓",
            font_regular(t.meta),
            c.text_muted,
        );
    }
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

fn model_chip(ui: &mut Ui, theme: &Theme, label: &str, picked: bool, width: f32) -> Response {
    let c = theme.colors;
    let size = vec2(width, theme.sizes.small_btn - 2.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, picked, label));
    let fill = if picked {
        c.border_strong
    } else if response.hovered() {
        c.hover_strong
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r6),
        fill,
        Stroke::new(1.0, c.border_strong),
        StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        font_regular(theme.text.chip),
        if picked { c.text_strong } else { c.text_2 },
    );
    response.on_hover_cursor(CursorIcon::PointingHand)
}

struct LineRow<'a> {
    dot: Option<Color32>,
    /// A check mark column on the left (model rows).
    mark: bool,
    title: &'a str,
    /// Right-aligned muted text: the version or the model id.
    right: &'a str,
    mono_right: bool,
    active: bool,
    enabled: bool,
    right_inset: f32,
}

/// One single-line popup row: optional dot or check column, title, right-aligned hint.
fn line_row(ui: &mut Ui, theme: &Theme, row: LineRow<'_>) -> Response {
    let c = theme.colors;
    let t = theme.text;
    let height = (t.dense * t.line + 8.0).round();
    let sense = if row.enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), sense);
    response.widget_info(|| WidgetInfo::selected(Role::Button, row.enabled, row.active, row.title));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let hovered = row.enabled && response.hovered();
    if row.active {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.border_strong);
    } else if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.hover_strong);
    }
    let title_color = if !row.enabled {
        c.text_disabled
    } else if row.active || hovered {
        c.text_strong
    } else {
        c.text_2
    };
    let hint_color = if row.enabled {
        c.text_muted
    } else {
        c.text_disabled
    };
    let painter = ui.painter();
    let mut x = rect.left() + 8.0;
    if let Some(dot) = row.dot {
        let dot = if row.enabled { dot } else { c.dot_idle };
        painter.circle_filled(Pos2::new(x + 4.0, rect.center().y), 4.0, dot);
        x += 17.0;
    } else {
        if row.mark {
            painter.text(
                Pos2::new(x, rect.center().y),
                egui::Align2::LEFT_CENTER,
                "\u{2713}",
                font_regular(t.meta),
                c.text,
            );
        }
        x += 16.0;
    }
    let right_font = if row.mono_right {
        egui::FontId::monospace(t.meta - 0.5)
    } else {
        font_regular(t.meta)
    };
    let right_edge = rect.right() - 8.0 - row.right_inset;
    let title = painter.layout_no_wrap(row.title.to_owned(), font_regular(t.dense), title_color);
    let right = painter.layout_no_wrap(row.right.to_owned(), right_font.clone(), hint_color);
    let (title_width, right_width) = fit_pair(title.size().x, right.size().x, right_edge - x);
    let title = if title_width < title.size().x {
        truncated(
            painter,
            row.title,
            font_regular(t.dense),
            title_color,
            title_width,
        )
    } else {
        title
    };
    let right = if right_width < right.size().x {
        truncated(painter, row.right, right_font, hint_color, right_width)
    } else {
        right
    };
    let cut = title.elided || right.elided;
    painter.galley(
        Pos2::new(x, rect.center().y - title.size().y / 2.0),
        title,
        title_color,
    );
    painter.galley(
        Pos2::new(
            right_edge - right.size().x,
            rect.center().y - right.size().y / 2.0,
        ),
        right,
        hint_color,
    );
    let response = if cut {
        response.on_hover_text(format!("{}\n{}", row.title, row.right))
    } else {
        response
    };
    if row.enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

const PAIR_GAP: f32 = 12.0;
const HINT_SHARE: f32 = 0.45;

fn fit_pair(title: f32, right: f32, room: f32) -> (f32, f32) {
    if title + PAIR_GAP + right <= room {
        return (title, right);
    }
    let right = right
        .min((room - PAIR_GAP - title).max(room * HINT_SHARE))
        .max(0.0);
    ((room - PAIR_GAP - right).max(0.0), right)
}

fn truncated(
    painter: &egui::Painter,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    painter.layout_job(job)
}

struct PlainRow<'a> {
    title: &'a str,
    right: &'a str,
    indent: f32,
    title_color: Color32,
    enabled: bool,
    right_inset: f32,
}

fn plain_row(ui: &mut Ui, theme: &Theme, row: PlainRow<'_>) -> Response {
    let c = theme.colors;
    let t = theme.text;
    let height = (t.dense * t.line + 6.0).round();
    let sense = if row.enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, row.enabled, row.title));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let hovered = row.enabled && response.hovered();
    if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.hover_strong);
    }
    let painter = ui.painter();
    painter.text(
        Pos2::new(rect.left() + row.indent, rect.center().y),
        egui::Align2::LEFT_CENTER,
        row.title,
        font_regular(t.dense - 0.5),
        if hovered {
            c.text_strong
        } else {
            row.title_color
        },
    );
    painter.text(
        Pos2::new(rect.right() - 8.0 - row.right_inset, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        row.right,
        font_regular(t.meta - 0.5),
        c.text_muted,
    );
    if row.enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

fn remove_button(ui: &mut Ui, theme: &Theme, row: Rect, name: &str) -> bool {
    let c = theme.colors;
    let rect = Rect::from_center_size(
        Pos2::new(row.right() - REMOVE_WIDTH / 2.0, row.center().y),
        vec2(REMOVE_WIDTH - 4.0, row.height() - 4.0),
    );
    let response = ui.interact(
        rect,
        ui.scope_id().with(("remove-agent", name)),
        Sense::click(),
    );
    let label = format!("Remove {name}");
    AgentControl::button(format!("composer.agent.remove:{name}"), label.as_str())
        .protected()
        .attach(ui, &response);
    let hovered = response.hovered();
    if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r6), c.hover_strong);
    }
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "\u{d7}",
        font_regular(theme.text.dense),
        if hovered { c.text_strong } else { c.text_muted },
    );
    response.on_hover_text(label).clicked()
}

fn fit_chip(ui: &mut Ui, theme: &Theme, label: &str, picked: bool) -> Response {
    let width = ui
        .painter()
        .layout_no_wrap(
            label.to_owned(),
            font_regular(theme.text.chip),
            theme.colors.text_2,
        )
        .size()
        .x
        + 20.0;
    model_chip(ui, theme, label, picked, width)
}

/// A small on/off switch (30 x 18), Claude orange when on.
fn switch(ui: &mut Ui, theme: &Theme, on: bool, label: &str) -> Response {
    let c = theme.colors;
    let (rect, response) = ui.allocate_exact_size(vec2(30.0, 18.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Switch, true, on, label));
    let fill = if on { c.engine_claude } else { c.dot_idle };
    ui.painter().rect_filled(rect, CornerRadius::same(9), fill);
    let knob_x = if on {
        rect.right() - 9.0
    } else {
        rect.left() + 9.0
    };
    ui.painter()
        .circle_filled(Pos2::new(knob_x, rect.center().y), 7.0, c.text_strong);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

fn divider(ui: &mut Ui, theme: &Theme) {
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), 1.0 + 2.0 * theme.space.s6),
        Sense::hover(),
    );
    let y = rect.center().y;
    ui.painter().hline(
        (rect.left() + theme.space.s4)..=(rect.right() - theme.space.s4),
        y,
        Stroke::new(1.0, theme.colors.border_strong),
    );
}

/// A section label sized to its text, for a header row that has more on the right.
fn section_label_inline(ui: &mut Ui, theme: &Theme, text: &str) {
    let font = crate::theme::font_semibold(theme.text.micro);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, theme.colors.text_muted);
    let height = (theme.text.micro * theme.text.line).round() + 6.0;
    let (rect, _) = ui.allocate_exact_size(vec2(galley.size().x + 8.0, height), Sense::hover());
    ui.painter().galley(
        Pos2::new(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0),
        galley,
        theme.colors.text_muted,
    );
}
