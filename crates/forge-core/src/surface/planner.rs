use serde_json::{Value, json};

use super::approval::{Intent, card_lines};
use super::catalogue::{
    ReadFormat, age, cut, echo, input_project, int_param, snake, tokens, unexpected_reply,
};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::sessions::{self, PROJECT, SESSION_TURN_ENDED, TEXT_CAP_BYTES, TITLE_CHARS};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::agent::{AgentMode, SessionRow};
use crate::engine::TurnEnd;
use crate::ipc::{Reply, Request};
use crate::ipc_m8::{CallRefusal, Column, PlannerCall, PlannerReply};
use crate::views_m8::{CardDetail, CardRow, CardsPage, ChecksLine};
use crate::{Event, SessionId, UnixMs};

pub const FEATURE: &str = "planner";
pub const PLANNER_CARDS: &str = "planner.cards";
pub const PLANNER_CARD: &str = "planner.card";
pub const PLANNER_TASK_CREATE: &str = "planner.task.create";
pub const PLANNER_CARD_MOVE: &str = "planner.card.move";
pub const PLANNER_CARD_START: &str = "planner.card.start";
pub const PLANNER_CARD_STOP: &str = "planner.card.stop";
pub const PLANNER_CARD_DONE: &str = "planner.card.done";
pub const PLANNER_CARD_REMOVE: &str = "planner.card.remove";
pub const PLANNER_CARD_CHANGED: &str = "planner.card.changed";
pub const PLANNER_CARD_BRIEF: &str = "planner.card.brief";

pub const LATER: &[&str] = &[];

pub const DAY_MS: UnixMs = 86_400_000;
pub const DONE_KEPT_DAYS: u8 = 7;
pub const RANK_STEP: i64 = 1_024;
pub const PAGE_CARDS: usize = 50;
pub const TITLE_MAX: usize = 120;
pub const BRIEF_MAX: usize = 4_000;
pub const DONE_BY_PERSON: &str = "person";
pub const DONE_BY_VERIFY: &str = "verify";
pub const STEPS_LINE: &str = "[forge] Keep your steps in the ledger and tick them off as you finish: session.ledger.patch (steps, step_done).";
pub const CARD_TEXT_CAP_BYTES: usize = 8_000;

const COLUMNS: [Column; 5] = [
    Column::NeedsYou,
    Column::Running,
    Column::Review,
    Column::Queued,
    Column::Done,
];
const COLUMN_NAMES: &[&str] = &["needs_you", "running", "review", "queued", "done"];
const ASK_CHARS: usize = 80;
const LOG_CHARS: usize = 160;
const DONE_PERSON: &str =
    "the user can do this on the Planner: drag the card to Done, or Mark done on a Review card";
const BRIEF_PERSON: &str = "the user can do this on the Planner: open the card and edit Brief";
const NEXT_CHARS: usize = 60;

const SESSION: Prop = Prop {
    name: "session",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: true,
    help: "the card's session id",
};

const ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Busy,
];

pub static RESOURCES: [ResourceSpec; 2] = [
    ResourceSpec {
        id: PLANNER_CARDS,
        feature: FEATURE,
        help: "the Planner board: task cards by column, done cards for 7 days",
        label: "Show the planner board",
        scope: Scope::Project,
        params: Schema {
            props: &[
                PROJECT,
                Prop {
                    name: "all",
                    ty: Ty::Bool,
                    required: false,
                    help: "every project you may read",
                },
                Prop {
                    name: "column",
                    ty: Ty::Enum(COLUMN_NAMES),
                    required: false,
                    help: "only this column",
                },
                Prop {
                    name: "older",
                    ty: Ty::Bool,
                    required: false,
                    help: "only done cards older than 7 days",
                },
                Prop {
                    name: "cursor",
                    ty: Ty::Str { max_len: 16 },
                    required: false,
                    help: "the more cursor of the last page",
                },
            ],
        },
        fields: &[
            "session",
            "project",
            "title",
            "column",
            "rank",
            "agent",
            "heads",
            "ask",
            "claim",
            "checks",
            "days_left",
            "brief",
            "steps",
            "next",
        ],
        bind: bind_cards,
        render: render_cards,
    },
    ResourceSpec {
        id: PLANNER_CARD,
        feature: FEATURE,
        help: "one task card: brief, steps, note, result, agent tree, recent turns",
        label: "Show a planner card",
        scope: Scope::Project,
        params: Schema { props: &[SESSION] },
        fields: &[
            "card",
            "brief",
            "steps",
            "note",
            "updated_ms",
            "tree",
            "timeline",
            "log",
        ],
        bind: bind_card,
        render: render_card,
    },
];

