use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use egui::{CornerRadius, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use forge_core::hydra::HeadId;
use forge_core::ipc_repo::{
    BranchList, DiffSide, FileDiff, HunkRef, RepoAt, RepoError, RepoOutcome, RepoRequest,
    RepoStatus, StageOp, StatusEntry, StatusState,
};
use forge_core::{ProjectId, UnixMs};

use crate::agent::{AgentPort, PortCommandId, PortEvent, PortOperation, PortOutcome};
use crate::artifacts::left::ellipsis;
use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::icons;
use crate::ide::agent_id::fnv_hex;
use crate::ide::diff_tab::{DiffAction, DiffRows, DiffSource, HEAD_READ_ONLY};
use crate::ide::scm::branch_popup::{BranchAction, BranchPopupState, show_branch_popup};
use crate::ide::scm::graph::{GraphAction, GraphHead, GraphModel, LOG_LIMIT, ago};
use crate::ide::scm::tree::{Collapsed, TreeRow, build_rows};
use crate::ide::scm::{group_entries, is_staged};
use crate::kit::{Btn, TextBox};
use crate::settings::kit::{Tone, face, interaction, paint_face};
use crate::theme::{Theme, font_medium, font_regular, font_semibold};
use crate::workspace::ParkedScm;

const POLL_INTERVAL: Duration = Duration::from_secs(4);
const MAX_STAT_REQUESTS: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
enum DiscardTarget {
    File(String),
    Hunk(HunkRef),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RowAction {
    Open { path: String, side: DiffSide },
    ToggleFolder(DiffSide, String),
    StageFile(String),
    UnstageFile(String),
    DiscardFile(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScmScope {
    #[default]
    Checkout,
    Head(HeadId),
}

impl ScmScope {
    fn at(self) -> RepoAt {
        match self {
            ScmScope::Checkout => RepoAt::Checkout,
            ScmScope::Head(head) => RepoAt::Head(head),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScmHead {
    pub id: HeadId,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScmAction {
    OpenDiff(DiffSource),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetOp {
    Fetch,
    Pull,
    Push,
}

impl NetOp {
    fn id(self) -> &'static str {
        match self {
            NetOp::Fetch => "git.fetch",
            NetOp::Pull => "git.pull",
            NetOp::Push => "git.push",
        }
    }

    fn action(self) -> &'static str {
        match self {
            NetOp::Fetch => "repo.fetch",
            NetOp::Pull => "repo.pull",
            NetOp::Push => "repo.push",
        }
    }

    fn label(self) -> &'static str {
        match self {
            NetOp::Fetch => "Fetch",
            NetOp::Pull => "Pull",
            NetOp::Push => "Push",
        }
    }

    fn working(self) -> &'static str {
        match self {
            NetOp::Fetch => "Fetching…",
            NetOp::Pull => "Pulling…",
            NetOp::Push => "Pushing…",
        }
    }

    fn of(request: &RepoRequest) -> Option<NetOp> {
        match request {
            RepoRequest::Fetch { .. } => Some(NetOp::Fetch),
            RepoRequest::Pull { .. } => Some(NetOp::Pull),
            RepoRequest::Push { .. } => Some(NetOp::Push),
            _ => None,
        }
    }
}

#[derive(Default)]
struct TreeCache {
    rows: Vec<TreeRow>,
    ys: Vec<f32>,
    height: f32,
    sizes: (f32, f32),
    stale: bool,
}

/// Source-control panel state. Git operations are asynchronous port commands; this panel
/// keeps only the latest domain snapshots and enough request correlation to refresh them.
#[derive(Default)]
pub struct ScmPanel {
    project: Option<ProjectId>,
    status: Option<RepoStatus>,
    head_status: Option<(HeadId, RepoStatus)>,
    status_error: Option<RepoError>,
    branches: Option<BranchList>,
    diffs: HashMap<DiffSource, DiffRows>,
    diff_errors: HashMap<DiffSource, String>,
    requested: HashSet<DiffSource>,
    wanted: Vec<(DiffSource, bool)>,
    open_first_of_head: Option<HeadId>,
    selected: Option<(String, DiffSide)>,
    commit_message: String,
    notice: Option<String>,
    error_notice: bool,
    confirm_discard: Option<DiscardTarget>,
    branch_popup: BranchPopupState,
    pending: HashMap<PortCommandId, RepoRequest>,
    last_refresh: Option<Instant>,
    refresh_requested: bool,
    scroll_y: f32,
    pending_scroll: Option<f32>,
    pending_restore: Option<(ProjectId, ParkedScm)>,
    scope: ScmScope,
    heads: Vec<ScmHead>,
    now_ms: UnixMs,
    net: Option<(NetOp, PortCommandId)>,
    collapsed: Collapsed,
    tree: TreeCache,
    actions: Vec<ScmAction>,
    pub graph: GraphModel,
}

impl ScmPanel {
    /// Attach a project. A project change drops every repository snapshot and starts fresh.
    pub fn sync_project(&mut self, project: Option<ProjectId>, port: &mut dyn AgentPort) {
        if self.project == project {
            return;
        }
        let restore = self
            .pending_restore
            .take()
            .filter(|(id, _)| Some(*id) == project);
        *self = Self::default();
        self.project = project;
        if let Some((_, parked)) = restore {
            self.apply_parked(parked);
        }
        if project.is_some() {
            self.refresh(port);
        }
    }

    pub fn park(&self, project: ProjectId) -> Option<ParkedScm> {
        let parked = if self.project == Some(project) {
            ParkedScm {
                selected: self.selected.clone(),
                commit_message: self.commit_message.clone(),
                scroll: self.scroll_y,
            }
        } else {
            self.pending_restore
                .as_ref()
                .filter(|(id, _)| *id == project)
                .map(|(_, parked)| parked.clone())?
        };
        (!parked.is_empty()).then_some(parked)
    }

    pub fn restore(&mut self, project: ProjectId, parked: ParkedScm) {
        if self.project == Some(project) {
            self.apply_parked(parked);
        } else {
            self.pending_restore = Some((project, parked));
        }
    }

    fn apply_parked(&mut self, parked: ParkedScm) {
        if self.selected.is_none() {
            self.selected = parked.selected;
        }
        if self.commit_message.is_empty() {
            self.commit_message = parked.commit_message;
        }
        if parked.scroll > 0.0 {
            self.pending_scroll = Some(parked.scroll);
        }
        self.refresh_requested = true;
    }

    pub fn view_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.selected.hash(&mut hasher);
        self.commit_message.hash(&mut hasher);
        ((self.scroll_y / 8.0) as i64).hash(&mut hasher);
        hasher.finish()
    }

    pub fn refresh(&mut self, port: &mut dyn AgentPort) {
        let Some(project) = self.project else {
            return;
        };
        self.last_refresh = Some(Instant::now());
        if self.refresh_requested {
            self.requested.clear();
        }
        self.refresh_requested = false;
        let mut scopes = vec![RepoAt::Checkout];
        if let ScmScope::Head(head) = self.scope {
            scopes.push(RepoAt::Head(head));
        }
        for at in scopes {
            let asked = RepoRequest::Status { project, at };
            if !self.pending.values().any(|request| *request == asked) {
                self.send(port, asked);
            }
        }
        if !self
            .pending
            .values()
            .any(|request| matches!(request, RepoRequest::Branches { .. }))
        {
            self.send(port, RepoRequest::Branches { project });
        }
        self.request_log(port);
        self.pump_diffs(port);
    }

    fn request_log(&mut self, port: &mut dyn AgentPort) {
        let Some(project) = self.project else {
            return;
        };
        let wanted = self.graph.wanted && self.graph.error.is_none();
        let pending = self
            .pending
            .values()
            .any(|request| matches!(request, RepoRequest::Log { .. }));
        if wanted && (self.graph.stale || !self.graph.loaded) && !pending {
            self.send(
                port,
                RepoRequest::Log {
                    project,
                    limit: LOG_LIMIT,
                    branch: None,
                },
            );
        }
    }

    pub fn want_diff(&mut self, source: DiffSource, urgent: bool) {
        if self.requested.contains(&source) || self.wanted.iter().any(|(known, _)| *known == source)
        {
            return;
        }
        self.wanted.push((source, urgent));
    }

    pub fn pump_diffs(&mut self, port: &mut dyn AgentPort) {
        let Some(project) = self.project else {
            self.wanted.clear();
            return;
        };
        let mut in_flight = self
            .pending
            .values()
            .filter(|request| matches!(request, RepoRequest::Diff { .. }))
            .count();
        for (source, urgent) in std::mem::take(&mut self.wanted) {
            if self.requested.contains(&source) {
                continue;
            }
            if !urgent && in_flight >= MAX_STAT_REQUESTS {
                continue;
            }
            in_flight += 1;
            self.requested.insert(source.clone());
            self.send(
                port,
                RepoRequest::Diff {
                    project,
                    path: source.path.clone(),
                    side: source.side(),
                    at: source.at,
                },
            );
        }
    }

    pub fn diff_error(&self, source: &DiffSource) -> Option<&str> {
        self.diff_errors.get(source).map(String::as_str)
    }

    pub fn diff_rows(&self, source: &DiffSource) -> Option<&DiffRows> {
        self.diffs.get(source)
    }

    pub fn head_label(&self, head: HeadId) -> Option<String> {
        self.heads
            .iter()
            .find(|known| known.id == head)
            .map(|known| known.label.clone())
    }

    pub fn scope(&self) -> ScmScope {
        self.scope
    }

    pub fn set_scope(&mut self, scope: ScmScope) {
        if self.scope != scope {
            self.scope = scope;
            self.tree.stale = true;
            self.refresh_requested = true;
        }
    }

    pub fn set_context(&mut self, heads: Vec<ScmHead>, now_ms: UnixMs) {
        self.now_ms = now_ms;
        if let ScmScope::Head(head) = self.scope
            && !heads.iter().any(|known| known.id == head)
        {
            self.set_scope(ScmScope::Checkout);
        }
        self.heads = heads;
    }

    pub fn take_actions(&mut self) -> Vec<ScmAction> {
        std::mem::take(&mut self.actions)
    }

    pub fn branch_name(&self) -> Option<&str> {
        self.status
            .as_ref()
            .and_then(|status| status.branch.as_deref())
    }

    pub fn show_head(&mut self, head: HeadId) {
        self.set_scope(ScmScope::Head(head));
        self.refresh_requested = true;
        let known = match &self.head_status {
            Some((id, status)) if *id == head => Some(status.entries.clone()),
            _ => None,
        };
        match known {
            Some(entries) => self.open_first_diff(head, &entries),
            None => self.open_first_of_head = Some(head),
        }
    }

    fn open_first_diff(&mut self, head: HeadId, entries: &[StatusEntry]) {
        let groups = group_entries(entries);
        let first = groups
            .staged
            .first()
            .map(|entry| (entry, true))
            .or_else(|| groups.changes.first().map(|entry| (entry, false)))
            .or_else(|| groups.untracked.first().map(|entry| (entry, false)));
        match first {
            Some((entry, staged)) => self.actions.push(ScmAction::OpenDiff(DiffSource::head(
                head,
                entry.path.clone(),
                staged,
            ))),
            None => self.say(Some(crate::heads::model::NO_CHANGES_NOTE.to_owned())),
        }
    }

    fn shown_status(&self) -> Option<&RepoStatus> {
        match self.scope {
            ScmScope::Checkout => self.status.as_ref(),
            ScmScope::Head(head) => self
                .head_status
                .as_ref()
                .filter(|(known, _)| *known == head)
                .map(|(_, status)| status),
        }
    }

    pub fn request_refresh(&mut self) {
        self.refresh_requested = true;
    }

    /// Apply one drained port event. Turn-end checkpoints make both status and gutter bases stale.
    pub fn apply_port_event(&mut self, event: &PortEvent, port: &mut dyn AgentPort) {
        if let PortEvent::Daemon(event) = event
            && matches!(event.kind.as_str(), "turn.ended" | "checkpoint.created")
        {
            self.request_refresh();
        }
        let PortEvent::Command {
            id,
            operation: PortOperation::Repo,
            result,
        } = event
        else {
            return;
        };
        let known = self.pending.remove(id).is_some();
        match result {
            Ok(PortOutcome::Repo { request, reply }) => {
                if known && self.project == Some(request_project(request)) {
                    self.handle_reply(request.clone(), &reply.result, port);
                }
            }
            Ok(_) => {}
            Err(_) if !known => {}
            Err(message) => {
                if self.net.is_some_and(|(_, net_id)| net_id == *id) {
                    self.net = None;
                }
                self.set_error(format!("Git request failed: {message}"));
            }
        }
    }

    pub fn status(&self) -> Option<&RepoStatus> {
        self.status.as_ref()
    }

    pub fn groups(&self) -> crate::ide::scm::ScmGroups {
        group_entries(
            self.status
                .as_ref()
                .map(|status| status.entries.as_slice())
                .unwrap_or(&[]),
        )
    }

    /// Whether Commit is enabled: at least one staged path and a non-empty message.
    pub fn commit_enabled(&self) -> bool {
        self.scope == ScmScope::Checkout
            && !self.commit_message.trim().is_empty()
            && self
                .status
                .as_ref()
                .is_some_and(|status| status.entries.iter().any(is_staged))
    }

    pub fn commit_blocked_reason(&self) -> Option<&'static str> {
        if matches!(self.scope, ScmScope::Head(_)) {
            Some(HEAD_READ_ONLY)
        } else if !self.commit_enabled() {
            Some("write a message and stage a change first")
        } else {
            None
        }
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn commit_message(&self) -> &str {
        &self.commit_message
    }

    pub fn set_commit_message(&mut self, message: impl Into<String>) {
        self.commit_message = message.into();
    }

    pub fn seed_status_for_test(&mut self, status: RepoStatus) {
        self.status_error = None;
        self.status = Some(status);
        self.tree.stale = true;
    }

    pub fn seed_head_status_for_test(&mut self, head: HeadId, status: RepoStatus) {
        self.head_status = Some((head, status));
        self.tree.stale = true;
    }

    pub fn seed_branches_for_test(&mut self, branches: BranchList) {
        self.branches = Some(branches);
    }

    pub fn seed_diff_for_test(&mut self, diff: FileDiff) {
        self.selected = Some((diff.path.clone(), diff.side));
        self.seed_rows_for_test(RepoAt::Checkout, &diff);
    }

    pub fn seed_rows_for_test(&mut self, at: RepoAt, diff: &FileDiff) {
        let source = DiffSource {
            at,
            path: diff.path.clone(),
            staged: diff.side == DiffSide::Staged,
        };
        self.requested.insert(source.clone());
        self.diffs.insert(source, DiffRows::from_diff(diff));
    }

    pub fn seed_pending_for_test(&mut self, id: PortCommandId, request: RepoRequest) {
        self.pending.insert(id, request);
    }

    pub fn seed_log_for_test(&mut self, log: forge_core::ipc_repo::CommitLog) {
        let branch = self.branch_name().map(str::to_owned);
        let ahead = self.status.as_ref().map_or(0, |status| status.ahead);
        self.graph.apply(log, branch.as_deref(), ahead);
    }

    pub fn net_in_flight(&self) -> Option<NetOp> {
        self.net.map(|(op, _)| op)
    }

    pub fn press_net_for_test(&mut self, op: NetOp, port: &mut dyn AgentPort) {
        self.start_net(op, port);
    }

    pub fn open_branch_popup_for_test(&mut self) {
        self.branch_popup.open = true;
    }

    pub fn request_stage_hunk(&mut self, hunk: HunkRef, port: &mut dyn AgentPort) {
        let Some(project) = self.project else {
            return;
        };
        self.send(
            port,
            RepoRequest::Stage {
                project,
                mutation: StageOp::StageHunk { hunk },
            },
        );
    }

    pub fn begin_discard_file(&mut self, path: impl Into<String>) {
        self.confirm_discard = Some(DiscardTarget::File(path.into()));
    }

    pub fn discard_confirmation_pending(&self) -> bool {
        self.confirm_discard.is_some()
    }

    pub fn confirm_discard(&mut self, port: &mut dyn AgentPort) {
        let Some(project) = self.project else {
            self.confirm_discard = None;
            return;
        };
        let Some(target) = self.confirm_discard.clone() else {
            return;
        };
        let mutation = match target {
            DiscardTarget::File(path) => StageOp::DiscardFile { path },
            DiscardTarget::Hunk(hunk) => StageOp::DiscardHunk { hunk },
        };
        self.confirm_discard = None;
        self.send(port, RepoRequest::Stage { project, mutation });
    }

    pub fn load_sample(&mut self) {
        let now = forge_core::now_ms();
        self.project = Some(ProjectId(1));
        self.now_ms = now;
        self.seed_branches_for_test(BranchList {
            current: Some("main".to_owned()),
            branches: vec!["main".to_owned(), "blog-pagination".to_owned()],
        });
        let entry = |path: &str, index, worktree| StatusEntry {
            path: path.to_owned(),
            index,
            worktree,
            orig_path: None,
        };
        self.seed_status_for_test(RepoStatus {
            branch: Some("main".to_owned()),
            head: Some("a41c9e2d0123456789abcdef0123456789abcdef".to_owned()),
            ahead: 1,
            behind: 0,
            fetched_ms: Some(now - 2 * 60_000),
            has_remote: true,
            entries: vec![
                entry(
                    "src/lib/posts.ts",
                    StatusState::Modified,
                    StatusState::Unmodified,
                ),
                entry(
                    "src/app/blog/page.tsx",
                    StatusState::Unmodified,
                    StatusState::Modified,
                ),
                entry(
                    "tests/pager.test.ts",
                    StatusState::Unmodified,
                    StatusState::Added,
                ),
            ],
        });
        let posts = sample_file_diff(
            "src/lib/posts.ts",
            DiffSide::Staged,
            &[
                (
                    "@@ -8,7 +8,11 @@",
                    &[
                        " import { byDate } from './sort'",
                        "-export function getPosts() {",
                        "-  return posts.sort(byDate)",
                        "+export function getPosts(page = 1) {",
                        "+  const clamped = Math.max(1, page)",
                        "+  const start = (clamped - 1) * 10",
                        "+  return posts.sort(byDate).slice(start, start + 10)",
                        " }",
                    ],
                ),
                (
                    "@@ -30,4 +34,31 @@",
                    &[
                        " export function countPosts() {",
                        "-  return posts.length",
                        "-  // legacy count",
                        "+  return Math.ceil(posts.length / PAGE_SIZE)",
                        " }",
                    ],
                ),
            ],
            26,
        );
        self.seed_rows_for_test(RepoAt::Checkout, &posts);
        let page = sample_file_diff(
            "src/app/blog/page.tsx",
            DiffSide::Unstaged,
            &[(
                "@@ -10,7 +10,8 @@",
                &[
                    "       {posts.map(p => <PostCard key={p.slug} post={p} />)}",
                    "-      <Pager page={page} total={total} />",
                    "-      <Footer />",
                    "+      {/* hidden when there is a single page */}",
                    "+      {total > 1 && <Pager page={page} total={total} />}",
                    "     </main>",
                ],
            )],
            5,
        );
        self.seed_rows_for_test(RepoAt::Checkout, &page);
        let pager = sample_file_diff(
            "tests/pager.test.ts",
            DiffSide::Unstaged,
            &[(
                "@@ -0,0 +1,12 @@",
                &["+import { clamp } from '../src/ui/Pager'"],
            )],
            11,
        );
        self.seed_rows_for_test(RepoAt::Checkout, &pager);
        self.selected = Some(("src/lib/posts.ts".to_owned(), DiffSide::Staged));
        let sample_log =
            |oid: &str, parents: &[&str], refs: &[&str], subject: &str, minutes: i64| {
                forge_core::ipc_repo::LogEntry {
                    oid: oid.to_owned(),
                    parents: parents.iter().map(|parent| (*parent).to_owned()).collect(),
                    author: "you".to_owned(),
                    when_ms: now - minutes * 60_000,
                    subject: subject.to_owned(),
                    refs: refs.iter().map(|name| (*name).to_owned()).collect(),
                }
            };
        let log = forge_core::ipc_repo::CommitLog {
            entries: vec![
                sample_log(
                    "a41c9e20000000000000000000000000000000aa",
                    &["19d4e770000000000000000000000000000000aa"],
                    &["HEAD", "main"],
                    "Add clamp_page helper",
                    2,
                ),
                sample_log(
                    "7be2d100000000000000000000000000000000aa",
                    &["19d4e770000000000000000000000000000000aa"],
                    &["forge/head/1-h1-worker"],
                    "Paged getPosts with offset and limit",
                    4,
                ),
                sample_log(
                    "c03f5aa0000000000000000000000000000000aa",
                    &["19d4e770000000000000000000000000000000aa"],
                    &["forge/head/1-h2-tester"],
                    "Pager component and tests",
                    6,
                ),
                sample_log(
                    "19d4e770000000000000000000000000000000aa",
                    &["5a0c3b10000000000000000000000000000000aa"],
                    &["origin/main"],
                    "Blog list reads posts from the store",
                    1440,
                ),
                sample_log(
                    "5a0c3b10000000000000000000000000000000aa",
                    &[],
                    &[],
                    "Footer links open in the same tab",
                    2880,
                ),
            ],
            truncated: false,
        };
        self.graph.set_heads(vec![
            GraphHead {
                id: HeadId(1),
                branch: "forge/head/1-h1-worker".to_owned(),
                label: "Head 1".to_owned(),
            },
            GraphHead {
                id: HeadId(2),
                branch: "forge/head/1-h2-tester".to_owned(),
                label: "Head 2".to_owned(),
            },
        ]);
        self.graph.apply(log, Some("main"), 1);
    }

    pub fn poll(&mut self, port: &mut dyn AgentPort) {
        let poll_due = self
            .last_refresh
            .is_none_or(|instant| instant.elapsed() >= POLL_INTERVAL);
        if self.project.is_some() && (poll_due || self.refresh_requested) {
            self.refresh(port);
        }
        self.request_log(port);
        self.pump_diffs(port);
    }

    pub fn show_graph(&mut self, ui: &mut Ui, theme: &Theme) -> Option<GraphAction> {
        let empty = if self.project.is_none() {
            "Open a project to see its history"
        } else if matches!(self.status_error, Some(RepoError::NotARepo)) {
            "This folder isn't a git repository."
        } else if self.graph.loaded {
            "No commits yet"
        } else {
            "Loading history…"
        };
        self.now_ms = forge_core::now_ms();
        self.graph.show(ui, theme, self.now_ms, empty)
    }

    pub fn show(&mut self, ui: &mut Ui, theme: &Theme, mut port: Option<&mut dyn AgentPort>) {
        if let Some(port) = port.as_deref_mut() {
            self.poll(port);
        }
        ui.add_space(theme.sizes.panel_pad);
        self.show_inner(ui, theme, port);
    }

    fn view(&self) -> StatusView {
        match self.status.as_ref() {
            Some(status) => StatusView {
                loaded: true,
                ahead: status.ahead,
                behind: status.behind,
                fetched_ms: status.fetched_ms,
                has_remote: status.has_remote,
                staged: status
                    .entries
                    .iter()
                    .filter(|entry| is_staged(entry))
                    .count(),
            },
            None => StatusView::default(),
        }
    }

    fn show_inner(&mut self, ui: &mut Ui, theme: &Theme, mut port: Option<&mut dyn AgentPort>) {
        ui.spacing_mut().item_spacing = vec2(theme.space.s6, theme.space.s8);
        let view = self.view();
        self.show_title(ui, theme);
        if self.branch_popup.open {
            let branches = self.branches.clone();
            if let Some(port) = port.as_deref_mut() {
                let actions =
                    show_branch_popup(ui, theme, &mut self.branch_popup, branches.as_ref());
                for action in actions {
                    self.apply_branch_action(action, port);
                }
            } else {
                let _ = show_branch_popup(ui, theme, &mut self.branch_popup, branches.as_ref());
            }
        }
        let pressed = self.show_net_buttons(ui, theme, &view);
        if let (Some(op), Some(port)) = (pressed, port.as_deref_mut()) {
            self.start_net(op, port);
        }
        let line = self.status_line(&view);
        ui.add(
            egui::Label::new(
                RichText::new(line)
                    .font(font_regular(theme.text.small))
                    .color(theme.colors.text_muted),
            )
            .wrap(),
        );
        self.show_picker(ui, theme);
        self.show_commit(ui, theme, &view, port.as_deref_mut());
        self.show_notice(ui, theme);
        self.show_discard_confirm(ui, theme, port.as_deref_mut(), false);
        self.show_tree(ui, theme, port);
    }

    fn show_title(&mut self, ui: &mut Ui, theme: &Theme) {
        let branch = self.branch_label();
        ui.horizontal(|ui| {
            ui.set_height(theme.sizes.small_btn);
            ui.add_space(theme.space.s4);
            ui.label(
                RichText::new("Source control")
                    .font(font_semibold(theme.text.base))
                    .color(theme.colors.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(branch) = branch {
                    let button = branch_button(ui, theme, &branch);
                    AgentControl::button("scm.branch.menu", branch.as_str())
                        .selected(self.branch_popup.open)
                        .attach(ui, &button);
                    if button.clicked() {
                        self.branch_popup.open = !self.branch_popup.open;
                    }
                }
            });
        });
    }

    fn status_line(&self, view: &StatusView) -> String {
        if self.project.is_none() || !view.loaded {
            return String::new();
        }
        if !view.has_remote {
            return "No remote yet. Add one in a terminal with git remote add origin <url>."
                .to_owned();
        }
        let mut parts = Vec::new();
        if view.ahead > 0 {
            parts.push(format!(
                "{} commit{} to push.",
                view.ahead,
                if view.ahead == 1 { "" } else { "s" }
            ));
        }
        if view.behind > 0 {
            parts.push(format!(
                "{} commit{} to pull.",
                view.behind,
                if view.behind == 1 { "" } else { "s" }
            ));
        }
        if view.ahead == 0 && view.behind == 0 {
            parts.push("Up to date.".to_owned());
        }
        parts.push(match view.fetched_ms {
            Some(at) => format!("Fetched {} ago.", ago(forge_core::now_ms(), at))
                .replace("now ago", "just now"),
            None => "Not fetched yet.".to_owned(),
        });
        parts.join(" ")
    }

    fn net_label_in(&self, op: NetOp, view: &StatusView) -> String {
        if self.net.is_some_and(|(active, _)| active == op) {
            return op.working().to_owned();
        }
        match op {
            NetOp::Pull if view.behind > 0 => format!("Pull {}", view.behind),
            NetOp::Push if view.ahead > 0 => format!("Push {}", view.ahead),
            _ => op.label().to_owned(),
        }
    }

    pub fn net_label(&self, op: NetOp) -> String {
        self.net_label_in(op, &self.view())
    }

    pub fn status_line_for_test(&self) -> String {
        self.status_line(&self.view())
    }

    fn show_net_buttons(&self, ui: &mut Ui, theme: &Theme, view: &StatusView) -> Option<NetOp> {
        let gap = theme.space.s6;
        let width = ((ui.available_width() - gap * 2.0) / 3.0).max(0.0);
        let mut pressed = None;
        ui.spacing_mut().item_spacing.x = gap;
        ui.horizontal(|ui| {
            for op in [NetOp::Fetch, NetOp::Pull, NetOp::Push] {
                let label = self.net_label_in(op, view);
                let off = if self.project.is_none() {
                    Some("Open a project first")
                } else if view.loaded && !view.has_remote {
                    Some("This repository has no remote")
                } else if self.net.is_some() {
                    Some("Another Git request is still running")
                } else {
                    None
                };
                let accent = op == NetOp::Push && view.ahead > 0 && off.is_none();
                if net_button(ui, theme, op, &label, width, accent, off).clicked() {
                    pressed = Some(op);
                }
            }
        });
        pressed
    }

    fn start_net(&mut self, op: NetOp, port: &mut dyn AgentPort) {
        let Some(project) = self.project else {
            return;
        };
        if self.net.is_some() {
            return;
        }
        let request = match op {
            NetOp::Fetch => RepoRequest::Fetch { project },
            NetOp::Pull => RepoRequest::Pull { project },
            NetOp::Push => RepoRequest::Push { project },
        };
        self.notice = None;
        let id = self.send(port, request);
        self.net = Some((op, id));
    }

    fn show_picker(&mut self, ui: &mut Ui, theme: &Theme) {
        let c = theme.colors;
        let mut items: Vec<(String, String, ScmScope, f32)> = vec![(
            "checkout".to_owned(),
            "Your checkout".to_owned(),
            ScmScope::Checkout,
            1.7,
        )];
        for head in &self.heads {
            items.push((
                format!("head:{}", head.id.0),
                head.label.clone(),
                ScmScope::Head(head.id),
                1.0,
            ));
        }
        let pad = theme.sizes.seg_pad;
        let height = theme.sizes.seg_item + pad * 2.0;
        let (outer, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        ui.painter()
            .rect_filled(outer, CornerRadius::same(theme.radii.r9), c.bg);
        let inner = outer.shrink(pad);
        let gap = theme.space.s2;
        let weights: f32 = items.iter().map(|item| item.3).sum();
        let room = inner.width() - gap * (items.len() - 1) as f32;
        let font = font_medium(theme.text.small);
        let cell_pad = theme.space.s4 * 2.0;
        let natural = |shown: &[String]| -> Vec<f32> {
            shown
                .iter()
                .map(|text| crate::theme::text_width(ui.painter(), text, font.clone()) + cell_pad)
                .collect()
        };
        let mut shown: Vec<String> = items.iter().map(|item| item.1.clone()).collect();
        let mut naturals = natural(&shown);
        if naturals.iter().sum::<f32>() > room {
            for (index, text) in shown.iter_mut().skip(1).enumerate() {
                *text = format!("H{}", index + 1);
            }
            naturals = natural(&shown);
        }
        let spare = room - naturals.iter().sum::<f32>();
        let widths: Vec<f32> = if spare >= 0.0 {
            items
                .iter()
                .zip(&naturals)
                .map(|(item, natural)| natural + spare * item.3 / weights)
                .collect()
        } else {
            items.iter().map(|item| room * item.3 / weights).collect()
        };
        let mut x = inner.left();
        let mut picked = None;
        for (((key, label, scope, _), width), text) in items.iter().zip(widths).zip(&shown) {
            let cell = Rect::from_min_size(pos2(x, inner.top()), vec2(width, inner.height()));
            x += width + gap;
            let on = self.scope == *scope;
            let response = ui.interact(
                cell,
                ui.scope_id().with(("scm.picker", key)),
                Sense::click(),
            );
            AgentControl::tab(format!("git.picker.{key}"), label.as_str())
                .selected(on)
                .attach(ui, &response);
            if on {
                ui.painter().rect_filled(
                    cell,
                    CornerRadius::same(theme.radii.r6),
                    theme.segment_fill(c.bg),
                );
            } else if response.hovered() {
                ui.painter()
                    .rect_filled(cell, CornerRadius::same(theme.radii.r6), c.hover);
            }
            let ink = if on { c.text } else { c.text_muted };
            let galley = ellipsis(
                ui,
                text,
                font_medium(theme.text.small),
                ink,
                cell.width() - theme.space.s4 * 2.0,
            );
            ui.painter()
                .galley(cell.center() - galley.size() / 2.0, galley, ink);
            if response.clicked() {
                picked = Some(*scope);
            }
        }
        if let Some(scope) = picked {
            self.set_scope(scope);
        }
    }

    fn show_commit(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        view: &StatusView,
        port: Option<&mut dyn AgentPort>,
    ) {
        let read_only = matches!(self.scope, ScmScope::Head(_));
        if read_only {
            ui.label(
                RichText::new(HEAD_READ_ONLY)
                    .font(font_regular(theme.text.small))
                    .color(theme.colors.text_2),
            );
        }
        let mut message = std::mem::take(&mut self.commit_message);
        TextBox::new("scm.message", "Commit message")
            .hint("Commit message")
            .rows(2)
            .off(read_only.then_some(HEAD_READ_ONLY))
            .show(ui, theme, &mut message);
        self.commit_message = message;
        let label = match if read_only { 0 } else { view.staged } {
            0 => "Commit".to_owned(),
            1 => "Commit 1 staged file".to_owned(),
            count => format!("Commit {count} staged files"),
        };
        let off = self.commit_blocked_reason();
        let clicked = Btn::new("scm.commit", &label)
            .primary()
            .action("repo.commit")
            .off(off)
            .width(ui.available_width())
            .clicked(ui, theme);
        if clicked && let Some(port) = port {
            self.commit(port);
        }
    }

    fn show_notice(&mut self, ui: &mut Ui, theme: &Theme) {
        let Some(notice) = self.notice.clone() else {
            return;
        };
        let color = if self.error_notice {
            theme.colors.error
        } else {
            theme.colors.ok
        };
        egui::Frame::new()
            .fill(theme.colors.surface)
            .stroke(Stroke::new(1.0, theme.colors.border))
            .corner_radius(theme.radii.r8)
            .inner_margin(egui::Margin::symmetric(
                theme.space.s10 as i8,
                theme.space.s6 as i8,
            ))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(
                    egui::Label::new(
                        RichText::new(notice)
                            .font(font_regular(theme.text.small))
                            .color(color),
                    )
                    .wrap(),
                );
            });
    }

    fn rebuild_tree(&mut self, theme: &Theme) {
        let sizes = (theme.sizes.tree_row, theme.sizes.tree_folder);
        if !self.tree.stale && self.tree.sizes == sizes {
            return;
        }
        let groups = group_entries(
            self.shown_status()
                .map(|status| status.entries.as_slice())
                .unwrap_or(&[]),
        );
        let rows = build_rows(&groups, &self.collapsed);
        let mut y = 0.0;
        let mut ys = Vec::with_capacity(rows.len());
        for row in &rows {
            ys.push(y);
            y += match row {
                TreeRow::Title { .. } => theme.sizes.tree_folder,
                TreeRow::Folder { .. } => theme.sizes.tree_folder,
                TreeRow::File { .. } => theme.sizes.tree_row,
            };
        }
        self.tree = TreeCache {
            rows,
            ys,
            height: y,
            sizes,
            stale: false,
        };
    }

    fn show_tree(&mut self, ui: &mut Ui, theme: &Theme, mut port: Option<&mut dyn AgentPort>) {
        if self.project.is_none() {
            empty_state(ui, theme, "Open a folder to use source control");
            return;
        }
        if matches!(self.status_error, Some(RepoError::NotARepo)) {
            empty_state(ui, theme, "This folder isn't a git repository.");
            return;
        }
        if matches!(self.status_error, Some(RepoError::IndexLocked)) {
            empty_state(ui, theme, "Git index is locked by another process");
            return;
        }
        if self.shown_status().is_none() {
            empty_state(ui, theme, "Loading repository…");
            return;
        }
        self.rebuild_tree(theme);
        if self.tree.rows.is_empty() {
            empty_state(ui, theme, "No changes");
            return;
        }
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("scm.list")
            .auto_shrink([false, false])
            .max_height((ui.available_height() - theme.sizes.panel_pad).max(0.0));
        if let Some(offset) = self.pending_scroll.take() {
            scroll = scroll.vertical_scroll_offset(offset);
        }
        let mut actions = Vec::new();
        let mut wants = Vec::new();
        let total = self.tree.rows.len();
        let output = scroll.show_viewport(ui, |ui, viewport| {
            agent_list(ui, ui.unique_id(), total, 1, total);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let width = ui.available_width();
            let (canvas, _) = ui.allocate_exact_size(vec2(width, self.tree.height), Sense::hover());
            let first = self
                .tree
                .ys
                .partition_point(|y| *y + theme.sizes.tree_row < viewport.top());
            for index in first..total {
                let y = self.tree.ys[index];
                if y > viewport.bottom() {
                    break;
                }
                let row = &self.tree.rows[index];
                let height = match row {
                    TreeRow::File { .. } => theme.sizes.tree_row,
                    _ => theme.sizes.tree_folder,
                };
                let slot =
                    Rect::from_min_size(pos2(canvas.left(), canvas.top() + y), vec2(width, height));
                let read_only = matches!(self.scope, ScmScope::Head(_));
                paint_tree_row(
                    ui,
                    theme,
                    slot,
                    row,
                    &TreeCtx {
                        at: self.scope.at(),
                        selected: self.selected.as_ref(),
                        diffs: &self.diffs,
                        requested: &self.requested,
                        read_only,
                    },
                    &mut actions,
                    &mut wants,
                );
            }
        });
        scroll_bars(ui, output.id);
        self.scroll_y = output.state.clamped_offset().y;
        for source in wants {
            self.want_diff(source, false);
        }
        for action in actions {
            self.apply_row_action(action, port.as_deref_mut());
        }
        if let Some(port) = port {
            self.pump_diffs(port);
        }
    }

    fn send(&mut self, port: &mut dyn AgentPort, request: RepoRequest) -> PortCommandId {
        let id = port.repo(request.clone());
        self.pending.insert(id, request);
        id
    }

    fn handle_reply(
        &mut self,
        request: RepoRequest,
        result: &Result<RepoOutcome, RepoError>,
        port: &mut dyn AgentPort,
    ) {
        if let Some(op) = NetOp::of(&request)
            && self.net.is_some_and(|(active, _)| active == op)
        {
            self.net = None;
        }
        match result {
            Ok(RepoOutcome::Status(status)) => {
                let at = match &request {
                    RepoRequest::Status { at, .. } => *at,
                    _ => RepoAt::Checkout,
                };
                self.apply_status(at, status);
            }
            Ok(RepoOutcome::Branches(branches)) => self.branches = Some(branches.clone()),
            Ok(RepoOutcome::Diff(diff)) => {
                if let RepoRequest::Diff { at, .. } = &request {
                    let source = DiffSource {
                        at: *at,
                        path: diff.path.clone(),
                        staged: diff.side == DiffSide::Staged,
                    };
                    self.diff_errors.remove(&source);
                    self.diffs.insert(source, DiffRows::from_diff(diff));
                }
            }
            Ok(RepoOutcome::Changed(_)) => {
                self.confirm_discard = None;
                self.notice = None;
                self.requested.clear();
                self.refresh(port);
            }
            Ok(RepoOutcome::Fetched { .. }) => {
                self.say(None);
                self.graph.stale = true;
                self.refresh(port);
            }
            Ok(RepoOutcome::Pulled { changed, .. }) => {
                self.say(Some(if *changed {
                    "Pulled the latest changes.".to_owned()
                } else {
                    "Already up to date.".to_owned()
                }));
                self.graph.stale = true;
                self.refresh(port);
            }
            Ok(RepoOutcome::Pushed { commits }) => {
                self.say(Some(match commits {
                    0 => "Nothing to push.".to_owned(),
                    1 => "Pushed 1 commit.".to_owned(),
                    count => format!("Pushed {count} commits."),
                }));
                self.graph.stale = true;
                self.refresh(port);
            }
            Ok(RepoOutcome::Log(log)) => {
                let (branch, ahead) = self
                    .status
                    .as_ref()
                    .map_or((None, 0), |status| (status.branch.clone(), status.ahead));
                self.graph.apply(log.clone(), branch.as_deref(), ahead);
            }
            Ok(RepoOutcome::Committed { .. }) => {
                self.commit_message.clear();
                self.notice = None;
                self.graph.stale = true;
                self.refresh(port);
            }
            Ok(RepoOutcome::BranchCreated | RepoOutcome::BranchSwitched) => {
                self.branch_popup.create.clear();
                self.branch_popup.open = false;
                self.notice = None;
                self.graph.stale = true;
                self.refresh(port);
            }
            Ok(RepoOutcome::Blob { .. }) => {}
            Err(error) => {
                if let RepoRequest::Status { at, .. } = request {
                    if at == RepoAt::Checkout {
                        self.status_error = Some(error.clone());
                    } else {
                        self.open_first_of_head = None;
                    }
                }
                if matches!(request, RepoRequest::Log { .. }) {
                    self.graph.error = Some(format!("Could not read the history: {error}"));
                    self.graph.stale = false;
                    return;
                }
                if let RepoRequest::Diff { at, path, side, .. } = &request {
                    let source = DiffSource {
                        at: *at,
                        path: path.clone(),
                        staged: *side == DiffSide::Staged,
                    };
                    self.diffs.remove(&source);
                    self.diff_errors
                        .insert(source, repo_error_message(&request, error));
                    return;
                }
                self.set_error(repo_error_message(&request, error));
            }
        }
    }

    fn say(&mut self, notice: Option<String>) {
        self.error_notice = false;
        self.notice = notice;
    }

    fn apply_status(&mut self, at: RepoAt, status: &RepoStatus) {
        match at {
            RepoAt::Checkout => {
                self.status_error = None;
                let changed = self
                    .status
                    .as_ref()
                    .is_none_or(|old| old.entries != status.entries || old.head != status.head);
                if self.status.as_ref().is_none_or(|old| {
                    old.head != status.head
                        || old.ahead != status.ahead
                        || old.branch != status.branch
                }) {
                    self.graph.stale = true;
                }
                self.graph.set_ahead(status.branch.as_deref(), status.ahead);
                self.status = Some(status.clone());
                if changed {
                    self.requested.clear();
                    if self.scope == ScmScope::Checkout {
                        self.tree.stale = true;
                    }
                }
            }
            RepoAt::Head(head) => {
                let changed = self
                    .head_status
                    .as_ref()
                    .is_none_or(|(known, old)| *known != head || old.entries != status.entries);
                self.head_status = Some((head, status.clone()));
                if changed {
                    self.requested
                        .retain(|source| source.at != RepoAt::Head(head));
                    if self.scope == ScmScope::Head(head) {
                        self.tree.stale = true;
                    }
                }
                if self.open_first_of_head == Some(head) {
                    self.open_first_of_head = None;
                    self.open_first_diff(head, &status.entries);
                }
            }
        }
    }

    fn set_error(&mut self, message: String) {
        self.error_notice = true;
        self.notice = Some(message);
    }

    fn branch_label(&self) -> Option<String> {
        if let Some(branch) = self
            .status
            .as_ref()
            .and_then(|status| status.branch.as_ref())
        {
            return Some(branch.clone());
        }
        if let Some(head) = self.status.as_ref().and_then(|status| status.head.as_ref()) {
            return Some(format!("detached {}", &head[..head.len().min(7)]));
        }
        self.status.as_ref().map(|_| "no commits yet".to_owned())
    }

    fn commit(&mut self, port: &mut dyn AgentPort) {
        let Some(project) = self.project else {
            return;
        };
        let message = self.commit_message.trim().to_owned();
        if message.is_empty()
            || self
                .pending
                .values()
                .any(|request| matches!(request, RepoRequest::Commit { .. }))
        {
            return;
        }
        self.send(port, RepoRequest::Commit { project, message });
    }

    pub fn press_commit_for_test(&mut self, port: &mut dyn AgentPort) {
        self.commit(port);
    }

    fn apply_branch_action(&mut self, action: BranchAction, port: &mut dyn AgentPort) {
        let Some(project) = self.project else {
            return;
        };
        match action {
            BranchAction::Switch(name) => {
                self.send(port, RepoRequest::SwitchBranch { project, name });
            }
            BranchAction::Create(name) => {
                self.send(port, RepoRequest::CreateBranch { project, name });
            }
            BranchAction::Close => self.branch_popup.open = false,
        }
    }

    fn apply_row_action(&mut self, action: RowAction, port: Option<&mut dyn AgentPort>) {
        match action {
            RowAction::Open { path, side } => {
                self.selected = Some((path.clone(), side));
                self.actions.push(ScmAction::OpenDiff(DiffSource {
                    at: self.scope.at(),
                    path,
                    staged: side == DiffSide::Staged,
                }));
            }
            RowAction::ToggleFolder(side, dir) => {
                if !self.collapsed.remove(&(side, dir.clone())) {
                    self.collapsed.insert((side, dir));
                }
                self.tree.stale = true;
            }
            RowAction::DiscardFile(path) => self.begin_discard_file(path),
            RowAction::StageFile(path) => {
                self.stage_op(port, StageOp::StageFile { path });
            }
            RowAction::UnstageFile(path) => {
                self.stage_op(port, StageOp::UnstageFile { path });
            }
        }
    }

    fn stage_op(&mut self, port: Option<&mut dyn AgentPort>, mutation: StageOp) {
        let (Some(project), Some(port)) = (self.project, port) else {
            return;
        };
        self.send(port, RepoRequest::Stage { project, mutation });
    }

    pub fn apply_diff_action(&mut self, action: DiffAction, port: &mut dyn AgentPort) {
        let Some(project) = self.project else {
            return;
        };
        match action {
            DiffAction::Stage(hunk) => {
                let _ = self.send(
                    port,
                    RepoRequest::Stage {
                        project,
                        mutation: StageOp::StageHunk { hunk },
                    },
                );
            }
            DiffAction::Unstage(hunk) => {
                let _ = self.send(
                    port,
                    RepoRequest::Stage {
                        project,
                        mutation: StageOp::UnstageHunk { hunk },
                    },
                );
            }
            DiffAction::Discard(hunk) => {
                self.confirm_discard = Some(DiscardTarget::Hunk(hunk));
            }
        }
    }

    pub fn hunk_discard_pending(&self) -> bool {
        matches!(self.confirm_discard, Some(DiscardTarget::Hunk(_)))
    }

    pub fn show_discard_confirm(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        port: Option<&mut dyn AgentPort>,
        hunks: bool,
    ) {
        let Some(target) = self.confirm_discard.clone() else {
            return;
        };
        if matches!(target, DiscardTarget::Hunk(_)) != hunks {
            return;
        }
        let label = match &target {
            DiscardTarget::File(path) => format!("Discard changes in {path}?"),
            DiscardTarget::Hunk(hunk) => format!("Discard this hunk in {}?", hunk.path),
        };
        let mut confirm = false;
        let mut cancel = false;
        egui::Frame::new()
            .fill(theme.colors.surface)
            .stroke(Stroke::new(1.0, theme.colors.border))
            .corner_radius(theme.radii.r8)
            .inner_margin(egui::Margin::same(theme.space.s10 as i8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(label)
                        .font(font_medium(theme.text.dense))
                        .color(theme.colors.text),
                );
                ui.label(
                    RichText::new("Forge keeps a hidden safety snapshot.")
                        .font(font_regular(theme.text.meta))
                        .color(theme.colors.text_muted),
                );
                ui.horizontal(|ui| {
                    confirm = Btn::new("scm.discard.confirm", "Discard")
                        .danger()
                        .small()
                        .action("repo.discard")
                        .protected()
                        .clicked(ui, theme);
                    cancel = Btn::new("scm.discard.cancel", "Cancel")
                        .small()
                        .clicked(ui, theme);
                });
            });
        if confirm {
            if let Some(port) = port {
                self.confirm_discard(port);
            }
        } else if cancel {
            self.confirm_discard = None;
        }
    }
}

fn first_line(message: &str) -> String {
    let line = message
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    let line = line.trim();
    if line.chars().count() > 110 {
        let cut: String = line.chars().take(110).collect();
        format!("{cut}…")
    } else {
        line.to_owned()
    }
}

fn net_refusal(op: NetOp, message: &str) -> String {
    let lower = message.to_lowercase();
    if lower.contains("has no remote") {
        "This repository has no remote. Add one in a terminal with git remote add origin <url>."
            .to_owned()
    } else if lower.contains("no upstream") {
        match op {
            NetOp::Pull => {
                "Nothing to pull yet: this branch has no upstream. Push it once to set one."
                    .to_owned()
            }
            _ => "This branch has no upstream yet. Push sets one.".to_owned(),
        }
    } else if lower.contains("commits this branch lacks") {
        "Push rejected: the remote has newer commits. Pull first, then push again.".to_owned()
    } else if lower.contains("overwrite untracked") {
        "Pull would overwrite untracked files. Move or delete them, then pull again.".to_owned()
    } else if lower.contains("uncommitted changes") {
        "Pull needs a clean working tree. Commit or stash your changes first.".to_owned()
    } else {
        format!("{} failed: {}", op.label(), first_line(message))
    }
}

fn request_project(request: &RepoRequest) -> ProjectId {
    match request {
        RepoRequest::Blob { project, .. }
        | RepoRequest::Status { project, .. }
        | RepoRequest::Diff { project, .. }
        | RepoRequest::Stage { project, .. }
        | RepoRequest::Commit { project, .. }
        | RepoRequest::Branches { project }
        | RepoRequest::CreateBranch { project, .. }
        | RepoRequest::SwitchBranch { project, .. }
        | RepoRequest::Fetch { project }
        | RepoRequest::Pull { project }
        | RepoRequest::Push { project }
        | RepoRequest::Log { project, .. } => *project,
    }
}

pub fn repo_error_message(request: &RepoRequest, error: &RepoError) -> String {
    match error {
        RepoError::BusyProject => "Refused: an agent is running".to_owned(),
        RepoError::IndexLocked => "Git index is locked by another process".to_owned(),
        RepoError::NotARepo => "This folder isn't a git repository.".to_owned(),
        RepoError::Stale => "The diff changed; refresh and retry".to_owned(),
        RepoError::Network(message) => format!(
            "Could not reach the remote ({}). Sign in to git in a terminal, then try again.",
            first_line(message)
        ),
        RepoError::Diverged => "This branch has diverged from its upstream. Pull only fast-forwards, so merge or rebase in a terminal, then push.".to_owned(),
        RepoError::Refused(message) => match (request, NetOp::of(request)) {
            (_, Some(op)) => net_refusal(op, message),
            (RepoRequest::SwitchBranch { .. }, _) => format!("Branch switch refused: {message}"),
            (RepoRequest::Commit { .. }, _) => format!("Commit failed: {message}"),
            _ => format!("Git refused: {message}"),
        },
    }
}

#[derive(Default)]
struct StatusView {
    loaded: bool,
    ahead: u32,
    behind: u32,
    fetched_ms: Option<UnixMs>,
    has_remote: bool,
    staged: usize,
}

struct TreeCtx<'a> {
    at: RepoAt,
    selected: Option<&'a (String, DiffSide)>,
    diffs: &'a HashMap<DiffSource, DiffRows>,
    requested: &'a HashSet<DiffSource>,
    read_only: bool,
}

pub fn sample_diff(path: &str, side: DiffSide, adds: usize) -> FileDiff {
    sample_file_diff(
        path,
        side,
        &[(
            "@@ -10,7 +10,8 @@",
            &[
                " export function page() {",
                "-  return render(posts)",
                "+  return render(clampPage(posts))",
            ],
        )],
        adds,
    )
}

fn sample_file_diff(
    path: &str,
    side: DiffSide,
    hunks: &[(&str, &[&str])],
    extra_adds: usize,
) -> FileDiff {
    let stem = path.rsplit('/').next().unwrap_or(path);
    let count = hunks.len();
    FileDiff {
        path: path.to_owned(),
        side,
        binary: false,
        hunks: hunks
            .iter()
            .enumerate()
            .map(|(index, (header, lines))| {
                let mut all = vec![(*header).to_owned()];
                all.extend(lines.iter().map(|line| format!("{line}\n")));
                if index + 1 == count {
                    for extra in 0..extra_adds {
                        all.push(format!("+  const page{extra} = clampPage(page, {extra})\n"));
                    }
                }
                forge_core::ipc_repo::Hunk {
                    index: index as u32,
                    header: (*header).to_owned(),
                    hash: if index == 0 && stem == "page.tsx" {
                        "sample-hunk".to_owned()
                    } else {
                        format!("sample-{stem}-{index}")
                    },
                    lines: all,
                }
            })
            .collect(),
    }
}

fn empty_state(ui: &mut Ui, theme: &Theme, message: &str) {
    ui.add_space(theme.space.s22);
    ui.vertical_centered(|ui| {
        ui.label(
            RichText::new(message)
                .font(font_regular(theme.text.small))
                .color(theme.colors.text_muted),
        );
    });
}

fn state_mark(entry: &StatusEntry, staged_side: bool) -> (&'static str, StatusState) {
    let state = if staged_side {
        entry.index
    } else {
        entry.worktree
    };
    let letter = match state {
        StatusState::Added | StatusState::Untracked => "A",
        StatusState::Modified => "M",
        StatusState::Deleted => "D",
        StatusState::Renamed => "R",
        StatusState::Copied => "C",
        StatusState::Conflicted => "!",
        StatusState::Unmodified => "·",
    };
    (letter, state)
}

fn net_button(
    ui: &mut Ui,
    theme: &Theme,
    op: NetOp,
    label: &str,
    width: f32,
    accent: bool,
    off: Option<&str>,
) -> egui::Response {
    let c = theme.colors;
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, theme.sizes.button),
        if off.is_some() {
            Sense::hover()
        } else {
            Sense::click()
        },
    );
    let state = off.is_none().then(|| interaction(&response));
    let mut look = face(theme, Tone::Plain, state);
    if accent && off.is_none() {
        look.stroke = c.accent;
    }
    paint_face(ui.painter(), theme, rect, look);
    let ink = look.ink;
    let icon = match op {
        NetOp::Fetch => icons::REFRESH,
        NetOp::Pull => icons::ARROW_DOWN,
        NetOp::Push => icons::ARROW_UP,
    };
    let font = if accent {
        font_medium(theme.text.button)
    } else {
        font_regular(theme.text.button)
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, ink);
    let glyph = theme.sizes.icon_inline - 1.0;
    let gap = theme.space.s6 - 1.0;
    let total = glyph + gap + galley.size().x;
    let left = rect.center().x - total / 2.0;
    icon.paint(
        ui,
        Rect::from_center_size(
            pos2(left + glyph / 2.0, rect.center().y),
            vec2(glyph, glyph),
        ),
        ink,
    );
    ui.painter().galley(
        pos2(left + glyph + gap, rect.center().y - galley.size().y / 2.0),
        galley,
        ink,
    );
    let mut control = AgentControl::button(op.id(), label)
        .action(op.action())
        .protected();
    if let Some(reason) = off {
        control = control.disabled(reason);
    }
    control.attach(ui, &response);
    match off {
        Some(reason) => response.on_hover_text(reason),
        None => response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(crate::approvals::protected_note(Some(op.action()))),
    }
}

