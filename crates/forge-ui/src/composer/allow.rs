use std::collections::HashMap;

use egui::{Color32, CornerRadius, Rect, Sense, Stroke, Ui, pos2, vec2};
use forge_core::engine::EngineKind;
use forge_core::ipc_m8::RuleId;
use forge_core::settings::{ASSISTANT_ASKS, ASSISTANT_CAREFUL, ASSISTANT_FULL, FULL_CONTROL};
use forge_core::surface::approval::{
    AUTO, EVERYTHING, FULL, FULL_EVERYWHERE, RULE_CHANGED, stands_for_many,
};
use forge_core::surface::grants::{APPROVAL_RULE_ADD, APPROVAL_RULE_REMOVE, APPROVAL_RULES};
use forge_core::surface::settings::{SETTINGS_CHANGED, SETTINGS_SET};
use forge_core::views_m8::RuleRow;
use forge_core::{Event, ProjectId, SessionId, UnixMs};
use serde_json::json;

use crate::agent::port::{AgentPort, PortCommandId, PortOutcome};
use crate::drive::AgentControl;
use crate::icons;
use crate::kit::PopupSolid;
use crate::theme::{Theme, font_medium, font_regular};

const MENU_WIDTH: f32 = 346.0;
const ASK_LABEL: &str = "Ask me ⌄";
const AUTO_LABEL: &str = "Auto ⌄";
const ALL_LABEL: &str = "Allow all ⌄";
const FULL_LABEL: &str = "Full control ⌄";
const CAREFUL_LABEL: &str = "Careful ⌄";
pub const HIS_TITLE: &str = "What he may do without asking";
pub const HIS_CHOICES: [(His, &str, &str); 3] = [
    (
        His::Ask,
        "Ask me",
        "Reading and editing in a project run. Every other step asks.",
    ),
    (
        His::Careful,
        "Careful",
        "He works on his own. He asks before he sends something out, deletes for good, installs, or controls another program.",
    ),
    (His::Full, "Full control", "Nothing asks."),
];
pub const HIS_NOTE: &str =
    "Counts for him and every chat he starts, in every project. Other chats keep their own choice.";
const TITLE: &str = "When an agent wants to do something";
const STILL_ASKS: &str = "Auto still asks before";
const ASKS_BEFORE: &[&str] = &[
    "a push",
    "installing something new",
    "sending data out",
    "leaving the project",
    "deleting what git can't bring back",
];
const OTHERS_LINE: &str = "Codex and other agents follow their own rules for their commands, until they get Full control.";
const LATER_NOTE: &str =
    "For Codex and other agents a change counts from the next message. Stop ends the running one.";
const CODEX_NOTE: &str = "Codex does not ask Forge about its steps. It works in its own sandbox. Auto counts for the Claude heads of this chat. Full control opens the sandbox from the next message.";
const OTHER_NOTE: &str = "This agent does not ask you about its steps. Its own rules decide, and Forge refuses files outside the project. Auto counts for the Claude heads of this chat. Full control opens other folders from the next message.";
pub const FULL_NEVER: &str =
    "Never, also with Full control: Forge's Vault, remote access and permissions.";
pub const FULL_RISK: &str = "Commands can read and delete any file your account can, also keys kept in files. No restore point brings back what is outside the project.";
pub const FULL_NOTE: &str = "Commands then reach every file your account can. Never the Vault, remote access or permissions.";
const FORGE_WIDE: &str =
    "On for all of Forge. Any other choice here turns it off for every project.";
const OLD_ALL: &str = "Allow all is the older choice and still asks before installs and a few more steps. Full control does not.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum AllowAll {
    #[default]
    Ask,
    Auto,
    EverythingSession,
    EverythingProject,
    Session,
    Project,
    Forge,
}

impl AllowAll {
    pub fn full(self) -> bool {
        self >= AllowAll::Session
    }

