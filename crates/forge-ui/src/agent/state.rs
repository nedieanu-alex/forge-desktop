//! UI-side agentic state: the port's events folded into what the panels draw. All logic
//! here is pure or trivially testable; egui never appears.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use forge_core::agent::{AgentEvent, SessionRow, SessionStatus, StartTurn, TurnId};
use forge_core::brain::LessonId;
use forge_core::engine::TurnEnd;
use forge_core::ipc::EngineInfo;
use forge_core::ipc_brain::{BrainCall, BrainReply, CHANGED_KIND};
use forge_core::{Event, Project, SessionId, Topic};

use crate::heads::diff_view::{DiffViewState, SharedMarks};
use crate::heads::model::{HeadsModel, head_display_name, role_verb};

use crate::agent::port::{PortConnection, PortEvent, PortOperation, PortOutcome};
use crate::agent::queue::QueuedMessage;
use crate::agent::switcher::{LinkRow, SwitcherState};
use crate::transcript::missing::{Answer, SkillCalls};
use crate::transcript::{TranscriptModel, VirtualList};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TranscriptLoad {
    #[default]
    Unrequested,
    Loading,
    Loaded,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Focus {
    #[default]
    Lead,
    Head(forge_core::hydra::HeadId),
}

pub struct SessionUi {
    pub model: TranscriptModel,
    pub list: VirtualList,
    pub transcript_load: TranscriptLoad,
    pub transcript_seq: u64,
    pub transcript_backlog: BTreeMap<u64, Event>,
    pub draft: String,
    pub attachments: Vec<PathBuf>,
    pub images: crate::composer::images::ImageState,
    /// Height the composer's input grew beyond its two base rows for a long draft. The
    /// composer measures it; the host reserves it on the next frame.
    pub input_extra: f32,
    pub running_turn: Option<TurnId>,
    pub running_since_ms: Option<u64>,
    pub tool_calls: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub last_error: Option<String>,
    pub plan_waiting: Option<u32>,
    pub goal: Option<forge_core::goal::Goal>,
    pub goal_known: bool,
    pub goal_asked: bool,
    pub rename: Option<String>,
    /// A turn start is with the daemon: Send stays disabled and the draft in place
    /// until TurnStarted or the error reply.
    pub sending: bool,
    pub link: Option<LinkRow>,
    /// Messages written while a turn runs; they go out as the turns end.
    pub queue: crate::agent::queue::MessageQueue,
    /// The text of the last failed head action, so a later successful one can clear exactly it.
    pub head_error: Option<String>,
    pub assist: crate::composer::assist::AssistState,
    pub queue_edit: Option<QueueEdit>,
    pub question: Option<crate::composer::question::QuestionUi>,
    pub question_known: bool,
    pub question_asked: bool,
    pub context: crate::composer::context::ContextUi,
}

pub const INTERRUPTED: &str = "interrupted";
pub const TIMED_OUT: &str = "timed out";
pub const TURN_FAILED: &str = "Turn failed";

impl SessionUi {
    pub fn stopped(&self) -> bool {
        self.last_error.as_deref() == Some(INTERRUPTED)
    }

    pub fn failure(&self) -> Option<&str> {
        self.last_error.as_deref().filter(|_| !self.stopped())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueEdit {
    pub index: usize,
    pub original: String,
    pub text: String,
    pub fresh: bool,
}

impl Default for SessionUi {
    fn default() -> Self {
        Self {
            model: TranscriptModel::default(),
            list: VirtualList::new(30.0),
            transcript_load: TranscriptLoad::Unrequested,
            transcript_seq: 0,
            transcript_backlog: BTreeMap::new(),
            draft: String::new(),
            attachments: Vec::new(),
            images: Default::default(),
            input_extra: 0.0,
            running_turn: None,
            running_since_ms: None,
            tool_calls: 0,
            input_tokens: 0,
            output_tokens: 0,
            last_error: None,
            plan_waiting: None,
            goal: None,
            goal_known: false,
            goal_asked: false,
            rename: None,
            sending: false,
            link: None,
            queue: Default::default(),
            head_error: None,
            assist: Default::default(),
            queue_edit: None,
            question: None,
            question_known: false,
            question_asked: false,
            context: Default::default(),
        }
    }
}

/// What the UI knows about the code index: the last daemon-wide view, live per-project
/// phases folded from `index.phase` hub events, and the local install-dialog surface.
/// The daemon is the truth; everything here is derived and replaced on refresh.
pub struct IndexState {
    pub backend: forge_core::index::IndexKind,
    pub version: Option<String>,
    pub auto: bool,
    pub phases: HashMap<forge_core::ProjectId, forge_core::index::IndexPhase>,
    pub backends: HashMap<forge_core::ProjectId, forge_core::index::IndexKind>,
    pub status_requested: bool,
    pub installing: bool,
    pub install_dialog: Option<crate::index_install::InstallDialog>,
}

impl Default for IndexState {
    fn default() -> Self {
        IndexState {
            backend: forge_core::index::IndexKind::None,
            version: None,
            auto: true,
            phases: HashMap::new(),
            backends: HashMap::new(),
            status_requested: false,
            installing: false,
            install_dialog: None,
        }
    }
}

impl IndexState {
    pub fn apply_view(&mut self, view: &forge_core::index::IndexView) {
        self.backend = view.backend;
        self.version = view.version.clone();
        self.auto = view.auto;
        self.phases = view.projects.iter().cloned().collect();
        self.backends = view.backends.iter().copied().collect();
    }

    pub fn backend_of(
        &self,
        project: Option<forge_core::ProjectId>,
    ) -> forge_core::index::IndexKind {
        project
            .and_then(|project| self.backends.get(&project).copied())
            .unwrap_or(self.backend)
    }

    /// The open project's phase, or the backend-only state when nothing is open.
    pub fn phase(&self, project: Option<forge_core::ProjectId>) -> forge_core::index::IndexPhase {
        if let Some(project) = project
            && let Some(phase) = self.phases.get(&project)
        {
            return phase.clone();
        }
        match self.backend {
            forge_core::index::IndexKind::None => forge_core::index::IndexPhase::NotInstalled,
            forge_core::index::IndexKind::CodeGraph | forge_core::index::IndexKind::Index3d => {
                forge_core::index::IndexPhase::Off
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentLists {
    pub reading: HashMap<crate::agent::port::PortCommandId, forge_core::acp::AgentId>,
    pub read_errors: HashMap<forge_core::acp::AgentId, String>,
    pub add_error: Option<String>,
}

impl AgentLists {
    pub fn is_reading(&self, agent: &forge_core::acp::AgentId) -> bool {
        self.reading.values().any(|reading| reading == agent)
    }

    pub fn read_error(&self, agent: &forge_core::acp::AgentId) -> Option<&str> {
        self.read_errors.get(agent).map(String::as_str)
    }

    pub fn track_read(
        &mut self,
        command: crate::agent::port::PortCommandId,
        agent: forge_core::acp::AgentId,
    ) {
        self.read_errors.remove(&agent);
        self.reading.insert(command, agent);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalDialog {
    pub session: SessionId,
    pub text: String,
    pub changing: bool,
}

pub struct AgentState {
    pub connection: crate::agent::port::PortConnection,
    pub project: Option<Project>,
    pub branch: Option<String>,
    pub sessions: Vec<SessionRow>,
    pub selected: Option<SessionId>,
    pub guest: Option<SessionRow>,
    pub engines: Vec<EngineInfo>,
    pub model_updates: bool,
    pub agent_lists: AgentLists,
    pub session_ui: HashMap<SessionId, SessionUi>,
    /// Set when a new session was just created: the composer takes focus next frame.
    pub focus_composer: bool,
    /// Set when the project changes: the shell asks for the session list.
    pub sessions_stale: bool,
    pub engines_requested: bool,
    pub rewind_dialog: Option<(SessionId, u32)>,
    pub goal_dialog: Option<GoalDialog>,
    pub delete_dialog: Option<SessionId>,
    pub no_checkpoints: bool,
    pub pending_sends: HashMap<crate::agent::port::PortCommandId, SessionId>,
    /// Plan-approval start commands: they send no draft, so TurnStarted must not clear it.
    pub plan_approves: std::collections::HashSet<crate::agent::port::PortCommandId>,
    /// Start commands that carry a queued message, so a refusal puts it back in its queue.
    pub queued_sends: HashMap<crate::agent::port::PortCommandId, QueuedMessage>,
    /// Session-scoped commands (head actions, interrupt, settings) awaiting their reply, so
    /// an error lands on the session that issued them and not on the one selected by then.
    pub command_issuers: HashMap<crate::agent::port::PortCommandId, SessionId>,
    pub head_sends: HashMap<crate::agent::port::PortCommandId, (SessionId, String)>,
    pub pending_transcripts: HashMap<crate::agent::port::PortCommandId, SessionId>,
    /// Calls from the lesson rows of a chat, sent by the shell on the next frame.
    pub lesson_calls: Vec<BrainCall>,
    /// What the chat's notes about missing skills ask for.
    pub skill_calls: SkillCalls,
    /// The ones that are out, with the chat each was pressed in.
    pub lesson_sent: HashMap<crate::agent::port::PortCommandId, Option<SessionId>>,
    /// Highest applied event seq. Daemon events at or below it are replays and dropped,
    /// so a resubscribe after a reconnect never folds the same event twice.
    pub last_seq: u64,
    /// Sessions deleted through the UI. A replayed `session.updated` must not resurrect them.
    pub deleted_sessions: std::collections::HashSet<SessionId>,
    pub pending_open_root: Option<PathBuf>,
    pub last_project_requested: bool,
    pub heads: HashMap<SessionId, HeadsModel>,
    pub heads_requested: std::collections::HashSet<SessionId>,
    pub diff_view: Option<DiffViewState>,
    pub diff_marks: HashMap<forge_core::hydra::HeadId, SharedMarks>,
    pub head_pages: HashMap<forge_core::hydra::HeadId, crate::ide::head_page::HeadPage>,
    pub head_tab: Option<forge_core::hydra::HeadId>,
    pub head_reply: Option<forge_core::hydra::HeadId>,
    pub head_reply_focus: bool,
    pub merge_dialog: Option<(SessionId, forge_core::hydra::HeadId)>,
    pub focus: HashMap<SessionId, Focus>,
    pub head_transcripts: std::collections::HashSet<SessionId>,
    pub index: IndexState,
    pub recent_projects: Vec<Project>,
    pub ui_state: Option<Option<String>>,
    pub ui_state_requested: bool,
    /// Whether the project list is fresh; cleared when a project opens so the menu re-reads it.
    pub projects_requested: bool,
    pub pending_reveal: Option<RevealRequest>,
    pub pending_view: Vec<forge_core::ipc_view::ViewCall>,
    pub last_view_call: Option<u64>,
    pub pending_file_changes: Vec<FileChange>,
    pub switcher: SwitcherState,
    pub approvals: crate::approvals::ApprovalsState,
    pub pairs: crate::agent::pairs::PairBook,
    /// Drafts, scroll and the selected session of the open project's parked workspace, waiting
    /// for its session list.
    pub restoring: Option<ParkedSessions>,
    pub sessions_listed: bool,
    /// Command id of the `OpenProject` that last changed the project. A `CreateSession` reply
    /// from before it belongs to a project the window has since left.
    pub switch_epoch: u64,
    pub activity: crate::project_activity::ActivityBook,
    /// An agent asked the window to show this project (`project.switch`); the shell takes it.
    pub pending_switch: Option<forge_core::ProjectId>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParkedSessions {
    pub selected: Option<SessionId>,
    pub drafts: BTreeMap<SessionId, crate::workspace::ParkedDraft>,
    pub scroll: BTreeMap<SessionId, crate::workspace::ParkedScroll>,
}

pub const REVEAL_MAX_AGE_MS: i64 = 30_000;
pub const PENDING_VIEW_MAX: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub op: String,
    pub path: std::path::PathBuf,
    pub to: Option<std::path::PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevealRequest {
    pub path: PathBuf,
    pub line: Option<u32>,
}

impl Default for AgentState {
    fn default() -> Self {
        Self {
            connection: crate::agent::port::PortConnection::Connecting,
            project: None,
            branch: None,
            sessions: Vec::new(),
            selected: None,
            guest: None,
            engines: Vec::new(),
            model_updates: true,
            agent_lists: AgentLists::default(),
            session_ui: HashMap::new(),
            focus_composer: false,
            sessions_stale: false,
            engines_requested: false,
            rewind_dialog: None,
            goal_dialog: None,
            delete_dialog: None,
            no_checkpoints: false,
            pending_sends: HashMap::new(),
            plan_approves: std::collections::HashSet::new(),
            queued_sends: HashMap::new(),
            command_issuers: HashMap::new(),
            head_sends: HashMap::new(),
            pending_transcripts: HashMap::new(),
            lesson_calls: Vec::new(),
            skill_calls: SkillCalls::default(),
            lesson_sent: HashMap::new(),
            last_seq: 0,
            deleted_sessions: std::collections::HashSet::new(),
            pending_open_root: None,
            last_project_requested: false,
            recent_projects: Vec::new(),
            ui_state: None,
            ui_state_requested: false,
            projects_requested: false,
            heads: HashMap::new(),
            heads_requested: std::collections::HashSet::new(),
            diff_view: None,
            diff_marks: HashMap::new(),
            head_pages: HashMap::new(),
            head_tab: None,
            head_reply: None,
            head_reply_focus: false,
            merge_dialog: None,
            focus: HashMap::new(),
            head_transcripts: std::collections::HashSet::new(),
            index: IndexState::default(),
            pending_reveal: None,
            pending_view: Vec::new(),
            last_view_call: None,
            pending_file_changes: Vec::new(),
            switcher: SwitcherState::default(),
            approvals: crate::approvals::ApprovalsState::default(),
            pairs: crate::agent::pairs::PairBook::default(),
            restoring: None,
            sessions_listed: false,
            switch_epoch: 0,
            activity: crate::project_activity::ActivityBook::default(),
            pending_switch: None,
        }
    }
}

fn topic_session(topic: &Topic) -> Option<SessionId> {
    topic
        .as_str()
        .strip_prefix("session:")
        .and_then(|rest| rest.parse::<i64>().ok())
        .map(SessionId)
}

fn topic_heads(topic: &Topic) -> Option<SessionId> {
    topic
        .as_str()
        .strip_prefix("heads:")
        .and_then(|rest| rest.parse::<i64>().ok())
        .map(SessionId)
}

impl AgentState {
    pub fn selected_row(&self) -> Option<&SessionRow> {
        let id = self.selected?;
        self.sessions.iter().find(|row| row.session.id == id)
    }

    pub fn focus_of(&self, lead: SessionId) -> Focus {
        match self.focus.get(&lead) {
            Some(Focus::Head(head))
                if self
                    .heads
                    .get(&lead)
                    .is_some_and(|model| model.head(*head).is_some()) =>
            {
                Focus::Head(*head)
            }
            _ => Focus::Lead,
        }
    }

    pub fn focused_head(&self) -> Option<forge_core::hydra::HeadId> {
        match self.focus_of(self.selected?) {
            Focus::Head(head) => Some(head),
            Focus::Lead => None,
        }
    }

    pub fn set_focus(&mut self, lead: SessionId, focus: Focus) -> bool {
        let session = match focus {
            Focus::Lead => None,
            Focus::Head(head) => {
                let Some(row) = self.heads.get(&lead).and_then(|model| model.head(head)) else {
                    return false;
                };
                Some(row.row.session)
            }
        };
        if self.focus_of(lead) != focus {
            self.diff_view = None;
            if let Some(model) = self.heads.get_mut(&lead) {
                for head in model.rows_mut() {
                    head.diff_asked = false;
                }
            }
        }
        self.focus.insert(lead, focus);
        if let Some(session) = session {
            self.head_transcripts.insert(session);
        }
        true
    }

    pub fn head_transcripts_to_load(&self) -> Vec<SessionId> {
        self.head_transcripts
            .iter()
            .copied()
            .filter(|session| self.transcript_needs_load(*session))
            .collect()
    }

    pub fn selected_ui(&mut self) -> Option<&mut SessionUi> {
        let id = self.selected?;
        Some(self.ui_for(id))
    }

    pub fn refresh_link_row(&mut self) {
        let Some(selected) = self.selected else {
            return;
        };
        let link = self.switcher.link_row(selected, &self.sessions);
        self.ui_for(selected).link = link;
        self.switcher.note_opened(selected);
        self.switcher.mark_viewed(selected);
    }

    pub fn is_guest(&self, session: SessionId) -> bool {
        self.guest
            .as_ref()
            .is_some_and(|row| row.session.id == session)
    }

    pub fn row_of(&self, session: SessionId) -> Option<&SessionRow> {
        self.sessions
            .iter()
            .chain(&self.guest)
            .find(|row| row.session.id == session)
    }

    pub fn settings_of(&self, session: SessionId) -> forge_core::agent::SessionSettings {
        self.row_of(session)
            .map(|row| row.settings.clone())
            .unwrap_or_default()
    }

    pub fn row_mut(&mut self, session: SessionId) -> Option<&mut SessionRow> {
        self.sessions
            .iter_mut()
            .chain(&mut self.guest)
            .find(|row| row.session.id == session)
    }

    /// UI state for one session, creating it on first use. A new one is bound to the open
    /// project, so its images are stored and checked there whatever the window shows later.
    pub fn ui_for(&mut self, session: SessionId) -> &mut SessionUi {
        let root = self.project.as_ref().map(|project| project.root.clone());
        self.session_ui.entry(session).or_insert_with(|| {
            let mut ui = SessionUi::default();
            ui.images.bind_root(root);
            ui
        })
    }

    /// Put what the open project's sessions keep across a switch into `workspace`: the
    /// selected session, unsent drafts with their attachments, and transcript scroll.
    pub fn park_sessions_into(&self, workspace: &mut crate::workspace::ParkedWorkspace) {
        use crate::workspace::{ParkedDraft, ParkedQueued, ParkedScroll};

        if let Some(pending) = &self.restoring {
            workspace.selected = pending.selected;
            workspace.drafts.clone_from(&pending.drafts);
            workspace.transcript_scroll.clone_from(&pending.scroll);
            return;
        }
        workspace.selected = self.selected;
        let root = self.project.as_ref().map(|project| project.root.as_path());
        let absolute = |paths: &[PathBuf]| -> Vec<PathBuf> {
            paths
                .iter()
                .map(|path| match root {
                    Some(root) if path.is_relative() => root.join(path),
                    _ => path.clone(),
                })
                .collect()
        };
        for row in &self.sessions {
            let id = row.session.id;
            if self.is_guest(id) {
                continue;
            }
            let Some(ui) = self.session_ui.get(&id) else {
                continue;
            };
            // A draft whose Send is with the daemon is on its way into the transcript; parking
            // it as well would bring it back as a second copy to send.
            let draft_text = if ui.sending { "" } else { ui.draft.as_str() };
            let draft_files = if ui.sending {
                Vec::new()
            } else {
                absolute(&ui.attachments)
            };
            let queued: Vec<ParkedQueued> = ui
                .queue
                .messages()
                .iter()
                .map(|message| ParkedQueued {
                    prompt: message.prompt.clone(),
                    attachments: absolute(&message.attachments),
                })
                .collect();
            if !draft_text.is_empty() || !draft_files.is_empty() || !queued.is_empty() {
                workspace.drafts.insert(
                    id,
                    ParkedDraft {
                        text: draft_text.to_owned(),
                        attachments: draft_files,
                        queued,
                    },
                );
            }
            if ui.transcript_load == TranscriptLoad::Loaded && !ui.list.stick_to_bottom() {
                workspace.transcript_scroll.insert(
                    id,
                    ParkedScroll {
                        offset: ui.list.scroll_offset(),
                        stick_to_bottom: ui.list.stick_to_bottom(),
                    },
                );
            }
        }
    }

    /// Bring back a parked workspace's session part: now when the session list is already
    /// here, otherwise when it arrives.
    pub fn restore_sessions(&mut self, workspace: &crate::workspace::ParkedWorkspace) {
        self.restoring = Some(ParkedSessions {
            selected: workspace.selected,
            drafts: workspace.drafts.clone(),
            scroll: workspace.transcript_scroll.clone(),
        });
        if self.sessions_listed {
            self.apply_restoring();
        }
    }

    fn apply_restoring(&mut self) {
        let Some(parked) = self.restoring.take() else {
            return;
        };
        let known = |state: &Self, id: SessionId| state.sessions.iter().any(|r| r.session.id == id);
        for (session, draft) in parked.drafts {
            if !known(self, session) {
                continue;
            }
            let ui = self.ui_for(session);
            if ui.draft.is_empty() && ui.attachments.is_empty() {
                ui.draft = draft.text;
                ui.attachments = draft.attachments;
            }
            if ui.queue.is_empty() && !draft.queued.is_empty() {
                ui.queue.restore_held(
                    draft
                        .queued
                        .into_iter()
                        .map(|message| QueuedMessage {
                            prompt: message.prompt,
                            attachments: message.attachments,
                            spoken: false,
                        })
                        .collect(),
                );
            }
        }
        for (session, scroll) in parked.scroll {
            if known(self, session) {
                let list = &mut self.ui_for(session).list;
                list.set_scroll_offset(scroll.offset);
                list.set_stick_to_bottom(scroll.stick_to_bottom);
            }
        }
        if let Some(selected) = parked.selected
            && known(self, selected)
        {
            self.selected = Some(selected);
        }
    }

    /// Remember which session a start-turn command belongs to and disable its Send button
    /// until the reply. The draft deliberately stays in the composer: it clears when the
    /// turn starts, or stays for editing when the start fails.
    pub fn track_send(&mut self, command: crate::agent::port::PortCommandId, session: SessionId) {
        self.pending_sends.insert(command, session);
        let ui = self.ui_for(session);
        ui.sending = true;
        ui.list.set_stick_to_bottom(true);
    }

    /// Start the build turn that approves a plan. It is tracked like a send, so a failed
    /// start is reported on its own session, but it carries no draft: the composer's text
    /// stays, and the plan keeps waiting until TurnStarted.
    pub fn track_plan_approve(
        &mut self,
        command: crate::agent::port::PortCommandId,
        session: SessionId,
    ) {
        self.pending_sends.insert(command, session);
        self.plan_approves.insert(command);
        self.ui_for(session).list.set_stick_to_bottom(true);
    }

    /// A queued message went out as a start-turn command. Like a plan approval it leaves the
    /// composer's draft alone; a refused start puts the message back at the head of its queue.
    pub fn track_queue_send(
        &mut self,
        command: crate::agent::port::PortCommandId,
        session: SessionId,
        message: QueuedMessage,
    ) {
        self.pending_sends.insert(command, session);
        self.queued_sends.insert(command, message);
        self.ui_for(session).list.set_stick_to_bottom(true);
    }

    pub fn plan_approve_in_flight(&self, session: SessionId) -> bool {
        self.plan_approves
            .iter()
            .any(|command| self.pending_sends.get(command) == Some(&session))
    }

    pub fn track_command(
        &mut self,
        command: crate::agent::port::PortCommandId,
        session: SessionId,
    ) {
        self.command_issuers.insert(command, session);
    }

    pub fn transcript_needs_load(&self, session: SessionId) -> bool {
        self.session_ui
            .get(&session)
            .map(|ui| ui.transcript_load == TranscriptLoad::Unrequested)
            .unwrap_or(true)
    }

    pub fn question_get_wanted(&mut self, session: SessionId) -> bool {
        let Some(ui) = self.session_ui.get_mut(&session) else {
            return false;
        };
        let wanted = ui.transcript_load == TranscriptLoad::Loaded
            && !ui.question_known
            && !ui.question_asked;
        ui.question_asked |= wanted;
        wanted
    }

    pub fn goal_get_wanted(&mut self, session: SessionId) -> bool {
        let Some(ui) = self.session_ui.get_mut(&session) else {
            return false;
        };
        let wanted =
            ui.transcript_load == TranscriptLoad::Loaded && !ui.goal_known && !ui.goal_asked;
        ui.goal_asked |= wanted;
        wanted
    }

    pub fn track_transcript_load(
        &mut self,
        command: crate::agent::port::PortCommandId,
        session: SessionId,
    ) {
        self.pending_transcripts.insert(command, session);
        self.ui_for(session).transcript_load = TranscriptLoad::Loading;
    }

    /// The lessons whose chat rows have fallen behind, to ask the brain about.
    pub fn take_stale_lessons(&mut self) -> Vec<LessonId> {
        let mut ids: Vec<LessonId> = self
            .session_ui
            .values_mut()
            .flat_map(|ui| ui.model.take_stale_lessons())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Whether a note about missing skills has to be checked against the skills again.
    pub fn take_stale_skills(&mut self) -> bool {
        let mut stale = false;
        for ui in self.session_ui.values_mut() {
            stale |= ui.model.take_stale_skills();
        }
        stale
    }

    fn apply_skills(
        &mut self,
        command: crate::agent::port::PortCommandId,
        result: &Result<PortOutcome, String>,
    ) {
        let answer = self.skill_calls.apply(command, result);
        for ui in self.session_ui.values_mut() {
            match &answer {
                Answer::Nothing => return,
                Answer::Stale => ui.model.mark_skills_stale(),
                Answer::Usable(usable) => ui.model.refresh_skills(usable),
                Answer::Refused(why) => ui.model.skills_refused(why),
            }
        }
    }

    /// A call of a chat row went out: its answer, or its failure, belongs to that chat.
    pub fn lesson_call_sent(&mut self, command: crate::agent::port::PortCommandId) {
        self.lesson_sent.insert(command, self.selected);
    }

    /// The Brain page's own calls pass here too; it shows what became of them itself.
    fn apply_brain(
        &mut self,
        command: crate::agent::port::PortCommandId,
        result: &Result<PortOutcome, String>,
    ) {
        let chat = self.lesson_sent.remove(&command);
        let (call, reply) = match result {
            Ok(PortOutcome::Brain { call, reply }) => (call, reply),
            Ok(_) => return,
            Err(message) => {
                if let Some(session) = chat.flatten() {
                    self.ui_for(session).last_error = Some(message.clone());
                }
                return;
            }
        };
        if let (BrainCall::Lessons { ids }, BrainReply::Lessons { lessons }) = (call, reply) {
            for ui in self.session_ui.values_mut() {
                ui.model.refresh_lessons(ids, lessons);
            }
            return;
        }
        let reads = matches!(
            call,
            BrainCall::Page { .. } | BrainCall::Search { .. } | BrainCall::Export { .. }
        );
        for ui in self.session_ui.values_mut() {
            if chat.is_some() {
                ui.model.lesson_answered(call, reply);
            }
            if !reads {
                ui.model.mark_lessons_stale();
            }
        }
    }

    pub fn running_count(&self) -> usize {
        running_count_including_heads(self)
    }

    pub fn stop_all_off(&self, lead: SessionId) -> Option<&'static str> {
        let heads = self
            .heads
            .get(&lead)
            .is_some_and(|model| model.running_count() > 0);
        let turn = self
            .session_ui
            .get(&lead)
            .is_some_and(|ui_state| ui_state.running_turn.is_some());
        (!heads && !turn).then_some("nothing is running")
    }

    pub fn engine(&self, kind: forge_core::engine::EngineKind) -> Option<&EngineInfo> {
        self.engines.iter().find(|info| info.kind == kind)
    }

    pub fn any_engine_installed(&self) -> bool {
        self.engines.iter().any(|info| info.installed)
    }

    pub fn apply(&mut self, event: &PortEvent) {
        match event {
            PortEvent::Connection(connection) => {
                if matches!(connection, PortConnection::Connected { .. }) {
                    // A reconnect reuses the same event seqs, but head and index snapshots are
                    // command responses rather than topic replay; ask once per connection.
                    self.heads_requested.clear();
                    self.index.status_requested = false;
                    self.switcher.reset_requests();
                    self.approvals.reset_connection();
                    for ui in self.session_ui.values_mut() {
                        ui.context.reset_connection();
                    }
                    self.pairs.reset_connection();
                    self.lesson_sent.clear();
                    self.skill_calls = SkillCalls::default();
                    for ui in self.session_ui.values_mut() {
                        ui.model.mark_skills_stale();
                    }
                    self.activity.reset_connection();
                }
                self.connection = connection.clone();
            }
            PortEvent::Command {
                id,
                operation,
                result,
            } => self.apply_command(*id, *operation, result),
            PortEvent::Daemon(event) => self.apply_daemon(event),
            PortEvent::TerminalData { .. } | PortEvent::TerminalDropped { .. } => {}
        }
    }

    fn apply_command(
        &mut self,
        command: crate::agent::port::PortCommandId,
        operation: PortOperation,
        result: &Result<PortOutcome, String>,
    ) {
        self.apply_skills(command, result);
        if operation == PortOperation::Brain {
            self.apply_brain(command, result);
            return;
        }
        self.pairs.on_command(command, result);
        if let Some((session, error)) = self.approvals.allow.apply(command, result) {
            if let Some(error) = error.filter(|_| session.0 != 0) {
                self.ui_for(session).last_error = Some(error);
            }
            return;
        }
        if let Some(done) = self
            .session_ui
            .values_mut()
            .find_map(|ui| ui.context.apply(command, result))
        {
            if let Some(session) = done {
                self.selected = Some(session);
                self.sessions_stale = true;
                self.focus_composer = true;
            }
            return;
        }
        let issuer = self.command_issuers.remove(&command);
        // Transcript loads are session-scoped wherever the user has since navigated. Stored
        // events and the live backlog merge by seq so events cannot fold out of order.
        if operation == PortOperation::LoadTranscript
            && let Some(session) = self.pending_transcripts.remove(&command)
        {
            match result {
                Ok(PortOutcome::TranscriptLoaded {
                    session: loaded,
                    events,
                }) if *loaded == session => {
                    let mut ordered = BTreeMap::new();
                    for event in events {
                        ordered.insert(event.seq.0, event.clone());
                    }
                    let backlog = std::mem::take(&mut self.ui_for(session).transcript_backlog);
                    for (seq, event) in backlog {
                        ordered.insert(seq, event);
                    }
                    self.ui_for(session).transcript_load = TranscriptLoad::Loaded;
                    for event in ordered.values() {
                        self.fold_session_event(session, event);
                    }
                }
                Err(message) => {
                    // Do not retry forever when the store cannot be read: keep the live
                    // events and surface the failure instead.
                    let backlog = std::mem::take(&mut self.ui_for(session).transcript_backlog);
                    self.ui_for(session).transcript_load = TranscriptLoad::Loaded;
                    for event in backlog.values() {
                        self.fold_session_event(session, event);
                    }
                    self.ui_for(session).last_error = Some(message.clone());
                }
                _ => {}
            }
            return;
        }
        // Start-turn outcomes belong to the session that sent them, wherever the user
        // has since navigated. The draft stays until TurnStarted; an error re-enables Send.
        if operation == PortOperation::StartTurn
            && let Some(session) = self.pending_sends.remove(&command)
        {
            // On success the session stays in `sending` until TurnStarted clears the draft;
            // only the error reply ends the wait here.
            let approves_plan = self.plan_approves.remove(&command);
            let queued = self.queued_sends.remove(&command);
            if let Err(message) = result {
                let ui = self.ui_for(session);
                match queued {
                    Some(queued) => ui.queue.send_failed(queued),
                    None if !approves_plan => ui.sending = false,
                    None => {}
                }
                ui.last_error = Some(message.clone());
            }
            return;
        }
        if matches!(
            operation,
            PortOperation::ReadAgentOptions | PortOperation::AddAgent | PortOperation::RemoveAgent
        ) {
            let reading = self.agent_lists.reading.remove(&command);
            match result {
                Ok(PortOutcome::Engines {
                    engines,
                    model_updates,
                }) => {
                    self.engines = engines.clone();
                    self.model_updates = *model_updates;
                    if operation != PortOperation::ReadAgentOptions {
                        self.agent_lists.add_error = None;
                    }
                }
                Err(message) => match reading {
                    Some(agent) => {
                        self.agent_lists.read_errors.insert(agent, message.clone());
                    }
                    None => self.agent_lists.add_error = Some(message.clone()),
                },
                Ok(_) => {}
            }
            return;
        }
        if operation == PortOperation::Heads {
            if let Some((session, message)) = self.head_sends.remove(&command)
                && result.is_err()
            {
                let ui = self.ui_for(session);
                ui.draft = if ui.draft.is_empty() {
                    message
                } else {
                    format!("{message}\n{}", ui.draft)
                };
            }
            if let Ok(PortOutcome::Heads { lead, reply }) = result
                && !matches!(reply, forge_core::hydra::HeadReply::Listed(_))
            {
                // The automatic list read on opening a session says nothing about whether the
                // person's last head action worked, so only a real action clears its error.
                let ui = self.ui_for(*lead);
                if let Some(error) = ui.head_error.take()
                    && ui.last_error.as_ref() == Some(&error)
                {
                    ui.last_error = None;
                }
            }
            match result {
                Ok(PortOutcome::Heads { lead, reply }) => match reply {
                    forge_core::hydra::HeadReply::Listed(view) => {
                        self.heads
                            .entry(*lead)
                            .or_default()
                            .apply_list(view.clone());
                    }
                    forge_core::hydra::HeadReply::Diff(diff) => {
                        let empty = diff.files.is_empty() && diff.patch.trim().is_empty();
                        if let Some(head) = self
                            .heads
                            .get_mut(lead)
                            .and_then(|model| model.head_mut(diff.head))
                        {
                            head.note_diff(empty);
                        }
                        let marks = self.diff_marks.entry(diff.head).or_default().clone();
                        let mut view = DiffViewState::new(diff.clone()).with_marks(marks);
                        if let Some(page) = self
                            .head_pages
                            .get_mut(&diff.head)
                            .filter(|page| page.command == Some(command))
                        {
                            page.command = None;
                            page.take(view);
                            return;
                        }
                        if empty {
                            self.diff_view = None;
                            return;
                        }
                        if let Some(head) =
                            self.heads.get(lead).and_then(|model| model.head(diff.head))
                        {
                            view = view.with_head(head);
                        }
                        self.diff_view = Some(view);
                    }
                    forge_core::hydra::HeadReply::Merged(outcome) => {
                        if let Some(page) = self
                            .head_pages
                            .values_mut()
                            .find(|page| page.merge_command == Some(command))
                        {
                            page.merge_done(outcome);
                        }
                    }
                    forge_core::hydra::HeadReply::Interrupted(row)
                    | forge_core::hydra::HeadReply::Sent(row) => {
                        self.heads.entry(*lead).or_default().apply_event(
                            &forge_core::hydra::HeadEvent::Created { head: row.clone() },
                        );
                    }
                    _ => {}
                },
                Err(message) => {
                    if let Some(page) = self
                        .head_pages
                        .values_mut()
                        .find(|page| page.merge_command == Some(command))
                    {
                        page.merge_refused(message);
                        return;
                    }
                    if let Some(page) = self
                        .head_pages
                        .values_mut()
                        .find(|page| page.command == Some(command))
                    {
                        page.command = None;
                        page.error = Some(message.clone());
                        return;
                    }
                    if let Some(id) = issuer.or(self.selected) {
                        let ui = self.ui_for(id);
                        ui.last_error = Some(message.clone());
                        ui.head_error = Some(message.clone());
                    }
                }
                _ => {}
            }
            return;
        }
        if operation == PortOperation::Approval {
            let reply = match result {
                Ok(PortOutcome::Approval { call, reply }) => Ok((call, reply)),
                Ok(_) => return,
                Err(message) => Err(message.as_str()),
            };
            self.approvals.apply_reply(command, reply);
            return;
        }
        if operation == PortOperation::SessionLinks {
            if let Ok(PortOutcome::SessionLinks { links, .. }) = result {
                self.switcher.apply_links(links);
            }
            return;
        }
        if operation == PortOperation::Index {
            if let Ok(PortOutcome::Index { call, reply }) = result {
                match (&reply.result, call) {
                    (
                        Ok(forge_core::index::IndexReply::View { view })
                        | Ok(forge_core::index::IndexReply::Installed { view }),
                        _,
                    ) => {
                        self.index.apply_view(view);
                        self.index.installing = false;
                        if matches!(
                            reply.result,
                            Ok(forge_core::index::IndexReply::Installed { .. })
                        ) {
                            self.index.install_dialog = None;
                        }
                    }
                    (Ok(forge_core::index::IndexReply::Plan { plan }), _) => {
                        if let Some(dialog) = &mut self.index.install_dialog
                            && dialog.dest.as_ref() == Some(&plan.dest)
                        {
                            dialog.plan = Some(plan.clone());
                        }
                    }
                    (
                        Ok(forge_core::index::IndexReply::Ok),
                        forge_core::index::IndexCall::SetAuto { auto },
                    ) => {
                        self.index.auto = *auto;
                    }
                    (Err(err), _) => {
                        let message = err.to_string();
                        if matches!(call, forge_core::index::IndexCall::Install { .. }) {
                            self.index.installing = false;
                            if let Some(dialog) = &mut self.index.install_dialog {
                                dialog.installing = false;
                                dialog.error = Some(message.clone());
                            }
                        }
                        if let Some(id) = self.selected {
                            self.ui_for(id).last_error = Some(message);
                        }
                    }
                    _ => {}
                }
            }
            if let Err(message) = result {
                self.index.installing = false;
                if let Some(dialog) = &mut self.index.install_dialog {
                    dialog.installing = false;
                    dialog.error = Some(message.clone());
                }
            }
            return;
        }
        if operation == PortOperation::Read {
            return;
        }
        if operation == PortOperation::Repo {
            // The title and status bars show the branch the project is on now, not the one it
            // was on when it opened: a checkout in the IDE or by an agent changes it.
            if let Ok(PortOutcome::Repo {
                request: forge_core::ipc_repo::RepoRequest::Status { project, .. },
                reply,
            }) = result
                && Some(*project) == self.project.as_ref().map(|open| open.id)
                && let Ok(forge_core::ipc_repo::RepoOutcome::Status(status)) = &reply.result
                && status.branch.is_some()
            {
                self.branch.clone_from(&status.branch);
            }
        }
        match (operation, result) {
            (terminal, Err(_)) if terminal.is_terminal() => {}
            (_, Err(message)) => {
                if let Some(id) = issuer.or(self.selected) {
                    self.ui_for(id).last_error = Some(message.clone());
                }
            }
            (PortOperation::Question, Ok(PortOutcome::QuestionDone { session, question })) => {
                let ui = self.ui_for(*session);
                if !ui.question_known {
                    if let Some(question) = question {
                        ui.question =
                            Some(crate::composer::question::QuestionUi::new(question.clone()));
                    }
                    ui.question_known = true;
                }
            }
            (PortOperation::Goal, Ok(PortOutcome::GoalDone { session, goal })) => {
                let ui = self.ui_for(*session);
                if !ui.goal_known {
                    ui.goal.clone_from(goal);
                    ui.goal_known = true;
                }
            }
            (PortOperation::OpenProject, Ok(PortOutcome::ProjectOpened { project, branch })) => {
                self.branch = branch.clone();
                self.projects_requested = false;
                let changed = self.project.as_ref().map(|p| p.id) != Some(project.id);
                crate::composer::images::set_project_root(Some(project.root.clone()));
                self.project = Some(project.clone());
                self.approvals.set_project_name(project.id, &project.name);
                if changed {
                    self.switch_epoch = command.0;
                    self.sessions.clear();
                    self.selected = None;
                    let mut left = std::mem::take(&mut self.session_ui);
                    if let Some(guest) = self.guest.as_ref().map(|row| row.session.id)
                        && let Some(ui) = left.remove(&guest)
                    {
                        self.session_ui.insert(guest, ui);
                    }
                    drop_off_thread(left);
                    self.deleted_sessions.clear();
                    self.rewind_dialog = None;
                    self.goal_dialog = None;
                    self.delete_dialog = None;
                    self.diff_view = None;
                    self.diff_marks.clear();
                    self.head_pages.clear();
                    self.head_tab = None;
                    self.head_reply = None;
                    self.merge_dialog = None;
                    self.sessions_stale = true;
                    self.sessions_listed = false;
                    self.restoring = None;
                }
            }
            (
                PortOperation::ListSessions,
                Ok(PortOutcome::SessionsListed { project, sessions }),
            ) => {
                if self.project.as_ref().map(|p| p.id) == Some(*project) {
                    self.sessions = sessions.clone();
                    self.sessions_listed = true;
                    if self.selected.is_none()
                        || !self
                            .sessions
                            .iter()
                            .any(|row| Some(row.session.id) == self.selected)
                    {
                        self.selected = self
                            .sessions
                            .iter()
                            .reduce(|best, row| {
                                if row.last_active_ms > best.last_active_ms {
                                    row
                                } else {
                                    best
                                }
                            })
                            .map(|row| row.session.id);
                    }
                    self.apply_restoring();
                }
            }
            (PortOperation::ProjectActivity, Ok(PortOutcome::ProjectActivity { rows, names })) => {
                self.activity.apply_snapshot(rows, names)
            }
            (PortOperation::LoadProjectSeen, Ok(PortOutcome::ProjectSeenLoaded { json })) => {
                self.activity.load_seen(json.as_deref());
            }
            (PortOperation::LoadUiState, Ok(PortOutcome::UiStateLoaded { json })) => {
                self.ui_state = Some(json.clone());
            }
            (PortOperation::ListProjects, Ok(PortOutcome::ProjectsListed { projects })) => {
                self.recent_projects = projects.clone();
                for project in projects {
                    self.approvals.set_project_name(project.id, &project.name);
                }
            }
            (
                PortOperation::Engines,
                Ok(PortOutcome::Engines {
                    engines,
                    model_updates,
                }),
            ) => {
                self.engines = engines.clone();
                self.model_updates = *model_updates;
            }
            (PortOperation::LoadLastProject, Ok(PortOutcome::LastProjectLoaded { root })) => {
                // A project the user opened while the kv read was in flight wins.
                if self.project.is_none() {
                    self.pending_open_root = root.clone();
                }
            }
            (PortOperation::CreateSession, Ok(PortOutcome::SessionCreated { session })) => {
                // A reply for a project the window has left (or was asked for before the
                // last switch) must not put a foreign row in this list or take the selection.
                let open = self.project.as_ref().map(|project| project.id);
                if open != Some(session.session.project) || command.0 < self.switch_epoch {
                    return;
                }
                if !self
                    .sessions
                    .iter()
                    .any(|row| row.session.id == session.session.id)
                {
                    self.sessions.push(session.clone());
                }
                self.selected = Some(session.session.id);
                // A session created in this UI process has no hidden earlier history: live
                // events are already the whole transcript and need no baseline load.
                self.ui_for(session.session.id).transcript_load = TranscriptLoad::Loaded;
                self.focus_composer = true;
            }
            (PortOperation::UpdateSession, Ok(PortOutcome::SessionUpdated { session })) => {
                self.replace_row(session.clone());
            }
            (PortOperation::DeleteSession, Ok(PortOutcome::SessionDeleted { session })) => {
                self.sessions.retain(|row| row.session.id != *session);
                self.session_ui.remove(session);
                self.deleted_sessions.insert(*session);
                if self.is_guest(*session) {
                    self.guest = None;
                }
                self.switcher.forget(*session);
                if self.selected == Some(*session) {
                    self.selected = self.sessions.first().map(|row| row.session.id);
                }
            }
            _ => {}
        }
    }

    fn replace_row(&mut self, row: SessionRow) {
        // Replayed or foreign updates must not mutate the sidebar: rows of another project
        // never appear, head sessions stay inside the Heads panel, and a session deleted
        // here stays deleted.
        if self.deleted_sessions.contains(&row.session.id) {
            return;
        }
        if self
            .heads
            .values()
            .flat_map(|model| model.rows())
            .any(|head| head.row.session == row.session.id)
        {
            return;
        }
        if self.is_guest(row.session.id) {
            self.guest = Some(row);
            return;
        }
        if let Some(project) = &self.project
            && row.session.project != project.id
        {
            return;
        }
        if let Some(existing) = self
            .sessions
            .iter_mut()
            .find(|existing| existing.session.id == row.session.id)
        {
            *existing = row;
        } else {
            self.sessions.push(row);
        }
    }

    fn fold_session_event(&mut self, session: SessionId, event: &Event) {
        if event.seq.0 <= self.ui_for(session).transcript_seq {
            return;
        }
        self.ui_for(session).transcript_seq = event.seq.0;
        if let Some(question) = forge_core::question::question_of_event(&event.kind, &event.payload)
        {
            let ui = self.ui_for(session);
            ui.question = Some(crate::composer::question::QuestionUi::new(question));
            ui.question_known = true;
            return;
        }
        if event.kind == forge_core::question::QUESTION_ANSWERED {
            let ui = self.ui_for(session);
            ui.question = None;
            ui.question_known = true;
            return;
        }
        if let Some(goal) = goal_of_event(event) {
            let ui = self.ui_for(session);
            ui.goal = goal;
            ui.goal_known = true;
            return;
        }
        // Track turn lifecycle for the Stop button before the transcript folds the event.
        if event.kind == "turn.started"
            && let Ok(AgentEvent::TurnStarted { turn, .. }) =
                serde_json::from_value::<AgentEvent>(event.payload.clone())
        {
            let ui = self.ui_for(session);
            ui.question = None;
            ui.context.stale();
            ui.running_turn = Some(turn);
            ui.running_since_ms = Some(event.at_ms.max(0) as u64);
            ui.tool_calls = 0;
            if ui.sending {
                // The prompt is in the transcript now; the composer clears what was sent.
                ui.sending = false;
                ui.draft.clear();
                ui.attachments.clear();
            }
            // Approving, or any newer turn, answers the plan that was waiting.
            ui.plan_waiting = None;
            if ui.queue.sees(event.seq.0) {
                ui.queue.on_turn_started(turn);
            }
        }
        let mut ended_turn = None;
        if event.kind == "turn.ended"
            && let Ok(AgentEvent::TurnEnded { turn, end, usage }) =
                serde_json::from_value::<AgentEvent>(event.payload.clone())
        {
            ended_turn = Some(turn);
            let ui = self.ui_for(session);
            ui.context.stale();
            ui.running_turn = None;
            if ui.queue.sees(event.seq.0) {
                ui.queue.on_turn_ended(
                    turn,
                    matches!(
                        end,
                        TurnEnd::Completed {
                            exit_code: None | Some(0)
                        }
                    ),
                );
            }
            ui.running_since_ms = None;
            ui.input_tokens = ui
                .input_tokens
                .saturating_add(usage.input_tokens.unwrap_or(0));
            ui.output_tokens = ui
                .output_tokens
                .saturating_add(usage.output_tokens.unwrap_or(0));
            ui.last_error = match end {
                TurnEnd::Interrupted => Some(INTERRUPTED.to_owned()),
                TurnEnd::TimedOut { .. } => Some(TIMED_OUT.to_owned()),
                TurnEnd::Failed { kind } => Some(failed_line(kind)),
                TurnEnd::Completed {
                    exit_code: Some(code),
                } if code != 0 => Some(format!("Engine exited with code {code}")),
                TurnEnd::Completed { .. } => None,
            };
        }
        if event.kind == "engine.tool_call_started" {
            self.ui_for(session).tool_calls += 1;
        }
        let ui = self.ui_for(session);
        let _ = ui.model.apply(event);
        if let Some(turn) = ended_turn
            && let Some(plan) = ui.model.plan_card_of(turn)
        {
            ui.plan_waiting = Some(plan);
        }
    }

    /// An agent asked the window to show another project. Old requests are not replayed.
    fn fold_project_switch(&mut self, event: &Event) {
        let age = forge_core::now_ms().saturating_sub(event.at_ms);
        if age > REVEAL_MAX_AGE_MS {
            return;
        }
        self.pending_switch = event
            .payload
            .get("project")
            .and_then(serde_json::Value::as_i64)
            .filter(|id| *id >= 1)
            .map(forge_core::ProjectId);
    }

    fn fold_file_change(&mut self, event: &Event) {
        let Some(open) = &self.project else {
            return;
        };
        let project = event
            .payload
            .get("project")
            .and_then(serde_json::Value::as_i64);
        if project != Some(open.id.0) {
            return;
        }
        let text = |field: &str| {
            event
                .payload
                .get(field)
                .and_then(serde_json::Value::as_str)
                .and_then(|raw| forge_core::surface::editor::project_relative(raw).ok())
                .map(|relative| open.root.join(relative))
        };
        let (Some(op), Some(path)) = (
            event.payload.get("op").and_then(serde_json::Value::as_str),
            text("path"),
        ) else {
            return;
        };
        self.pending_file_changes.push(FileChange {
            op: op.to_owned(),
            path,
            to: text("to"),
        });
    }

    fn fold_view_call(&mut self, event: &Event) {
        self.last_view_call = self.last_view_call.max(Some(event.seq.0));
        let age = forge_core::now_ms().saturating_sub(event.at_ms);
        if age > REVEAL_MAX_AGE_MS {
            return;
        }
        if let Ok(call) =
            serde_json::from_value::<forge_core::ipc_view::ViewCall>(event.payload.clone())
        {
            if self.pending_view.len() >= PENDING_VIEW_MAX {
                self.pending_view.remove(0);
            }
            self.pending_view.push(call);
        }
    }

    fn fold_editor_open(&mut self, event: &Event) {
        let Some(open) = &self.project else {
            return;
        };
        let age = forge_core::now_ms().saturating_sub(event.at_ms);
        if age > REVEAL_MAX_AGE_MS {
            return;
        }
        let project = event
            .payload
            .get("project")
            .and_then(serde_json::Value::as_i64);
        if project != Some(open.id.0) {
            return;
        }
        let Some(raw) = event
            .payload
            .get("path")
            .and_then(serde_json::Value::as_str)
        else {
            return;
        };
        let Ok(relative) = forge_core::surface::editor::project_relative(raw) else {
            return;
        };
        let line = event
            .payload
            .get("line")
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n >= 1);
        self.pending_reveal = Some(RevealRequest {
            path: open.root.join(relative),
            line,
        });
    }

    fn apply_daemon(&mut self, event: &Event) {
        self.pairs.on_event(&event.kind);
        // Replay dedup: the resubscribe-after-reconnect overlap and any repeated replay
        // fold every event exactly once.
        if event.seq.0 <= self.last_seq {
            return;
        }
        self.last_seq = event.seq.0;
        if self.approvals.apply_event(event) {
            return;
        }
        if self.activity.apply_event(event) {
            return;
        }
        if event.kind == CHANGED_KIND {
            for ui in self.session_ui.values_mut() {
                ui.model.mark_lessons_stale();
            }
            return;
        }
        let skills_changed = event.kind == forge_core::surface::library::SKILL_CHANGED
            || (event.kind == forge_core::surface::settings::SETTINGS_CHANGED
                && event
                    .payload
                    .get("key")
                    .and_then(|key| key.as_str())
                    .is_some_and(|key| key.starts_with("skills.") || key.starts_with("packs.")));
        if skills_changed {
            for ui in self.session_ui.values_mut() {
                ui.model.mark_skills_stale();
            }
        }
        if event.kind == forge_core::surface::projects::SWITCH_EVENT {
            self.fold_project_switch(event);
            return;
        }
        // Sidebar rows: session.updated arrives on the project topic with the full row.
        if event.kind == "session.updated"
            && let Ok(AgentEvent::SessionUpdated(row)) =
                serde_json::from_value::<AgentEvent>(event.payload.clone())
        {
            self.replace_row(row);
            return;
        }
        if event.kind == "checkpoint.created"
            && let Some(tracked) = event.payload.get("tracked").and_then(|v| v.as_bool())
            && !tracked
        {
            self.no_checkpoints = true;
        }
        if event.kind == forge_core::surface::view::CALL_EVENT_KIND {
            self.fold_view_call(event);
            return;
        }
        if event.kind == forge_core::surface::editor::EVENT_KIND {
            self.fold_editor_open(event);
            return;
        }
        if event.kind == forge_core::surface::editor::FILE_EVENT_KIND {
            self.fold_file_change(event);
            return;
        }
        if event.kind == "index.phase" {
            let project = event
                .payload
                .get("project")
                .and_then(|value| value.get("0"))
                .or_else(|| event.payload.get("project"))
                .and_then(serde_json::Value::as_i64)
                .map(forge_core::ProjectId);
            let phase = event.payload.get("phase").cloned().and_then(|value| {
                serde_json::from_value::<forge_core::index::IndexPhase>(value).ok()
            });
            if let (Some(project), Some(phase)) = (project, phase) {
                self.index.phases.insert(project, phase);
            }
            return;
        }
        if let Some(lead) = topic_heads(&event.topic) {
            if let Ok(head_event) =
                serde_json::from_value::<forge_core::hydra::HeadEvent>(event.payload.clone())
            {
                self.heads.entry(lead).or_default().apply_event(&head_event);
                // Head sessions are implementation details of the pair. They must never
                // become sidebar sessions even though the store emits ordinary rows for them.
                let head_sessions = self
                    .heads
                    .values()
                    .flat_map(|model| model.rows().map(|head| head.row.session))
                    .collect::<std::collections::HashSet<_>>();
                self.sessions
                    .retain(|row| !head_sessions.contains(&row.session.id));
            }
            return;
        }
        let Some(session) = topic_session(&event.topic) else {
            return;
        };
        // Once a project is open, events of sessions it does not contain are foreign or
        // long-deleted: folding them would build transcript state for every session ever.
        // This is decided before anything is parsed, so agents working in another project
        // cost the window nothing per event.
        let known =
            self.is_guest(session) || self.sessions.iter().any(|row| row.session.id == session);
        let head = self.heads.values().any(|model| model.has_session(session));
        if self.project.is_some() && !known && !head {
            return;
        }
        if head
            && event.kind.starts_with("engine.")
            && let Ok(engine_event) =
                serde_json::from_value::<forge_core::engine::EngineEvent>(event.payload.clone())
        {
            for model in self.heads.values_mut() {
                if model.apply_engine_event(session, &engine_event) {
                    break;
                }
            }
        }
        if head && !self.head_transcripts.contains(&session) {
            return;
        }
        match event.kind.as_str() {
            _ if head => {}
            "turn.ended" => self.switcher.note_turn_ended(session, self.selected),
            "turn.notice" | forge_core::surface::handoff::HANDED_OFF_KIND => {
                self.switcher.stale_links(session);
            }
            _ => {}
        }
        // Session events stay in seq order. Until the stored transcript baseline has loaded,
        // buffer live events; otherwise an event after restart could fold before older history.
        if self.ui_for(session).transcript_load == TranscriptLoad::Loaded {
            self.fold_session_event(session, event);
        } else {
            self.ui_for(session)
                .transcript_backlog
                .insert(event.seq.0, event.clone());
        }
    }
}

fn drop_off_thread<T: Send + 'static>(value: T) {
    let _ = std::thread::Builder::new()
        .name("forge-free".into())
        .spawn(move || drop(value));
}

/// Running agents visible to the UI: ordinary running sessions plus running Hydra heads.
/// Head sessions are hidden from the session list, so counting both does not double count them.
pub fn running_count_including_heads(state: &AgentState) -> usize {
    let sessions = state
        .sessions
        .iter()
        .filter(|row| row.status == SessionStatus::Running)
        .count();
    sessions
        + state
            .heads
            .values()
            .map(HeadsModel::running_count)
            .sum::<usize>()
}

pub fn hydra_status_text(lead_running: bool, model: &HeadsModel) -> Option<String> {
    model.rows().next()?;
    fn urgency(phase: forge_core::hydra::HeadPhase) -> u8 {
        use forge_core::hydra::HeadPhase;
        match phase {
            HeadPhase::Escaped | HeadPhase::Failed => 0,
            HeadPhase::Running => 1,
            HeadPhase::Paused => 2,
            HeadPhase::Done => 3,
            HeadPhase::Closed => 4,
        }
    }
    let mut rows = model.rows().collect::<Vec<_>>();
    rows.sort_by_key(|head| (urgency(head.row.phase), head.row.id));
    let mut parts = vec![if lead_running {
        "Lead working".to_owned()
    } else {
        "Lead waiting".to_owned()
    }];
    for head in rows
        .into_iter()
        .filter(|head| {
            !matches!(
                head.row.phase,
                forge_core::hydra::HeadPhase::Paused
                    | forge_core::hydra::HeadPhase::Done
                    | forge_core::hydra::HeadPhase::Closed
            )
        })
        .take(3)
    {
        parts.push(format!(
            "{} {}",
            head_display_name(&head.row),
            role_verb(model, &head.row)
        ));
    }
    Some(parts.join(" · "))
}

/// Split sessions into the sidebar's Active (running or waiting) and Earlier groups.
/// Earlier sorts by `last_active_ms`, newest first.
pub fn split_active_earlier(rows: &[SessionRow]) -> (Vec<SessionRow>, Vec<SessionRow>) {
    let mut active = Vec::new();
    let mut earlier = Vec::new();
    for row in rows {
        if matches!(
            row.status,
            SessionStatus::Running | SessionStatus::PlanWaiting
        ) {
            active.push(row.clone());
        } else {
            earlier.push(row.clone());
        }
    }
    earlier.sort_by_key(|row| std::cmp::Reverse(row.last_active_ms));
    (active, earlier)
}

pub fn filter_sessions(rows: &[SessionRow], query: &str) -> Vec<SessionRow> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return rows.to_vec();
    }
    rows.iter()
        .filter(|row| row.session.title.to_lowercase().contains(&needle))
        .cloned()
        .collect()
}

/// Sidebar relative time: `now` within the minute, minutes within the hour, hours within
/// a day, then days and weeks.
pub fn relative_time(at_ms: u64, now: u64) -> String {
    let elapsed = now.saturating_sub(at_ms);
    let minutes = elapsed / 60_000;
    if minutes < 1 {
        return "now".to_owned();
    }
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours}h");
    }
    let days = hours / 24;
    if days < 7 {
        return format!("{days}d");
    }
    format!("{}w", days / 7)
}

pub fn status_label(row: &SessionRow) -> &'static str {
    match row.status {
        SessionStatus::Running => "running",
        SessionStatus::PlanWaiting => "needs you",
        SessionStatus::Idle => "idle",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusSlot {
    Link(LinkRow),
    PlanWaiting,
    Goal(forge_core::goal::Goal),
    Question(forge_core::question::Question),
    Running {
        seconds: u64,
        tool_calls: usize,
    },
    /// A Hydra pair's lead and head summary; the row owns a Stop all button. The session's
    /// last error leads the line, so a failed head action is not hidden behind the summary.
    Hydra {
        text: String,
        error: Option<String>,
    },
    Error(String),
    /// Queued messages wait because the turn before them failed or was stopped; the line
    /// carries the reason when there is one, and the row owns a Clear button.
    QueueHeld {
        count: usize,
        error: Option<String>,
    },
}

pub fn goal_state_text(goal: &forge_core::goal::Goal) -> String {
    use forge_core::goal::{GOAL_CAP, GoalState};
    match goal.state {
        GoalState::Running if goal.checks == 0 => "running".to_owned(),
        GoalState::Running => format!("running · check {} of {GOAL_CAP}", goal.checks),
        GoalState::Paused => match goal.reason.as_deref() {
            Some(reason) if reason.starts_with("paused") => reason.to_owned(),
            Some(reason) => format!("paused: {reason}"),
            None => "paused".to_owned(),
        },
        GoalState::Met => "met".to_owned(),
    }
}

/// The status-slot sentence about queued messages that are not going out by themselves.
pub fn queue_held_text(count: usize) -> String {
    let which = if count == 1 {
        "1 queued message is waiting".to_owned()
    } else {
        format!("{count} queued messages are waiting")
    };
    format!("{which} · Send sends the next one")
}

/// The status-slot line for a failed turn: the reason the transcript notice gives, plus the
/// next step where there is one.
fn failed_line(kind: forge_core::engine::EngineErrorKind) -> String {
    use forge_core::engine::EngineErrorKind as Kind;
    let reason = crate::transcript::model::error_kind_name(kind);
    match kind {
        Kind::Auth => format!("{TURN_FAILED} · {reason} · sign in to the engine, then send again"),
        Kind::Spawn => format!("{TURN_FAILED} · {reason} · check the engine is installed"),
        _ => format!("{TURN_FAILED} · {reason}"),
    }
}

pub fn goal_of_event(event: &Event) -> Option<Option<forge_core::goal::Goal>> {
    use forge_core::goal::{GOAL_CHECKED, GOAL_CLEARED, GOAL_MET, GOAL_PAUSED, GOAL_SET};
    match event.kind.as_str() {
        GOAL_CLEARED => Some(None),
        GOAL_SET | GOAL_CHECKED | GOAL_MET | GOAL_PAUSED => {
            let goal = event.payload.get("goal")?.clone();
            serde_json::from_value(goal).ok().map(Some)
        }
        _ => None,
    }
}

pub fn status_slot(ui: &SessionUi, now_ms_value: u64) -> Option<StatusSlot> {
    if let Some(question) = &ui.question {
        return Some(StatusSlot::Question(question.question.clone()));
    }
    if ui.plan_waiting.is_some() {
        return Some(StatusSlot::PlanWaiting);
    }
    if let Some(goal) = &ui.goal {
        return Some(StatusSlot::Goal(goal.clone()));
    }
    if let Some(since) = ui.running_since_ms {
        return Some(StatusSlot::Running {
            seconds: now_ms_value.saturating_sub(since) / 1000,
            tool_calls: ui.tool_calls,
        });
    }
    if ui.queue.held() {
        return Some(StatusSlot::QueueHeld {
            count: ui.queue.len(),
            error: ui.last_error.clone(),
        });
    }
    ui.last_error
        .clone()
        .map(StatusSlot::Error)
        .or_else(|| ui.link.map(StatusSlot::Link))
}

pub fn effort_visible(info: Option<&EngineInfo>) -> bool {
    info.map(|info| info.capabilities.effort).unwrap_or(false)
}

/// Effort levels the selected engine is known to accept. Empty means no effort picker.
pub fn effort_levels(info: Option<&EngineInfo>) -> &'static [&'static str] {
    const CLAUDE: &[&str] = &["low", "medium", "high", "xhigh", "max"];
    const CODEX: &[&str] = &["low", "medium", "high", "xhigh"];
    let Some(info) = info.filter(|info| info.capabilities.effort) else {
        return &[];
    };
    match info.kind {
        forge_core::engine::EngineKind::Claude => CLAUDE,
        forge_core::engine::EngineKind::Codex => CODEX,
        _ => &[],
    }
}

pub fn build_start_turn(
    session: SessionId,
    prompt: String,
    settings: &forge_core::agent::SessionSettings,
    attachments: Vec<PathBuf>,
    approves_plan: Option<u32>,
) -> StartTurn {
    build_start_turn_with(
        session,
        prompt,
        settings,
        &crate::agent::pairs::PairBook::default(),
        attachments,
        approves_plan,
    )
}

pub fn build_start_turn_with(
    session: SessionId,
    prompt: String,
    settings: &forge_core::agent::SessionSettings,
    pairs: &crate::agent::pairs::PairBook,
    attachments: Vec<PathBuf>,
    approves_plan: Option<u32>,
) -> StartTurn {
    let spec = pairs.lead_spec(settings);
    let acp = spec.agent.map(|agent| {
        settings
            .acp
            .clone()
            .filter(|acp| acp.agent == agent)
            .unwrap_or_else(|| forge_core::acp::AcpSelection::new(agent))
    });
    StartTurn {
        session,
        prompt,
        mode: settings.mode,
        engine: spec.engine,
        model: spec.model,
        effort: spec.effort,
        attachments,
        approves_plan,
        acp,
    }
}

pub fn context_window_tokens(
    engine: forge_core::engine::EngineKind,
    model: Option<&str>,
) -> Option<u64> {
    use forge_core::engine::EngineKind;
    match engine {
        EngineKind::Claude | EngineKind::AnthropicApi => match model {
            None => Some(200_000),
            Some(m) if m.contains("opus") || m.contains("sonnet") || m.contains("haiku") => {
                Some(200_000)
            }
            Some(_) => None,
        },
        _ => None,
    }
}
