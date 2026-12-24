use std::collections::HashSet;
use std::sync::{Arc, Weak};
use std::time::Duration;

use forge_core::agent::{SessionRow, StartTurn};
use forge_core::alone::{
    ALONE_CHANGED, Alone, AloneEnd, AloneFacts, AloneReport, AloneStep, CARD_WAIT_MS, REPORT_CHARS,
    SetAside, Used, Wake, five_hours,
};
use forge_core::engine::{EngineErrorKind, TurnEnd};
use forge_core::ipc::{IpcError, Reply};
use forge_core::ipc_session::{AssistantWork, SessionError, SessionReply};
use forge_core::settings::{ASSISTANT_STOP_AT, KEEP_AWAKE};
use forge_core::surface::approval::ApprovalId;
use forge_core::surface::assistant::{HIS_ONLY, wake_prompt};
use forge_core::{NewEvent, SessionId, Topic, UnixMs, now_ms};
use forge_store::{Store, StoreError};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::broadcast::error::RecvError;

use crate::assistant_wire::{self, by_the_person};
use crate::hub::blocking;
use crate::server::{Shared, refused, store_error};
use crate::surface_wire::current_actor;
use crate::turns::TurnError;

const ALONE_KEY: &str = "assistant.alone";
const REPORT_KEY: &str = "assistant.report";
const TICK: Duration = Duration::from_secs(20);
const QUEUE_GRACE: Duration = Duration::from_millis(400);
const USAGE_AGE_MS: UnixMs = 5 * 60_000;
const NOTHING_SAID: &str = "He ended without a report.";

static WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static WAKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn kept<T: DeserializeOwned>(s: &dyn Store, key: &str) -> Result<Option<T>, StoreError> {
    let raw = s.kv_get(key)?;
    Ok(raw
        .filter(|raw| !raw.is_empty())
        .and_then(|raw| serde_json::from_str(&raw).ok()))
}

fn keep<T: Serialize>(s: &dyn Store, key: &str, value: Option<&T>) -> Result<(), StoreError> {
    let text = value
        .and_then(|value| serde_json::to_string(value).ok())
        .unwrap_or_default();
    s.kv_set(key, &text)
}

pub(crate) fn load(s: &dyn Store) -> Result<Option<Alone>, StoreError> {
    kept(s, ALONE_KEY)
}

pub(crate) fn report(s: &dyn Store) -> Result<Option<AloneReport>, StoreError> {
    kept(s, REPORT_KEY)
}

async fn change<T: Send + 'static>(
    shared: &Shared,
    edit: impl FnOnce(&mut Alone) -> T + Send + 'static,
) -> Result<Option<(Alone, T)>, StoreError> {
    let _write = WRITES.lock().await;
    let changed = blocking(&shared.store, move |s| {
        let Some(mut alone) = load(s)? else {
            return Ok(None);
        };
        let done = edit(&mut alone);
        keep(s, ALONE_KEY, Some(&alone))?;
        Ok(Some((alone, done)))
    })
    .await?;
    if let Some((alone, _)) = &changed {
        announce(shared, Some(alone)).await;
    }
    Ok(changed)
}

async fn announce(shared: &Shared, alone: Option<&Alone>) {
    let event = NewEvent {
        topic: Topic::daemon(),
        kind: ALONE_CHANGED.to_owned(),
        payload: serde_json::json!({
            "on": alone.is_some(),
            "held_until_ms": alone.and_then(|alone| alone.held_until_ms),
            "aside": alone.map_or(0, |alone| alone.aside.len()),
        }),
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, "working alone could not be announced");
    }
}

fn reply(reply: SessionReply) -> Reply {
    Reply::Session { reply }
}

fn not_his() -> Reply {
    refused(SessionError::Refused(HIS_ONLY.to_owned()))
}

async fn is_him(shared: &Shared) -> Result<bool, StoreError> {
    let Some(actor) = current_actor() else {
        return Ok(by_the_person());
    };
    let his = blocking(&shared.store, assistant_wire::current).await?;
    Ok(his.is_some_and(|row| row.session.id == actor))
}