    fn older(self) -> bool {
        matches!(
            self,
            AllowAll::EverythingSession | AllowAll::EverythingProject
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum His {
    Ask,
    #[default]
    Careful,
    Full,
}

impl His {
    pub fn of(value: &str) -> Self {
        match value {
            ASSISTANT_ASKS => His::Ask,
            ASSISTANT_FULL => His::Full,
            _ => His::Careful,
        }
    }

    pub fn value(self) -> &'static str {
        match self {
            His::Ask => ASSISTANT_ASKS,
            His::Careful => ASSISTANT_CAREFUL,
            His::Full => ASSISTANT_FULL,
        }
    }

    fn label(self) -> &'static str {
        match self {
            His::Ask => ASK_LABEL,
            His::Careful => CAREFUL_LABEL,
            His::Full => FULL_LABEL,
        }
    }
}

#[derive(Debug, Default)]
pub struct AllowBook {
    pub his: His,
    pub his_chats: Vec<SessionId>,
    rules: Vec<RuleRow>,
    read_for: Option<ProjectId>,
    read: Option<PortCommandId>,
    calls: HashMap<PortCommandId, SessionId>,
    switches: HashMap<PortCommandId, bool>,
    shown: Option<(SessionId, AllowAll)>,
    pub draft: AllowAll,
    error: Option<String>,
}

impl AllowBook {
    pub fn reset_connection(&mut self) {
        self.read_for = None;
        self.read = None;
        self.calls.clear();
        self.switches.clear();
        self.shown = None;
    }

    pub fn sync(
        &mut self,
        port: &mut dyn AgentPort,
        project: ProjectId,
        person: forge_core::ipc::PersonTarget,
    ) {
        if self.read_for == Some(project) {
            return;
        }
        self.read_for = Some(project);
        self.rules
            .retain(|rule| rule.project == project || rule.id == FULL_EVERYWHERE);
        self.read = Some(port.read(APPROVAL_RULES, json!({"project": project.0}), person));
    }

    fn standing(
        &self,
        project: ProjectId,
        session: SessionId,
        now: UnixMs,
    ) -> impl Iterator<Item = (&RuleRow, AllowAll)> {
        self.rules.iter().filter_map(move |rule| {
            if rule.id == FULL_EVERYWHERE {
                return Some((rule, AllowAll::Forge));
            }
            let here = rule.project == project
                && rule.role.is_none()
                && rule.expires_ms.is_none_or(|at| at > now);
            let ours = rule.session.is_none_or(|only| only == session);
            let found = match (rule.action.as_str(), rule.session) {
                (AUTO, Some(_)) => AllowAll::Auto,
                (EVERYTHING, Some(_)) => AllowAll::EverythingSession,
                (EVERYTHING, None) => AllowAll::EverythingProject,
                (FULL, Some(_)) => AllowAll::Session,
                (FULL, None) => AllowAll::Project,
                _ => return None,
            };
            (here && ours).then_some((rule, found))
        })
    }

    pub fn his_of(&self, session: SessionId) -> Option<His> {
        self.his_chats.contains(&session).then_some(self.his)
    }

    pub fn everywhere_on(&self) -> bool {
        self.rules.iter().any(|rule| rule.id == FULL_EVERYWHERE)
    }

    pub fn mode(&self, project: ProjectId, session: SessionId, now: UnixMs) -> AllowAll {
        if let Some((_, choice)) = self.shown.filter(|(shown, _)| *shown == session) {
            return choice;
        }
        let draft = if session.0 == 0 {
            self.draft
        } else {
            AllowAll::Ask
        };
        self.standing(project, session, now)
            .map(|(_, found)| found)
            .fold(draft, AllowAll::max)
    }

