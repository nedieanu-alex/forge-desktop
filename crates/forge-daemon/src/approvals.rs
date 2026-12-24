use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use forge_core::hydra::McpCap;
use forge_core::ipc::{IpcError, IpcErrorCode, Reply, Request};
use forge_core::ipc_m8::RuleScope;
use forge_core::surface::approval::{
    APPROVAL_DECIDED, APPROVAL_EXPIRED, APPROVAL_REQUESTED, AUTO, ApprovalCall, ApprovalId,
    ApprovalRefusal, ApprovalReply, ApprovalView, FULL_EVERYWHERE, allowed_notice, decided,
    decided_payload, denied_notice, expired_notice, expired_payload, requested_payload, rule_draft,
    rule_saved, scope_refusal, stands_for_many,
};
use forge_core::surface::plugins::DynamicAction;
use forge_core::surface::{ActOutcome, ActionSpec, SurfaceError};
use forge_core::views_m8::RuleRow;
use forge_core::{NewEvent, ProjectId, SessionId, Topic, now_ms};
use tokio::sync::oneshot;

use crate::hub::{EventHub, blocking};
use crate::hydra_wire::McpCaps;
use crate::server::{ConnectionState, Pending, PendingStream, Shared};

const CLOSED_KEPT: usize = 256;
pub(crate) const OPEN_PER_SESSION: usize = 5;
const TARGET_FIELDS: &[&str] = &[
    "name", "plugin", "id", "tool", "session", "agent", "entry", "path", "workflow",
];

fn target_of(input: &serde_json::Value) -> serde_json::Value {
    TARGET_FIELDS
        .iter()
        .find_map(|field| input.get(*field))
        .unwrap_or(input)
        .clone()
}

pub(crate) enum Answer {
    Ran(Result<ActOutcome, SurfaceError>),
    Denied,
    Expired,
}