pub(crate) async fn set(
    shared: &Shared,
    on: bool,
    words: Option<String>,
) -> Result<Reply, IpcError> {
    let store = |err: StoreError| store_error(&err);
    if !is_him(shared).await.map_err(store)? {
        return Ok(not_his());
    }
    let person = by_the_person();
    if !on {
        let end = if person {
            AloneEnd::PersonBack
        } else {
            AloneEnd::Finished
        };
        finish(shared, end, words.unwrap_or_default(), None)
            .await
            .map_err(store)?;
        return Ok(reply(SessionReply::AssistantAlone(None)));
    }
    let his = blocking(&shared.store, assistant_wire::current)
        .await
        .map_err(store)?;
    let Some(his) = his else {
        return Ok(refused(SessionError::Refused(
            "tell the assistant first what to work on".to_owned(),
        )));
    };
    let used = used_by(shared, std::slice::from_ref(&his)).await;
    let now = now_ms();
    let _write = WRITES.lock().await;
    let alone = blocking(&shared.store, move |s| {
        let alone = match load(s)? {
            Some(alone) => alone,
            None => {
                let stop_at = crate::settings_wire::app_value(s, ASSISTANT_STOP_AT)?;
                let stop_at = stop_at
                    .as_u64()
                    .and_then(|percent| u8::try_from(percent).ok())
                    .unwrap_or(80);
                Alone::new(now, stop_at, used.map(|used| used.percent))
            }
        };
        keep(s, ALONE_KEY, Some(&alone))?;
        Ok(alone)
    })
    .await
    .map_err(store)?;
    announce(shared, Some(&alone)).await;
    watch_what_waits(shared).await;
    if person && let Some(shared) = shared.arc() {
        tokio::spawn(async move { step(&shared).await });
    }
    Ok(reply(SessionReply::AssistantAlone(Some(Box::new(alone)))))
}

pub(crate) async fn seen(shared: &Shared, ended_ms: UnixMs) -> Result<Reply, IpcError> {
    if !by_the_person() {
        return Ok(not_his());
    }
    let alone = blocking(&shared.store, move |s| {
        if report(s)?.is_some_and(|report| report.ended_ms == ended_ms) {
            keep::<AloneReport>(s, REPORT_KEY, None)?;
        }
        load(s)
    })
    .await
    .map_err(|err| store_error(&err))?;
    announce(shared, alone.as_ref()).await;
    Ok(reply(SessionReply::AssistantAlone(alone.map(Box::new))))
}

fn moment(alone: &Alone) -> (UnixMs, UnixMs) {
    (alone.since_ms, alone.person_ms)
}

async fn unchanged(shared: &Shared, seen: &Alone) -> Result<bool, StoreError> {
    let now = blocking(&shared.store, load).await?;
    Ok(now.is_some_and(|now| moment(&now) == moment(seen)))
}

async fn finish(
    shared: &Shared,
    end: AloneEnd,
    words: String,
    seen: Option<&Alone>,
) -> Result<(), StoreError> {
    let _no_wake_between = WAKING.lock().await;
    if let Some(seen) = seen
        && !unchanged(shared, seen).await?
    {
        return Ok(());
    }
    let his = blocking(&shared.store, assistant_wire::current).await?;
    let used = used_by(shared, his.as_slice()).await;
    let mut words: String = words.trim().chars().take(REPORT_CHARS).collect();
    if words.is_empty() && end == AloneEnd::Finished {
        NOTHING_SAID.clone_into(&mut words);
    }
    let _write = WRITES.lock().await;
    let done = blocking(&shared.store, move |s| {
        let Some(alone) = load(s)? else {
            return Ok(false);
        };
        let mut work = match &his {
            Some(row) => assistant_wire::work_below(s, row)?,
            None => Vec::new(),
        };
        let unread = report(s)?;
        let since_ms = unread.as_ref().map_or(alone.since_ms, |old| old.since_ms);
        work.retain(|one: &AssistantWork| {
            one.running || one.ended_ms.is_some_and(|at| at >= since_ms)
        });
        let (mut words, mut aside, mut usage_from) = (words, alone.aside, alone.usage_from);
        let mut more = alone.more;
        if let Some(old) = unread {
            if !old.words.is_empty() {
                words = format!("{}\n\n{words}", old.words).trim_end().to_owned();
            }
            aside.splice(0..0, old.aside);
            more = more.saturating_add(old.more);
            usage_from = old.usage_from;
        }
        let report = AloneReport {
            since_ms,
            ended_ms: now_ms(),
            end,
            words,
            work,
            aside,
            more,
            usage_from,
            usage_to: used.map(|used| used.percent),
            pauses: alone.pauses,
        };
        keep(s, REPORT_KEY, Some(&report))?;
        keep::<Alone>(s, ALONE_KEY, None)?;
        Ok(true)
    })
    .await?;
    if done {
        announce(shared, None).await;
    }
    Ok(())
}