    pub fn choose(
        &mut self,
        port: &mut dyn AgentPort,
        project: ProjectId,
        session: SessionId,
        choice: AllowAll,
        now: UnixMs,
        person: forge_core::ipc::PersonTarget,
    ) {
        let standing: Vec<(RuleId, AllowAll)> = self
            .standing(project, session, now)
            .map(|(rule, found)| (rule.id, found))
            .collect();
        let draft = session.0 == 0;
        self.error = None;
        if draft {
            self.draft = match choice {
                AllowAll::Project | AllowAll::Forge => AllowAll::Ask,
                other => other,
            };
        }
        let kept = standing.iter().any(|(_, found)| *found == choice);
        let waits_for_chat = draft && !matches!(choice, AllowAll::Project | AllowAll::Forge);
        if choice == AllowAll::Forge && !kept {
            self.switch(port, true, session, person);
        } else if choice != AllowAll::Ask && !kept && !waits_for_chat {
            let id = port.act(
                APPROVAL_RULE_ADD,
                rule_input(choice, project, session),
                person,
            );
            self.calls.insert(id, session);
        }
        for (rule, _) in standing.iter().filter(|(_, found)| *found != choice) {
            if *rule == FULL_EVERYWHERE {
                self.switch(port, false, session, person);
                continue;
            }
            let id = port.act(APPROVAL_RULE_REMOVE, json!({"id": rule.0}), person);
            self.calls.insert(id, session);
        }
        self.shown = self
            .calls
            .values()
            .any(|known| *known == session)
            .then_some((session, choice));
    }

    fn switch(
        &mut self,
        port: &mut dyn AgentPort,
        on: bool,
        session: SessionId,
        person: forge_core::ipc::PersonTarget,
    ) {
        let input = json!({"key": FULL_CONTROL, "flag": on, "layer": "app"});
        let id = port.act(SETTINGS_SET, input, person);
        self.calls.insert(id, session);
        self.switches.insert(id, on);
    }

    fn everywhere(&mut self, on: bool) {
        self.rules.retain(|rule| rule.id != FULL_EVERYWHERE);
        if on {
            self.rules.push(RuleRow {
                id: FULL_EVERYWHERE,
                action: FULL.to_owned(),
                project: ProjectId(0),
                role: None,
                session: None,
                expires_ms: None,
                created_ms: 0,
                created_by: String::new(),
            });
        }
    }

    pub fn add(&mut self, rule: RuleRow) {
        if stands_for_many(&rule.action) && !self.rules.iter().any(|known| known.id == rule.id) {
            self.rules.push(rule);
        }
    }

    pub fn apply_event(&mut self, event: &Event) -> bool {
        if event.kind == SETTINGS_CHANGED
            && event.payload.get("key").and_then(|key| key.as_str()) == Some(FULL_CONTROL)
        {
            let on = event.payload.get("value").and_then(|on| on.as_bool());
            self.everywhere(on == Some(true));
            return false;
        }
        if event.kind != RULE_CHANGED {
            return false;
        }
        let rule = event
            .payload
            .get("rule")
            .and_then(|rule| serde_json::from_value::<RuleRow>(rule.clone()).ok());
        let removed = event
            .payload
            .get("removed")
            .and_then(serde_json::Value::as_bool);
        if let (Some(rule), Some(removed)) = (rule, removed) {
            if removed {
                self.rules.retain(|known| known.id != rule.id);
            } else {
                self.add(rule);
            }
        }
        true
    }