#[derive(Clone)]
pub(crate) enum AskFor {
    Static(&'static ActionSpec),
    Dynamic(Arc<DynamicAction>),
    Engine {
        key: String,
        ordinary: bool,
        forge_files: bool,
    },
    Terminal {
        spec: &'static ActionSpec,
        key: String,
        exact: Option<String>,
        ordinary: bool,
        forge_files: bool,
    },
}

impl AskFor {
    pub(crate) fn id(&self) -> &str {
        match self {
            AskFor::Static(spec) => spec.id,
            AskFor::Dynamic(action) => &action.id,
            AskFor::Engine { key, .. } | AskFor::Terminal { key, .. } => key,
        }
    }
}

pub(crate) struct Ask {
    pub(crate) view: ApprovalView,
    pub(crate) cap: McpCap,
    pub(crate) entry: AskFor,
    pub(crate) input: serde_json::Value,
    pub(crate) typed: Request,
    pub(crate) only_project: Option<ProjectId>,
    pub(crate) print: Option<String>,
}

pub(crate) struct Entry {
    pub(crate) ask: Ask,
    waiter: Option<oneshot::Sender<Answer>>,
}

impl Entry {
    fn answer(self, answer: Answer) -> (Ask, Option<Answer>) {
        let unheard = match self.waiter {
            Some(waiter) => waiter.send(answer).err(),
            None => Some(answer),
        };
        (self.ask, unheard)
    }
}

struct Unheard {
    id: ApprovalId,
    cap: McpCap,
    text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fate {
    Allowed,
    Denied,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LiveAnswer {
    Answered(String),
    Skipped,
}

struct LiveQuestion {
    session: SessionId,
    project: ProjectId,
    waiter: oneshot::Sender<LiveAnswer>,
}

#[derive(Default)]
struct State {
    questions: BTreeMap<u64, LiveQuestion>,
    asking: BTreeMap<SessionId, Arc<tokio::sync::Mutex<()>>>,
    next: u64,
    pending: BTreeMap<ApprovalId, Entry>,
    closed: VecDeque<(ApprovalId, Fate)>,
    unheard: VecDeque<Unheard>,
}

impl State {
    fn close(&mut self, id: ApprovalId, fate: Fate) {
        if self.closed.len() >= CLOSED_KEPT {
            self.closed.pop_front();
        }
        self.closed.push_back((id, fate));
    }
}

#[derive(Default)]
pub(crate) struct Approvals {
    state: Mutex<State>,
    watchers: Arc<AtomicUsize>,
    windows: Arc<AtomicUsize>,
}

pub(crate) struct WatchGuard {
    watchers: Arc<AtomicUsize>,
    windows: Option<Arc<AtomicUsize>>,
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        self.watchers.fetch_sub(1, Ordering::SeqCst);
        if let Some(windows) = &self.windows {
            windows.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Approvals {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn watch(&self) -> WatchGuard {
        self.watchers.fetch_add(1, Ordering::SeqCst);
        WatchGuard {
            watchers: Arc::clone(&self.watchers),
            windows: None,
        }
    }

    pub(crate) fn watch_here(&self) -> WatchGuard {
        self.windows.fetch_add(1, Ordering::SeqCst);
        let mut guard = self.watch();
        guard.windows = Some(Arc::clone(&self.windows));
        guard
    }

    pub(crate) fn watched_here(&self) -> bool {
        self.windows.load(Ordering::SeqCst) > 0
    }

    pub(crate) fn watched(&self) -> bool {
        self.watchers.load(Ordering::SeqCst) > 0
    }

    pub(crate) fn open_capped(
        &self,
        ask: impl FnOnce(ApprovalId) -> Ask,
    ) -> Result<(ApprovalView, oneshot::Receiver<Answer>), String> {
        let (waiter, answer) = oneshot::channel();
        let mut state = self.lock();
        let ask = ask(ApprovalId(state.next + 1));
        let me = ask.view.asker.session;
        let open = state
            .pending
            .values()
            .filter(|entry| entry.ask.view.asker.session == me)
            .count();
        if open >= OPEN_PER_SESSION {
            return Err(format!(
                "session #{} already has {open} cards waiting for the user",
                me.0
            ));
        }
        let target = target_of(&ask.input);
        if let Some(twin) = state.pending.values().find(|entry| {
            entry.ask.view.asker.session == me
                && entry.ask.entry.id() == ask.entry.id()
                && target_of(&entry.ask.input) == target
        }) {
            return Err(format!(
                "approval #{} for `{}` on the same target is still waiting for the user",
                twin.ask.view.id.0,
                ask.entry.id()
            ));
        }
        state.next += 1;
        let view = ask.view.clone();
        state.pending.insert(
            view.id,
            Entry {
                ask,
                waiter: Some(waiter),
            },
        );
        Ok((view, answer))
    }

    pub(crate) fn detach(&self, id: ApprovalId) -> bool {
        match self.lock().pending.get_mut(&id) {
            Some(entry) => {
                entry.waiter = None;
                true
            }
            None => false,
        }
    }

    pub(crate) fn take(
        &self,
        id: ApprovalId,
        allow: bool,
        alive: impl Fn(&McpCap) -> bool,
    ) -> Result<(Entry, Fate), ApprovalRefusal> {
        let mut state = self.lock();
        let Some(entry) = state.pending.remove(&id) else {
            let fate = state
                .closed
                .iter()
                .rev()
                .find(|(closed, _)| *closed == id)
                .map(|(_, fate)| *fate);
            return Err(match fate {
                Some(Fate::Allowed) => ApprovalRefusal::AlreadyDecided { id, allowed: true },
                Some(Fate::Denied) => ApprovalRefusal::AlreadyDecided { id, allowed: false },
                Some(Fate::Expired) => ApprovalRefusal::Expired { id },
                None => ApprovalRefusal::NotFound { id },
            });
        };
        let fate = match (alive(&entry.ask.cap), allow) {
            (false, _) => Fate::Expired,
            (true, true) => Fate::Allowed,
            (true, false) => Fate::Denied,
        };
        state.close(id, fate);
        Ok((entry, fate))
    }

    pub(crate) fn take_matching(&self, prefix: &str) -> Vec<Entry> {
        let mut state = self.lock();
        let matching: Vec<ApprovalId> = state
            .pending
            .iter()
            .filter(|(_, entry)| entry.ask.entry.id().starts_with(prefix))
            .map(|(id, _)| *id)
            .collect();
        let mut taken = Vec::new();
        for id in matching {
            if let Some(entry) = state.pending.remove(&id) {
                state.close(id, Fate::Expired);
                taken.push(entry);
            }
        }
        taken
    }

    pub(crate) fn take_dead(&self, alive: impl Fn(&McpCap) -> bool) -> Vec<Entry> {
        let mut state = self.lock();
        let dead: Vec<ApprovalId> = state
            .pending
            .iter()
            .filter(|(_, entry)| !alive(&entry.ask.cap))
            .map(|(id, _)| *id)
            .collect();
        let mut taken = Vec::new();
        for id in dead {
            if let Some(entry) = state.pending.remove(&id) {
                state.close(id, Fate::Expired);
                taken.push(entry);
            }
        }
        state.unheard.retain(|unheard| alive(&unheard.cap));
        taken
    }

    fn keep_unheard(&self, ask: &Ask, unheard: Option<Answer>) {
        let Some(answer) = unheard else {
            return;
        };
        let text = match crate::surface_wire::answered(&ask.view, Some(answer)) {
            Ok(outcome) => forge_core::surface::approval::with_undo(&outcome),
            Err(err) => err.to_text(),
        };
        let mut state = self.lock();
        if state.unheard.len() >= CLOSED_KEPT {
            state.unheard.pop_front();
        }
        state.unheard.push_back(Unheard {
            id: ask.view.id,
            cap: ask.cap.clone(),
            text,
        });
    }

    pub(crate) fn unheard(&self, cap: &McpCap) -> Vec<String> {
        let mut state = self.lock();
        let (mine, rest): (Vec<Unheard>, Vec<Unheard>) = std::mem::take(&mut state.unheard)
            .into_iter()
            .partition(|unheard| unheard.cap == *cap);
        state.unheard = rest.into();
        mine.into_iter().map(|unheard| unheard.text).collect()
    }

    pub(crate) fn take_unheard(&self, cap: &McpCap, id: ApprovalId) -> Option<String> {
        let mut state = self.lock();
        let at = state
            .unheard
            .iter()
            .position(|unheard| unheard.id == id && unheard.cap == *cap)?;
        state.unheard.remove(at).map(|unheard| unheard.text)
    }

    fn rule_refusal(&self, id: ApprovalId, scope: RuleScope) -> Option<String> {
        let state = self.lock();
        let ask = &state.pending.get(&id)?.ask;
        scope_refusal(&ask.view, scope)
            .or_else(|| cross_project_refusal(&ask.view, ask.only_project))
    }

    /// Approvals still waiting for a person in one project.
    pub(crate) fn pending_for(&self, project: ProjectId) -> u32 {
        let state = self.lock();
        let approvals = state
            .pending
            .values()
            .filter(|entry| entry.ask.view.project == project)
            .count();
        let questions = state
            .questions
            .values()
            .filter(|question| question.project == project)
            .count();
        u32::try_from(approvals + questions).unwrap_or(u32::MAX)
    }

    pub(crate) fn one_question_at_a_time(&self, session: SessionId) -> Arc<tokio::sync::Mutex<()>> {
        let mut state = self.lock();
        state.asking.retain(|_, turn| Arc::strong_count(turn) > 1);
        Arc::clone(state.asking.entry(session).or_default())
    }

    pub(crate) fn hold_question(
        &self,
        question: u64,
        session: SessionId,
        project: ProjectId,
    ) -> oneshot::Receiver<LiveAnswer> {
        let (waiter, heard) = oneshot::channel();
        self.lock().questions.insert(
            question,
            LiveQuestion {
                session,
                project,
                waiter,
            },
        );
        heard
    }

    pub(crate) fn live_questions(&self) -> Vec<(SessionId, u64)> {
        let state = self.lock();
        let asked = state.questions.iter();
        asked.map(|(id, live)| (live.session, *id)).collect()
    }

    pub(crate) fn answer_question(&self, question: u64, answer: LiveAnswer) -> bool {
        let live = self.lock().questions.remove(&question);
        live.is_some_and(|live| live.waiter.send(answer).is_ok())
    }

    pub(crate) fn drop_question(&self, question: u64) {
        self.lock().questions.remove(&question);
    }

    fn ordinary(&self, id: ApprovalId) -> bool {
        self.lock().pending.get(&id).is_some_and(|entry| {
            matches!(
                entry.ask.entry,
                AskFor::Engine { ordinary: true, .. } | AskFor::Terminal { ordinary: true, .. }
            )
        })
    }

    fn forge_files(&self, id: ApprovalId) -> bool {
        self.lock().pending.get(&id).is_some_and(|entry| {
            matches!(
                entry.ask.entry,
                AskFor::Engine {
                    forge_files: true,
                    ..
                } | AskFor::Terminal {
                    forge_files: true,
                    ..
                }
            )
        })
    }

    pub(crate) fn list(&self, project: Option<ProjectId>) -> Vec<ApprovalView> {
        self.lock()
            .pending
            .values()
            .filter(|entry| project.is_none_or(|project| entry.ask.view.project == project))
            .map(|entry| entry.ask.view.clone())
            .collect()
    }
}

async fn publish(hub: &EventHub, topic: Topic, kind: &str, payload: serde_json::Value) {
    let event = NewEvent {
        topic,
        kind: kind.to_owned(),
        payload,
    };
    if let Err(err) = hub.publish(event).await {
        tracing::warn!(%err, kind, "approval event could not be published");
    }
}

async fn notice(hub: &EventHub, view: &ApprovalView, message: String) {
    let mut sessions = vec![view.asker.session];
    if let Some(head) = &view.asker.head {
        sessions.push(head.lead);
    }
    for session in sessions {
        publish(
            hub,
            Topic::session(session),
            "turn.notice",
            serde_json::json!({ "message": message }),
        )
        .await;
    }
}

pub(crate) async fn requested(hub: &EventHub, view: &ApprovalView) {
    publish(
        hub,
        Topic::project(view.project),
        APPROVAL_REQUESTED,
        requested_payload(view),
    )
    .await;
}

async fn expire(hub: &EventHub, entry: Entry) {
    let (ask, _) = entry.answer(Answer::Expired);
    publish(
        hub,
        Topic::project(ask.view.project),
        APPROVAL_EXPIRED,
        expired_payload(&ask.view),
    )
    .await;
    notice(hub, &ask.view, expired_notice(&ask.view)).await;
}

pub(crate) async fn expire_now(hub: &EventHub, approvals: &Approvals, id: ApprovalId) {
    if let Ok((entry, _)) = approvals.take(id, false, |_| false) {
        expire(hub, entry).await;
    }
}

pub(crate) async fn expire_matching(hub: &EventHub, approvals: &Approvals, prefix: &str) -> usize {
    let taken = approvals.take_matching(prefix);
    let count = taken.len();
    for entry in taken {
        expire(hub, entry).await;
    }
    count
}

pub(crate) async fn set_aside(shared: &Shared, id: ApprovalId) -> bool {
    let alive = |cap: &McpCap| shared.caps.session(cap).is_some();
    let Ok((entry, fate)) = shared.approvals.take(id, false, alive) else {
        return false;
    };
    if fate == Fate::Expired {
        expire(&shared.hub, entry).await;
        return false;
    }
    let (ask, unheard) = entry.answer(Answer::Denied);
    shared.approvals.keep_unheard(&ask, unheard);
    let topic = Topic::project(ask.view.project);
    let mut payload = decided_payload(&ask.view, None);
    payload["by"] = "alone".into();
    publish(&shared.hub, topic, APPROVAL_DECIDED, payload).await;
    true
}

pub(crate) async fn sweep(hub: &EventHub, approvals: &Approvals, caps: &McpCaps) {
    for entry in approvals.take_dead(|cap| caps.session(cap).is_some()) {
        expire(hub, entry).await;
    }
}

pub(crate) async fn handle(
    shared: &Shared,
    connection: &ConnectionState,
    call: ApprovalCall,
) -> Result<(Reply, Pending), IpcError> {
    let reply = |reply| Reply::Approval { reply };
    match call {
        ApprovalCall::List { project } => Ok((
            reply(ApprovalReply::List(shared.approvals.list(project))),
            None,
        )),
        ApprovalCall::Watch => {
            let sub = connection.next_sub();
            let guard = shared.approvals.watch_here();
            Ok((
                reply(ApprovalReply::Watching { sub }),
                Some(PendingStream::Approvals { sub, guard }),
            ))
        }
        ApprovalCall::Decide { id, allow, rule } => {
            if crate::surface_wire::current_actor().is_some()
                || crate::surface_wire::current_workflow().is_some()
            {
                return Err(IpcError {
                    code: IpcErrorCode::BadRequest,
                    message: "only people decide approvals".to_owned(),
                });
            }
            let decided = Box::pin(decide(shared, connection, id, allow, rule)).await;
            Ok((reply(decided), None))
        }
    }
}

fn cross_project_refusal(view: &ApprovalView, asker_project: Option<ProjectId>) -> Option<String> {
    let own = asker_project.filter(|own| *own != view.project)?;
    Some(format!(
        "the asker works in project {} but this acts on project {}, and a rule never covers another project; allow it once instead",
        own.0, view.project.0
    ))
}

pub(crate) async fn allow_waiting(shared: &Shared, connection: &ConnectionState, rule: &RuleRow) {
    let project = (rule.id.0 > FULL_EVERYWHERE.0).then_some(rule.project);
    for view in shared.approvals.list(project) {
        let asker = view.asker.session;
        let ordinary = shared.approvals.ordinary(view.id);
        let step = crate::rules_wire::Step {
            key: &view.action,
            exact: view.exact.as_deref(),
            forge_files: shared.approvals.forge_files(view.id),
        };
        let covered = async {
            let own = blocking(&shared.store, move |s| {
                Ok(s.session_row(asker)?.session.project)
            })
            .await?;
            if rule.action == AUTO {
                return if ordinary && own == rule.project {
                    crate::rules_wire::covering_auto(shared, own, asker).await
                } else {
                    Ok(None)
                };
            }
            crate::rules_wire::covering_step(shared, step, view.project, own, asker).await
        };
        match covered.await {
            Ok(Some(found)) if found.action == rule.action => {
                Box::pin(decide(shared, connection, view.id, true, None)).await;
            }
            Ok(_) => {}
            Err(err) => tracing::warn!(%err, "a waiting approval was not checked against a rule"),
        }
    }
}

async fn save_rule(
    shared: &Shared,
    view: &ApprovalView,
    scope: RuleScope,
) -> (String, Option<RuleRow>) {
    let mut draft = rule_draft(view, scope);
    let asker = view.asker.session;
    let home = blocking(&shared.store, move |s| {
        let home = crate::assistant_wire::home(s)?;
        Ok(home.filter(|_| matches!(crate::assistant_wire::in_home(s, asker), Ok(true))))
    })
    .await;
    if let Ok(Some(home)) = home {
        draft.project = home;
    }
    match crate::rules_wire::save(shared, draft).await {
        Ok(Ok(rule)) => (rule_saved(&rule, now_ms()), Some(rule)),
        Ok(Err(refusal)) => (format!("the standing rule was not saved: {refusal}"), None),
        Err(err) => {
            tracing::warn!(%err, "standing rule could not be saved");
            (
                format!("the standing rule was not saved: {}", err.message),
                None,
            )
        }
    }
}

async fn decide(
    shared: &Shared,
    connection: &ConnectionState,
    id: ApprovalId,
    allow: bool,
    rule: Option<RuleScope>,
) -> ApprovalReply {
    let rule = rule.filter(|_| allow);
    if let Some(scope) = rule
        && let Some(why) = shared.approvals.rule_refusal(id, scope)
    {
        return ApprovalReply::Refused(ApprovalRefusal::NoRule { id, why });
    }
    let taken = shared
        .approvals
        .take(id, allow, |cap| shared.caps.session(cap).is_some());
    let (entry, fate) = match taken {
        Ok(taken) => taken,
        Err(refusal) => return ApprovalReply::Refused(refusal),
    };
    let topic = Topic::project(entry.ask.view.project);
    let by = crate::surface_wire::current_device()
        .map_or_else(|| "you".to_owned(), |device| format!("device:{}", device.0));
    let decided_payload =
        |view: &ApprovalView, result: Option<&Result<ActOutcome, SurfaceError>>| {
            let mut payload = decided_payload(view, result);
            payload["by"] = serde_json::Value::String(by.clone());
            payload
        };
    match fate {
        Fate::Expired => {
            expire(&shared.hub, entry).await;
            ApprovalReply::Refused(ApprovalRefusal::Expired { id })
        }
        Fate::Denied => {
            let (ask, unheard) = entry.answer(Answer::Denied);
            shared.approvals.keep_unheard(&ask, unheard);
            publish(
                &shared.hub,
                topic,
                APPROVAL_DECIDED,
                decided_payload(&ask.view, None),
            )
            .await;
            notice(&shared.hub, &ask.view, denied_notice(&ask.view)).await;
            ApprovalReply::Decided(decided(&ask.view, None))
        }
        Fate::Allowed => {
            let saved = match rule {
                Some(scope) => Some(save_rule(shared, &entry.ask.view, scope).await),
                None => None,
            };
            let result = crate::surface_wire::run_approved(shared, connection, &entry.ask).await;
            let payload = decided_payload(&entry.ask.view, Some(&result));
            let said = allowed_notice(&entry.ask.view, &result);
            let mut reply = decided(&entry.ask.view, Some(&result));
            let many = saved.and_then(|(words, rule)| {
                reply.text = format!("{words}\n{}", reply.text);
                rule.filter(|rule| stands_for_many(&rule.action))
            });
            let (ask, unheard) = entry.answer(Answer::Ran(result));
            shared.approvals.keep_unheard(&ask, unheard);
            publish(&shared.hub, topic, APPROVAL_DECIDED, payload).await;
            notice(&shared.hub, &ask.view, said).await;
            if let Some(rule) = many {
                Box::pin(allow_waiting(shared, connection, &rule)).await;
            }
            ApprovalReply::Decided(reply)
        }
    }
}
