use serde_json::{Value, json};

use super::catalogue::{ReadFormat, age, cut, input_project, int_param, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::index::{
    ExpandParams, ExploreQuery, IndexCall, IndexError, IndexKind, IndexPhase, IndexReply, Intent,
    Lod, NOT_FOUND_PREFIX, ViewParams, ViewText,
};
use crate::ipc::{Reply, Request};
use crate::{Event, ProjectId};

pub const FEATURE: &str = "index";
pub const INDEX_STATUS: &str = "index.status";
pub const INDEX_REFRESH: &str = "index.refresh";
pub const INDEX_VIEW: &str = "index.view";
pub const INDEX_EXPAND: &str = "index.expand";
pub const INDEX_SYMBOLS: &str = "index.symbols";
pub const SYMBOLS_MAX: i64 = 50;
pub const INDEX_PHASE: &str = "index.phase";
pub const INDEX_INSTALL: &str = "index.install";
pub const INDEX_PAGE: &str = "Settings › Code index";

pub const EXPOSE_STATUS: Exposure = Exposure::Resource(INDEX_STATUS);
pub const EXPOSE_REFRESH: Exposure = Exposure::Action(INDEX_REFRESH);
pub const EXPOSE_VIEW: Exposure = Exposure::Resource(INDEX_VIEW);
pub const EXPOSE_EXPAND: Exposure = Exposure::Resource(INDEX_EXPAND);
pub const EXPOSE_SYMBOLS: Exposure = Exposure::Resource(INDEX_SYMBOLS);
pub const EXPOSE_INSTALL: Exposure = Exposure::Action(INDEX_INSTALL);

pub const PAGE_BYTES: usize = 8_000;

pub const LATER: &[&str] = &[];

const INSTALL_HINT: &str = "install it with forge_do(\"index.install\", {}) once the user allows it on a card, or the user does it in Settings > Code index; nothing is downloaded until then";
const PICK_HINT: &str =
    "a person picks one in Settings > Code index, or settings.set index.backend on this project";

const CURSOR: Prop = Prop {
    name: "cursor",
    ty: Ty::Int {
        min: 0,
        max: u32::MAX as i64,
    },
    required: false,
    help: "byte offset from the last page's `more`",
};

pub static RESOURCES: [ResourceSpec; 4] = [
    ResourceSpec {
        id: INDEX_STATUS,
        feature: FEATURE,
        help: "code index state for this project",
        label: "Code index status",
        scope: Scope::Project,
        params: Schema {
            props: &[Prop {
                name: "project",
                ty: Ty::Int {
                    min: i64::MIN,
                    max: i64::MAX,
                },
                required: false,
                help: "project id; default this project",
            }],
        },
        fields: &["backend", "version", "auto", "project", "phase"],
        bind: bind_status,
        render: render_status,
    },
    ResourceSpec {
        id: INDEX_VIEW,
        feature: FEATURE,
        help: "code around a question: source near the focus, signatures further out",
        label: "View code around a query",
        scope: Scope::Project,
        params: Schema {
            props: &[
                Prop {
                    name: "query",
                    ty: Ty::Str { max_len: 2_000 },
                    required: true,
                    help: "the question or symbols to look at",
                },
                Prop {
                    name: "focus",
                    ty: Ty::StrList {
                        max_items: 16,
                        max_len: 300,
                    },
                    required: false,
                    help: "paths or symbols to centre the view on",
                },
                Prop {
                    name: "intent",
                    ty: Ty::Enum(&["question", "fix", "feature", "refactor"]),
                    required: false,
                    help: "what the view is for; default question",
                },
                CURSOR,
            ],
        },
        fields: &["text", "stale", "stats", "more"],
        bind: bind_view,
        render: render_view,
    },
    ResourceSpec {
        id: INDEX_EXPAND,
        feature: FEATURE,
        help: "one node of a recent view at a higher level of detail",
        label: "Expand a code node",
        scope: Scope::Project,
        params: Schema {
            props: &[
                Prop {
                    name: "node",
                    ty: Ty::Str { max_len: 512 },
                    required: true,
                    help: "a handle like @k2 from a recent view, or path#Name",
                },
                Prop {
                    name: "lod",
                    ty: Ty::Enum(&["l0", "l1", "l2", "l3"]),
                    required: false,
                    help: "level of detail; default l3 (source)",
                },
                CURSOR,
            ],
        },
        fields: &["text", "stale", "stats", "more"],
        bind: bind_expand,
        render: render_expand,
    },
    ResourceSpec {
        id: INDEX_SYMBOLS,
        feature: FEATURE,
        help: "go to symbol: names with kind and path:line (3D index)",
        label: "Find a symbol by name",
        scope: Scope::Project,
        params: Schema {
            props: &[
                Prop {
                    name: "query",
                    ty: Ty::Str { max_len: 200 },
                    required: true,
                    help: "a name, its start, a part of it, or its word initials",
                },
                Prop {
                    name: "project",
                    ty: Ty::Int {
                        min: i64::MIN,
                        max: i64::MAX,
                    },
                    required: false,
                    help: "project id; default this project",
                },
                Prop {
                    name: "limit",
                    ty: Ty::Int {
                        min: 1,
                        max: SYMBOLS_MAX,
                    },
                    required: false,
                    help: "rows per page; default 20",
                },
                CURSOR,
            ],
        },
        fields: &["rows", "total", "more"],
        bind: bind_symbols,
        render: render_symbols,
    },
];

pub static ACTIONS: [ActionSpec; 2] = [
    ActionSpec {
        id: INDEX_REFRESH,
        feature: FEATURE,
        help: "sync the code index now",
        label: "Refresh code index",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[Prop {
                name: "full",
                ty: Ty::Bool,
                required: false,
                help: "rebuild instead of an incremental sync",
            }],
        },
        output: "started",
        example: "{}",
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NeedsGrant,
            SurfaceErrorCode::Unavailable,
            SurfaceErrorCode::Busy,
        ],
        undo: Undo::None,
        bind: bind_refresh,
        render: render_refresh,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: INDEX_INSTALL,
        feature: FEATURE,
        help: "install the pinned CodeGraph index; the card shows source, size and folder",
        label: "Install the code index",
        class: Class::External,
        scope: Scope::App,
        input: Schema {
            props: &[Prop {
                name: "dest",
                ty: Ty::Str { max_len: 1024 },
                required: false,
                help: "absolute parent folder; default the tools folder the user chose",
            }],
        },
        output: "installed",
        example: "{}",
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_install,
        render: render_install,
        self_service: false,
        person: Some(INDEX_PAGE),
    },
];

