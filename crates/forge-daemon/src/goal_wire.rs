use std::sync::Arc;
use std::time::Duration;

use forge_core::agent::{AgentMode, SessionStatus, StartTurn};
use forge_core::goal::{
    GOAL_CAP, GOAL_CHECKED, GOAL_CLEARED, GOAL_MET, GOAL_PAUSED, GOAL_SET, Goal, GoalError,
    GoalState, cap_reason, check_prompt, goal_key, pause_reason, reply_meets_goal,
};
use forge_core::ipc::{IpcError, Reply};
use forge_core::ipc_session::{SessionError, SessionReply};
use forge_core::surface::goal::error_text;
use forge_core::{NewEvent, SessionId, Topic};
use forge_store::{Store, StoreError};
use tokio::sync::broadcast::error::RecvError;

use crate::approvals::Approvals;
use crate::hub::{EventHub, blocking};
use crate::server::{Shared, refused, store_error};
use crate::turns::{TurnError, TurnService};

const QUEUE_GRACE: Duration = Duration::from_millis(400);

static WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone)]
pub(crate) struct GoalCtx {
    pub(crate) store: Arc<dyn Store>,
    pub(crate) turns: TurnService,
    pub(crate) hub: Arc<EventHub>,
    pub(crate) approvals: Arc<Approvals>,
    pub(crate) grace: Duration,
}

impl GoalCtx {
    pub(crate) fn of(shared: &Shared) -> GoalCtx {
        GoalCtx {
            store: Arc::clone(&shared.store),
            turns: shared.turns.clone(),
            hub: Arc::clone(&shared.hub),
            approvals: Arc::clone(&shared.approvals),
            grace: QUEUE_GRACE,
        }
    }

    pub(crate) async fn load(&self, session: SessionId) -> Result<Option<Goal>, StoreError> {
        let key = goal_key(session);
        let raw = blocking(&self.store, move |s| s.kv_get(&key)).await?;
        Ok(raw
            .filter(|raw| !raw.is_empty())
            .and_then(|raw| serde_json::from_str(&raw).ok()))
    }

    async fn save(&self, session: SessionId, goal: Option<&Goal>) -> Result<(), StoreError> {
        let key = goal_key(session);
        let value = goal
            .and_then(|goal| serde_json::to_string(goal).ok())
            .unwrap_or_default();
        blocking(&self.store, move |s| s.kv_set(&key, &value)).await
    }

    async fn announce(&self, session: SessionId, kind: &str, goal: Option<&Goal>) {
        let event = NewEvent {
            topic: Topic::session(session),
            kind: kind.to_owned(),
            payload: serde_json::json!({ "session": session, "goal": goal }),
        };
        if let Err(err) = self.hub.publish(event).await {
            tracing::warn!(%err, kind, "goal event could not be published");
        }
    }

    async fn blocked(&self, session: SessionId) -> Result<bool, StoreError> {
        let row = blocking(&self.store, move |s| s.session_row(session)).await?;
        if row.status == SessionStatus::PlanWaiting {
            return Ok(true);
        }
        if crate::question_wire::holds(&self.store, session).await? {
            return Ok(true);
        }
        Ok(self
            .approvals
            .list(Some(row.session.project))
            .iter()
            .any(|ask| {
                ask.asker.session == session
                    || ask
                        .asker
                        .head
                        .as_ref()
                        .is_some_and(|head| head.lead == session)
            }))
    }

    pub(crate) async fn after_turn(&self, session: SessionId) {
        if let Err(err) = self.step(session).await {
            tracing::warn!(%err, "goal check failed");
        }
    }

    async fn step(&self, session: SessionId) -> Result<(), StoreError> {
        let Some(goal) = self.load(session).await? else {
            return Ok(());
        };
        if goal.state != GoalState::Running {
            return Ok(());
        }
        if blocking(&self.store, move |s| s.head_by_session(session))
            .await?
            .is_some()
        {
            return Ok(());
        }
        let turns = blocking(&self.store, move |s| s.turns(session)).await?;
        let Some(last) = turns.into_iter().max_by_key(|row| row.n) else {
            return Ok(());
        };
        let Some(outcome) = last.outcome else {
            return Ok(());
        };
        if let Some(reason) = pause_reason(&outcome) {
            return self.pause(session, reason.to_owned()).await;
        }
        let row = last.clone();
        let reply = blocking(&self.store, move |s| {
            crate::transcript_wire::last_answer(s, session, &row)
        })
        .await?;
        if reply_meets_goal(&reply) {
            let _write = WRITES.lock().await;
            let Some(mut goal) = self.load(session).await? else {
                return Ok(());
            };
            goal.state = GoalState::Met;
            goal.reason = None;
            self.save(session, Some(&goal)).await?;
            self.announce(session, GOAL_MET, Some(&goal)).await;
            return Ok(());
        }
        if self.blocked(session).await? {
            return Ok(());
        }
        if goal.checks >= GOAL_CAP {
            return self.pause(session, cap_reason()).await;
        }
        tokio::time::sleep(self.grace).await;
        let Some(goal) = self.load(session).await? else {
            return Ok(());
        };
        if goal.state != GoalState::Running
            || self.turns.session_running(session).await
            || self.blocked(session).await?
        {
            return Ok(());
        }
        self.send_check(session, goal, last.mode).await
    }

