use std::path::{Path, PathBuf};

use forge_core::ipc::PersonTarget;
use forge_core::surface::editor::{EDITOR_FILE_CREATE, EDITOR_FILE_DELETE, EDITOR_FILE_RENAME};
use serde_json::json;

use super::explorer::FileRequest;
use super::{IdeLayout, relative_to};
use crate::agent::state::{AgentState, FileChange};
use crate::agent::{AgentPort, PortCommandId, PortEvent, PortOutcome};

fn slashed(path: &Path, root: &Path) -> String {
    relative_to(path, root).to_string_lossy().replace('\\', "/")
}

fn is_taken(request: &FileRequest, message: &str) -> bool {
    matches!(request, FileRequest::Move { .. }) && message.contains("already exists")
}

fn moved(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    path.strip_prefix(from).ok().map(|rest| to.join(rest))
}

impl IdeLayout {
    pub(super) fn dirty_paths(&self) -> std::collections::BTreeSet<PathBuf> {
        self.tabs
            .editors()
            .iter()
            .filter(|editor| editor.document().is_dirty())
            .map(|editor| editor.document().path().to_path_buf())
            .collect()
    }

    pub(super) fn start_file_op(
        &mut self,
        request: FileRequest,
        port: Option<&mut dyn AgentPort>,
        state: &AgentState,
    ) {
        let (Some(port), Some(project)) = (port, state.project.as_ref()) else {
            self.explorer
                .file_failed("Open a project folder first.".to_owned());
            return;
        };
        let person = PersonTarget {
            project: Some(project.id),
            session: None,
        };
        let root = project.root.clone();
        self.issue_file_op(request, port, person, root);
    }

    fn issue_file_op(
        &mut self,
        request: FileRequest,
        port: &mut dyn AgentPort,
        person: PersonTarget,
        root: PathBuf,
    ) {
        let root = root.as_path();
        let (action, input) = match &request {
            FileRequest::Create { path, folder } => (
                EDITOR_FILE_CREATE,
                json!({"path": slashed(path, root), "folder": folder}),
            ),
            FileRequest::Rename { from, to } | FileRequest::Move { from, to, .. } => (
                EDITOR_FILE_RENAME,
                json!({"from": slashed(from, root), "to": slashed(to, root)}),
            ),
            FileRequest::Replace { to, .. } => (
                EDITOR_FILE_DELETE,
                json!({"path": slashed(to, root), "permanent": false}),
            ),
            FileRequest::Delete {
                path, permanent, ..
            } => (
                EDITOR_FILE_DELETE,
                json!({"path": slashed(path, root), "permanent": permanent}),
            ),
        };
        let id = port.act(action, input, person);
        self.file_ops
            .insert(id, (request, person, root.to_path_buf()));
    }

    pub(super) fn apply_file_event(&mut self, event: &PortEvent, port: &mut dyn AgentPort) {
        let PortEvent::Command { id, result, .. } = event else {
            return;
        };
        let Some((request, person, root)) = self.file_ops.remove::<PortCommandId>(id) else {
            return;
        };
        match result {
            Ok(PortOutcome::Acted { .. }) => {
                self.file_done(&request);
                if let FileRequest::Replace { from, to, .. } = request {
                    self.explorer.mark_waiting();
                    self.issue_file_op(FileRequest::Rename { from, to }, port, person, root);
                }
            }
            Ok(_) => self
                .explorer
                .file_failed("The daemon answered something unexpected.".to_owned()),
            Err(message) if is_taken(&request, message) => self.explorer.move_clashed(&request),
            Err(message) => self.explorer.file_failed(message.clone()),
        }
    }

    fn file_done(&mut self, request: &FileRequest) {
        match request {
            FileRequest::Create {
                path,
                folder: false,
            } => self.open_file(path.clone()),
            FileRequest::Create { .. } => {}
            FileRequest::Rename { from, to } | FileRequest::Move { from, to, .. } => {
                self.follow_rename(from, to);
            }
            FileRequest::Delete { path, .. } => self.close_tabs_under(path),
            FileRequest::Replace { to, .. } => self.close_tabs_under(to),
        }
        self.explorer.file_done(request);
    }

    pub fn apply_file_change(&mut self, change: &FileChange) {
        if let ("rename", Some(to)) = (change.op.as_str(), &change.to) {
            self.follow_rename(&change.path, to);
        }
        self.explorer.refresh_now();
    }

    fn follow_rename(&mut self, from: &Path, to: &Path) {
        let mut changed = false;
        for index in 0..self.tabs.len() {
            let Some(editor) = self.tabs.editor_mut(index) else {
                continue;
            };
            if let Some(new_path) = moved(editor.document().path(), from, to) {
                editor.document_mut().set_path(new_path);
                changed = true;
            }
        }
        if changed {
            self.editor_watch_generation = self.editor_watch_generation.wrapping_add(1);
            self.save_conflict.clear();
            self.close_confirm = None;
        }
    }

    fn close_tabs_under(&mut self, path: &Path) {
        for index in (0..self.tabs.len()).rev() {
            let inside = self
                .tabs
                .editor(index)
                .is_some_and(|editor| editor.document().path().starts_with(path));
            if inside {
                self.tabs.close(index);
            }
        }
        self.close_confirm = None;
    }
}
