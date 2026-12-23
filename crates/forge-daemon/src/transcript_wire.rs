use std::collections::{BTreeMap, HashMap};

use forge_core::agent::{AgentEvent, TurnRow};
use forge_core::engine::{EngineEvent, TurnAnswer};
use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_session::{
    LinkKind, SessionLink, SessionReply, ToolTally, TranscriptPage, TranscriptTurn,
};
use forge_core::surface::sessions::{
    ANSWER_CHARS, FULL_ANSWER_CHARS, MAX_TURNS, PROMPT_CHARS, answer_part, clip_chars,
};
use forge_core::{Event, EventSeq, SessionId, Topic};
use forge_store::{Store, StoreError};

use crate::hub::blocking;
use crate::server::Shared;

const PAGE: usize = 2_000;

#[derive(Default)]
struct Folded {
    prompt: String,
    answer: TurnAnswer,
    tools: Vec<ToolTally>,
    calls: HashMap<String, usize>,
}

impl Folded {
    fn apply(&mut self, event: &Event) {
        let Ok(engine) = serde_json::from_value::<EngineEvent>(event.payload.clone()) else {
            return;
        };
        self.answer.feed(&engine);
        match engine {
            EngineEvent::ToolCallStarted { id, name, .. } => {
                let index = match self.tools.iter().position(|tool| tool.name == name) {
                    Some(index) => index,
                    None => {
                        self.tools.push(ToolTally {
                            name,
                            calls: 0,
                            failed: 0,
                        });
                        self.tools.len() - 1
                    }
                };
                self.tools[index].calls += 1;
                self.calls.insert(id, index);
            }
            EngineEvent::ToolCallEnded { id, is_error, .. } => {
                if is_error && let Some(index) = self.calls.get(&id) {
                    self.tools[*index].failed += 1;
                }
            }
            _ => {}
        }
    }
}

fn label<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn engine_name(row: &TurnRow) -> String {
    let engine = row
        .agent
        .as_ref()
        .map_or_else(|| label(&row.engine), |agent| agent.as_str().to_owned());
    match &row.model {
        Some(model) => format!("{engine} {}", model.as_str()),
        None => engine,
    }
}

fn pick(rows: &[TurnRow], before: Option<u32>, turns: u8, full_turn: Option<u32>) -> Vec<&TurnRow> {
    if let Some(n) = full_turn {
        return rows.iter().filter(|row| row.n == n).collect();
    }
    let older: Vec<&TurnRow> = rows
        .iter()
        .filter(|row| before.is_none_or(|before| row.n < before))
        .collect();
    let keep = usize::from(turns.clamp(1, MAX_TURNS));
    older[older.len().saturating_sub(keep)..].to_vec()
}

fn fold_events(
    store: &dyn Store,
    session: SessionId,
    wanted: &[&TurnRow],
) -> Result<BTreeMap<u32, Folded>, StoreError> {
    let mut folded: BTreeMap<u32, Folded> = wanted
        .iter()
        .map(|row| (row.n, Folded::default()))
        .collect();
    let Some(last) = wanted.iter().map(|row| row.n).max() else {
        return Ok(folded);
    };
    let topic = Topic::session(session);
    let mut after: Option<EventSeq> = None;
    let mut current: Option<u32> = None;
    loop {
        let events = store.events_after(after, Some(&topic), PAGE)?;
        for event in &events {
            match event.kind.as_str() {
                "turn.started" => {
                    current = None;
                    if let Ok(AgentEvent::TurnStarted { n, prompt, .. }) =
                        serde_json::from_value::<AgentEvent>(event.payload.clone())
                    {
                        if n > last {
                            return Ok(folded);
                        }
                        if let Some(turn) = folded.get_mut(&n) {
                            turn.prompt = prompt;
                            current = Some(n);
                        }
                    }
                }
                "turn.ended" => current = None,
                _ => {
                    if let Some(turn) = current.and_then(|n| folded.get_mut(&n)) {
                        turn.apply(event);
                    }
                }
            }
        }
        match events.last() {
            Some(event) if events.len() == PAGE => after = Some(event.seq),
            Some(_) | None => return Ok(folded),
        }
    }
}

pub(crate) fn last_answer(
    store: &dyn Store,
    session: SessionId,
    row: &TurnRow,
) -> Result<String, StoreError> {
    let mut folded = fold_events(store, session, &[row])?;
    Ok(folded
        .remove(&row.n)
        .map(|turn| turn.answer.text().to_owned())
        .unwrap_or_default())
}

fn link(row: (SessionId, SessionId, String, i64)) -> Option<SessionLink> {
    let (from, to, kind, at_ms) = row;
    let kind = match kind.as_str() {
        "handoff" => LinkKind::Handoff,
        "fork" => LinkKind::Fork,
        _ => return None,
    };
    Some(SessionLink {
        from,
        to,
        kind,
        at_ms,
    })
}

fn page(
    store: &dyn Store,
    session: SessionId,
    before: Option<u32>,
    turns: u8,
    part: Option<(u32, u32)>,
) -> Result<Option<TranscriptPage>, StoreError> {
    let row = match store.session_row(session) {
        Ok(row) => row,
        Err(StoreError::NotFound(_)) => return Ok(None),
        Err(err) => return Err(err),
    };
    let rows = store.turns(session)?;
    let wanted = pick(&rows, before, turns, part.map(|(n, _)| n));
    let mut folded = fold_events(store, session, &wanted)?;
    let (from, keep) = match part {
        Some((_, from)) => (from as usize, FULL_ANSWER_CHARS),
        None => (0, ANSWER_CHARS),
    };
    let turns = wanted
        .iter()
        .map(|row| {
            let fold = folded.remove(&row.n).unwrap_or_default();
            let (answer, answer_chars) = answer_part(fold.answer.text(), from, keep);
            TranscriptTurn {
                n: row.n,
                mode: row.mode,
                engine: engine_name(row),
                prompt: clip_chars(&fold.prompt, PROMPT_CHARS),
                answer,
                answer_chars,
                tools: fold.tools,
                outcome: row.outcome,
                input_tokens: row.input_tokens,
                output_tokens: row.output_tokens,
                started_ms: row.started_ms,
            }
        })
        .collect();
    Ok(Some(TranscriptPage {
        session,
        title: row.session.title,
        total_turns: u32::try_from(rows.len()).unwrap_or(u32::MAX),
        links: store
            .session_links(session)?
            .into_iter()
            .filter_map(link)
            .collect(),
        turns,
    }))
}

pub(crate) async fn transcript(
    shared: &Shared,
    session: SessionId,
    before: Option<u32>,
    turns: u8,
    part: Option<(u32, u32)>,
) -> Result<Reply, IpcError> {
    let found = blocking(&shared.store, move |store| {
        page(store, session, before, turns, part)
    })
    .await
    .map_err(|err| IpcError {
        code: IpcErrorCode::Store,
        message: err.to_string(),
    })?;
    let Some(page) = found else {
        return Err(IpcError {
            code: IpcErrorCode::NoSuchSession,
            message: format!("no session #{}", session.0),
        });
    };
    if let Some((n, _)) = part
        && page.turns.is_empty()
    {
        return Err(IpcError {
            code: IpcErrorCode::BadInput,
            message: format!(
                "session #{} has no turn {n}; it has {} turns",
                session.0, page.total_turns
            ),
        });
    }
    Ok(Reply::Session {
        reply: SessionReply::Transcript(page),
    })
}
