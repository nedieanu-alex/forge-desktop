use std::future::Future;
use std::pin::Pin;

use forge_core::acp::{AcpSelection, AgentId};
use forge_core::agent::{AgentMode, ModelId, SessionPatch, SessionRow, SessionSettings, StartTurn};
use forge_core::engine::EngineKind;
use forge_core::ipc::{IpcError, IpcErrorCode, Reply, Request};
use forge_core::ipc_session::{HandoffSpec, SessionError, SessionReply, TranscriptTurn};
use forge_core::ledger::{Ledger, LedgerPatch, LedgerView, SeedKind, seed_text};
use forge_core::surface::handoff::{
    HANDED_OFF_KIND, HANDED_OVER_PHASE, fork_prompt, handoff_prompt,
};
use forge_core::surface::planner::task_note;
use forge_core::surface::sessions::SESSION_CONFIGURE;
use forge_core::{NewEvent, ProjectId, SessionId, Topic, UnixMs, now_ms};
use forge_store::{Store, StoreError};

use crate::hub::blocking;
use crate::planner_wire::has_own_task;
use crate::server::{ConnectionState, Shared, handle_request, refused, store_error};
use crate::surface_wire::{ACTOR, current_actor, current_device, current_workflow};

const SEED_TURNS: u8 = 4;
const ATTEMPTS: usize = 3;

type CallFuture<'a> = Pin<Box<dyn Future<Output = Result<Reply, IpcError>> + Send + 'a>>;

fn no_session(session: SessionId) -> IpcError {
    IpcError {
        code: IpcErrorCode::NoSuchSession,
        message: format!("no session #{}", session.0),
    }
}

fn unexpected(what: &str) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: format!("{what} got an unexpected reply"),
    }
}

fn call<'a>(shared: &'a Shared, req: Request) -> CallFuture<'a> {
    Box::pin(async move {
        let connection = ConnectionState::default();
        handle_request(shared, &connection, req)
            .await
            .map(|(reply, _)| reply)
    })
}

fn rank(mode: AgentMode) -> u8 {
    match mode {
        AgentMode::Ask => 0,
        AgentMode::Plan => 1,
        AgentMode::Build => 2,
    }
}

fn mode_name(mode: AgentMode) -> &'static str {
    match mode {
        AgentMode::Build => "build",
        AgentMode::Plan => "plan",
        AgentMode::Ask => "ask",
    }
}

fn allowed_mode(
    wanted: Option<AgentMode>,
    base: AgentMode,
    caller: Option<AgentMode>,
) -> Result<AgentMode, SessionError> {
    let Some(caller) = caller else {
        return Ok(wanted.unwrap_or(base));
    };
    match wanted {
        Some(wanted) if rank(wanted) > rank(caller) => Err(SessionError::Refused(format!(
            "a {} turn cannot start a {} turn in another session; ask the user to switch to Build",
            mode_name(caller),
            mode_name(wanted)
        ))),
        Some(wanted) => Ok(wanted),
        None if rank(base) > rank(caller) => Ok(caller),
        None => Ok(base),
    }
}

struct Overrides {
    engine: Option<EngineKind>,
    agent: Option<AgentId>,
    model: Option<ModelId>,
}

impl Overrides {
    fn any(&self) -> bool {
        self.engine.is_some() || self.agent.is_some() || self.model.is_some()
    }
}

fn receiving_settings(
    base: &SessionSettings,
    overrides: &Overrides,
    mode: AgentMode,
    new_session: bool,
) -> SessionSettings {
    let mut out = base.clone();
    let switches = overrides.engine.is_some_and(|engine| engine != base.engine)
        || overrides
            .agent
            .as_ref()
            .is_some_and(|agent| base.agent() != Some(agent));
    if let Some(engine) = overrides.engine {
        out.engine = engine;
    }
    if switches {
        out.model = None;
        out.effort = None;
        out.ask_model = None;
        out.acp = overrides.agent.clone().map(AcpSelection::new);
    }
    if let Some(model) = &overrides.model {
        out.model = Some(model.clone());
    }
    if new_session || overrides.any() {
        out.pair = None;
    }
    out.mode = mode;
    out
}