pub static ACTIONS: [ActionSpec; 7] = [
    ActionSpec {
        id: PLANNER_TASK_CREATE,
        feature: FEATURE,
        help: "add a task card with a new session; start: true also runs the brief",
        label: "Add a task",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[
                PROJECT,
                Prop {
                    name: "title",
                    ty: Ty::Str { max_len: 120 },
                    required: true,
                    help: "the card's title",
                },
                Prop {
                    name: "brief",
                    ty: Ty::Str { max_len: 4_000 },
                    required: true,
                    help: "what the new session should do; its first prompt",
                },
                Prop {
                    name: "start",
                    ty: Ty::Bool,
                    required: false,
                    help: "start the session now; default false (queued)",
                },
            ],
        },
        output: "session id",
        example: r#"{"title": "Add dark mode", "brief": "add a dark theme switch to settings"}"#,
        errors: ERRORS,
        undo: Undo::None,
        bind: bind_create,
        render: render_act,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: PLANNER_CARD_MOVE,
        feature: FEATURE,
        help: "claim a task done (to: review) or reorder a card (before, or to_end)",
        label: "Move a card",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[
                SESSION,
                Prop {
                    name: "to",
                    ty: Ty::Enum(&["review"]),
                    required: false,
                    help: "review claims the task done; checks or the user finish it",
                },
                Prop {
                    name: "before",
                    ty: Ty::Int {
                        min: 1,
                        max: i64::MAX,
                    },
                    required: false,
                    help: "put the card before this card's session",
                },
                Prop {
                    name: "to_end",
                    ty: Ty::Bool,
                    required: false,
                    help: "put the card last in its column; use instead of before",
                },
                Prop {
                    name: "result",
                    ty: Ty::Str { max_len: 160 },
                    required: false,
                    help: "with to: review, one line saying what came out",
                },
            ],
        },
        output: "column",
        example: r#"{"session": 2, "to": "review"}"#,
        errors: ERRORS,
        undo: Undo::None,
        bind: bind_move,
        render: render_act,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: PLANNER_CARD_START,
        feature: FEATURE,
        help: "start a queued task: its session runs the brief",
        label: "Start a task",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema { props: &[SESSION] },
        output: "turn id",
        example: r#"{"session": 2}"#,
        errors: ERRORS,
        undo: Undo::None,
        bind: bind_start,
        render: render_act,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: PLANNER_CARD_STOP,
        feature: FEATURE,
        help: "stop a task's running turns and its heads'; never your own session",
        label: "Stop a task",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema { props: &[SESSION] },
        output: "stopped",
        example: r#"{"session": 2}"#,
        errors: ERRORS,
        undo: Undo::None,
        bind: bind_stop,
        render: render_act,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: PLANNER_CARD_DONE,
        feature: FEATURE,
        help: "people only: mark a task done; agents claim with planner.card.move",
        label: "Mark a task done",
        class: Class::Admin,
        scope: Scope::Session,
        input: Schema { props: &[SESSION] },
        output: "done",
        example: r#"{"session": 2}"#,
        errors: ERRORS,
        undo: Undo::None,
        bind: bind_done,
        render: render_act,
        self_service: false,
        person: Some(DONE_PERSON),
    },
    ActionSpec {
        id: PLANNER_CARD_REMOVE,
        feature: FEATURE,
        help: "take a card off the board; restore: true puts it back",
        label: "Remove a card",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[
                SESSION,
                Prop {
                    name: "restore",
                    ty: Ty::Bool,
                    required: false,
                    help: "put a removed card back",
                },
            ],
        },
        output: "removed",
        example: r#"{"session": 2}"#,
        errors: ERRORS,
        undo: Undo::Token,
        bind: bind_remove,
        render: render_act,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: PLANNER_CARD_BRIEF,
        feature: FEATURE,
        help: "write or change a task's brief; asks the user",
        label: "Change a task brief",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[
                SESSION,
                Prop {
                    name: "brief",
                    ty: Ty::Str { max_len: 4_000 },
                    required: true,
                    help: "what the task is, for any agent that does it",
                },
                Prop {
                    name: "was",
                    ty: Ty::Str { max_len: 4_000 },
                    required: false,
                    help: "the brief you read; refused if it changed since",
                },
            ],
        },
        output: "saved",
        example: r#"{"session": 2, "brief": "add a dark theme switch; keep the light one"}"#,
        errors: ERRORS,
        undo: Undo::None,
        bind: bind_brief,
        render: render_act,
        self_service: false,
        person: Some(BRIEF_PERSON),
    },
];

