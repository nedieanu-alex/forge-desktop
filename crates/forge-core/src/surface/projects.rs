use std::path::PathBuf;

use serde_json::{Value, json};

use super::catalogue::{ReadFormat, cut, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::ipc::{Reply, Request};
use crate::ipc_activity::{ACTIVITY_EVENT, ProjectActivity};
use crate::{Event, Project, ProjectId};

pub const FEATURE: &str = "projects";
pub const PROJECTS: &str = "projects";
pub const PROJECT_OPEN: &str = "project.open";
pub const PROJECT_ACTIVITY: &str = "project.activity";
pub const ACTIVITY_CHANGED: &str = "project.activity.changed";
pub const PROJECT_SWITCH: &str = "project.switch";
pub const SWITCH_EVENT: &str = "ui.project.switch";
pub const GRANT_NOTE: &str = "others need the workspace grant; ask the user";

pub const EXPOSE_LIST: Exposure = Exposure::Resource(PROJECTS);
pub const EXPOSE_OPEN: Exposure = Exposure::Action(PROJECT_OPEN);
pub const EXPOSE_ACTIVITY: Exposure = Exposure::Resource(PROJECT_ACTIVITY);
pub const EXPOSE_SWITCH: Exposure = Exposure::Action(PROJECT_SWITCH);

pub const LATER: &[&str] = &[];

pub static ACTIONS: [ActionSpec; 2] = [
    ActionSpec {
        id: PROJECT_OPEN,
        feature: FEATURE,
        help: "open or add a project folder (others need the workspace grant)",
        label: "Open project…",
        class: Class::Write,
        scope: Scope::App,
        input: Schema {
            props: &[Prop {
                name: "root",
                ty: Ty::Str { max_len: 1024 },
                required: true,
                help: "the project's absolute folder",
            }],
        },
        output: "project id",
        example: r#"{"root": "/work/site"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NeedsGrant,
            SurfaceErrorCode::NotAllowed,
        ],
        undo: Undo::None,
        bind: bind_open,
        render: render_open,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: PROJECT_SWITCH,
        feature: FEATURE,
        help: "show another project in the user's Forge window; nothing running is stopped",
        label: "Switch project",
        class: Class::Write,
        scope: Scope::App,
        input: Schema {
            props: &[Prop {
                name: "project",
                ty: Ty::Int {
                    min: 1,
                    max: i64::MAX,
                },
                required: true,
                help: "project id from the projects list",
            }],
        },
        output: "asked",
        example: r#"{"project": 3}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NeedsGrant,
            SurfaceErrorCode::NotAllowed,
        ],
        undo: Undo::None,
        bind: bind_switch,
        render: render_switch,
        self_service: false,
        person: None,
    },
];

pub static EVENTS: [EventSpec; 1] = [EventSpec {
    topic: ACTIVITY_CHANGED,
    feature: FEATURE,
    help: "a project started or stopped working, or needs the user (waits for idle)",
    hub_kind: ACTIVITY_EVENT,
    render: render_activity_event,
}];

pub static RESOURCES: [ResourceSpec; 2] = [
    ResourceSpec {
        id: PROJECTS,
        feature: FEATURE,
        help: "projects you can work in, with ids and folders",
        label: "Project list",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &["id", "name", "root"],
        bind: bind_projects,
        render: render_projects,
    },
    ResourceSpec {
        id: PROJECT_ACTIVITY,
        feature: FEATURE,
        help: "which projects are working: running agents, waiting approvals, last turn end",
        label: "Project activity",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &["project", "running", "needs_you", "last_end_ms", "last_end"],
        bind: bind_activity,
        render: render_activity,
    },
];

fn bind_projects(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::ListProjects)
}

fn bind_activity(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::ProjectActivity)
}

fn bind_switch(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    match input.get("project").and_then(Value::as_i64) {
        Some(id) if id >= 1 => Ok(Request::SwitchProject {
            project: ProjectId(id),
        }),
        Some(_) | None => Err(SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: "`project.switch`: give the id of a project".to_owned(),
            valid: Vec::new(),
            example: Some(format!(
                "forge_do(\"{PROJECT_SWITCH}\", {})",
                ACTIONS[1].example
            )),
            next: Some("forge_read(\"projects\") lists the ids".to_owned()),
        }),
    }
}

/// The refusal text for an id that names no project; the daemon sends it, the agent reads it.
pub fn unknown_project_text(asked: ProjectId, known: &[ProjectId]) -> String {
    let ids: Vec<String> = known.iter().map(|id| id.0.to_string()).collect();
    format!(
        "no project #{}; valid ids: {}; forge_read(\"{PROJECTS}\") lists them with names",
        asked.0,
        if ids.is_empty() {
            "none yet, open one with project.open".to_owned()
        } else {
            ids.join(", ")
        }
    )
}

fn bind_open(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let root = PathBuf::from(
        input
            .get("root")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    if !root.is_absolute() {
        return Err(SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: format!("root must be an absolute folder, not `{}`", root.display()),
            valid: Vec::new(),
            example: Some(format!(
                "forge_do(\"{PROJECT_OPEN}\", {{\"root\": \"<absolute folder>\"}})"
            )),
            next: Some(
                "give the full path of an existing folder, such as C:\\work\\site or /home/me/site; forge_read(\"projects\") lists the open projects"
                    .to_owned(),
            ),
        });
    }
    Ok(Request::OpenProject { root })
}