async fn with_pair_lead(shared: &Shared, base: &SessionSettings) -> SessionSettings {
    let mut out = base.clone();
    if let Some(pair) = crate::pairs_wire::pair(&shared.store, base.pair.as_ref()).await {
        let lead = pair.lead;
        out.engine = lead.engine;
        out.model = lead.model;
        out.effort = lead.effort;
        out.acp = lead.agent.map(|agent| {
            base.acp
                .clone()
                .filter(|acp| acp.agent == agent)
                .unwrap_or_else(|| AcpSelection::new(agent))
        });
    }
    out
}

struct Target {
    row: SessionRow,
    running: Option<forge_core::agent::TurnId>,
    is_head: bool,
    seed_waits: bool,
}

struct Facts {
    source: SessionRow,
    open_heads: Vec<i64>,
    caller: Option<(Option<ProjectId>, Option<AgentMode>)>,
    target: Option<Target>,
    origin: Option<String>,
}

fn origin_of(store: &dyn Store, session: SessionId) -> Result<Option<String>, StoreError> {
    if let Some(origin) = store.session_origin(session)? {
        return Ok(Some(origin));
    }
    Ok(store
        .head_by_session(session)?
        .map(|head| format!("agent:{}", head.lead.0)))
}

fn carried_origin(
    store: &dyn Store,
    actor: Option<SessionId>,
    person: bool,
    from: SessionId,
) -> Result<Option<String>, StoreError> {
    if person && crate::his_rules::master_of(store, from)?.is_some() {
        return Ok(None);
    }
    if let Some(actor) = actor
        && crate::his_rules::master_of(store, actor)?.is_some()
    {
        let passes_on = crate::his_rules::master_of(store, from)?.is_some()
            && !crate::assistant_wire::in_home(store, from)?;
        return if passes_on {
            origin_of(store, from)
        } else {
            Ok(Some(format!("agent:{}", actor.0)))
        };
    }
    if let Some(origin) = origin_of(store, from)? {
        return Ok(Some(origin));
    }
    match actor {
        Some(actor) => origin_of(store, actor),
        None => Ok(None),
    }
}

fn row_of(store: &dyn Store, session: SessionId) -> Result<Option<SessionRow>, StoreError> {
    match store.session_row(session) {
        Ok(row) => Ok(Some(row)),
        Err(StoreError::NotFound(_)) => Ok(None),
        Err(err) => Err(err),
    }
}

fn load(
    store: &dyn Store,
    actor: Option<SessionId>,
    person: bool,
    from: SessionId,
    to: Option<SessionId>,
) -> Result<Result<Facts, IpcError>, StoreError> {
    let Some(source) = row_of(store, from)? else {
        return Ok(Err(no_session(from)));
    };
    let open = store.open_turns()?;
    let running = |session: SessionId| {
        open.iter()
            .find(|turn| turn.session == session)
            .map(|turn| (turn.id, turn.mode))
    };
    let caller = match actor {
        Some(actor) => Some((
            match crate::assistant_wire::in_home(store, actor)? {
                true => Some(source.session.project),
                false => row_of(store, actor)?.map(|row| row.session.project),
            },
            running(actor).map(|(_, mode)| mode),
        )),
        None => None,
    };
    let open_heads = store
        .heads(from)?
        .into_iter()
        .filter(|head| head.closed_ms.is_none())
        .map(|head| head.id.0)
        .collect();
    let target = match to {
        Some(to) => {
            let Some(row) = row_of(store, to)? else {
                return Ok(Err(no_session(to)));
            };
            Some(Target {
                row,
                running: running(to).map(|(turn, _)| turn),
                is_head: store.head_by_session(to)?.is_some(),
                seed_waits: store.peek_seed(to)?.is_some(),
            })
        }
        None => None,
    };
    let origin = carried_origin(store, actor, person, from)?;
    Ok(Ok(Facts {
        source,
        open_heads,
        caller,
        target,
        origin,
    }))
}

