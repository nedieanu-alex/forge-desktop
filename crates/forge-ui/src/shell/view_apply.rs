use forge_core::ipc_view::{PanelCall, Side, ViewCall, ViewState};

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
            ViewCall::Panel(PanelCall::Toggle { side }) => self.toggle_side(side),
            ViewCall::Panel(PanelCall::Show { item }) => {
                if let Some(item) = RailItem::from_slug(&item) {
                    self.show_rail_item(item);
                } else {
                    let valid: Vec<&str> = RailItem::ALL.iter().map(|item| item.slug()).collect();
                    self.refuse_view_call(
                        "Unknown panel item",
                        format!(
                            "{item:?} is not a panel item. Use one of: {}.",
                            valid.join(", ")
                        ),
                    );
                }
            }
            ViewCall::Browser { show } => {
                if show != self.browser.is_some() {
                    self.toggle_browser();
                }
            }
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

    fn refuse_view_call(&mut self, title: &str, sub: String) {
        self.set_toast(Toast {
            tone: ToastTone::Refused,
            title: title.to_owned(),
            sub,
            undo: None,
        });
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

    pub(super) fn view_state(&self) -> ViewState {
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
        }
    }

    pub(super) fn report_view(&mut self, ctx: &egui::Context) {
        if self.sample_mode || self.port.is_none() {
            return;
        }
        let state = self.view_state();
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