pub(crate) async fn person_wrote(shared: &Shared, session: SessionId) {
    if !by_the_person() {
        return;
    }
    let his = blocking(&shared.store, move |s| {
        Ok((load(s)?, assistant_wire::in_home(s, session)?))
    })
    .await;
    let (alone, his) = match his {
        Ok(found) => found,
        Err(err) => {
            tracing::warn!(%err, "whether the assistant works alone was not read");
            return;
        }
    };
    let Some(alone) = alone.filter(|_| his) else {
        return;
    };
    let now = now_ms();
    let kept = if alone.person_came_back(now) {
        finish(shared, AloneEnd::PersonBack, String::new(), None).await
    } else {
        let _no_hold_between = WAKING.lock().await;
        let here = change(shared, move |alone| {
            alone.person_ms = now;
            alone.checks = 0;
        });
        here.await.map(|_| ())
    };
    if let Err(err) = kept {
        tracing::warn!(%err, "the person's return was not kept");
    }
}

pub(crate) enum Gate {
    Open,
    Watched,
    Aside(String),
}

fn aside_words(what: &str) -> String {
    format!(
        "Nobody can allow this now: {what}. It is on the person's list for later. Leave it out, look for no way around it, and go on with the rest."
    )
}

async fn his_alone(shared: &Shared, me: SessionId) -> Result<Option<(Alone, String)>, StoreError> {
    blocking(&shared.store, move |s| {
        let Some(alone) = load(s)? else {
            return Ok(None);
        };
        if crate::his_rules::master_of(s, me)?.is_none() {
            return Ok(None);
        }
        Ok(Some((alone, s.session_row(me)?.session.title)))
    })
    .await
}

pub(crate) async fn gate(shared: &Shared, me: SessionId, what: &str) -> Gate {
    let found = match his_alone(shared, me).await {
        Ok(found) => found,
        Err(err) => {
            tracing::warn!(%err, "whether the assistant works alone was not read");
            return Gate::Open;
        }
    };
    let Some((alone, title)) = found else {
        return Gate::Open;
    };
    let now = now_ms();
    if alone.person_is_here(now) && shared.approvals.watched() {
        return Gate::Watched;
    }
    put_aside(shared, me, title, what.to_owned()).await;
    Gate::Aside(aside_words(what))
}

async fn put_aside(shared: &Shared, session: SessionId, title: String, what: String) {
    let one = SetAside {
        session,
        title,
        what,
        at_ms: now_ms(),
    };
    if let Err(err) = change(shared, move |alone| alone.put_aside(one)).await {
        tracing::warn!(%err, "a step was not written on the person's list");
    }
}

pub(crate) fn card_wait(shared: &Shared) -> Duration {
    let longest = Duration::from_millis(CARD_WAIT_MS.unsigned_abs());
    longest.min(shared.approval_wait.saturating_mul(3))
}

pub(crate) fn watch_card(shared: &Shared, me: SessionId, card: ApprovalId, what: String) {
    let weak = shared.weak();
    let wait = card_wait(shared);
    tokio::spawn(async move {
        tokio::time::sleep(wait).await;
        let Some(shared) = weak.upgrade() else {
            return;
        };
        let still_alone = his_alone(&shared, me).await;
        if let Ok(Some((_, title))) = still_alone
            && crate::approvals::set_aside(&shared, card).await
        {
            put_aside(&shared, me, title, what).await;
        }
    });
}

pub(crate) async fn unanswered(shared: &Shared, me: SessionId, question: &str) -> bool {
    let Ok(Some((_, title))) = his_alone(shared, me).await else {
        return false;
    };
    put_aside(shared, me, title, question.to_owned()).await;
    true
}

async fn watch_what_waits(shared: &Shared) {
    for card in shared.approvals.list(None) {
        watch_card(shared, card.asker.session, card.id, card.intent.what);
    }
    for (session, question) in shared.approvals.live_questions() {
        watch_question(shared, session, question);
    }
}

fn watch_question(shared: &Shared, me: SessionId, question: u64) {
    let weak = shared.weak();
    let wait = card_wait(shared);
    tokio::spawn(async move {
        tokio::time::sleep(wait).await;
        if let Some(shared) = weak.upgrade()
            && matches!(his_alone(&shared, me).await, Ok(Some(_)))
        {
            shared.approvals.drop_question(question);
        }
    });
}

async fn used_by(shared: &Shared, rows: &[SessionRow]) -> Option<Used> {
    let known = shared.turns.plan_usage();
    let now = now_ms();
    rows.iter()
        .filter_map(|row| {
            let settings = &row.settings;
            known
                .iter()
                .find(|usage| {
                    usage.engine == settings.engine && usage.agent.as_ref() == settings.agent()
                })
                .and_then(|usage| five_hours(usage, now))
        })
        .max_by_key(|used| used.percent)
}