pub static EVENTS: [EventSpec; 1] = [EventSpec {
    topic: INDEX_PHASE,
    feature: FEATURE,
    help: "the code index of this project changed phase",
    hub_kind: "index.phase",
    render: render_phase_event,
}];

fn bind_status(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Index {
        cap: None,
        call: IndexCall::Status,
    })
}

fn bind_refresh(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Index {
        cap: None,
        call: IndexCall::Refresh {
            project: ctx.project,
            full: input.get("full").and_then(Value::as_bool).unwrap_or(false),
        },
    })
}

fn bind_install(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let dest = input
        .get("dest")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    Ok(Request::Index {
        cap: None,
        call: IndexCall::Install {
            dest: dest.into(),
            version: String::new(),
            c_confirmed: false,
        },
    })
}

pub fn install_intent() -> super::approval::Intent {
    super::approval::Intent {
        what: "Download and install the CodeGraph code index".to_owned(),
        targets: Vec::new(),
        undo: None,
    }
}

fn bad(id: &str, message: &str, example: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: message.to_owned(),
        valid: Vec::new(),
        example: Some(format!("forge_read(\"{id}\", {example})")),
        next: None,
    }
}

fn cursor_of(params: &Value) -> Option<u32> {
    int_param(params, "cursor").and_then(|n| u32::try_from(n).ok())
}

