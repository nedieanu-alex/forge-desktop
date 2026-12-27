use serde_json::{Value, json};

use super::catalogue::{age, cut, finish, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode, refusal};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::sessions::{FEATURE, TITLE_CHARS};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::alone::{ALONE_CHANGED, Alone, REPORT_CHARS, WAKE_PREFIX, Wake};
use crate::engine::TurnEnd;
use crate::ipc::{Reply, Request};
use crate::ipc_session::{AssistantWork, SessionCall, SessionReply};
use crate::settings::{ASSISTANT_NAME_DEFAULT, ASSISTANT_NAME_MAX};
use crate::voice_pack::{TalkState, VOICE_PACK_CHANGED, VoicePackState, VoicePackView};
use crate::{Event, ProjectId};

pub const SESSION_ASSISTANT: &str = "session.assistant";
pub const EXPOSE_ASSISTANT: Exposure = Exposure::Resource(SESSION_ASSISTANT);

pub const SESSION_ALONE: &str = "session.alone";
pub const EXPOSE_ALONE: Exposure = Exposure::Action(SESSION_ALONE);
pub const SESSION_STOP_ALL: &str = "session.stop.all";
pub const EXPOSE_STOP_ALL: Exposure = Exposure::Action(SESSION_STOP_ALL);
pub const HIS_ONLY: &str = "only the person and their assistant do this";

pub const NOTE_MAX_BYTES: usize = 3_000;
pub const SESSION_VOICE: &str = "session.voice";
pub const EXPOSE_VOICE: Exposure = Exposure::Resource(SESSION_VOICE);
pub const SPOKEN: &str = "[forge] Spoken message: answer in one to three short spoken sentences, without lists, code, paths or tables unless asked; put longer material on screen. The microphone hears the whole room: if these words were clearly meant for someone else (a call, people nearby, a video), do nothing and answer only: (not for me)";
pub const ENDED_MAX_BYTES: usize = 600;
const ENDED_SHOWN: usize = 8;
const WORK_SHOWN: usize = 20;

