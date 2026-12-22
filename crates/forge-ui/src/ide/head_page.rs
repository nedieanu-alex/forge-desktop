use std::path::PathBuf;

use forge_core::SessionId;
use forge_core::hydra::{HeadCall, HeadId, HeadRow, MergeOutcome};

use crate::agent::state::AgentState;
use crate::agent::{AgentPort, PortCommandId};
use crate::editor::{VirtualId, VirtualTab};
use crate::heads::diff_view::DiffViewState;
use crate::heads::model::{HeadUi, head_display_name};

use super::IdeLayout;

pub const HEAD_GONE: &str = "This head is gone";
const SCOPE: &str = "ide.head.diff";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageTab {
    #[default]
    Conversation,
    Changes,
    Files,
    Info,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeNote {
    pub text: String,
    pub failed: bool,
}

#[derive(Clone, Debug)]
pub struct HeadPage {
    pub lead: SessionId,
    pub tab: PageTab,
    pub last: Option<HeadRow>,
    pub folder: Option<PathBuf>,
    pub merge_command: Option<PortCommandId>,
    pub merge_note: Option<MergeNote>,
    pub command: Option<PortCommandId>,
    asked: Option<(u32, u32, u32)>,
    pub view: Option<DiffViewState>,
    pub error: Option<String>,
    pub empty: bool,
    pub want_working: bool,
    pub open_folder: bool,
}

impl HeadPage {
    pub fn new(lead: SessionId) -> Self {
        HeadPage {
            lead,
            tab: PageTab::default(),
            last: None,
            folder: None,
            merge_command: None,
            merge_note: None,
            command: None,
            asked: None,
            view: None,
            error: None,
            empty: false,
            want_working: false,
            open_folder: false,
        }
    }

    pub fn loaded(lead: SessionId, marks: (u32, u32, u32), view: DiffViewState) -> Self {
        let mut page = HeadPage::new(lead);
        page.asked = Some(marks);
        page.take(view);
        page
    }

    pub fn take(&mut self, view: DiffViewState) {
        self.empty = view.files().is_empty() && view.patch().trim().is_empty();
        self.error = None;
        self.view = (!self.empty).then(|| view.in_scope(SCOPE));
    }

    pub fn merge_done(&mut self, outcome: &MergeOutcome) {
        self.merge_command = None;
        let text = match outcome {
            MergeOutcome::Merged { files, .. } => format!(
                "Merged {files} {} into your checkout as uncommitted changes.",
                if *files == 1 { "file" } else { "files" }
            ),
            MergeOutcome::AlreadyMerged => "This head was already merged.".to_owned(),
            MergeOutcome::NothingToMerge => "This head had nothing to merge.".to_owned(),
        };
        self.merge_note = Some(MergeNote {
            text,
            failed: false,
        });
    }

    pub fn merge_refused(&mut self, message: &str) {
        self.merge_command = None;
        self.merge_note = Some(MergeNote {
            text: message.to_owned(),
            failed: true,
        });
    }
}

fn tab_label(row: &HeadRow) -> String {
    format!("{} · {}", head_display_name(row), row.role.as_str())
}

fn head_tab(id: HeadId, head: &HeadUi) -> VirtualTab {
    VirtualTab {
        id: VirtualId::Head(id),
        label: tab_label(&head.row),
        dot: Some(crate::team_panel::head_dot(head)),
        icon: None,
    }
}

impl IdeLayout {
    pub fn open_head_page(&mut self, state: &mut AgentState, head: HeadId, on: PageTab) {
        let found = state
            .heads
            .iter()
            .find_map(|(lead, model)| model.head(head).map(|entry| (*lead, entry)));
        let Some((lead, entry)) = found else {
            if !self.tabs.select_virtual(VirtualId::Head(head)) {
                self.open_head_diff(head);
            }
            return;
        };
        let tab = head_tab(head, entry);
        let row = entry.row.clone();
        let root = state.project.as_ref().map(|project| project.root.as_path());
        let folder = root.and_then(|root| match &row.branch {
            Some(_) => forge_paths::project::ProjectDirs::open(root)
                .ok()
                .map(|dirs| dirs.head_worktree(row.slug.as_str())),
            None => Some(root.to_path_buf()),
        });
        state.head_transcripts.insert(row.session);
        let page = state
            .head_pages
            .entry(head)
            .or_insert_with(|| HeadPage::new(lead));
        page.tab = on;
        page.want_working = on == PageTab::Changes;
        page.folder = folder;
        page.last = Some(row);
        state.head_tab = Some(head);
        self.tabs.open_virtual(tab, true);
    }

    pub fn sync_head_pages(
        &mut self,
        state: &mut AgentState,
        mut port: Option<&mut (dyn AgentPort + 'static)>,
    ) {
        let open: Vec<HeadId> = self
            .tabs
            .virtual_tabs()
            .iter()
            .filter_map(|tab| match tab.id {
                VirtualId::Head(head) => Some(head),
                _ => None,
            })
            .collect();
        state.head_pages.retain(|head, _| open.contains(head));
        state.head_tab = match self.selected_virtual() {
            Some(VirtualId::Head(head)) => Some(head),
            _ => None,
        };
        let mut issued = Vec::new();
        let mut working = Vec::new();
        for id in open {
            let lead = state.head_pages.get(&id).map(|page| page.lead);
            let entry = lead
                .and_then(|lead| state.heads.get(&lead))
                .and_then(|model| model.head(id));
            let marks = entry.map(HeadUi::change_marks);
            let now = entry.map(|entry| (head_tab(id, entry), entry.row.clone()));
            let Some(page) = state.head_pages.get_mut(&id) else {
                self.tabs.close_virtual(VirtualId::Head(id));
                continue;
            };
            let Some((tab, row)) = now else {
                continue;
            };
            let stale = self.tabs.virtual_tabs().iter().any(|known| {
                known.id == tab.id && (known.label != tab.label || known.dot != tab.dot)
            });
            if stale {
                self.tabs.open_virtual(tab, false);
            }
            state.head_transcripts.insert(row.session);
            if page.want_working && page.tab == PageTab::Changes {
                if page.empty {
                    page.want_working = false;
                    working.push(id);
                } else if page.view.is_some() {
                    page.want_working = false;
                }
            }
            if page.last.as_ref() != Some(&row) {
                if page
                    .last
                    .as_ref()
                    .is_some_and(|last| last.phase != row.phase)
                {
                    page.merge_note = None;
                }
                page.last = Some(row);
            }
            let Some(port) = port.as_deref_mut() else {
                continue;
            };
            if std::mem::take(&mut page.open_folder) {
                let command = port.head_call(page.lead, HeadCall::Open { head: id });
                issued.push((command, page.lead));
            }
            if page.command.is_none() && page.asked != marks {
                page.asked = marks;
                let command = port.head_call(page.lead, HeadCall::Diff { head: id });
                page.command = Some(command);
                issued.push((command, page.lead));
            }
        }
        for (command, lead) in issued {
            state.track_command(command, lead);
        }
        for head in working {
            self.open_head_diff(head);
        }
    }
}
