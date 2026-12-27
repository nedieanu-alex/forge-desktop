use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use forge_core::agent::{AgentMode, SessionPatch, SessionSettings, StartTurn, TurnId, TurnRow};
use forge_core::engine::{TurnAnswer, TurnEnd};
use forge_core::hydra::{
    Access, Actor, CreateHead, HeadCall, HeadDiff, HeadDiffFile, HeadError, HeadEvent, HeadId,
    HeadPhase, HeadRecord, HeadReply, HeadSlug, HeadSummary, HeadsView, MergeOutcome, MergeRefused,
    NewHead, NewNotice, Notice, NoticeKind, PairError, PairLibraries, PairLibrary, ReportedHead,
    RoleDef, RoleId, WaitHeads, WaitMode, WaitResult, authorize, derive_phase, role,
};
use forge_core::{NewEvent, ProjectId, SessionId, Topic, now_ms};
use forge_git::{AddOutcome, EscapeAudit, MergeResult, Worktrees};
use forge_paths::PathsError;
use forge_paths::project::ProjectDirs;
use forge_store::{Store, StoreError};
use tokio::sync::{Mutex, mpsc, watch};

const DEFAULT_WAIT_S: u32 = 45;
const MAX_WAIT_S: u32 = 240;
const LAST_MESSAGE_CHARS: usize = 4096;
const EVENT_PAGE: usize = 2_000;
const ESCAPED: &str = "files outside the head's folder, or the repository's shared git data, changed while it worked. The head may have done it, or the person working in the project. Only the person can tell: ask them to look at its diff, and if the change was theirs, to close the head, which keeps its branch, and merge that branch with git";

pub type BoxFuture<'a, T> = Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

pub type CheckoutHook = Arc<dyn Fn(PathBuf) -> BoxFuture<'static, ()> + Send + Sync>;

/// Publishes durable head events. Implemented by the daemon's event hub.
pub trait HeadEventSink: Send + Sync {
    fn publish<'a>(&'a self, event: NewEvent) -> BoxFuture<'a, Result<(), StoreError>>;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HeadTurnError {
    #[error("session busy: {0}")]
    Busy(String),
    #[error("engine is not installed or configured")]
    NoEngine,
    #[error("bad input: {0}")]
    BadInput(String),
    #[error("{0}")]
    Other(String),
}

/// One head turn start, with the filesystem placement already decided by `HeadService`.
#[derive(Debug, Clone)]
pub struct HeadTurnLaunch {
    pub start: StartTurn,
    /// The lead checkout / repository root.
    pub project_root: PathBuf,
    pub cwd: PathBuf,
    /// Editing-head slug whose fence and scratch must be used; `None` for a read-only head.
    pub fence_slug: Option<HeadSlug>,
}

/// The daemon-owned turn surface `HeadService` needs. Implementations hide `TurnService`.
pub trait HeadTurns: Send + Sync {
    fn start<'a>(&'a self, launch: HeadTurnLaunch) -> BoxFuture<'a, Result<TurnId, HeadTurnError>>;
    /// Interrupt a running turn. Interrupt is idempotent.
    fn interrupt<'a>(&'a self, turn: TurnId) -> BoxFuture<'a, ()>;
    /// A counter bumped whenever any daemon turn reaches terminal bookkeeping.
    fn ended(&self) -> watch::Receiver<u64>;
    fn lead_running<'a>(&'a self, lead: SessionId) -> BoxFuture<'a, bool>;
    fn lead_turn<'a>(&'a self, lead: SessionId) -> BoxFuture<'a, Option<TurnId>>;
    fn checkout_running<'a>(&'a self, project: ProjectId) -> BoxFuture<'a, bool>;
}