fn bind_view(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    const EXAMPLE: &str = "{\"query\": \"where is the index built\"}";
    let query = params
        .get("query")
        .and_then(Value::as_str)
        .ok_or_else(|| bad(INDEX_VIEW, "`query` is required", EXAMPLE))?;
    let query =
        ExploreQuery::new(query).map_err(|err| bad(INDEX_VIEW, &err.to_string(), EXAMPLE))?;
    let focus: Vec<String> = params
        .get("focus")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let intent = match params.get("intent").and_then(Value::as_str) {
        None => None,
        Some("question") => Some(Intent::Question),
        Some("fix") => Some(Intent::Fix),
        Some("feature") => Some(Intent::Feature),
        Some("refactor") => Some(Intent::Refactor),
        Some(_) => return Err(bad(INDEX_VIEW, "unknown `intent`", EXAMPLE)),
    };
    let view = ViewParams::new(query, focus, intent, cursor_of(params))
        .map_err(|err| bad(INDEX_VIEW, &err.to_string(), EXAMPLE))?;
    Ok(Request::Index {
        cap: None,
        call: IndexCall::View {
            project: ctx.project,
            session: ctx.caller,
            params: view,
        },
    })
}

fn bind_expand(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    const EXAMPLE: &str = "{\"node\": \"@k2\"}";
    let node = params
        .get("node")
        .and_then(Value::as_str)
        .ok_or_else(|| bad(INDEX_EXPAND, "`node` is required", EXAMPLE))?;
    let lod = match params.get("lod").and_then(Value::as_str) {
        None | Some("l3") => Lod::L3,
        Some("l2") => Lod::L2,
        Some("l1") => Lod::L1,
        Some("l0") => Lod::L0,
        Some(_) => return Err(bad(INDEX_EXPAND, "unknown `lod`", EXAMPLE)),
    };
    let expand = ExpandParams::new(node, lod, cursor_of(params))
        .map_err(|err| bad(INDEX_EXPAND, &err.to_string(), EXAMPLE))?;
    Ok(Request::Index {
        cap: None,
        call: IndexCall::Expand {
            project: ctx.project,
            session: ctx.caller,
            params: expand,
        },
    })
}

fn bind_symbols(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    const EXAMPLE: &str = "{\"query\": \"parse_config\"}";
    let query = params
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|query| !query.is_empty())
        .ok_or_else(|| bad(INDEX_SYMBOLS, "`query` is required", EXAMPLE))?;
    let limit = int_param(params, "limit").unwrap_or(20);
    Ok(Request::Index {
        cap: None,
        call: IndexCall::Symbols {
            project: input_project(params).unwrap_or(ctx.project),
            query: query.to_owned(),
            limit: u32::try_from(limit.clamp(1, SYMBOLS_MAX)).unwrap_or(20),
            offset: cursor_of(params).unwrap_or(0),
        },
    })
}

fn render_symbols(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Index { reply } = reply else {
        return Err(unexpected_reply(INDEX_SYMBOLS));
    };
    let page = match reply.result {
        Ok(IndexReply::Symbols { symbols }) => symbols,
        Ok(_) => return Err(unexpected_reply(INDEX_SYMBOLS)),
        Err(IndexError::NotInstalled) => {
            let mut err = index_error(IndexError::NotInstalled);
            err.message = "no code index is picked for this project".to_owned();
            err.next = Some(PICK_HINT.to_owned());
            return Err(err);
        }
        Err(other) => return Err(index_error(other)),
    };
    let mut text = format!(
        "{INDEX_SYMBOLS} · {} of {} · rev {}",
        page.hits.len(),
        page.total,
        ctx.rev
    );
    for hit in &page.hits {
        text.push_str(&format!(
            "\n{} {} · {}:{}",
            hit.kind,
            cut(&hit.name, 120),
            hit.path,
            hit.line
        ));
    }
    if page.hits.is_empty() {
        text.push_str("\nno symbol has that name; try part of it, or index.view with a question");
    }
    let data = json!({"rows": page.hits, "total": page.total});
    if ReadFormat::of(params) == ReadFormat::Json {
        text = data.to_string();
    }
    Ok(ReadOutcome {
        text: cut(&text, PAGE_BYTES),
        data,
        rev: ctx.rev,
        more: page.more.map(|offset| offset.to_string()),
    })
}

