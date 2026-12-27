use egui::{Rect, RichText, Ui, UiBuilder, pos2};
use forge_core::ipc::{EngineInfo, PersonTarget};
use forge_core::settings_pages::{PageInfo, SETTINGS_PAGES, SETTINGS_SECTIONS, SettingsSection};
use forge_core::{Event, ProjectId, SessionId};

use crate::agent::port::PortConnection;
use crate::agent::{AgentPort, PortCommandId, PortEvent, PortOutcome};
use crate::drive::mark::scroll_bars;
use crate::ide::LayoutMode;
use crate::kit::{Block, gap};
use crate::shell::{Goto, Toast};
use crate::theme::{Theme, font_regular, font_semibold};

pub mod agent_tools;
pub mod agents;
pub mod appearance;
pub mod automations;
pub mod code_index;
pub mod engines;
pub mod general;
pub mod install_map;
pub mod kit;
pub mod mcp;
pub mod outline;
mod parts;
pub mod permissions;
pub mod plan_usage;
pub mod plugin_consent;
pub mod plugins;
pub mod remote;
pub mod search;
pub mod skill_import;
pub mod skills;
pub mod updates;
pub mod vault;

pub struct Cx<'a> {
    pub theme: &'a Theme,
    pub project: Option<ProjectId>,
    pub person: PersonTarget,
    pub engines: &'a [EngineInfo],
    pub goto: &'a mut Option<Goto>,
    pub toast: &'a mut Option<Toast>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Page {
    #[default]
    General,
    Appearance,
    Engines,
    Agents,
    Skills,
    Mcp,
    Plugins,
    Permissions,
    CodeIndex,
    AgentTools,
    Vault,
    PlanUsage,
    InstallMap,
    Automations,
    Remote,
    Updates,
}

impl Page {
    pub const ALL: [Page; 16] = [
        Page::General,
        Page::Appearance,
        Page::Engines,
        Page::Agents,
        Page::Skills,
        Page::Mcp,
        Page::Plugins,
        Page::Permissions,
        Page::CodeIndex,
        Page::AgentTools,
        Page::Vault,
        Page::PlanUsage,
        Page::InstallMap,
        Page::Automations,
        Page::Remote,
        Page::Updates,
    ];

    pub fn info(self) -> &'static PageInfo {
        &SETTINGS_PAGES[self as usize]
    }

    pub fn title(self) -> &'static str {
        self.info().title
    }

    pub fn summary(self) -> &'static str {
        self.info().summary
    }

    pub fn slug(self) -> &'static str {
        self.info().slug
    }

    pub fn section(self) -> &'static SettingsSection {
        SETTINGS_SECTIONS
            .iter()
            .find(|section| section.parts.contains(&self.slug()))
            .unwrap_or(&SETTINGS_SECTIONS[0])
    }

    pub fn from_slug(slug: &str) -> Option<Page> {
        let info = forge_core::settings_pages::page(slug)?;
        Page::ALL.into_iter().find(|page| page.slug() == info.slug)
    }

    pub fn later(self) -> Option<&'static str> {
        None
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BackTarget {
    pub mode: LayoutMode,
    pub session: Option<SessionId>,
    pub title: Option<String>,
}

fn resolve_page(name: &str) -> Option<Page> {
    let key = |text: &str| -> String {
        text.chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_lowercase()
    };
    let wanted = key(name);
    Page::from_slug(&wanted).or_else(|| {
        Page::ALL
            .into_iter()
            .find(|page| key(page.slug()) == wanted || key(page.title()) == wanted)
    })
}

pub fn open_at(state: &mut SettingsState, page: Option<&str>, query: Option<&str>) {
    if let Some(page) = page.and_then(resolve_page) {
        state.page = page;
    }
    if let Some(query) = query {
        state.search = query.to_owned();
    }
}

#[derive(Default)]
pub struct SettingsState {
    pub outline: outline::Outline,
    pub page: Page,
    pub general: general::State,
    pub appearance: appearance::State,
    pub engines: engines::State,
    pub agents: agents::State,
    pub skills: skills::State,
    pub mcp: mcp::State,
    pub plugins: plugins::State,
    pub permissions: permissions::State,
    pub code_index: code_index::State,
    pub agent_tools: agent_tools::State,
    pub vault: vault::State,
    pub plan_usage: plan_usage::State,
    pub install_map: install_map::State,
    pub automations: automations::State,
    pub remote: remote::State,
    pub updates: updates::State,
    pub search: String,
    pub back: Option<BackTarget>,
}