pub static EVENTS: [EventSpec; 1] = [EventSpec {
    topic: PLANNER_CARD_CHANGED,
    feature: FEATURE,
    help: "a Planner card changed column, place, steps or brief, or left the board",
    hub_kind: PLANNER_CARD_CHANGED,
    render: render_changed,
}];

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &PlannerCall) -> Exposure {
    match call {
        PlannerCall::Cards { .. } => Exposure::Resource(PLANNER_CARDS),
        PlannerCall::Card { .. } => Exposure::Resource(PLANNER_CARD),
        PlannerCall::Create { .. } => Exposure::Action(PLANNER_TASK_CREATE),
        PlannerCall::Move { .. } => Exposure::Action(PLANNER_CARD_MOVE),
        PlannerCall::Start { .. } => Exposure::Action(PLANNER_CARD_START),
        PlannerCall::Stop { .. } => Exposure::Action(PLANNER_CARD_STOP),
        PlannerCall::Done { .. } => Exposure::Action(PLANNER_CARD_DONE),
        PlannerCall::Remove { .. } => Exposure::Action(PLANNER_CARD_REMOVE),
        PlannerCall::Brief { .. } => Exposure::Action(PLANNER_CARD_BRIEF),
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CardFacts {
    pub plan_waiting: bool,
    pub asks: bool,
    pub running: bool,
    pub done: bool,
    pub claimed: bool,
    pub had_turn: bool,
}

pub fn column(facts: CardFacts) -> Column {
    if facts.plan_waiting || facts.asks {
        Column::NeedsYou
    } else if facts.running {
        Column::Running
    } else if facts.done {
        Column::Done
    } else if facts.claimed || facts.had_turn {
        Column::Review
    } else {
        Column::Queued
    }
}

pub fn column_order(column: Column) -> usize {
    COLUMNS
        .iter()
        .position(|known| *known == column)
        .unwrap_or(COLUMNS.len())
}

fn column_label(column: Column) -> &'static str {
    match column {
        Column::NeedsYou => "needs you",
        Column::Running => "running",
        Column::Review => "review",
        Column::Queued => "queued",
        Column::Done => "done",
    }
}

fn kept_ms() -> UnixMs {
    DAY_MS * UnixMs::from(DONE_KEPT_DAYS)
}

pub fn done_hidden(done_ms: UnixMs, now_ms: UnixMs) -> bool {
    now_ms.saturating_sub(done_ms) >= kept_ms()
}

pub fn days_left(done_ms: UnixMs, now_ms: UnixMs) -> u8 {
    let left = done_ms
        .saturating_add(kept_ms())
        .saturating_sub(now_ms)
        .max(0);
    let days = left.saturating_add(DAY_MS - 1) / DAY_MS;
    u8::try_from(days.min(UnixMs::from(DONE_KEPT_DAYS))).unwrap_or(DONE_KEPT_DAYS)
}

pub fn agent_label(row: &SessionRow) -> String {
    sessions::engine_and_model(row).0
}

pub fn card_meta(row: &SessionRow, turns: usize) -> String {
    let plural = if turns == 1 { "" } else { "s" };
    format!("{} · {turns} turn{plural}", snake(&row.settings.mode))
}

pub fn turn_line(n: u32, mode: AgentMode, outcome: Option<&TurnEnd>) -> String {
    let outcome = match outcome {
        None => "running",
        Some(TurnEnd::Completed { .. }) => "completed",
        Some(TurnEnd::Interrupted) => "stopped",
        Some(TurnEnd::TimedOut { .. }) => "timed out",
        Some(TurnEnd::Failed { .. }) => "failed",
    };
    format!("turn {n} {} · {outcome}", snake(&mode))
}

pub fn origin(actor: Option<SessionId>) -> String {
    actor.map_or_else(
        || DONE_BY_PERSON.to_owned(),
        |session| format!("agent:{}", session.0),
    )
}

pub fn task_prompt(actor: Option<SessionId>, brief: &str) -> String {
    let task = match actor {
        Some(session) => format!("[task from session #{}] {brief}", session.0),
        None => brief.to_owned(),
    };
    format!("{task}\n\n{STEPS_LINE}")
}

pub fn brief_changed_line(session: SessionId) -> String {
    format!(
        "[forge] The task brief changed since your last turn. Read it: forge_read(\"{PLANNER_CARD}\", {{\"session\": {}}})",
        session.0
    )
}

pub fn task_note(session: SessionId) -> String {
    format!(
        "[forge] Planner task: forge_read(\"{PLANNER_CARD}\", {{\"session\": {}}}) has its brief, steps and note; tick steps off as you finish (session.ledger.patch).",
        session.0
    )
}

pub fn claimed_by(session: SessionId) -> String {
    format!("session #{}", session.0)
}

pub fn changed_payload(card: &CardRow, removed: bool) -> Value {
    json!({
        "session": card.session,
        "project": card.project,
        "column": card.column,
        "rank": card.rank,
        "removed": removed,
    })
}

pub fn done_refusal(session: SessionId) -> CallRefusal {
    CallRefusal::PeopleOnly {
        why: format!(
            "an agent claims a task with forge_do(\"{PLANNER_CARD_MOVE}\", {{\"session\": {}, \"to\": \"review\"}}); the user, or a check run that passes after the claim, marks it done",
            session.0
        ),
    }
}

pub fn own_stop_refusal(session: SessionId) -> CallRefusal {
    CallRefusal::PeopleOnly {
        why: format!(
            "session #{} is your own session or your lead; end your turn instead, or ask the user to stop it",
            session.0
        ),
    }
}

fn refused(err: CallRefusal) -> SurfaceError {
    let (code, next) = match &err {
        CallRefusal::NotFound { .. } => (
            SurfaceErrorCode::NotFound,
            Some(format!(
                "forge_read(\"{PLANNER_CARDS}\") lists this project's cards"
            )),
        ),
        CallRefusal::PeopleOnly { .. } => (SurfaceErrorCode::NotAllowed, None),
        CallRefusal::Busy { .. } => (SurfaceErrorCode::Busy, None),
        CallRefusal::Stale { .. } => (SurfaceErrorCode::Stale, None),
        CallRefusal::Failed { .. } => (SurfaceErrorCode::Internal, None),
        CallRefusal::Invalid { .. } | CallRefusal::Exists { .. } | CallRefusal::TooLarge { .. } => {
            (
                SurfaceErrorCode::BadInput,
                Some(format!(
                    "forge_read(\"{PLANNER_CARDS}\") shows each card's state; fix the input as said and call again"
                )),
            )
        }
    };
    SurfaceError {
        code,
        message: err.to_string(),
        valid: Vec::new(),
        example: None,
        next,
    }
}

fn bad(message: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: message.to_owned(),
        valid: Vec::new(),
        example: None,
        next: None,
    }
}

