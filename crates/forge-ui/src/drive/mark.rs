use std::borrow::Cow;
use std::collections::HashMap;

use egui::accesskit::Role;
use egui::{Context, Id, Rect, Response, Ui, WidgetInfo};
use forge_core::ProjectId;
use forge_core::ui_drive::UiRegion;

pub const VIEW_ONLY_CLASS: &str = "forge.view_only";
/// Tag of a `Ui` whose content scrolls under other controls.
pub const SCROLLED: &str = "forge.scrolled";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ControlRole {
    Button,
    Tab,
    Switch,
    Row,
    MenuItem,
    TextInput,
    Checkbox,
    Link,
    Info,
}

impl ControlRole {
    pub fn accesskit_role(self) -> Role {
        match self {
            ControlRole::Button => Role::Button,
            ControlRole::Tab => Role::Tab,
            ControlRole::Switch => Role::Switch,
            ControlRole::Row => Role::Row,
            ControlRole::MenuItem => Role::MenuItem,
            ControlRole::TextInput => Role::TextInput,
            ControlRole::Checkbox => Role::CheckBox,
            ControlRole::Link => Role::Link,
            ControlRole::Info => Role::Label,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mark {
    pub action: Option<&'static str>,
    pub protected: bool,
}

#[derive(Clone, Default)]
struct MarkTable {
    pass: u64,
    marks: HashMap<u64, Mark>,
}

fn mark_table_id() -> Id {
    Id::unique("forge.drive.marks")
}

fn record_mark(ctx: &Context, node: u64, mark: Mark) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|data| {
        let table = data.get_temp_mut_or_default::<MarkTable>(mark_table_id());
        if table.pass != pass {
            table.pass = pass;
            table.marks.clear();
        }
        table.marks.insert(node, mark);
    });
}

pub fn marks(ctx: &Context) -> HashMap<u64, Mark> {
    let finished = ctx.cumulative_pass_nr().saturating_sub(1);
    ctx.data(|data| data.get_temp::<MarkTable>(mark_table_id()))
        .filter(|table| table.pass == finished)
        .map(|table| table.marks)
        .unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct AgentControl<'a> {
    id: Cow<'a, str>,
    role: ControlRole,
    label: Cow<'a, str>,
    enabled: bool,
    reason: Option<&'a str>,
    selected: Option<bool>,
    action: Option<&'static str>,
    protected: bool,
}

impl<'a> AgentControl<'a> {
    pub fn new(
        role: ControlRole,
        id: impl Into<Cow<'a, str>>,
        label: impl Into<Cow<'a, str>>,
    ) -> Self {
        AgentControl {
            id: id.into(),
            role,
            label: label.into(),
            enabled: true,
            reason: None,
            selected: None,
            action: None,
            protected: false,
        }
    }

    pub fn button(id: impl Into<Cow<'a, str>>, label: impl Into<Cow<'a, str>>) -> Self {
        Self::new(ControlRole::Button, id, label)
    }

    pub fn tab(id: impl Into<Cow<'a, str>>, label: impl Into<Cow<'a, str>>) -> Self {
        Self::new(ControlRole::Tab, id, label)
    }

    pub fn switch(id: impl Into<Cow<'a, str>>, label: impl Into<Cow<'a, str>>) -> Self {
        Self::new(ControlRole::Switch, id, label)
    }

    pub fn row(id: impl Into<Cow<'a, str>>, label: impl Into<Cow<'a, str>>) -> Self {
        Self::new(ControlRole::Row, id, label)
    }

    pub fn menu_item(id: impl Into<Cow<'a, str>>, label: impl Into<Cow<'a, str>>) -> Self {
        Self::new(ControlRole::MenuItem, id, label)
    }

    pub fn text_input(id: impl Into<Cow<'a, str>>, label: impl Into<Cow<'a, str>>) -> Self {
        Self::new(ControlRole::TextInput, id, label)
    }