impl SettingsState {
    pub fn on_port_event(&mut self, port_event: &PortEvent) {
        match port_event {
            PortEvent::Command { id, result, .. } => self.apply(*id, result),
            PortEvent::Daemon(daemon_event) => self.event(daemon_event),
            PortEvent::Connection(PortConnection::Connected { .. }) => self.reconnected(),
            PortEvent::Connection(_)
            | PortEvent::TerminalData { .. }
            | PortEvent::TerminalDropped { .. } => {}
        }
    }

    /// Send what a page still has to send after an answer, on screen or not.
    pub fn flush(&mut self, port: &mut dyn AgentPort) {
        self.agents.flush(port);
    }

    pub fn background_busy(&self) -> bool {
        general::measuring(&self.general)
    }

    fn reconnected(&mut self) {
        general::reconnected(&mut self.general);
        self.appearance.reconnected();
        mcp::reconnected(&mut self.mcp);
        plugins::reconnected(&mut self.plugins);
        code_index::reconnected(&mut self.code_index);
        agent_tools::reconnected(&mut self.agent_tools);
        vault::reconnected(&mut self.vault);
        install_map::reconnected(&mut self.install_map);
        automations::reconnected(&mut self.automations);
        remote::reconnected(&mut self.remote);
        updates::reconnected(&mut self.updates);
        permissions::reconnected(&mut self.permissions);
        skills::reconnected(&mut self.skills);
        agents::reconnected(&mut self.agents);
    }

    fn apply(&mut self, id: PortCommandId, result: &Result<PortOutcome, String>) {
        general::apply(&mut self.general, id, result);
        appearance::apply(&mut self.appearance, id, result);
        engines::apply(&mut self.engines, id, result);
        agents::apply(&mut self.agents, id, result);
        skills::apply(&mut self.skills, id, result);
        mcp::apply(&mut self.mcp, id, result);
        plugins::apply(&mut self.plugins, id, result);
        permissions::apply(&mut self.permissions, id, result);
        code_index::apply(&mut self.code_index, id, result);
        agent_tools::apply(&mut self.agent_tools, id, result);
        vault::apply(&mut self.vault, id, result);
        plan_usage::apply(&mut self.plan_usage, id, result);
        install_map::apply(&mut self.install_map, id, result);
        automations::apply(&mut self.automations, id, result);
        remote::apply(&mut self.remote, id, result);
        updates::apply(&mut self.updates, id, result);
    }

    fn event(&mut self, daemon_event: &Event) {
        general::event(&mut self.general, daemon_event);
        appearance::event(&mut self.appearance, daemon_event);
        engines::event(&mut self.engines, daemon_event);
        agents::event(&mut self.agents, daemon_event);
        skills::event(&mut self.skills, daemon_event);
        mcp::event(&mut self.mcp, daemon_event);
        plugins::event(&mut self.plugins, daemon_event);
        permissions::event(&mut self.permissions, daemon_event);
        code_index::event(&mut self.code_index, daemon_event);
        agent_tools::event(&mut self.agent_tools, daemon_event);
        vault::event(&mut self.vault, daemon_event);
        plan_usage::event(&mut self.plan_usage, daemon_event);
        install_map::event(&mut self.install_map, daemon_event);
        automations::event(&mut self.automations, daemon_event);
        remote::event(&mut self.remote, daemon_event);
        updates::event(&mut self.updates, daemon_event);
    }
}

const WIDE_PAGE: f32 = 1.25;

pub fn header(ui: &mut Ui, theme: &Theme, page: Page) {
    ui.label(
        RichText::new(page.title())
            .font(font_semibold(theme.text.page_title))
            .color(theme.colors.text),
    );
    ui.add_space(theme.space.s4);
    ui.label(
        RichText::new(page.summary())
            .font(font_regular(theme.text.dense))
            .color(theme.colors.text_muted),
    );
}

fn page_width(theme: &Theme, room: f32) -> f32 {
    (room - theme.sizes.settings_page_pad_x * 2.0)
        .clamp(0.0, theme.sizes.content_max_width * WIDE_PAGE)
}