fn flag(input: &Value, name: &str) -> bool {
    input.get(name).and_then(Value::as_bool).unwrap_or(false)
}

fn trimmed(input: &Value, name: &str) -> String {
    input
        .get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

fn session_of(input: &Value, ctx: &BindCtx) -> Result<SessionId, SurfaceError> {
    int_param(input, "session")
        .map(SessionId)
        .or_else(|| ctx.session.as_ref().map(|found| found.row.session.id))
        .ok_or_else(|| bad("name the card's session: {\"session\": 42}"))
}

fn planner(call: PlannerCall) -> Request {
    Request::Planner { call }
}

fn bind_cards(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(planner(PlannerCall::Cards {
        project: input_project(params).unwrap_or(ctx.project),
        all: flag(params, "all"),
        column: params
            .get("column")
            .and_then(|value| serde_json::from_value::<Column>(value.clone()).ok()),
        older: flag(params, "older"),
        cursor: params
            .get("cursor")
            .and_then(Value::as_str)
            .map(str::to_owned),
    }))
}

fn bind_card(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(planner(PlannerCall::Card {
        session: session_of(params, ctx)?,
    }))
}

fn bind_create(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let title = trimmed(input, "title");
    let brief = trimmed(input, "brief");
    if title.is_empty() {
        return Err(bad("`title` is empty; say what the task is"));
    }
    if brief.is_empty() {
        return Err(bad("`brief` is empty; tell the new session what to do"));
    }
    Ok(planner(PlannerCall::Create {
        project: input_project(input).unwrap_or(ctx.project),
        title,
        brief,
        start: flag(input, "start"),
    }))
}

fn bind_move(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let to = match input.get("to").and_then(Value::as_str) {
        Some("review") => Some(Column::Review),
        Some(_) | None => None,
    };
    let before = int_param(input, "before").map(SessionId);
    let to_end = flag(input, "to_end");
    if before.is_some() && to_end {
        return Err(bad(
            "give `before` or `to_end`, not both: {\"before\": 42} or {\"to_end\": true}",
        ));
    }
    if to.is_none() && before.is_none() && !to_end {
        return Err(bad(
            "say where: {\"to\": \"review\"} claims the task done, {\"before\": 42} or {\"to_end\": true} reorders",
        ));
    }
    let result = Some(trimmed(input, "result")).filter(|result| !result.is_empty());
    if result.is_some() && to.is_none() {
        return Err(bad(
            "`result` goes with a claim: {\"to\": \"review\", \"result\": \"…\"}",
        ));
    }
    Ok(planner(PlannerCall::Move {
        session: session_of(input, ctx)?,
        to,
        before,
        to_end,
        result,
    }))
}

pub fn brief_intent(input: &Value, ctx: &BindCtx) -> Intent {
    let who = match &ctx.session {
        Some(found) => format!(
            "task #{} \"{}\"",
            found.row.session.id.0,
            cut(&found.row.session.title, TITLE_CHARS)
        ),
        None => format!("task #{}", int_param(input, "session").unwrap_or_default()),
    };
    let brief = trimmed(input, "brief")
        .replace("\r\n", "\n")
        .replace('\n', " / ");
    Intent {
        what: format!("Change the brief of {who}"),
        targets: card_lines("new brief", &brief),
        undo: None,
    }
}

fn bind_brief(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let brief = trimmed(input, "brief");
    if brief.is_empty() {
        return Err(bad("`brief` is empty; say what the task is"));
    }
    Ok(planner(PlannerCall::Brief {
        session: session_of(input, ctx)?,
        brief,
        was: input.get("was").and_then(Value::as_str).map(str::to_owned),
    }))
}

fn bind_start(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(planner(PlannerCall::Start {
        session: session_of(input, ctx)?,
    }))
}

fn bind_stop(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(planner(PlannerCall::Stop {
        session: session_of(input, ctx)?,
    }))
}

fn bind_done(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(planner(PlannerCall::Done {
        session: session_of(input, ctx)?,
    }))
}

fn bind_remove(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(planner(PlannerCall::Remove {
        session: session_of(input, ctx)?,
        restore: flag(input, "restore"),
    }))
}

fn checks_part(checks: &ChecksLine) -> String {
    match checks.finished_ms {
        None => "checks running".to_owned(),
        Some(_) if checks.failed == 0 && checks.passed == checks.total => {
            format!("checks pass {}/{}", checks.passed, checks.total)
        }
        Some(_) => format!("checks fail {}/{}", checks.failed, checks.total),
    }
}

fn card_line(card: &CardRow, now_ms: UnixMs, all: bool) -> String {
    let mut line = format!(
        "#{} {} · {}",
        card.session.0,
        cut(&card.title, TITLE_CHARS),
        card.agent
    );
    if all {
        line.push_str(&format!(" · project {}", card.project.0));
    }
    if card.heads.1 > 0 {
        line.push_str(&format!(" · heads {}/{}", card.heads.0, card.heads.1));
    }
    if card.steps.1 > 0 {
        line.push_str(&format!(" · steps {}/{}", card.steps.0, card.steps.1));
    }
    if let Some(next) = &card.next {
        line.push_str(&format!(" · next: {}", cut(next, NEXT_CHARS)));
    }
    if let Some(ask) = &card.ask {
        line.push_str(&format!(
            " · asks #{}: {}",
            ask.approval.0,
            cut(&ask.what, ASK_CHARS)
        ));
    }
    if let Some(claim) = &card.claim {
        line.push_str(&format!(" · claimed {} ago", age(now_ms, claim.at_ms)));
    }
    if let Some(checks) = &card.checks {
        line.push_str(&format!(" · {}", checks_part(checks)));
    }
    if let Some(days) = card.days_left {
        line.push_str(&format!(" · {days}d left"));
    }
    line
}

fn cards_text(page: &CardsPage, params: &Value, ctx: &RenderCtx) -> String {
    let all = flag(params, "all");
    let older = flag(params, "older");
    let mut text = PLANNER_CARDS.to_owned();
    if all {
        text.push_str(" · all projects");
    } else if let Some(project) = input_project(params).or(ctx.only_project) {
        text.push_str(&format!(" · project {}", project.0));
    }
    if let Some(column) = params.get("column").and_then(Value::as_str) {
        text.push_str(&format!(" · column {column}"));
    }
    if older {
        text.push_str(" · done over 7 days ago");
    }
    match page.cards.len() {
        0 => text.push_str(" · no cards"),
        1 => text.push_str(" · 1 card"),
        n => text.push_str(&format!(" · {n} cards")),
    }
    text.push_str(&format!(" · rev {}", ctx.rev));
    let mut cut_rows = 0;
    for column in COLUMNS {
        let mut head = Some(column_label(column));
        for card in page.cards.iter().filter(|card| card.column == column) {
            let line = card_line(card, ctx.now_ms, all);
            let head_len = head.map_or(0, |label| label.len() + 2);
            if text.len() + head_len + 1 + line.len() > TEXT_CAP_BYTES - 160 {
                cut_rows += 1;
                continue;
            }
            if let Some(label) = head.take() {
                text.push_str(&format!("\n{label}:"));
            }
            text.push('\n');
            text.push_str(&line);
        }
    }
    if cut_rows > 0 {
        text.push_str(&format!(
            "\n… {cut_rows} more: forge_read(\"{PLANNER_CARDS}\", {{\"format\": \"json\"}})"
        ));
    }
    if page.hidden_done > 0 {
        text.push_str(&format!(
            "\n{} done over 7 days ago: forge_read(\"{PLANNER_CARDS}\", {{\"older\": true}})",
            page.hidden_done
        ));
    }
    if let Some(cursor) = &page.cursor {
        text.push_str(&format!(
            "\nmore: forge_read(\"{PLANNER_CARDS}\", {{\"cursor\": \"{cursor}\"}})"
        ));
    }
    if page.cards.is_empty() && page.hidden_done == 0 && !older {
        text.push_str(&format!(
            "\nadd one: forge_do(\"{PLANNER_TASK_CREATE}\", {{\"title\": \"…\", \"brief\": \"…\"}})"
        ));
    }
    text
}

fn render_cards(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let page = match reply {
        Reply::Planner {
            reply: PlannerReply::Cards(page),
        } => page,
        Reply::Planner {
            reply: PlannerReply::Refused(err),
        } => return Err(refused(err)),
        _ => return Err(unexpected_reply(PLANNER_CARDS)),
    };
    let mut listed = page.clone();
    for card in &mut listed.cards {
        card.result = None;
    }
    let data = serde_json::to_value(&listed).unwrap_or(Value::Null);
    let text = if ReadFormat::of(params) == ReadFormat::Json {
        data.to_string()
    } else {
        cards_text(&page, params, ctx)
    };
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more: page.cursor,
    })
}

