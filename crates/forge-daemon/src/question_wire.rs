use std::sync::Arc;
use std::time::Duration;

use forge_core::agent::StartTurn;
use forge_core::ipc::{IpcError, Reply};
use forge_core::ipc_session::{SessionError, SessionReply};
use forge_core::question::{
    QUESTION_ANSWERED, QUESTION_ASKED, Question, QuestionError, QuestionOption, ToolQuestion,
    answer_text, question_key,
};
use forge_core::{NewEvent, ProjectId, SessionId, Topic, now_ms};
use forge_store::{Store, StoreError};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;

use crate::approvals::LiveAnswer;
use crate::goal_wire::GoalCtx;
use crate::hub::{EventHub, blocking};
use crate::server::{Shared, refused, store_error};
use crate::turns::{TurnError, TurnService};

const TURN_CHECK: Duration = Duration::from_millis(500);

static WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Pending {
    after_turn: u32,
    question: Question,
}

#[derive(Clone)]
pub(crate) struct QuestionCtx {
    pub(crate) store: Arc<dyn Store>,
    pub(crate) turns: TurnService,
    pub(crate) hub: Arc<EventHub>,
    pub(crate) goal: GoalCtx,
}

pub(crate) enum QuestionOutcome {
    Refused(SessionError),
    Store(StoreError),
}

impl From<StoreError> for QuestionOutcome {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::NotFound(_) => QuestionOutcome::Refused(SessionError::NotFound),
            other => QuestionOutcome::Store(other),
        }
    }
}

impl From<QuestionError> for QuestionOutcome {
    fn from(err: QuestionError) -> Self {
        QuestionOutcome::Refused(match err {
            QuestionError::Stale => SessionError::Stale { current: 0 },
            QuestionError::NoQuestion => SessionError::Refused(err.to_string()),
            other => SessionError::BadInput(other.to_string()),
        })
    }
}

impl QuestionCtx {
    pub(crate) fn of(shared: &Shared) -> QuestionCtx {
        QuestionCtx {
            store: Arc::clone(&shared.store),
            turns: shared.turns.clone(),
            hub: Arc::clone(&shared.hub),
            goal: GoalCtx::of(shared),
        }
    }

    async fn last_turn(&self, session: SessionId) -> Result<u32, StoreError> {
        let turns = blocking(&self.store, move |s| s.turns(session)).await?;
        Ok(turns.iter().map(|row| row.n).max().unwrap_or(0))
    }

    async fn raw(&self, session: SessionId) -> Result<Option<Pending>, StoreError> {
        let key = question_key(session);
        let raw = blocking(&self.store, move |s| s.kv_get(&key)).await?;
        Ok(raw
            .filter(|raw| !raw.is_empty())
            .and_then(|raw| serde_json::from_str(&raw).ok()))
    }

    async fn save(&self, session: SessionId, pending: Option<&Pending>) -> Result<(), StoreError> {
        let key = question_key(session);
        let value = pending
            .and_then(|pending| serde_json::to_string(pending).ok())
            .unwrap_or_default();
        blocking(&self.store, move |s| s.kv_set(&key, &value)).await
    }

    async fn announce(&self, session: SessionId, kind: &str, payload: serde_json::Value) {
        let event = NewEvent {
            topic: Topic::session(session),
            kind: kind.to_owned(),
            payload,
        };
        if let Err(err) = self.hub.publish(event).await {
            tracing::warn!(%err, kind, "question event could not be published");
        }
    }

    async fn announce_answered(&self, session: SessionId, id: u64, skipped: bool) {
        self.announce(
            session,
            QUESTION_ANSWERED,
            serde_json::json!({ "session": session, "question_id": id, "skipped": skipped }),
        )
        .await;
    }

    pub(crate) async fn pending(&self, session: SessionId) -> Result<Option<Question>, StoreError> {
        let Some(pending) = self.raw(session).await? else {
            return Ok(None);
        };
        if self.last_turn(session).await? > pending.after_turn {
            let _write = WRITES.lock().await;
            if self
                .raw(session)
                .await?
                .is_some_and(|now| now.question.id == pending.question.id)
            {
                self.save(session, None).await?;
                self.announce_answered(session, pending.question.id, true)
                    .await;
            }
            return Ok(None);
        }
        Ok(Some(pending.question))
    }

