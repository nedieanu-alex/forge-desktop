use std::path::PathBuf;

use egui::{
    Align, CornerRadius, FontId, Id, Layout, Rect, RichText, ScrollArea, Sense, Stroke, Ui,
    UiBuilder, pos2, vec2,
};
use forge_core::ProjectId;
use forge_core::ipc_m8::{CallRefusal, LibraryCall, LibraryReply, Where};
use forge_core::views_m8::ImportEntry;

use super::kit::{self, Btn, Check, TextBox};
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::drive::mark::{agent_list, scroll_bars};
use crate::theme::{Theme, font_regular, font_semibold};

const PICK: &str = "forge-skill-import-pick";
const FOLDER: &str = "forge-skill-import-folder";
const SHOWN_ROWS: f32 = 4.0;
const WAITING: &str = "waiting for the daemon's answer";

pub fn take_folder_pick(ctx: &egui::Context) -> bool {
    ctx.data_mut(|data| data.remove_temp::<bool>(Id::unique(PICK)))
        .unwrap_or(false)
}

pub fn set_folder(ctx: &egui::Context, folder: PathBuf) {
    ctx.data_mut(|data| data.insert_temp(Id::unique(FOLDER), folder));
}

#[derive(Debug)]
struct Row {
    entry: ImportEntry,
    on: bool,
}

#[derive(Debug)]
struct Found {
    rows: Vec<Row>,
    left_out: u32,
    path: String,
}

#[derive(Debug, Default)]
pub struct State {
    pub(super) open: bool,
    path: String,
    everywhere: bool,
    found: Option<Found>,
    finding: Option<(PortCommandId, String)>,
    saving: Option<PortCommandId>,
    error: Option<String>,
    done: Option<String>,
}

impl State {
    pub(super) fn toggle(&mut self) {
        self.open = !self.open;
        self.done = None;
        self.error = None;
        self.found = None;
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.found = None;
        self.error = None;
    }

    pub(super) fn done(&self) -> Option<&str> {
        self.done.as_deref()
    }

    pub(super) fn reconnected(&mut self) {
        self.finding = None;
        self.saving = None;
    }

    fn at(&self, project: ProjectId) -> Where {
        if self.everywhere {
            Where::Yours
        } else {
            Where::Project(project)
        }
    }

    fn find(&mut self, port: &mut dyn AgentPort, project: ProjectId) {
        let path = self.path.trim().to_owned();
        if path.is_empty() {
            return;
        }
        self.found = None;
        self.error = None;
        let id = port.library(LibraryCall::SkillImportFind {
            at: self.at(project),
            path: path.clone(),
        });
        self.finding = Some((id, path));
    }

    pub(super) fn apply(
        &mut self,
        id: PortCommandId,
        result: &Result<PortOutcome, String>,
    ) -> Option<bool> {
        let finding = self.finding.as_ref().is_some_and(|(want, _)| *want == id);
        if !finding && self.saving != Some(id) {
            return None;
        }
        let path = if finding {
            self.finding.take().map(|(_, path)| path)
        } else {
            self.saving = None;
            None
        };
        let reply = match result {
            Ok(PortOutcome::Library { reply }) => reply,
            Ok(_) => return Some(false),
            Err(why) => {
                self.error = Some(why.clone());
                return Some(false);
            }
        };
        match reply.as_ref() {
            LibraryReply::Found { entries, left_out } => {
                self.found = path.map(|path| Found {
                    rows: entries
                        .iter()
                        .map(|entry| Row {
                            on: entry.problem.is_none(),
                            entry: entry.clone(),
                        })
                        .collect(),
                    left_out: *left_out,
                    path,
                });
            }
            LibraryReply::Imported { at, saved, skipped } => {
                self.done = Some(result_line(*at, saved.len(), skipped));
                self.close();
                return Some(true);
            }
            LibraryReply::Refused(refusal) => self.error = Some(refusal_text(refusal)),
            _ => {}
        }
        Some(false)
    }
}