fn detail_text(detail: &CardDetail, now_ms: UnixMs) -> String {
    let card = &detail.card;
    let mut lines = vec![
        format!(
            "#{} {} · {} · {} · project {}",
            card.session.0,
            cut(&card.title, TITLE_CHARS),
            column_label(card.column),
            card.agent,
            card.project.0
        ),
        format!("{} · {} tokens", card.meta, tokens(card.tokens)),
    ];
    let mut state = Vec::new();
    if let Some(ask) = &card.ask {
        state.push(format!(
            "asks #{}: {}",
            ask.approval.0,
            cut(&ask.what, ASK_CHARS)
        ));
    }
    if let Some(claim) = &card.claim {
        state.push(format!(
            "claimed {} ago by {}",
            age(now_ms, claim.at_ms),
            claim.by
        ));
    }
    if let Some(checks) = &card.checks {
        state.push(format!("{} (run #{})", checks_part(checks), checks.run.0));
    }
    if let Some(days) = card.days_left {
        state.push(format!("done, {days}d left on the board"));
    }
    if !state.is_empty() {
        lines.push(state.join(" · "));
    }
    match &detail.brief {
        Some(brief) => lines.push(format!("brief:\n{brief}")),
        None => lines.push("brief: not written".to_owned()),
    }
    if !detail.steps.is_empty() {
        lines.push(format!("steps: {} of {} done", card.steps.0, card.steps.1));
        for (index, step) in detail.steps.iter().enumerate() {
            lines.push(format!(
                "  {}. {} · {}",
                index + 1,
                step.state.word(),
                step.text
            ));
        }
    }
    if !detail.note.is_empty() {
        lines.push(format!("note: {}", detail.note));
    }
    if let Some(result) = &card.result {
        lines.push(format!("result: {result}"));
    }
    let kept = lines.len();
    lines.push("tree:".to_owned());
    for node in &detail.tree {
        let pad = "  ".repeat(usize::from(node.depth));
        lines.push(format!("{pad}{} · {}", node.label, node.phase));
    }
    if !detail.timeline.is_empty() {
        lines.push("turns:".to_owned());
        for item in &detail.timeline {
            lines.push(format!("{} ago {}", age(now_ms, item.at_ms), item.text));
        }
    }
    for line in &detail.log {
        lines.push(cut(line, LOG_CHARS));
    }
    let mut size = 0;
    let fitting = lines
        .iter()
        .take_while(|line| {
            size += line.len() + 1;
            size <= CARD_TEXT_CAP_BYTES
        })
        .count();
    lines.truncate(fitting.max(kept));
    lines.join("\n")
}