fn check(
    facts: &Facts,
    actor: Option<SessionId>,
    handoff: bool,
) -> Result<Option<AgentMode>, SessionError> {
    let from = facts.source.session.id;
    let project = facts.source.session.project;
    let caller_mode = match facts.caller {
        Some((caller_project, mode)) => {
            if caller_project != Some(project) {
                return Err(SessionError::Refused(format!(
                    "session #{} is in another project; hand-off and fork stay inside your own project",
                    from.0
                )));
            }
            Some(mode.ok_or_else(|| {
                SessionError::Refused(
                    "your turn is not running; hand off or fork from inside a running turn"
                        .to_owned(),
                )
            })?)
        }
        None => None,
    };
    if handoff && !facts.open_heads.is_empty() {
        let heads: Vec<String> = facts
            .open_heads
            .iter()
            .map(|head| format!("#{head}"))
            .collect();
        return Err(SessionError::Busy(format!(
            "session #{} has open Hydra heads ({}); merge or close them before handing off",
            from.0,
            heads.join(", ")
        )));
    }
    if let Some(target) = &facts.target {
        let id = target.row.session.id;
        if target.row.session.project != project {
            return Err(SessionError::Refused(format!(
                "session #{} is in another project; a hand-off stays inside its project",
                id.0
            )));
        }
        if id == from || Some(id) == actor {
            return Err(SessionError::Refused(format!(
                "session #{} is your own session; name another one or leave out `to` for a new session",
                id.0
            )));
        }
        if target.is_head {
            return Err(SessionError::Refused(format!(
                "session #{} is a Hydra head; use subagent_send",
                id.0
            )));
        }
        if let Some(turn) = target.running {
            return Err(SessionError::Busy(format!(
                "session #{} is running turn #{}; hand off when it ends or leave out `to` for a new session",
                id.0, turn.0
            )));
        }
        if target.seed_waits {
            return Err(SessionError::Busy(format!(
                "session #{} has notes waiting for its next turn and a hand-off would replace them; send it a message with forge_do(\"session.send\", {{\"session\": {}, \"text\": \"…\"}}) so it consumes them, or hand off to a new session by leaving out `to`",
                id.0, id.0
            )));
        }
    }
    Ok(caller_mode)
}

async fn engine_installed(shared: &Shared, settings: &SessionSettings) -> Result<bool, IpcError> {
    let Reply::Engines { engines, .. } = call(shared, Request::Engines).await? else {
        return Err(unexpected("engines"));
    };
    let spec = settings.effective_engine_spec();
    Ok(engines
        .iter()
        .any(|engine| engine.installed && engine.is(spec.engine, spec.agent.as_ref())))
}

async fn last_turns(shared: &Shared, from: SessionId) -> Result<Vec<TranscriptTurn>, IpcError> {
    match crate::transcript_wire::transcript(shared, from, None, SEED_TURNS, None).await? {
        Reply::Session {
            reply: SessionReply::Transcript(page),
        } => Ok(page
            .turns
            .into_iter()
            .filter(|turn| turn.outcome.is_some())
            .collect()),
        _ => Err(unexpected("transcript")),
    }
}

fn parse(doc: &str) -> Ledger {
    let mut ledger = serde_json::from_str::<Ledger>(doc).unwrap_or_default();
    ledger.clamp();
    ledger
}

fn source_view(store: &dyn Store, from: SessionId) -> Result<Option<LedgerView>, StoreError> {
    Ok(store
        .ledger(from)?
        .map(|(rev, doc, updated_ms)| LedgerView {
            session: from,
            rev,
            updated_ms,
            ledger: parse(&doc),
        }))
}

fn put_over(
    store: &dyn Store,
    session: SessionId,
    change: impl Fn(Option<Ledger>) -> Option<Ledger>,
    at_ms: UnixMs,
) -> Result<Option<u64>, StoreError> {
    for _ in 0..ATTEMPTS {
        let held = store.ledger(session)?;
        let rev = held.as_ref().map(|(rev, _, _)| *rev);
        let Some(mut ledger) = change(held.map(|(_, doc, _)| parse(&doc))) else {
            return Ok(None);
        };
        ledger.clamp();
        let doc = serde_json::to_string(&ledger)?;
        if let Ok(new_rev) = store.put_ledger(session, rev, &doc, at_ms)? {
            return Ok(Some(new_rev));
        }
    }
    Err(StoreError::InvalidData(format!(
        "the ledger of session #{} kept changing",
        session.0
    )))
}