fn render_open(reply: Reply, _input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let Reply::Project { project, branch } = reply else {
        return Err(unexpected_reply(PROJECT_OPEN));
    };
    let mut text = format!(
        "opened project #{} \"{}\" at {}",
        project.id.0,
        cut(&project.name, 60),
        project.root.display()
    );
    if let Some(branch) = &branch {
        text.push_str(&format!(" (branch {})", cut(branch, 60)));
    }
    Ok(ActOutcome {
        text,
        data: json!({
            "project": project.id.0,
            "name": project.name,
            "root": project.root,
            "branch": branch,
        }),
        undo: None,
    })
}

fn render_switch(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let Reply::ProjectSwitchAsked { event } = reply else {
        return Err(unexpected_reply(PROJECT_SWITCH));
    };
    let project = input.get("project").and_then(Value::as_i64).unwrap_or(0);
    Ok(ActOutcome {
        text: format!(
            "asked the Forge window to show project #{project} (it switches when the window is connected and not in a dialog); nothing running was stopped"
        ),
        data: json!({"asked": true, "project": project, "event": event.0}),
        undo: None,
    })
}

fn hhmm(ms: i64) -> String {
    let minutes = ms.div_euclid(60_000).rem_euclid(24 * 60);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

fn activity_line(name: Option<&str>, row: &ProjectActivity) -> String {
    let mut parts = Vec::new();
    if row.running > 0 {
        parts.push(format!("running {}", row.running));
    }
    if row.needs_you > 0 {
        parts.push(format!("needs you {}", row.needs_you));
    }
    if parts.is_empty() {
        parts.push("idle".to_owned());
    }
    if let (Some(at), Some(end)) = (row.last_end_ms, row.last_end) {
        parts.push(format!("ended {} {}", end.word(), hhmm(at)));
    }
    let label = name.map_or_else(String::new, |name| format!(" \"{}\"", cut(name, 60)));
    format!("#{}{label} {}", row.project.0, parts.join(" · "))
}

fn render_activity(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let Reply::ProjectActivity { rows, names } = reply else {
        return Err(unexpected_reply(PROJECT_ACTIVITY));
    };
    let total = rows.len();
    let shown: Vec<&ProjectActivity> = rows
        .iter()
        .filter(|row| ctx.only_project.is_none_or(|only| row.project == only))
        .collect();
    let name_of = |id: ProjectId| {
        names
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, name)| name.as_str())
    };
    let mut text = format!("{PROJECT_ACTIVITY} · rev {} · times UTC", ctx.rev);
    for row in &shown {
        text.push('\n');
        text.push_str(&activity_line(name_of(row.project), row));
    }
    if shown.is_empty() {
        text.push_str("\nall idle");
    }
    let hidden = total - shown.len();
    if hidden > 0 {
        text.push('\n');
        text.push_str(GRANT_NOTE);
    }
    let data = json!({
        "hidden": hidden,
        "rows": shown
            .iter()
            .map(|row| json!({
                "project": row.project.0,
                "running": row.running,
                "needs_you": row.needs_you,
                "last_end_ms": row.last_end_ms,
                "last_end": row.last_end,
            }))
            .collect::<Vec<_>>(),
    });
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

fn render_activity_event(event: &Event) -> Option<String> {
    let row: ProjectActivity = serde_json::from_value(event.payload.clone()).ok()?;
    let who = event
        .payload
        .get("name")
        .and_then(Value::as_str)
        .map_or_else(|| format!("project #{}", row.project.0), |n| cut(n, 60));
    let state = if row.needs_you > 0 {
        "needs you".to_owned()
    } else if row.running > 0 {
        format!("running {}", row.running)
    } else {
        match row.last_end {
            Some(end) => format!("idle ({})", end.word()),
            None => "idle".to_owned(),
        }
    };
    Some(format!("{who}: {state}"))
}

fn project_line(project: &Project) -> String {
    format!(
        "#{} \"{}\" {}",
        project.id.0,
        cut(&project.name, 60),
        project.root.display()
    )
}

fn render_projects(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Projects { projects } = reply else {
        return Err(unexpected_reply(PROJECTS));
    };
    let total = projects.len();
    let shown: Vec<&Project> = projects
        .iter()
        .filter(|p| ctx.only_project.is_none_or(|only| p.id == only))
        .collect();
    let mut text = if ctx.only_project.is_some() {
        format!(
            "{PROJECTS} · {} of {total} shown · rev {}",
            shown.len(),
            ctx.rev
        )
    } else {
        format!("{PROJECTS} · {total} total · rev {}", ctx.rev)
    };
    for project in &shown {
        text.push('\n');
        text.push_str(&project_line(project));
    }
    let hidden = total - shown.len();
    if hidden > 0 {
        text.push('\n');
        text.push_str(GRANT_NOTE);
    }
    let data = json!({
        "total": total,
        "hidden": hidden,
        "rows": shown
            .iter()
            .map(|p| json!({"id": p.id.0, "name": p.name, "root": p.root}))
            .collect::<Vec<_>>(),
    });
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