async fn freshen_usage(shared: &Shared, rows: &[SessionRow]) {
    let known = shared.turns.plan_usage();
    let old = now_ms() - USAGE_AGE_MS;
    let stale = rows.iter().any(|row| {
        known
            .iter()
            .find(|usage| {
                usage.engine == row.settings.engine && usage.agent.as_ref() == row.settings.agent()
            })
            .is_none_or(|usage| usage.captured_at_ms < old)
    });
    let last = shared.alone_read.load(std::sync::atomic::Ordering::SeqCst);
    if stale && last < old {
        shared
            .alone_read
            .store(now_ms(), std::sync::atomic::Ordering::SeqCst);
        shared.turns.refresh_plan_usage().await;
    }
}

struct Seen {
    alone: Alone,
    his: SessionRow,
    others_run: bool,
    rows: Vec<SessionRow>,
    news: bool,
    last: Option<(TurnEnd, bool)>,
}

fn look(s: &dyn Store) -> Result<Option<Seen>, StoreError> {
    let Some(alone) = load(s)? else {
        return Ok(None);
    };
    let Some(his) = assistant_wire::current(s)? else {
        return Ok(None);
    };
    let id = his.session.id;
    let mut rows = vec![his.clone()];
    for turn in s.open_turns()? {
        if turn.session != id && crate::his_rules::master_of(s, turn.session)?.is_some() {
            rows.push(s.session_row(turn.session)?);
        }
    }
    let news = assistant_wire::news(s, id)?.is_some_and(|news| news.line.is_some());
    let last = s.turns(id)?.into_iter().max_by_key(|turn| turn.n);
    let from = alone.since_ms.max(alone.restarted_ms);
    let last = last.and_then(|turn| Some((turn.outcome?, turn.ended_ms? > from)));
    Ok(Some(Seen {
        alone,
        his,
        others_run: rows.len() > 1,
        rows,
        news,
        last,
    }))
}

pub(crate) async fn step(shared: &Shared) {
    let _one = shared.alone_step.lock().await;
    if let Err(err) = go_on(shared).await {
        tracing::warn!(%err, "the assistant's work alone could not go on");
    }
}

async fn go_on(shared: &Shared) -> Result<(), StoreError> {
    let Some(seen) = blocking(&shared.store, look).await? else {
        if let Some(alone) = blocking(&shared.store, load).await? {
            finish(shared, AloneEnd::GaveUp, String::new(), Some(&alone)).await?;
        }
        return Ok(());
    };
    freshen_usage(shared, &seen.rows).await;
    let now = now_ms();
    let id = seen.his.session.id;
    let here = seen.alone.person_is_here(now);
    let he_runs = shared.turns.session_running(id).await;
    if let Some((TurnEnd::Interrupted, true)) = seen.last
        && seen.alone.held_until_ms.is_none()
        && !he_runs
    {
        return if here {
            Ok(())
        } else {
            finish(shared, AloneEnd::Stopped, String::new(), Some(&seen.alone)).await
        };
    }
    let ended = seen.last.map(|(end, _)| end);
    let facts = AloneFacts {
        now,
        he_runs,
        others_run: seen.others_run,
        news: seen.news,
        failed: matches!(
            ended,
            Some(TurnEnd::Failed { .. } | TurnEnd::TimedOut { .. })
        ),
        limit_hit: matches!(
            ended,
            Some(TurnEnd::Failed {
                kind: EngineErrorKind::RateLimited
            })
        ),
        used: match here {
            true => None,
            false => used_by(shared, &seen.rows).await,
        },
    };
    match seen.alone.next(&facts) {
        AloneStep::Wait => Ok(()),
        AloneStep::Later { until_ms } => {
            change(shared, move |alone| alone.not_before_ms = until_ms).await?;
            Ok(())
        }
        AloneStep::Hold { until_ms } => hold(shared, &seen, until_ms).await,
        AloneStep::Wake(wake) => wake_him(shared, &seen, wake, facts.failed).await,
        AloneStep::End(end) => finish(shared, end, String::new(), Some(&seen.alone)).await,
    }
}