fn branch_button(ui: &mut Ui, theme: &Theme, branch: &str) -> egui::Response {
    let c = theme.colors;
    let font = font_regular(theme.text.dense);
    let galley = ui.painter().layout_no_wrap(branch.to_owned(), font, c.text);
    let glyph = theme.sizes.icon_inline - 1.0;
    let chevron = theme.sizes.icon_small;
    let gap = theme.space.s6 - 1.0;
    let width = theme.space.s8 + glyph + gap + galley.size().x + gap + chevron + theme.space.s8;
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, theme.sizes.small_btn), Sense::click());
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r7),
        if response.hovered() {
            c.hover
        } else {
            c.surface
        },
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
    let mut x = rect.left() + theme.space.s8;
    icons::GIT.paint(
        ui,
        Rect::from_center_size(pos2(x + glyph / 2.0, rect.center().y), vec2(glyph, glyph)),
        c.text_2,
    );
    x += glyph + gap;
    ui.painter().galley(
        pos2(x, rect.center().y - galley.size().y / 2.0),
        galley.clone(),
        c.text,
    );
    x += galley.size().x + gap;
    icons::CHEVRON_DOWN.paint(
        ui,
        Rect::from_center_size(
            pos2(x + chevron / 2.0, rect.center().y),
            vec2(chevron, chevron),
        ),
        c.text_muted,
    );
    response
}