#[derive(Debug, thiserror::Error)]
pub enum HeadServiceError {
    #[error(transparent)]
    Domain(#[from] HeadError),
    /// The call was refused before state changed.
    #[error("{0}")]
    Refused(String),
    /// Merge was refused before anything was written.
    #[error("merge refused: {}", refusal(.0))]
    MergeRefused(MergeRefused),
    #[error("store: {0}")]
    Store(#[from] StoreError),
    #[error("git: {0}")]
    Git(#[from] forge_git::GitError),
    #[error("paths: {0}")]
    Paths(#[from] PathsError),
    #[error("turn: {0}")]
    Turn(#[from] HeadTurnError),
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
}

fn refusal(reason: &MergeRefused) -> String {
    match reason {
        MergeRefused::Conflict { files } => format!(
            "these files have conflicting changes: {}; settle them and merge again",
            files.join(", ")
        ),
        MergeRefused::NotSettled => "the head is still running; wait for it or stop it".to_owned(),
        MergeRefused::Escaped => ESCAPED.to_owned(),
        MergeRefused::TreeBusy => {
            "another turn is changing this project; merge when it ends".to_owned()
        }
        MergeRefused::NoGit => "Git is not available".to_owned(),
        MergeRefused::ReadOnlyHead => "a read-only head has nothing to merge".to_owned(),
    }
}

#[derive(Clone)]
struct LiveHead {
    slug: HeadSlug,
    turn: Option<TurnId>,
    escaped: bool,
    audit: Option<EscapeAudit>,
    phase: HeadPhase,
    now: Option<String>,
    added: u32,
    removed: u32,
    commits: u32,
    files: Vec<String>,
}

impl LiveHead {
    fn new(slug: HeadSlug) -> Self {
        LiveHead {
            slug,
            turn: None,
            escaped: false,
            audit: None,
            phase: HeadPhase::Paused,
            now: None,
            added: 0,
            removed: 0,
            commits: 0,
            files: Vec::new(),
        }
    }
}

struct Inner {
    store: Arc<dyn Store>,
    git: Worktrees,
    turns: Arc<dyn HeadTurns>,
    events: Arc<dyn HeadEventSink>,
    library: Arc<dyn PairLibraries>,
    live: Mutex<HashMap<HeadId, LiveHead>>,
    trees: Mutex<()>,
    reported: Mutex<HashMap<HeadId, Option<TurnId>>>,
    progress: watch::Sender<u64>,
    restart_tx: mpsc::UnboundedSender<(HeadRecord, String)>,
}

#[derive(Clone)]
pub struct HeadService {
    inner: Arc<Inner>,
}

impl HeadService {
    pub fn new(
        store: Arc<dyn Store>,
        git: Worktrees,
        turns: Arc<dyn HeadTurns>,
        events: Arc<dyn HeadEventSink>,
    ) -> Self {
        Self::with_library(
            store,
            git,
            turns,
            events,
            Arc::new(forge_core::hydra::BuiltInLibrary),
        )
    }

    pub fn with_library(
        store: Arc<dyn Store>,
        git: Worktrees,
        turns: Arc<dyn HeadTurns>,
        events: Arc<dyn HeadEventSink>,
        library: Arc<dyn PairLibraries>,
    ) -> Self {
        let (progress, _) = watch::channel(0_u64);
        let (restart_tx, mut restart_rx) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            store,
            git,
            turns,
            events,
            library,
            live: Mutex::new(HashMap::new()),
            trees: Mutex::new(()),
            reported: Mutex::new(HashMap::new()),
            progress,
            restart_tx,
        });
        let service = HeadService {
            inner: Arc::clone(&inner),
        };
        let restarter = service.clone();
        tokio::spawn(async move {
            while let Some((rec, message)) = restart_rx.recv().await {
                if let Err(err) = restarter.start_head_turn(rec, message, false).await {
                    tracing::warn!(%err, "queued head message could not start");
                }
            }
        });
        service
    }

    /// Serve one call. For `Actor::User`, id-less calls need [`HeadService::call_for_user`].
    pub async fn call(&self, actor: Actor, call: HeadCall) -> Result<HeadReply, HeadServiceError> {
        let user_lead = match actor {
            Actor::Lead(lead) => Some(lead),
            Actor::User => None,
        };
        self.call_scoped(actor, user_lead, call).await
    }

    /// Serve one user call scoped to one lead session.
    pub async fn call_for_user(
        &self,
        lead: SessionId,
        call: HeadCall,
    ) -> Result<HeadReply, HeadServiceError> {
        self.call_scoped(Actor::User, Some(lead), call).await
    }

    /// Serve one call with an explicit user scope. The scope is ignored for a lead actor.
    pub async fn call_scoped(
        &self,
        actor: Actor,
        user_lead: Option<SessionId>,
        call: HeadCall,
    ) -> Result<HeadReply, HeadServiceError> {
        authorize(actor, &call)?;
        match call {
            HeadCall::Create(create) => {
                let lead = actor_lead(actor)?;
                self.create(lead, create).await.map(HeadReply::Created)
            }
            HeadCall::Wait(wait) => {
                let lead = actor_lead(actor)?;
                self.wait(lead, wait).await.map(HeadReply::Waited)
            }
            HeadCall::Send { head, message } => {
                let rec = self.visible_head(actor, user_lead, head).await?;
                self.send(rec, message).await.map(HeadReply::Sent)
            }
            HeadCall::List | HeadCall::Team => {
                let lead = match actor {
                    Actor::Lead(lead) => lead,
                    Actor::User => user_lead.ok_or(HeadError::NoSuchHead)?,
                };
                self.list(lead).await.map(HeadReply::Listed)
            }
            HeadCall::Interrupt { head } => {
                let rec = self.visible_head(actor, user_lead, head).await?;
                self.interrupt(rec).await.map(HeadReply::Interrupted)
            }
            HeadCall::Close { head, discard } => {
                let rec = self.visible_head(actor, user_lead, head).await?;
                self.close(rec, discard).await.map(|()| HeadReply::Closed)
            }
            HeadCall::Merge { head } => {
                let rec = self.visible_head(actor, user_lead, head).await?;
                if actor == Actor::User {
                    self.person_may_merge(&rec).await?;
                }
                self.merge(rec).await.map(HeadReply::Merged)
            }
            HeadCall::Diff { head } => {
                let rec = self.visible_head(actor, user_lead, head).await?;
                self.diff(rec).await.map(HeadReply::Diff)
            }
            HeadCall::Open { head } => {
                let rec = self.visible_head(actor, user_lead, head).await?;
                self.open(rec).await.map(|()| HeadReply::Opened)
            }
        }
    }

    async fn create(
        &self,
        lead: SessionId,
        create: CreateHead,
    ) -> Result<forge_core::hydra::HeadRow, HeadServiceError> {
        let lead_row = store_call(&self.inner.store, move |s| s.session_row(lead)).await?;
        let pair_id = lead_row
            .settings
            .pair
            .clone()
            .ok_or_else(|| HeadServiceError::Refused("session has no Hydra pair".to_owned()))?;
        let project = lead_row.session.project;
        let project_root = self.project_root(project).await?;
        let wanted = create.role.clone();
        let lookup_pair = pair_id.clone();
        let (pair, head_role, known) = self
            .look_up(&project_root, move |library| {
                let pair = library.pair(&lookup_pair);
                let known = pair.as_ref().map_or_else(String::new, |pair| {
                    let ids = pair.role_ids();
                    let here = ids.iter().filter(|id| library.role(id).is_some());
                    here.map(RoleId::as_str).collect::<Vec<_>>().join(", ")
                });
                (pair, library.role(&wanted), known)
            })
            .await?;
        let pair = pair.ok_or_else(|| {
            HeadServiceError::Refused(format!("unknown pair recipe {}", pair_id.as_str()))
        })?;
        let head_role = head_role
            .ok_or_else(|| HeadServiceError::Refused(format!("pair has roles: {known}")))?;
        let spec = pair.engine_for(&create.role).map_err(|err| {
            HeadError::Pair(match err {
                PairError::NoSuchRole { role, .. } => PairError::NoSuchRole {
                    role,
                    available: known,
                },
                other @ PairError::NoSuchRecipe(_) => other,
            })
        })?;
        let prepared = self
            .inner
            .git
            .prepare_repository(&project_root)
            .await
            .map_err(|err| {
                HeadServiceError::Refused(format!(
                    "Forge could not prepare a local git repository in {} ({err}). Heads work in git worktrees: install git, or run `git init` and make one commit in the project folder, then try again.",
                    project_root.display()
                ))
            })?;
        let (lead_heads, project_heads) = store_call(&self.inner.store, move |s| {
            let lead_heads = s.heads(lead)?;
            let mut project_heads = Vec::new();
            for session in s.sessions(project)? {
                project_heads.extend(s.heads(session.id)?);
            }
            Ok((lead_heads, project_heads))
        })
        .await?;
        let live_count = lead_heads
            .iter()
            .filter(|head| head.closed_ms.is_none())
            .count();
        if live_count >= usize::from(pair.max_heads) {
            return Err(HeadServiceError::Refused(format!(
                "pair allows {} heads, and a finished or merged head counts until it is closed; subagent_close one you need nothing more from, then create this one",
                pair.max_heads
            )));
        }
        let slug = mint_slug(
            &project_heads,
            create.name.as_deref(),
            head_role.id.as_str(),
        );
        let title = format!("Head {} ({})", slug.as_str(), head_role.label);

        let edit = head_role.access == Access::Edit;
        let mut placement = None;
        let mut added_worktree = None;
        if edit {
            let dirs = ProjectDirs::open(&project_root)?;
            dirs.ensure()?;
            let branch = format!("forge/head/{}-{}", lead.0, slug.as_str());
            let path = dirs.head_worktree(slug.as_str());
            let base = self.inner.git.tip(&project_root).await?;
            self.inner.git.ensure_excluded(&project_root).await?;
            let added = self.inner.git.add(&project_root, &path, &branch).await?;
            if matches!(added, AddOutcome::Added(_)) {
                added_worktree = Some((path, branch.clone()));
            }
            placement = Some((branch, base));
        }

        let head_session = match store_call(&self.inner.store, move |s| {
            s.create_session(project, &title)
        })
        .await
        {
            Ok(session) => session,
            Err(err) => {
                self.rollback_create(&project_root, None, added_worktree)
                    .await;
                return Err(err.into());
            }
        };
        let settings = SessionSettings {
            engine: spec.engine,
            model: spec.model.clone(),
            effort: spec.effort.clone(),
            ask_model: (head_role.access == Access::ReadOnly)
                .then(|| spec.model.clone())
                .flatten(),
            acp: spec.agent.clone().map(forge_core::acp::AcpSelection::new),
            ..SessionSettings::default()
        };
        let settings_session = head_session.id;
        if let Err(err) = store_call(&self.inner.store, move |s| {
            s.update_session(
                settings_session,
                &SessionPatch {
                    settings: Some(settings),
                    ..SessionPatch::default()
                },
            )
        })
        .await
        {
            self.rollback_create(&project_root, Some(head_session.id), added_worktree)
                .await;
            return Err(err.into());
        }

        let slug_for_row = slug.clone();
        let branch = placement.as_ref().map(|(branch, _)| branch.clone());
        let base_oid = placement.as_ref().map(|(_, base)| base.clone());
        let task = Some(forge_core::hydra::task_title(&create.brief)).filter(|t| !t.is_empty());
        let rec = match store_call(&self.inner.store, move |s| {
            s.create_head(&NewHead {
                lead,
                session: head_session.id,
                slug: slug_for_row.clone(),
                role: head_role.id.clone(),
                spec: spec.clone(),
                branch,
                base_oid,
                created_ms: now_ms(),
                task,
            })
        })
        .await
        {
            Ok(rec) => rec,
            Err(err) => {
                self.rollback_create(&project_root, Some(head_session.id), added_worktree)
                    .await;
                return Err(err.into());
            }
        };

        if let Some(prepared) = prepared {
            let text = repository_notice(&prepared);
            if let Err(err) = self.add_notice(&rec, NoticeKind::Setup, text).await {
                tracing::warn!("repository notice not recorded: {err}");
            }
        }

        let start_result = async {
            self.inner
                .live
                .lock()
                .await
                .insert(rec.id, LiveHead::new(rec.slug.clone()));
            let row = self.head_row(&rec).await?;
            self.publish(HeadEvent::Created { head: row }, lead).await?;
            self.start_head_turn(rec.clone(), create.brief, true)
                .await?;
            Ok::<(), HeadServiceError>(())
        }
        .await;
        if let Err(err) = start_result {
            self.inner.live.lock().await.remove(&rec.id);
            self.rollback_create(&project_root, Some(head_session.id), added_worktree)
                .await;
            return Err(err);
        }
        self.head_row(&rec).await
    }

    async fn rollback_create(
        &self,
        project_root: &Path,
        session: Option<SessionId>,
        worktree: Option<(PathBuf, String)>,
    ) {
        if let Some((path, branch)) = worktree
            && let Err(err) = self
                .inner
                .git
                .remove(project_root, &path, &branch, true, None)
                .await
        {
            tracing::warn!(%err, "head worktree rollback failed");
        }
        if let Some(session) = session
            && let Err(err) =
                store_call(&self.inner.store, move |s| s.delete_session(session)).await
        {
            tracing::warn!(%err, "head session rollback failed");
        }
    }

    async fn list(&self, lead: SessionId) -> Result<HeadsView, HeadServiceError> {
        let row = store_call(&self.inner.store, move |s| s.session_row(lead)).await?;
        let pair = match row.settings.pair.clone() {
            Some(id) => {
                let project_root = self.project_root(row.session.project).await?;
                self.look_up(&project_root, move |library| {
                    library.pair(&id).map(|pair| {
                        let defs: Vec<RoleDef> = pair
                            .role_ids()
                            .iter()
                            .filter_map(|role| library.role(role))
                            .collect();
                        let mut view = pair.view_with(&defs);
                        view.roles
                            .retain(|entry| defs.iter().any(|def| def.id == entry.id));
                        view
                    })
                })
                .await?
            }
            None => None,
        };
        let records = store_call(&self.inner.store, move |s| s.heads(lead)).await?;
        let mut heads = Vec::new();
        for rec in records {
            heads.push(self.head_row(&rec).await?);
        }
        Ok(HeadsView { pair, heads })
    }

    async fn send(
        &self,
        rec: HeadRecord,
        message: String,
    ) -> Result<forge_core::hydra::HeadRow, HeadServiceError> {
        if rec.closed_ms.is_some() {
            return Err(HeadServiceError::Refused("head is closed".to_owned()));
        }
        if self.is_escaped(rec.id).await {
            return Err(HeadServiceError::Refused(format!(
                "escaped heads cannot be resumed: {ESCAPED}"
            )));
        }
        let busy = self
            .inner
            .live
            .lock()
            .await
            .get(&rec.id)
            .is_some_and(|live| live.turn.is_some() || live.phase == HeadPhase::Running);
        if busy {
            let combined = match &rec.pending_message {
                Some(existing) => format!("{existing}\n\n{message}"),
                None => message,
            };
            let rec = store_call(&self.inner.store, move |s| {
                s.update_head(
                    rec.id,
                    &forge_core::hydra::HeadPatch {
                        pending_message: Some(Some(combined)),
                        ..Default::default()
                    },
                )
            })
            .await?;
            return self.head_row(&rec).await;
        }
        self.start_head_turn(rec.clone(), message, false).await?;
        self.head_row(&rec).await
    }

    async fn interrupt(
        &self,
        rec: HeadRecord,
    ) -> Result<forge_core::hydra::HeadRow, HeadServiceError> {
        let turn = self
            .inner
            .live
            .lock()
            .await
            .get(&rec.id)
            .and_then(|live| live.turn);
        if let Some(turn) = turn {
            self.inner.turns.interrupt(turn).await;
            self.wait_processed(rec.id, Duration::from_secs(5)).await;
        }
        let rec = store_call(&self.inner.store, move |s| s.head(rec.id)).await?;
        self.head_row(&rec).await
    }

    async fn wait(&self, lead: SessionId, wait: WaitHeads) -> Result<WaitResult, HeadServiceError> {
        let budget = Duration::from_secs(u64::from(
            wait.budget_s.unwrap_or(DEFAULT_WAIT_S).min(MAX_WAIT_S),
        ));
        let started = Instant::now();
        let asked_by = self.inner.turns.lead_turn(lead).await;
        let mut progress = self.inner.progress.subscribe();
        loop {
            let mut records = store_call(&self.inner.store, move |s| s.heads(lead)).await?;
            if let Some(ids) = &wait.ids {
                for id in ids {
                    if records.iter().all(|rec| rec.id != *id) {
                        return Err(HeadError::NoSuchHead.into());
                    }
                }
                let wanted: BTreeSet<_> = ids.iter().copied().collect();
                records.retain(|rec| wanted.contains(&rec.id));
            } else {
                records.retain(|rec| rec.closed_ms.is_none());
            }
            let mut rows = Vec::new();
            for rec in &records {
                rows.push((rec.clone(), self.head_row(rec).await?));
            }
            let mut settled_rows = Vec::new();
            let mut again = Vec::new();
            let mut reported = Vec::new();
            let mut pending = Vec::new();
            for (rec, row) in &rows {
                let session = rec.session;
                let turns = store_call(&self.inner.store, move |s| s.turns(session)).await?;
                let last = turns.last();
                if row.phase == HeadPhase::Running
                    || last.is_some_and(|turn| turn.ended_ms.is_none())
                {
                    pending.push(row.id);
                    continue;
                }
                let turn = last.map(|turn| turn.id);
                let known = self.inner.reported.lock().await.get(&rec.id) == Some(&turn);
                let settled = (rec.clone(), row.clone(), turn);
                if !known {
                    settled_rows.push(settled);
                } else if wait.ids.is_some() {
                    again.push(settled);
                } else {
                    reported.push(ReportedHead {
                        id: rec.id,
                        phase: row.phase,
                    });
                }
            }
            if wait.mode == WaitMode::Any && !pending.is_empty() {
                reported.extend(again.iter().map(|(rec, row, _)| ReportedHead {
                    id: rec.id,
                    phase: row.phase,
                }));
            } else {
                settled_rows.extend(again);
                settled_rows.sort_by_key(|(rec, _, _)| rec.id);
            }
            let done = match wait.mode {
                WaitMode::Any => !settled_rows.is_empty() || pending.is_empty(),
                WaitMode::All => pending.is_empty(),
            };
            let timed_out = !done && started.elapsed() >= budget;
            let mut settled = Vec::new();
            let mut now_known = Vec::new();
            if done || timed_out {
                for (rec, row, turn) in settled_rows {
                    settled.push(HeadSummary {
                        last_message: self.last_message(&rec).await?,
                        files: self.live_files(rec.id).await,
                        row,
                    });
                    now_known.push((rec.id, turn));
                }
            }
            if asked_by.is_some() && self.inner.turns.lead_turn(lead).await != asked_by {
                return Ok(WaitResult {
                    settled: Vec::new(),
                    reported,
                    pending,
                    timed_out: true,
                    notices: Vec::new(),
                });
            }
            if done || timed_out {
                let notices = self.take_notices(lead).await?;
                self.inner.reported.lock().await.extend(now_known);
                return Ok(WaitResult {
                    settled,
                    reported,
                    pending,
                    timed_out,
                    notices,
                });
            }
            let remaining = budget.saturating_sub(started.elapsed());
            let nap = remaining.min(Duration::from_millis(50));
            tokio::select! {
                changed = progress.changed() => {
                    if changed.is_err() {
                        tokio::time::sleep(nap).await;
                    }
                }
                () = tokio::time::sleep(nap) => {}
            }
        }
    }

    async fn person_may_merge(&self, rec: &HeadRecord) -> Result<(), HeadServiceError> {
        if rec.closed_ms.is_some() {
            return Err(HeadServiceError::Refused(
                "merge refused: this head is closed".to_owned(),
            ));
        }
        if self.inner.turns.lead_running(rec.lead).await {
            return Err(HeadServiceError::Refused(
                "merge refused: the lead is working; merge when its turn ends".to_owned(),
            ));
        }
        Ok(())
    }

    async fn merge(&self, rec: HeadRecord) -> Result<MergeOutcome, HeadServiceError> {
        if rec.branch.is_none() {
            return Err(HeadServiceError::MergeRefused(MergeRefused::ReadOnlyHead));
        }
        let row = self.head_row(&rec).await?;
        if row.phase == HeadPhase::Escaped {
            return Err(HeadServiceError::MergeRefused(MergeRefused::Escaped));
        }
        if row.phase == HeadPhase::Running {
            return Err(HeadServiceError::MergeRefused(MergeRefused::NotSettled));
        }
        let project_root = self.lead_project_root(rec.lead).await?;
        if self.tree_busy_outside_team(rec.lead).await? {
            return Err(HeadServiceError::MergeRefused(MergeRefused::TreeBusy));
        }
        let dirs = ProjectDirs::open(&project_root)?;
        let worktree = dirs.head_worktree(rec.slug.as_str());
        let _ = self
            .inner
            .git
            .finalize_commit(
                &worktree,
                &format!("forge: head {} final", rec.slug.as_str()),
            )
            .await?;
        let tip = self.inner.git.tip(&worktree).await?;
        let trees = self.inner.trees.lock().await;
        let watched = self.stop_watching(&project_root).await;
        let result = forge_git::merge_head(
            &self.inner.git,
            &project_root,
            &tip,
            rec.merged_tip.as_deref(),
        )
        .await?;
        if !matches!(result, MergeResult::Merged(_)) {
            self.watch_again(watched).await;
        }
        drop(trees);
        let outcome = match result {
            MergeResult::Merged(applied) => {
                let tip_for_patch = tip.clone();
                let head = rec.id;
                store_call(&self.inner.store, move |s| {
                    s.update_head(
                        head,
                        &forge_core::hydra::HeadPatch {
                            merged_tip: Some(tip_for_patch),
                            ..Default::default()
                        },
                    )
                })
                .await?;
                self.add_notice(
                    &rec,
                    NoticeKind::Merged,
                    format!(
                        "Head {} ({}) was merged into the checkout as uncommitted changes.",
                        rec.id.0,
                        rec.role.as_str()
                    ),
                )
                .await?;
                MergeOutcome::Merged {
                    files: applied.files,
                    added: applied.added,
                    removed: applied.removed,
                }
            }
            MergeResult::AlreadyMerged => MergeOutcome::AlreadyMerged,
            MergeResult::NothingToMerge => MergeOutcome::NothingToMerge,
            MergeResult::Conflict { files } => {
                return Err(HeadServiceError::MergeRefused(MergeRefused::Conflict {
                    files,
                }));
            }
        };
        self.publish(
            HeadEvent::Merged {
                head: rec.id,
                outcome: outcome.clone(),
            },
            rec.lead,
        )
        .await?;
        Ok(outcome)
    }

    async fn close(&self, rec: HeadRecord, discard: bool) -> Result<(), HeadServiceError> {
        if rec.closed_ms.is_some() {
            return Ok(());
        }
        let running = self
            .inner
            .live
            .lock()
            .await
            .get(&rec.id)
            .and_then(|live| live.turn);
        if let Some(turn) = running {
            self.inner.turns.interrupt(turn).await;
            self.wait_processed(rec.id, Duration::from_secs(5)).await;
        }
        let rec = store_call(&self.inner.store, move |s| s.head(rec.id)).await?;
        let trees = self.inner.trees.lock().await;
        if let Some(branch) = &rec.branch {
            let project_root = self.lead_project_root(rec.lead).await?;
            let dirs = ProjectDirs::open(&project_root)?;
            let worktree = dirs.head_worktree(rec.slug.as_str());
            self.stop_watching(&worktree).await;
            if worktree.exists() {
                let _ = self
                    .inner
                    .git
                    .finalize_commit(
                        &worktree,
                        &format!("forge: head {} close", rec.slug.as_str()),
                    )
                    .await?;
            }
            let tip = self.inner.git.tip(&worktree).await.ok();
            let delete_branch =
                discard || (tip.is_some() && tip.as_deref() == rec.merged_tip.as_deref());
            let keep_ref = format!("refs/forge/heads-closed/{}", rec.id.0);
            self.inner
                .git
                .remove(
                    &project_root,
                    &worktree,
                    branch,
                    delete_branch,
                    Some(&keep_ref),
                )
                .await?;
            let scratch = dirs.head_scratch(rec.slug.as_str());
            if scratch.exists() {
                std::fs::remove_dir_all(scratch)?;
            }
        }
        drop(trees);
        let closed_at = now_ms();
        store_call(&self.inner.store, move |s| {
            s.update_head(
                rec.id,
                &forge_core::hydra::HeadPatch {
                    closed_ms: Some(closed_at),
                    ..Default::default()
                },
            )
        })
        .await?;
        {
            let mut live = self.inner.live.lock().await;
            let entry = live
                .entry(rec.id)
                .or_insert_with(|| LiveHead::new(rec.slug.clone()));
            entry.phase = HeadPhase::Closed;
            entry.turn = None;
        }
        self.bump_progress();
        self.publish(HeadEvent::Closed { head: rec.id }, rec.lead)
            .await?;
        self.publish_phase(rec.id, rec.lead, HeadPhase::Closed)
            .await?;
        self.add_notice(
            &rec,
            NoticeKind::Closed,
            format!("Head {} ({}) was closed.", rec.id.0, rec.role.as_str()),
        )
        .await?;
        Ok(())
    }

    async fn diff(&self, rec: HeadRecord) -> Result<HeadDiff, HeadServiceError> {
        let Some(branch) = rec.branch.clone() else {
            return Ok(HeadDiff {
                head: rec.id,
                patch: String::new(),
                files: Vec::new(),
                truncated: false,
            });
        };
        let project_root = self.lead_project_root(rec.lead).await?;
        let dirs = ProjectDirs::open(&project_root)?;
        let worktree = dirs.head_worktree(rec.slug.as_str());
        let keep_ref = format!("refs/forge/heads-closed/{}", rec.id.0);
        let tip = if worktree.join(".git").exists() {
            self.inner.git.tip(&worktree).await?
        } else if self.inner.git.ref_exists(&project_root, &keep_ref).await? {
            keep_ref
        } else if self.inner.git.ref_exists(&project_root, &branch).await? {
            branch
        } else {
            self.inner.git.tip(&worktree).await?
        };
        let merged_tip = if rec.closed_ms.is_some() {
            None
        } else {
            rec.merged_tip.as_deref()
        };
        let Some(base) = self
            .inner
            .git
            .merge_base(&project_root, &tip, merged_tip)
            .await?
        else {
            return Err(forge_git::GitError::NoMergeBase.into());
        };
        let patch = self
            .inner
            .git
            .diff_patch(&project_root, &base, &tip)
            .await?;
        const CAP: usize = 2 * 1024 * 1024;
        let bytes = patch.bytes();
        let truncated = bytes.len() > CAP;
        let shown = if truncated { &bytes[..CAP] } else { bytes };
        let files = self
            .inner
            .git
            .diff_numstat(&project_root, &base, &tip)
            .await?
            .into_iter()
            .map(|(path, added, removed)| HeadDiffFile {
                path,
                added,
                removed,
            })
            .collect();
        Ok(HeadDiff {
            head: rec.id,
            patch: String::from_utf8_lossy(shown).into_owned(),
            files,
            truncated,
        })
    }

    async fn open(&self, rec: HeadRecord) -> Result<(), HeadServiceError> {
        if rec.branch.is_none() {
            return Err(HeadServiceError::Refused(
                "read-only heads have no worktree to open".to_owned(),
            ));
        }
        let project_root = self.lead_project_root(rec.lead).await?;
        let dirs = ProjectDirs::open(&project_root)?;
        let path = dirs.head_worktree(rec.slug.as_str());
        if !path.starts_with(dirs.worktrees()) || !path.exists() {
            return Err(HeadServiceError::Refused(
                "head worktree is missing".to_owned(),
            ));
        }
        forge_paths::os::open_in_file_manager(&path)?;
        Ok(())
    }

    async fn start_head_turn(
        &self,
        rec: HeadRecord,
        message: String,
        first: bool,
    ) -> Result<TurnId, HeadServiceError> {
        let project_root = self.lead_project_root(rec.lead).await?;
        let wanted = rec.role.clone();
        let head_role = self
            .look_up(&project_root, move |library| library.role(&wanted))
            .await?
            .ok_or_else(|| {
                HeadServiceError::Refused(format!("unknown role {}", rec.role.as_str()))
            })?;
        let dirs = ProjectDirs::open(&project_root)?;
        let edit = rec.branch.is_some();
        let cwd = if edit {
            dirs.head_worktree(rec.slug.as_str())
        } else {
            project_root.clone()
        };
        let prompt = if first {
            format!("{}\n\n{}", head_intro(&head_role, &rec.slug, edit), message)
        } else {
            message
        };
        let start = StartTurn {
            session: rec.session,
            prompt,
            mode: head_mode(&head_role, edit),
            engine: rec.spec.engine,
            model: rec.spec.model.clone(),
            effort: rec.spec.effort.clone(),
            attachments: Vec::new(),
            approves_plan: None,
            acp: rec
                .spec
                .agent
                .clone()
                .map(forge_core::acp::AcpSelection::new),
        };
        let trees = self.inner.trees.lock().await;
        let audit = if edit {
            self.stop_watching(&cwd).await;
            Some(self.capture_audit(&rec, &project_root).await?)
        } else {
            None
        };
        let launch = HeadTurnLaunch {
            start,
            project_root,
            cwd,
            fence_slug: edit.then(|| rec.slug.clone()),
        };
        let turn = self.inner.turns.start(launch).await?;
        {
            let mut live = self.inner.live.lock().await;
            let entry = live
                .entry(rec.id)
                .or_insert_with(|| LiveHead::new(rec.slug.clone()));
            entry.slug = rec.slug.clone();
            entry.turn = Some(turn);
            entry.audit = audit;
            entry.phase = HeadPhase::Running;
            entry.now = Some("starting".to_owned());
        }
        drop(trees);
        self.bump_progress();
        let inner = Arc::clone(&self.inner);
        let head = rec.id;
        let session = rec.session;
        tokio::spawn(async move {
            monitor_turn(inner, head, session, turn).await;
        });
        if let Err(err) = self
            .publish_phase(rec.id, rec.lead, HeadPhase::Running)
            .await
        {
            tracing::warn!(%err, "head running phase could not be published");
        }
        Ok(turn)
    }

    pub fn checkout_hook(&self) -> CheckoutHook {
        let inner = Arc::downgrade(&self.inner);
        Arc::new(move |checkout| {
            let inner = inner.clone();
            Box::pin(async move {
                if let Some(inner) = inner.upgrade() {
                    let service = HeadService { inner };
                    let _trees = service.inner.trees.lock().await;
                    service.stop_watching(&checkout).await;
                }
            })
        })
    }

    pub async fn change_checkout<T, E>(
        &self,
        checkout: &Path,
        change: impl Future<Output = Result<T, E>>,
    ) -> Result<T, E> {
        let _trees = self.inner.trees.lock().await;
        let watched = self.stop_watching(checkout).await;
        let changed = change.await;
        if changed.is_err() {
            self.watch_again(watched).await;
        }
        changed
    }

    async fn stop_watching(&self, tree: &Path) -> Vec<(HeadId, EscapeAudit)> {
        let mut live = self.inner.live.lock().await;
        let mut watched = Vec::new();
        for (head, state) in live.iter_mut() {
            if let Some(audit) = state.audit.as_mut() {
                watched.push((*head, audit.clone()));
                audit.forget(tree);
            }
        }
        watched
    }

    async fn watch_again(&self, watched: Vec<(HeadId, EscapeAudit)>) {
        let mut live = self.inner.live.lock().await;
        for (head, before) in watched {
            if let Some(audit) = live.get_mut(&head).and_then(|state| state.audit.as_mut()) {
                *audit = before;
            }
        }
    }

    async fn capture_audit(
        &self,
        rec: &HeadRecord,
        project_root: &Path,
    ) -> Result<EscapeAudit, HeadServiceError> {
        let dirs = ProjectDirs::open(project_root)?;
        let running_slugs: BTreeSet<String> = {
            let live = self.inner.live.lock().await;
            live.values()
                .filter(|head| head.turn.is_some())
                .map(|head| head.slug.as_str().to_owned())
                .collect()
        };
        let mut paths = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dirs.worktrees()) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if entry.path().is_dir()
                    && !name.ends_with(".scratch")
                    && name != rec.slug.as_str()
                    && !running_slugs.contains(&name)
                {
                    paths.push(entry.path());
                }
            }
        }
        let lead = rec.lead;
        let row = store_call(&self.inner.store, move |s| s.session_row(lead)).await?;
        let project = row.session.project;
        if !self.inner.turns.checkout_running(project).await {
            paths.push(project_root.to_path_buf());
        }
        Ok(EscapeAudit::capture(&self.inner.git, project_root, &paths).await?)
    }