fn phase_text(phase: &IndexPhase, now_ms: i64) -> String {
    match phase {
        IndexPhase::NotInstalled => format!("not installed · {INSTALL_HINT}"),
        IndexPhase::Off => "off · auto-index is off; index.refresh still syncs it".to_owned(),
        IndexPhase::Queued => "queued".to_owned(),
        IndexPhase::Building {
            files: Some((done, total)),
            ..
        } => format!("building · {done} of {total} files"),
        IndexPhase::Building { pct: Some(pct), .. } => format!("building · {pct}%"),
        IndexPhase::Building { pct: None, .. } => "building".to_owned(),
        IndexPhase::Ready {
            files,
            symbols,
            synced_ms,
        } => format!(
            "ready · {files} files · {symbols} symbols · synced {} ago",
            age(now_ms, *synced_ms)
        ),
        IndexPhase::Syncing { files } => format!("syncing · {files} files"),
        IndexPhase::Stale { since_ms } => {
            format!("stale · changes since {} ago", age(now_ms, *since_ms))
        }
        IndexPhase::Failed { message } => format!("failed · {}", cut(message, 160)),
    }
}

fn backend_text(backend: IndexKind, version: Option<&str>) -> String {
    match (backend, version) {
        (IndexKind::None, _) => "no backend".to_owned(),
        (IndexKind::CodeGraph, Some(version)) => format!("codegraph {version}"),
        (IndexKind::CodeGraph, None) => "codegraph".to_owned(),
        (IndexKind::Index3d, _) => "3d index".to_owned(),
    }
}

fn kind_name(kind: IndexKind) -> &'static str {
    match kind {
        IndexKind::None => "none",
        IndexKind::CodeGraph => "codegraph",
        IndexKind::Index3d => "index3d",
    }
}

fn view_error(err: IndexError) -> SurfaceError {
    match err {
        IndexError::NotInstalled => SurfaceError {
            code: SurfaceErrorCode::Unavailable,
            message: "no code index for this project".to_owned(),
            valid: Vec::new(),
            example: None,
            next: Some(PICK_HINT.to_owned()),
        },
        IndexError::Building => SurfaceError {
            code: SurfaceErrorCode::Busy,
            message: "the 3D index is being built".to_owned(),
            valid: Vec::new(),
            example: None,
            next: Some("forge_wait([\"index.phase\"]), then read the view again".to_owned()),
        },
        IndexError::Busy => SurfaceError {
            code: SurfaceErrorCode::Busy,
            message: "loading the 3D index".to_owned(),
            valid: Vec::new(),
            example: None,
            next: Some("try again in a second".to_owned()),
        },
        IndexError::Refused(text) => match text.strip_prefix(NOT_FOUND_PREFIX) {
            Some(rest) => SurfaceError {
                code: SurfaceErrorCode::NotFound,
                message: cut(rest, 200),
                valid: Vec::new(),
                example: Some(
                    "forge_read(\"index.expand\", {\"node\": \"crates/x/src/a.rs#Foo::bar\"})"
                        .to_owned(),
                ),
                next: Some(
                    "use a handle from your recent views, or path#Name of a node".to_owned(),
                ),
            },
            None => SurfaceError {
                code: SurfaceErrorCode::NotAllowed,
                message: cut(&text, 200),
                valid: Vec::new(),
                example: None,
                next: None,
            },
        },
        other @ (IndexError::Backend(_) | IndexError::Io { .. }) => index_error(other),
    }
}

fn viewed(reply: Reply, id: &str) -> Result<ViewText, SurfaceError> {
    let Reply::Index { reply } = reply else {
        return Err(unexpected_reply(id));
    };
    match reply.result.map_err(view_error)? {
        IndexReply::Viewed { view } => Ok(view),
        IndexReply::View { .. }
        | IndexReply::Plan { .. }
        | IndexReply::Installed { .. }
        | IndexReply::Explored { .. }
        | IndexReply::Bench { .. }
        | IndexReply::Symbols { .. }
        | IndexReply::Ok => Err(unexpected_reply(id)),
    }
}