struct Notes {
    kind: SeedKind,
    from: SessionId,
    to: SessionId,
    brief: Option<String>,
    task: Option<String>,
    turns: Vec<TranscriptTurn>,
    /// The agent that asked, whose words the brief is.
    asked_by: Option<SessionId>,
}

fn write_notes(
    store: &dyn Store,
    notes: Notes,
    own_task: bool,
    at_ms: UnixMs,
) -> Result<Option<u64>, StoreError> {
    let source = source_view(store, notes.from)?;
    let seed = seed_text(
        &notes.kind,
        source.as_ref(),
        &notes.turns,
        notes.brief.as_deref().or(notes.task.as_deref()),
    );
    let copied = match source.as_ref().filter(|_| !own_task) {
        Some(view) => put_over(
            store,
            notes.to,
            |_| {
                let mut ledger = view.ledger.clone();
                if let Some(brief) = &notes.brief {
                    ledger.next = brief.clone();
                }
                Some(ledger)
            },
            at_ms,
        )?,
        None => None,
    };
    store.set_seed(notes.to, &seed, false, None, at_ms)?;
    crate::brain_wire::carry(store, notes.from, notes.to)?;
    if let Some(by) = notes.asked_by.filter(|_| notes.brief.is_some()) {
        crate::brain_wire::carry(store, by, notes.to)?;
    }
    Ok(copied)
}

fn mark_source(
    store: &dyn Store,
    from: SessionId,
    to: SessionId,
    kind: &str,
    at_ms: UnixMs,
) -> Result<Option<u64>, StoreError> {
    store.add_session_link(from, to, kind, at_ms)?;
    if kind != "handoff" {
        return Ok(None);
    }
    let patch = LedgerPatch {
        phase: Some(HANDED_OVER_PHASE.to_owned()),
        reason: Some(format!("handed off to session #{}", to.0)),
        ..LedgerPatch::default()
    };
    put_over(
        store,
        from,
        |held| {
            let mut ledger = held?;
            ledger.apply(&patch).ok()?;
            Some(ledger)
        },
        at_ms,
    )
}

async fn publish(shared: &Shared, session: SessionId, kind: &str, payload: serde_json::Value) {
    let event = NewEvent {
        topic: Topic::session(session),
        kind: kind.to_owned(),
        payload,
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, kind, "hand-off event could not be published");
    }
}

async fn notice(shared: &Shared, session: SessionId, message: String) {
    publish(
        shared,
        session,
        "turn.notice",
        serde_json::json!({ "message": message }),
    )
    .await;
}

async fn ledger_changed(shared: &Shared, session: SessionId, rev: Option<u64>) {
    if let Some(rev) = rev {
        publish(
            shared,
            session,
            "ledger.changed",
            serde_json::json!({ "session": session, "rev": rev }),
        )
        .await;
    }
}

async fn prepare(
    shared: &Shared,
    to: Option<SessionId>,
    project: ProjectId,
    title: Option<String>,
    settings: Option<SessionSettings>,
    origin: Option<String>,
) -> Result<SessionRow, IpcError> {
    let session = match to {
        Some(to) => to,
        None => match ACTOR
            .scope(None, call(shared, Request::CreateSession { project }))
            .await?
        {
            Reply::SessionCreated { session } => session.session.id,
            _ => return Err(unexpected("create session")),
        },
    };
    if let Some(origin) = origin {
        let fresh = to.is_none();
        blocking(&shared.store, move |s| {
            if s.session_origin(session)?.is_some() {
                return Ok(());
            }
            let origin = if fresh {
                origin
            } else {
                format!("handoff:{origin}")
            };
            if let Err(err) = s.put_session_origin(session, &origin) {
                if fresh {
                    s.delete_session(session)?;
                }
                return Err(err);
            }
            Ok(())
        })
        .await
        .map_err(|err| store_error(&err))?;
    }
    let patch = SessionPatch { title, settings };
    if patch.title.is_none() && patch.settings.is_none() {
        return blocking(&shared.store, move |s| s.session_row(session))
            .await
            .map_err(|err| store_error(&err));
    }
    match call(shared, Request::UpdateSession { session, patch }).await? {
        Reply::SessionUpdated { session } => Ok(session),
        _ => Err(unexpected("update session")),
    }
}

