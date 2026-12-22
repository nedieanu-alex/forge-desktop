use serde_json::{Value, json};

use super::approval::Intent;
use super::catalogue::{age, cut, finish, input_project, int_param, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::sessions::PROJECT;
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::ProjectId;
use crate::ipc::{Reply, Request};
use crate::ipc_repo::{
    ChangeOutcome, DiffSide, HunkRef, RepoAt, RepoError, RepoOutcome, RepoRequest, StageOp,
    StatusState,
};

pub const FEATURE: &str = "repo";
pub const REPO_STATUS: &str = "repo.status";
pub const REPO_DIFF: &str = "repo.diff";
pub const REPO_BRANCHES: &str = "repo.branches";
pub const REPO_STAGE: &str = "repo.stage";
pub const REPO_UNSTAGE: &str = "repo.unstage";
pub const REPO_DISCARD: &str = "repo.discard";
pub const REPO_COMMIT: &str = "repo.commit";
pub const REPO_BRANCH_CREATE: &str = "repo.branch.create";
pub const REPO_BRANCH_SWITCH: &str = "repo.branch.switch";
pub const REPO_FETCH: &str = "repo.fetch";
pub const REPO_PULL: &str = "repo.pull";
pub const REPO_PUSH: &str = "repo.push";
pub const REPO_LOG: &str = "repo.log";

pub const EXPOSE_STATUS: Exposure = Exposure::Resource(REPO_STATUS);
pub const EXPOSE_DIFF: Exposure = Exposure::Resource(REPO_DIFF);
pub const EXPOSE_BRANCHES: Exposure = Exposure::Resource(REPO_BRANCHES);
pub const EXPOSE_STAGE: Exposure = Exposure::Action(REPO_STAGE);
pub const EXPOSE_UNSTAGE: Exposure = Exposure::Action(REPO_UNSTAGE);
pub const EXPOSE_DISCARD: Exposure = Exposure::Action(REPO_DISCARD);
pub const EXPOSE_COMMIT: Exposure = Exposure::Action(REPO_COMMIT);
pub const EXPOSE_BRANCH_CREATE: Exposure = Exposure::Action(REPO_BRANCH_CREATE);
pub const EXPOSE_BRANCH_SWITCH: Exposure = Exposure::Action(REPO_BRANCH_SWITCH);
pub const EXPOSE_FETCH: Exposure = Exposure::Action(REPO_FETCH);
pub const EXPOSE_PULL: Exposure = Exposure::Action(REPO_PULL);
pub const EXPOSE_PUSH: Exposure = Exposure::Action(REPO_PUSH);
pub const EXPOSE_LOG: Exposure = Exposure::Resource(REPO_LOG);

pub const LATER: &[&str] = &[];

const CAP: usize = super::sessions::TEXT_CAP_BYTES;
const LINE_CHARS: usize = 160;
const MAX_LISTED_HUNK_IDS: usize = 12;
const PATH_ECHO_CHARS: usize = 120;
const SUBJECT_ECHO_CHARS: usize = 60;
const LOG_DEFAULT: i64 = 30;
const LOG_MAX: i64 = 200;
const LOG_REFS_CHARS: usize = 60;

const PATH: Prop = Prop {
    name: "path",
    ty: Ty::Str { max_len: 1024 },
    required: true,
    help: "project-relative path with / separators",
};

const HUNK: Prop = Prop {
    name: "hunk",
    ty: Ty::Str { max_len: 16 },
    required: false,
    help: "hunk id from repo.diff; omit for the whole file",
};

const STAGED: Prop = Prop {
    name: "staged",
    ty: Ty::Bool,
    required: false,
    help: "read the staged side instead of the unstaged one",
};

const MESSAGE: Prop = Prop {
    name: "message",
    ty: Ty::Str { max_len: 4000 },
    required: true,
    help: "commit message",
};

const NAME: Prop = Prop {
    name: "name",
    ty: Ty::Str { max_len: 200 },
    required: true,
    help: "branch name",
};

const LIMIT: Prop = Prop {
    name: "limit",
    ty: Ty::Int {
        min: 1,
        max: LOG_MAX,
    },
    required: false,
    help: "how many commits, newest first; default 30, at most 200",
};

const BRANCH: Prop = Prop {
    name: "branch",
    ty: Ty::Str { max_len: 200 },
    required: false,
    help: "only commits that carry this branch or tag name",
};

const REMOTE_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NeedsApproval,
    SurfaceErrorCode::Busy,
    SurfaceErrorCode::Unavailable,
];