fn refusal_text(refusal: &CallRefusal) -> String {
    let text = match refusal {
        CallRefusal::Invalid { why, .. } => why.clone(),
        other => other.to_string(),
    };
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

fn counted(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn result_line(at: Where, saved: usize, skipped: &[ImportEntry]) -> String {
    let place = match at {
        Where::Yours => "all projects",
        Where::Project(_) => "this project",
    };
    let mut line = format!(
        "Imported {} into {place}.",
        counted(saved, "skill", "skills")
    );
    if !skipped.is_empty() {
        let left: Vec<String> = skipped
            .iter()
            .map(|entry| {
                let why = entry.problem.as_deref().unwrap_or("not saved");
                format!("/{} ({why})", entry.name)
            })
            .collect();
        line.push_str(&format!(" Not imported: {}.", left.join(", ")));
    }
    line
}

pub(super) fn show(
    ui: &mut Ui,
    theme: &Theme,
    state: &mut State,
    port: &mut dyn AgentPort,
    project: ProjectId,
) {
    if let Some(folder) = ui
        .ctx()
        .data_mut(|data| data.remove_temp::<PathBuf>(Id::unique(FOLDER)))
    {
        state.path = folder.display().to_string();
        state.find(port, project);
    }
    ui.label(
        RichText::new("Import from a folder")
            .font(font_semibold(theme.text.session_title))
            .color(theme.colors.text),
    );
    kit::muted_sized(
        ui,
        theme,
        "Each skill is a SKILL.md in its own folder, or a .md file. Scripts and other files are not copied.",
        theme.text.dense,
    );
    let entered = path_row(ui, theme, state);
    if state
        .found
        .as_ref()
        .is_some_and(|found| found.path != state.path.trim())
    {
        state.found = None;
    }
    let mut find = entered;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        ui.set_min_height(theme.sizes.button);
        kit::muted_sized(ui, theme, "Save to", theme.text.dense);
        let items = [
            ("skills.import.at.project", "This project"),
            ("skills.import.at.yours", "All projects"),
        ];
        let current = usize::from(state.everywhere);
        if let Some(picked) = kit::Seg::new("", &items, Some(current))
            .protected()
            .show(ui, theme)
        {
            state.everywhere = picked == 1;
            find |= state.found.is_some();
        }
        let off = if state.path.trim().is_empty() {
            Some("Choose or type a folder first")
        } else {
            state.finding.as_ref().map(|_| WAITING)
        };
        find |= Btn::new("skills.import.find", "Find skills")
            .off(off)
            .protected()
            .clicked(ui, theme);
        if Btn::new("skills.import.close", "Close")
            .quiet()
            .clicked(ui, theme)
        {
            state.close();
        }
    });
    if !state.open {
        return;
    }
    if find {
        state.find(port, project);
    }
    if let Some(error) = &state.error {
        kit::banner(ui, theme, error, None);
    }
    if state.finding.is_some() {
        kit::note(ui, theme, "Reading the folder…");
    }
    let saving = state.saving.is_some();
    let at = state.at(project);
    if let Some(found) = &mut state.found
        && results(ui, theme, found, saving)
    {
        let names = found
            .rows
            .iter()
            .filter(|row| row.on)
            .map(|row| row.entry.name.clone())
            .collect();
        state.saving = Some(port.library(LibraryCall::SkillImport {
            at,
            path: found.path.clone(),
            names,
        }));
    }
}

fn path_row(ui: &mut Ui, theme: &Theme, state: &mut State) -> bool {
    let browse = || Btn::new("skills.import.browse", "Choose folder…").protected();
    let room = (ui.available_width() - browse().natural_width(ui, theme) - theme.space.s8).max(0.0);
    let mut entered = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        let field = TextBox::new("skills.import.path", "Folder with skills")
            .hint("Folder with skills")
            .width(room)
            .mono(true)
            .protected()
            .show(ui, theme, &mut state.path);
        entered = kit::entered(&field);
        if browse().clicked(ui, theme) {
            ui.ctx()
                .data_mut(|data| data.insert_temp(Id::unique(PICK), true));
            ui.ctx().request_repaint();
        }
    });
    entered
}