    pub(crate) async fn ask(
        &self,
        session: SessionId,
        asker: String,
        text: &str,
        options: Vec<QuestionOption>,
        free_text: bool,
    ) -> Result<(Question, bool), QuestionOutcome> {
        let ((question, ()), replaced) = self
            .ask_with(session, asker, text, options, free_text, |_| ())
            .await?;
        Ok((question, replaced))
    }

    async fn ask_with<T>(
        &self,
        session: SessionId,
        asker: String,
        text: &str,
        options: Vec<QuestionOption>,
        free_text: bool,
        hold: impl FnOnce(u64) -> T,
    ) -> Result<((Question, T), bool), QuestionOutcome> {
        blocking(&self.store, move |s| s.session_row(session)).await?;
        let _write = WRITES.lock().await;
        let before = self.raw(session).await?;
        let id = before
            .as_ref()
            .map_or(1, |pending| pending.question.id.saturating_add(1))
            .max(u64::try_from(now_ms()).unwrap_or(1));
        let question = Question::new(id, asker, text, options, free_text)?;
        let pending = Pending {
            after_turn: self.last_turn(session).await?,
            question: question.clone(),
        };
        self.save(session, Some(&pending)).await?;
        if let Some(before) = &before {
            self.goal.approvals.drop_question(before.question.id);
        }
        let held = hold(id);
        self.announce(
            session,
            QUESTION_ASKED,
            serde_json::json!({ "session": session, "question": question }),
        )
        .await;
        Ok(((question, held), before.is_some()))
    }

    pub(crate) async fn put_to_person(
        &self,
        session: SessionId,
        project: ProjectId,
        asker: &str,
        asked: &ToolQuestion,
        gone: impl Fn() -> bool,
        limit: Duration,
    ) -> Option<LiveAnswer> {
        if gone() {
            return None;
        }
        let approvals = &self.goal.approvals;
        let (question, _) = self
            .ask_with(
                session,
                asker.to_owned(),
                &asked.text,
                asked.options.clone(),
                true,
                |id| approvals.hold_question(id, session, project),
            )
            .await
            .ok()?;
        let (question, mut heard) = question;
        let until = tokio::time::Instant::now() + limit;
        let answer = loop {
            match tokio::time::timeout(TURN_CHECK, &mut heard).await {
                Ok(answer) => break answer.ok(),
                Err(_) if gone() || tokio::time::Instant::now() >= until => break None,
                Err(_) => {}
            }
        };
        approvals.drop_question(question.id);
        let answer = answer.or_else(|| heard.try_recv().ok());
        if answer.is_none() && self.take(session, question.id).await.is_ok() {
            self.announce_answered(session, question.id, true).await;
        }
        match answer {
            Some(LiveAnswer::Answered(text)) if gone() => {
                if let Err(err) = self.deliver(session, asked.full_answer(&text)).await {
                    tracing::warn!(%err, "an answer that came after the turn could not be sent");
                }
                None
            }
            answer => answer,
        }
    }

    async fn take(&self, session: SessionId, id: u64) -> Result<Question, QuestionOutcome> {
        let _write = WRITES.lock().await;
        let pending = self.raw(session).await?.ok_or(QuestionError::NoQuestion)?;
        if pending.question.id != id {
            return Err(QuestionError::Stale.into());
        }
        self.save(session, None).await?;
        Ok(pending.question)
    }

    pub(crate) async fn answer(
        &self,
        session: SessionId,
        id: u64,
        answer: &str,
    ) -> Result<Option<forge_core::agent::TurnId>, QuestionOutcome> {
        let answer = answer_text(answer)?.to_owned();
        self.take(session, id).await?;
        let heard = self
            .goal
            .approvals
            .answer_question(id, LiveAnswer::Answered(answer.clone()));
        self.announce_answered(session, id, false).await;
        if heard {
            return Ok(None);
        }
        Ok(self.deliver(session, answer).await?)
    }

    pub(crate) async fn skip(&self, session: SessionId, id: u64) -> Result<(), QuestionOutcome> {
        self.take(session, id).await?;
        let heard = self.goal.approvals.answer_question(id, LiveAnswer::Skipped);
        self.announce_answered(session, id, true).await;
        if heard {
            return Ok(());
        }
        let goal = self.goal.clone();
        tokio::spawn(async move { goal.after_turn(session).await });
        Ok(())
    }

