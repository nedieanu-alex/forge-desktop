use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use forge_core::agent::{SessionPatch, SessionRow, SessionStatus, StartTurn, TurnId, TurnRow};
use forge_core::hydra::HeadRecord;
use forge_core::ipc::{IpcError, IpcErrorCode, Reply, Request};
use forge_core::ipc_m8::{CallRefusal, Column, PlannerCall, PlannerReply, RunId};
use forge_core::ipc_session::SessionReply;
use forge_core::ledger::{Ledger, LedgerLimits, LedgerPatch};
use forge_core::surface::approval::{
    APPROVAL_DECIDED, APPROVAL_EXPIRED, APPROVAL_REQUESTED, ApprovalView,
};
use forge_core::surface::handoff::HANDED_OFF_KIND;
use forge_core::surface::planner::{
    self as plan, BRIEF_MAX, CardFacts, DONE_BY_PERSON, DONE_BY_VERIFY, PAGE_CARDS,
    PLANNER_CARD_CHANGED, RANK_STEP, TITLE_MAX,
};
use forge_core::surface::verify::VERIFY_FINISHED;
use forge_core::views_m8::{
    Ask, CardDetail, CardRow, CardsPage, ChecksLine, Claim, GrantValue, TimelineItem, TreeNode,
};
use forge_core::{Event, NewEvent, ProjectId, SessionId, Topic, UnixMs, now_ms};
use forge_store::{LedgerRow, PlannerCardRecord, Store, StoreError, VerifyRunRecord};

use crate::hub::blocking;
use crate::server::{ConnectionState, Shared, handle_request, store_error};

const RUNS_READ: usize = 50;
const TIMELINE_TURNS: usize = 8;
const RETRY: Duration = Duration::from_secs(1);

type CallFuture<'a> = Pin<Box<dyn Future<Output = Result<Reply, IpcError>> + Send + 'a>>;

struct Live {
    open: Vec<TurnRow>,
    asks: Vec<ApprovalView>,
    now: UnixMs,
}

struct Gathered {
    row: SessionRow,
    turns: Vec<TurnRow>,
    heads: Vec<HeadRecord>,
    ledger: Ledger,
    updated_ms: Option<UnixMs>,
}

pub(crate) fn brief_flag(session: SessionId) -> String {
    format!("planner.brief_changed.{}", session.0)
}

pub(crate) fn brief_note(
    s: &dyn Store,
    session: SessionId,
    reads: bool,
) -> Result<Option<String>, StoreError> {
    if s.kv_get(&brief_flag(session))?
        .is_none_or(|flag| flag.is_empty())
    {
        return Ok(None);
    }
    if reads {
        return Ok(Some(plan::brief_changed_line(session)));
    }
    let brief = s.planner_card(session)?.and_then(|card| card.queued_brief);
    Ok(brief.map(|brief| {
        format!("[forge] The task brief changed since your last turn. It now says:\n{brief}")
    }))
}

fn unexpected(what: &str) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: format!("{what} got an unexpected reply"),
    }
}

fn refused(err: CallRefusal) -> PlannerReply {
    PlannerReply::Refused(err)
}

fn no_card(session: SessionId) -> CallRefusal {
    CallRefusal::NotFound {
        what: format!("a Planner card for session #{}", session.0),
    }
}

