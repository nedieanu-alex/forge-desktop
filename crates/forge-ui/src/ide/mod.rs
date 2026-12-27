//! IDE mode: Explorer and Git content for the side panel host, editor block, bottom block and the Agent | Heads panel.

pub mod agent_id;
pub mod bottom;
pub mod dev;
pub mod diff_tab;
mod editor_watch;
pub mod explorer;
pub mod file_icons;
mod file_ops;
pub mod head_page;
pub mod head_tab;
pub mod paint;
pub mod right;
pub mod scm;
pub mod switcher_view;
pub mod terminal_view;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{CursorIcon, Pos2, Rect, Sense, Stroke, Ui, vec2};
use forge_core::hydra::HeadId;
use forge_core::ipc_repo::{RepoBlobRef, RepoOutcome, RepoRequest};
use forge_core::{ProjectId, SessionId};
use serde::{Deserialize, Serialize};

use bottom::{BottomTab, show_bottom_panel_with};
use diff_tab::{DiffSource, DiffTabView, show_diff_tab};
use editor_watch::{EditorWatchCommand, EditorWatchUpdate, EditorWatchWorker};
use explorer::badges::badges_from_repo_entries;
use explorer::{Explorer, ExplorerAction, FileRequest};
use file_icons::{FileIcons, IconFeed};
use right::{RightPanelOutput, RightTab, show_right_panel};
use scm::graph::{GraphAction, GraphHead};
use scm::{ScmAction, ScmHead, ScmPanel};
use terminal_view::TerminalView;

use crate::agent::AgentPort;
use crate::agent::state::AgentState;
use crate::drive::{AgentControl, view_only};
use crate::editor::{
    DocState, Editor, ReadOnlyReason, SaveMode, SaveOutcome, Tabs, VirtualId, VirtualTab,
};
use crate::kit::StateDot;
use crate::theme::Theme;
use crate::workspace::{EditorSnapshot, ParkedWorkspace, TabSnapshot};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LayoutMode {
    #[default]
    Agentic,
    Ide,
}

/// Per-project layout state persisted in the store kv.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectLayoutState {
    pub mode: LayoutMode,
    pub explorer_width: f32,
    pub right_width: f32,
    pub bottom_height: f32,
    pub left_visible: bool,
    pub bottom_visible: bool,
    pub right_visible: bool,
    pub side_agentic: Option<String>,
    pub side_ide: Option<String>,
    pub browser_drawers: [bool; 4],
}

impl Default for ProjectLayoutState {
    fn default() -> Self {
        let theme = Theme::forge_dark();
        Self {
            mode: LayoutMode::Agentic,
            explorer_width: theme.sizes.sidebar,
            right_width: theme.sizes.ide_right_panel,
            bottom_height: theme.sizes.bottom_panel,
            left_visible: true,
            bottom_visible: true,
            right_visible: true,
            side_agentic: None,
            side_ide: None,
            browser_drawers: [false; 4],
        }
    }
}