pub fn page_end(text: &str, from: usize) -> usize {
    let end = (from + PAGE_BYTES).min(text.len());
    if end == text.len() {
        return end;
    }
    let mut stop = end;
    while stop > from && !text.is_char_boundary(stop) {
        stop -= 1;
    }
    match text[from..stop].rfind('\n') {
        Some(at) if at > 0 => from + at + 1,
        Some(_) | None => stop,
    }
}

fn render_paged(
    id: &str,
    view: ViewText,
    params: &Value,
    ctx: &RenderCtx,
    echo_param: &str,
) -> ReadOutcome {
    let mut from = (cursor_of(params).unwrap_or(0) as usize).min(view.text.len());
    while from < view.text.len() && !view.text.is_char_boundary(from) {
        from += 1;
    }
    let end = page_end(&view.text, from);
    let mut text = String::new();
    if view.stale && from == 0 {
        text.push_str("⚠ index updating; the answer may omit very recent edits\n");
    }
    text.push_str(&view.text[from..end]);
    let more = (end < view.text.len()).then_some(end);
    if let Some(next) = more {
        let mut args = serde_json::Map::new();
        if let Some(echoed) = params.get(echo_param).and_then(Value::as_str) {
            args.insert(echo_param.to_owned(), json!(cut(echoed, 120)));
        }
        args.insert("cursor".to_owned(), json!(next));
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&format!(
            "… more: forge_read(\"{id}\", {})",
            Value::Object(args)
        ));
    }
    let data = json!({
        "text": &view.text[from..end],
        "stale": view.stale,
        "stats": view.stats,
        "more": more,
    });
    if ReadFormat::of(params) == ReadFormat::Json {
        text = data.to_string();
    }
    ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more: more.map(|next| next.to_string()),
    }
}

fn render_view(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let view = viewed(reply, INDEX_VIEW)?;
    Ok(render_paged(INDEX_VIEW, view, params, ctx, "query"))
}

fn render_expand(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let view = viewed(reply, INDEX_EXPAND)?;
    Ok(render_paged(INDEX_EXPAND, view, params, ctx, "node"))
}

fn index_error(err: IndexError) -> SurfaceError {
    let (code, message, next) = match err {
        IndexError::NotInstalled => (
            SurfaceErrorCode::Unavailable,
            "the code index is not installed".to_owned(),
            Some(INSTALL_HINT.to_owned()),
        ),
        IndexError::Building => (
            SurfaceErrorCode::Busy,
            "the index is being built".to_owned(),
            Some("wait for index.phase, then read index.status".to_owned()),
        ),
        IndexError::Busy => (
            SurfaceErrorCode::Busy,
            "the index service is busy".to_owned(),
            Some("try again in a moment".to_owned()),
        ),
        IndexError::Refused(text) => (SurfaceErrorCode::NotAllowed, text, None),
        IndexError::Backend(text) => (SurfaceErrorCode::Unavailable, cut(&text, 200), None),
        IndexError::Io { message, .. } => (SurfaceErrorCode::Unavailable, cut(&message, 200), None),
    };
    SurfaceError {
        code,
        message,
        valid: Vec::new(),
        example: None,
        next,
    }
}