fn results(ui: &mut Ui, theme: &Theme, found: &mut Found, saving: bool) -> bool {
    let count = found.rows.len();
    let mut summary = match count {
        0 => "No skills found.".to_owned(),
        n => format!("{} found.", counted(n, "skill", "skills")),
    };
    match found.left_out {
        0 => {}
        1 => summary.push_str(" 1 other file or folder was left out."),
        n => summary.push_str(&format!(" {n} other files or folders were left out.")),
    }
    kit::muted_sized(ui, theme, &summary, theme.text.dense);
    if count == 0 {
        return false;
    }
    let row_h = theme.sizes.skill_row;
    egui::Frame::new()
        .fill(theme.colors.surface_2)
        .stroke(Stroke::new(1.0, theme.colors.border))
        .corner_radius(CornerRadius::same(theme.radii.r10))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.set_width(ui.available_width());
            let out = ScrollArea::vertical()
                .id_salt("skills.import.list")
                .max_height(row_h * SHOWN_ROWS)
                .auto_shrink([false, true])
                .show_rows(ui, row_h, count, |ui, range| {
                    for index in range {
                        entry_row(ui, theme, &mut found.rows[index], index);
                    }
                });
            scroll_bars(ui, out.id);
            let shown = out.inner_rect.height() / row_h;
            let first = (out.state.clamped_offset().y / row_h) as usize + 1;
            agent_list(
                ui,
                out.id,
                count,
                first,
                (first + shown as usize).min(count),
            );
        });
    let ticked = found.rows.iter().filter(|row| row.on).count();
    let label = format!("Import {}", counted(ticked, "skill", "skills"));
    let off = if ticked == 0 {
        Some("Nothing is ticked")
    } else {
        saving.then_some(WAITING)
    };
    Btn::new("skills.import.go", &label)
        .primary()
        .off(off)
        .protected()
        .clicked(ui, theme)
}

fn entry_row(ui: &mut Ui, theme: &Theme, row: &mut Row, index: usize) {
    let c = theme.colors;
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme.sizes.skill_row),
        Sense::hover(),
    );
    let pad = theme.space.s14;
    let side = theme.sizes.check_box;
    let boxed = Rect::from_min_size(
        pos2(rect.left() + pad, rect.center().y - side / 2.0),
        vec2(side, side),
    );
    if ui.clip_rect().contains_rect(boxed) {
        let mut slot = ui.new_child(
            UiBuilder::new()
                .max_rect(boxed)
                .layout(Layout::left_to_right(Align::Center)),
        );
        let problem = row.entry.problem.as_deref();
        let id = match problem {
            None => format!("skills.import.pick.{}", row.entry.name),
            Some(_) => format!("skills.import.skipped.{index}"),
        };
        let label = format!("Import /{}", row.entry.name);
        if Check::new(&id, &label, row.on)
            .text("")
            .off(problem)
            .protected()
            .show(&mut slot, theme)
        {
            row.on = !row.on;
        }
    }
    let left = boxed.right() + theme.space.s12;
    let room = rect.right() - pad - left;
    let name = kit::elided(
        ui,
        &format!("/{}", row.entry.name),
        FontId::monospace(theme.text.button),
        c.text,
        room,
    );
    let about = row
        .entry
        .problem
        .as_deref()
        .unwrap_or(&row.entry.description);
    let about = kit::elided(
        ui,
        about,
        font_regular(theme.text.dense),
        c.text_muted,
        room,
    );
    let top = rect.center().y - (name.size().y + about.size().y) / 2.0;
    let below = top + name.size().y;
    ui.painter().galley(pos2(left, top), name, c.text);
    ui.painter().galley(pos2(left, below), about, c.text_muted);
    if index > 0 {
        ui.painter()
            .hline(rect.x_range(), rect.top(), Stroke::new(1.0, c.border));
    }
}