    pub fn apply(
        &mut self,
        command: PortCommandId,
        result: &Result<PortOutcome, String>,
    ) -> Option<(SessionId, Option<String>)> {
        if self.read == Some(command) {
            self.read = None;
            if let Ok(PortOutcome::Read { outcome, .. }) = result
                && let Some(rows) = outcome.data.get("rows")
                && let Ok(rows) = serde_json::from_value::<Vec<RuleRow>>(rows.clone())
            {
                self.rules.clear();
                for rule in rows {
                    self.add(rule);
                }
            }
            return Some((SessionId(0), None));
        }
        let session = self.calls.remove(&command)?;
        if let (Some(on), Ok(_)) = (self.switches.remove(&command), result) {
            self.everywhere(on);
        }
        match result {
            Ok(PortOutcome::Acted { outcome, .. }) => {
                let rule = outcome
                    .data
                    .get("rule")
                    .and_then(|rule| serde_json::from_value(rule.clone()).ok());
                let gone = outcome.data.get("id").and_then(serde_json::Value::as_i64);
                if let Some(rule) = rule {
                    self.add(rule);
                } else if let Some(id) = gone {
                    self.rules.retain(|known| known.id.0 != id);
                }
            }
            Ok(_) => {}
            Err(message) => self.error = Some(message.clone()),
        }
        if !self.calls.values().any(|known| *known == session) {
            self.shown = None;
        }
        Some((session, result.as_ref().err().cloned()))
    }
}

fn rule_input(choice: AllowAll, project: ProjectId, session: SessionId) -> serde_json::Value {
    let action = if choice == AllowAll::Auto { AUTO } else { FULL };
    let mut input = json!({"action": action, "project": project.0});
    if choice != AllowAll::Project {
        input["session"] = json!(session.0);
    }
    input
}

pub fn allow_session(
    port: &mut dyn AgentPort,
    project: ProjectId,
    session: SessionId,
    choice: AllowAll,
) -> PortCommandId {
    port.act(
        APPROVAL_RULE_ADD,
        rule_input(choice, project, session),
        forge_core::ipc::PersonTarget {
            project: Some(project),
            session: Some(session),
        },
    )
}

pub(super) fn label(mode: AllowAll) -> &'static str {
    match mode {
        AllowAll::Ask => ASK_LABEL,
        AllowAll::Auto => AUTO_LABEL,
        AllowAll::EverythingSession | AllowAll::EverythingProject => ALL_LABEL,
        AllowAll::Session | AllowAll::Project | AllowAll::Forge => FULL_LABEL,
    }
}

fn chip_font(theme: &Theme, mode: AllowAll) -> egui::FontId {
    match mode {
        AllowAll::Ask => font_regular(theme.text.chip),
        _ => font_medium(theme.text.chip),
    }
}

pub(super) fn chip_width(ui: &Ui, theme: &Theme, mode: AllowAll) -> f32 {
    crate::theme::text_width(ui.painter(), label(mode), chip_font(theme, mode)) + 14.0
}

fn option(
    ui: &mut Ui,
    theme: &Theme,
    (id, title, detail): (&str, &str, &str),
    active: bool,
) -> bool {
    let c = theme.colors;
    let (pad, mark) = (theme.space.s10, 16.0);
    let width = ui.available_width();
    let text_left = pad + mark + theme.space.s8;
    let room = width - text_left - pad;
    let title_text = ui.painter().layout(
        title.to_owned(),
        font_medium(theme.text.dense),
        c.text_strong,
        room,
    );
    let detail_text = ui.painter().layout(
        detail.to_owned(),
        font_regular(theme.text.small),
        c.text_muted,
        room,
    );
    let title_height = title_text.size().y;
    let height = 2.0 * theme.space.s8 + title_height + 2.0 + detail_text.size().y;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    AgentControl::menu_item(id, title)
        .selected(active)
        .protected()
        .attach(ui, &response);
    if active || response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r8), c.hover);
    }
    let top = rect.top() + theme.space.s8;
    if active {
        let mark_rect = Rect::from_center_size(
            pos2(rect.left() + pad + mark / 2.0, top + title_height / 2.0),
            vec2(mark, mark),
        );
        icons::CHECK.paint(ui, mark_rect, c.primary_bg);
    }
    let left = rect.left() + text_left;
    ui.painter()
        .galley(pos2(left, top), title_text, c.text_strong);
    ui.painter().galley(
        pos2(left, top + title_height + 2.0),
        detail_text,
        c.text_muted,
    );
    response.clicked()
}

fn line(ui: &mut Ui, theme: &Theme, text: &str, colour: Color32) {
    let edges = egui::Margin::symmetric(theme.space.s10 as i8, theme.space.s4 as i8);
    egui::Frame::new().inner_margin(edges).show(ui, |ui| {
        let words = egui::RichText::new(text)
            .font(font_regular(theme.text.meta))
            .color(colour);
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.label(words)
        });
    });
}

