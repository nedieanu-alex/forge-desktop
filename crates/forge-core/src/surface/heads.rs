use serde_json::{Value, json};

use super::catalogue::{ReadFormat, age, cut, finish, int_param, snake, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::spec::{ActionSpec, BindCtx, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope};
use crate::SessionId;
use crate::hydra::{HeadCall, HeadDiff, HeadId, HeadReply};
use crate::ipc::{Reply, Request};

pub const FEATURE: &str = "heads";
pub const HEAD_DIFF: &str = "head.diff";
pub const TEAM_LIST: &str = "team.list";

pub const EXPOSE_DIFF: Exposure = Exposure::Resource(HEAD_DIFF);
pub const EXPOSE_TEAM: Exposure = Exposure::Resource(TEAM_LIST);

pub const LATER: &[&str] = &[];

pub const TEXT_CAP_BYTES: usize = 3_200;
const FOOTER_BYTES: usize = 160;
const MAX_FILES: usize = 20;
const MAX_TEAM_ROWS: usize = 24;
const TASK_CHARS: usize = 70;
const NOW_CHARS: usize = 50;
const PATH_CHARS: usize = 100;

pub static ACTIONS: [ActionSpec; 0] = [];
pub static EVENTS: [EventSpec; 0] = [];

pub static RESOURCES: [ResourceSpec; 2] = [
    ResourceSpec {
        id: HEAD_DIFF,
        feature: FEATURE,
        help: "a Hydra head's diff against its base (your own heads)",
        label: "Head diff",
        scope: Scope::Project,
        params: Schema {
            props: &[
                Prop {
                    name: "head",
                    ty: Ty::Int {
                        min: 1,
                        max: i64::MAX,
                    },
                    required: true,
                    help: "head id from subagent_list",
                },
                Prop {
                    name: "lead",
                    ty: Ty::Int {
                        min: 1,
                        max: i64::MAX,
                    },
                    required: false,
                    help: "lead session id; agents are always their own lead",
                },
            ],
        },
        fields: &["head", "files", "added", "removed", "truncated"],
        bind: bind_diff,
        render: render_diff,
    },
    ResourceSpec {
        id: TEAM_LIST,
        feature: FEATURE,
        help: "the lead and its heads: role, state, task, step, changes, age",
        label: "Show the team",
        scope: Scope::Session,
        params: Schema {
            props: &[Prop {
                name: "session",
                ty: Ty::Int {
                    min: 1,
                    max: i64::MAX,
                },
                required: false,
                help: "lead session id; default your own",
            }],
        },
        fields: &[
            "id", "role", "phase", "task", "now", "added", "removed", "files",
        ],
        bind: bind_team,
        render: render_team,
    },
];

fn bind_diff(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let head = int_param(params, "head")
        .map(HeadId)
        .ok_or_else(|| SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: "`head.diff`: missing field `head`".to_owned(),
            valid: Vec::new(),
            example: Some("forge_read(\"head.diff\", {\"head\": 5})".to_owned()),
            next: Some("list your heads with subagent_list".to_owned()),
        })?;
    let lead = int_param(params, "lead")
        .map(SessionId)
        .or(ctx.caller)
        .ok_or_else(|| SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: "`head.diff`: a person names the lead session".to_owned(),
            valid: Vec::new(),
            example: Some("forge_read(\"head.diff\", {\"head\": 5, \"lead\": 42})".to_owned()),
            next: None,
        })?;
    Ok(Request::Heads {
        cap: None,
        lead: Some(lead),
        call: HeadCall::Diff { head },
    })
}

fn bind_team(_params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let lead = ctx
        .session
        .as_ref()
        .filter(|found| !found.is_head)
        .map(|found| found.row.session.id)
        .ok_or_else(|| SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: "`team.list` reads one lead's team; name the lead session".to_owned(),
            valid: Vec::new(),
            example: Some("forge_read(\"team.list\", {\"session\": 42})".to_owned()),
            next: Some("a head asks its lead; a person names the lead session".to_owned()),
        })?;
    Ok(Request::Heads {
        cap: None,
        lead: Some(lead),
        call: HeadCall::Team,
    })
}