fn invalid(field: &str, why: impl Into<String>) -> CallRefusal {
    CallRefusal::Invalid {
        field: field.to_owned(),
        why: why.into(),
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

fn topic_id(topic: &Topic, prefix: &str) -> Option<i64> {
    topic.as_str().strip_prefix(prefix)?.parse().ok()
}

fn count_u8(n: usize) -> u8 {
    u8::try_from(n).unwrap_or(u8::MAX)
}

fn gather(
    s: &dyn Store,
    session: SessionId,
    ledger: Option<LedgerRow>,
) -> Result<Gathered, StoreError> {
    let updated_ms = ledger.as_ref().map(|(_, _, at_ms)| *at_ms);
    let mut ledger = ledger
        .and_then(|(_, doc, _)| serde_json::from_str::<Ledger>(&doc).ok())
        .unwrap_or_default();
    ledger.clamp();
    Ok(Gathered {
        row: s.session_row(session)?,
        turns: s.turns(session)?,
        heads: s.heads(session)?,
        ledger,
        updated_ms,
    })
}

fn card_row(
    card: &PlannerCardRecord,
    found: &Gathered,
    live: &Live,
    runs: &[VerifyRunRecord],
) -> CardRow {
    let session = card.session;
    let running_in = |id: SessionId| live.open.iter().any(|turn| turn.session == id);
    let open_heads = found
        .heads
        .iter()
        .filter(|head| head.closed_ms.is_none())
        .count();
    let running_heads = found
        .heads
        .iter()
        .filter(|head| running_in(head.session))
        .count();
    let ask = live.asks.iter().find(|view| {
        view.asker.session == session
            || view
                .asker
                .head
                .as_ref()
                .is_some_and(|head| head.lead == session)
    });
    let facts = CardFacts {
        plan_waiting: found.row.status == SessionStatus::PlanWaiting,
        asks: ask.is_some(),
        running: running_in(session) || running_heads > 0,
        done: card.done_ms.is_some(),
        claimed: card.claimed_ms.is_some(),
        had_turn: !found.turns.is_empty(),
    };
    let tokens = found.turns.iter().fold(0u64, |sum, turn| {
        sum.saturating_add(turn.input_tokens.unwrap_or(0))
            .saturating_add(turn.output_tokens.unwrap_or(0))
    });
    let checks = runs
        .iter()
        .filter(|run| run.session == Some(session))
        .max_by_key(|run| run.id)
        .map(|run| ChecksLine {
            run: RunId(run.id),
            passed: run.passed.unwrap_or(0),
            failed: run.failed.unwrap_or(0),
            total: run.total.unwrap_or(0),
            finished_ms: run.finished_ms,
        });
    CardRow {
        session,
        project: card.project,
        title: found.row.session.title.clone(),
        column: plan::column(facts),
        rank: card.rank,
        agent: plan::agent_label(&found.row),
        worktree: None,
        heads: (count_u8(running_heads), count_u8(open_heads)),
        meta: plan::card_meta(&found.row, found.turns.len()),
        tokens,
        ask: ask.map(|view| Ask {
            approval: view.id,
            what: view.intent.what.clone(),
        }),
        claim: card.claimed_ms.map(|at_ms| Claim {
            at_ms,
            by: plan::claimed_by(session),
        }),
        checks,
        days_left: card.done_ms.map(|done| plan::days_left(done, live.now)),
        brief: card.queued_brief.as_deref().is_some_and(|b| !b.is_empty()),
        steps: found.ledger.progress(),
        next: (!found.ledger.steps.is_empty())
            .then(|| found.ledger.current_step().map(str::to_owned))
            .flatten(),
        result: card
            .done_ms
            .and(Some(found.ledger.result.clone()))
            .filter(|result| !result.is_empty()),
    }
}

fn detail(mut card: CardRow, brief: Option<String>, found: &Gathered, live: &Live) -> CardDetail {
    card.result = Some(found.ledger.result.clone()).filter(|result| !result.is_empty());
    let running_in = |id: SessionId| live.open.iter().any(|turn| turn.session == id);
    let lead_phase = if running_in(card.session) {
        "running"
    } else if found.row.status == SessionStatus::PlanWaiting {
        "plan waiting"
    } else {
        "idle"
    };
    let mut tree = vec![TreeNode {
        depth: 0,
        label: format!("lead #{}", card.session.0),
        phase: lead_phase.to_owned(),
    }];
    for head in &found.heads {
        let phase = if head.closed_ms.is_some() {
            "closed"
        } else if running_in(head.session) {
            "running"
        } else {
            "idle"
        };
        tree.push(TreeNode {
            depth: 1,
            label: format!("head {}, {}", head.slug.as_str(), head.role.as_str()),
            phase: phase.to_owned(),
        });
    }
    let skip = found.turns.len().saturating_sub(TIMELINE_TURNS);
    let timeline = found
        .turns
        .iter()
        .skip(skip)
        .map(|turn| TimelineItem {
            at_ms: turn.started_ms,
            text: plan::turn_line(turn.n, turn.mode, turn.outcome.as_ref()),
        })
        .collect();
    CardDetail {
        card,
        tree,
        timeline,
        log: Vec::new(),
        brief: brief.filter(|brief| !brief.is_empty()),
        steps: found.ledger.steps.clone(),
        note: found.ledger.note.clone(),
        updated_ms: found.updated_ms,
    }
}

fn live(s: &dyn Store, asks: Vec<ApprovalView>, now: UnixMs) -> Result<Live, StoreError> {
    Ok(Live {
        open: s.open_turns()?,
        asks,
        now,
    })
}

fn one(
    s: &dyn Store,
    session: SessionId,
    asks: Vec<ApprovalView>,
    now: UnixMs,
) -> Result<Option<(CardRow, bool)>, StoreError> {
    let Some(card) = s.planner_card(session)? else {
        return Ok(None);
    };
    let live = live(s, asks, now)?;
    let runs = s.verify_runs(card.project, RUNS_READ)?;
    let found = gather(s, session, s.ledger(session)?)?;
    Ok(Some((
        card_row(&card, &found, &live, &runs),
        card.removed_ms.is_some(),
    )))
}

fn board(
    s: &dyn Store,
    projects: &[ProjectId],
    live: &Live,
) -> Result<Vec<(CardRow, Option<UnixMs>)>, StoreError> {
    let mut rows = Vec::new();
    for project in projects {
        let runs = s.verify_runs(*project, RUNS_READ)?;
        let mut ledgers: HashMap<SessionId, LedgerRow> =
            s.planner_ledgers(*project)?.into_iter().collect();
        for card in s.planner_cards(*project)? {
            if card.removed_ms.is_some() {
                continue;
            }
            let found = match gather(s, card.session, ledgers.remove(&card.session)) {
                Ok(found) => found,
                Err(StoreError::NotFound(_)) => continue,
                Err(err) => return Err(err),
            };
            rows.push((card_row(&card, &found, live, &runs), card.done_ms));
        }
    }
    Ok(rows)
}

fn next_rank(s: &dyn Store, project: ProjectId) -> Result<i64, StoreError> {
    Ok(s.planner_cards(project)?
        .iter()
        .map(|card| card.rank)
        .max()
        .map_or(RANK_STEP, |top| top.saturating_add(RANK_STEP)))
}

fn place(
    s: &dyn Store,
    mut card: PlannerCardRecord,
    before: Option<SessionId>,
    to_end: bool,
) -> Result<Result<(), CallRefusal>, StoreError> {
    if to_end {
        let others = s
            .planner_cards(card.project)?
            .into_iter()
            .filter(|other| other.session != card.session)
            .map(|other| other.rank)
            .max();
        card.rank = others.map_or(RANK_STEP, |top| top.saturating_add(RANK_STEP));
    }
    let Some(before) = before else {
        s.put_planner_card(&card)?;
        return Ok(Ok(()));
    };
    let moved = card.session;
    let mut order: Vec<PlannerCardRecord> = s
        .planner_cards(card.project)?
        .into_iter()
        .filter(|other| other.session != moved)
        .collect();
    let Some(at) = order.iter().position(|other| other.session == before) else {
        return Ok(Err(CallRefusal::NotFound {
            what: format!("card #{} on this project's board", before.0),
        }));
    };
    order.insert(at, card);
    for (index, mut entry) in order.into_iter().enumerate() {
        let rank = RANK_STEP.saturating_mul(i64::try_from(index + 1).unwrap_or(i64::MAX));
        if entry.rank != rank || entry.session == moved {
            entry.rank = rank;
            s.put_planner_card(&entry)?;
        }
    }
    Ok(Ok(()))
}

async fn changed(shared: &Shared, row: &CardRow, removed: bool) {
    let event = NewEvent {
        topic: Topic::project(row.project),
        kind: PLANNER_CARD_CHANGED.to_owned(),
        payload: plan::changed_payload(row, removed),
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, "planner card event could not be published");
    }
}

async fn current(
    shared: &Shared,
    session: SessionId,
) -> Result<Option<(CardRow, bool)>, StoreError> {
    let asks = shared.approvals.list(None);
    let now = now_ms();
    blocking(&shared.store, move |s| one(s, session, asks, now)).await
}

async fn announce(shared: &Shared, session: SessionId) -> Result<Option<CardRow>, IpcError> {
    let found = current(shared, session)
        .await
        .map_err(|err| store_error(&err))?;
    match found {
        Some((row, removed)) => {
            changed(shared, &row, removed).await;
            Ok(Some(row))
        }
        None => Ok(None),
    }
}

async fn readable(shared: &Shared, actor: Option<SessionId>) -> Result<Vec<ProjectId>, IpcError> {
    let projects = blocking(&shared.store, crate::assistant_wire::listed)
        .await
        .map_err(|err| store_error(&err))?;
    let ids = projects.into_iter().map(|project| project.id);
    let Some(me) = actor else {
        return Ok(ids.collect());
    };
    let own = blocking(&shared.store, move |s| s.session_row(me))
        .await
        .map_err(|err| store_error(&err))?
        .session
        .project;
    let grant = crate::grants_wire::session_grant(shared, me, own)
        .await
        .map_err(|err| store_error(&err))?;
    let reads = matches!(grant, GrantValue::Read | GrantValue::Write);
    Ok(ids.filter(|id| *id == own || reads).collect())
}

struct CardsQuery {
    project: ProjectId,
    all: bool,
    column: Option<Column>,
    older: bool,
    cursor: Option<String>,
}

async fn cards(
    shared: &Shared,
    actor: Option<SessionId>,
    query: CardsQuery,
) -> Result<PlannerReply, IpcError> {
    let offset = match query.cursor.as_deref().map(str::parse::<usize>) {
        None => 0,
        Some(Ok(offset)) => offset,
        Some(Err(_)) => {
            return Ok(refused(invalid(
                "cursor",
                "pass the more cursor of the last page as it was",
            )));
        }
    };
    let projects = if query.all {
        readable(shared, actor).await?
    } else {
        vec![query.project]
    };
    let asks = shared.approvals.list(None);
    let now = now_ms();
    let rows = blocking(&shared.store, move |s| {
        let live = live(s, asks, now)?;
        board(s, &projects, &live)
    })
    .await
    .map_err(|err| store_error(&err))?;
    let mut hidden_done = 0u32;
    let mut shown = Vec::new();
    for (row, done_ms) in rows {
        let old =
            row.column == Column::Done && done_ms.is_some_and(|done| plan::done_hidden(done, now));
        if old && !query.older {
            hidden_done = hidden_done.saturating_add(1);
            continue;
        }
        if (query.older && !old) || query.column.is_some_and(|column| column != row.column) {
            continue;
        }
        shown.push(row);
    }
    shown.sort_by_key(|row| plan::column_order(row.column));
    let end = offset.saturating_add(PAGE_CARDS);
    let cursor = (shown.len() > end).then(|| end.to_string());
    let cards = shown.into_iter().skip(offset).take(PAGE_CARDS).collect();
    Ok(PlannerReply::Cards(CardsPage {
        cards,
        hidden_done,
        cursor,
    }))
}

async fn card(shared: &Shared, session: SessionId) -> Result<PlannerReply, IpcError> {
    let asks = shared.approvals.list(None);
    let now = now_ms();
    let found = blocking(&shared.store, move |s| {
        let Some(card) = s.planner_card(session)? else {
            return Ok(None);
        };
        let live = live(s, asks, now)?;
        let runs = s.verify_runs(card.project, RUNS_READ)?;
        let found = gather(s, session, s.ledger(session)?)?;
        let row = card_row(&card, &found, &live, &runs);
        Ok(Some(detail(row, card.queued_brief.clone(), &found, &live)))
    })
    .await
    .map_err(|err| store_error(&err))?;
    Ok(match found {
        Some(detail) => PlannerReply::Card(Box::new(detail)),
        None => refused(no_card(session)),
    })
}

async fn start_turn(
    shared: &Shared,
    session: SessionId,
    prompt: String,
) -> Result<TurnId, IpcError> {
    let row = blocking(&shared.store, move |s| s.session_row(session))
        .await
        .map_err(|err| store_error(&err))?;
    let turn = StartTurn::from_settings(session, prompt, &row.settings);
    match call(shared, Request::StartTurn(turn)).await? {
        Reply::TurnStarted { turn } => Ok(turn),
        _ => Err(unexpected("start turn")),
    }
}

struct NewTask {
    project: ProjectId,
    title: String,
    brief: String,
    start: bool,
}

/// What an agent writes for another chat takes its mark there.
async fn carry_mark(
    shared: &Shared,
    actor: Option<SessionId>,
    to: SessionId,
) -> Result<(), IpcError> {
    let Some(from) = actor else {
        return Ok(());
    };
    blocking(&shared.store, move |s| {
        crate::brain_wire::carry(s, from, to)
    })
    .await
    .map_err(|err| store_error(&err))
}

async fn create(
    shared: &Shared,
    actor: Option<SessionId>,
    task: NewTask,
) -> Result<PlannerReply, IpcError> {
    let title = task.title.trim().to_owned();
    let brief = task.brief.trim().to_owned();
    if title.is_empty() || title.chars().count() > TITLE_MAX {
        return Ok(refused(invalid(
            "title",
            format!("say what the task is in 1 to {TITLE_MAX} characters"),
        )));
    }
    if brief.is_empty() {
        return Ok(refused(invalid("brief", "tell the new session what to do")));
    }
    if brief.len() > BRIEF_MAX {
        return Ok(refused(CallRefusal::TooLarge {
            what: "the brief".to_owned(),
            max_bytes: u64::try_from(BRIEF_MAX).unwrap_or(u64::MAX),
        }));
    }
    let project = task.project;
    let session = match call(shared, Request::CreateSession { project }).await? {
        Reply::SessionCreated { session } => session.session.id,
        _ => return Err(unexpected("create session")),
    };
    carry_mark(shared, actor, session).await?;
    let patch = SessionPatch {
        title: Some(title),
        settings: None,
    };
    match call(shared, Request::UpdateSession { session, patch }).await? {
        Reply::SessionUpdated { .. } => {}
        _ => return Err(unexpected("name session")),
    }
    let queued = brief.clone();
    let created_by = plan::origin(actor);
    blocking(&shared.store, move |s| {
        let rank = next_rank(s, project)?;
        s.put_planner_card(&PlannerCardRecord {
            session,
            project,
            rank,
            queued_brief: Some(queued),
            created_by,
            claimed_ms: None,
            done_ms: None,
            done_by: None,
            removed_ms: None,
        })
    })
    .await
    .map_err(|err| store_error(&err))?;
    announce(shared, session).await?;
    let turn = if task.start {
        Some(start_turn(shared, session, plan::task_prompt(actor, &brief)).await?)
    } else {
        None
    };
    Ok(PlannerReply::Created { session, turn })
}

async fn load(shared: &Shared, session: SessionId) -> Result<Option<PlannerCardRecord>, IpcError> {
    blocking(&shared.store, move |s| s.planner_card(session))
        .await
        .map_err(|err| store_error(&err))
}

async fn may_write_result(
    shared: &Shared,
    actor: Option<SessionId>,
    session: SessionId,
) -> Result<bool, IpcError> {
    let Some(me) = actor else {
        return Ok(true);
    };
    if me == session {
        return Ok(true);
    }
    let head = blocking(&shared.store, move |s| s.head_by_session(me))
        .await
        .map_err(|err| store_error(&err))?;
    Ok(head.is_some_and(|head| head.lead == session))
}

async fn write_result(shared: &Shared, session: SessionId, result: String) -> Result<(), IpcError> {
    let patch = LedgerPatch {
        result: Some(result),
        ..LedgerPatch::default()
    };
    match crate::ledger_wire::patch_ledger(shared, session, None, patch).await? {
        Reply::Session {
            reply: SessionReply::LedgerPatched { .. },
        } => Ok(()),
        _ => Err(unexpected("write the result")),
    }
}

async fn brief(
    shared: &Shared,
    actor: Option<SessionId>,
    session: SessionId,
    brief: String,
    was: Option<String>,
) -> Result<PlannerReply, IpcError> {
    let brief = brief.trim().to_owned();
    if brief.is_empty() {
        return Ok(refused(invalid("brief", "say what the task is")));
    }
    if brief.len() > BRIEF_MAX {
        return Ok(refused(CallRefusal::TooLarge {
            what: "the brief".to_owned(),
            max_bytes: u64::try_from(BRIEF_MAX).unwrap_or(u64::MAX),
        }));
    }
    let Some(card) = load(shared, session).await? else {
        return Ok(refused(no_card(session)));
    };
    if card.removed_ms.is_some() {
        return Ok(refused(invalid(
            "session",
            format!(
                "card #{} is off the board; planner.card.remove with restore: true puts it back",
                session.0
            ),
        )));
    }
    carry_mark(shared, actor, session).await?;
    let tell = actor != Some(session);
    let changed = card.queued_brief.as_deref() != Some(brief.as_str());
    let saved = blocking(&shared.store, move |s| {
        if !s.set_planner_brief(session, was.as_deref(), &brief)? {
            return Ok(false);
        }
        if tell && changed && !s.turns(session)?.is_empty() {
            s.kv_set(&brief_flag(session), "1")?;
        }
        Ok(true)
    })
    .await
    .map_err(|err| store_error(&err))?;
    if !saved {
        return Ok(refused(invalid(
            "was",
            "the brief changed since you read it; read planner.card and try again",
        )));
    }
    announce(shared, session).await?;
    Ok(PlannerReply::Briefed { session })
}

async fn move_card(
    shared: &Shared,
    actor: Option<SessionId>,
    session: SessionId,
    to: Option<Column>,
    before: Option<SessionId>,
    to_end: bool,
    result: Option<String>,
) -> Result<PlannerReply, IpcError> {
    let Some(mut card) = load(shared, session).await? else {
        return Ok(refused(no_card(session)));
    };
    if before == Some(session) {
        return Ok(refused(invalid(
            "before",
            "name another card to put this one before",
        )));
    }
    if let Some(result) = &result {
        if to != Some(Column::Review) {
            return Ok(refused(invalid(
                "result",
                "goes with a claim: to review; leave it out otherwise",
            )));
        }
        if result.chars().count() > LedgerLimits::RESULT {
            return Ok(refused(invalid(
                "result",
                format!("is one line of at most {} characters", LedgerLimits::RESULT),
            )));
        }
        if !may_write_result(shared, actor, session).await? {
            return Ok(refused(invalid(
                "result",
                format!(
                    "only session #{} or the user writes its result; leave out result",
                    session.0
                ),
            )));
        }
    }
    let now = now_ms();
    let mut claimed = false;
    match to {
        None => {}
        Some(Column::Review) => {
            card.claimed_ms = Some(now);
            card.done_ms = None;
            card.done_by = None;
            claimed = true;
        }
        Some(Column::Queued) => {
            card.claimed_ms = None;
            card.done_ms = None;
            card.done_by = None;
        }
        Some(Column::Done) => {
            if actor.is_some() {
                return Ok(refused(plan::done_refusal(session)));
            }
            card.done_ms = Some(now);
            card.done_by = Some(DONE_BY_PERSON.to_owned());
        }
        Some(Column::NeedsYou | Column::Running) => {
            return Ok(refused(invalid(
                "to",
                "needs you and running follow the session; move a card to review, queued or done",
            )));
        }
    }
    if let Err(why) = blocking(&shared.store, move |s| place(s, card, before, to_end))
        .await
        .map_err(|err| store_error(&err))?
    {
        return Ok(refused(why));
    }
    if let Some(result) = result {
        write_result(shared, session, result).await?;
    }
    let Some(row) = announce(shared, session).await? else {
        return Ok(refused(no_card(session)));
    };
    if claimed
        && actor.is_some()
        && let Err(err) = crate::verify_wire::start(shared, session).await
    {
        tracing::debug!(session = session.0, error = %err.message, "no check run after the claim");
    }
    Ok(PlannerReply::Moved {
        session,
        column: row.column,
        rank: row.rank,
    })
}

async fn start(
    shared: &Shared,
    actor: Option<SessionId>,
    session: SessionId,
) -> Result<PlannerReply, IpcError> {
    let (card, turns) = blocking(&shared.store, move |s| {
        Ok((s.planner_card(session)?, s.turns(session)?.len()))
    })
    .await
    .map_err(|err| store_error(&err))?;
    let Some(card) = card else {
        return Ok(refused(no_card(session)));
    };
    if turns > 0 {
        return Ok(refused(invalid(
            "session",
            format!(
                "task #{} has started already; send it more work with session.send",
                session.0
            ),
        )));
    }
    let Some(brief) = card.queued_brief else {
        return Ok(refused(invalid(
            "session",
            format!(
                "card #{} has no queued brief; send its session work with session.send",
                session.0
            ),
        )));
    };
    carry_mark(shared, actor, session).await?;
    let turn = start_turn(shared, session, plan::task_prompt(actor, &brief)).await?;
    Ok(PlannerReply::Started { session, turn })
}

async fn stop(
    shared: &Shared,
    actor: Option<SessionId>,
    session: SessionId,
) -> Result<PlannerReply, IpcError> {
    let facts = blocking(&shared.store, move |s| {
        match s.session_row(session) {
            Ok(_) => {}
            Err(StoreError::NotFound(_)) => return Ok(None),
            Err(err) => return Err(err),
        }
        let mine = match actor {
            Some(me) => {
                me == session
                    || s.head_by_session(me)?
                        .is_some_and(|head| head.lead == session)
            }
            None => false,
        };
        let heads = s.heads(session)?;
        let turns: Vec<TurnId> = s
            .open_turns()?
            .into_iter()
            .filter(|turn| {
                turn.session == session || heads.iter().any(|head| head.session == turn.session)
            })
            .map(|turn| turn.id)
            .collect();
        Ok(Some((mine, turns)))
    })
    .await
    .map_err(|err| store_error(&err))?;
    let Some((mine, turns)) = facts else {
        return Ok(refused(CallRefusal::NotFound {
            what: format!("session #{}", session.0),
        }));
    };
    if mine {
        return Ok(refused(plan::own_stop_refusal(session)));
    }
    for turn in turns {
        match call(shared, Request::InterruptTurn { turn }).await? {
            Reply::TurnInterrupted => {}
            _ => return Err(unexpected("stop turn")),
        }
    }
    Ok(PlannerReply::Stopped { session })
}

async fn done(
    shared: &Shared,
    actor: Option<SessionId>,
    session: SessionId,
) -> Result<PlannerReply, IpcError> {
    if actor.is_some() {
        return Ok(refused(plan::done_refusal(session)));
    }
    let Some(card) = load(shared, session).await? else {
        return Ok(refused(no_card(session)));
    };
    let card = PlannerCardRecord {
        done_ms: Some(now_ms()),
        done_by: Some(DONE_BY_PERSON.to_owned()),
        ..card
    };
    blocking(&shared.store, move |s| s.put_planner_card(&card))
        .await
        .map_err(|err| store_error(&err))?;
    announce(shared, session).await?;
    Ok(PlannerReply::Done { session })
}

async fn remove(
    shared: &Shared,
    session: SessionId,
    restore: bool,
) -> Result<PlannerReply, IpcError> {
    let Some(card) = load(shared, session).await? else {
        return Ok(refused(no_card(session)));
    };
    let card = PlannerCardRecord {
        removed_ms: if restore { None } else { Some(now_ms()) },
        ..card
    };
    blocking(&shared.store, move |s| s.put_planner_card(&card))
        .await
        .map_err(|err| store_error(&err))?;
    announce(shared, session).await?;
    Ok(PlannerReply::Removed {
        session,
        restored: restore,
    })
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: PlannerCall,
) -> Result<Reply, IpcError> {
    let reply = match call {
        PlannerCall::Cards {
            project,
            all,
            column,
            older,
            cursor,
        } => {
            let query = CardsQuery {
                project,
                all,
                column,
                older,
                cursor,
            };
            cards(shared, actor, query).await?
        }
        PlannerCall::Card { session } => card(shared, session).await?,
        PlannerCall::Create {
            project,
            title,
            brief,
            start,
        } => {
            let task = NewTask {
                project,
                title,
                brief,
                start,
            };
            create(shared, actor, task).await?
        }
        PlannerCall::Move {
            session,
            to,
            before,
            to_end,
            result,
        } => move_card(shared, actor, session, to, before, to_end, result).await?,
        PlannerCall::Brief {
            session,
            brief: text,
            was,
        } => brief(shared, actor, session, text, was).await?,
        PlannerCall::Start { session } => start(shared, actor, session).await?,
        PlannerCall::Stop { session } => stop(shared, actor, session).await?,
        PlannerCall::Done { session } => done(shared, actor, session).await?,
        PlannerCall::Remove { session, restore } => remove(shared, session, restore).await?,
    };
    Ok(Reply::Planner { reply })
}

fn passes_after_claim(card: &PlannerCardRecord, run: &VerifyRunRecord) -> bool {
    card.done_ms.is_none()
        && card
            .claimed_ms
            .is_some_and(|claimed| run.started_ms >= claimed)
        && run.finished_ms.is_some()
        && run.failed == Some(0)
        && run.total.is_some_and(|total| total > 0)
        && run.passed == run.total
}

async fn touch(shared: &Shared, session: SessionId) {
    let asks = shared.approvals.list(None);
    let now = now_ms();
    let found = blocking(&shared.store, move |s| {
        let owner = match s.head_by_session(session)? {
            Some(head) => head.lead,
            None => session,
        };
        one(s, owner, asks, now)
    })
    .await;
    match found {
        Ok(Some((row, false))) => changed(shared, &row, false).await,
        Ok(_) => {}
        Err(err) => tracing::warn!(%err, session = session.0, "planner card could not be read"),
    }
}

async fn first_turn(shared: &Shared, session: SessionId) {
    let made = blocking(&shared.store, move |s| {
        if s.planner_card(session)?.is_some() || s.head_by_session(session)?.is_some() {
            return Ok(());
        }
        let project = s.session_row(session)?.session.project;
        let rank = next_rank(s, project)?;
        let created_by = s
            .session_origin(session)?
            .unwrap_or_else(|| DONE_BY_PERSON.to_owned());
        s.put_planner_card(&PlannerCardRecord {
            session,
            project,
            rank,
            queued_brief: None,
            created_by,
            claimed_ms: None,
            done_ms: None,
            done_by: None,
            removed_ms: None,
        })
    })
    .await;
    if let Err(err) = made {
        tracing::warn!(%err, session = session.0, "planner card could not be created");
    }
}

pub(crate) fn has_own_task(s: &dyn Store, session: SessionId) -> Result<bool, StoreError> {
    Ok(s.planner_card(session)?.is_some_and(|card| {
        card.removed_ms.is_none() && card.queued_brief.is_some_and(|brief| !brief.is_empty())
    }))
}

async fn handed_off(shared: &Shared, from: SessionId, to: SessionId) {
    let now = now_ms();
    let moved = blocking(&shared.store, move |s| {
        let Some(source) = s.planner_card(from)? else {
            return Ok(false);
        };
        if source.removed_ms.is_some() || has_own_task(s, to)? {
            return Ok(false);
        }
        let project = s.session_row(to)?.session.project;
        s.put_planner_card(&PlannerCardRecord {
            session: to,
            project,
            rank: source.rank,
            queued_brief: source.queued_brief.clone(),
            created_by: source.created_by.clone(),
            claimed_ms: None,
            done_ms: None,
            done_by: None,
            removed_ms: None,
        })?;
        s.put_planner_card(&PlannerCardRecord {
            removed_ms: Some(now),
            ..source
        })?;
        Ok(true)
    })
    .await;
    match moved {
        Ok(true) => {
            if let Err(err) = announce(shared, from).await {
                tracing::warn!(error = %err.message, "planner hand-off event failed");
            }
            touch(shared, to).await;
        }
        Ok(false) => {}
        Err(err) => tracing::warn!(%err, "planner card could not follow the hand-off"),
    }
}

async fn verified(shared: &Shared, project: ProjectId, run: i64) {
    let now = now_ms();
    let done = blocking(&shared.store, move |s| {
        let Some(run) = s
            .verify_runs(project, RUNS_READ)?
            .into_iter()
            .find(|found| found.id == run)
        else {
            return Ok(None);
        };
        let Some(session) = run.session else {
            return Ok(None);
        };
        let Some(card) = s.planner_card(session)? else {
            return Ok(None);
        };
        if !passes_after_claim(&card, &run) {
            return Ok(None);
        }
        s.put_planner_card(&PlannerCardRecord {
            done_ms: Some(now),
            done_by: Some(DONE_BY_VERIFY.to_owned()),
            ..card
        })?;
        Ok(Some(session))
    })
    .await;
    match done {
        Ok(Some(session)) => touch(shared, session).await,
        Ok(None) => {}
        Err(err) => tracing::warn!(%err, "planner could not read the check run"),
    }
}

async fn watch(shared: &Shared, event: &Event) {
    let session = topic_id(&event.topic, "session:").map(SessionId);
    match event.kind.as_str() {
        "turn.started" => {
            let Some(session) = session else { return };
            if event.payload.get("n").and_then(serde_json::Value::as_u64) == Some(1) {
                first_turn(shared, session).await;
            }
            touch(shared, session).await;
        }
        "turn.ended" | "ledger.changed" => {
            if let Some(session) = session {
                touch(shared, session).await;
            }
        }
        HANDED_OFF_KIND => {
            let to = event
                .payload
                .get("to")
                .and_then(serde_json::Value::as_i64)
                .map(SessionId);
            if let (Some(from), Some(to)) = (session, to) {
                handed_off(shared, from, to).await;
            }
        }
        VERIFY_FINISHED => {
            let project = topic_id(&event.topic, "project:").map(ProjectId);
            let run = event.payload.get("run").and_then(serde_json::Value::as_i64);
            if let (Some(project), Some(run)) = (project, run) {
                verified(shared, project, run).await;
            }
        }
        APPROVAL_REQUESTED | APPROVAL_DECIDED | APPROVAL_EXPIRED => {
            let asker = event
                .payload
                .pointer("/approval/asker/session")
                .and_then(serde_json::Value::as_i64)
                .map(SessionId);
            if let Some(asker) = asker {
                touch(shared, asker).await;
            }
        }
        _ => {}
    }
}

pub(crate) fn spawn_watcher(shared: &Arc<Shared>) {
    let after = match shared.store.last_event_seq() {
        Ok(after) => after,
        Err(err) => {
            tracing::warn!(%err, "planner watcher could not start");
            return;
        }
    };
    let hub = Arc::clone(&shared.hub);
    let weak = Arc::downgrade(shared);
    tokio::spawn(async move {
        let mut events = match hub.subscribe(after, None).await {
            Ok(events) => events,
            Err(err) => {
                tracing::warn!(%err, "planner watcher could not subscribe");
                return;
            }
        };
        drop(hub);
        while let Some(next) = events.next().await {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            match next {
                Ok(event) => watch(&shared, &event).await,
                Err(err) => {
                    tracing::warn!(%err, "planner watcher could not read an event");
                    tokio::time::sleep(RETRY).await;
                }
            }
        }
    });
}