fn render_status(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Index { reply } = reply else {
        return Err(unexpected_reply(INDEX_STATUS));
    };
    let view = match reply.result.map_err(index_error)? {
        IndexReply::View { view } => view,
        IndexReply::Plan { .. }
        | IndexReply::Installed { .. }
        | IndexReply::Explored { .. }
        | IndexReply::Viewed { .. }
        | IndexReply::Bench { .. }
        | IndexReply::Symbols { .. }
        | IndexReply::Ok => return Err(unexpected_reply(INDEX_STATUS)),
    };
    let only: Option<ProjectId> = input_project(params).or(ctx.only_project);
    let mut rows: Vec<&(ProjectId, IndexPhase)> = view
        .projects
        .iter()
        .filter(|(project, _)| only.is_none_or(|only| *project == only))
        .collect();
    rows.sort_by_key(|(project, _)| *project);
    let shown = rows
        .first()
        .and_then(|(project, _)| {
            view.backends
                .iter()
                .find(|(id, _)| id == project)
                .map(|(_, kind)| *kind)
        })
        .unwrap_or(view.backend);
    let mut text = format!(
        "{INDEX_STATUS} · {} · auto {} · rev {}",
        backend_text(
            shown,
            view.version
                .as_deref()
                .filter(|_| shown == IndexKind::CodeGraph)
        ),
        if view.auto { "on" } else { "off" },
        ctx.rev
    );
    let backend_of = |project: ProjectId| {
        view.backends
            .iter()
            .find(|(id, _)| *id == project)
            .map(|(_, kind)| *kind)
    };
    let detail_of = |project: ProjectId| {
        view.details
            .iter()
            .find(|(id, _)| *id == project)
            .map(|(_, line)| line.as_str())
    };
    for (project, phase) in &rows {
        let phase = match (backend_of(*project), phase) {
            (Some(IndexKind::None), IndexPhase::NotInstalled) => {
                format!("off · no code index is picked for this project; {PICK_HINT}")
            }
            _ => phase_text(phase, ctx.now_ms),
        };
        text.push_str(&format!("\nproject {}: {phase}", project.0));
        if let Some(kind) = backend_of(*project) {
            text.push_str(&format!(" · backend {}", kind_name(kind)));
        }
        if let Some(detail) = detail_of(*project) {
            text.push_str(&format!(" · {detail}"));
        }
    }
    if rows.is_empty() {
        text.push_str("\nno project of yours is registered with the index yet");
    }
    let data = json!({
        "backend": view.backend,
        "version": view.version,
        "auto": view.auto,
        "rows": rows
            .iter()
            .map(|(project, phase)| {
                let mut row = json!({"project": project.0, "phase": phase});
                if let (Some(kind), Some(map)) = (backend_of(*project), row.as_object_mut()) {
                    map.insert("backend".to_owned(), json!(kind));
                }
                if let (Some(line), Some(map)) = (detail_of(*project), row.as_object_mut()) {
                    map.insert("detail".to_owned(), json!(line));
                }
                row
            })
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

fn render_refresh(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let Reply::Index { reply } = reply else {
        return Err(unexpected_reply(INDEX_REFRESH));
    };
    match reply.result.map_err(index_error)? {
        IndexReply::Ok => Ok(ActOutcome {
            text: "index refresh queued; follow it with forge_wait([\"index.phase\"]) or forge_read(\"index.status\")".to_owned(),
            data: json!({"started": true}),
            undo: None,
        }),
        IndexReply::View { .. }
        | IndexReply::Plan { .. }
        | IndexReply::Installed { .. }
        | IndexReply::Explored { .. }
        | IndexReply::Viewed { .. }
        | IndexReply::Bench { .. }
        | IndexReply::Symbols { .. } => Err(unexpected_reply(INDEX_REFRESH)),
    }
}

fn render_install(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let Reply::Index { reply } = reply else {
        return Err(unexpected_reply(INDEX_INSTALL));
    };
    match reply.result.map_err(index_error)? {
        IndexReply::Installed { .. } => Ok(ActOutcome {
            text: "the code index is installed; forge_read(\"index.status\") shows it building"
                .to_owned(),
            data: json!({"installed": true}),
            undo: None,
        }),
        IndexReply::Ok
        | IndexReply::View { .. }
        | IndexReply::Plan { .. }
        | IndexReply::Explored { .. }
        | IndexReply::Viewed { .. }
        | IndexReply::Bench { .. }
        | IndexReply::Symbols { .. } => Err(unexpected_reply(INDEX_INSTALL)),
    }
}

fn render_phase_event(event: &Event) -> Option<String> {
    let project = event.payload.get("project")?.as_i64()?;
    let phase = event.payload.get("phase")?.get("phase")?.as_str()?;
    Some(format!("index · project {project} · {phase}"))
}
