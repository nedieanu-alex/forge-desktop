use std::path::{Component, Path};

use serde_json::{Value, json};

use super::approval::Intent;
use super::catalogue::{cut, int_param, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode, refusal};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, RenderCtx, ResourceSpec, Scope, Undo,
};
use crate::ipc::{Reply, Request};
use crate::ipc_editor::{EditorCall, EditorReply, FileOp};

pub const FEATURE: &str = "editor";
pub const EDITOR_OPEN: &str = "editor.open";
pub const EDITOR_FILE_CREATE: &str = "editor.file.create";
pub const EDITOR_FILE_RENAME: &str = "editor.file.rename";
pub const EDITOR_FILE_DELETE: &str = "editor.file.delete";
pub const FILE_EVENT_KIND: &str = "editor.file";
pub const EVENT_KIND: &str = "editor.open";
pub const MAX_PATH_CHARS: u32 = 1024;
pub const MAX_LINE: i64 = 10_000_000;
const PATH_ECHO_CHARS: usize = 120;

pub const EXPOSE_OPEN: Exposure = Exposure::Action(EDITOR_OPEN);
pub const EXPOSE_FILE_CREATE: Exposure = Exposure::Action(EDITOR_FILE_CREATE);
pub const EXPOSE_FILE_RENAME: Exposure = Exposure::Action(EDITOR_FILE_RENAME);
pub const EXPOSE_FILE_DELETE: Exposure = Exposure::Action(EDITOR_FILE_DELETE);
const EXPLORER_PAGE: &str = "the file explorer";

pub const LATER: &[&str] = &[];

pub static RESOURCES: [ResourceSpec; 0] = [];
pub static EVENTS: [EventSpec; 0] = [];

pub static ACTIONS: [ActionSpec; 4] = [
    ActionSpec {
        id: EDITOR_OPEN,
        feature: FEATURE,
        help: "show a file at a line in the user's editor",
        label: "Open file in editor…",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[
                Prop {
                    name: "path",
                    ty: Ty::Str {
                        max_len: MAX_PATH_CHARS,
                    },
                    required: true,
                    help: "file path relative to the project root",
                },
                Prop {
                    name: "line",
                    ty: Ty::Int {
                        min: 1,
                        max: MAX_LINE,
                    },
                    required: false,
                    help: "line to show, starting at 1",
                },
            ],
        },
        output: "asked",
        example: "{\"path\": \"crates/forge-ui/src/sessions.rs\", \"line\": 507}",
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_open,
        render: render_open,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: EDITOR_FILE_CREATE,
        feature: FEATURE,
        help: "make a new empty file or folder in the project; fails when the name is taken",
        label: "New file or folder\u{2026}",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[
                Prop {
                    name: "path",
                    ty: Ty::Str {
                        max_len: MAX_PATH_CHARS,
                    },
                    required: true,
                    help: "new path relative to the project root; its folder must exist",
                },
                Prop {
                    name: "folder",
                    ty: Ty::Bool,
                    required: false,
                    help: "true to make a folder instead of a file",
                },
            ],
        },
        output: "changed",
        example: "{\"path\": \"src/notes.md\"}",
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::None,
        bind: bind_create,
        render: render_create,
        self_service: false,
        person: Some(EXPLORER_PAGE),
    },
    ActionSpec {
        id: EDITOR_FILE_RENAME,
        feature: FEATURE,
        help: "rename or move a file or folder in the project; open tabs follow it",
        label: "Rename file or folder",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[
                Prop {
                    name: "from",
                    ty: Ty::Str {
                        max_len: MAX_PATH_CHARS,
                    },
                    required: true,
                    help: "current path relative to the project root",
                },
                Prop {
                    name: "to",
                    ty: Ty::Str {
                        max_len: MAX_PATH_CHARS,
                    },
                    required: true,
                    help: "new full path relative to the project root; another folder moves it; fails when it exists",
                },
            ],
        },
        output: "changed",
        example: "{\"from\": \"src/old.rs\", \"to\": \"src/new.rs\"}",
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::None,
        bind: bind_rename,
        render: render_rename,
        self_service: false,
        person: Some(EXPLORER_PAGE),
    },
    ActionSpec {
        id: EDITOR_FILE_DELETE,
        feature: FEATURE,
        help: "move a file or folder to the Recycle Bin (macOS: Trash); permanent: true erases",
        label: "Delete file or folder",
        class: Class::Destructive,
        scope: Scope::Project,
        input: Schema {
            props: &[
                Prop {
                    name: "path",
                    ty: Ty::Str {
                        max_len: MAX_PATH_CHARS,
                    },
                    required: true,
                    help: "path relative to the project root",
                },
                Prop {
                    name: "permanent",
                    ty: Ty::Bool,
                    required: false,
                    help: "true to delete for good instead of moving to the Recycle Bin or Trash; use it only when the first try said no bin is available here",
                },
            ],
        },
        output: "changed",
        example: "{\"path\": \"src/old.rs\"}",
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::None,
        bind: bind_delete,
        render: render_delete,
        self_service: false,
        person: Some(EXPLORER_PAGE),
    },
];