pub const SIDE_CLOSED: &str = "closed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Files,
    Git,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnsavedBlock {
    /// Something else wrote the file after the tab loaded it; saving would wipe that.
    ChangedOnDisk,
    ReadOnly,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdeAction {
    OpenFile(PathBuf),
    OpenFolder,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct IdeProject<'a> {
    pub root: Option<&'a Path>,
    pub name: Option<&'a str>,
    pub sample_mode: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PanelVisibility {
    pub bottom: bool,
    pub right: bool,
}

#[derive(Debug, Default)]
pub struct IdeOutput {
    pub actions: Vec<IdeAction>,
    pub right: RightPanelOutput,
    pub head_actions: Vec<crate::team_panel::HeadsAction>,
    pub center_rect: Option<Rect>,
    pub right_rect: Option<Rect>,
    pub layout_dirty: bool,
    pub layout_resizing: bool,
    pub browser_closed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AgentTurnBases {
    session: SessionId,
    before: u32,
    after: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct GutterBaseRequest {
    head_requested: bool,
    turn_bases: Option<AgentTurnBases>,
}

#[doc(hidden)]
#[derive(Clone, Debug, PartialEq)]
pub struct EditorProbe {
    pub line: usize,
    pub column: usize,
    pub selected: String,
    pub scroll_y: f32,
}

/// IDE layout state. The editor tabs own open document buffers; the Explorer owns file rows.
pub struct IdeLayout {
    pub explorer: Explorer,
    pub right_tab: RightTab,
    pub bottom_tab: BottomTab,
    pub terminal: TerminalView,
    pub scm: ScmPanel,
    diff_sources: Vec<DiffSource>,
    head_dots: HashMap<HeadId, StateDot>,
    side: Side,
    pub explorer_width: f32,
    pub right_width: f32,
    pub bottom_height: f32,
    tabs: Tabs,
    editor_error: Option<String>,
    save_conflict: BTreeSet<PathBuf>,
    saved: bool,
    close_confirm: Option<PathBuf>,
    project_root: Option<PathBuf>,
    gutter_bases: HashMap<PathBuf, GutterBaseRequest>,
    editor_watch: Option<EditorWatchWorker>,
    editor_watch_rx: Option<std::sync::mpsc::Receiver<EditorWatchUpdate>>,
    editor_watch_generation: u64,
    editor_watch_files: Vec<(PathBuf, Option<u64>)>,
    sample_loaded: bool,
    file_icons: Arc<FileIcons>,
    icon_feed: IconFeed,
    restore: Option<TabRestore>,
    /// Folders to open once the explorer is rooted at the project again.
    explorer_open_pending: BTreeSet<PathBuf>,
    file_ops:
        HashMap<crate::agent::PortCommandId, (FileRequest, forge_core::ipc::PersonTarget, PathBuf)>,
    explorer_selected_pending: Option<PathBuf>,
    explorer_scroll_pending: f32,
}

/// Tabs coming back from a parked workspace. The active tab opens first; the rest follow in
/// their old order, one per frame, so a switch never blocks a frame on many file reads.
struct TabRestore {
    root: PathBuf,
    queue: std::collections::VecDeque<(usize, TabSnapshot)>,
    placed: Vec<usize>,
    active: usize,
}

fn consume_save_shortcut(ui: &mut Ui) -> bool {
    ui.input_mut(|input| {
        input.consume_key(egui::Modifiers::COMMAND, egui::Key::S)
            || (!cfg!(target_os = "macos")
                && input.consume_key(egui::Modifiers::CTRL, egui::Key::S))
    })
}

impl IdeLayout {
    pub fn show_source_control(&mut self) {
        self.side = Side::Git;
    }

    pub fn open_diff(&mut self, source: DiffSource) {
        let (label, dot) = self.diff_title(&source);
        self.scm.want_diff(source.clone(), true);
        let id = source.id();
        if !self.diff_sources.contains(&source) {
            self.diff_sources.push(source);
        }
        self.tabs.open_virtual(
            VirtualTab {
                id,
                label,
                dot,
                icon: None,
            },
            true,
        );
    }

    pub fn open_head_diff(&mut self, head: HeadId) {
        self.scm.show_head(head);
        self.drain_scm_actions();
    }

    pub fn diff_tab_count(&self) -> usize {
        self.diff_sources.len()
    }

    pub fn has_diff_tab(&self, source: &DiffSource) -> bool {
        self.diff_sources.contains(source)
    }

    pub fn virtual_tab_labels(&self) -> Vec<String> {
        self.tabs
            .virtual_tabs()
            .iter()
            .map(|tab| tab.label.clone())
            .collect()
    }

    pub fn virtual_tab_dot(&self, label: &str) -> Option<StateDot> {
        self.tabs
            .virtual_tabs()
            .iter()
            .find(|tab| tab.label == label)
            .and_then(|tab| tab.dot)
    }

    pub fn browser_tab_open(&self) -> bool {
        self.tabs.has_virtual(VirtualId::Browser)
    }

    pub fn selected_virtual(&self) -> Option<VirtualId> {
        match self.tabs.selection() {
            crate::editor::TabSel::Virtual(id) => Some(id),
            crate::editor::TabSel::File(_) => None,
        }
    }

    fn diff_title(&self, source: &DiffSource) -> (String, Option<StateDot>) {
        let head = source
            .head_id()
            .and_then(|id| self.scm.head_label(id).map(|label| (id, label)));
        let label = source.label(head.as_ref().map(|(_, label)| label.as_str()));
        let dot = head.and_then(|(id, _)| self.head_dots.get(&id).copied());
        (label, dot)
    }

    fn drain_scm_actions(&mut self) {
        for action in self.scm.take_actions() {
            match action {
                ScmAction::OpenDiff(source) => self.open_diff(source),
            }
        }
    }

    fn sync_heads(&mut self, state: &AgentState) {
        let Some(models) = state.selected.and_then(|lead| state.heads.get(&lead)) else {
            self.head_dots.clear();
            self.scm.set_context(Vec::new(), forge_core::now_ms());
            self.scm.graph.set_heads(Vec::new());
            return;
        };
        let mut heads = Vec::new();
        let mut graph = Vec::new();
        self.head_dots.clear();
        for head in models.rows() {
            let label = crate::heads::model::head_display_name(&head.row);
            self.head_dots
                .insert(head.row.id, crate::team_panel::head_dot(head));
            if let Some(branch) = &head.row.branch {
                graph.push(GraphHead {
                    id: head.row.id,
                    branch: branch.clone(),
                    label: label.clone(),
                });
            }
            heads.push(ScmHead {
                id: head.row.id,
                label,
            });
        }
        self.scm.set_context(heads, forge_core::now_ms());
        self.scm.graph.set_heads(graph);
    }

    fn sync_diff_tabs(&mut self) {
        for index in 0..self.diff_sources.len() {
            let source = self.diff_sources[index].clone();
            let (label, dot) = self.diff_title(&source);
            let id = source.id();
            if let Some(tab) = self
                .tabs
                .virtual_tabs()
                .iter()
                .find(|tab| tab.id == id)
                .filter(|tab| tab.label != label || tab.dot != dot)
                .cloned()
            {
                self.tabs
                    .open_virtual(VirtualTab { label, dot, ..tab }, false);
            }
            self.scm.want_diff(source, true);
        }
    }

    fn close_virtual(&mut self, id: VirtualId) {
        self.tabs.close_virtual(id);
        if let VirtualId::Diff(_) = id {
            self.diff_sources.retain(|source| source.id() != id);
        }
    }

    pub fn new(theme: &Theme) -> Self {
        let file_icons = Arc::new(FileIcons::default());
        let mut explorer = Explorer::default();
        explorer.set_icons(Arc::clone(&file_icons));
        Self {
            explorer,
            right_tab: RightTab::Agent,
            bottom_tab: BottomTab::Terminal,
            terminal: TerminalView::new(),
            scm: ScmPanel::default(),
            diff_sources: Vec::new(),
            head_dots: HashMap::new(),
            side: Side::Files,
            explorer_width: theme.sizes.sidebar,
            right_width: theme.sizes.ide_right_panel,
            bottom_height: theme.sizes.bottom_panel,
            tabs: Tabs::new(),
            editor_error: None,
            save_conflict: BTreeSet::new(),
            saved: false,
            close_confirm: None,
            project_root: None,
            gutter_bases: HashMap::new(),
            editor_watch: None,
            editor_watch_rx: None,
            editor_watch_generation: 0,
            editor_watch_files: Vec::new(),
            sample_loaded: false,
            file_icons,
            icon_feed: IconFeed::default(),
            restore: None,
            explorer_open_pending: BTreeSet::new(),
            file_ops: HashMap::new(),
            explorer_selected_pending: None,
            explorer_scroll_pending: 0.0,
        }
    }

    pub fn sizes(&self) -> (f32, f32, f32) {
        (self.explorer_width, self.right_width, self.bottom_height)
    }

    pub fn apply_sizes(&mut self, explorer_width: f32, right_width: f32, bottom_height: f32) {
        self.explorer_width = explorer_width;
        self.right_width = right_width;
        self.bottom_height = bottom_height;
    }

    fn sync_project(
        &mut self,
        project_root: Option<&Path>,
        sample_mode: bool,
        ctx: &egui::Context,
    ) {
        let root_changed = project_root != self.project_root.as_deref();
        if root_changed {
            // The shell parks the tabs of the project it leaves before the root changes, so a
            // root that still differs here carries nothing worth writing: a switch never
            // writes a project file.
            self.bind_project(project_root);
        }
        if sample_mode {
            if root_changed || !self.sample_loaded {
                self.explorer.load_sample();
                self.file_icons.use_forge();
                self.scm.load_sample();
                self.sample_loaded = true;
                if let Some(file) = self.explorer.selected_file().map(Path::to_path_buf) {
                    self.open_file(file);
                }
            }
            return;
        }
        self.sample_loaded = false;
        if self.explorer.root() == project_root {
            return;
        }
        match project_root {
            Some(root) => {
                self.explorer.set_root(root, Some(ctx.clone()));
                let open = std::mem::take(&mut self.explorer_open_pending);
                self.explorer.restore_open_dirs(&open);
                if let Some(selected) = self.explorer_selected_pending.take() {
                    self.explorer.select(root.join(selected));
                }
                self.explorer
                    .restore_scroll(std::mem::take(&mut self.explorer_scroll_pending));
            }
            None => self.explorer = Explorer::default(),
        }
    }

    /// Point the IDE at another project root and drop what belonged to the last one. The
    /// explorer follows when the IDE is next drawn. Does not write anything.
    pub fn bind_project(&mut self, project_root: Option<&Path>) {
        self.project_root = project_root.map(Path::to_path_buf);
        self.gutter_bases.clear();
        self.tabs = Tabs::new();
        self.diff_sources.clear();
        self.editor_error = None;
        self.save_conflict.clear();
        self.close_confirm = None;
        self.restore = None;
        self.explorer_open_pending.clear();
        self.explorer_selected_pending = None;
        self.explorer_scroll_pending = 0.0;
        self.editor_watch_files.clear();
        self.editor_watch_generation = self.editor_watch_generation.wrapping_add(1);
    }

    /// The open tabs as a parked snapshot, paths relative to `root`. Tabs of an earlier restore
    pub fn snapshot(&self, root: &Path, with_history: bool) -> EditorSnapshot {
        let mut tabs: Vec<TabSnapshot> = self
            .tabs
            .editors()
            .iter()
            .map(|editor| {
                let path = relative_to(editor.document().path(), root);
                if with_history {
                    editor.park_with_history(path)
                } else {
                    editor.park(path)
                }
            })
            .collect();
        let active = self.tabs.active_index().min(tabs.len().saturating_sub(1));
        if let Some(restore) = &self.restore {
            let mut waiting: Vec<_> = restore.queue.iter().collect();
            waiting.sort_by_key(|(index, _)| *index);
            tabs.extend(
                waiting
                    .into_iter()
                    .map(|(_, tab)| tab.clone())
                    .map(|mut tab| {
                        if !with_history {
                            tab.history = None;
                        }
                        tab
                    }),
            );
        }
        crate::workspace::cap_project_history(&mut tabs, active);
        EditorSnapshot { tabs, active }
    }

    /// Put the tabs of a parked snapshot back: the active one on the next [`pump_restore`],
    /// the rest one per call after it. Does nothing when tabs are already open.
    ///
    /// [`pump_restore`]: IdeLayout::pump_restore
    pub fn restore(&mut self, snapshot: &EditorSnapshot, root: &Path) {
        if !self.tabs.is_empty() || snapshot.tabs.is_empty() {
            return;
        }
        let active = snapshot.active.min(snapshot.tabs.len() - 1);
        let entry = |index: usize| (index, snapshot.tabs[index].clone());
        let mut queue = std::collections::VecDeque::new();
        queue.push_back(entry(active));
        queue.extend(
            (0..snapshot.tabs.len())
                .filter(|index| *index != active)
                .map(entry),
        );
        self.restore = Some(TabRestore {
            root: root.to_path_buf(),
            queue,
            placed: Vec::new(),
            active,
        });
    }

    pub fn is_bound_to(&self, root: Option<&Path>) -> bool {
        self.project_root.as_deref() == root
    }

    pub fn restoring(&self) -> bool {
        self.restore.as_ref().is_some_and(|r| !r.queue.is_empty())
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn tab_paths(&self) -> Vec<PathBuf> {
        self.tabs
            .editors()
            .iter()
            .map(|editor| editor.document().path().to_path_buf())
            .collect()
    }

    /// Open the next parked tab. One file read at most, so a frame never waits on several.
    pub fn pump_restore(&mut self) {
        let Some(restore) = self.restore.as_mut() else {
            return;
        };
        let Some((index, tab)) = restore.queue.pop_front() else {
            self.restore = None;
            return;
        };
        let path = if tab.path.is_absolute() {
            tab.path.clone()
        } else {
            restore.root.join(&tab.path)
        };
        let activate = index == restore.active;
        let position = restore
            .placed
            .iter()
            .filter(|placed| **placed < index)
            .count();
        restore.placed.push(index);
        if restore.queue.is_empty() {
            self.restore = None;
        }
        let built = match &tab.dirty {
            Some(buffer) => Ok(Editor::from_unsaved(&path, buffer)),
            None => Editor::open(&path).map_err(|err| err.to_string()),
        };
        match built {
            Ok(mut editor) => {
                editor.restore_view(&tab);
                if tab.dirty.is_some()
                    && matches!(
                        editor.document().state(),
                        Ok(DocState::ConflictOnDisk | DocState::DeletedOnDisk)
                    )
                {
                    self.save_conflict.insert(path);
                }
                self.tabs.insert_at(position, editor, activate);
            }
            Err(_) => {
                self.editor_error = Some(format!(
                    "{} is gone and was dropped from the open tabs",
                    file_name(&path)
                ));
            }
        }
    }

    /// Open every parked tab now. Used where waiting a frame would lose them: saving on close.
    pub fn finish_restore(&mut self) {
        while self.restoring() {
            self.pump_restore();
        }
    }

    pub fn snapshot_into(
        &self,
        project: ProjectId,
        root: &Path,
        workspace: &mut ParkedWorkspace,
        with_history: bool,
    ) {
        workspace.editor = self.snapshot(root, with_history);
        workspace.explorer_open = if self.explorer.root() == Some(root) {
            self.explorer.open_dirs()
        } else {
            self.explorer_open_pending.clone()
        };
        workspace.explorer_selected = if self.explorer.root() == Some(root) {
            self.explorer
                .selected_file()
                .map(|path| relative_to(path, root))
        } else {
            self.explorer_selected_pending.clone()
        };
        workspace.explorer_scroll = if self.explorer.root() == Some(root) {
            self.explorer.scroll_offset()
        } else {
            self.explorer_scroll_pending
        };
        workspace.activity = Some(match self.side {
            Side::Files => crate::workspace::ParkedSide::Explorer,
            Side::Git => crate::workspace::ParkedSide::SourceControl,
        });
        workspace.right_tab = Some(self.right_tab);
        workspace.bottom_tab = Some(self.bottom_tab);
        workspace.terminal_active = self.terminal.park_active(project);
        workspace.scm = self.scm.park(project);
    }

    pub fn restore_from(&mut self, project: ProjectId, root: &Path, workspace: &ParkedWorkspace) {
        self.restore(&workspace.editor, root);
        if self.explorer.root() == Some(root) {
            self.explorer.restore_open_dirs(&workspace.explorer_open);
            if let Some(selected) = &workspace.explorer_selected {
                self.explorer.select(root.join(selected));
            }
            self.explorer.restore_scroll(workspace.explorer_scroll);
        } else {
            self.explorer_scroll_pending = workspace.explorer_scroll;
            self.explorer_open_pending
                .clone_from(&workspace.explorer_open);
            self.explorer_selected_pending
                .clone_from(&workspace.explorer_selected);
        }
        match workspace.activity {
            Some(crate::workspace::ParkedSide::Explorer) => self.side = Side::Files,
            Some(crate::workspace::ParkedSide::SourceControl) => self.side = Side::Git,
            Some(crate::workspace::ParkedSide::Other) | None => {}
        }
        if let Some(tab) = workspace.right_tab {
            self.right_tab = tab;
        }
        if let Some(tab) = workspace.bottom_tab {
            self.bottom_tab = tab;
        }
        self.terminal
            .restore_active(project, workspace.terminal_active);
        if let Some(scm) = &workspace.scm {
            self.scm.restore(project, scm.clone());
        }
    }

    /// Changes whenever something a parked snapshot keeps changes.
    pub fn workspace_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for editor in self.tabs.editors() {
            editor.view_fingerprint().hash(&mut hasher);
        }
        self.tabs.active_index().hash(&mut hasher);
        self.restore
            .as_ref()
            .map_or(0, |restore| restore.queue.len())
            .hash(&mut hasher);
        self.explorer.open_dirs().hash(&mut hasher);
        self.explorer.selected_file().hash(&mut hasher);
        (self.explorer.scroll_offset() as i32).hash(&mut hasher);
        self.terminal.active_remote().hash(&mut hasher);
        self.scm.view_fingerprint().hash(&mut hasher);
        (self.side as u8).hash(&mut hasher);
        (self.right_tab as u8).hash(&mut hasher);
        (self.bottom_tab as u8).hash(&mut hasher);
        hasher.finish()
    }

    fn open_file(&mut self, path: PathBuf) {
        let result = if path.starts_with("sample-project") {
            self.open_sample_file(path)
        } else {
            self.tabs
                .open(&path)
                .map(|_| ())
                .map_err(|err| err.to_string())
        };
        match result {
            Ok(()) => self.editor_error = None,
            Err(err) => self.editor_error = Some(err),
        }
    }

    pub fn has_editor(&self) -> bool {
        !self.tabs.is_empty()
    }

    pub fn background_busy(&self) -> Option<&'static str> {
        let explorer_shown = self.side == Side::Files;
        if explorer_shown && self.explorer.is_loading() {
            return Some("explorer listing");
        }
        None
    }

    pub fn go_to_line(&mut self, line: u32, column: u32) -> bool {
        match self.tabs.active_editor() {
            Some(editor) => {
                editor.reveal_position(line, column);
                true
            }
            None => false,
        }
    }

    pub fn reveal(&mut self, path: &Path, line: Option<u32>) {
        self.open_file(path.to_path_buf());
        if self.editor_error.is_some() {
            return;
        }
        if let (Some(line), Some(editor)) = (line, self.tabs.active_editor()) {
            editor.reveal_line(line);
        }
    }

    #[doc(hidden)]
    pub fn open_file_for_test(&mut self, path: PathBuf) -> Result<(), String> {
        if path.starts_with("sample-project") {
            self.open_sample_file(path)
        } else {
            self.tabs
                .open(&path)
                .map(|_| ())
                .map_err(|err| err.to_string())
        }
    }

    #[doc(hidden)]
    pub fn active_editor_for_test(&self) -> Option<&Editor> {
        self.tabs.active_editor_ref()
    }

    #[doc(hidden)]
    pub fn active_editor_mut_for_test(&mut self) -> Option<&mut Editor> {
        self.tabs.active_editor()
    }

    #[doc(hidden)]
    pub fn active_cursor_for_test(&self) -> Option<(PathBuf, usize)> {
        let editor = self.tabs.active_editor_ref()?;
        let (line, _) = editor.document().line_col(editor.cursor());
        Some((editor.document().path().to_path_buf(), line + 1))
    }

    #[doc(hidden)]
    pub fn activate_tab_for_test(&mut self, path: &Path) -> bool {
        self.tabs.activate_path(path).is_some()
    }

    #[doc(hidden)]
    pub fn active_probe_for_test(&self) -> Option<EditorProbe> {
        let editor = self.tabs.active_editor_ref()?;
        let (line, column) = editor.document().line_col(editor.cursor());
        Some(EditorProbe {
            line: line + 1,
            column: column + 1,
            selected: editor.selected_text(),
            scroll_y: editor.scroll_y(),
        })
    }

    #[doc(hidden)]
    pub fn active_text_for_test(&self) -> Option<(PathBuf, String)> {
        let editor = self.tabs.active_editor_ref()?;
        Some((
            editor.document().path().to_path_buf(),
            editor.document().text(),
        ))
    }

    #[doc(hidden)]
    pub fn conflict_paths_for_test(&self) -> Vec<PathBuf> {
        self.save_conflict.iter().cloned().collect()
    }

    #[doc(hidden)]
    pub fn active_dirty_for_test(&self) -> bool {
        self.tabs
            .active_editor_ref()
            .is_some_and(|editor| editor.document().is_dirty())
    }

    #[doc(hidden)]
    pub fn active_gutter_mark_for_test(&self, line: usize) -> Option<crate::editor::GutterMark> {
        self.tabs
            .active_editor_ref()
            .and_then(|editor| editor.gutter_marks())
            .and_then(|marks| marks.at(line))
    }

    fn open_sample_file(&mut self, path: PathBuf) -> Result<(), String> {
        if self.tabs.activate_path(&path).is_some() {
            return Ok(());
        }
        let text = sample_text_for_path(&path);
        let mut editor = Editor::from_text(&path, text);
        if file_name(&path) == "page.tsx" {
            editor.set_uncommitted_base(SAMPLE_PAGE_USER_BASE);
            editor.set_agent_base(SAMPLE_PAGE_USER_BASE);
            editor.set_agent_result_base(SAMPLE_PAGE_AGENT_RESULT);
        }
        self.tabs.push(editor);
        Ok(())
    }

    pub fn prepare(
        &mut self,
        ui: &mut Ui,
        state: &AgentState,
        project: IdeProject<'_>,
        port: Option<&mut dyn AgentPort>,
    ) {
        let project_root = project.root;
        let sample_mode = project.sample_mode;
        self.sync_project(project_root, sample_mode, ui.ctx());
        if consume_save_shortcut(ui) {
            self.save_active_editor();
        }
        self.consume_tab_shortcuts(ui);
        self.sync_heads(state);
        self.sync_diff_tabs();
        self.drain_scm_actions();
        self.sync_editor_watch(ui.ctx(), !sample_mode && project_root.is_some());
        if !sample_mode {
            let terminal_project = state
                .project
                .as_ref()
                .map(|project| (project.id, project.root.clone()));
            if let Some(port) = port {
                self.terminal.sync_project(terminal_project.clone(), port);
                self.scm
                    .sync_project(terminal_project.map(|(id, _)| id), port);
                self.scm.poll(port);
                self.tell_saved(state.project.as_ref().map(|project| project.id), port);
                let person = forge_core::ipc::PersonTarget {
                    project: state.project.as_ref().map(|project| project.id),
                    session: None,
                };
                self.icon_feed.pump(port, person);
                self.sync_gutter_bases(state, project_root, port);
            }
        }
    }

    pub fn side(&self) -> Side {
        self.side
    }

    pub fn set_side(&mut self, side: Side) {
        self.side = side;
    }

    pub fn side_width(&self, theme: &Theme, total: f32, right_visible: bool) -> (f32, f32) {
        let gap = theme.sizes.panel_gap;
        let room = total - MIN_EDITOR_WIDTH - 2.0 * gap;
        let right_taken = if right_visible {
            self.right_width.max(MIN_RIGHT_WIDTH) + gap
        } else {
            0.0
        };
        let max = (total * 0.36)
            .min(room - right_taken)
            .max(MIN_EXPLORER_WIDTH);
        (self.explorer_width.clamp(MIN_EXPLORER_WIDTH, max), max)
    }

    pub fn side_splitter(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        rect: Rect,
        shown: f32,
        max: f32,
    ) -> bool {
        let mut width = shown;
        let dragged = vertical_splitter(
            ui,
            rect,
            ui.scope_id().with("ide-explorer-splitter"),
            SplitterSize {
                label: "explorer splitter",
                shown: &mut width,
                stored: self.explorer_width,
                default: theme.sizes.sidebar,
                min: MIN_EXPLORER_WIDTH,
                max,
            },
            SplitterDirection::WidenRight,
        );
        if dragged {
            self.explorer_width = width;
        }
        dragged
    }

    pub fn show_side(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        side: Side,
        state: &mut AgentState,
        port: Option<&mut dyn AgentPort>,
    ) -> Vec<IdeAction> {
        let mut actions = Vec::new();
        let mut port = port;
        match side {
            Side::Git => {
                self.scm.show(ui, theme, port.as_deref_mut());
                self.drain_scm_actions();
            }
            Side::Files => {
                let dirty = self.dirty_paths();
                self.explorer.set_unsaved(dirty);
                if let Some(action) = self.explorer.show(ui, theme) {
                    match action {
                        ExplorerAction::File(request) => {
                            self.start_file_op(request, port, state);
                        }
                        ExplorerAction::OpenFile(path) => {
                            self.open_file(path.clone());
                            actions.push(IdeAction::OpenFile(path));
                        }
                        ExplorerAction::OpenFolder => actions.push(IdeAction::OpenFolder),
                    }
                }
            }
        }
        actions
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        state: &mut AgentState,
        project: IdeProject<'_>,
        visibility: PanelVisibility,
        port: Option<&mut dyn AgentPort>,
        centre: Option<&mut dyn FnMut(&mut Ui)>,
    ) -> IdeOutput {
        let project_root = project.root;
        let project_name = project.name;
        let sample_mode = project.sample_mode;
        let bottom_visible = visibility.bottom;
        let right_visible = visibility.right;
        let mut output = IdeOutput::default();
        let mut port = port;
        let c = theme.colors;
        let gap = theme.sizes.panel_gap;
        let full = ui.max_rect();

        let room = full.width() - MIN_EDITOR_WIDTH - gap;
        let max_right = (full.width() * 0.45).min(room).max(MIN_RIGHT_WIDTH);
        let right_width = if right_visible {
            self.right_width.clamp(MIN_RIGHT_WIDTH, max_right)
        } else {
            0.0
        };
        let center_right = if right_visible {
            full.right() - right_width - gap
        } else {
            full.right()
        };
        let max_bottom = (full.height() * 0.5).max(MIN_BOTTOM_HEIGHT);
        let bottom_height = if bottom_visible {
            self.bottom_height.clamp(MIN_BOTTOM_HEIGHT, max_bottom)
        } else {
            0.0
        };

        if right_visible {
            let right_rect = Rect::from_min_max(
                Pos2::new(center_right + gap, full.top()),
                Pos2::new(full.right(), full.bottom()),
            );
            output.right_rect = Some(right_rect);
            let mut right_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(right_rect)
                    .ui_stack_info(crate::kit::stack_fill(theme.colors.panel))
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            right_ui.shrink_clip_rect(right_rect);
            output.right = show_right_panel(
                &mut right_ui,
                theme,
                right_rect,
                &mut self.right_tab,
                state,
                sample_mode,
            );
            crate::kit::round_corners(ui.painter(), right_rect, f32::from(theme.radii.r12), c.bg);
        }

        let center_rect = Rect::from_min_max(full.min, Pos2::new(center_right, full.bottom()));
        output.center_rect = Some(center_rect);
        let browser = centre;
        match (browser.is_some(), self.tabs.has_virtual(VirtualId::Browser)) {
            (true, false) => self.tabs.open_virtual(
                VirtualTab {
                    id: VirtualId::Browser,
                    label: "Browser".to_owned(),
                    dot: None,
                    icon: Some(crate::icons::BROWSER),
                },
                true,
            ),
            (false, true) => self.close_virtual(VirtualId::Browser),
            _ => {}
        }
        {
            let editor_bottom = if bottom_visible {
                center_rect.bottom() - bottom_height - gap
            } else {
                center_rect.bottom()
            };
            let editor_rect = Rect::from_min_max(
                center_rect.min,
                Pos2::new(center_rect.right(), editor_bottom),
            );
            self.show_editor_slot(
                ui,
                theme,
                editor_rect,
                project_root,
                browser,
                port.as_deref_mut(),
                state,
                &mut output,
            );
            crate::kit::round_corners(ui.painter(), editor_rect, f32::from(theme.radii.r12), c.bg);
            if bottom_visible {
                let bottom_rect = Rect::from_min_max(
                    Pos2::new(center_rect.left(), center_rect.bottom() - bottom_height),
                    center_rect.max,
                );
                let mut bottom_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(bottom_rect)
                        .ui_stack_info(crate::kit::stack_fill(theme.colors.panel))
                        .layout(egui::Layout::top_down(egui::Align::LEFT)),
                );
                bottom_ui.shrink_clip_rect(bottom_rect);
                let graph_action = show_bottom_panel_with(
                    &mut bottom_ui,
                    theme,
                    bottom_rect,
                    &mut self.bottom_tab,
                    &mut self.terminal,
                    project_name,
                    sample_mode,
                    port,
                    Some(&mut self.scm),
                );
                if let Some(GraphAction::OpenHead(head)) = graph_action {
                    self.open_head_page(state, head, head_page::PageTab::Changes);
                }
                crate::kit::round_corners(
                    ui.painter(),
                    bottom_rect,
                    f32::from(theme.radii.r12),
                    c.bg,
                );
                let mut shown = bottom_height;
                let dragged = horizontal_splitter(
                    ui,
                    Rect::from_min_max(
                        Pos2::new(center_rect.left(), bottom_rect.top() - gap),
                        Pos2::new(center_rect.right(), bottom_rect.top()),
                    ),
                    ui.scope_id().with("ide-bottom-splitter"),
                    SplitterSize {
                        label: "bottom panel splitter",
                        shown: &mut shown,
                        stored: self.bottom_height,
                        default: theme.sizes.bottom_panel,
                        min: MIN_BOTTOM_HEIGHT,
                        max: max_bottom,
                    },
                );
                if dragged {
                    self.bottom_height = shown;
                }
                output.layout_dirty |= dragged;
            }
        }
        if right_visible {
            let mut shown = right_width;
            let dragged = vertical_splitter(
                ui,
                Rect::from_min_max(
                    Pos2::new(center_right, full.top()),
                    Pos2::new(center_right + gap, full.bottom()),
                ),
                ui.scope_id().with("ide-right-splitter"),
                SplitterSize {
                    label: "right panel splitter",
                    shown: &mut shown,
                    stored: self.right_width,
                    default: theme.sizes.ide_right_panel,
                    min: MIN_RIGHT_WIDTH,
                    max: max_right,
                },
                SplitterDirection::WidenLeft,
            );
            if dragged {
                self.right_width = shown;
            }
            output.layout_dirty |= dragged;
        }
        output.layout_resizing = ui.input(|input| input.pointer.any_down());
        output
    }

    pub fn apply_port_event(&mut self, event: &crate::agent::PortEvent, port: &mut dyn AgentPort) {
        self.terminal.apply_port_event(event, port);
        self.scm.apply_port_event(event, port);
        if let Some(status) = self.scm.status() {
            self.explorer
                .set_git_badges(badges_from_repo_entries(&status.entries));
        }
        self.apply_repo_gutter_event(event);
        self.icon_feed.apply(event, port, &self.file_icons);
        self.apply_file_event(event, port);
    }

    pub fn toggle_dev_server(&mut self, port: &mut dyn AgentPort) {
        self.terminal.toggle_dev(port);
    }

    pub fn start_dev_command(&mut self, command: String, port: &mut dyn AgentPort) {
        self.terminal.start_dev_command(command, port);
    }

    pub fn dev_button_state(&self) -> dev::DevButtonState {
        self.terminal.dev_button_state()
    }

    pub fn show_dev_prompt(
        &mut self,
        ctx: &egui::Context,
        theme: &Theme,
        anchor: Rect,
    ) -> Option<Result<String, ()>> {
        self.terminal.show_dev_prompt(ctx, theme, anchor)
    }

    /// Keep HEAD and latest-turn checkpoint bases current for every open editor. The
    /// blobs are read through the daemon; the UI never launches git itself.
    fn sync_gutter_bases(
        &mut self,
        state: &AgentState,
        project_root: Option<&Path>,
        port: &mut dyn AgentPort,
    ) {
        let Some(project) = state.project.as_ref() else {
            return;
        };
        let Some(root) = project_root else {
            return;
        };
        let turn_bases = latest_turn_bases(state, project.id);
        let paths: Vec<PathBuf> = self
            .tabs
            .editors()
            .iter()
            .map(|editor| editor.document().path().to_path_buf())
            .collect();
        for path in paths {
            let Some(relative) = repo_relative(&path, root) else {
                continue;
            };
            let request = self.gutter_bases.entry(path.clone()).or_default();
            if !request.head_requested {
                port.repo(RepoRequest::Blob {
                    project: project.id,
                    reference: RepoBlobRef::Head,
                    path: relative.clone(),
                });
                request.head_requested = true;
            }
            if request.turn_bases != turn_bases {
                request.turn_bases = turn_bases;
                if let Some(bases) = turn_bases {
                    port.repo(RepoRequest::Blob {
                        project: project.id,
                        reference: RepoBlobRef::Checkpoint {
                            session: bases.session,
                            checkpoint: bases.before,
                        },
                        path: relative.clone(),
                    });
                    if let Some(after) = bases.after {
                        port.repo(RepoRequest::Blob {
                            project: project.id,
                            reference: RepoBlobRef::Checkpoint {
                                session: bases.session,
                                checkpoint: after,
                            },
                            path: relative.clone(),
                        });
                    }
                }
                for index in 0..self.tabs.len() {
                    if self
                        .tabs
                        .editor(index)
                        .is_some_and(|editor| editor.document().path() == path)
                        && let Some(editor) = self.tabs.editor_mut(index)
                    {
                        if turn_bases.is_none() {
                            editor.clear_agent_base();
                        } else if turn_bases.and_then(|bases| bases.after).is_none() {
                            editor.clear_agent_result_base();
                        }
                    }
                }
            }
        }
    }

    /// Apply blob replies to the matching open editor. Missing blobs are treated as empty
    /// bases because that is the correct shape for newly added files; mutation failures are
    /// reported by the source-control panel rather than duplicated here.
    fn apply_repo_gutter_event(&mut self, event: &crate::agent::PortEvent) {
        let crate::agent::PortEvent::Command {
            operation: crate::agent::PortOperation::Repo,
            result:
                Ok(crate::agent::PortOutcome::Repo {
                    request:
                        RepoRequest::Blob {
                            reference, path, ..
                        },
                    reply,
                }),
            ..
        } = event
        else {
            if let crate::agent::PortEvent::Command {
                operation: crate::agent::PortOperation::Repo,
                result:
                    Ok(crate::agent::PortOutcome::Repo {
                        reply:
                            forge_core::ipc_repo::RepoReply {
                                result:
                                    Ok(RepoOutcome::Committed { .. } | RepoOutcome::BranchSwitched),
                            },
                        ..
                    }),
                ..
            } = event
            {
                for request in self.gutter_bases.values_mut() {
                    request.head_requested = false;
                }
            }
            return;
        };
        let text = match &reply.result {
            Ok(RepoOutcome::Blob { data, .. }) => String::from_utf8_lossy(data).into_owned(),
            _ => String::new(),
        };
        let Some(root) = self.project_root.clone() else {
            return;
        };
        for index in 0..self.tabs.len() {
            let matches_path = self
                .tabs
                .editor(index)
                .and_then(|editor| repo_relative(editor.document().path(), &root))
                .is_some_and(|relative| relative == *path);
            if !matches_path {
                continue;
            }
            let absolute = self
                .tabs
                .editor(index)
                .map(|editor| editor.document().path().to_path_buf());
            let Some(editor) = self.tabs.editor_mut(index) else {
                continue;
            };
            match *reference {
                RepoBlobRef::Head => editor.set_uncommitted_base(text.clone()),
                RepoBlobRef::Checkpoint {
                    session,
                    checkpoint,
                } => {
                    let current = absolute
                        .as_ref()
                        .and_then(|path| self.gutter_bases.get(path))
                        .and_then(|request| request.turn_bases);
                    if let Some(bases) = current
                        && bases.session == session
                    {
                        if checkpoint == bases.before {
                            editor.set_agent_base(text.clone());
                        }
                        if bases.after == Some(checkpoint) {
                            editor.set_agent_result_base(text.clone());
                        }
                    }
                }
            }
        }
    }

    fn sync_editor_watch(&mut self, ctx: &egui::Context, enabled: bool) {
        if !enabled {
            self.editor_watch = None;
            self.editor_watch_rx = None;
            self.editor_watch_files.clear();
            return;
        }
        if self.editor_watch.is_none() {
            let (worker, rx) = EditorWatchWorker::start(ctx.clone());
            self.editor_watch = Some(worker);
            self.editor_watch_rx = Some(rx);
            self.editor_watch_files.clear();
        }
        let files: Vec<(PathBuf, Option<u64>)> = self
            .tabs
            .editors()
            .iter()
            .map(|editor| {
                (
                    editor.document().path().to_path_buf(),
                    editor.document().disk_fingerprint(),
                )
            })
            .collect();
        if files != self.editor_watch_files {
            self.editor_watch_generation = self.editor_watch_generation.wrapping_add(1);
            if let Some(worker) = &self.editor_watch {
                worker.send(EditorWatchCommand::SetFiles {
                    generation: self.editor_watch_generation,
                    files: files.clone(),
                });
            }
            self.editor_watch_files = files;
        }
        let Some(rx) = &self.editor_watch_rx else {
            return;
        };
        let mut updates = Vec::new();
        while let Ok(update) = rx.try_recv() {
            if update.generation == self.editor_watch_generation {
                updates.push(update);
            }
        }
        for update in updates {
            self.apply_editor_watch_update(update);
        }
    }

    fn apply_editor_watch_update(&mut self, update: EditorWatchUpdate) {
        for (path, _disk) in update.changed {
            let Some(index) = self
                .tabs
                .editors()
                .iter()
                .position(|editor| editor.document().path() == path)
            else {
                continue;
            };
            let dirty = self
                .tabs
                .editor(index)
                .is_some_and(|editor| editor.document().is_dirty());
            if dirty {
                self.save_conflict.insert(path);
                continue;
            }
            let result = self
                .tabs
                .editor_mut(index)
                .map(|editor| editor.reload_discarding_changes());
            match result {
                Some(Ok(())) => {
                    self.save_conflict.remove(&path);
                }
                Some(Err(err)) => self.editor_error = Some(err.to_string()),
                None => {}
            }
        }
    }

    /// Save every unsaved tab, as "Save all" in the close heads-up does. Returns
    /// the tabs that are still unsaved, each with why. Sample documents are never written.
    pub fn save_unsaved(&mut self, mode: SaveMode) -> Vec<(PathBuf, UnsavedBlock)> {
        self.finish_restore();
        let mut blocked = Vec::new();
        let mut saved = false;
        for index in 0..self.tabs.len() {
            let Some(editor) = self.tabs.editor_mut(index) else {
                continue;
            };
            let path = editor.document().path().to_path_buf();
            if !editor.document().is_dirty() || path.starts_with("sample-project") {
                continue;
            }
            match editor.save_with_mode(mode) {
                Ok(SaveOutcome::Saved) => {
                    saved = true;
                    self.save_conflict.remove(&path);
                }
                Ok(SaveOutcome::Unchanged) => {
                    self.save_conflict.remove(&path);
                }
                Ok(SaveOutcome::Conflict) => {
                    self.save_conflict.insert(path.clone());
                    blocked.push((path, UnsavedBlock::ChangedOnDisk));
                }
                Ok(SaveOutcome::ReadOnly) => blocked.push((path, UnsavedBlock::ReadOnly)),
                Err(err) => blocked.push((path, UnsavedBlock::Failed(err.to_string()))),
            }
        }
        if saved {
            self.note_saved();
        }
        blocked
    }

    fn note_saved(&mut self) {
        self.saved = true;
        self.scm.request_refresh();
    }

    pub fn tell_saved(&mut self, project: Option<ProjectId>, port: &mut dyn AgentPort) {
        if let Some(project) = project
            && std::mem::take(&mut self.saved)
        {
            port.files_saved(project);
        }
    }

    fn save_active_editor(&mut self) {
        let Some(path) = self.tabs.active_path().map(Path::to_path_buf) else {
            return;
        };
        let Some(editor) = self.tabs.active_editor() else {
            return;
        };
        match editor.save() {
            Ok(SaveOutcome::Conflict) => {
                self.save_conflict.insert(path);
            }
            Ok(SaveOutcome::Saved) => {
                self.save_conflict.remove(&path);
                self.note_saved();
            }
            Ok(SaveOutcome::Unchanged) => {
                self.save_conflict.remove(&path);
            }
            Ok(SaveOutcome::ReadOnly) => {
                self.editor_error = Some(format!("{} is read-only", file_name(&path)));
            }
            Err(err) => self.editor_error = Some(err.to_string()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn show_editor_slot(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        rect: Rect,
        project_root: Option<&Path>,
        mut browser: Option<&mut (dyn FnMut(&mut Ui) + '_)>,
        mut port: Option<&mut dyn AgentPort>,
        state: &mut AgentState,
        output: &mut IdeOutput,
    ) {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(theme.radii.r12),
            theme.colors.panel,
        );
        let mut editor_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .ui_stack_info(crate::kit::stack_fill(theme.colors.panel))
                .layout(egui::Layout::top_down(egui::Align::LEFT)),
        );
        editor_ui.shrink_clip_rect(rect);
        editor_ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        self.show_read_only_bar(&mut editor_ui, theme);
        self.show_editor_error_bar(&mut editor_ui, theme);
        self.show_close_confirm_bar(&mut editor_ui, theme);
        let conflict = self.conflict_path();
        let mut conflict_choice = ConflictChoice::Pending;
        let mut diff_actions = Vec::new();
        let mut head_output = head_tab::HeadPageOutput::default();
        let tabs_output = {
            let scm = &mut self.scm;
            let sources = &self.diff_sources;
            let mut body = |ui: &mut Ui, id: VirtualId| match id {
                VirtualId::Browser => {
                    let rest = ui.available_rect_before_wrap();
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rest)
                            .layout(egui::Layout::top_down(egui::Align::LEFT)),
                    );
                    child.shrink_clip_rect(rest);
                    if let Some(browser) = browser.as_deref_mut() {
                        browser(&mut child);
                    }
                }
                VirtualId::Head(head) => {
                    let shown = head_tab::show_head_page(ui, theme, state, head);
                    head_output.actions.extend(shown.actions);
                    head_output.reveal = shown.reveal.or_else(|| head_output.reveal.take());
                }
                VirtualId::Diff(_) => {
                    let Some(source) = sources.iter().find(|source| source.id() == id) else {
                        return;
                    };
                    scm.show_discard_confirm(ui, theme, port.as_deref_mut(), true);
                    let head_label = source.head_id().and_then(|head| scm.head_label(head));
                    let head_gone = source.head_id().is_some() && head_label.is_none();
                    let error = if head_gone {
                        Some("This head is gone")
                    } else {
                        scm.diff_error(source)
                    };
                    let view = DiffTabView {
                        source,
                        rows: scm.diff_rows(source).filter(|_| error.is_none()),
                        branch: scm.branch_name(),
                        head_label: head_label.as_deref(),
                        error,
                    };
                    diff_actions.extend(show_diff_tab(ui, theme, &view));
                }
            };
            self.tabs.show_with(
                &mut editor_ui,
                theme,
                project_root,
                Some(&self.file_icons),
                &mut body,
                &mut |ui| {
                    if conflict.is_some() {
                        conflict_choice = conflict_bar(ui, theme);
                    }
                },
            )
        };
        if head_output.reveal.is_some() {
            state.pending_reveal = head_output.reveal;
        }
        output.head_actions = head_output.actions;
        if let Some(path) = conflict {
            self.apply_conflict_choice(path, conflict_choice);
        }
        if let Some(port) = port {
            for action in diff_actions {
                self.scm.apply_diff_action(action, port);
            }
        }
        if let Some(id) = tabs_output.virtual_closed {
            if id == VirtualId::Browser {
                output.browser_closed = true;
            }
            self.close_virtual(id);
        }
        self.handle_tabs_output(tabs_output);
    }

    fn show_read_only_bar(&self, ui: &mut Ui, theme: &Theme) {
        let Some(reason) = self
            .tabs
            .active_editor_ref()
            .and_then(|editor| editor.document().read_only())
        else {
            return;
        };
        let message = match reason {
            ReadOnlyReason::NotUtf8 => "Not valid UTF-8 — read-only lossy view",
            ReadOnlyReason::MixedLineEndings => {
                "Mixed line endings — read-only so unrelated lines are not rewritten"
            }
        };
        editor_bar(ui, theme, |ui| {
            ui.label(
                egui::RichText::new(message)
                    .color(theme.colors.warn)
                    .size(theme.text.small),
            );
        });
    }

    fn show_editor_error_bar(&mut self, ui: &mut Ui, theme: &Theme) {
        let Some(message) = self.editor_error.clone() else {
            return;
        };
        let mut dismiss = false;
        editor_bar(ui, theme, |ui| {
            ui.label(
                egui::RichText::new(message)
                    .color(theme.colors.error)
                    .size(theme.text.small),
            );
            let dismiss_button = ui.button("×");
            AgentControl::button("editor.error.dismiss", "Dismiss error")
                .attach(ui, &dismiss_button);
            if dismiss_button.clicked() {
                dismiss = true;
            }
        });
        if dismiss {
            self.editor_error = None;
        }
    }

    fn show_close_confirm_bar(&mut self, ui: &mut Ui, theme: &Theme) {
        let Some(index) = self.close_confirm.as_ref().and_then(|path| {
            self.tabs
                .editors()
                .iter()
                .position(|e| e.document().path() == path)
        }) else {
            self.close_confirm = None;
            return;
        };
        let Some(editor) = self.tabs.editor(index) else {
            self.close_confirm = None;
            return;
        };
        if !editor.document().is_dirty() {
            self.close_confirm = None;
            return;
        }
        let name = file_name(editor.document().path());
        let mut choice = CloseChoice::Pending;
        editor_bar(ui, theme, |ui| {
            ui.label(
                egui::RichText::new(format!("{name} has unsaved changes"))
                    .color(theme.colors.text)
                    .size(theme.text.small),
            );
            let save_close = ui.button("Save + Close");
            AgentControl::button("editor.close.save", "Save + Close").attach(ui, &save_close);
            if save_close.clicked() {
                choice = CloseChoice::SaveClose;
            }
            let discard = ui.button("Close without saving");
            AgentControl::button("editor.close.discard", "Close without saving")
                .protected()
                .attach(ui, &discard);
            if discard.clicked() {
                choice = CloseChoice::Discard;
            }
            let cancel = ui.button("Cancel");
            AgentControl::button("editor.close.cancel", "Cancel").attach(ui, &cancel);
            if cancel.clicked() {
                choice = CloseChoice::Cancel;
            }
        });
        match choice {
            CloseChoice::Pending | CloseChoice::Cancel => {
                if choice == CloseChoice::Cancel {
                    self.close_confirm = None;
                }
            }
            CloseChoice::Discard => {
                self.tabs.close(index);
                self.close_confirm = None;
            }
            CloseChoice::SaveClose => {
                let path = self
                    .tabs
                    .editor(index)
                    .map(|editor| editor.document().path().to_path_buf());
                let outcome = self.tabs.editor_mut(index).map(|editor| editor.save());
                match outcome {
                    Some(Ok(SaveOutcome::Saved | SaveOutcome::Unchanged)) => {
                        self.tabs.close(index);
                        self.close_confirm = None;
                    }
                    Some(Ok(SaveOutcome::Conflict)) => {
                        if let Some(path) = path {
                            self.save_conflict.insert(path);
                        }
                        self.close_confirm = None;
                    }
                    Some(Ok(SaveOutcome::ReadOnly)) => {
                        self.editor_error = Some(format!("{name} is read-only"));
                    }
                    Some(Err(err)) => self.editor_error = Some(err.to_string()),
                    None => self.close_confirm = None,
                }
            }
        }
    }

    fn conflict_path(&self) -> Option<PathBuf> {
        self.tabs
            .active_path()
            .filter(|path| self.save_conflict.contains(*path))
            .map(Path::to_path_buf)
    }

    fn apply_conflict_choice(&mut self, conflict_path: PathBuf, choice: ConflictChoice) {
        let name = file_name(&conflict_path);
        match choice {
            ConflictChoice::Pending => {}
            ConflictChoice::CompareLater => {
                self.save_conflict.remove(&conflict_path);
            }
            ConflictChoice::Reload => {
                let result = self
                    .tabs
                    .active_editor()
                    .map(|editor| editor.reload_discarding_changes());
                match result {
                    Some(Ok(())) => {
                        self.save_conflict.remove(&conflict_path);
                    }
                    Some(Err(err)) => self.editor_error = Some(err.to_string()),
                    None => {
                        self.save_conflict.remove(&conflict_path);
                    }
                }
            }
            ConflictChoice::Overwrite => {
                let result = self
                    .tabs
                    .active_editor()
                    .map(|editor| editor.save_with_mode(SaveMode::Overwrite));
                match result {
                    Some(Ok(SaveOutcome::Saved | SaveOutcome::Unchanged)) => {
                        self.save_conflict.remove(&conflict_path);
                    }
                    Some(Ok(SaveOutcome::Conflict)) => {}
                    Some(Ok(SaveOutcome::ReadOnly)) => {
                        self.editor_error = Some(format!("{name} is read-only"));
                    }
                    Some(Err(err)) => self.editor_error = Some(err.to_string()),
                    None => {
                        self.save_conflict.remove(&conflict_path);
                    }
                }
            }
        }
    }

    fn handle_tabs_output(&mut self, output: crate::editor::TabsOutput) {
        if let Some(outcome) = output.editor.save_outcome {
            let active_path = self.tabs.active_path().map(Path::to_path_buf);
            match outcome {
                SaveOutcome::Conflict => {
                    if let Some(path) = active_path {
                        self.save_conflict.insert(path);
                    }
                }
                SaveOutcome::Saved | SaveOutcome::Unchanged => {
                    if let Some(path) = active_path {
                        self.save_conflict.remove(&path);
                    }
                    if outcome == SaveOutcome::Saved {
                        self.note_saved();
                    }
                }
                SaveOutcome::ReadOnly => {
                    self.editor_error = Some("This file is read-only".to_owned());
                }
            }
        }
        if let Some(error) = output.editor.save_error {
            self.editor_error = Some(error);
        }
        if let Some(index) = output.close_requested {
            self.request_close_tab(index);
        }
    }

    fn request_close_tab(&mut self, index: usize) {
        if self
            .tabs
            .editor(index)
            .is_some_and(|editor| editor.document().is_dirty())
        {
            self.close_confirm = self
                .tabs
                .editor(index)
                .map(|editor| editor.document().path().to_path_buf());
        } else {
            self.tabs.close(index);
        }
    }

    fn consume_tab_shortcuts(&mut self, ui: &mut Ui) {
        let editor_focused = self
            .tabs
            .active_editor_ref()
            .is_some_and(|editor| editor.had_focus);
        if !editor_focused && ui.memory(|memory| memory.focused()).is_some() {
            return;
        }
        let (previous, next, close) = ui.input_mut(|input| {
            (
                input.consume_key(
                    egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
                    egui::Key::Tab,
                ),
                input.consume_key(egui::Modifiers::CTRL, egui::Key::Tab),
                input.consume_key(egui::Modifiers::COMMAND, egui::Key::W),
            )
        });
        if previous {
            self.tabs.cycle(false);
        } else if next {
            self.tabs.cycle(true);
        }
        if close && !self.tabs.is_empty() {
            self.request_close_tab(self.tabs.active_index());
        }
    }
}

fn latest_turn_bases(state: &AgentState, project: ProjectId) -> Option<AgentTurnBases> {
    let selected = state.selected.and_then(|selected| {
        state
            .sessions
            .iter()
            .find(|row| row.session.id == selected && row.session.project == project)
    });
    let fallback = || {
        state
            .sessions
            .iter()
            .filter(|row| row.session.project == project)
            .max_by_key(|row| row.checkpoint.unwrap_or(0))
    };
    let row = selected.or_else(fallback)?;
    let session = row.session.id;
    let running = state
        .session_ui
        .get(&session)
        .is_some_and(|ui| ui.running_turn.is_some());
    if running {
        return Some(AgentTurnBases {
            session,
            before: row.checkpoint.unwrap_or(0),
            after: None,
        });
    }
    let after = row.checkpoint?;
    Some(AgentTurnBases {
        session,
        before: after.saturating_sub(1),
        after: Some(after),
    })
}

fn relative_to(path: &Path, root: &Path) -> PathBuf {
    path.strip_prefix(root)
        .map_or_else(|_| path.to_path_buf(), Path::to_path_buf)
}

fn repo_relative(path: &Path, root: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for component in relative.components() {
        if let std::path::Component::Normal(part) = component {
            parts.push(part.to_string_lossy().into_owned());
        } else {
            return None;
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

const MIN_EDITOR_WIDTH: f32 = 320.0;
const MIN_EXPLORER_WIDTH: f32 = 180.0;
const MIN_RIGHT_WIDTH: f32 = 300.0;
const MIN_BOTTOM_HEIGHT: f32 = 120.0;

#[derive(Clone, Copy)]
enum SplitterDirection {
    WidenRight,
    WidenLeft,
}

struct SplitterSize<'a> {
    label: &'static str,
    shown: &'a mut f32,
    stored: f32,
    default: f32,
    min: f32,
    max: f32,
}

fn splitter_response(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    size: SplitterSize,
    cursor: CursorIcon,
    delta_of: impl Fn(egui::Vec2) -> f32,
) -> bool {
    let response = ui.interact(rect, id, Sense::click_and_drag());
    view_only(ui, &response, size.label);
    let ctx = ui.ctx().clone();
    if response.hovered() || response.dragged() {
        ctx.set_cursor_icon(cursor);
    }
    if response.hovered() && !response.dragged() {
        response.clone().on_hover_text(format!(
            "Double-click to reset ({} px)",
            size.default.round()
        ));
    }
    if response.drag_started() {
        crate::drag_cancel::begin(&ctx, id, size.stored);
    }
    if let Some(start) = crate::drag_cancel::take_cancel(&ctx, id) {
        *size.shown = start;
        return true;
    }
    let mut changed = false;
    if response.dragged() && !crate::drag_cancel::suppressed(&ctx, id) {
        let delta = ctx.input(|input| delta_of(input.pointer.delta()));
        *size.shown = (*size.shown + delta).clamp(size.min, size.max);
        changed = true;
    }
    if response.drag_stopped() {
        crate::drag_cancel::end(&ctx, id);
    }
    if response.double_clicked() {
        *size.shown = size.default;
        changed = true;
    }
    changed
}

fn vertical_splitter(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    size: SplitterSize,
    direction: SplitterDirection,
) -> bool {
    let sign = match direction {
        SplitterDirection::WidenRight => 1.0,
        SplitterDirection::WidenLeft => -1.0,
    };
    splitter_response(
        ui,
        rect,
        id,
        size,
        CursorIcon::ResizeHorizontal,
        move |delta| delta.x * sign,
    )
}

fn horizontal_splitter(ui: &mut Ui, rect: Rect, id: egui::Id, size: SplitterSize) -> bool {
    splitter_response(ui, rect, id, size, CursorIcon::ResizeVertical, |delta| {
        -delta.y
    })
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

const SAMPLE_PAGE_CURRENT: &str = r#"import { getPosts } from '@/lib/posts'
import { Pager } from '@/ui/Pager'

const PER_PAGE = 10

export default async function BlogPage({ searchParams }) {
  const page = Number(searchParams.page ?? 1)
  const { posts, total } = await getPosts({ page, perPage: PER_PAGE })

  return (
    <main className="blog">
      {posts.map(p => <PostCard key={p.slug} post={p} />)}
      {/* hidden when there is a single page */}
      <Pager page={page} total={total} />
    </main>
  )
}
"#;

const SAMPLE_PAGE_AGENT_RESULT: &str = r#"import { getPosts } from '@/lib/posts'
import { Pager } from '@/ui/Pager'

const PER_PAGE = 10

export default async function BlogPage({ searchParams }) {
  const page = Number(searchParams.page ?? 1)
  const { posts, total } = await getPosts({ page, perPage: PER_PAGE })

  return (
    <main className="blog">
      {posts.map(p => <PostCard key={p.slug} post={p} />)}
      {/* hidden when there is a single page */}
    </main>
  )
}
"#;

const SAMPLE_PAGE_USER_BASE: &str = r#"import { getPosts } from '@/lib/posts'
import { Pager } from '@/ui/Pager'

export default async function BlogPage({ searchParams }) {
  const { posts, total } = await getPosts()

  return (
    <main className="blog">
      {posts.map(p => <PostCard key={p.slug} post={p} />)}
    </main>
  )
}
"#;

fn sample_text_for_path(path: &Path) -> &'static str {
    match file_name(path).as_str() {
        "page.tsx" => SAMPLE_PAGE_CURRENT,
        "posts.ts" => {
            r#"export type Post = { slug: string; title: string; date: string }

export async function getPosts({ page = 1, perPage = 10 } = {}) {
  const posts = await readPosts()
  return { posts: posts.slice((page - 1) * perPage, page * perPage), total: posts.length }
}
"#
        }
        "Pager.tsx" => {
            r#"export function Pager({ page, total }: { page: number; total: number }) {
  if (total <= 1) return null
  return <nav aria-label="Pages">Page {page} of {total}</nav>
}
"#
        }
        "layout.tsx" => {
            r#"export default function BlogLayout({ children }: { children: React.ReactNode }) {
  return <section className="blog-shell">{children}</section>
}
"#
        }
        "Header.tsx" => {
            r#"export function Header() {
  return <header className="site-header">acmeweb</header>
}
"#
        }
        _ => "// Sample fixture for Forge screenshots\n",
    }
}

fn conflict_bar(ui: &mut Ui, theme: &Theme) -> ConflictChoice {
    let mut choice = ConflictChoice::Pending;
    editor_bar(ui, theme, |ui| {
        ui.label(
            egui::RichText::new("File changed on disk —".to_owned())
                .color(theme.colors.warn)
                .size(theme.text.small),
        );
        let reload = ui.button("Reload");
        AgentControl::button("editor.conflict.reload", "Reload")
            .protected()
            .attach(ui, &reload);
        if reload.clicked() {
            choice = ConflictChoice::Reload;
        }
        let overwrite = ui.button("Overwrite");
        AgentControl::button("editor.conflict.overwrite", "Overwrite")
            .protected()
            .attach(ui, &overwrite);
        if overwrite.clicked() {
            choice = ConflictChoice::Overwrite;
        }
        let later = ui.button("Compare later");
        AgentControl::button("editor.conflict.later", "Compare later").attach(ui, &later);
        if later.clicked() {
            choice = ConflictChoice::CompareLater;
        }
    });
    choice
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConflictChoice {
    Pending,
    Reload,
    Overwrite,
    CompareLater,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseChoice {
    Pending,
    SaveClose,
    Discard,
    Cancel,
}

fn editor_bar(ui: &mut Ui, theme: &Theme, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(theme.colors.surface_2)
        .stroke(Stroke::new(1.0, theme.colors.border_strong))
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s8;
                add(ui);
            });
        });
}
