use forge_core::ipc_view::{AppScreen, PanelCall, Side, ViewCall, ViewState};

use super::*;

const REPORT_DEBOUNCE_SECONDS: f64 = 0.25;

pub(super) struct ViewReport {
    last: Option<ViewState>,
    sent_at: f64,
}

impl Default for ViewReport {
    fn default() -> Self {
        ViewReport {
            last: None,
            sent_at: f64::NEG_INFINITY,
        }
    }
}

fn name_of(value: &impl std::fmt::Debug) -> String {
    format!("{value:?}").to_lowercase()
}

impl Shell {
    pub(super) fn apply_view_calls(&mut self) {
        for call in std::mem::take(&mut self.state.pending_view) {
            self.apply_view_call(call);
        }
    }

    fn apply_view_call(&mut self, call: ViewCall) {
        match call {
            ViewCall::Panel(PanelCall::Toggle { side, open: None }) => self.toggle_side(side),
            ViewCall::Panel(PanelCall::Toggle {
                side,
                open: Some(open),
            }) => self.set_side(side, open),
            ViewCall::Panel(PanelCall::Show { item }) => {
                if let Some(item) = RailItem::from_slug(&item) {
                    self.show_rail_item(item);
                } else if let Some(screen) = AppScreen::from_slug(&item) {
                    self.show_app_screen(screen);
                } else {
                    let valid: Vec<&str> = RailItem::ALL
                        .iter()
                        .map(|item| item.slug())
                        .chain(AppScreen::ALL.iter().map(|screen| screen.slug()))
                        .collect();
                    self.refuse_view_call(
                        "Unknown panel item",
                        format!(
                            "{item:?} is not a panel item. Use one of: {}.",
                            valid.join(", ")
                        ),
                    );
                }
            }
            ViewCall::Panel(PanelCall::Chat { session }) => {
                let here = self
                    .state
                    .sessions
                    .iter()
                    .any(|row| row.session.id == session)
                    || self.assistant.state.session() == Some(session);
                if here {
                    self.show_session(session);
                } else {
                    self.refuse_view_call(
                        "That chat is not in the open project",
                        format!(
                            "Call project.switch for the project of session #{} first, then show it again.",
                            session.0
                        ),
                    );
                }
            }
            ViewCall::Browser { show: false, .. } => self.hide_browser(),
            ViewCall::Browser {
                show: true,
                session,
            } => self.show_browser_for_agent(session),
            ViewCall::FocusHead { lead, head } => {
                if !self.focus_head(lead, head) {
                    self.refuse_view_call(
                        "No such head",
                        "That head is not in this team. List the team first, then focus one of its heads."
                            .to_owned(),
                    );
                }
            }
            ViewCall::Settings { page, query } => self.open_settings_at(page, query),
            ViewCall::Report(_) | ViewCall::Read => {}
        }
    }

    fn show_browser_for_agent(&mut self, session: Option<SessionId>) {
        self.show_code_app();
        if self.browser.is_none() {
            self.toggle_browser();
        }
        if let (Some(pane), Some(session)) = (&mut self.browser, session) {
            pane.show_page_of(session);
        }
        if let (Some(port), Some(project)) = (&mut self.browser_port, &self.state.project) {
            port.view(project.id);
        }
    }

    fn show_app_screen(&mut self, screen: AppScreen) {
        match screen {
            AppScreen::Chat => {
                self.show_code_app();
                if self.mode == LayoutMode::Ide {
                    self.right_visible = true;
                    self.ide.right_tab = crate::ide::right::RightTab::Agent;
                }
            }
            AppScreen::Seo => self.open_seo(),
            AppScreen::Automations => self.open_automations(),
            AppScreen::Assistant => self.show_assistant_for_agent(),
        }
    }

    fn refuse_view_call(&mut self, title: &str, sub: String) {
        self.set_toast(Toast {
            tone: ToastTone::Refused,
            title: title.to_owned(),
            sub,
            undo: None,
        });
    }

    fn set_side(&mut self, side: Side, open: bool) {
        if open && !self.side_available() {
            self.show_code_app();
        }
        if open && side == Side::Bottom && self.mode == LayoutMode::Agentic {
            self.set_layout_mode(LayoutMode::Ide);
        }
        let is_open = match side {
            Side::Left => self.side_item().is_some(),
            Side::Bottom => self.bottom_visible,
            Side::Right => self.right_visible,
        };
        if is_open != open {
            self.toggle_side(side);
        }
    }

    fn toggle_side(&mut self, side: Side) {
        match side {
            Side::Left => {
                self.host.toggle_panel(self.mode);
            }
            Side::Bottom => self.bottom_visible = !self.bottom_visible,
            Side::Right => self.right_visible = !self.right_visible,
        }
        self.save_project_layout();
    }

    pub fn open_settings_at(&mut self, page: Option<String>, query: Option<String>) {
        settings::open_at(&mut self.settings, page.as_deref(), query.as_deref());
        self.open_settings(self.settings.page);
    }

    pub(super) fn view_state(&self, ctx: &egui::Context) -> ViewState {
        let route = match (self.app, self.route) {
            (AppKind::Seo, Route::Main) => "seo".to_owned(),
            (AppKind::Automations, Route::Main) => "automations".to_owned(),
            (_, route) => name_of(&route),
        };
        ViewState {
            layout: match self.mode {
                LayoutMode::Agentic => "agentic".to_owned(),
                LayoutMode::Ide => "ide".to_owned(),
            },
            side_item: self
                .side_item()
                .filter(|_| self.side_available())
                .map(|item| item.slug().to_owned())
                .unwrap_or_default(),
            bottom_tab: name_of(&self.ide.bottom_tab),
            right_tab: name_of(&self.ide.right_tab),
            route,
            settings_page: (self.route == Route::Settings).then(|| name_of(&self.settings.page)),
            focused_head: match self.mode {
                LayoutMode::Ide => self.state.head_tab,
                LayoutMode::Agentic => self.state.focused_head(),
            },
            window_open: true,
            bottom_open: Some(self.mode == LayoutMode::Ide && self.bottom_visible),
            right_open: Some(self.right_visible_for_width(ctx)),
            browser_open: Some(self.browser.is_some()),
            session: self.state.selected,
            project: self.state.project.as_ref().map(|project| project.id),
            handled: self.state.last_view_call,
            unconfirmed: false,
        }
    }

    pub(super) fn report_view(&mut self, ctx: &egui::Context) {
        if self.sample_mode || self.port.is_none() {
            return;
        }
        let state = self.view_state(ctx);
        if self.view_report.last.as_ref() == Some(&state) {
            return;
        }
        let now = ctx.input(|input| input.time);
        if now - self.view_report.sent_at < REPORT_DEBOUNCE_SECONDS {
            ctx.request_repaint_after(Duration::from_secs_f64(REPORT_DEBOUNCE_SECONDS));
            return;
        }
        if let Some(port) = &mut self.port {
            port.view_call(ViewCall::Report(state.clone()));
        }
        self.view_report = ViewReport {
            last: Some(state),
            sent_at: now,
        };
    }
}