fn asks_before(ui: &mut Ui, theme: &Theme) {
    let c = theme.colors;
    line(ui, theme, STILL_ASKS, c.text_muted);
    ui.add_space(theme.space.s4);
    let chips = egui::Frame::new().inner_margin(egui::Margin::symmetric(theme.space.s10 as i8, 0));
    let row = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing = vec2(theme.space.s6, theme.space.s6);
        for (index, text) in ASKS_BEFORE.iter().enumerate() {
            let galley = ui.painter().layout_no_wrap(
                (*text).to_owned(),
                font_regular(theme.text.meta),
                c.text_2,
            );
            let size = galley.size() + vec2(18.0, 6.0);
            if ui.available_width() < size.x && index > 0 {
                ui.end_row();
            }
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            ui.painter().rect(
                rect,
                CornerRadius::same(theme.radii.r7),
                c.surface,
                Stroke::new(1.0, c.border),
                egui::StrokeKind::Inside,
            );
            ui.painter()
                .galley(rect.min + vec2(9.0, 3.0), galley, c.text_2);
        }
    };
    chips.show(ui, |ui| ui.horizontal_wrapped(row));
}

pub(super) fn his_chip_width(ui: &Ui, theme: &Theme, his: His) -> f32 {
    crate::theme::text_width(ui.painter(), his.label(), his_font(theme, his)) + 14.0
}

fn his_font(theme: &Theme, his: His) -> egui::FontId {
    chip_font(
        theme,
        if his == His::Ask {
            AllowAll::Ask
        } else {
            AllowAll::Auto
        },
    )
}

fn chip(
    ui: &Ui,
    theme: &Theme,
    (rect, button): (Rect, &egui::Response),
    (label, font): (&str, egui::FontId),
    mode: AllowAll,
) {
    let c = theme.colors;
    let (fill, border, text) = match (mode, button.hovered()) {
        (AllowAll::Auto, true) => (c.hover, c.primary_bg, c.text_strong),
        (AllowAll::Auto, false) => (c.surface, c.primary_bg, c.text_strong),
        (AllowAll::Ask, true) => (c.hover, c.border, c.text_2),
        (AllowAll::Ask, false) => (c.surface, c.border, c.text_2),
        _ => (c.needs_bg, c.needs_border, c.needs_text),
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r7),
        fill,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        font,
        text,
    );
}