pub fn show(ui: &mut Ui, state: &mut SettingsState, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let full = ui.available_rect_before_wrap();
    let nav_rect = Rect::from_min_max(
        full.min,
        pos2(full.left() + theme.sizes.settings_nav, full.bottom()),
    );
    let page_rect = Rect::from_min_max(pos2(nav_rect.right() + gap(&theme), full.top()), full.max);
    let team = state.page == Page::Agents;
    let page_rect = if team && agents::covers(&state.agents, &theme, page_rect.width()) {
        full
    } else {
        Block::new(&theme)
            .salt("settings_nav_block")
            .show(ui, nav_rect, |ui| {
                search::show_nav(ui, &theme, state, cx);
            });
        page_rect
    };
    Block::new(&theme)
        .pad(0.0)
        .salt("settings_page_block")
        .show(ui, page_rect, |ui| {
            if team {
                // The page fills its rect and scrolls its own two columns.
                state.outline.sections.clear();
                agents::show(ui, &mut state.agents, port, cx);
                return;
            }
            kit::soft_fade(ui, &theme);
            let roomy = page_rect.width()
                >= page_width(&theme, f32::INFINITY)
                    + outline::SPACE
                    + 2.0 * theme.sizes.settings_page_pad_x;
            let mut page_area = egui::ScrollArea::vertical()
                .id_salt(("settings_page", state.page))
                .auto_shrink([false, false]);
            if let Some(offset) = state.outline.jump_for(state.page) {
                page_area = page_area.vertical_scroll_offset(offset);
            }
            let page_scroll = page_area.show(ui, |ui| {
                let mut column = ui.available_rect_before_wrap();
                let content_top = column.top();
                let inset = theme.sizes.settings_page_pad_x;
                let width = page_width(&theme, column.width());
                let used = if roomy { width + outline::SPACE } else { width };
                column.min.x += ((column.width() - used) / 2.0).max(inset);
                column.max.x = column.min.x + width;
                column.min.y += theme.space.s22;
                let page = state.page;
                outline::begin(ui);
                ui.scope_builder(UiBuilder::new().max_rect(column), |ui| {
                    ui.set_width(width);
                    parts::begin(ui, page);
                    show_page(ui, state, page, port, cx);
                    if let Some(picked) = parts::take(ui) {
                        state.page = picked;
                    }
                    ui.add_space(theme.space.s22);
                });
                state.outline.sections = outline::take(ui, content_top);
                column.right()
            });
            scroll_bars(ui, page_scroll.id);
            if roomy {
                let left = page_scroll.inner + outline::GAP;
                let offset = page_scroll.state.clamped_offset().y;
                let limit = page_scroll.content_size.y - page_scroll.inner_rect.height();
                state
                    .outline
                    .show(ui, &theme, pos2(left, page_rect.top()), offset, limit);
            }
        });
    ui.advance_cursor_after_rect(full);
}

fn show_page(
    ui: &mut Ui,
    state: &mut SettingsState,
    page: Page,
    port: &mut dyn AgentPort,
    cx: &mut Cx<'_>,
) {
    match page {
        Page::General => general::show(ui, &mut state.general, port, cx),
        Page::Appearance => appearance::show(ui, &mut state.appearance, port, cx),
        Page::Engines => engines::show(ui, &mut state.engines, port, cx),
        Page::Agents => agents::show(ui, &mut state.agents, port, cx),
        Page::Skills => skills::show(ui, &mut state.skills, port, cx),
        Page::Mcp => mcp::show(ui, &mut state.mcp, port, cx),
        Page::Permissions => permissions::show(ui, &mut state.permissions, port, cx),
        Page::CodeIndex => code_index::show(ui, &mut state.code_index, port, cx),
        Page::AgentTools => agent_tools::show(ui, &mut state.agent_tools, port, cx),
        Page::Vault => vault::show(ui, &mut state.vault, port, cx),
        Page::PlanUsage => plan_usage::show(ui, &mut state.plan_usage, port, cx),
        Page::InstallMap => install_map::show(ui, &mut state.install_map, port, cx),
        Page::Automations => automations::show(ui, &mut state.automations, port, cx),
        Page::Updates => updates::show(ui, &mut state.updates, port, cx),
        Page::Plugins => plugins::show(ui, &mut state.plugins, port, cx),
        Page::Remote => remote::show(ui, &mut state.remote, port, cx),
    }
}