const WRITE_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Stale,
    SurfaceErrorCode::Busy,
    SurfaceErrorCode::Unavailable,
];

const DISCARD_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NeedsApproval,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Stale,
    SurfaceErrorCode::Busy,
    SurfaceErrorCode::Unavailable,
];

pub static RESOURCES: [ResourceSpec; 4] = [
    ResourceSpec {
        id: REPO_STATUS,
        feature: FEATURE,
        help: "git status of this project, one line per path",
        label: "Git status",
        scope: Scope::Project,
        params: Schema { props: &[PROJECT] },
        fields: &["branch", "head", "ahead", "behind", "rows"],
        bind: bind_status,
        render: render_status,
    },
    ResourceSpec {
        id: REPO_DIFF,
        feature: FEATURE,
        help: "one file's diff by hunk, with the ids repo.stage takes",
        label: "File diff",
        scope: Scope::Project,
        params: Schema {
            props: &[PATH, STAGED, PROJECT],
        },
        fields: &["path", "side", "binary", "hunks"],
        bind: bind_diff,
        render: render_diff,
    },
    ResourceSpec {
        id: REPO_BRANCHES,
        feature: FEATURE,
        help: "local branches and the current one",
        label: "Git branches",
        scope: Scope::Project,
        params: Schema { props: &[PROJECT] },
        fields: &["current", "branches"],
        bind: bind_branches,
        render: render_branches,
    },
    ResourceSpec {
        id: REPO_LOG,
        feature: FEATURE,
        help: "git log: recent commits of all branches with parents, refs and age",
        label: "Git log",
        scope: Scope::Project,
        params: Schema {
            props: &[LIMIT, BRANCH, PROJECT],
        },
        fields: &["oid", "parents", "author", "when_ms", "subject", "refs"],
        bind: bind_log,
        render: render_log,
    },
];

pub static ACTIONS: [ActionSpec; 9] = [
    ActionSpec {
        id: REPO_STAGE,
        feature: FEATURE,
        help: "stage a file or one hunk",
        label: "Stage changes…",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[PATH, HUNK, PROJECT],
        },
        output: "changed",
        example: r#"{"path": "src/lib.rs", "hunk": "3f2a9c0d41e7b2a8"}"#,
        errors: WRITE_ERRORS,
        undo: Undo::Token,
        bind: bind_stage,
        render: render_stage,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: REPO_UNSTAGE,
        feature: FEATURE,
        help: "unstage a file or one hunk",
        label: "Unstage changes…",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[PATH, HUNK, PROJECT],
        },
        output: "changed",
        example: r#"{"path": "src/lib.rs"}"#,
        errors: WRITE_ERRORS,
        undo: Undo::Token,
        bind: bind_unstage,
        render: render_unstage,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: REPO_DISCARD,
        feature: FEATURE,
        help: "throw away unstaged changes to a file or hunk",
        label: "Discard changes…",
        class: Class::Destructive,
        scope: Scope::Project,
        input: Schema {
            props: &[PATH, HUNK, PROJECT],
        },
        output: "changed, safety ref",
        example: r#"{"path": "src/lib.rs"}"#,
        errors: DISCARD_ERRORS,
        undo: Undo::Token,
        bind: bind_discard,
        render: render_discard,
        self_service: false,
        person: Some("Source control, the file's Discard button"),
    },
    ActionSpec {
        id: REPO_COMMIT,
        feature: FEATURE,
        help: "commit what is staged",
        label: "Commit staged changes…",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[MESSAGE, PROJECT],
        },
        output: "commit id",
        example: r#"{"message": "Fix the tab strip"}"#,
        errors: WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_commit,
        render: render_commit,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: REPO_BRANCH_CREATE,
        feature: FEATURE,
        help: "create a branch at HEAD",
        label: "Create branch…",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[NAME, PROJECT],
        },
        output: "created",
        example: r#"{"name": "fix/tab-strip"}"#,
        errors: WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_branch_create,
        render: render_branch_create,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: REPO_BRANCH_SWITCH,
        feature: FEATURE,
        help: "switch branch (refused with uncommitted changes)",
        label: "Switch branch…",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[NAME, PROJECT],
        },
        output: "switched",
        example: r#"{"name": "main"}"#,
        errors: WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_branch_switch,
        render: render_branch_switch,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: REPO_FETCH,
        feature: FEATURE,
        help: "git fetch: update remote branches from the remote, changes no file",
        label: "Fetch from remote…",
        class: Class::External,
        scope: Scope::Project,
        input: Schema { props: &[PROJECT] },
        output: "fetch time",
        example: "{}",
        errors: REMOTE_ERRORS,
        undo: Undo::None,
        bind: bind_fetch,
        render: render_fetch,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: REPO_PULL,
        feature: FEATURE,
        help: "git pull, fast-forward only; refused with changes or a diverged branch",
        label: "Pull from remote…",
        class: Class::External,
        scope: Scope::Project,
        input: Schema { props: &[PROJECT] },
        output: "changed, commits behind",
        example: "{}",
        errors: REMOTE_ERRORS,
        undo: Undo::None,
        bind: bind_pull,
        render: render_pull,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: REPO_PUSH,
        feature: FEATURE,
        help: "git push of the current branch only, to its remote",
        label: "Push to remote…",
        class: Class::External,
        scope: Scope::Project,
        input: Schema { props: &[PROJECT] },
        output: "commits pushed",
        example: "{}",
        errors: REMOTE_ERRORS,
        undo: Undo::None,
        bind: bind_push,
        render: render_push,
        self_service: false,
        person: None,
    },
];