    async fn wait_processed(&self, head: HeadId, budget: Duration) {
        let started = Instant::now();
        let mut progress = self.inner.progress.subscribe();
        while started.elapsed() < budget {
            let settled = self
                .inner
                .live
                .lock()
                .await
                .get(&head)
                .is_none_or(|live| live.turn.is_none() && live.phase != HeadPhase::Running);
            if settled {
                return;
            }
            let remaining = budget
                .saturating_sub(started.elapsed())
                .min(Duration::from_millis(50));
            tokio::select! {
                _ = progress.changed() => {}
                () = tokio::time::sleep(remaining) => {}
            }
        }
    }

    async fn head_row(
        &self,
        rec: &HeadRecord,
    ) -> Result<forge_core::hydra::HeadRow, HeadServiceError> {
        let session = rec.session;
        let turns = store_call(&self.inner.store, move |s| s.turns(session)).await?;
        let last = turns.last();
        let live = self.inner.live.lock().await.get(&rec.id).cloned();
        let running = live.as_ref().and_then(|state| state.turn).is_some();
        let escaped =
            live.as_ref().is_some_and(|state| state.escaped) || self.read_escaped(rec.id).await;
        let derived_phase = derive_phase(rec, last, running, escaped);
        let phase = live
            .as_ref()
            .map(|state| state.phase)
            .unwrap_or(derived_phase);
        let merged = if rec.branch.is_some() {
            match self.lead_project_root(rec.lead).await {
                Ok(root) => {
                    let dirs = ProjectDirs::open(&root)?;
                    let path = dirs.head_worktree(rec.slug.as_str());
                    self.inner
                        .git
                        .tip(&path)
                        .await
                        .ok()
                        .is_some_and(|tip| Some(tip) == rec.merged_tip)
                }
                Err(_) => false,
            }
        } else {
            false
        };
        let (now, added, removed, commits, files) = if let Some(state) = live {
            let files = u32::try_from(state.files.len()).unwrap_or(u32::MAX);
            (state.now, state.added, state.removed, state.commits, files)
        } else {
            (None, 0, 0, 0, 0)
        };
        let now = if running {
            now.or(Some("thinking".to_owned()))
        } else {
            now
        };
        Ok(forge_core::hydra::HeadRow {
            id: rec.id,
            lead: rec.lead,
            session: rec.session,
            slug: rec.slug.clone(),
            role: rec.role.clone(),
            spec: rec.spec.clone(),
            branch: rec.branch.clone(),
            phase,
            now,
            added,
            removed,
            commits,
            merged,
            task: rec.task.clone(),
            created_ms: rec.created_ms,
            files,
        })
    }

