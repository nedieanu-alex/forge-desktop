use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use egui::text::{CCursor, CCursorRange};
use egui::{
    CornerRadius, Key, Modifiers, Rect, Response, RichText, Stroke, TextEdit, Ui, pos2, vec2,
};
use forge_core::editor_files::{TRASH_UNAVAILABLE, check_name, trash_name};

use super::{Explorer, ExplorerAction};
use crate::drive::AgentControl;
use crate::ide::agent_id::path_hex;
use crate::theme::{Theme, font_regular};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileRequest {
    Create {
        path: PathBuf,
        folder: bool,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    Move {
        from: PathBuf,
        to: PathBuf,
        is_dir: bool,
    },
    Replace {
        from: PathBuf,
        to: PathBuf,
        is_dir: bool,
    },
    Delete {
        path: PathBuf,
        is_dir: bool,
        permanent: bool,
    },
}

#[derive(Default)]
pub(super) enum Mode {
    #[default]
    Idle,
    Rename {
        path: PathBuf,
        text: String,
        fresh: bool,
    },
    Create {
        dir: PathBuf,
        folder: bool,
        text: String,
        fresh: bool,
    },
    ConfirmDelete {
        path: PathBuf,
        is_dir: bool,
    },
    ConfirmReplace {
        from: PathBuf,
        to: PathBuf,
        is_dir: bool,
    },
    ConfirmPermanent {
        path: PathBuf,
        is_dir: bool,
        why: String,
    },
}

#[derive(Default)]
pub(super) struct Ops {
    pub mode: Mode,
    pub error: Option<String>,
    pub unsaved: BTreeSet<PathBuf>,
    pub active: bool,
    pub target: Option<(PathBuf, bool)>,
    pub waiting: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MenuChoice {
    NewFile,
    NewFolder,
    Rename,
    Delete,
    CopyPath,
    Reveal,
}

const MENU_ITEMS: [(MenuChoice, &str, &str); 6] = [
    (MenuChoice::NewFile, "new_file", "New file"),
    (MenuChoice::NewFolder, "new_folder", "New folder"),
    (MenuChoice::Rename, "rename", "Rename"),
    (MenuChoice::Delete, "delete", "Delete"),
    (MenuChoice::CopyPath, "copy_path", "Copy path"),
    (MenuChoice::Reveal, "reveal", "Reveal in file manager"),
];

fn parent_of(path: &Path) -> PathBuf {
    path.parent().map(Path::to_path_buf).unwrap_or_default()
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl Explorer {
    pub fn set_unsaved(&mut self, paths: BTreeSet<PathBuf>) {
        self.ops.unsaved = paths;
    }

    pub fn file_done(&mut self, request: &FileRequest) {
        self.ops.mode = Mode::Idle;
        self.ops.error = None;
        self.ops.waiting = false;
        match request {
            FileRequest::Create {
                path,
                folder: false,
            } => self.selected = Some(path.clone()),
            FileRequest::Rename { from, to } | FileRequest::Move { from, to, .. } => {
                self.follow_move(from, to);
            }
            FileRequest::Replace { to, .. } => {
                self.selected = self
                    .selected
                    .take()
                    .filter(|selected| !selected.starts_with(to));
                self.expanded.retain(|dir| !dir.starts_with(to));
            }
            FileRequest::Delete { path, .. } => {
                if self
                    .selected
                    .as_deref()
                    .is_some_and(|selected| selected.starts_with(path))
                {
                    self.selected = None;
                }
                self.expanded.retain(|dir| !dir.starts_with(path));
            }
            FileRequest::Create { .. } => {}
        }
        self.refresh();
    }

    fn follow_move(&mut self, from: &Path, to: &Path) {
        let moved: Vec<PathBuf> = self
            .expanded
            .iter()
            .filter(|dir| dir.starts_with(from))
            .cloned()
            .collect();
        for dir in moved {
            self.expanded.remove(&dir);
            if let Ok(rest) = dir.strip_prefix(from) {
                self.expanded.insert(to.join(rest));
            }
        }
        if let Some(selected) = self.selected.as_deref()
            && let Ok(rest) = selected.strip_prefix(from)
        {
            self.selected = Some(to.join(rest));
        }
    }

    pub fn mark_waiting(&mut self) {
        self.ops.waiting = true;
    }

    pub fn move_clashed(&mut self, request: &FileRequest) {
        if let FileRequest::Move { from, to, is_dir } = request {
            self.ask_replace(from.clone(), to.clone(), *is_dir);
        }
    }

    pub(super) fn ask_replace(&mut self, from: PathBuf, to: PathBuf, is_dir: bool) {
        self.ops.error = None;
        self.ops.waiting = false;
        self.ops.mode = Mode::ConfirmReplace { from, to, is_dir };
    }

    pub fn file_failed(&mut self, message: String) {
        self.ops.waiting = false;
        if matches!(self.ops.mode, Mode::ConfirmDelete { .. }) {
            let Mode::ConfirmDelete { path, is_dir } = std::mem::take(&mut self.ops.mode) else {
                return;
            };
            if message.contains(TRASH_UNAVAILABLE) {
                let first = message.split("; ").next().unwrap_or_default();
                let why = first.rsplit(": ").next().unwrap_or(first).to_owned();
                self.ops.mode = Mode::ConfirmPermanent { path, is_dir, why };
                return;
            }
        }
        if matches!(self.ops.mode, Mode::ConfirmPermanent { .. }) {
            self.ops.mode = Mode::Idle;
        }
        self.ops.error = Some(message);
    }

    pub fn is_editing_name(&self) -> bool {
        matches!(self.ops.mode, Mode::Rename { .. } | Mode::Create { .. })
    }

    fn default_dir(&self) -> PathBuf {
        match &self.ops.target {
            Some((path, true)) => path.clone(),
            Some((path, false)) => parent_of(path),
            None => self.root.clone().unwrap_or_default(),
        }
    }

    pub(super) fn begin_create(&mut self, dir: PathBuf, folder: bool) {
        if self.root.as_deref() != Some(dir.as_path()) {
            self.expanded.insert(dir.clone());
            if !self.listings.contains_key(&dir) {
                self.request_scan(&dir);
            }
        }
        self.ops.error = None;
        self.ops.mode = Mode::Create {
            dir,
            folder,
            text: String::new(),
            fresh: true,
        };
    }

    pub(super) fn begin_rename(&mut self, path: PathBuf) {
        self.ops.error = None;
        self.ops.mode = Mode::Rename {
            text: name_of(&path),
            path,
            fresh: true,
        };
    }

    pub(super) fn begin_delete(&mut self, path: PathBuf, is_dir: bool) {
        self.ops.error = None;
        self.ops.mode = Mode::ConfirmDelete { path, is_dir };
    }

    pub(super) fn cancel_edit(&mut self) {
        self.ops.mode = Mode::Idle;
        self.ops.error = None;
    }

    pub(super) fn apply_choice(
        &mut self,
        ctx: &egui::Context,
        path: PathBuf,
        is_dir: bool,
        choice: MenuChoice,
    ) {
        match choice {
            MenuChoice::NewFile | MenuChoice::NewFolder => {
                let dir = if is_dir { path } else { parent_of(&path) };
                self.begin_create(dir, choice == MenuChoice::NewFolder);
            }
            MenuChoice::Rename => self.begin_rename(path),
            MenuChoice::Delete => self.begin_delete(path, is_dir),
            MenuChoice::CopyPath => ctx.copy_text(path.display().to_string()),
            MenuChoice::Reveal => {
                let folder = if is_dir { path } else { parent_of(&path) };
                crate::settings::general::open_folder(ctx, &folder);
            }
        }
    }

    pub(super) fn menu_contents(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        path: &Path,
    ) -> Option<MenuChoice> {
        let mut chosen = None;
        let hex = path_hex(path, self.root.as_deref());
        for (choice, key, label) in MENU_ITEMS {
            let item = ui.button(
                RichText::new(label)
                    .font(font_regular(theme.text.dense))
                    .color(theme.colors.text_2),
            );
            let control = AgentControl::menu_item(format!("explorer.menu.{key}:{hex}"), label);
            let control = if choice == MenuChoice::Delete {
                control.protected()
            } else {
                control
            };
            control.attach(ui, &item);
            if item.clicked() {
                chosen = Some(choice);
                egui::Popup::close_all(ui.ctx());
            }
        }
        chosen
    }

    pub(super) fn handle_keys(&mut self, ui: &mut Ui) {
        let rect = ui.max_rect();
        let pressed_outside = ui.input(|input| {
            input.pointer.any_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|at| !rect.contains(at))
        });
        if pressed_outside {
            self.ops.active = false;
        }
        if !self.ops.active || !matches!(self.ops.mode, Mode::Idle) {
            return;
        }
        let Some((path, is_dir)) = self.ops.target.clone() else {
            return;
        };
        let (rename, delete) = ui.input_mut(|input| {
            (
                input.consume_key(Modifiers::NONE, Key::F2),
                input.consume_key(Modifiers::NONE, Key::Delete),
            )
        });
        if rename {
            self.begin_rename(path);
        } else if delete {
            self.begin_delete(path, is_dir);
        }
    }

    pub(super) fn header_new_file(&mut self, response: &Response) {
        if response.clicked() {
            self.ops.active = true;
            let dir = self.default_dir();
            self.begin_create(dir, false);
        }
    }

    fn clash(&self, dir: &Path, name: &str, except: Option<&Path>) -> bool {
        let lower = name.to_lowercase();
        self.listings.get(dir).is_some_and(|listing| {
            listing.entries.iter().any(|entry| {
                entry.name.to_lowercase() == lower && Some(entry.path.as_path()) != except
            })
        })
    }

    fn check_new_name(&self, dir: &Path, name: &str, except: Option<&Path>) -> Result<(), String> {
        check_name(name).map_err(|err| match err.next {
            Some(next) => format!("{}; {next}", err.message),
            None => err.message,
        })?;
        if self.clash(dir, name, except) {
            return Err(format!(
                "\"{name}\" already exists in this folder; pick another name"
            ));
        }
        Ok(())
    }

    fn commit_name(&mut self) -> Option<FileRequest> {
        let request = match &self.ops.mode {
            Mode::Create {
                dir, folder, text, ..
            } => {
                let name = text.trim().to_owned();
                if let Err(message) = self.check_new_name(dir, &name, None) {
                    self.ops.error = Some(message);
                    return None;
                }
                FileRequest::Create {
                    path: dir.join(&name),
                    folder: *folder,
                }
            }
            Mode::Rename { path, text, .. } => {
                let name = text.trim().to_owned();
                if name == name_of(path) {
                    self.cancel_edit();
                    return None;
                }
                let dir = parent_of(path);
                if let Err(message) = self.check_new_name(&dir, &name, Some(path)) {
                    self.ops.error = Some(message);
                    return None;
                }
                FileRequest::Rename {
                    from: path.clone(),
                    to: dir.join(&name),
                }
            }
            Mode::Idle
            | Mode::ConfirmDelete { .. }
            | Mode::ConfirmPermanent { .. }
            | Mode::ConfirmReplace { .. } => return None,
        };
        self.ops.error = None;
        self.ops.waiting = true;
        Some(request)
    }

    pub(super) fn rename_field(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        row: Rect,
        label_x: f32,
    ) -> Option<ExplorerAction> {
        let Mode::Rename { text, fresh, .. } = &mut self.ops.mode else {
            return None;
        };
        let field = Rect::from_min_max(
            pos2(label_x - theme.space.s4, row.top() + 1.0),
            pos2(row.right() - theme.space.s8, row.bottom() - 1.0),
        );
        let first = std::mem::take(fresh);
        let edit = TextEdit::singleline(text)
            .font(font_regular(theme.text.small))
            .text_color(theme.colors.text_strong)
            .margin(vec2(theme.space.s4, 0.0))
            .id(ui.scope_id().with("explorer-rename"));
        let response = ui.put(field, edit);
        AgentControl::text_input("explorer.rename", "Rename").attach(ui, &response);
        if first {
            response.request_focus();
            select_stem(ui.ctx(), response.id, text);
        }
        self.finish_field(ui, &response)
    }

    fn finish_field(&mut self, ui: &Ui, response: &Response) -> Option<ExplorerAction> {
        let enter = response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        let escape = ui.input(|input| input.key_pressed(Key::Escape));
        if escape || (response.lost_focus() && !enter && !self.ops.waiting) {
            self.cancel_edit();
            return None;
        }
        if enter {
            response.request_focus();
            return self.commit_name().map(ExplorerAction::File);
        }
        None
    }

    pub(super) fn show_ops_bar(&mut self, ui: &mut Ui, theme: &Theme) -> Option<ExplorerAction> {
        let c = theme.colors;
        let mut action = None;
        match &mut self.ops.mode {
            Mode::Create {
                dir,
                folder,
                text,
                fresh,
            } => {
                let what = if *folder { "New folder" } else { "New file" };
                let hint = format!("{what} in {}", relative_dir(self.root.as_deref(), dir));
                let first = std::mem::take(fresh);
                let id = ui.scope_id().with("explorer-new-name");
                let mut response = None;
                ui.horizontal(|ui| {
                    ui.add_space(theme.space.s8);
                    let edit = TextEdit::singleline(text)
                        .font(font_regular(theme.text.small))
                        .text_color(c.text_strong)
                        .hint_text(hint.clone())
                        .desired_width((ui.available_width() - theme.space.s8).max(40.0))
                        .id(id);
                    let field = ui.add(edit);
                    AgentControl::text_input("explorer.new_name", what).attach(ui, &field);
                    response = Some(field);
                });
                if let Some(field) = response {
                    if first {
                        field.request_focus();
                    }
                    action = self.finish_field(ui, &field);
                }
                ui.add_space(theme.space.s4);
            }
            Mode::ConfirmReplace { from, to, is_dir } => {
                let (from, to, is_dir) = (from.clone(), to.clone(), *is_dir);
                let text = self.replace_question(&to);
                if let Some(yes) =
                    confirm_bar(ui, theme, &text, "explorer.replace.confirm", "Replace")
                {
                    if yes {
                        self.ops.waiting = true;
                        action = Some(ExplorerAction::File(FileRequest::Replace {
                            from,
                            to,
                            is_dir,
                        }));
                    } else {
                        self.cancel_edit();
                    }
                }
            }
            Mode::ConfirmDelete { path, is_dir } => {
                let (path, is_dir) = (path.clone(), *is_dir);
                let text = self.delete_question(&path, is_dir, false);
                action = self.delete_bar(ui, theme, text, path, is_dir, false);
            }
            Mode::ConfirmPermanent { path, is_dir, why } => {
                let (path, is_dir, why) = (path.clone(), *is_dir, why.clone());
                let text = format!(
                    "The {} cannot take {} here ({why}). {}",
                    trash_name(),
                    name_of(&path),
                    self.delete_question(&path, is_dir, true)
                );
                action = self.delete_bar(ui, theme, text, path, is_dir, true);
            }
            Mode::Rename { .. } | Mode::Idle => {}
        }
        if let Some(error) = &self.ops.error {
            ui.horizontal_wrapped(|ui| {
                ui.add_space(theme.space.s8);
                ui.label(
                    RichText::new(error.as_str())
                        .font(font_regular(theme.text.micro))
                        .color(c.error),
                );
            });
            ui.add_space(theme.space.s4);
        }
        action
    }

    fn delete_question(&self, path: &Path, is_dir: bool, permanent: bool) -> String {
        let name = name_of(path);
        let bin = trash_name();
        let what = if is_dir {
            format!("the folder {name} and everything in it")
        } else {
            name
        };
        let mut text = if permanent {
            format!("Delete {what} for good? This cannot be undone.")
        } else {
            format!("Move {what} to the {bin}? You can restore it from there.")
        };
        let unsaved = self
            .ops
            .unsaved
            .iter()
            .filter(|open| open.starts_with(path))
            .count();
        if unsaved > 0 {
            let files = if unsaved == 1 { "file" } else { "files" };
            text.push_str(&format!(
                " {unsaved} open {files} with unsaved changes will close and lose them."
            ));
        }
        text
    }

    fn replace_question(&self, to: &Path) -> String {
        let name = name_of(to);
        let place = relative_dir(self.root.as_deref(), &parent_of(to));
        let mut text = format!(
            "{name} already exists in {place}. Replace it? The old one goes to the {}.",
            trash_name()
        );
        let unsaved = self
            .ops
            .unsaved
            .iter()
            .filter(|open| open.starts_with(to))
            .count();
        if unsaved > 0 {
            let files = if unsaved == 1 { "file" } else { "files" };
            text.push_str(&format!(
                " {unsaved} open {files} with unsaved changes will close and lose them."
            ));
        }
        text
    }

    fn delete_bar(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        text: String,
        path: PathBuf,
        is_dir: bool,
        permanent: bool,
    ) -> Option<ExplorerAction> {
        let (confirm_id, confirm_label) = if permanent {
            ("explorer.delete.permanent", "Delete permanently")
        } else {
            ("explorer.delete.confirm", "Delete")
        };
        match confirm_bar(ui, theme, &text, confirm_id, confirm_label) {
            Some(true) => {
                self.ops.waiting = true;
                Some(ExplorerAction::File(FileRequest::Delete {
                    path,
                    is_dir,
                    permanent,
                }))
            }
            Some(false) => {
                self.cancel_edit();
                None
            }
            None => None,
        }
    }

    pub(super) fn paint_row_fill(&self, ui: &Ui, rect: Rect, theme: &Theme, path: &Path) {
        let editing = match &self.ops.mode {
            Mode::Rename { path: renaming, .. } => renaming == path,
            Mode::ConfirmDelete { path: deleting, .. }
            | Mode::ConfirmPermanent { path: deleting, .. } => deleting == path,
            Mode::ConfirmReplace { to, .. } => to == path,
            Mode::Idle | Mode::Create { .. } => false,
        };
        if editing {
            ui.painter().rect(
                rect,
                CornerRadius::ZERO,
                theme.colors.hover,
                Stroke::new(1.0, theme.colors.border_strong),
                egui::StrokeKind::Inside,
            );
        }
    }

    pub(super) fn renaming(&self, path: &Path) -> bool {
        matches!(&self.ops.mode, Mode::Rename { path: renaming, .. } if renaming == path)
    }
}

fn confirm_bar(
    ui: &mut Ui,
    theme: &Theme,
    text: &str,
    confirm_id: &'static str,
    confirm_label: &'static str,
) -> Option<bool> {
    let mut choice = None;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .font(font_regular(theme.text.small))
                    .color(theme.colors.text),
            );
            ui.horizontal(|ui| {
                let yes = ui.button(confirm_label);
                AgentControl::button(confirm_id, confirm_label)
                    .protected()
                    .attach(ui, &yes);
                if yes.clicked() {
                    choice = Some(true);
                }
                let cancel = ui.button("Cancel");
                AgentControl::button("explorer.delete.cancel", "Cancel").attach(ui, &cancel);
                if cancel.clicked() {
                    choice = Some(false);
                }
            });
        });
    choice
}

fn relative_dir(root: Option<&Path>, dir: &Path) -> String {
    root.and_then(|root| dir.strip_prefix(root).ok())
        .map(|rest| rest.to_string_lossy().replace('\\', "/"))
        .filter(|rest| !rest.is_empty())
        .unwrap_or_else(|| "the project".to_owned())
}

fn select_stem(ctx: &egui::Context, id: egui::Id, text: &str) {
    let stem = match text.rfind('.') {
        Some(dot) if dot > 0 => text[..dot].chars().count(),
        _ => text.chars().count(),
    };
    let mut state = TextEdit::load_state(ctx, id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(stem))));
    state.store(ctx, id);
}
