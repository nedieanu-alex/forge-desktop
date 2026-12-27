use egui::{Rect, UiBuilder, pos2, vec2};

use super::center::browser_output;
use super::*;
use crate::kit::Block;
use crate::rail::{self, RailKind, UsageRing};
use crate::usage_popover::show_usage;

pub(super) struct BodyOutput {
    pub sessions: SessionsOutput,
    pub heads: Vec<HeadsAction>,
    pub start: f32,
    pub left: Option<Rect>,
    pub center: Rect,
    pub right: Option<Rect>,
}

const MIN_CENTER_WIDTH: f32 = 320.0;

fn screen_route(item: RailItem) -> Option<Route> {
    match item {
        RailItem::Planner => Some(Route::Planner),
        RailItem::Artifacts => Some(Route::Artifacts),
        RailItem::Evidence => Some(Route::Evidence),
        RailItem::Brain => Some(Route::Brain),
        RailItem::Settings => Some(Route::Settings),
        _ => None,
    }
}

fn route_item(route: Route) -> Option<RailItem> {
    match route {
        Route::Planner => Some(RailItem::Planner),
        Route::Artifacts => Some(RailItem::Artifacts),
        Route::Evidence => Some(RailItem::Evidence),
        Route::Brain => Some(RailItem::Brain),
        Route::Settings => Some(RailItem::Settings),
        Route::Main | Route::Assistant | Route::KitSheet | Route::ShapeSheet => None,
    }
}

impl Shell {
    pub(super) fn layout_marker(
        &self,
    ) -> (
        LayoutMode,
        Option<RailItem>,
        Option<RailItem>,
        bool,
        bool,
        [bool; 4],
    ) {
        (
            self.mode,
            self.host.open_item(LayoutMode::Agentic),
            self.host.open_item(LayoutMode::Ide),
            self.bottom_visible,
            self.right_visible,
            self.browser_drawer_bits(),
        )
    }

    pub(super) fn side_available(&self) -> bool {
        self.app == AppKind::Code && self.route == Route::Main
    }

    fn rail_active(&self) -> Option<RailItem> {
        if self.route != Route::Main {
            return route_item(self.route);
        }
        if self.side_available() {
            self.host.open_item(self.mode)
        } else {
            None
        }
    }

    pub(super) fn apply_rail(&mut self, item: RailItem) {
        match item.kind() {
            RailKind::Side => self.rail_side(item, true),
            RailKind::Command => {
                if !self.palette.is_open() {
                    self.open_palette();
                }
            }
            RailKind::Screen => {
                if let Some(route) = screen_route(item) {
                    self.toggle_screen(route);
                }
            }
            RailKind::Popover => self.usage.toggle(),
        }
        self.save_project_layout();
    }

    pub(super) fn show_rail_item(&mut self, item: RailItem) {
        match item.kind() {
            RailKind::Side => self.rail_side(item, false),
            RailKind::Command => {
                if !self.palette.is_open() {
                    self.open_palette();
                }
            }
            RailKind::Screen => {
                if let Some(route) = screen_route(item)
                    && self.route != route
                {
                    self.toggle_screen(route);
                }
            }
            RailKind::Popover => self.usage.open = true,
        }
        self.save_project_layout();
    }

    fn rail_side(&mut self, item: RailItem, toggle: bool) {
        let hidden = !self.side_available();
        if hidden {
            self.show_code_app();
        }
        let to_ide = self.mode == LayoutMode::Agentic && item != RailItem::Sessions;
        if to_ide {
            self.set_layout_mode(LayoutMode::Ide);
            self.host.set(LayoutMode::Ide, Some(item));
        } else if hidden || !toggle {
            self.host.set(self.mode, Some(item));
        } else {
            self.host.toggle(self.mode, item);
        }
        self.sync_ide_side();
    }

    pub(super) fn sync_ide_side(&mut self) {
        match self.host.open_item(LayoutMode::Ide) {
            Some(RailItem::Files) => self.ide.set_side(crate::ide::Side::Files),
            Some(RailItem::Git) => self.ide.set_side(crate::ide::Side::Git),
            _ => {}
        }
    }