    async fn deliver(
        &self,
        session: SessionId,
        text: String,
    ) -> Result<Option<forge_core::agent::TurnId>, StoreError> {
        let row = blocking(&self.store, move |s| s.session_row(session)).await?;
        let start = StartTurn::from_settings(session, text, &row.settings);
        let mut endings = self.turns.session_turn_endings();
        match self.turns.start_turn(start.clone()).await {
            Ok(turn) => Ok(Some(turn)),
            Err(TurnError::SessionBusy(_)) => {
                let turns = self.turns.clone();
                tokio::spawn(async move {
                    loop {
                        match endings.recv().await {
                            Ok(ended) if ended == session => break,
                            Ok(_) | Err(RecvError::Lagged(_)) => {}
                            Err(RecvError::Closed) => return,
                        }
                    }
                    if let Err(err) = turns.start_turn(start).await {
                        tracing::warn!(%err, "the answer could not be sent after the turn ended");
                    }
                });
                Ok(None)
            }
            Err(err) => {
                tracing::warn!(%err, "the answer could not be sent");
                Ok(None)
            }
        }
    }
}

pub(crate) const HOLD_REASON: &str = "waiting for your answer to a question";

pub(crate) async fn holds(store: &Arc<dyn Store>, session: SessionId) -> Result<bool, StoreError> {
    let key = question_key(session);
    let raw = blocking(store, move |s| s.kv_get(&key)).await?;
    let Some(pending) = raw
        .filter(|raw| !raw.is_empty())
        .and_then(|raw| serde_json::from_str::<Pending>(&raw).ok())
    else {
        return Ok(false);
    };
    let turns = blocking(store, move |s| s.turns(session)).await?;
    Ok(turns.iter().map(|row| row.n).max().unwrap_or(0) <= pending.after_turn)
}

fn answer_of(result: Result<Reply, QuestionOutcome>) -> Result<Reply, IpcError> {
    match result {
        Ok(reply) => Ok(reply),
        Err(QuestionOutcome::Refused(err)) => Ok(refused(err)),
        Err(QuestionOutcome::Store(err)) => Err(store_error(&err)),
    }
}

fn refuse_agent() -> Option<Reply> {
    let agent = crate::surface_wire::current_actor().is_some()
        || crate::surface_wire::current_workflow().is_some();
    agent.then(|| {
        refused(SessionError::Refused(
            "only people can do this; the person answers their own questions, never an agent"
                .to_owned(),
        ))
    })
}

pub(crate) async fn get(shared: &Shared, session: SessionId) -> Result<Reply, IpcError> {
    let found = QuestionCtx::of(shared)
        .pending(session)
        .await
        .map_err(|err| store_error(&err))?;
    Ok(Reply::Session {
        reply: SessionReply::Question(found),
    })
}

pub(crate) async fn ask(
    shared: &Shared,
    session: SessionId,
    asker: String,
    text: String,
    options: Vec<QuestionOption>,
    free_text: bool,
) -> Result<Reply, IpcError> {
    if crate::alone_wire::unanswered(shared, session, &text).await {
        return Ok(refused(SessionError::Refused(
            crate::permission_wire::CHOOSE_YOURSELF.to_owned(),
        )));
    }
    answer_of(
        QuestionCtx::of(shared)
            .ask(session, asker, &text, options, free_text)
            .await
            .map(|(question, replaced)| Reply::Session {
                reply: SessionReply::QuestionAsked { question, replaced },
            }),
    )
}

pub(crate) async fn answer(
    shared: &Shared,
    session: SessionId,
    question_id: u64,
    answer: String,
) -> Result<Reply, IpcError> {
    if let Some(reply) = refuse_agent() {
        return Ok(reply);
    }
    answer_of(
        QuestionCtx::of(shared)
            .answer(session, question_id, &answer)
            .await
            .map(|turn| Reply::Session {
                reply: SessionReply::QuestionAnswered {
                    skipped: false,
                    turn,
                },
            }),
    )
}

pub(crate) async fn skip(
    shared: &Shared,
    session: SessionId,
    question_id: u64,
) -> Result<Reply, IpcError> {
    if let Some(reply) = refuse_agent() {
        return Ok(reply);
    }
    answer_of(
        QuestionCtx::of(shared)
            .skip(session, question_id)
            .await
            .map(|()| Reply::Session {
                reply: SessionReply::QuestionAnswered {
                    skipped: true,
                    turn: None,
                },
            }),
    )
}