fn render_team(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Heads {
        reply: HeadReply::Listed(view),
    } = reply
    else {
        return Err(unexpected_reply(TEAM_LIST));
    };
    let lead = view
        .heads
        .first()
        .map(|row| row.lead)
        .or_else(|| int_param(params, "session").map(SessionId))
        .or(ctx.caller);
    let lead_label = lead.map_or_else(String::new, |id| format!(" · lead #{}", id.0));
    let n = view.heads.len();
    let mut text = format!(
        "{TEAM_LIST}{lead_label} · {n} head{} · rev {}",
        if n == 1 { "" } else { "s" },
        ctx.rev
    );
    let mut shown = 0;
    for row in view.heads.iter().take(MAX_TEAM_ROWS) {
        let mut line = format!(
            "\nhead {} · {} · {}",
            row.id.0,
            cut(row.role.as_str(), 30),
            snake(&row.phase)
        );
        if let Some(task) = &row.task {
            line.push_str(&format!(" · \"{}\"", cut(task, TASK_CHARS)));
        }
        if let Some(now) = &row.now {
            line.push_str(&format!(" · {}", cut(now, NOW_CHARS)));
        }
        line.push_str(&format!(
            " · +{} −{} · {} file{}",
            row.added,
            row.removed,
            row.files,
            if row.files == 1 { "" } else { "s" }
        ));
        if row.created_ms > 0 {
            line.push_str(&format!(" · {}", age(ctx.now_ms, row.created_ms)));
        }
        if text.len() + line.len() > TEXT_CAP_BYTES - FOOTER_BYTES {
            break;
        }
        text.push_str(&line);
        shown += 1;
    }
    if shown < n {
        text.push_str(&format!("\n… {} more heads", n - shown));
    }
    let data = json!({
        "lead": lead.map(|id| id.0),
        "heads": view.heads.iter().take(MAX_TEAM_ROWS).map(|row| json!({
            "id": row.id.0,
            "role": row.role.as_str(),
            "phase": snake(&row.phase),
            "task": row.task,
            "now": row.now,
            "added": row.added,
            "removed": row.removed,
            "files": row.files,
            "merged": row.merged,
            "created_ms": row.created_ms,
        })).collect::<Vec<_>>(),
    });
    let mut out = finish(text, data, params, ctx);
    out.more = (n > shown).then(|| format!("{} more heads; read with format json", n - shown));
    Ok(out)
}

fn cut_bytes(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn render_diff(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Heads {
        reply: HeadReply::Diff(diff),
    } = reply
    else {
        return Err(unexpected_reply(HEAD_DIFF));
    };
    let added: u32 = diff.files.iter().map(|f| f.added).sum();
    let removed: u32 = diff.files.iter().map(|f| f.removed).sum();
    let mut text = format!(
        "head #{} · {} files · +{added} −{removed} · rev {}",
        diff.head.0,
        diff.files.len(),
        ctx.rev
    );
    for file in diff.files.iter().take(MAX_FILES) {
        text.push_str(&format!(
            "\n{} +{} −{}",
            cut(&file.path, PATH_CHARS),
            file.added,
            file.removed
        ));
    }
    if diff.files.len() > MAX_FILES {
        text.push_str(&format!("\n… {} more files", diff.files.len() - MAX_FILES));
    }
    let room = TEXT_CAP_BYTES.saturating_sub(text.len() + FOOTER_BYTES + 2);
    let shown = cut_bytes(&diff.patch, room);
    if !shown.is_empty() {
        text.push_str("\n\n");
        text.push_str(shown);
    }
    if shown.len() < diff.patch.len() || diff.truncated {
        text.push_str(&format!(
            "\n… patch cut at {} of {} bytes; truncated by Hydra: {}",
            shown.len(),
            diff.patch.len(),
            if diff.truncated { "yes" } else { "no" }
        ));
    }
    let data = head_diff_data(&diff, added, removed);
    if ReadFormat::of(params) == ReadFormat::Json {
        text = data.to_string();
    }
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more: None,
    })
}

fn head_diff_data(diff: &HeadDiff, added: u32, removed: u32) -> Value {
    json!({
        "head": diff.head.0,
        "added": added,
        "removed": removed,
        "truncated": diff.truncated,
        "files": diff
            .files
            .iter()
            .map(|f| json!({"path": f.path, "added": f.added, "removed": f.removed}))
            .collect::<Vec<_>>(),
        "patch_bytes": diff.patch.len(),
    })
}