fn render_card(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let detail = match reply {
        Reply::Planner {
            reply: PlannerReply::Card(detail),
        } => detail,
        Reply::Planner {
            reply: PlannerReply::Refused(err),
        } => return Err(refused(err)),
        _ => return Err(unexpected_reply(PLANNER_CARD)),
    };
    let data = serde_json::to_value(&detail).unwrap_or(Value::Null);
    let text = if ReadFormat::of(params) == ReadFormat::Json {
        data.to_string()
    } else {
        detail_text(&detail, ctx.now_ms)
    };
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more: None,
    })
}

fn render_act(reply: Reply, input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let Reply::Planner { reply } = reply else {
        return Err(unexpected_reply(FEATURE));
    };
    let (text, data, undo) = match reply {
        PlannerReply::Created { session, turn } => {
            let title = echo(input, "title", TITLE_CHARS).unwrap_or_default();
            let s = session.0;
            let text = match turn {
                Some(turn) => format!(
                    "added task #{s} \"{title}\" · turn #{} started\nwatch: forge_wait([\"{SESSION_TURN_ENDED}\"], 55, session={s})",
                    turn.0
                ),
                None => format!(
                    "added task #{s} \"{title}\" · queued\nstart it: forge_do(\"{PLANNER_CARD_START}\", {{\"session\": {s}}})"
                ),
            };
            (
                text,
                json!({"session": s, "turn": turn.map(|turn| turn.0)}),
                None,
            )
        }
        PlannerReply::Moved {
            session,
            column,
            rank,
        } => {
            let mut text = format!(
                "card #{} is in {} · rank {rank}",
                session.0,
                column_label(column)
            );
            if ctx.caller.is_some() && input.get("to").and_then(Value::as_str) == Some("review") {
                text.push_str(
                    "\nclaimed: the user, or a check run that passes after this claim, marks it done",
                );
            }
            (
                text,
                json!({"session": session.0, "column": column, "rank": rank}),
                None,
            )
        }
        PlannerReply::Started { session, turn } => (
            format!(
                "started task #{} · turn #{}\nwatch: forge_wait([\"{SESSION_TURN_ENDED}\"], 55, session={})",
                session.0, turn.0, session.0
            ),
            json!({"session": session.0, "turn": turn.0}),
            None,
        ),
        PlannerReply::Stopped { session } => (
            format!(
                "stopped the running turns of session #{} and its heads",
                session.0
            ),
            json!({"session": session.0}),
            None,
        ),
        PlannerReply::Briefed { session } => (
            format!("saved the brief of task #{}", session.0),
            json!({"session": session.0}),
            None,
        ),
        PlannerReply::Done { session } => (
            format!("marked task #{} done", session.0),
            json!({"session": session.0}),
            None,
        ),
        PlannerReply::Removed { session, restored } => {
            if restored {
                (
                    format!("put card #{} back on the board", session.0),
                    json!({"session": session.0, "restored": true}),
                    None,
                )
            } else {
                (
                    format!("took card #{} off the board", session.0),
                    json!({"session": session.0, "restored": false}),
                    Some(format!(
                        "forge_do(\"{PLANNER_CARD_REMOVE}\", {{\"session\": {}, \"restore\": true}})",
                        session.0
                    )),
                )
            }
        }
        PlannerReply::Refused(err) => return Err(refused(err)),
        PlannerReply::Cards(_) | PlannerReply::Card(_) => return Err(unexpected_reply(FEATURE)),
    };
    Ok(ActOutcome { text, data, undo })
}

fn render_changed(event: &Event) -> Option<String> {
    let session = event.payload.get("session").and_then(Value::as_i64)?;
    let column: Column = serde_json::from_value(event.payload.get("column")?.clone()).ok()?;
    if event.payload.get("removed").and_then(Value::as_bool) == Some(true) {
        return Some(format!("planner card #{session} left the board"));
    }
    Some(format!(
        "planner card #{session} is in {}",
        column_label(column)
    ))
}