pub const NOTE: &str = "\
[forge] You are the person's assistant for the whole app: one chat, every project. Act through Forge's own actions; forge_find(\"words\") finds their ids.
- An action without {project} works in the open project, named below. When it is unclear which one is meant, take the open one and say which. For another: {project: id}; `projects` lists them.
- Do what the person asks without asking back. Forge shows the person a card where your permissions need one. What is refused you leave out: go on with the rest, say so at the end, and look for no way around it.
- Begin with one to three short plain sentences: Forge can read them aloud. Put lists, code, paths and tables after them.
- Answer small questions yourself. Give larger work its own chat: planner.task.create {title, brief, start: true}. For work that must not change files: session.create {}, then session.send {session, text, mode: \"ask\"}.
- Hydra team: session.create, session.configure with a pair from `pairs` (the person gets a card), then session.send.
- SEO: seo.sites, then seo.audit.run. Automations: workflow.draft or workflow.save, workflow.enable, then workflow.start. See how they went with seo.site and workflow.runs.
- When the person wants it you may also do what is otherwise only theirs: workflow.enable, seo.site.add, seo.site.link, planner.card.done, and session.answer for a question of a chat you started.
- Your notes are README.md in your own folder; each new day starts a new chat with them. Keep the person's lasting wishes and unfinished work there and nowhere else, short, never a password or key.
- A web page opens in Forge's own browser: browser_navigate, then forge_do(\"browser.show\", {}) so the person sees it. Never start Chrome or another browser on this PC for it, unless the person names that browser.
- To show something else: panel.show or settings.open. The window itself acts on \"show me\", \"minimize\" and \"full screen\".
- To take a new name the person gives you: settings.set {key: \"assistant.name\", text}.
- One Windows program, if the person turned that on: pc.apps, pc.use (asks), pc.read, pc.act.
- When the person wants the result, say in one sentence what you started, forge_wait for session.turn.ended, and answer with what came out. Otherwise say what you started and end your turn: Forge tells you with the person's next message when it ends.
- When the person leaves you to work alone (\"work on this tonight\"): session.alone {on: true} and follow what it answers. To stop every agent: session.stop.all.
- Call a chat by its title, not its number.
- Starting or changing things needs a Build turn. Passwords, keys, the Vault, remote access and permissions stay with the person.";

pub const NOTES_FILE: &str = "README.md";
pub const NOTES_MAX_BYTES: usize = 4_096;
pub const NOTES_FIRST: &str = "\
# Notes

Your assistant keeps this file, and you may change it. It reads it at the start of each day.

## What you like

## Unfinished work
";

pub fn notes_block(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text == NOTES_FIRST.trim() {
        return None;
    }
    let mut end = text.len().min(NOTES_MAX_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let more = if end < text.len() {
        "\n(cut here; read the file for the rest, and shorten it)"
    } else {
        ""
    };
    Some(format!(
        "[forge] Your notes from earlier days, {NOTES_FILE}:\n{}{more}\n[forge] End of your notes.",
        &text[..end]
    ))
}

pub fn open_line(project: Option<(ProjectId, &str, &str)>) -> String {
    match project {
        Some((id, name, root)) => format!(
            "[forge] Open project: {} (id {}), {root}.",
            quoted(name),
            id.0
        ),
        None => "[forge] No project is open; name one in every action.".to_owned(),
    }
}

pub fn name_line(name: &str) -> String {
    let plain: String = name
        .chars()
        .filter(|c| {
            !c.is_control() && !"\"'`\u{2018}\u{2019}\u{201c}\u{201d}\u{2028}\u{2029}".contains(*c)
        })
        .take(ASSISTANT_NAME_MAX as usize)
        .collect();
    let plain = match plain.trim() {
        "" => ASSISTANT_NAME_DEFAULT,
        name => name,
    };
    format!("[forge] Your name is \"{plain}\".")
}

const ALONE_ON: &str = "\
You now work alone; nobody answers. Forge refuses at once whatever would ask the person and writes it on their list.
- Now say back in one or two sentences what you will do and what you leave out: without their \"full control\" that is sending out or pushing, deleting for good, installing, other programs.
- Then work. A refused step: leave it, go on with the rest, look for no way around it. Never ask a question; choose, and say in the report what you chose.
- Start larger work in its own chats and end your turn: Forge wakes you when one ends, and after a usage pause.
- When everything is done: session.alone {on: false, report}. The person reads and hears the report when they are back: what is done, what is not, in plain sentences.";
const ALONE_OFF: &str =
    "Working alone has ended. The person gets the report with what was set aside.";

pub static ACTIONS: [ActionSpec; 2] = [
    ActionSpec {
        id: SESSION_ALONE,
        feature: FEATURE,
        help: "the assistant works alone while the person is away; it ends with a report",
        label: "Work alone",
        class: Class::Write,
        scope: Scope::App,
        input: Schema {
            props: &[
                Prop {
                    name: "on",
                    ty: Ty::Bool,
                    required: true,
                    help: "true when the person leaves; false when everything is done",
                },
                Prop {
                    name: "report",
                    ty: Ty::Str {
                        max_len: REPORT_CHARS as u32,
                    },
                    required: false,
                    help: "with on: false: what is done and what is not, in plain sentences",
                },
            ],
        },
        output: "how to work alone, or that it ended",
        example: r#"{"on": false, "report": "The login works again and its tests pass."}"#,
        errors: &[SurfaceErrorCode::NotAllowed, SurfaceErrorCode::BadInput],
        undo: Undo::None,
        bind: bind_alone,
        render: render_alone,
        self_service: true,
        person: Some("the assistant screen, name menu, Work alone"),
    },
    ActionSpec {
        id: SESSION_STOP_ALL,
        feature: FEATURE,
        help: "people and their assistant only: stop every running agent and automation",
        label: "Stop everything",
        class: Class::Write,
        scope: Scope::App,
        input: Schema { props: &[] },
        output: "how many were stopped",
        example: "{}",
        errors: &[SurfaceErrorCode::NotAllowed],
        undo: Undo::None,
        bind: bind_stop_all,
        render: render_stop_all,
        self_service: true,
        person: Some("the assistant screen, name menu, Stop everything"),
    },
];

fn bind_alone(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let on = input.get("on").and_then(Value::as_bool).unwrap_or_default();
    let report = input.get("report").and_then(Value::as_str);
    Ok(Request::Session {
        call: SessionCall::AssistantAlone {
            on,
            report: report.map(|text| text.trim().to_owned()),
        },
    })
}

fn bind_stop_all(_input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Session {
        call: SessionCall::StopAll,
    })
}

fn his_only(reply: Reply, id: &str) -> Result<SessionReply, SurfaceError> {
    match reply {
        Reply::Session {
            reply: SessionReply::Refused(err),
        } => Err(refusal(
            SurfaceErrorCode::NotAllowed,
            err.to_string(),
            Some("leave this out and say so".to_owned()),
        )),
        Reply::Session { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

fn render_alone(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let SessionReply::AssistantAlone(alone) = his_only(reply, SESSION_ALONE)? else {
        return Err(unexpected_reply(SESSION_ALONE));
    };
    let text = if alone.is_some() { ALONE_ON } else { ALONE_OFF };
    Ok(ActOutcome {
        text: text.to_owned(),
        data: json!({ "on": alone.is_some() }),
        undo: None,
    })
}

fn render_stop_all(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let SessionReply::StoppedAll { count } = his_only(reply, SESSION_STOP_ALL)? else {
        return Err(unexpected_reply(SESSION_STOP_ALL));
    };
    Ok(ActOutcome {
        text: format!("stopped {count} running"),
        data: json!({ "stopped": count }),
        undo: None,
    })
}

pub fn alone_line(alone: &Alone, now: crate::UnixMs) -> String {
    let aside = match alone.aside.len() {
        0 => String::new(),
        1 => " 1 step is set aside for the person.".to_owned(),
        many => format!(" {many} steps are set aside for the person."),
    };
    let away = if alone.person_is_here(now) {
        "The person wrote a moment ago and may still answer a card within two minutes."
    } else {
        "Nobody answers; what would ask is refused and set aside."
    };
    format!(
        "[forge] You are working alone. {away}{aside} When everything is done: {SESSION_ALONE} {{on: false, report}}."
    )
}

pub const BACK_LINE: &str = "[forge] The person is back, so working alone has ended; they have the report on their screen. If they want you to go on alone, turn it on again.";

pub fn wake_prompt(wake: Wake, stopped: &[(crate::SessionId, String)]) -> String {
    let words = match wake {
        Wake::News => {
            "Work you started has ended. Look at how it went and go on with the rest.".to_owned()
        }
        Wake::Check => format!(
            "Nothing of yours is running. If something the person asked is still open, go on with it. If everything is done: {SESSION_ALONE} {{on: false, report}}."
        ),
        Wake::Resume if stopped.is_empty() => {
            "The usage pause is over. Go on where you stopped.".to_owned()
        }
        Wake::Resume => {
            let chats: Vec<String> = stopped
                .iter()
                .map(|(session, title)| format!("#{} {}", session.0, quoted(title)))
                .collect();
            format!(
                "The usage pause is over. These chats were stopped in the middle: {}. Tell each to go on (session.send), then go on yourself.",
                chats.join("; ")
            )
        }
    };
    format!("{WAKE_PREFIX} {words}")
}

pub static RESOURCES: [ResourceSpec; 2] = [
    ResourceSpec {
        id: SESSION_ASSISTANT,
        feature: FEATURE,
        help: "the person's assistant chat for the whole app and the chats it started",
        label: "Assistant chat",
        scope: Scope::App,
        params: Schema { props: &[] },
        fields: &["session", "running", "alone", "work"],
        bind,
        render,
    },
    ResourceSpec {
        id: SESSION_VOICE,
        feature: FEATURE,
        help: "the assistant's name, its spoken conversation and its voice download",
        label: "Assistant voice",
        scope: Scope::App,
        params: Schema { props: &[] },
        fields: &["name", "talk", "pack"],
        bind: bind_voice,
        render: render_voice,
    },
];

pub static EVENTS: [EventSpec; 2] = [
    EventSpec {
        topic: VOICE_PACK_CHANGED,
        feature: FEATURE,
        help: "the voice download moved on, finished, stopped or failed",
        hub_kind: VOICE_PACK_CHANGED,
        render: render_pack_changed,
    },
    EventSpec {
        topic: ALONE_CHANGED,
        feature: FEATURE,
        help: "the assistant began or ended working alone, or set a step aside",
        hub_kind: ALONE_CHANGED,
        render: render_alone_changed,
    },
];

fn render_alone_changed(event: &Event) -> Option<String> {
    let on = event.payload.get("on")?.as_bool()?;
    let aside = event.payload.get("aside")?.as_u64()?;
    Some(format!(
        "assistant works alone: {} · {aside} set aside",
        if on { "yes" } else { "no" }
    ))
}

fn render_pack_changed(event: &Event) -> Option<String> {
    let view: VoicePackView = serde_json::from_value(event.payload.clone()).ok()?;
    Some(pack_line(&view))
}

fn pack_line(view: &VoicePackView) -> String {
    let state = match &view.state {
        VoicePackState::Missing => "not downloaded".to_owned(),
        VoicePackState::Downloading => "downloading".to_owned(),
        VoicePackState::Stopped => "stopped".to_owned(),
        VoicePackState::Failed(why) => format!("failed: {}", cut(why, 160)),
        VoicePackState::Ready => "ready".to_owned(),
    };
    format!(
        "voice download {state} · {} of {} MB",
        view.have() / 1_000_000,
        view.bytes() / 1_000_000
    )
}

fn bind_voice(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::VoiceState)
}

fn render_voice(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let Reply::VoiceState { voice } = reply else {
        return Err(unexpected_reply(SESSION_VOICE));
    };
    let talk = match voice.talk {
        TalkState::Off => "off",
        TalkState::On => "on",
        TalkState::Muted => "muted",
    };
    let text = format!(
        "{SESSION_VOICE} · rev {}\nname {} · conversation {talk}\n{}\nOnly the person opens the microphone or downloads the voice, in the Forge window.",
        ctx.rev,
        quoted(&voice.name),
        pack_line(&voice.pack),
    );
    let data = json!({
        "name": voice.name,
        "talk": voice.talk,
        "pack": {
            "state": voice.pack.state,
            "have": voice.pack.have(),
            "bytes": voice.pack.bytes(),
        },
    });
    Ok(finish(text, data, params, ctx))
}

fn bind(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Session {
        call: SessionCall::Assistant {
            project: ProjectId(0),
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
        None => "no assistant chat yet; only the person starts one".to_owned(),
    };
    let mut lines = vec![format!("{SESSION_ASSISTANT} · rev {}", ctx.rev), head];
    if let Some(alone) = &view.alone {
        let held = match alone.held_until_ms {
            Some(_) => ", paused until the usage limit resets",
            None => "",
        };
        lines.push(format!(
            "working alone{held} · {} set aside",
            alone.aside.len()
        ));
    }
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
        "alone": view.alone.is_some(),
        "work": seen.iter().take(WORK_SHOWN).collect::<Vec<_>>(),
    });
    Ok(finish(lines.join("\n"), data, params, ctx))
}