    pub(super) fn show_body(&mut self, ui: &mut Ui) -> BodyOutput {
        let theme = self.theme;
        let gap = theme.sizes.panel_gap;
        let area = ui.max_rect();

        let rail_rect =
            Rect::from_min_size(area.min, vec2(theme.sizes.activity_bar, area.height()));
        let ring = UsageRing {
            fraction: self
                .usage
                .ring_fraction()
                .or(self.sample_mode.then_some(0.72)),
            sample: self.sample_mode,
            open: self.usage.open,
        };
        let mut rail_ui = ui.new_child(UiBuilder::new().max_rect(rail_rect).id_salt("rail"));
        if let Some(item) = rail::show_rail(&mut rail_ui, &theme, self.rail_active(), ring) {
            self.apply_rail(item);
        }
        self.sync_assistant(ui.ctx());
        if self.usage.open {
            let button = rail::layout(&theme, rail_rect)
                .into_iter()
                .find(|(item, _)| *item == RailItem::Usage)
                .map_or(rail_rect, |(_, cell)| cell);
            let anchor = pos2(
                rail_rect.right() + gap,
                rail_rect.bottom() - gap - self.talk_bar_room(),
            );
            let title = self
                .state
                .sessions
                .iter()
                .find(|row| Some(row.session.id) == self.state.selected)
                .map_or("", |row| row.session.title.as_str());
            let shown = show_usage(
                ui.ctx(),
                &theme,
                &self.state,
                &self.usage,
                anchor,
                button,
                title,
            );
            if let Some(window) = shown.window {
                self.usage.set_window(window);
            }
            if let Some(side) = shown.side {
                self.usage.set_side(side);
            }
            if shown.check {
                self.usage.request_check();
            }
            if shown.close {
                self.usage.open = false;
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(10));
        }
        self.sync_ide_side();

        let avail = Rect::from_min_max(
            pos2(rail_rect.right() + gap, area.top()),
            pos2(area.right() - gap, area.bottom() - self.talk_bar_room()),
        );
        if self.talk_bar_shown() {
            let bar = Rect::from_min_max(
                pos2(avail.left(), area.bottom() - theme.sizes.talk_bar),
                pos2(avail.right(), area.bottom()),
            );
            self.talk_bar(ui, bar);
        }
        let mut out = BodyOutput {
            sessions: SessionsOutput::default(),
            heads: Vec::new(),
            start: avail.left(),
            left: None,
            center: avail,
            right: None,
        };

        if self.route == Route::Settings {
            let mut page_ui = ui.new_child(UiBuilder::new().max_rect(avail).id_salt("settings"));
            self.center_panel(&mut page_ui);
            return out;
        }

        if !self.side_available() {
            Block::new(&theme)
                .pad(0.0)
                .salt("centre")
                .show(ui, avail, |ui| self.center_panel(ui));
            return out;
        }

        let mode = self.mode;
        let right_on = self.right_visible_for_width(ui.ctx());
        let (side_width, side_max) = if mode == LayoutMode::Ide {
            self.ide.side_width(&theme, avail.width(), right_on)
        } else {
            (theme.sizes.sessions_panel, theme.sizes.sessions_panel)
        };
        let mut ide_actions = Vec::new();
        let mut sessions_output = SessionsOutput::default();
        let project = self.state.project.clone();
        if mode == LayoutMode::Ide {
            self.ide
                .sync_head_pages(&mut self.state, self.port.as_deref_mut());
            self.ide.prepare(
                ui,
                &self.state,
                IdeProject {
                    root: project.as_ref().map(|project| project.root.as_path()),
                    name: project.as_ref().map(|project| project.name.as_str()),
                    sample_mode: self.sample_mode,
                },
                self.port.as_deref_mut(),
            );
        }
        let frame = self
            .host
            .show(ui, &theme, mode, avail, side_width, |item, ui| match item {
                RailItem::Sessions => {
                    sessions_output = show_sessions(
                        ui,
                        &theme,
                        &self.state.sessions,
                        self.state.selected,
                        &mut self.filter,
                        self.state.project.is_some(),
                        &mut self.state.session_ui,
                        &self.state.engines,
                    );
                }
                RailItem::Files | RailItem::Git if mode == LayoutMode::Ide => {
                    let side = if item == RailItem::Git {
                        crate::ide::Side::Git
                    } else {
                        crate::ide::Side::Files
                    };
                    let inner = ui.max_rect().shrink2(vec2(theme.sizes.panel_pad, 0.0));
                    let mut inner_ui =
                        ui.new_child(UiBuilder::new().max_rect(inner).id_salt("host-inner"));
                    inner_ui.set_clip_rect(ui.clip_rect());
                    ide_actions = self.ide.show_side(
                        &mut inner_ui,
                        &theme,
                        side,
                        &mut self.state,
                        self.port.as_deref_mut(),
                    );
                }
                _ => {}
            });
        out.sessions = sessions_output;
        out.left = frame.rect;
        let settled = frame
            .rect
            .is_some_and(|rect| (rect.width() - side_width).abs() < 0.5);
        if mode == LayoutMode::Ide
            && let Some(rect) = frame.rect
            && settled
        {
            let split = Rect::from_min_max(
                pos2(rect.right(), rect.top()),
                pos2(rect.right() + gap, rect.bottom()),
            );
            if self
                .ide
                .side_splitter(ui, &theme, split, side_width, side_max)
            {
                self.layout_was_resizing = true;
            }
        }
        let rest = Rect::from_min_max(pos2(avail.left() + frame.taken, avail.top()), avail.max);

        if mode == LayoutMode::Ide {
            let project_open = self.sample_mode || self.state.project.is_some();
            let browser_open = self.browser.is_some();
            let mut browser_result = None;
            let mut browser_closure = |ui: &mut Ui| {
                browser_result = Some(browser_output(
                    ui,
                    &theme,
                    &mut self.browser,
                    project_open,
                    self.native_covered,
                    self.native_problem.as_ref(),
                    (&mut self.browser_drawers, mode),
                ));
            };
            let centre: Option<&mut dyn FnMut(&mut Ui)> = if browser_open {
                Some(&mut browser_closure)
            } else {
                None
            };
            let mut ide_ui = ui.new_child(UiBuilder::new().max_rect(rest).id_salt("ide-body"));
            ide_ui.set_clip_rect(rest.intersect(ui.clip_rect()));
            self.ide_shown = true;
            let mut output = self.ide.show(
                &mut ide_ui,
                &theme,
                &mut self.state,
                IdeProject {
                    root: project.as_ref().map(|project| project.root.as_path()),
                    name: project.as_ref().map(|project| project.name.as_str()),
                    sample_mode: self.sample_mode,
                },
                PanelVisibility {
                    bottom: self.bottom_visible,
                    right: right_on,
                },
                self.port.as_deref_mut(),
                centre,
            );
            out.center = output.center_rect.unwrap_or(rest);
            out.right = output.right_rect;
            ide_actions.append(&mut output.actions);
            output.actions = ide_actions;
            if let Some(result) = browser_result {
                self.apply_browser_output(result);
            }
            self.apply_ide_output(output);
            return out;
        }

        let heads_width = theme
            .sizes
            .team_panel
            .min((rest.width() - gap - MIN_CENTER_WIDTH).max(0.0));
        let right_rect = (right_on && heads_width > 0.0)
            .then(|| Rect::from_min_max(pos2(rest.right() - heads_width, rest.top()), rest.max));
        let center_rect = match right_rect {
            Some(right) => Rect::from_min_max(rest.min, pos2(right.left() - gap, rest.bottom())),
            None => rest,
        };
        Block::new(&theme)
            .pad(0.0)
            .salt("centre")
            .show(ui, center_rect, |ui| self.center_panel(ui));
        out.center = center_rect;
        if let Some(rect) = right_rect {
            let state = &mut self.state;
            out.heads = Block::new(&theme)
                .salt("heads")
                .show(ui, rect, |ui| show_team_panel(ui, &theme, state));
            out.right = Some(rect);
        }
        out
    }
}