async fn start(
    shared: &Shared,
    row: &SessionRow,
    prompt: String,
    mode: AgentMode,
) -> Result<forge_core::agent::TurnId, IpcError> {
    let id = row.session.id;
    let mut turn = StartTurn::from_settings(id, prompt, &row.settings);
    turn.mode = mode;
    match call(shared, Request::StartTurn(turn)).await {
        Ok(Reply::TurnStarted { turn }) => Ok(turn),
        Ok(_) => Err(unexpected("start turn")),
        Err(err) => Err(IpcError {
            code: err.code,
            message: format!(
                "session #{} has the hand-off notes, but its turn did not start: {}; start it with forge_do(\"session.send\", {{\"session\": {}, \"text\": \"…\"}})",
                id.0, err.message, id.0
            ),
        }),
    }
}

fn not_a_person(actor: Option<SessionId>) -> bool {
    actor.is_some() || current_workflow().is_some() || current_device().is_some()
}

pub(crate) async fn handoff(shared: &Shared, spec: HandoffSpec) -> Result<Reply, IpcError> {
    let actor = current_actor();
    let person = crate::assistant_wire::by_the_person();
    let (from, to) = (spec.from, spec.to);
    let facts = match blocking(&shared.store, move |s| load(s, actor, person, from, to))
        .await
        .map_err(|err| store_error(&err))?
    {
        Ok(facts) => facts,
        Err(err) => return Err(err),
    };
    let caller_mode = match check(&facts, actor, true) {
        Ok(mode) => mode,
        Err(err) => return Ok(refused(err)),
    };
    let base = facts
        .target
        .as_ref()
        .map_or(&facts.source.settings, |target| &target.row.settings);
    let base = &with_pair_lead(shared, base).await;
    let mode = match allowed_mode(spec.mode, base.mode, caller_mode) {
        Ok(mode) => mode,
        Err(err) => return Ok(refused(err)),
    };
    let overrides = Overrides {
        engine: spec.engine,
        agent: spec.agent.clone(),
        model: spec.model.clone(),
    };
    let new_session = to.is_none();
    if !new_session && overrides.any() && not_a_person(actor) {
        return Ok(refused(SessionError::Refused(format!(
            "a hand-off by an agent, a workflow or a phone never changes the engine, agent or model of an existing session; that is `{SESSION_CONFIGURE}`, which the user allows on a card"
        ))));
    }
    let settings_mode = if new_session || spec.mode.is_some() {
        mode
    } else {
        base.mode
    };
    let settings = receiving_settings(base, &overrides, settings_mode, new_session);
    if overrides.any() && !engine_installed(shared, &settings).await? {
        return Ok(refused(SessionError::BadInput(
            "that engine or agent is not installed here; forge_read(\"engines\") lists them"
                .to_owned(),
        )));
    }
    let title = spec
        .title
        .clone()
        .or_else(|| new_session.then(|| facts.source.session.title.clone()));
    let wants_settings = new_session || overrides.any() || spec.mode.is_some();
    let turns = last_turns(shared, from).await?;
    let task = blocking(&shared.store, move |s| s.planner_card(from))
        .await
        .map_err(|err| store_error(&err))?
        .filter(|card| card.removed_ms.is_none())
        .and_then(|card| card.queued_brief)
        .filter(|brief| !brief.is_empty());
    let row = prepare(
        shared,
        to,
        facts.source.session.project,
        title,
        wants_settings.then_some(settings),
        facts.origin.clone(),
    )
    .await?;
    let target = row.session.id;
    let notes = Notes {
        kind: SeedKind::Handoff {
            from,
            title: facts.source.session.title.clone(),
        },
        from,
        to: target,
        brief: spec.brief.clone(),
        task: task.clone(),
        turns,
        asked_by: actor,
    };
    let at_ms = now_ms();
    let (copied, own_task) = blocking(&shared.store, move |s| {
        let own_task = has_own_task(s, target)?;
        Ok((write_notes(s, notes, own_task, at_ms)?, own_task))
    })
    .await
    .map_err(|err| store_error(&err))?;
    ledger_changed(shared, target, copied).await;
    let mut prompt = handoff_prompt(from, spec.brief.as_deref());
    if task.is_some() && !own_task {
        prompt = format!("{prompt}\n\n{}", task_note(target));
    }
    let turn = start(shared, &row, prompt, mode).await?;
    let marked = blocking(&shared.store, move |s| {
        mark_source(s, from, target, "handoff", at_ms)
    })
    .await
    .map_err(|err| store_error(&err))?;
    ledger_changed(shared, from, marked).await;
    notice(
        shared,
        from,
        format!(
            "handed off to session #{} \"{}\"",
            target.0, row.session.title
        ),
    )
    .await;
    notice(
        shared,
        target,
        format!(
            "hand-off from session #{} \"{}\"; this session starts from its notes",
            from.0, facts.source.session.title
        ),
    )
    .await;
    publish(
        shared,
        from,
        HANDED_OFF_KIND,
        serde_json::json!({ "session": from, "to": target }),
    )
    .await;
    Ok(Reply::Session {
        reply: SessionReply::HandedOff {
            to: target,
            created: new_session,
            turn: Some(turn),
        },
    })
}