pub static EVENTS: [EventSpec; 0] = [];

#[derive(Clone, Copy)]
enum Op {
    Stage,
    Unstage,
    Discard,
}

fn project_of(input: &Value, ctx: &BindCtx) -> ProjectId {
    input_project(input).unwrap_or(ctx.project)
}

fn bad(message: impl Into<String>, example: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: message.into(),
        valid: Vec::new(),
        example: Some(example.to_owned()),
        next: None,
    }
}

fn clean_path(input: &Value) -> Result<String, SurfaceError> {
    let example = r#"{"path": "src/lib.rs"}"#;
    let raw = input
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .replace('\\', "/");
    let drive = raw.as_bytes().get(1) == Some(&b':');
    if raw.starts_with('/') || drive || raw.contains('\0') {
        return Err(bad(
            "`path` must be relative to the project folder, like src/lib.rs",
            example,
        ));
    }
    let mut parts = Vec::new();
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                return Err(bad("`path` must stay inside the project folder", example));
            }
            other if other.eq_ignore_ascii_case(".git") => {
                return Err(bad("`path` may not point into .git", example));
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Err(bad("`path` names no file", example));
    }
    Ok(parts.join("/"))
}

fn hunk_id(input: &Value) -> Result<Option<String>, SurfaceError> {
    let Some(raw) = input.get("hunk").and_then(Value::as_str) else {
        return Ok(None);
    };
    let ok = raw.len() == 16 && raw.bytes().all(|b| b.is_ascii_hexdigit());
    if !ok {
        return Err(bad(
            "`hunk` is the 16-character id repo.diff prints after `hunk`; read repo.diff for it",
            r#"{"path": "src/lib.rs", "hunk": "3f2a9c0d41e7b2a8"}"#,
        ));
    }
    Ok(Some(raw.to_ascii_lowercase()))
}

fn name_param(input: &Value, example: &str) -> Result<String, SurfaceError> {
    let name = input
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let unsafe_name = name.is_empty()
        || name.starts_with('-')
        || name.chars().any(|c| c.is_control() || c.is_whitespace());
    if unsafe_name {
        return Err(bad(
            "`name` must be a branch name without spaces that does not start with `-`",
            example,
        ));
    }
    Ok(name.to_owned())
}

fn bind_status(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Repo(RepoRequest::Status {
        project: project_of(params, ctx),
        at: RepoAt::Checkout,
    }))
}

fn bind_diff(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let side = match params.get("staged").and_then(Value::as_bool) {
        Some(true) => DiffSide::Staged,
        Some(false) | None => DiffSide::Unstaged,
    };
    Ok(Request::Repo(RepoRequest::Diff {
        project: project_of(params, ctx),
        path: clean_path(params)?,
        side,
        at: RepoAt::Checkout,
    }))
}

fn bind_fetch(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Repo(RepoRequest::Fetch {
        project: project_of(input, ctx),
    }))
}

fn bind_pull(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Repo(RepoRequest::Pull {
        project: project_of(input, ctx),
    }))
}

fn bind_push(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Repo(RepoRequest::Push {
        project: project_of(input, ctx),
    }))
}

fn bind_log(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let limit = int_param(params, "limit")
        .unwrap_or(LOG_DEFAULT)
        .clamp(1, LOG_MAX);
    let branch = params
        .get("branch")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    Ok(Request::Repo(RepoRequest::Log {
        project: project_of(params, ctx),
        limit: u32::try_from(limit).unwrap_or(30),
        branch,
    }))
}