    async fn send_check(
        &self,
        session: SessionId,
        goal: Goal,
        ended_mode: AgentMode,
    ) -> Result<(), StoreError> {
        let row = blocking(&self.store, move |s| s.session_row(session)).await?;
        let mut start = StartTurn::from_settings(session, check_prompt(&goal.text), &row.settings);
        start.mode = ended_mode;
        match self.turns.start_turn(start).await {
            Ok(_) => {
                let _write = WRITES.lock().await;
                let Some(mut now) = self.load(session).await? else {
                    return Ok(());
                };
                now.checks = now.checks.saturating_add(1);
                self.save(session, Some(&now)).await?;
                self.announce(session, GOAL_CHECKED, Some(&now)).await;
                Ok(())
            }
            Err(TurnError::SessionBusy(_)) => Ok(()),
            Err(err) => {
                self.pause(session, format!("the check could not start: {err}"))
                    .await
            }
        }
    }

    async fn pause(&self, session: SessionId, reason: String) -> Result<(), StoreError> {
        let _write = WRITES.lock().await;
        let Some(mut goal) = self.load(session).await? else {
            return Ok(());
        };
        if goal.state != GoalState::Running {
            return Ok(());
        }
        goal.pause(reason);
        self.save(session, Some(&goal)).await?;
        self.announce(session, GOAL_PAUSED, Some(&goal)).await;
        Ok(())
    }

    pub(crate) async fn set(&self, session: SessionId, text: &str) -> Result<Goal, GoalOutcome> {
        let goal = Goal::new(text).map_err(GoalOutcome::Refused)?;
        let _write = WRITES.lock().await;
        self.save(session, Some(&goal))
            .await
            .map_err(GoalOutcome::Store)?;
        self.announce(session, GOAL_SET, Some(&goal)).await;
        Ok(goal)
    }

    pub(crate) async fn clear(&self, session: SessionId) -> Result<(), GoalOutcome> {
        let _write = WRITES.lock().await;
        let had = self.load(session).await.map_err(GoalOutcome::Store)?;
        if had.is_some() {
            self.save(session, None).await.map_err(GoalOutcome::Store)?;
            self.announce(session, GOAL_CLEARED, None).await;
        }
        Ok(())
    }

    pub(crate) async fn resume(&self, session: SessionId) -> Result<Goal, GoalOutcome> {
        let _write = WRITES.lock().await;
        let mut goal = self
            .load(session)
            .await
            .map_err(GoalOutcome::Store)?
            .ok_or(GoalOutcome::Refused(GoalError::NoGoal))?;
        goal.resume().map_err(GoalOutcome::Refused)?;
        self.save(session, Some(&goal))
            .await
            .map_err(GoalOutcome::Store)?;
        self.announce(session, GOAL_SET, Some(&goal)).await;
        Ok(goal)
    }
}

pub(crate) enum GoalOutcome {
    Refused(GoalError),
    Store(StoreError),
}

pub(crate) fn spawn(ctx: GoalCtx) {
    let mut endings = ctx.turns.session_turn_endings();
    tokio::spawn(async move {
        loop {
            match endings.recv().await {
                Ok(session) => {
                    let ctx = ctx.clone();
                    tokio::spawn(async move { ctx.after_turn(session).await });
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            }
        }
    });
}

fn answer(result: Result<Option<Goal>, GoalOutcome>) -> Result<Reply, IpcError> {
    match result {
        Ok(goal) => Ok(Reply::Session {
            reply: SessionReply::Goal(goal),
        }),
        Err(GoalOutcome::Refused(err)) => Ok(refused(match err {
            GoalError::Empty | GoalError::TooLong => SessionError::BadInput(err.to_string()),
            other => SessionError::Refused(error_text(&other)),
        })),
        Err(GoalOutcome::Store(err)) => Err(store_error(&err)),
    }
}

pub(crate) async fn get(shared: &Shared, session: SessionId) -> Result<Reply, IpcError> {
    let ctx = GoalCtx::of(shared);
    let goal = ctx.load(session).await.map_err(GoalOutcome::Store);
    let goal = match goal {
        Ok(Some(mut goal)) if goal.state == GoalState::Running => {
            if crate::question_wire::holds(&ctx.store, session)
                .await
                .unwrap_or(false)
            {
                goal.reason = Some(crate::question_wire::HOLD_REASON.to_owned());
            }
            Ok(Some(goal))
        }
        other => other,
    };
    answer(goal)
}

pub(crate) async fn set(
    shared: &Shared,
    session: SessionId,
    text: String,
) -> Result<Reply, IpcError> {
    answer(GoalCtx::of(shared).set(session, &text).await.map(Some))
}

pub(crate) async fn clear(shared: &Shared, session: SessionId) -> Result<Reply, IpcError> {
    answer(GoalCtx::of(shared).clear(session).await.map(|()| None))
}

pub(crate) async fn resume(shared: &Shared, session: SessionId) -> Result<Reply, IpcError> {
    answer(GoalCtx::of(shared).resume(session).await.map(Some))
}