    async fn visible_head(
        &self,
        actor: Actor,
        user_lead: Option<SessionId>,
        head: HeadId,
    ) -> Result<HeadRecord, HeadServiceError> {
        let rec = store_call(&self.inner.store, move |s| s.head(head))
            .await
            .map_err(|err| match err {
                StoreError::NotFound("head") => HeadServiceError::Domain(HeadError::NoSuchHead),
                other => HeadServiceError::Store(other),
            })?;
        let visible = match actor {
            Actor::Lead(lead) => rec.lead == lead,
            Actor::User => user_lead.is_some_and(|lead| rec.lead == lead),
        };
        if visible {
            Ok(rec)
        } else {
            Err(HeadError::NoSuchHead.into())
        }
    }

    async fn project_root(&self, project: ProjectId) -> Result<PathBuf, HeadServiceError> {
        let root = store_call(&self.inner.store, move |s| {
            s.projects().and_then(|projects| {
                projects
                    .into_iter()
                    .find(|row| row.id == project)
                    .map(|row| row.root)
                    .ok_or(StoreError::NotFound("project"))
            })
        })
        .await?;
        Ok(root)
    }

    async fn look_up<T, F>(&self, project_root: &Path, find: F) -> Result<T, HeadServiceError>
    where
        T: Send + 'static,
        F: FnOnce(&dyn PairLibrary) -> T + Send + 'static,
    {
        let libraries = Arc::clone(&self.inner.library);
        let root = project_root.to_path_buf();
        tokio::task::spawn_blocking(move || find(libraries.open(&root).as_ref()))
            .await
            .map_err(|_| HeadServiceError::Store(StoreError::Poisoned))
    }