    pub fn checkbox(id: impl Into<Cow<'a, str>>, label: impl Into<Cow<'a, str>>) -> Self {
        Self::new(ControlRole::Checkbox, id, label)
    }

    pub fn link(id: impl Into<Cow<'a, str>>, label: impl Into<Cow<'a, str>>) -> Self {
        Self::new(ControlRole::Link, id, label)
    }

    pub fn info(id: impl Into<Cow<'a, str>>, label: impl Into<Cow<'a, str>>) -> Self {
        Self::new(ControlRole::Info, id, label)
    }

    pub fn enabled(mut self, on: bool, reason_when_off: &'a str) -> Self {
        self.enabled = on;
        self.reason = (!on).then_some(reason_when_off);
        self
    }

    pub fn disabled(self, reason: &'a str) -> Self {
        self.enabled(false, reason)
    }

    pub fn selected(mut self, on: bool) -> Self {
        self.selected = Some(on);
        self
    }

    pub fn action(mut self, catalogue_id: &'static str) -> Self {
        self.action = Some(catalogue_id);
        self
    }

    pub fn protected(mut self) -> Self {
        self.protected = true;
        self
    }

    pub fn attach(self, ui: &Ui, response: &Response) {
        let role = self.role.accesskit_role();
        let enabled = self.enabled && response.enabled();
        let label = self.label.as_ref();
        response.widget_info(|| match self.selected {
            Some(selected) => WidgetInfo::selected(role, enabled, selected, label),
            None => WidgetInfo::labeled(role, enabled, label),
        });
        // In content that scrolls under other controls, only what shows is reported, so a
        // click is never aimed at what lies over the rest.
        let seen = ui
            .stack()
            .iter()
            .any(|stack| stack.tags().contains(SCROLLED))
            .then_some(response.interact_rect);
        let written = ui
            .ctx()
            .accesskit_node_builder(response.id, |node| {
                node.set_role(role);
                node.set_author_id(self.id.as_ref());
                if let Some(seen) = seen {
                    node.set_bounds(egui::accesskit::Rect {
                        x0: seen.min.x.into(),
                        y0: seen.min.y.into(),
                        x1: seen.max.x.into(),
                        y1: seen.max.y.into(),
                    });
                }
                if !enabled {
                    node.set_disabled();
                    if let Some(reason) = self.reason {
                        node.set_description(reason);
                    }
                }
                if let Some(selected) = self.selected
                    && self.role != ControlRole::Checkbox
                {
                    node.clear_toggled();
                    node.set_selected(selected);
                }
            })
            .is_some();
        if written && (self.action.is_some() || self.protected) {
            record_mark(
                ui.ctx(),
                response.id.value(),
                Mark {
                    action: self.action,
                    protected: self.protected,
                },
            );
        }
    }
}

pub fn agent_region(ui: &Ui, region: UiRegion) {
    ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
        node.set_author_id(region.as_str());
    });
}

pub fn agent_list(ui: &Ui, id: Id, total: usize, first: usize, last: usize) {
    let text = if total == 0 {
        "0 rows".to_owned()
    } else if first <= 1 && last >= total {
        format!("{total} rows")
    } else {
        format!("{total} rows, showing {first}–{last}")
    };
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_row_count(total);
        node.set_description(text);
    });
}

pub fn view_only(ui: &Ui, response: &Response, label: &str) {
    response.widget_info(|| WidgetInfo::labeled(Role::Group, response.enabled(), label));
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_role(Role::Group);
        node.set_class_name(VIEW_ONLY_CLASS);
    });
}

pub fn scroll_bars(ui: &Ui, area: Id) {
    for axis in 0..2usize {
        let bar = area.with(axis);
        if ui.ctx().has_accesskit_node(bar) {
            ui.ctx().accesskit_node_builder(bar, |node| {
                node.set_label("Scroll bar");
                node.set_class_name(VIEW_ONLY_CLASS);
            });
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DriveContext {
    pub project: Option<ProjectId>,
    pub title: String,
    pub web_views: Vec<(String, Rect)>,
}