pub(super) fn show_his(ui: &mut Ui, theme: &Theme, his: His) -> Option<His> {
    let c = theme.colors;
    let (rect, button) = ui.allocate_exact_size(
        vec2(his_chip_width(ui, theme, his), theme.sizes.small_btn),
        Sense::click(),
    );
    AgentControl::button("composer.allow", format!("{HIS_TITLE}: {}", his.value()))
        .attach(ui, &button);
    let look = match his {
        His::Ask => AllowAll::Ask,
        His::Careful => AllowAll::Auto,
        His::Full => AllowAll::Session,
    };
    chip(
        ui,
        theme,
        (rect, &button),
        (his.label(), his_font(theme, his)),
        look,
    );
    let mut picked = None;
    egui::Popup::menu(&button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(theme.space.s4)
        .width(MENU_WIDTH)
        .frame(crate::sessions::popup_frame(theme))
        .show_solid(&button.ctx, |ui| {
            ui.set_width(MENU_WIDTH);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add_space(theme.space.s4);
            line(ui, theme, HIS_TITLE, c.text_muted);
            ui.add_space(theme.space.s2);
            for (choice, title, detail) in HIS_CHOICES {
                let id = format!("composer.allow.his:{}", choice.value());
                if option(ui, theme, (&id, title, detail), choice == his) {
                    picked = (choice != his).then_some(choice);
                    egui::Popup::close_all(ui.ctx());
                }
            }
            ui.separator();
            line(ui, theme, HIS_NOTE, c.text_muted);
            if his == His::Full {
                line(ui, theme, FULL_NEVER, c.text_2);
                line(ui, theme, FULL_RISK, c.text_muted);
            }
            ui.add_space(theme.space.s8);
        });
    picked
}

pub(super) fn show(
    ui: &mut Ui,
    theme: &Theme,
    book: &AllowBook,
    mode: AllowAll,
    engine: EngineKind,
    other_heads: bool,
) -> Option<AllowAll> {
    let c = theme.colors;
    let (rect, button) = ui.allocate_exact_size(
        vec2(chip_width(ui, theme, mode), theme.sizes.small_btn),
        Sense::click(),
    );
    let name = match mode {
        AllowAll::Ask => "Approvals: ask me",
        AllowAll::Auto => "Approvals: auto",
        AllowAll::EverythingSession => "Approvals: allow all in this session",
        AllowAll::EverythingProject => "Approvals: allow all in this project",
        AllowAll::Session => "Approvals: full control in this session",
        AllowAll::Project => "Approvals: full control in this project",
        AllowAll::Forge => "Approvals: full control in all of Forge",
    };
    AgentControl::button("composer.allow", name).attach(ui, &button);
    chip(
        ui,
        theme,
        (rect, &button),
        (label(mode), chip_font(theme, mode)),
        mode,
    );
    let mut picked = None;
    egui::Popup::menu(&button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(theme.space.s4)
        .width(MENU_WIDTH)
        .frame(crate::sessions::popup_frame(theme))
        .show_solid(&button.ctx, |ui| {
            ui.set_width(MENU_WIDTH);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add_space(theme.space.s4);
            line(ui, theme, TITLE, c.text_muted);
            if mode == AllowAll::Forge {
                line(ui, theme, FORGE_WIDE, c.needs_text);
            }
            ui.add_space(theme.space.s2);
            let options = [
                (
                    AllowAll::Ask,
                    (
                        "composer.allow.ask",
                        "Ask me",
                        "Reading and editing in the project run. Every other step asks.",
                    ),
                ),
                (
                    AllowAll::Auto,
                    (
                        "composer.allow.auto",
                        "Auto",
                        "Normal work in the project just runs: builds, tests, commits, local servers.",
                    ),
                ),
                (
                    AllowAll::Session,
                    (
                        "composer.allow.session",
                        "Full control in this session",
                        "Nothing asks: every command, pushes, installs, deletes, other folders. Its heads too.",
                    ),
                ),
                (
                    AllowAll::Project,
                    (
                        "composer.allow.project",
                        "Full control in this project",
                        "Every session of this project.",
                    ),
                ),
                (
                    AllowAll::Forge,
                    (
                        "composer.allow.forge",
                        "Full control in all of Forge",
                        "Every session of every project, and they may work in each other's projects.",
                    ),
                ),
            ];
            for (choice, words) in options {
                if option(ui, theme, words, choice == mode) {
                    picked = (choice != mode).then_some(choice);
                    egui::Popup::close_all(ui.ctx());
                }
            }
            ui.separator();
            match &book.error {
                Some(error) => line(ui, theme, &format!("Not changed: {error}"), c.error),
                None if mode.full() => {
                    line(ui, theme, FULL_NEVER, c.text_2);
                    line(ui, theme, FULL_RISK, c.text_muted);
                    if engine != EngineKind::Claude || other_heads {
                        line(ui, theme, LATER_NOTE, c.text_muted);
                    }
                }
                None if mode.older() => line(ui, theme, OLD_ALL, c.text_muted),
                None => match engine {
                    EngineKind::Claude => {
                        asks_before(ui, theme);
                        if other_heads {
                            ui.add_space(theme.space.s8);
                            line(ui, theme, OTHERS_LINE, c.text_muted);
                        }
                    }
                    EngineKind::Codex => line(ui, theme, CODEX_NOTE, c.text_muted),
                    _ => line(ui, theme, OTHER_NOTE, c.text_muted),
                },
            }
            ui.add_space(theme.space.s8);
        });
    picked
}