    async fn lead_project_root(&self, lead: SessionId) -> Result<PathBuf, HeadServiceError> {
        let row = store_call(&self.inner.store, move |s| s.session_row(lead)).await?;
        self.project_root(row.session.project).await
    }

    async fn tree_busy_outside_team(&self, lead: SessionId) -> Result<bool, HeadServiceError> {
        let lead_row = store_call(&self.inner.store, move |s| s.session_row(lead)).await?;
        let heads = store_call(&self.inner.store, move |s| s.heads(lead)).await?;
        let mut team: BTreeSet<SessionId> = heads.into_iter().map(|head| head.session).collect();
        team.insert(lead);
        let project = lead_row.session.project;
        let open = store_call(&self.inner.store, |s| s.open_turns()).await?;
        for turn in open {
            if team.contains(&turn.session) {
                continue;
            }
            let session = turn.session;
            if let Ok(row) = store_call(&self.inner.store, move |s| s.session_row(session)).await
                && row.session.project == project
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn take_notices(&self, lead: SessionId) -> Result<Vec<Notice>, HeadServiceError> {
        let notices = store_call(&self.inner.store, move |s| s.undelivered_notices(lead)).await?;
        let ids: Vec<_> = notices.iter().map(|notice| notice.id).collect();
        if !ids.is_empty() {
            store_call(&self.inner.store, move |s| s.mark_delivered(&ids, now_ms())).await?;
        }
        Ok(notices)
    }

    async fn live_files(&self, head: HeadId) -> Vec<String> {
        self.inner
            .live
            .lock()
            .await
            .get(&head)
            .map(|live| live.files.clone())
            .unwrap_or_default()
    }

    async fn is_escaped(&self, head: HeadId) -> bool {
        self.inner
            .live
            .lock()
            .await
            .get(&head)
            .is_some_and(|live| live.escaped)
            || self.read_escaped(head).await
    }

    async fn read_escaped(&self, head: HeadId) -> bool {
        let key = escaped_key(head);
        store_call(&self.inner.store, move |s| s.kv_get(&key))
            .await
            .ok()
            .flatten()
            .is_some_and(|value| value == "1")
    }

    async fn last_message(&self, rec: &HeadRecord) -> Result<String, HeadServiceError> {
        let session = rec.session;
        let text = store_call(&self.inner.store, move |s| last_answer(s, session)).await?;
        if text.chars().count() <= LAST_MESSAGE_CHARS {
            return Ok(text);
        }
        let shown: String = text.chars().take(LAST_MESSAGE_CHARS).collect();
        let rest = if rec.closed_ms.is_none() {
            format!("ask head {} for the rest with subagent_send", rec.id.0)
        } else {
            let turns = store_call(&self.inner.store, move |s| s.turns(session)).await?;
            let turn = turns.last().map_or(0, |turn| turn.n);
            format!(
                "the head is closed; forge_read(\"session.transcript\", {{\"session\": {}, \"full_turn\": {turn}}}) has all of it",
                session.0
            )
        };
        Ok(format!(
            "{shown}… (cut at {LAST_MESSAGE_CHARS} characters; {rest})"
        ))
    }

    async fn publish(&self, event: HeadEvent, lead: SessionId) -> Result<(), HeadServiceError> {
        self.inner.events.publish(event.to_new_event(lead)).await?;
        Ok(())
    }

    async fn publish_phase(
        &self,
        head: HeadId,
        lead: SessionId,
        phase: HeadPhase,
    ) -> Result<(), HeadServiceError> {
        self.publish(HeadEvent::Phase { head, phase }, lead).await
    }

    async fn add_notice(
        &self,
        rec: &HeadRecord,
        kind: NoticeKind,
        text: String,
    ) -> Result<(), HeadServiceError> {
        let input = NewNotice {
            lead: rec.lead,
            head: rec.id,
            kind,
            text,
            created_ms: now_ms(),
        };
        let notice = store_call(&self.inner.store, move |s| s.add_notice(&input)).await?;
        self.publish(HeadEvent::Notice { notice }, rec.lead).await
    }

    fn bump_progress(&self) {
        self.inner
            .progress
            .send_modify(|value| *value = value.wrapping_add(1));
    }
}

fn last_answer(store: &dyn Store, session: SessionId) -> Result<String, StoreError> {
    let topic = Topic::session(session);
    let mut after = None;
    let mut answer = TurnAnswer::default();
    loop {
        let events = store.events_after(after, Some(&topic), EVENT_PAGE)?;
        let full = events.len() == EVENT_PAGE;
        after = events.last().map(|event| event.seq).or(after);
        for event in events {
            match event.kind.as_str() {
                "turn.started" => answer = TurnAnswer::default(),
                "engine.text_delta" | "engine.text_final" | "engine.tool_call_started" => {
                    if let Ok(engine) = serde_json::from_value(event.payload) {
                        answer.feed(&engine);
                    }
                }
                _ => {}
            }
        }
        if !full {
            break;
        }
    }
    Ok(answer.text().to_owned())
}

fn repository_notice(prepared: &forge_git::PreparedRepo) -> String {
    let mut text = if prepared.created {
        "Forge created a local git repository on branch main in the project folder, with no remote, and committed the existing files as the first commit. Nothing was pushed; .forge is excluded.".to_owned()
    } else {
        "Forge made the first commit of the project's git repository (it had none yet). No remote was added; .forge is excluded.".to_owned()
    };
    if !prepared.excluded_heavy.is_empty() {
        text.push_str(&format!(
            " There is no .gitignore, so these folders were left out of the commit: {}.",
            prepared.excluded_heavy.join(", ")
        ));
    }
    text
}

async fn monitor_turn(inner: Arc<Inner>, head: HeadId, session: SessionId, turn: TurnId) {
    let mut ended = inner.turns.ended();
    let mut after = None;
    let stats_context = live_stats_context(&inner, head).await;
    let mut last_stats = Instant::now();
    let row = loop {
        if let Ok(events) = store_call(&inner.store, move |s| {
            s.events_after(after, Some(&Topic::session(session)), 100)
        })
        .await
        {
            for event in events {
                after = Some(event.seq);
                if let Ok(engine) =
                    serde_json::from_value::<forge_core::engine::EngineEvent>(event.payload)
                    && let Some(now) = head_activity(&engine)
                {
                    let mut live = inner.live.lock().await;
                    if let Some(state) = live.get_mut(&head) {
                        state.now = Some(now);
                    }
                }
            }
        }
        if let Some((rec, project_root, worktree)) = &stats_context
            && last_stats.elapsed() >= Duration::from_secs(2)
        {
            last_stats = Instant::now();
            match refresh_stats(&inner, rec, project_root, worktree).await {
                Ok(stats) => {
                    let changed = {
                        let mut live_guard = inner.live.lock().await;
                        if let Some(live) = live_guard.get_mut(&head)
                            && live.turn == Some(turn)
                            && (live.added, live.removed, live.commits)
                                != (stats.0, stats.1, stats.2)
                        {
                            live.added = stats.0;
                            live.removed = stats.1;
                            live.commits = stats.2;
                            live.files = stats.3.clone();
                            true
                        } else {
                            false
                        }
                    };
                    if changed
                        && let Err(err) = publish_to(
                            &inner,
                            HeadEvent::Stats {
                                head,
                                added: stats.0,
                                removed: stats.1,
                                commits: stats.2,
                                files: u32::try_from(stats.3.len()).unwrap_or(u32::MAX),
                            },
                            rec.lead,
                        )
                        .await
                    {
                        tracing::warn!(%err, "head stats event could not be published");
                    }
                }
                Err(err) => tracing::debug!(%err, "live head stats refresh failed"),
            }
        }
        let found = store_call(&inner.store, move |s| s.turns(session))
            .await
            .ok()
            .and_then(|rows| rows.into_iter().find(|row| row.id == turn))
            .filter(|row| row.ended_ms.is_some());
        if let Some(row) = found {
            break row;
        }
        tokio::select! {
            changed = ended.changed() => {
                if changed.is_err() {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            }
            () = tokio::time::sleep(Duration::from_millis(25)) => {}
        }
    };
    if let Err(err) = process_turn_end(inner, head, row).await {
        tracing::warn!(%err, "head turn end processing failed");
    }
}

async fn watched(inner: &Inner, head: HeadId) -> Option<EscapeAudit> {
    let live = inner.live.lock().await;
    live.get(&head).and_then(|state| state.audit.clone())
}

async fn finish_edit_turn(
    inner: &Inner,
    rec: &HeadRecord,
    turn_n: u32,
    mut escaped: bool,
) -> Result<(bool, (u32, u32, u32, Vec<String>)), HeadServiceError> {
    let lead = rec.lead;
    let lead_row = store_call(&inner.store, move |s| s.session_row(lead)).await?;
    let project = lead_row.session.project;
    let project_root = store_call(&inner.store, move |s| {
        s.projects().and_then(|projects| {
            projects
                .into_iter()
                .find(|row| row.id == project)
                .map(|row| row.root)
                .ok_or(StoreError::NotFound("project"))
        })
    })
    .await?;
    let dirs = ProjectDirs::open(&project_root)?;
    let worktree = dirs.head_worktree(rec.slug.as_str());
    let message = format!("forge: head {} turn {}", rec.slug.as_str(), turn_n);
    inner.git.finalize_commit(&worktree, &message).await?;
    while let Some(audit) = watched(inner, rec.id).await {
        let compared = audit.compare(&inner.git).await;
        if watched(inner, rec.id).await.as_ref() != Some(&audit) {
            continue;
        }
        let report = compared?;
        escaped = escaped || report.git_metadata_changed || !report.escaped_paths.is_empty();
        break;
    }
    let stats = refresh_stats(inner, rec, &project_root, &worktree).await?;
    Ok((escaped, stats))
}

async fn mark_live_failed(inner: &Inner, head: HeadId) -> Option<HeadPhase> {
    let old_phase = {
        let mut live_guard = inner.live.lock().await;
        live_guard.get_mut(&head).map(|live| {
            let old_phase = live.phase;
            live.turn = None;
            live.audit = None;
            live.phase = HeadPhase::Failed;
            live.now = Some("failed".to_owned());
            old_phase
        })
    };
    inner
        .progress
        .send_modify(|value| *value = value.wrapping_add(1));
    old_phase
}

async fn fail_turn_bookkeeping(
    inner: &Inner,
    rec: &HeadRecord,
    err: &HeadServiceError,
) -> Result<(), HeadServiceError> {
    let old_phase = mark_live_failed(inner, rec.id).await;
    if old_phase != Some(HeadPhase::Failed) {
        publish_to(
            inner,
            HeadEvent::Phase {
                head: rec.id,
                phase: HeadPhase::Failed,
            },
            rec.lead,
        )
        .await?;
    }
    add_notice_to(
        inner,
        rec,
        NoticeKind::Failed,
        format!(
            "Head {} ({}) could not finish its git bookkeeping: {err}. Inspect or close the head.",
            rec.id.0,
            rec.role.as_str()
        ),
    )
    .await?;
    Ok(())
}

async fn process_turn_end(
    inner: Arc<Inner>,
    head: HeadId,
    row: TurnRow,
) -> Result<(), HeadServiceError> {
    let mut escaped = {
        let mut live_guard = inner.live.lock().await;
        let Some(live) = live_guard.get_mut(&head) else {
            return Ok(());
        };
        if live.turn == Some(row.id) {
            live.turn = None;
        }
        live.escaped
    };
    let rec = match store_call(&inner.store, move |s| s.head(head)).await {
        Ok(rec) => rec,
        Err(err) => {
            mark_live_failed(&inner, head).await;
            return Err(err.into());
        }
    };
    if rec.closed_ms.is_some() {
        return Ok(());
    }
    let edit = rec.branch.is_some();
    let mut stats = (0_u32, 0_u32, 0_u32, Vec::<String>::new());
    if edit {
        match finish_edit_turn(&inner, &rec, row.n, escaped).await {
            Ok((found_escape, found_stats)) => {
                escaped = found_escape;
                stats = found_stats;
            }
            Err(err) => return fail_turn_bookkeeping(&inner, &rec, &err).await,
        }
    }

    let phase = derive_phase(&rec, Some(&row), false, escaped);
    let (old_phase, old_stats) = {
        let mut live_guard = inner.live.lock().await;
        let live = live_guard
            .entry(head)
            .or_insert_with(|| LiveHead::new(rec.slug.clone()));
        let old_phase = live.phase;
        let old_stats = (live.added, live.removed, live.commits);
        live.turn = None;
        live.escaped = escaped;
        live.audit = None;
        live.phase = phase;
        live.now = Some(match phase {
            HeadPhase::Done => "done".to_owned(),
            HeadPhase::Paused => "paused".to_owned(),
            HeadPhase::Failed => "failed".to_owned(),
            HeadPhase::Escaped => "escaped".to_owned(),
            HeadPhase::Closed => "closed".to_owned(),
            HeadPhase::Running => "running".to_owned(),
        });
        live.added = stats.0;
        live.removed = stats.1;
        live.commits = stats.2;
        live.files = stats.3.clone();
        (old_phase, old_stats)
    };
    if escaped {
        let key = escaped_key(head);
        store_call(&inner.store, move |s| s.kv_set(&key, "1")).await?;
    }

    if old_stats != (stats.0, stats.1, stats.2) {
        publish_to(
            &inner,
            HeadEvent::Stats {
                head,
                added: stats.0,
                removed: stats.1,
                commits: stats.2,
                files: u32::try_from(stats.3.len()).unwrap_or(u32::MAX),
            },
            rec.lead,
        )
        .await?;
    }
    if old_phase != phase {
        publish_to(&inner, HeadEvent::Phase { head, phase }, rec.lead).await?;
    }

    if escaped {
        publish_to(
            &inner,
            HeadEvent::Escape {
                head,
                reason: "files outside its folder or shared git data changed while it worked"
                    .to_owned(),
            },
            rec.lead,
        )
        .await?;
        add_notice_to(
            &inner,
            &rec,
            NoticeKind::Escaped,
            format!(
                "Head {} ({}) is marked escaped and its merge is refused: {ESCAPED}. Its work is committed on {}.",
                rec.id.0,
                rec.role.as_str(),
                rec.branch.as_deref().unwrap_or("no branch")
            ),
        )
        .await?;
    } else {
        let branch_note = rec
            .branch
            .as_ref()
            .map(|branch| format!(" on {branch}"))
            .unwrap_or_default();
        let (kind, text) = match row.outcome {
            Some(TurnEnd::Completed { .. }) => (
                NoticeKind::Done,
                format!(
                    "Head {} ({}) finished; its work so far is committed{branch_note}.",
                    rec.id.0,
                    rec.role.as_str()
                ),
            ),
            Some(TurnEnd::Interrupted) => (
                NoticeKind::Interrupted,
                format!(
                    "Head {} ({}) was interrupted by you; its work so far is committed{branch_note}.",
                    rec.id.0,
                    rec.role.as_str()
                ),
            ),
            Some(TurnEnd::TimedOut { .. } | TurnEnd::Failed { .. }) | None => (
                NoticeKind::Failed,
                format!(
                    "Head {} ({}) failed; its work so far is committed{branch_note}.",
                    rec.id.0,
                    rec.role.as_str()
                ),
            ),
        };
        add_notice_to(&inner, &rec, kind, text).await?;
    }
    inner
        .progress
        .send_modify(|value| *value = value.wrapping_add(1));

    if !escaped
        && matches!(phase, HeadPhase::Done | HeadPhase::Paused)
        && let Some(message) = rec.pending_message.clone()
    {
        let head_id = rec.id;
        let rec = store_call(&inner.store, move |s| {
            s.update_head(
                head_id,
                &forge_core::hydra::HeadPatch {
                    pending_message: Some(None),
                    ..Default::default()
                },
            )
        })
        .await?;
        let _ = inner.restart_tx.send((rec, message));
    }
    Ok(())
}

async fn live_stats_context(
    inner: &Arc<Inner>,
    head: HeadId,
) -> Option<(HeadRecord, PathBuf, PathBuf)> {
    let rec = store_call(&inner.store, move |s| s.head(head)).await.ok()?;
    rec.branch.as_ref()?;
    let lead = rec.lead;
    let lead_row = store_call(&inner.store, move |s| s.session_row(lead))
        .await
        .ok()?;
    let project = lead_row.session.project;
    let project_root = store_call(&inner.store, move |s| {
        s.projects().and_then(|projects| {
            projects
                .into_iter()
                .find(|row| row.id == project)
                .map(|row| row.root)
                .ok_or(StoreError::NotFound("project"))
        })
    })
    .await
    .ok()?;
    let dirs = ProjectDirs::open(&project_root).ok()?;
    let worktree = dirs.head_worktree(rec.slug.as_str());
    Some((rec, project_root, worktree))
}

async fn refresh_stats(
    inner: &Inner,
    rec: &HeadRecord,
    project_root: &Path,
    worktree: &Path,
) -> Result<(u32, u32, u32, Vec<String>), HeadServiceError> {
    let tip = inner.git.tip(worktree).await?;
    let base = match &rec.base_oid {
        Some(base) => base.clone(),
        None => inner
            .git
            .merge_base(project_root, &tip, rec.merged_tip.as_deref())
            .await?
            .ok_or(forge_git::GitError::NoMergeBase)?,
    };
    let current_tree = inner.git.tree_oid(worktree).await?;
    let patch = inner
        .git
        .diff_patch(project_root, &base, &current_tree)
        .await?;
    let commits = inner.git.commit_count(project_root, &base, &tip).await?;
    Ok((
        patch.numstat().added,
        patch.numstat().removed,
        commits,
        patch.paths().to_vec(),
    ))
}

async fn publish_to(
    inner: &Inner,
    event: HeadEvent,
    lead: SessionId,
) -> Result<(), HeadServiceError> {
    inner.events.publish(event.to_new_event(lead)).await?;
    Ok(())
}

async fn add_notice_to(
    inner: &Inner,
    rec: &HeadRecord,
    kind: NoticeKind,
    text: String,
) -> Result<(), HeadServiceError> {
    let input = NewNotice {
        lead: rec.lead,
        head: rec.id,
        kind,
        text,
        created_ms: now_ms(),
    };
    let notice = store_call(&inner.store, move |s| s.add_notice(&input)).await?;
    publish_to(inner, HeadEvent::Notice { notice }, rec.lead).await
}

fn head_activity(event: &forge_core::engine::EngineEvent) -> Option<String> {
    use forge_core::engine::EngineEvent as E;
    let activity = match event {
        E::ToolCallStarted {
            name,
            input_summary,
            ..
        } => {
            if input_summary.as_str().is_empty() {
                name.clone()
            } else {
                format!("{} {}", name, input_summary.as_str())
            }
        }
        E::ToolCallEnded { is_error, .. } => if *is_error {
            "tool failed"
        } else {
            "tool result"
        }
        .to_owned(),
        E::ThinkingDelta { .. } | E::ThinkingFinal { .. } => "thinking".to_owned(),
        E::TextDelta { .. } | E::TextFinal { .. } => "writing".to_owned(),
        _ => return None,
    };
    Some(activity.chars().take(160).collect())
}

async fn store_call<T, F>(store: &Arc<dyn Store>, f: F) -> Result<T, StoreError>
where
    T: Send + 'static,
    F: FnOnce(&dyn Store) -> Result<T, StoreError> + Send + 'static,
{
    let store = Arc::clone(store);
    tokio::task::spawn_blocking(move || f(store.as_ref()))
        .await
        .map_err(|_| StoreError::Poisoned)?
}

fn actor_lead(actor: Actor) -> Result<SessionId, HeadServiceError> {
    match actor {
        Actor::Lead(lead) => Ok(lead),
        Actor::User => Err(HeadError::NotAuthorized {
            actor: "user",
            action: "use lead-only head operations",
        }
        .into()),
    }
}

fn head_mode(def: &RoleDef, edit: bool) -> AgentMode {
    match def.head_mode() {
        AgentMode::Build if !edit => AgentMode::Plan,
        mode => mode,
    }
}

fn head_intro(def: &RoleDef, slug: &HeadSlug, edit: bool) -> String {
    if let Some(built_in) = role(&def.id) {
        return crate::prompt::head_prefix(&built_in, slug);
    }
    let placement = if edit {
        format!(
            "You are head `{}` in your own git worktree. Commit early; never push.",
            slug.as_str()
        )
    } else {
        format!(
            "You are head `{}` in the lead's checkout. Read-only mode is enforced; do not edit files.",
            slug.as_str()
        )
    };
    format!(
        "{placement}\n\nYour role is `{}` ({}). The user wrote these role instructions:\n{}\n\n{}",
        def.id.as_str(),
        def.label,
        forge_core::hydra::cap_role_prompt(&def.prompt),
        crate::prompt::report_line(edit)
    )
}

fn mint_slug(existing: &[HeadRecord], name: Option<&str>, role: &str) -> HeadSlug {
    let max_n = existing
        .iter()
        .filter_map(|head| {
            let text = head.slug.as_str();
            text.strip_prefix('h')
                .and_then(|rest| rest.split('-').next())
                .and_then(|n| n.parse::<u32>().ok())
        })
        .max()
        .unwrap_or(0)
        + 1;
    let mut cleaned = name.unwrap_or(role).to_ascii_lowercase();
    cleaned = cleaned
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .take(4)
        .collect::<Vec<_>>()
        .join("-");
    if cleaned.len() < 2 {
        cleaned = role.to_owned();
    }
    for extra in 0..100 {
        let candidate = if extra == 0 {
            format!("h{max_n}-{cleaned}")
        } else {
            format!("h{max_n}-{cleaned}-{extra}")
        };
        if existing.iter().all(|head| head.slug.as_str() != candidate)
            && let Ok(slug) = HeadSlug::try_from(candidate)
        {
            return slug;
        }
    }
    HeadSlug::try_from(format!("h{max_n}-{role}")).unwrap_or_else(|_| unreachable!())
}

fn escaped_key(head: HeadId) -> String {
    format!("head-escaped:{}", head.0)
}