fn bind_branches(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Repo(RepoRequest::Branches {
        project: project_of(params, ctx),
    }))
}

fn stage_request(input: &Value, ctx: &BindCtx, op: Op) -> Result<Request, SurfaceError> {
    let path = clean_path(input)?;
    let hunk = hunk_id(input)?;
    let side = match op {
        Op::Unstage => DiffSide::Staged,
        Op::Stage | Op::Discard => DiffSide::Unstaged,
    };
    let mutation = match (op, hunk) {
        (Op::Stage, None) => StageOp::StageFile { path },
        (Op::Unstage, None) => StageOp::UnstageFile { path },
        (Op::Discard, None) => StageOp::DiscardFile { path },
        (Op::Stage, Some(hash)) => StageOp::StageHunk {
            hunk: HunkRef { path, side, hash },
        },
        (Op::Unstage, Some(hash)) => StageOp::UnstageHunk {
            hunk: HunkRef { path, side, hash },
        },
        (Op::Discard, Some(hash)) => StageOp::DiscardHunk {
            hunk: HunkRef { path, side, hash },
        },
    };
    Ok(Request::Repo(RepoRequest::Stage {
        project: project_of(input, ctx),
        mutation,
    }))
}

fn bind_stage(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    stage_request(input, ctx, Op::Stage)
}

fn bind_unstage(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    stage_request(input, ctx, Op::Unstage)
}

fn bind_discard(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    stage_request(input, ctx, Op::Discard)
}

fn bind_commit(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let message = input
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if message.is_empty() {
        return Err(bad(
            "`message` is empty; say what the commit does",
            r#"{"message": "Fix the tab strip"}"#,
        ));
    }
    Ok(Request::Repo(RepoRequest::Commit {
        project: project_of(input, ctx),
        message: message.to_owned(),
    }))
}

fn bind_branch_create(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Repo(RepoRequest::CreateBranch {
        project: project_of(input, ctx),
        name: name_param(input, r#"{"name": "fix/tab-strip"}"#)?,
    }))
}

fn bind_branch_switch(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Repo(RepoRequest::SwitchBranch {
        project: project_of(input, ctx),
        name: name_param(input, r#"{"name": "main"}"#)?,
    }))
}

fn asked_path(input: &Value) -> Option<String> {
    clean_path(input).ok()
}