pub fn project_relative(raw: &str) -> Result<String, SurfaceError> {
    let raw = raw.trim();
    let outside = || {
        refusal(
            SurfaceErrorCode::NotAllowed,
            "path is outside the project".to_owned(),
            Some("give a path relative to the project root, without `..`".to_owned()),
        )
    };
    let empty = || {
        refusal(
            SurfaceErrorCode::BadInput,
            "`editor.open`: path names no file".to_owned(),
            Some("give a file path relative to the project root".to_owned()),
        )
    };
    if raw.is_empty() {
        return Err(empty());
    }
    if raw.starts_with(['/', '\\']) {
        return Err(outside());
    }
    let unified = raw.replace('\\', "/");
    let mut parts: Vec<String> = Vec::new();
    for part in Path::new(&unified).components() {
        match part {
            Component::Normal(name) if name.to_string_lossy().contains(':') => {
                return Err(outside());
            }
            Component::Normal(name) => parts.push(name.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(outside());
            }
        }
    }
    if parts.is_empty() {
        return Err(empty());
    }
    Ok(parts.join("/"))
}

fn bind_open(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let raw = input.get("path").and_then(Value::as_str).ok_or_else(|| {
        refusal(
            SurfaceErrorCode::BadInput,
            "`editor.open`: missing field `path`".to_owned(),
            Some(format!(
                "example: forge_do(\"editor.open\", {})",
                ACTIONS[0].example
            )),
        )
    })?;
    let path = project_relative(raw)?;
    let line = int_param(input, "line")
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n >= 1);
    Ok(Request::Editor {
        call: EditorCall::Open {
            project: ctx.project,
            path,
            line,
        },
    })
}

fn path_field(input: &Value, id: &str, field: &str) -> Result<String, SurfaceError> {
    let raw = input.get(field).and_then(Value::as_str).ok_or_else(|| {
        refusal(
            SurfaceErrorCode::BadInput,
            format!("`{id}`: missing field `{field}`"),
            Some("give a path relative to the project root".to_owned()),
        )
    })?;
    project_relative(raw)
}

fn file_call(ctx: &BindCtx, op: FileOp) -> Request {
    Request::Editor {
        call: EditorCall::File {
            project: ctx.project,
            op,
        },
    }
}

fn bind_create(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let path = path_field(input, EDITOR_FILE_CREATE, "path")?;
    let folder = input
        .get("folder")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(file_call(ctx, FileOp::Create { path, folder }))
}

fn bind_rename(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let from = path_field(input, EDITOR_FILE_RENAME, "from")?;
    let to = path_field(input, EDITOR_FILE_RENAME, "to")?;
    Ok(file_call(ctx, FileOp::Rename { from, to }))
}

fn bind_delete(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let path = path_field(input, EDITOR_FILE_DELETE, "path")?;
    let permanent = input
        .get("permanent")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(file_call(ctx, FileOp::Delete { path, permanent }))
}

pub fn delete_intent(input: &Value) -> Intent {
    let path = input
        .get("path")
        .and_then(Value::as_str)
        .map(|raw| cut(raw, PATH_ECHO_CHARS))
        .unwrap_or_default();
    let what = if input.get("permanent").and_then(Value::as_bool) == Some(true) {
        format!("Delete {path} for good, with everything inside it; it cannot be restored")
    } else {
        format!(
            "Move {path}, with everything inside it, to the {}",
            crate::editor_files::trash_name()
        )
    };
    Intent {
        what,
        targets: vec![path],
        undo: None,
    }
}

fn shown_path(input: &Value, field: &str) -> String {
    input
        .get(field)
        .and_then(Value::as_str)
        .and_then(|raw| project_relative(raw).ok())
        .map_or_else(|| "the file".to_owned(), |path| cut(&path, PATH_ECHO_CHARS))
}

fn file_done(reply: Reply, text: String) -> Result<ActOutcome, SurfaceError> {
    let Reply::Editor {
        reply: EditorReply::FileDone { event },
    } = reply
    else {
        return Err(unexpected_reply("editor.file"));
    };
    Ok(ActOutcome {
        text,
        data: json!({"done": true, "event": event.0}),
        undo: None,
    })
}

fn render_create(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let folder = input.get("folder").and_then(Value::as_bool) == Some(true);
    let what = if folder { "folder" } else { "file" };
    file_done(
        reply,
        format!("made the {what} {}", shown_path(input, "path")),
    )
}

fn render_rename(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    file_done(
        reply,
        format!(
            "renamed {} to {}",
            shown_path(input, "from"),
            shown_path(input, "to")
        ),
    )
}

fn render_delete(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let path = shown_path(input, "path");
    if input.get("permanent").and_then(Value::as_bool) == Some(true) {
        return file_done(reply, format!("deleted {path} for good"));
    }
    file_done(
        reply,
        format!(
            "moved {path} to the {}; the person can restore it from there",
            crate::editor_files::trash_name()
        ),
    )
}

fn render_open(reply: Reply, input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let event = match reply {
        Reply::Editor {
            reply: EditorReply::Asked { event },
        } => event,
        Reply::Editor {
            reply: EditorReply::Unavailable { why },
        } => {
            return Err(refusal(
                SurfaceErrorCode::Unavailable,
                why,
                Some("say the file and line in your answer instead".to_owned()),
            ));
        }
        _ => return Err(unexpected_reply(EDITOR_OPEN)),
    };
    let mut file = input
        .get("path")
        .and_then(Value::as_str)
        .and_then(|raw| project_relative(raw).ok())
        .map_or_else(|| "the file".to_owned(), |path| cut(&path, PATH_ECHO_CHARS));
    if let Some(line) = int_param(input, "line") {
        file.push_str(&format!(":{line}"));
    }
    let text = match ctx.only_project {
        Some(project) => format!(
            "asked the Forge window to show {file} (it opens if the window shows project {} within 30 s)",
            project.0
        ),
        None => format!(
            "asked the Forge window to show {file} (it opens if the window shows this project within 30 s)"
        ),
    };
    Ok(ActOutcome {
        text,
        data: json!({"asked": true, "event": event.0}),
        undo: None,
    })
}