#[allow(clippy::too_many_arguments)]
fn paint_tree_row(
    ui: &mut Ui,
    theme: &Theme,
    slot: Rect,
    row: &TreeRow,
    ctx: &TreeCtx<'_>,
    actions: &mut Vec<RowAction>,
    wants: &mut Vec<DiffSource>,
) {
    let c = theme.colors;
    match row {
        TreeRow::Title { text } => {
            ui.painter().text(
                pos2(slot.left() + theme.space.s4, slot.bottom() - theme.space.s4),
                egui::Align2::LEFT_BOTTOM,
                text,
                font_medium(theme.text.meta),
                c.text_muted,
            );
        }
        TreeRow::Folder { dir, open, side } => {
            let hex = fnv_hex(dir.as_bytes());
            let response = ui.interact(
                slot,
                ui.scope_id()
                    .with(("scm.folder", side == &DiffSide::Staged, dir)),
                Sense::click(),
            );
            AgentControl::row(
                format!(
                    "scm.folder{}:{hex}",
                    if *side == DiffSide::Staged {
                        ".staged"
                    } else {
                        ""
                    }
                ),
                dir.as_str(),
            )
            .selected(*open)
            .attach(ui, &response);
            if response.hovered() {
                ui.painter()
                    .rect_filled(slot, CornerRadius::same(theme.radii.r7), c.hover);
            }
            let chevron = theme.sizes.icon_small;
            let icon = if *open {
                icons::CHEVRON_DOWN
            } else {
                icons::CHEVRON_RIGHT
            };
            icon.paint(
                ui,
                Rect::from_center_size(
                    pos2(
                        slot.left() + theme.space.s4 + chevron / 2.0,
                        slot.center().y,
                    ),
                    vec2(chevron, chevron),
                ),
                c.text_muted,
            );
            let left = slot.left() + theme.space.s4 + chevron + theme.space.s6;
            let galley = ellipsis(
                ui,
                dir,
                font_regular(theme.text.dense),
                c.text_muted,
                slot.right() - theme.space.s8 - left,
            );
            ui.painter().galley(
                pos2(left, slot.center().y - galley.size().y / 2.0),
                galley,
                c.text_muted,
            );
            if response.clicked() {
                actions.push(RowAction::ToggleFolder(*side, dir.clone()));
            }
        }
        TreeRow::File {
            entry,
            side,
            indent,
        } => {
            let staged_side = *side == DiffSide::Staged;
            let (letter, state) = state_mark(entry, staged_side);
            let ink = match state {
                StatusState::Added | StatusState::Untracked => c.ok,
                StatusState::Modified | StatusState::Renamed | StatusState::Copied => c.warn,
                StatusState::Deleted | StatusState::Conflicted => c.error,
                StatusState::Unmodified => c.text_muted,
            };
            let hex = fnv_hex(entry.path.as_bytes());
            let file_id = if staged_side {
                format!("scm.file.staged:{hex}")
            } else {
                format!("scm.file:{hex}")
            };
            let selected = ctx
                .selected
                .is_some_and(|(path, chosen)| chosen == side && path == &entry.path);
            let response = ui.interact(
                slot,
                ui.scope_id().with(("scm.file", staged_side, &entry.path)),
                Sense::click(),
            );
            AgentControl::row(file_id, entry.path.as_str())
                .selected(selected)
                .attach(ui, &response);
            let hot = ui.rect_contains_pointer(slot) && ui.is_enabled();
            if selected {
                ui.painter()
                    .rect_filled(slot, CornerRadius::same(theme.radii.r7), c.selected);
            } else if hot {
                ui.painter()
                    .rect_filled(slot, CornerRadius::same(theme.radii.r7), c.hover);
            }
            let source = DiffSource {
                at: ctx.at,
                path: entry.path.clone(),
                staged: staged_side,
            };
            let stats = ctx.diffs.get(&source);
            if !ctx.requested.contains(&source) {
                wants.push(source);
            }
            let mono = egui::FontId::monospace(theme.text.chip);
            let right = slot.right() - theme.space.s8;
            let painter = ui.painter_at(slot);
            let letter_galley = painter.layout_no_wrap(letter.to_owned(), mono.clone(), ink);
            let letter_x = right - letter_galley.size().x;
            painter.galley(
                pos2(letter_x, slot.center().y - letter_galley.size().y / 2.0),
                letter_galley,
                ink,
            );
            let mut x = letter_x - theme.space.s8;
            if let Some(rows) = stats {
                for (text, color) in [
                    (format!("−{}", rows.removed), c.error),
                    (format!("+{}", rows.added), c.ok),
                ] {
                    if text == "−0" {
                        continue;
                    }
                    let galley = painter.layout_no_wrap(text, mono.clone(), color);
                    x -= galley.size().x;
                    painter.galley(
                        pos2(x, slot.center().y - galley.size().y / 2.0),
                        galley,
                        color,
                    );
                    x -= theme.space.s4;
                }
            }
            let name = entry.path.rsplit('/').next().unwrap_or(&entry.path);
            let left = slot.left()
                + if *indent {
                    theme.space.s18 + theme.space.s6
                } else {
                    theme.space.s8
                };
            let ink = if selected { c.text } else { c.text_2 };
            let galley = ellipsis(
                ui,
                name,
                font_regular(theme.text.button),
                ink,
                (x - theme.space.s4 - left).max(0.0),
            );
            painter.galley(
                pos2(left, slot.center().y - galley.size().y / 2.0),
                galley,
                ink,
            );
            if !ctx.read_only {
                let size = theme.sizes.sidebar_action;
                let mut button_x = right - size;
                let hover_ink = |on: bool| if on { c.text } else { c.text_muted };
                let backdrop = Rect::from_min_max(
                    pos2(
                        button_x - theme.space.s4 - size - theme.space.s2,
                        slot.top(),
                    ),
                    slot.right_bottom(),
                );
                if hot {
                    painter.rect_filled(
                        backdrop,
                        CornerRadius::same(theme.radii.r7),
                        if selected { c.selected } else { c.hover },
                    );
                }
                let put = |ui: &mut Ui,
                           rect: Rect,
                           id: String,
                           label: String,
                           action: &'static str,
                           protected: bool,
                           paint: &dyn Fn(&Ui, Rect, egui::Color32)|
                 -> bool {
                    let response = ui.interact(rect, ui.scope_id().with(&id), Sense::click());
                    let mut control = AgentControl::button(id, label).action(action);
                    if protected {
                        control = control.protected();
                    }
                    control.attach(ui, &response);
                    if hot {
                        if response.hovered() {
                            ui.painter().rect_filled(
                                rect,
                                CornerRadius::same(theme.radii.r6),
                                c.hover_strong,
                            );
                        }
                        paint(ui, rect, hover_ink(response.hovered()));
                    }
                    response.clicked()
                };
                if staged_side {
                    let rect = Rect::from_min_size(
                        pos2(button_x, slot.center().y - size / 2.0),
                        vec2(size, size),
                    );
                    if put(
                        ui,
                        rect,
                        format!("scm.unstage:{hex}"),
                        format!("Unstage {}", entry.path),
                        "repo.unstage",
                        false,
                        &|ui, rect, ink| {
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                "−",
                                font_medium(theme.text.small),
                                ink,
                            );
                        },
                    ) {
                        actions.push(RowAction::UnstageFile(entry.path.clone()));
                    }
                } else {
                    let discard = Rect::from_min_size(
                        pos2(button_x, slot.center().y - size / 2.0),
                        vec2(size, size),
                    );
                    if put(
                        ui,
                        discard,
                        format!("scm.discard:{hex}"),
                        format!("Discard changes in {}", entry.path),
                        "repo.discard",
                        true,
                        &|ui, rect, ink| {
                            crate::ide::paint::circular_arrow(
                                ui,
                                Rect::from_center_size(
                                    rect.center(),
                                    vec2(theme.sizes.icon_small, theme.sizes.icon_small),
                                ),
                                ink,
                                false,
                            );
                        },
                    ) {
                        actions.push(RowAction::DiscardFile(entry.path.clone()));
                    }
                    button_x -= size + theme.space.s2;
                    let stage = Rect::from_min_size(
                        pos2(button_x, slot.center().y - size / 2.0),
                        vec2(size, size),
                    );
                    if put(
                        ui,
                        stage,
                        format!("scm.stage:{hex}"),
                        format!("Stage {}", entry.path),
                        "repo.stage",
                        false,
                        &|ui, rect, ink| {
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                "+",
                                font_medium(theme.text.small),
                                ink,
                            );
                        },
                    ) {
                        actions.push(RowAction::StageFile(entry.path.clone()));
                    }
                }
            }
            if response.clicked() {
                actions.push(RowAction::Open {
                    path: entry.path.clone(),
                    side: *side,
                });
            }
        }
    }
}