async fn hold(shared: &Shared, seen: &Seen, until_ms: UnixMs) -> Result<(), StoreError> {
    let _no_end_between = WAKING.lock().await;
    if !unchanged(shared, &seen.alone).await? {
        return Ok(());
    }
    let his = seen.his.session.id;
    let mine: HashSet<SessionId> = seen.rows.iter().map(|row| row.session.id).collect();
    let again = seen.alone.held_until_ms.is_some();
    change(shared, move |alone| {
        alone.held_until_ms = Some(until_ms);
        alone.pauses += u16::from(!again);
    })
    .await?;
    let mut stopped = shared
        .turns
        .interrupt_sessions(|session| mine.contains(&session))
        .await;
    stopped.retain(|session| *session != his);
    let mut stopped = blocking(&shared.store, move |s| {
        stopped
            .into_iter()
            .map(|session| {
                Ok(s.head_by_session(session)?
                    .map_or(session, |head| head.lead))
            })
            .collect::<Result<Vec<_>, StoreError>>()
    })
    .await?;
    stopped.retain(|session| *session != his);
    if !stopped.is_empty() {
        change(shared, move |alone| {
            for session in stopped {
                if !alone.stopped.contains(&session) {
                    alone.stopped.push(session);
                }
            }
        })
        .await?;
    }
    Ok(())
}

async fn wake_him(
    shared: &Shared,
    seen: &Seen,
    wake: Wake,
    after_failure: bool,
) -> Result<(), StoreError> {
    let _no_end_between = WAKING.lock().await;
    if !unchanged(shared, &seen.alone).await? {
        return Ok(());
    }
    let id = seen.his.session.id;
    let wanted = seen.alone.stopped.clone();
    let stopped = blocking(&shared.store, move |s| {
        wanted
            .into_iter()
            .filter_map(|session| match s.session_row(session) {
                Ok(row) => Some(Ok((session, row.session.title))),
                Err(StoreError::NotFound(_)) => None,
                Err(err) => Some(Err(err)),
            })
            .collect::<Result<Vec<_>, StoreError>>()
    })
    .await?;
    let start = StartTurn::from_settings(id, wake_prompt(wake, &stopped), &seen.his.settings);
    match shared.turns.start_turn(start).await {
        Ok(_) => {
            change(shared, move |alone| alone.woke(wake, after_failure)).await?;
        }
        Err(TurnError::SessionBusy(_)) => {}
        Err(err) => {
            tracing::warn!(%err, "the assistant could not be woken");
            change(shared, |alone| alone.could_not_start(now_ms())).await?;
        }
    }
    Ok(())
}

pub(crate) async fn stop_all(shared: &Shared) -> Result<Reply, IpcError> {
    let store = |err: StoreError| store_error(&err);
    if !is_him(shared).await.map_err(store)? {
        return Ok(not_his());
    }
    finish(shared, AloneEnd::Stopped, String::new(), None)
        .await
        .map_err(store)?;
    let me = current_actor();
    let runs = crate::workflow_runs::stop_running(shared);
    let turns = shared
        .turns
        .interrupt_sessions(|session| Some(session) != me)
        .await;
    let count = u32::try_from(turns.len()).unwrap_or(u32::MAX);
    Ok(reply(SessionReply::StoppedAll {
        count: count.saturating_add(runs),
    }))
}

async fn keep_awake(shared: &Shared, awake: &mut forge_pc::Awake) {
    let busy = shared.turns.any_running().await;
    let wanted = blocking(&shared.store, move |s| {
        if load(s)?.is_some() {
            return Ok(true);
        }
        let setting = || crate::settings_wire::app_value(s, KEEP_AWAKE);
        Ok(busy && setting()?.as_bool().unwrap_or(true))
    })
    .await
    .unwrap_or(false);
    if let Err(err) = awake.set(wanted) {
        tracing::warn!(%err, wanted, "the computer's sleep could not be changed");
    }
}

pub(crate) async fn restarted(shared: &Shared) {
    if let Err(err) = change(shared, |alone| alone.restarted_ms = now_ms()).await {
        tracing::warn!(%err, "the restart was not noted for the work alone");
    }
}

pub(crate) fn spawn(shared: &Arc<Shared>) {
    let weak: Weak<Shared> = Arc::downgrade(shared);
    let mut endings = shared.turns.session_turn_endings();
    let on_end = Weak::clone(&weak);
    tokio::spawn(async move {
        loop {
            match endings.recv().await {
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            }
            tokio::time::sleep(QUEUE_GRACE).await;
            let Some(shared) = on_end.upgrade() else {
                return;
            };
            step(&shared).await;
        }
    });
    tokio::spawn(async move {
        let mut awake = forge_pc::Awake::default();
        let mut ticks = tokio::time::interval(TICK);
        loop {
            ticks.tick().await;
            let Some(shared) = weak.upgrade() else {
                return;
            };
            keep_awake(&shared, &mut awake).await;
            step(&shared).await;
        }
    });
}