fn diff_call(path: &str, staged: bool) -> String {
    let side = if staged { r#", "staged": true"# } else { "" };
    format!(
        "forge_read(\"{REPO_DIFF}\", {{\"path\": {}{side}}})",
        json!(path)
    )
}

fn teach(err: RepoError, id: &str, input: &Value) -> SurfaceError {
    let (code, message, next) = match err {
        RepoError::Stale => (
            SurfaceErrorCode::Stale,
            "the diff changed; read repo.diff again".to_owned(),
            Some(asked_path(input).map_or_else(
                || format!("forge_read(\"{REPO_STATUS}\")"),
                |path| diff_call(&path, id == REPO_UNSTAGE),
            )),
        ),
        RepoError::IndexLocked => (
            SurfaceErrorCode::Busy,
            "the git index is locked by another process; try again in a moment".to_owned(),
            None,
        ),
        RepoError::BusyProject => (
            SurfaceErrorCode::Busy,
            "another session is writing in this project".to_owned(),
            Some(r#"forge_wait(["session.turn.ended"], 55)"#.to_owned()),
        ),
        RepoError::NotARepo => (
            SurfaceErrorCode::Unavailable,
            "this project folder is not a git repository".to_owned(),
            Some("run `git init` in your own shell, or ask the user".to_owned()),
        ),
        RepoError::Network(text) => (
            SurfaceErrorCode::Unavailable,
            format!(
                "the remote could not be reached or refused us: {}",
                cut(&text, 200)
            ),
            Some("ask the user to sign in to git in their own shell".to_owned()),
        ),
        RepoError::Diverged => (
            SurfaceErrorCode::BadInput,
            "the branch has diverged from its upstream; pull only fast-forwards".to_owned(),
            Some(format!(
                "read forge_read(\"{REPO_LOG}\") and forge_read(\"{REPO_STATUS}\"), then merge or rebase in a shell"
            )),
        ),
        RepoError::Refused(text) => {
            let no_remote = text.contains("no remote");
            let no_upstream = text.contains("no upstream");
            if no_remote {
                return SurfaceError {
                    code: SurfaceErrorCode::Unavailable,
                    message: "this repository has no remote".to_owned(),
                    valid: Vec::new(),
                    example: None,
                    next: Some(
                        "ask the user to add one with `git remote add origin <url>`".to_owned(),
                    ),
                };
            }
            if no_upstream {
                return SurfaceError {
                    code: SurfaceErrorCode::BadInput,
                    message: cut(&text, 240),
                    valid: Vec::new(),
                    example: None,
                    next: Some(format!(
                        "forge_do(\"{REPO_PUSH}\", {{}}) pushes the branch first"
                    )),
                };
            }
            let next = if text.contains("uncommitted") {
                Some(
                    "commit or discard the changes first; see forge_read(\"repo.status\")"
                        .to_owned(),
                )
            } else if text.contains("`repo.pull`") {
                Some(format!(
                    "forge_do(\"{REPO_PULL}\", {{}}) first, then push again"
                ))
            } else if text.contains("overwrite untracked") {
                Some("ask the user to move or delete the untracked files".to_owned())
            } else {
                None
            };
            (SurfaceErrorCode::BadInput, text, next)
        }
    };
    SurfaceError {
        code,
        message,
        valid: Vec::new(),
        example: None,
        next,
    }
}

fn outcome(reply: Reply, id: &str, input: &Value) -> Result<RepoOutcome, SurfaceError> {
    let Reply::Repo(reply) = reply else {
        return Err(unexpected_reply(id));
    };
    reply.result.map_err(|err| teach(err, id, input))
}

fn state_letter(state: StatusState) -> char {
    match state {
        StatusState::Unmodified => '.',
        StatusState::Added => 'A',
        StatusState::Modified => 'M',
        StatusState::Deleted => 'D',
        StatusState::Renamed => 'R',
        StatusState::Copied => 'C',
        StatusState::Untracked => '?',
        StatusState::Conflicted => 'U',
    }
}

fn short_oid(oid: &str) -> String {
    oid.chars().take(7).collect()
}

fn project_label(params: &Value, ctx: &RenderCtx) -> Option<i64> {
    input_project(params).or(ctx.only_project).map(|p| p.0)
}

fn render_status(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let RepoOutcome::Status(status) = outcome(reply, REPO_STATUS, params)? else {
        return Err(unexpected_reply(REPO_STATUS));
    };
    let mut head = REPO_STATUS.to_owned();
    if let Some(project) = project_label(params, ctx) {
        head.push_str(&format!(" · project {project}"));
    }
    head.push_str(&format!(
        " · {}",
        status.branch.as_deref().unwrap_or("detached")
    ));
    if status.ahead > 0 {
        head.push_str(&format!(" ↑{}", status.ahead));
    }
    if status.behind > 0 {
        head.push_str(&format!(" ↓{}", status.behind));
    }
    if let Some(oid) = &status.head {
        head.push_str(&format!(" · head {}", short_oid(oid)));
    }
    head.push_str(&format!(" · rev {}", ctx.rev));
    let mut text = head;
    if status.entries.is_empty() {
        text.push_str("\nclean");
    }
    let mut shown = 0;
    for entry in &status.entries {
        let mut line = format!(
            "{}{} {}",
            state_letter(entry.index),
            state_letter(entry.worktree),
            cut(&entry.path, 300)
        );
        if let Some(from) = &entry.orig_path {
            line.push_str(&format!(" (from {})", cut(from, 300)));
        }
        if text.len() + 1 + line.len() > CAP - 96 {
            break;
        }
        text.push('\n');
        text.push_str(&line);
        shown += 1;
    }
    let left = status.entries.len() - shown;
    if left > 0 {
        text.push_str(&format!(
            "\n… {left} more paths; stage or commit some, or run git status in your shell"
        ));
    }
    let rows: Vec<Value> = status
        .entries
        .iter()
        .map(|e| {
            json!({
                "path": e.path,
                "index": super::catalogue::snake(&e.index),
                "worktree": super::catalogue::snake(&e.worktree),
            })
        })
        .collect();
    let data = json!({
        "project": project_label(params, ctx),
        "branch": status.branch,
        "head": status.head,
        "ahead": status.ahead,
        "behind": status.behind,
        "rows": rows,
    });
    Ok(finish(text, data, params, ctx))
}

fn render_diff(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let RepoOutcome::Diff(diff) = outcome(reply, REPO_DIFF, params)? else {
        return Err(unexpected_reply(REPO_DIFF));
    };
    let (side, verb, act) = match diff.side {
        DiffSide::Unstaged => ("unstaged", "stage one", REPO_STAGE),
        DiffSide::Staged => ("staged", "unstage one", REPO_UNSTAGE),
    };
    let n = diff.hunks.len();
    let mut text = format!(
        "{REPO_DIFF} · {} · {side} · {n} hunk{} · rev {}",
        cut(&diff.path, 300),
        if n == 1 { "" } else { "s" },
        ctx.rev
    );
    if diff.binary {
        text.push_str("\nbinary file; no hunks to pick, use repo.stage on the whole path");
    }
    if n == 0 && !diff.binary {
        text.push_str("\nno changes on this side");
    }
    let hint = diff.hunks.first().map(|h| {
        format!(
            "{verb}: forge_do(\"{act}\", {{\"path\": {}, \"hunk\": \"{}\"}})",
            json!(diff.path),
            h.hash
        )
    });
    let reserve = hint.as_ref().map_or(0, String::len) + 320;
    let mut cut_lines = 0;
    let mut shown = 0;
    for hunk in &diff.hunks {
        let head = format!("hunk {} {}", hunk.hash, cut(&hunk.header, 120));
        if text.len() + 1 + head.len() > CAP - reserve {
            break;
        }
        text.push('\n');
        text.push_str(&head);
        shown += 1;
        let mut full = false;
        for line in &hunk.lines {
            let line = cut(line, LINE_CHARS);
            if full || text.len() + 1 + line.len() > CAP - reserve {
                full = true;
                cut_lines += 1;
            } else {
                text.push('\n');
                text.push_str(&line);
            }
        }
    }
    if cut_lines > 0 {
        text.push_str(&format!("\n… {cut_lines} lines cut"));
    }
    if shown < n {
        let ids: Vec<&str> = diff
            .hunks
            .iter()
            .skip(shown)
            .take(MAX_LISTED_HUNK_IDS)
            .map(|h| h.hash.as_str())
            .collect();
        text.push_str(&format!(
            "\n… {} more hunks, ids: {}",
            n - shown,
            ids.join(" ")
        ));
    }
    if let Some(hint) = hint {
        text.push('\n');
        text.push_str(&hint);
    }
    let data = json!({
        "path": diff.path,
        "side": super::catalogue::snake(&diff.side),
        "binary": diff.binary,
        "hunks": diff.hunks.iter().map(|h| json!({
            "hunk": h.hash,
            "header": h.header,
            "lines": h.lines.len(),
        })).collect::<Vec<_>>(),
    });
    Ok(finish(text, data, params, ctx))
}

fn render_branches(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let RepoOutcome::Branches(list) = outcome(reply, REPO_BRANCHES, params)? else {
        return Err(unexpected_reply(REPO_BRANCHES));
    };
    let mut text = REPO_BRANCHES.to_owned();
    if let Some(project) = project_label(params, ctx) {
        text.push_str(&format!(" · project {project}"));
    }
    text.push_str(&format!(
        " · current {} · {} branch{} · rev {}",
        list.current.as_deref().unwrap_or("(detached)"),
        list.branches.len(),
        if list.branches.len() == 1 { "" } else { "es" },
        ctx.rev
    ));
    let mut shown = 0;
    for name in &list.branches {
        let mark = if list.current.as_deref() == Some(name.as_str()) {
            '*'
        } else {
            ' '
        };
        let line = format!("{mark} {}", cut(name, 200));
        if text.len() + 1 + line.len() > CAP - 64 {
            break;
        }
        text.push('\n');
        text.push_str(&line);
        shown += 1;
    }
    if shown < list.branches.len() {
        text.push_str(&format!(
            "\n… {} more branches",
            list.branches.len() - shown
        ));
    }
    let data = json!({"current": list.current, "branches": list.branches});
    Ok(finish(text, data, params, ctx))
}

fn render_log(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let RepoOutcome::Log(log) = outcome(reply, REPO_LOG, params)? else {
        return Err(unexpected_reply(REPO_LOG));
    };
    let branch = params
        .get("branch")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let entries: Vec<_> = log.entries.iter().collect();
    let mut text = REPO_LOG.to_string();
    if let Some(project) = project_label(params, ctx) {
        text.push_str(&format!(" · project {project}"));
    }
    text.push_str(&format!(
        " · {} commit{} · rev {}",
        entries.len(),
        if entries.len() == 1 { "" } else { "s" },
        ctx.rev
    ));
    let mut shown = 0;
    for entry in &entries {
        let refs: Vec<&str> = entry
            .refs
            .iter()
            .filter(|r| *r != "HEAD")
            .map(String::as_str)
            .collect();
        let refs = if refs.is_empty() {
            String::new()
        } else {
            format!(" [{}]", cut(&refs.join(", "), LOG_REFS_CHARS))
        };
        let merge = if entry.parents.len() > 1 {
            " (merge)"
        } else {
            ""
        };
        let line = format!(
            "{}{refs} {}{merge} ({}, {})",
            short_oid(&entry.oid),
            cut(&entry.subject, 100),
            cut(&entry.author, 30),
            age(ctx.now_ms, entry.when_ms)
        );
        if text.len() + 1 + line.len() > CAP - 160 {
            break;
        }
        text.push('\n');
        text.push_str(&line);
        shown += 1;
    }
    let left = entries.len() - shown;
    if left > 0 {
        text.push_str(&format!("\n… {left} more commits cut to fit"));
    }
    let more = (log.truncated || left > 0).then(|| {
        format!(
            "older commits exist; forge_read(\"{REPO_LOG}\", {{{}\"limit\": {}}}) reads more",
            branch.map_or_else(String::new, |name| format!("\"branch\": \"{name}\", ")),
            (entries.len() * 2).clamp(1, LOG_MAX as usize)
        )
    });
    let data = json!({
        "truncated": log.truncated,
        "commits": entries.iter().take(shown).map(|entry| json!({
            "oid": entry.oid,
            "parents": entry.parents,
            "author": entry.author,
            "when_ms": entry.when_ms,
            "subject": entry.subject,
            "refs": entry.refs,
        })).collect::<Vec<_>>(),
    });
    let mut out = finish(text, data, params, ctx);
    out.more = more;
    Ok(out)
}

fn render_fetch(reply: Reply, input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let RepoOutcome::Fetched { at_ms } = outcome(reply, REPO_FETCH, input)? else {
        return Err(unexpected_reply(REPO_FETCH));
    };
    Ok(ActOutcome {
        text: format!(
            "fetched; remote branches are up to date as of {} ago; read repo.status for ahead and behind",
            age(ctx.now_ms, at_ms)
        ),
        data: json!({"fetched_ms": at_ms}),
        undo: None,
    })
}

fn render_pull(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let RepoOutcome::Pulled {
        changed,
        behind_left,
    } = outcome(reply, REPO_PULL, input)?
    else {
        return Err(unexpected_reply(REPO_PULL));
    };
    let text = if changed {
        format!("pulled new commits (fast-forward); {behind_left} still behind")
    } else {
        format!("already up to date; {behind_left} behind")
    };
    Ok(ActOutcome {
        text,
        data: json!({"changed": changed, "behind": behind_left}),
        undo: None,
    })
}

fn render_push(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let RepoOutcome::Pushed { commits } = outcome(reply, REPO_PUSH, input)? else {
        return Err(unexpected_reply(REPO_PUSH));
    };
    Ok(ActOutcome {
        text: format!(
            "pushed the current branch; {commits} commit{} sent",
            if commits == 1 { "" } else { "s" }
        ),
        data: json!({"commits": commits}),
        undo: None,
    })
}

fn change(reply: Reply, id: &str, input: &Value) -> Result<ChangeOutcome, SurfaceError> {
    match outcome(reply, id, input)? {
        RepoOutcome::Changed(done) => Ok(done),
        RepoOutcome::Blob { .. }
        | RepoOutcome::Status(_)
        | RepoOutcome::Diff(_)
        | RepoOutcome::Committed { .. }
        | RepoOutcome::Branches(_)
        | RepoOutcome::BranchCreated
        | RepoOutcome::BranchSwitched
        | RepoOutcome::Fetched { .. }
        | RepoOutcome::Pulled { .. }
        | RepoOutcome::Pushed { .. }
        | RepoOutcome::Log(_) => Err(unexpected_reply(id)),
    }
}

fn what_changed(input: &Value) -> (String, Option<String>) {
    let path = asked_path(input).unwrap_or_default();
    let shown = cut(&path, PATH_ECHO_CHARS);
    let hunk = hunk_id(input).ok().flatten();
    let what = match &hunk {
        Some(hash) => format!("hunk {} of {shown}", short_hunk(hash)),
        None => shown,
    };
    (what, hunk)
}

fn short_hunk(hash: &str) -> String {
    hash.chars().take(8).collect()
}

fn path_undo(act: &str, input: &Value, staged: bool, hunk: bool) -> String {
    let path = asked_path(input).unwrap_or_default();
    let whole = format!("forge_do(\"{act}\", {{\"path\": {}}})", json!(path));
    if hunk {
        let side = if staged { "staged" } else { "unstaged" };
        format!(
            "{whole} reverts the whole file; for this hunk alone add \"hunk\" with its {side}-side id from {}",
            diff_call(&path, staged)
        )
    } else {
        whole
    }
}

fn render_stage(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let done = change(reply, REPO_STAGE, input)?;
    let (what, hunk) = what_changed(input);
    let (text, undo) = if done.changed {
        (
            format!("staged {what}"),
            Some(path_undo(REPO_UNSTAGE, input, true, hunk.is_some())),
        )
    } else {
        (format!("nothing to stage in {what}: already staged"), None)
    };
    Ok(ActOutcome {
        text,
        data: json!({"changed": done.changed}),
        undo,
    })
}

fn render_unstage(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let done = change(reply, REPO_UNSTAGE, input)?;
    let (what, hunk) = what_changed(input);
    let (text, undo) = if done.changed {
        (
            format!("unstaged {what}"),
            Some(path_undo(REPO_STAGE, input, false, hunk.is_some())),
        )
    } else {
        (
            format!("nothing to unstage in {what}: nothing was staged"),
            None,
        )
    };
    Ok(ActOutcome {
        text,
        data: json!({"changed": done.changed}),
        undo,
    })
}

pub fn discard_intent(input: &Value, _ctx: &BindCtx) -> Intent {
    let (what, hunk) = what_changed(input);
    let what = match hunk {
        Some(_) => format!("Discard {what}"),
        None => format!("Discard changes in {what}"),
    };
    Intent {
        what,
        targets: vec![cut(&asked_path(input).unwrap_or_default(), PATH_ECHO_CHARS)],
        undo: Some("Undo: a safety ref keeps the discarded change".to_owned()),
    }
}

pub fn remote_intent(id: &str) -> Intent {
    let what = match id {
        REPO_FETCH => {
            "Fetch from the remote: contact the server and update remote branches; no file in your folder changes"
        }
        REPO_PULL => {
            "Pull from the remote: fast-forward the current branch to the server's commits; refused with uncommitted changes or a diverged branch"
        }
        _ => "Push the current branch to the remote: send its new commits to the server",
    };
    Intent {
        what: what.to_owned(),
        targets: Vec::new(),
        undo: None,
    }
}

fn render_discard(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let done = change(reply, REPO_DISCARD, input)?;
    let (what, _) = what_changed(input);
    let text = match (&done.safety_ref, done.changed) {
        (Some(safety), true) => format!("discarded {what}; safety ref {safety}"),
        (None, true) => format!("discarded {what}"),
        (_, false) => format!("nothing to discard in {what}"),
    };
    let path = asked_path(input).unwrap_or_default();
    let undo = done
        .safety_ref
        .as_ref()
        .filter(|_| done.changed)
        .map(|safety| format!("git restore --source={safety} -- {}", json!(path)));
    Ok(ActOutcome {
        text,
        data: json!({"changed": done.changed, "safety_ref": done.safety_ref}),
        undo,
    })
}

fn render_commit(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let RepoOutcome::Committed { oid } = outcome(reply, REPO_COMMIT, input)? else {
        return Err(unexpected_reply(REPO_COMMIT));
    };
    let subject = input
        .get("message")
        .and_then(Value::as_str)
        .and_then(|message| message.trim().lines().next())
        .map(|line| cut(line, SUBJECT_ECHO_CHARS))
        .unwrap_or_default();
    Ok(ActOutcome {
        text: format!("committed {} \"{subject}\"", short_oid(&oid)),
        data: json!({"commit": oid}),
        undo: None,
    })
}

fn render_branch_create(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let RepoOutcome::BranchCreated = outcome(reply, REPO_BRANCH_CREATE, input)? else {
        return Err(unexpected_reply(REPO_BRANCH_CREATE));
    };
    let name = name_param(input, "").unwrap_or_default();
    Ok(ActOutcome {
        text: format!(
            "created branch {} at HEAD; switch to it: forge_do(\"{REPO_BRANCH_SWITCH}\", {{\"name\": {}}})",
            cut(&name, PATH_ECHO_CHARS),
            json!(name)
        ),
        data: json!({"created": true}),
        undo: None,
    })
}

fn render_branch_switch(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let RepoOutcome::BranchSwitched = outcome(reply, REPO_BRANCH_SWITCH, input)? else {
        return Err(unexpected_reply(REPO_BRANCH_SWITCH));
    };
    let name = name_param(input, "").unwrap_or_default();
    Ok(ActOutcome {
        text: format!("switched to branch {}", cut(&name, PATH_ECHO_CHARS)),
        data: json!({"switched": true}),
        undo: None,
    })
}
