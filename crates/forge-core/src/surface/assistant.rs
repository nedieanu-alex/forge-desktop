use serde_json::{Value, json};

use super::catalogue::{age, cut, finish, unexpected_reply};
use super::error::{SurfaceError, refusal};
use super::exposure::Exposure;
use super::schema::Schema;
use super::sessions::{FEATURE, PROJECT, TITLE_CHARS};
use super::spec::{BindCtx, ReadOutcome, RenderCtx, ResourceSpec, Scope};
use crate::engine::TurnEnd;
use crate::ipc::{Reply, Request};
use crate::ipc_session::{AssistantWork, SessionCall, SessionReply};

pub const SESSION_ASSISTANT: &str = "session.assistant";
pub const EXPOSE_ASSISTANT: Exposure = Exposure::Resource(SESSION_ASSISTANT);

pub const NOTE_MAX_BYTES: usize = 1_400;
pub const ENDED_MAX_BYTES: usize = 600;
const ENDED_SHOWN: usize = 8;
const WORK_SHOWN: usize = 20;

pub const NOTE: &str = "\
[forge] You are the person's assistant for the whole app. Act through Forge's own actions; forge_find(\"words\") finds their ids.
- Begin with one to three short plain sentences: Forge can read them aloud. Put lists, code, paths and tables after them.
- Answer small questions yourself. Give larger work its own chat: planner.task.create {title, brief, start: true}. For work that must not change files: session.create {}, then session.send {session, text, mode: \"ask\"}.
- Hydra team: session.create, session.configure with a pair from `pairs` (the person gets a card), then session.send.
- SEO: seo.sites, then seo.audit.run. Automations: workflow.draft or workflow.save; the person turns one on, then workflow.start. See how they went with seo.site and workflow.runs.
- To show something: panel.show or settings.open.
- One Windows program, if the person turned that on: pc.apps, pc.use (asks), pc.read, pc.act.
- When the person wants the result, say in one sentence what you started, forge_wait for session.turn.ended, and answer with what came out. Otherwise say what you started and end your turn: Forge tells you with the person's next message when it ends.
- Call a chat by its title, not its number.
- Starting or changing things needs a Build turn. Approvals, gates, grants and remote access are the person's to decide. If something is refused, say so; do not look for a way around it.";

pub static RESOURCES: [ResourceSpec; 1] = [ResourceSpec {
    id: SESSION_ASSISTANT,
    feature: FEATURE,
    help: "the person's assistant chat in this project and the chats it started",
    label: "Assistant chat",
    scope: Scope::Project,
    params: Schema { props: &[PROJECT] },
    fields: &["session", "running", "work"],
    bind,
    render,
}];

fn bind(_params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Session {
        call: SessionCall::Assistant {
            project: ctx.project,
        },
    })
}

fn end_word(end: &TurnEnd) -> &'static str {
    match end {
        TurnEnd::Completed {
            exit_code: None | Some(0),
        } => "finished",
        TurnEnd::Interrupted => "stopped",
        TurnEnd::TimedOut { .. } => "timed out",
        TurnEnd::Completed { .. } | TurnEnd::Failed { .. } => "failed",
    }
}

fn quoted(title: &str) -> String {
    format!("\"{}\"", cut(title.trim(), TITLE_CHARS).replace('"', "'"))
}

pub fn ended_line(work: &[AssistantWork]) -> Option<String> {
    let rows: Vec<String> = work
        .iter()
        .filter_map(|row| {
            let end = row.outcome.as_ref()?;
            Some(format!(
                "#{} {} {}",
                row.session.0,
                quoted(&row.title),
                end_word(end)
            ))
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    (1..=rows.len().min(ENDED_SHOWN)).rev().find_map(|shown| {
        let more = match rows.len() - shown {
            0 => String::new(),
            left => format!("; {left} more in {SESSION_ASSISTANT}"),
        };
        let line = format!(
            "[forge] Ended since your last turn: {}{more}. session.transcript has their answers.",
            rows[..shown].join("; ")
        );
        (line.len() <= ENDED_MAX_BYTES).then_some(line)
    })
}

fn work_line(row: &AssistantWork, now_ms: crate::UnixMs) -> String {
    let state = match (row.running, &row.outcome, row.ended_ms) {
        (true, _, _) => "running".to_owned(),
        (false, Some(end), Some(at)) => format!("{} {} ago", end_word(end), age(now_ms, at)),
        (false, _, _) => "not started".to_owned(),
    };
    format!(
        "#{} {state} · project #{} · {}",
        row.session.0,
        row.project.0,
        quoted(&row.title)
    )
}

fn render(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let view = match reply {
        Reply::Session {
            reply: SessionReply::Assistant(view),
        } => view,
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => {
            return Err(refusal(
                super::error::SurfaceErrorCode::NotFound,
                err.to_string(),
                None,
            ));
        }
        _ => return Err(unexpected_reply(SESSION_ASSISTANT)),
    };
    let own = view.session.is_some() && ctx.caller == view.session;
    let seen: Vec<&AssistantWork> = view
        .work
        .iter()
        .filter(|row| own || ctx.only_project.is_none_or(|only| only == row.project))
        .collect();
    let head = match view.session {
        Some(session) => format!(
            "assistant: session #{} · {}",
            session.0,
            if view.running { "running" } else { "idle" }
        ),
        None => "no assistant chat in this project; only the person starts one".to_owned(),
    };
    let mut lines = vec![format!("{SESSION_ASSISTANT} · rev {}", ctx.rev), head];
    lines.extend(
        seen.iter()
            .take(WORK_SHOWN)
            .map(|row| work_line(row, ctx.now_ms)),
    );
    if seen.len() > WORK_SHOWN {
        lines.push(format!("{} older not shown", seen.len() - WORK_SHOWN));
    }
    let data = json!({
        "session": view.session,
        "running": view.running,
        "work": seen.iter().take(WORK_SHOWN).collect::<Vec<_>>(),
    });
    Ok(finish(lines.join("\n"), data, params, ctx))
}
