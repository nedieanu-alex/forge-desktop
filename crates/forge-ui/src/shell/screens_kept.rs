use std::hash::{Hash, Hasher};

use forge_core::SessionId;
use forge_core::ipc_seo::SiteId;

use super::Shell;
use crate::seo::View;
use crate::settings::Page;
use crate::ui_state::{FORMAT, UiState, from_name, name_of};

#[derive(Default)]
pub struct Kept {
    base: UiState,
    applied: bool,
    waiting_card: Option<SessionId>,
    waiting_site: Option<SiteId>,
    written: u64,
}

impl Shell {
    pub(super) fn pump_screens_kept(&mut self) {
        if self.sample_mode {
            return;
        }
        let Some(port) = self.port.as_mut() else {
            return;
        };
        if !self.state.ui_state_requested {
            port.load_ui_state();
            self.state.ui_state_requested = true;
        }
        if !self.kept.applied {
            let Some(saved) = self.state.ui_state.take() else {
                return;
            };
            let base = saved
                .as_deref()
                .and_then(UiState::parse)
                .unwrap_or_default();
            self.put_screens_back(&base);
            self.kept.base = base;
            self.kept.applied = true;
            self.kept.written = self.screens_fingerprint();
            return;
        }
        self.finish_waiting();
        let fingerprint = self.screens_fingerprint();
        if fingerprint != self.kept.written {
            self.kept.written = fingerprint;
            let json = self.screens_snapshot().to_json();
            if let Some(port) = self.port.as_mut() {
                port.save_ui_state(json);
            }
        }
    }

    fn put_screens_back(&mut self, saved: &UiState) {
        if let Some(page) = saved
            .settings_page
            .as_deref()
            .and_then(|name| from_name(&Page::ALL, name))
        {
            self.settings.page = page;
        }
        self.palette.restore_recent(saved.palette_recent.clone());
        if let Some(window) = saved
            .usage_window
            .as_deref()
            .and_then(crate::usage_popover::window_from_name)
        {
            self.usage.set_window(window);
        }
        if let Some(side) = saved
            .usage_side
            .as_deref()
            .and_then(crate::usage_popover::side_from_name)
        {
            self.usage.set_side(side);
        }
        if let Some(view) = saved
            .seo_view
            .as_deref()
            .and_then(|name| from_name(&View::ALL, name))
        {
            self.seo.screen = view;
        }
        self.kept.waiting_site = saved.seo_site.map(SiteId);
        self.planner.board.all_projects = saved.planner_all_projects;
        self.kept.waiting_card = saved.planner_selected.map(SessionId);
        self.assistant.hidden = saved.assistant_chat_hidden;
    }

    fn finish_waiting(&mut self) {
        if let Some(card) = self.kept.waiting_card {
            let board = &mut self.planner.board;
            if board.selected.is_some() {
                self.kept.waiting_card = None;
            } else if board.card(card).is_some() {
                board.select(card);
                self.kept.waiting_card = None;
            } else if board.loaded() {
                self.kept.waiting_card = None;
            }
        }
        if let Some(site) = self.kept.waiting_site
            && self.seo.loaded
            && !self.seo.sample
        {
            if self.seo.sites.iter().any(|row| row.id == site) {
                self.seo.select(site);
            }
            self.kept.waiting_site = None;
        }
    }

    fn screens_fingerprint(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.planner.board.selected.hash(&mut hasher);
        self.planner.board.all_projects.hash(&mut hasher);
        self.kept.waiting_card.hash(&mut hasher);
        self.seo.screen.hash(&mut hasher);
        self.seo.open.hash(&mut hasher);
        self.seo.loaded.hash(&mut hasher);
        self.kept.waiting_site.hash(&mut hasher);
        self.settings.page.hash(&mut hasher);
        name_of(&self.usage.window).hash(&mut hasher);
        name_of(&self.usage.side).hash(&mut hasher);
        self.assistant.hidden.hash(&mut hasher);
        for key in self.palette.recent_keys() {
            key.hash(&mut hasher);
        }
        hasher.finish()
    }

    fn screens_snapshot(&self) -> UiState {
        let base = &self.kept.base;
        let planner_selected = if self.kept.waiting_card.is_some() {
            base.planner_selected
        } else {
            self.planner.board.selected.map(|session| session.0)
        };
        let seo_site = if self.kept.waiting_site.is_some() || !self.seo.loaded {
            base.seo_site
        } else {
            self.seo.open.map(|site| site.0)
        };
        UiState {
            version: FORMAT,
            planner_selected,
            planner_all_projects: self.planner.board.all_projects,
            seo_view: Some(name_of(&self.seo.screen)),
            seo_site,
            settings_page: Some(name_of(&self.settings.page)),
            usage_window: Some(name_of(&self.usage.window)),
            usage_side: Some(name_of(&self.usage.side)),
            palette_recent: self.palette.recent_keys().map(str::to_owned).collect(),
            assistant_chat_hidden: self.assistant.hidden,
        }
    }
}