pub(crate) async fn fork(
    shared: &Shared,
    session: SessionId,
    title: Option<String>,
    brief: Option<String>,
) -> Result<Reply, IpcError> {
    let actor = current_actor();
    let person = crate::assistant_wire::by_the_person();
    let facts = match blocking(&shared.store, move |s| {
        load(s, actor, person, session, None)
    })
    .await
    .map_err(|err| store_error(&err))?
    {
        Ok(facts) => facts,
        Err(err) => return Err(err),
    };
    let caller_mode = match check(&facts, actor, false) {
        Ok(mode) => mode,
        Err(err) => return Ok(refused(err)),
    };
    let base = &with_pair_lead(shared, &facts.source.settings).await;
    let mode = match allowed_mode(None, base.mode, caller_mode) {
        Ok(mode) => mode,
        Err(err) => return Ok(refused(err)),
    };
    let none = Overrides {
        engine: None,
        agent: None,
        model: None,
    };
    let settings = receiving_settings(base, &none, mode, true);
    let turns = last_turns(shared, session).await?;
    let row = prepare(
        shared,
        None,
        facts.source.session.project,
        title.or_else(|| Some(facts.source.session.title.clone())),
        Some(settings),
        facts.origin.clone(),
    )
    .await?;
    let target = row.session.id;
    let notes = Notes {
        kind: SeedKind::Fork { from: session },
        from: session,
        to: target,
        brief: brief.clone(),
        task: None,
        turns,
        asked_by: actor,
    };
    let at_ms = now_ms();
    let copied = blocking(&shared.store, move |s| write_notes(s, notes, false, at_ms))
        .await
        .map_err(|err| store_error(&err))?;
    ledger_changed(shared, target, copied).await;
    let turn = match &brief {
        Some(brief) => Some(start(shared, &row, fork_prompt(session, brief), mode).await?),
        None => None,
    };
    blocking(&shared.store, move |s| {
        mark_source(s, session, target, "fork", at_ms)
    })
    .await
    .map_err(|err| store_error(&err))?;
    notice(
        shared,
        session,
        format!(
            "forked into session #{} \"{}\"",
            target.0, row.session.title
        ),
    )
    .await;
    notice(
        shared,
        target,
        format!(
            "fork of session #{} \"{}\"; this session starts from its notes",
            session.0, facts.source.session.title
        ),
    )
    .await;
    Ok(Reply::Session {
        reply: SessionReply::Forked { to: target, turn },
    })
}
