use serde_json::{Value, json};

use super::catalogue::{
    ReadFormat, age, catalogue, cut, input_project, kib, list_of, snake, str_of, unexpected_reply,
};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::sessions::PROJECT;
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::ipc::{Reply, Request};
use crate::ipc_artifacts::{
    ArtifactCall, ArtifactKind, ArtifactRefusal, ArtifactReply, BoardEdit, BoardId, CanvasId,
    CanvasRow, CommentRow, EDIT_LIST_MAX, EditBy, EditRow, ExportFormat, NodeLine, Patched, Place,
    TreeView,
};
use crate::{Event, ProjectId, UnixMs};

pub const FEATURE: &str = "artifacts";

pub const ARTIFACTS: &str = "artifacts";
pub const ARTIFACT_TREE: &str = "artifact.tree";
pub const ARTIFACT_GUIDE: &str = "artifact.guide";
pub const ARTIFACT_COMMENTS: &str = "artifact.comments";
pub const ARTIFACT_HISTORY: &str = "artifact.history";
pub const ARTIFACT_RENDER: &str = "artifact.render";
pub const ARTIFACT_CREATE: &str = "artifact.create";
pub const ARTIFACT_PATCH: &str = "artifact.patch";
pub const ARTIFACT_BLOCKS_INSERT: &str = "artifact.blocks.insert";
pub const ARTIFACT_BOARD_ADD: &str = "artifact.board.add";
pub const ARTIFACT_BOARD_REMOVE: &str = "artifact.board.remove";
pub const ARTIFACT_COMMENT_ADD: &str = "artifact.comment.add";
pub const ARTIFACT_COMMENT_RESOLVE: &str = "artifact.comment.resolve";
pub const ARTIFACT_EXPORT: &str = "artifact.export";
pub const ARTIFACT_HANDOFF: &str = "artifact.handoff";
pub const ARTIFACT_UNDO: &str = "artifact.undo";
pub const ARTIFACT_CHANGED: &str = "artifact.changed";
pub const ARTIFACT_COMMENT_ADDED: &str = "artifact.comment.added";
pub const ARTIFACT_EXPORT_FINISHED: &str = "artifact.export.finished";

pub const EXPOSE_LIST: Exposure = Exposure::Resource(ARTIFACTS);
pub const EXPOSE_TREE: Exposure = Exposure::Resource(ARTIFACT_TREE);
pub const EXPOSE_GUIDE: Exposure = Exposure::Resource(ARTIFACT_GUIDE);
pub const EXPOSE_COMMENTS: Exposure = Exposure::Resource(ARTIFACT_COMMENTS);
pub const EXPOSE_HISTORY: Exposure = Exposure::Resource(ARTIFACT_HISTORY);
pub const EXPOSE_RENDER: Exposure = Exposure::Resource(ARTIFACT_RENDER);
pub const EXPOSE_CREATE: Exposure = Exposure::Action(ARTIFACT_CREATE);
pub const EXPOSE_PATCH: Exposure = Exposure::Action(ARTIFACT_PATCH);
pub const EXPOSE_BLOCKS_INSERT: Exposure = Exposure::Action(ARTIFACT_BLOCKS_INSERT);
pub const EXPOSE_BOARD_ADD: Exposure = Exposure::Action(ARTIFACT_BOARD_ADD);
pub const EXPOSE_BOARD_REMOVE: Exposure = Exposure::Action(ARTIFACT_BOARD_REMOVE);
pub const EXPOSE_COMMENT_ADD: Exposure = Exposure::Action(ARTIFACT_COMMENT_ADD);
pub const EXPOSE_COMMENT_RESOLVE: Exposure = Exposure::Action(ARTIFACT_COMMENT_RESOLVE);
pub const EXPOSE_EXPORT: Exposure = Exposure::Action(ARTIFACT_EXPORT);
pub const EXPOSE_HANDOFF: Exposure = Exposure::Action(ARTIFACT_HANDOFF);
pub const EXPOSE_UNDO: Exposure = Exposure::Action(ARTIFACT_UNDO);

pub const LATER: &[&str] = &[];

pub const TEXT_CAP_BYTES: usize = 3_200;
pub const HISTORY_LIMIT: u16 = 20;
pub const TREE_DEPTH_DEFAULT: u8 = 3;
pub const NEW_NODES_SHOWN: usize = 10;
const MORE_LINE_BYTES: usize = 200;
const ID_CHARS: u32 = 40;
const NODE_CHARS: u32 = 120;
const NODES_PER_EDIT: u32 = 50;

const CANVAS: Prop = Prop {
    name: "canvas",
    ty: Ty::Str { max_len: ID_CHARS },
    required: true,
    help: "canvas id, as `artifacts` lists it",
};

const BOARD: Prop = Prop {
    name: "board",
    ty: Ty::Str { max_len: ID_CHARS },
    required: true,
    help: "board id, as `artifacts` lists it",
};

const BOARD_FILTER: Prop = Prop {
    required: false,
    help: "only this board; default all boards",
    ..BOARD
};

const NODE: Prop = Prop {
    name: "node",
    ty: Ty::Str {
        max_len: NODE_CHARS,
    },
    required: false,
    help: "node id from artifact.tree (n4, or p1.2 for nodes without one)",
};

const DEPTH: Prop = Prop {
    name: "depth",
    ty: Ty::Int { min: 1, max: 8 },
    required: false,
    help: "levels to show; default 3",
};

const FIND: Prop = Prop {
    name: "find",
    ty: Ty::Str { max_len: 60 },
    required: false,
    help: "only nodes whose tag, class, id or text matches",
};

const RESOLVED: Prop = Prop {
    name: "resolved",
    ty: Ty::Bool,
    required: false,
    help: "include resolved comments; default false",
};

const CURSOR: Prop = Prop {
    name: "cursor",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: false,
    help: "edits older than this edit id (from `more`)",
};

const TITLE: Prop = Prop {
    name: "title",
    ty: Ty::Str { max_len: 80 },
    required: true,
    help: "the title people see",
};

const FIRST_BOARD: Prop = Prop {
    name: "board",
    ty: Ty::Str { max_len: 80 },
    required: false,
    help: "name of the first board, like Poster or Phone",
};

const KIND: Prop = Prop {
    name: "kind",
    ty: Ty::Enum(&["design"]),
    required: false,
    help: "design (the only kind for now)",
};

const REV: Prop = Prop {
    name: "rev",
    ty: Ty::Int {
        min: 0,
        max: i64::MAX,
    },
    required: true,
    help: "the board rev you read; an older one is refused as stale",
};

const TEXT: Prop = Prop {
    name: "text",
    ty: Ty::Str { max_len: 4_000 },
    required: false,
    help: "set_text: the node's new text (plain text)",
};

const RUN: Prop = Prop {
    name: "run",
    ty: Ty::Int { min: 0, max: 999 },
    required: false,
    help: "with text, on a node that holds other nodes: which piece of its own text, counted by the child nodes before it (0 = before the first); old = its present text is checked first",
};

const STYLES: Prop = Prop {
    name: "styles",
    ty: Ty::StrList {
        max_items: 20,
        max_len: 200,
    },
    required: false,
    help: "update_styles: prop:value items; prop: with no value removes it",
};

const ATTRS: Prop = Prop {
    name: "attrs",
    ty: Ty::StrList {
        max_items: 20,
        max_len: 500,
    },
    required: false,
    help: "set_attr: name=value items; a bare name removes it",
};

const REMOVE: Prop = Prop {
    name: "remove",
    ty: Ty::StrList {
        max_items: NODES_PER_EDIT,
        max_len: NODE_CHARS,
    },
    required: false,
    help: "remove_nodes: node ids to remove",
};

const MOVE: Prop = Prop {
    name: "move",
    ty: Ty::StrList {
        max_items: NODES_PER_EDIT,
        max_len: NODE_CHARS,
    },
    required: false,
    help: "move_nodes: node ids to move next to `to`",
};

const TO: Prop = Prop {
    name: "to",
    ty: Ty::Str {
        max_len: NODE_CHARS,
    },
    required: false,
    help: "move_nodes: the node to move next to",
};

const PLACE: Prop = Prop {
    name: "place",
    ty: Ty::Enum(&["before", "after", "first", "last"]),
    required: false,
    help: "where, next to `to` or `at`; default after (move) or last (blocks)",
};

const OLD: Prop = Prop {
    name: "old",
    ty: Ty::Str { max_len: 8_000 },
    required: false,
    help: "str_replace: exact text found once in the board file",
};

const NEW: Prop = Prop {
    name: "new",
    ty: Ty::Str { max_len: 16_000 },
    required: false,
    help: "str_replace: the text that replaces old",
};

const AT: Prop = Prop {
    name: "at",
    ty: Ty::Str {
        max_len: NODE_CHARS,
    },
    required: true,
    help: "node id to insert next to or into, or \"board\" for the top level",
};

const BLOCKS: Prop = Prop {
    name: "blocks",
    ty: Ty::StrList {
        max_items: 12,
        max_len: 40,
    },
    required: true,
    help: "block kinds in order (artifact.guide lists them)",
};

const TEXTS: Prop = Prop {
    name: "texts",
    ty: Ty::StrList {
        max_items: 24,
        max_len: 400,
    },
    required: false,
    help: "texts for the blocks, in order",
};

const WIDTH: Prop = Prop {
    name: "width",
    ty: Ty::Int {
        min: 320,
        max: 3_840,
    },
    required: false,
    help: "board width in px; default 1440 (phone 390)",
};

const AFTER: Prop = Prop {
    name: "after",
    ty: Ty::Str { max_len: ID_CHARS },
    required: false,
    help: "board to add it after; default last",
};

const COMMENT_TEXT: Prop = Prop {
    name: "text",
    ty: Ty::Str { max_len: 2_000 },
    required: true,
    help: "the comment",
};

const COMMENT: Prop = Prop {
    name: "comment",
    ty: Ty::Int {
        min: 1,
        max: u32::MAX as i64,
    },
    required: true,
    help: "comment number from artifact.comments",
};

const RESOLVE: Prop = Prop {
    name: "resolved",
    ty: Ty::Bool,
    required: false,
    help: "true resolves (default), false opens it again",
};

const EXPORT_FORMAT: Prop = Prop {
    name: "format",
    ty: Ty::Enum(&["html", "png", "pdf"]),
    required: true,
    help: "html works everywhere; png and pdf need the canvas open",
};

const START: Prop = Prop {
    name: "start",
    ty: Ty::Bool,
    required: false,
    help: "start the card's turn now; default false",
};

const EDIT: Prop = Prop {
    name: "edit",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: true,
    help: "edit id from the answer or artifact.history",
};

const WRITE_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Stale,
];

const EXPORT_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::NoWindow,
    SurfaceErrorCode::Unavailable,
];

pub static RESOURCES: [ResourceSpec; 6] = [
    ResourceSpec {
        id: ARTIFACTS,
        feature: FEATURE,
        help: "this project's canvases: boards with revs, open comments",
        label: "Show canvases",
        scope: Scope::Project,
        params: Schema { props: &[PROJECT] },
        fields: &["id", "title", "kind", "boards", "open_comments"],
        bind: bind_list,
        render: render_list,
    },
    ResourceSpec {
        id: ARTIFACT_TREE,
        feature: FEATURE,
        help: "a canvas outline: node ids, tags, short text, key styles, board revs",
        label: "Show a canvas outline",
        scope: Scope::Project,
        params: Schema {
            props: &[CANVAS, BOARD_FILTER, NODE, DEPTH, FIND, PROJECT],
        },
        fields: &["canvas", "boards"],
        bind: bind_tree,
        render: render_tree,
    },
    ResourceSpec {
        id: ARTIFACT_GUIDE,
        feature: FEATURE,
        help: "how canvases work: format, ids and revs, patch fields, block kinds",
        label: "Show the canvas guide",
        scope: Scope::App,
        params: Schema { props: &[] },
        fields: &["guide"],
        bind: bind_guide,
        render: render_guide,
    },
    ResourceSpec {
        id: ARTIFACT_COMMENTS,
        feature: FEATURE,
        help: "comments on a canvas: board, node, who, text",
        label: "Show canvas comments",
        scope: Scope::Project,
        params: Schema {
            props: &[CANVAS, BOARD_FILTER, RESOLVED, PROJECT],
        },
        fields: &["id", "board", "node", "text", "by", "at_ms", "resolved"],
        bind: bind_comments,
        render: render_comments,
    },
    ResourceSpec {
        id: ARTIFACT_HISTORY,
        feature: FEATURE,
        help: "canvas edits, newest first: who, what, rev, token cost",
        label: "Show canvas edits",
        scope: Scope::Project,
        params: Schema {
            props: &[CANVAS, BOARD_FILTER, CURSOR, PROJECT],
        },
        fields: &[
            "edit", "board", "rev", "by", "what", "tokens", "at_ms", "undo",
        ],
        bind: bind_history,
        render: render_history,
    },
    ResourceSpec {
        id: ARTIFACT_RENDER,
        feature: FEATURE,
        help: "render a board to a PNG file under the canvas's renders folder",
        label: "Render a board image",
        scope: Scope::Project,
        params: Schema {
            props: &[CANVAS, BOARD, PROJECT],
        },
        fields: &["path", "width", "height"],
        bind: bind_render,
        render: render_rendered,
    },
];

pub static ACTIONS: [ActionSpec; 10] = [
    ActionSpec {
        id: ARTIFACT_CREATE,
        feature: FEATURE,
        help: "create a design canvas; name and size its first board (default Desktop, 1440)",
        label: "Create a canvas",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[TITLE, FIRST_BOARD, WIDTH, KIND, PROJECT],
        },
        output: "canvas, boards",
        example: r#"{"title": "Saturday offer", "board": "Poster", "width": 1080}"#,
        errors: &[SurfaceErrorCode::BadInput, SurfaceErrorCode::NeedsGrant],
        undo: Undo::None,
        bind: bind_create,
        render: render_created,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: ARTIFACT_PATCH,
        feature: FEATURE,
        help: "one small change on one board at its rev; never rewrite a board",
        label: "Edit a board",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[
                CANVAS, BOARD, REV, NODE, TEXT, RUN, STYLES, ATTRS, REMOVE, MOVE, TO, PLACE, OLD,
                NEW, PROJECT,
            ],
        },
        output: "rev, edit, tokens",
        example: r#"{"canvas": "landing", "board": "desktop", "rev": 7, "node": "n4", "text": "New headline"}"#,
        errors: WRITE_ERRORS,
        undo: Undo::Token,
        bind: bind_patch,
        render: render_patched,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: ARTIFACT_BLOCKS_INSERT,
        feature: FEATURE,
        help: "insert ready-made blocks (hero, card-grid:3…) next to or into a node",
        label: "Insert blocks",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[CANVAS, BOARD, REV, AT, PLACE, BLOCKS, TEXTS, PROJECT],
        },
        output: "rev, edit, new_nodes",
        example: r#"{"canvas": "landing", "board": "desktop", "rev": 7, "at": "n1", "blocks": ["hero"], "texts": ["Build faster"]}"#,
        errors: WRITE_ERRORS,
        undo: Undo::Token,
        bind: bind_insert,
        render: render_patched,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: ARTIFACT_BOARD_ADD,
        feature: FEATURE,
        help: "add an empty board to a canvas",
        label: "Add a board",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[CANVAS, TITLE, WIDTH, AFTER, PROJECT],
        },
        output: "board, rev",
        example: r#"{"canvas": "landing", "title": "Phone", "width": 390}"#,
        errors: WRITE_ERRORS,
        undo: Undo::Token,
        bind: bind_board_add,
        render: render_board_added,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: ARTIFACT_BOARD_REMOVE,
        feature: FEATURE,
        help: "move a board to the canvas's trash folder; artifact.undo brings it back",
        label: "Remove a board",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[CANVAS, BOARD, PROJECT],
        },
        output: "board, edit",
        example: r#"{"canvas": "landing", "board": "phone"}"#,
        errors: WRITE_ERRORS,
        undo: Undo::Token,
        bind: bind_board_remove,
        render: render_board_removed,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: ARTIFACT_COMMENT_ADD,
        feature: FEATURE,
        help: "comment on a board or one of its nodes",
        label: "Comment on a board",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[CANVAS, BOARD, NODE, COMMENT_TEXT, PROJECT],
        },
        output: "comment",
        example: r#"{"canvas": "landing", "board": "desktop", "node": "n4", "text": "Shorter?"}"#,
        errors: WRITE_ERRORS,
        undo: Undo::Token,
        bind: bind_comment_add,
        render: render_commented,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: ARTIFACT_COMMENT_RESOLVE,
        feature: FEATURE,
        help: "resolve a canvas comment, or open it again",
        label: "Resolve a comment",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[CANVAS, COMMENT, RESOLVE, PROJECT],
        },
        output: "comment",
        example: r#"{"canvas": "landing", "comment": 2}"#,
        errors: WRITE_ERRORS,
        undo: Undo::Token,
        bind: bind_comment_resolve,
        render: render_commented,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: ARTIFACT_EXPORT,
        feature: FEATURE,
        help: "export a board as standalone HTML, PNG or PDF into the exports folder",
        label: "Export a board",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[CANVAS, BOARD, EXPORT_FORMAT, PROJECT],
        },
        output: "path, bytes",
        example: r#"{"canvas": "landing", "board": "desktop", "format": "html"}"#,
        errors: EXPORT_ERRORS,
        undo: Undo::None,
        bind: bind_export,
        render: render_exported,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: ARTIFACT_HANDOFF,
        feature: FEATURE,
        help: "open a board file in the editor and make a Planner card to build it",
        label: "Hand off a board",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[CANVAS, BOARD, START, PROJECT],
        },
        output: "card, path",
        example: r#"{"canvas": "landing", "board": "desktop"}"#,
        errors: EXPORT_ERRORS,
        undo: Undo::None,
        bind: bind_handoff,
        render: render_handed_off,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: ARTIFACT_UNDO,
        feature: FEATURE,
        help: "undo a canvas edit while its board is still at that edit's rev",
        label: "Undo a canvas edit",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[CANVAS, EDIT, PROJECT],
        },
        output: "rev, edit",
        example: r#"{"canvas": "landing", "edit": 31}"#,
        errors: WRITE_ERRORS,
        undo: Undo::Token,
        bind: bind_undo,
        render: render_undone,
        self_service: false,
        person: None,
    },
];

pub static EVENTS: [EventSpec; 3] = [
    EventSpec {
        topic: ARTIFACT_CHANGED,
        feature: FEATURE,
        help: "a board changed: rev, who, what, tokens; never its text",
        hub_kind: ARTIFACT_CHANGED,
        render: render_changed,
    },
    EventSpec {
        topic: ARTIFACT_COMMENT_ADDED,
        feature: FEATURE,
        help: "someone commented on a board; carries no comment text",
        hub_kind: ARTIFACT_COMMENT_ADDED,
        render: render_comment_added,
    },
    EventSpec {
        topic: ARTIFACT_EXPORT_FINISHED,
        feature: FEATURE,
        help: "a board export finished: format, path, bytes",
        hub_kind: ARTIFACT_EXPORT_FINISHED,
        render: render_export_finished,
    },
];

fn bad(id: &str, message: impl Into<String>, example: Option<&str>) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: message.into(),
        valid: Vec::new(),
        example: example.map(|example| format!("forge_do(\"{id}\", {example})")),
        next: None,
    }
}

fn project_of(input: &Value, ctx: &BindCtx) -> ProjectId {
    input_project(input).unwrap_or(ctx.project)
}

fn u64_of(input: &Value, name: &str) -> Option<u64> {
    input
        .get(name)
        .and_then(Value::as_i64)
        .and_then(|n| u64::try_from(n).ok())
}

fn canvas_of(input: &Value) -> Result<CanvasId, SurfaceError> {
    let raw = str_of(input, "canvas").unwrap_or_default();
    CanvasId::try_from(raw).map_err(|err| SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: format!("`canvas` {err}: {}", cut(raw, 60)),
        valid: Vec::new(),
        example: None,
        next: Some(format!("forge_read(\"{ARTIFACTS}\") lists the canvases")),
    })
}

fn board_id(raw: &str, field: &str) -> Result<BoardId, SurfaceError> {
    BoardId::try_from(raw).map_err(|err| SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: format!("`{field}` {err}: {}", cut(raw, 60)),
        valid: Vec::new(),
        example: None,
        next: Some(format!(
            "forge_read(\"{ARTIFACTS}\") lists each canvas's boards"
        )),
    })
}

fn board_of(input: &Value) -> Result<BoardId, SurfaceError> {
    board_id(str_of(input, "board").unwrap_or_default(), "board")
}

fn board_filter(input: &Value) -> Result<Option<BoardId>, SurfaceError> {
    str_of(input, "board")
        .map(|raw| board_id(raw, "board"))
        .transpose()
}

fn place_of(input: &Value, default: Place) -> Place {
    match str_of(input, "place") {
        Some("before") => Place::Before,
        Some("after") => Place::After,
        Some("first") => Place::First,
        Some("last") => Place::Last,
        Some(_) | None => default,
    }
}

fn artifacts(call: ArtifactCall) -> Request {
    Request::Artifacts { call }
}

fn bind_list(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(artifacts(ArtifactCall::List {
        project: project_of(params, ctx),
    }))
}

fn bind_tree(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let depth = params
        .get("depth")
        .and_then(Value::as_i64)
        .and_then(|n| u8::try_from(n).ok())
        .unwrap_or(TREE_DEPTH_DEFAULT);
    Ok(artifacts(ArtifactCall::Tree {
        project: project_of(params, ctx),
        canvas: canvas_of(params)?,
        board: board_filter(params)?,
        node: str_of(params, "node").map(str::to_owned),
        depth,
        find: str_of(params, "find").map(str::to_owned),
    }))
}

fn bind_guide(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(artifacts(ArtifactCall::Guide))
}

fn bind_comments(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(artifacts(ArtifactCall::Comments {
        project: project_of(params, ctx),
        canvas: canvas_of(params)?,
        board: board_filter(params)?,
        resolved: params
            .get("resolved")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }))
}

fn bind_history(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(artifacts(ArtifactCall::History {
        project: project_of(params, ctx),
        canvas: canvas_of(params)?,
        board: board_filter(params)?,
        before: u64_of(params, "cursor"),
        limit: HISTORY_LIMIT,
    }))
}

fn bind_render(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(artifacts(ArtifactCall::Render {
        project: project_of(params, ctx),
        canvas: canvas_of(params)?,
        board: board_of(params)?,
    }))
}

fn bind_create(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let title = str_of(input, "title").unwrap_or_default().trim();
    if title.is_empty() {
        return Err(bad(
            ARTIFACT_CREATE,
            "`title` is empty",
            Some(r#"{"title": "Landing page"}"#),
        ));
    }
    Ok(artifacts(ArtifactCall::Create {
        project: project_of(input, ctx),
        title: title.to_owned(),
        kind: ArtifactKind::Design,
        board: str_of(input, "board")
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
        width: input
            .get("width")
            .and_then(Value::as_i64)
            .and_then(|n| u16::try_from(n).ok()),
    }))
}

fn rev_of(input: &Value, id: &str) -> Result<u64, SurfaceError> {
    u64_of(input, "rev").ok_or_else(|| {
        bad(
            id,
            "`rev` is the board rev from artifact.tree",
            Some(r#"{"canvas": "landing", "board": "desktop", "rev": 7, "node": "n4", "text": "New headline"}"#),
        )
    })
}

fn bind_patch(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let has_move = input.get("move").is_some();
    let edit = BoardEdit {
        node: str_of(input, "node").map(str::to_owned),
        text: str_of(input, "text").map(str::to_owned),
        run: u64_of(input, "run").and_then(|run| u16::try_from(run).ok()),
        styles: list_of(input, "styles"),
        attrs: list_of(input, "attrs"),
        remove: list_of(input, "remove"),
        r#move: list_of(input, "move"),
        to: str_of(input, "to").map(str::to_owned),
        place: input
            .get("place")
            .is_some()
            .then(|| place_of(input, Place::After)),
        old: str_of(input, "old").map(str::to_owned),
        new: str_of(input, "new").map(str::to_owned),
    };
    if edit == BoardEdit::default() || (has_move && edit.r#move.is_empty()) {
        return Err(bad(
            ARTIFACT_PATCH,
            "nothing to change: send node with text, styles or attrs; remove; move with to; or old with new",
            Some(
                r#"{"canvas": "landing", "board": "desktop", "rev": 7, "node": "n4", "text": "New headline"}"#,
            ),
        ));
    }
    for (field, list) in [
        ("move", &edit.r#move),
        ("remove", &edit.remove),
        ("styles", &edit.styles),
        ("attrs", &edit.attrs),
    ] {
        if list.len() > EDIT_LIST_MAX {
            return Err(bad(
                ARTIFACT_PATCH,
                format!(
                    "`{field}` has {} entries; send at most {EDIT_LIST_MAX} per patch",
                    list.len()
                ),
                None,
            ));
        }
    }
    Ok(artifacts(ArtifactCall::Patch {
        project: project_of(input, ctx),
        canvas: canvas_of(input)?,
        board: board_of(input)?,
        rev: rev_of(input, ARTIFACT_PATCH)?,
        edit: Box::new(edit),
    }))
}

fn bind_insert(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let blocks = list_of(input, "blocks");
    if blocks.is_empty() {
        return Err(bad(
            ARTIFACT_BLOCKS_INSERT,
            "`blocks` is empty; name at least one block kind (artifact.guide lists them)",
            Some(
                r#"{"canvas": "landing", "board": "desktop", "rev": 7, "at": "n1", "blocks": ["hero"]}"#,
            ),
        ));
    }
    Ok(artifacts(ArtifactCall::InsertBlocks {
        project: project_of(input, ctx),
        canvas: canvas_of(input)?,
        board: board_of(input)?,
        rev: rev_of(input, ARTIFACT_BLOCKS_INSERT)?,
        at: str_of(input, "at").unwrap_or_default().to_owned(),
        place: place_of(input, Place::Last),
        blocks,
        texts: list_of(input, "texts"),
    }))
}

fn bind_board_add(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let width = input
        .get("width")
        .and_then(Value::as_i64)
        .and_then(|n| u16::try_from(n).ok())
        .unwrap_or(BOARD_WIDTH_DEFAULT);
    Ok(artifacts(ArtifactCall::BoardAdd {
        project: project_of(input, ctx),
        canvas: canvas_of(input)?,
        title: str_of(input, "title").unwrap_or_default().trim().to_owned(),
        width,
        after: str_of(input, "after")
            .map(|raw| board_id(raw, "after"))
            .transpose()?,
    }))
}

fn bind_board_remove(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(artifacts(ArtifactCall::BoardRemove {
        project: project_of(input, ctx),
        canvas: canvas_of(input)?,
        board: board_of(input)?,
    }))
}

fn bind_comment_add(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(artifacts(ArtifactCall::CommentAdd {
        project: project_of(input, ctx),
        canvas: canvas_of(input)?,
        board: board_of(input)?,
        node: str_of(input, "node").map(str::to_owned),
        text: str_of(input, "text").unwrap_or_default().to_owned(),
    }))
}

fn bind_comment_resolve(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let comment = input
        .get("comment")
        .and_then(Value::as_i64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or_default();
    Ok(artifacts(ArtifactCall::CommentResolve {
        project: project_of(input, ctx),
        canvas: canvas_of(input)?,
        comment,
        resolved: input
            .get("resolved")
            .and_then(Value::as_bool)
            .unwrap_or(true),
    }))
}

fn bind_export(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let format = match str_of(input, "format") {
        Some("png") => ExportFormat::Png,
        Some("pdf") => ExportFormat::Pdf,
        Some(_) | None => ExportFormat::Html,
    };
    Ok(artifacts(ArtifactCall::Export {
        project: project_of(input, ctx),
        canvas: canvas_of(input)?,
        board: board_of(input)?,
        format,
    }))
}

fn bind_handoff(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(artifacts(ArtifactCall::Handoff {
        project: project_of(input, ctx),
        canvas: canvas_of(input)?,
        board: board_of(input)?,
        start: input.get("start").and_then(Value::as_bool).unwrap_or(false),
    }))
}

fn bind_undo(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(artifacts(ArtifactCall::Undo {
        project: project_of(input, ctx),
        canvas: canvas_of(input)?,
        edit: u64_of(input, "edit").unwrap_or_default(),
    }))
}

pub const BOARD_WIDTH_DEFAULT: u16 = 1440;

fn who(by: &EditBy) -> String {
    match by {
        EditBy::You => "you, by hand".to_owned(),
        EditBy::Session(id) => format!("session #{}", id.0),
        EditBy::File => "a file edit".to_owned(),
        EditBy::Forge => "Forge".to_owned(),
    }
}

fn by_word(by: &EditBy) -> String {
    match by {
        EditBy::You => "you".to_owned(),
        EditBy::Session(id) => format!("session #{}", id.0),
        EditBy::File => "file".to_owned(),
        EditBy::Forge => "Forge".to_owned(),
    }
}

fn tokens_word(tokens: u32) -> String {
    match tokens {
        0 => "no tokens".to_owned(),
        n => format!("{} tokens", super::catalogue::tokens(u64::from(n))),
    }
}

pub fn undo_call(canvas: &CanvasId, edit: u64) -> String {
    format!(
        "forge_do(\"{ARTIFACT_UNDO}\", {})",
        json!({"canvas": canvas.as_str(), "edit": edit})
    )
}

pub fn patch_answer(patched: &Patched) -> String {
    let mut text = format!(
        "patched {} · rev {} (was {}) · {} · {}",
        patched.board,
        patched.rev,
        patched.was,
        patched.what,
        tokens_word(patched.tokens)
    );
    if !patched.new_nodes.is_empty() {
        let shown: Vec<&str> = patched
            .new_nodes
            .iter()
            .take(NEW_NODES_SHOWN)
            .map(String::as_str)
            .collect();
        text.push_str(&format!(" · new {}", shown.join(" ")));
        if patched.new_nodes.len() > NEW_NODES_SHOWN {
            text.push_str(&format!(" +{}", patched.new_nodes.len() - NEW_NODES_SHOWN));
        }
    }
    text
}

pub fn act_input(call: &ArtifactCall) -> Option<Value> {
    let mut input = match call {
        ArtifactCall::Patch {
            canvas,
            board,
            rev,
            edit,
            ..
        } => {
            let mut input = serde_json::to_value(edit.as_ref()).ok()?;
            let map = input.as_object_mut()?;
            map.insert("canvas".into(), json!(canvas));
            map.insert("board".into(), json!(board));
            map.insert("rev".into(), json!(rev));
            input
        }
        ArtifactCall::InsertBlocks {
            canvas,
            board,
            rev,
            at,
            place,
            blocks,
            texts,
            ..
        } => json!({
            "canvas": canvas, "board": board, "rev": rev, "at": at,
            "place": place, "blocks": blocks, "texts": texts,
        }),
        ArtifactCall::Undo { canvas, edit, .. } => json!({"canvas": canvas, "edit": edit}),
        _ => return None,
    };
    if let Some(map) = input.as_object_mut() {
        map.retain(|_, value| !value.is_null());
    }
    Some(input)
}

pub fn price(call: &ArtifactCall, canvas: &CanvasId, patched: &mut Patched) {
    let input_bytes = act_input(call).map_or(0, |input| input.to_string().len());
    patched.tokens = 0;
    for _ in 0..2 {
        let bytes =
            input_bytes + patch_answer(patched).len() + undo_call(canvas, patched.edit).len();
        patched.tokens = u32::try_from(bytes.div_ceil(4)).unwrap_or(u32::MAX);
    }
}

fn input_text(input: &Value, name: &str) -> String {
    str_of(input, name).unwrap_or_default().to_owned()
}

fn first_positional(input: &Value) -> Option<String> {
    let is_positional = |id: &str| {
        id.strip_prefix('p')
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    };
    ["node", "to", "at"]
        .iter()
        .filter_map(|name| str_of(input, name).map(str::to_owned))
        .chain(list_of(input, "move"))
        .chain(list_of(input, "remove"))
        .find(|id| is_positional(id))
}

fn tree_next(input: &Value) -> String {
    let mut params = serde_json::Map::new();
    for name in ["canvas", "board", "node"] {
        if let Some(value) = str_of(input, name)
            && !(name == "node" && first_positional(input).is_some())
        {
            params.insert(name.to_owned(), json!(value));
        }
    }
    format!("forge_read(\"{ARTIFACT_TREE}\", {})", Value::Object(params))
}

fn html_export(input: &Value) -> String {
    format!(
        "forge_do(\"{ARTIFACT_EXPORT}\", {})",
        json!({"canvas": input_text(input, "canvas"), "board": input_text(input, "board"), "format": "html"})
    )
}

fn refused(
    id: &str,
    refusal: ArtifactRefusal,
    input: &Value,
    ctx: &RenderCtx,
    example: &str,
) -> SurfaceError {
    let board = input_text(input, "board");
    let error = |code, message: String, next: Option<String>| SurfaceError {
        code,
        message,
        valid: Vec::new(),
        example: None,
        next,
    };
    match refusal {
        ArtifactRefusal::Stale { current, by, at_ms } if id == ARTIFACT_UNDO => error(
            SurfaceErrorCode::Stale,
            format!(
                "the board changed after edit {} (now rev {current}, by {}, {} ago); undo only the latest edit",
                u64_of(input, "edit").unwrap_or_default(),
                who(&by),
                age(ctx.now_ms, at_ms)
            ),
            Some(format!(
                "forge_read(\"{ARTIFACT_HISTORY}\", {})",
                json!({"canvas": input_text(input, "canvas")})
            )),
        ),
        ArtifactRefusal::Stale { current, by, at_ms } => {
            let sent = u64_of(input, "rev").unwrap_or_default();
            let message = match first_positional(input) {
                Some(positional) => format!(
                    "positional id {positional} belongs to rev {sent}; board {board} is at rev {current} (changed by {}, {} ago)",
                    who(&by),
                    age(ctx.now_ms, at_ms)
                ),
                None => format!(
                    "board {board} is at rev {current}, you sent {sent} (changed by {}, {} ago)",
                    who(&by),
                    age(ctx.now_ms, at_ms)
                ),
            };
            error(
                SurfaceErrorCode::Stale,
                message,
                Some(format!(
                    "{}, then send it again with rev {current}",
                    tree_next(input)
                )),
            )
        }
        ArtifactRefusal::NotFound { what, valid } => {
            let next = if what.starts_with("canvas") || what.starts_with("board") {
                format!("forge_read(\"{ARTIFACTS}\") lists canvases and boards")
            } else if what.starts_with("edit") {
                format!(
                    "forge_read(\"{ARTIFACT_HISTORY}\", {})",
                    json!({"canvas": input_text(input, "canvas")})
                )
            } else if what.starts_with("comment") {
                format!(
                    "forge_read(\"{ARTIFACT_COMMENTS}\", {})",
                    json!({"canvas": input_text(input, "canvas"), "resolved": true})
                )
            } else {
                let mut params = serde_json::Map::new();
                params.insert("canvas".into(), json!(input_text(input, "canvas")));
                if !board.is_empty() {
                    params.insert("board".into(), json!(board));
                }
                params.insert("depth".into(), json!(8));
                format!("forge_read(\"{ARTIFACT_TREE}\", {})", Value::Object(params))
            };
            SurfaceError {
                code: SurfaceErrorCode::NotFound,
                message: format!("no {what}"),
                valid,
                example: None,
                next: Some(next),
            }
        }
        ArtifactRefusal::BadHtml { line, why } => error(
            SurfaceErrorCode::BadInput,
            format!("board {board} is not valid HTML at line {line}: {why}"),
            Some(format!(
                "fix it with {ARTIFACT_PATCH} old/new, or tell the user"
            )),
        ),
        ArtifactRefusal::Unsafe { what } => error(
            SurfaceErrorCode::BadInput,
            format!("{what} is not allowed in a board"),
            Some(format!(
                "use markup and inline styles only, with local assets (see {ARTIFACT_GUIDE})"
            )),
        ),
        ArtifactRefusal::TooLarge { what, max } => {
            let limit = if max >= 1024 && max % 1024 == 0 {
                kib(max)
            } else {
                max.to_string()
            };
            error(
                SurfaceErrorCode::BadInput,
                format!("{what} (max {limit})"),
                Some("split the work into more boards".to_owned()),
            )
        }
        ArtifactRefusal::NoWindow => error(
            SurfaceErrorCode::NoWindow,
            "open the canvas in Forge (Artifacts) to export PNG or PDF; HTML export works now"
                .to_owned(),
            Some(html_export(input)),
        ),
        ArtifactRefusal::Unavailable { reason } => error(
            SurfaceErrorCode::Unavailable,
            reason,
            matches!(id, ARTIFACT_EXPORT | ARTIFACT_RENDER).then(|| html_export(input)),
        ),
        ArtifactRefusal::Invalid { field, why } => SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: format!("`{field}`: {why}"),
            valid: Vec::new(),
            example: Some(format!("forge_do(\"{id}\", {example})")),
            next: None,
        },
    }
}

fn reply_of(id: &str, reply: Reply) -> Result<ArtifactReply, SurfaceError> {
    match reply {
        Reply::Artifacts { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

fn act_refusal(id: &str, refusal: ArtifactRefusal, input: &Value, ctx: &RenderCtx) -> SurfaceError {
    let example = catalogue()
        .action(id)
        .map(|spec| spec.example)
        .unwrap_or("{}");
    refused(id, refusal, input, ctx, example)
}

fn read_outcome(text: String, data: Value, params: &Value, ctx: &RenderCtx) -> ReadOutcome {
    let (mut text, more) = cap(text);
    if ReadFormat::of(params) == ReadFormat::Json {
        text = data.to_string();
    }
    ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more,
    }
}

fn cap(text: String) -> (String, Option<String>) {
    if text.len() <= TEXT_CAP_BYTES {
        return (text, None);
    }
    let mut out = String::new();
    for line in text.lines() {
        if out.len() + line.len() + 1 > TEXT_CAP_BYTES - MORE_LINE_BYTES {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    let more = "narrow it with board, node, depth or find".to_owned();
    out.push_str("\n… more: ");
    out.push_str(&more);
    (out, Some(more))
}

fn canvas_line(row: &CanvasRow) -> String {
    let boards: Vec<String> = row
        .boards
        .iter()
        .map(|b| format!("{} r{}", b.id, b.rev))
        .collect();
    let count = row.boards.len();
    format!(
        "{} \"{}\" · {} · {count} board{} ({}) · {} open comment{}",
        row.id,
        cut(&row.title, 60),
        snake(&row.kind),
        if count == 1 { "" } else { "s" },
        boards.join(", "),
        row.open_comments,
        if row.open_comments == 1 { "" } else { "s" },
    )
}

fn render_list(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let rows = match reply_of(ARTIFACTS, reply)? {
        ArtifactReply::Canvases(rows) => rows,
        ArtifactReply::Refused(refusal) => {
            return Err(refused(ARTIFACTS, refusal, params, ctx, "{}"));
        }
        _ => return Err(unexpected_reply(ARTIFACTS)),
    };
    let text = if rows.is_empty() {
        format!(
            "no canvases yet; create one: forge_do(\"{ARTIFACT_CREATE}\", {{\"title\": \"Landing page\"}})"
        )
    } else {
        rows.iter().map(canvas_line).collect::<Vec<_>>().join("\n")
    };
    let data = json!({ "canvases": rows });
    Ok(read_outcome(text, data, params, ctx))
}

fn node_text(line: &NodeLine) -> String {
    let mut text = format!("{} {}", line.id, line.tag);
    if let Some(class) = &line.class {
        text.push('.');
        text.push_str(&class.split_whitespace().collect::<Vec<_>>().join("."));
    }
    if let Some(inner) = &line.text {
        text.push_str(&format!(" \"{inner}\""));
    }
    if !line.styles.is_empty() {
        text.push(' ');
        text.push_str(&line.styles.join(" "));
    }
    if line.children > 0 {
        text.push_str(&format!(" [{}]", line.children));
    }
    text
}

pub fn tree_text(view: &TreeView, params: &Value) -> String {
    let find = str_of(params, "find");
    let node = str_of(params, "node");
    let mut head = format!("canvas {}", view.canvas);
    if let Some(node) = node {
        head.push_str(&format!(" · node {node}"));
    }
    if let Some(find) = find {
        head.push_str(&format!(" · find \"{find}\""));
    }
    let mut lines = vec![head];
    for board in &view.boards {
        lines.push(format!(
            "board {} \"{}\" {} · rev {}",
            board.board, board.title, board.width, board.rev
        ));
        let base = board.nodes.iter().map(|n| n.depth).min().unwrap_or(0);
        for node in &board.nodes {
            let indent = if find.is_some() {
                1
            } else {
                1 + usize::from(node.depth - base)
            };
            lines.push(format!("{}{}", "  ".repeat(indent), node_text(node)));
        }
        if board.nodes.is_empty() {
            lines.push("  (no matching nodes)".to_owned());
        }
        if board.more {
            lines.push("  … more nodes: narrow with node, depth or find".to_owned());
        }
    }
    lines.join("\n")
}

fn render_tree(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let view = match reply_of(ARTIFACT_TREE, reply)? {
        ArtifactReply::Tree(view) => view,
        ArtifactReply::Refused(refusal) => {
            return Err(refused(ARTIFACT_TREE, refusal, params, ctx, "{}"));
        }
        _ => return Err(unexpected_reply(ARTIFACT_TREE)),
    };
    let text = tree_text(&view, params);
    let data = serde_json::to_value(&view).unwrap_or(Value::Null);
    Ok(read_outcome(text, data, params, ctx))
}

fn render_guide(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let guide = match reply_of(ARTIFACT_GUIDE, reply)? {
        ArtifactReply::Guide(guide) => guide,
        ArtifactReply::Refused(refusal) => {
            return Err(refused(ARTIFACT_GUIDE, refusal, params, ctx, "{}"));
        }
        _ => return Err(unexpected_reply(ARTIFACT_GUIDE)),
    };
    let data = json!({ "guide": guide });
    Ok(read_outcome(guide, data, params, ctx))
}

fn comment_line(row: &CommentRow, now_ms: UnixMs) -> String {
    let node = row
        .node
        .as_deref()
        .map(|node| format!(" {node}"))
        .unwrap_or_default();
    format!(
        "#{} {}{node} · {} · {} ago{} · {}",
        row.id,
        row.board,
        by_word(&row.by),
        age(now_ms, row.at_ms),
        if row.resolved { " · resolved" } else { "" },
        cut(&row.text, 200)
    )
}

fn render_comments(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let rows = match reply_of(ARTIFACT_COMMENTS, reply)? {
        ArtifactReply::Comments(rows) => rows,
        ArtifactReply::Refused(refusal) => {
            return Err(refused(ARTIFACT_COMMENTS, refusal, params, ctx, "{}"));
        }
        _ => return Err(unexpected_reply(ARTIFACT_COMMENTS)),
    };
    let text = if rows.is_empty() {
        "no open comments".to_owned()
    } else {
        rows.iter()
            .map(|row| comment_line(row, ctx.now_ms))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let data = json!({ "comments": rows });
    Ok(read_outcome(text, data, params, ctx))
}

fn history_line(row: &EditRow, now_ms: UnixMs) -> String {
    format!(
        "edit {} · {} r{} · {} · {} · {} · {} ago{}",
        row.edit,
        row.board,
        row.rev,
        by_word(&row.by),
        row.what,
        tokens_word(row.tokens),
        age(now_ms, row.at_ms),
        if row.undo { "" } else { " · no undo" }
    )
}

fn render_history(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let rows = match reply_of(ARTIFACT_HISTORY, reply)? {
        ArtifactReply::History(rows) => rows,
        ArtifactReply::Refused(refusal) => {
            return Err(refused(ARTIFACT_HISTORY, refusal, params, ctx, "{}"));
        }
        _ => return Err(unexpected_reply(ARTIFACT_HISTORY)),
    };
    let mut text = if rows.is_empty() {
        "no edits yet".to_owned()
    } else {
        rows.iter()
            .map(|row| history_line(row, ctx.now_ms))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let more = (rows.len() >= usize::from(HISTORY_LIMIT))
        .then(|| rows.last().map(|row| row.edit))
        .flatten()
        .map(|last| {
            let mut next = serde_json::Map::new();
            next.insert("canvas".into(), json!(input_text(params, "canvas")));
            if let Some(board) = str_of(params, "board") {
                next.insert("board".into(), json!(board));
            }
            next.insert("cursor".into(), json!(last));
            format!(
                "forge_read(\"{ARTIFACT_HISTORY}\", {})",
                Value::Object(next)
            )
        });
    if let Some(more) = &more {
        text.push_str("\n… more: ");
        text.push_str(more);
    }
    let data = json!({ "edits": rows });
    let mut out = read_outcome(text, data, params, ctx);
    out.more = out.more.or(more);
    Ok(out)
}

fn render_rendered(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    match reply_of(ARTIFACT_RENDER, reply)? {
        ArtifactReply::Rendered {
            path,
            width,
            height,
        } => {
            let text = format!(
                "rendered {} · {width}×{height} · {}",
                input_text(params, "board"),
                path.display()
            );
            let data = json!({"path": path, "width": width, "height": height});
            Ok(read_outcome(text, data, params, ctx))
        }
        ArtifactReply::Refused(refusal) => {
            Err(refused(ARTIFACT_RENDER, refusal, params, ctx, "{}"))
        }
        _ => Err(unexpected_reply(ARTIFACT_RENDER)),
    }
}

fn first_steps(row: &CanvasRow) -> String {
    row.boards.first().map_or_else(String::new, |board| {
        format!(
            "\nboard {} is one empty main (n1) with no page margin; fill it at rev {} with artifact.blocks.insert {{at: \"n1\"}}, or your own markup with artifact.patch {{old: \"</main>\", new: \"…</main>\"}}",
            board.id, board.rev
        )
    })
}

fn render_created(
    reply: Reply,
    input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(ARTIFACT_CREATE, reply)? {
        ArtifactReply::Created(row) => Ok(ActOutcome {
            text: format!("created canvas {}{}", canvas_line(&row), first_steps(&row)),
            data: json!({"canvas": row.id, "boards": row.boards}),
            undo: None,
        }),
        ArtifactReply::Refused(refusal) => Err(act_refusal(ARTIFACT_CREATE, refusal, input, ctx)),
        _ => Err(unexpected_reply(ARTIFACT_CREATE)),
    }
}

fn patched_outcome(patched: &Patched, canvas: &CanvasId, prefix: &str) -> ActOutcome {
    ActOutcome {
        text: format!("{prefix}{}", patch_answer(patched)),
        data: json!({
            "board": patched.board,
            "rev": patched.rev,
            "was": patched.was,
            "what": patched.what,
            "new_nodes": patched.new_nodes,
            "tokens": patched.tokens,
            "edit": patched.edit,
        }),
        undo: Some(undo_call(canvas, patched.edit)),
    }
}

fn input_canvas(input: &Value, id: &str) -> Result<CanvasId, SurfaceError> {
    canvas_of(input).map_err(|_| unexpected_reply(id))
}

fn render_patched(
    reply: Reply,
    input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let id = if input.get("blocks").is_some() {
        ARTIFACT_BLOCKS_INSERT
    } else {
        ARTIFACT_PATCH
    };
    match reply_of(id, reply)? {
        ArtifactReply::Patched(patched) => {
            Ok(patched_outcome(&patched, &input_canvas(input, id)?, ""))
        }
        ArtifactReply::Refused(refusal) => Err(act_refusal(id, refusal, input, ctx)),
        _ => Err(unexpected_reply(id)),
    }
}

fn render_undone(reply: Reply, input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match reply_of(ARTIFACT_UNDO, reply)? {
        ArtifactReply::Undone(patched) => Ok(patched_outcome(
            &patched,
            &input_canvas(input, ARTIFACT_UNDO)?,
            &format!("undid edit {}: ", u64_of(input, "edit").unwrap_or_default()),
        )),
        ArtifactReply::Refused(refusal) => Err(act_refusal(ARTIFACT_UNDO, refusal, input, ctx)),
        _ => Err(unexpected_reply(ARTIFACT_UNDO)),
    }
}

fn render_board_added(
    reply: Reply,
    input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(ARTIFACT_BOARD_ADD, reply)? {
        ArtifactReply::BoardAdded { board, rev } => {
            let canvas = input_text(input, "canvas");
            Ok(ActOutcome {
                text: format!("added board {board} to {canvas} · rev {rev}"),
                data: json!({"board": board, "rev": rev}),
                undo: Some(format!(
                    "forge_do(\"{ARTIFACT_BOARD_REMOVE}\", {})",
                    json!({"canvas": canvas, "board": board})
                )),
            })
        }
        ArtifactReply::Refused(refusal) => {
            Err(act_refusal(ARTIFACT_BOARD_ADD, refusal, input, ctx))
        }
        _ => Err(unexpected_reply(ARTIFACT_BOARD_ADD)),
    }
}

fn render_board_removed(
    reply: Reply,
    input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(ARTIFACT_BOARD_REMOVE, reply)? {
        ArtifactReply::Removed { board, edit } => Ok(ActOutcome {
            text: format!("moved board {board} to the canvas trash folder · edit {edit}"),
            data: json!({"board": board, "edit": edit}),
            undo: Some(undo_call(
                &input_canvas(input, ARTIFACT_BOARD_REMOVE)?,
                edit,
            )),
        }),
        ArtifactReply::Refused(refusal) => {
            Err(act_refusal(ARTIFACT_BOARD_REMOVE, refusal, input, ctx))
        }
        _ => Err(unexpected_reply(ARTIFACT_BOARD_REMOVE)),
    }
}

fn render_commented(
    reply: Reply,
    input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let id = if input.get("comment").is_some() {
        ARTIFACT_COMMENT_RESOLVE
    } else {
        ARTIFACT_COMMENT_ADD
    };
    match reply_of(id, reply)? {
        ArtifactReply::Commented(row) => {
            let canvas = input_text(input, "canvas");
            let (text, resolved) = if id == ARTIFACT_COMMENT_ADD {
                let node = row
                    .node
                    .as_deref()
                    .map(|node| format!(" {node}"))
                    .unwrap_or_default();
                (format!("comment #{} on {}{node}", row.id, row.board), true)
            } else {
                let word = if row.resolved {
                    "resolved"
                } else {
                    "open again"
                };
                (format!("comment #{} {word}", row.id), !row.resolved)
            };
            Ok(ActOutcome {
                text,
                data: json!({"comment": row}),
                undo: Some(format!(
                    "forge_do(\"{ARTIFACT_COMMENT_RESOLVE}\", {})",
                    json!({"canvas": canvas, "comment": row.id, "resolved": resolved})
                )),
            })
        }
        ArtifactReply::Refused(refusal) => Err(act_refusal(id, refusal, input, ctx)),
        _ => Err(unexpected_reply(id)),
    }
}

fn render_exported(
    reply: Reply,
    input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(ARTIFACT_EXPORT, reply)? {
        ArtifactReply::Exported {
            path,
            bytes,
            stripped,
        } => {
            let mut text = format!(
                "exported {} as {} · {} · {}",
                input_text(input, "board"),
                input_text(input, "format"),
                kib(bytes),
                path.display()
            );
            if stripped > 0 {
                text.push_str(&format!(" · {stripped} unsafe part(s) stripped"));
            }
            Ok(ActOutcome {
                text,
                data: json!({"path": path, "bytes": bytes, "stripped": stripped}),
                undo: None,
            })
        }
        ArtifactReply::Refused(refusal) => Err(act_refusal(ARTIFACT_EXPORT, refusal, input, ctx)),
        _ => Err(unexpected_reply(ARTIFACT_EXPORT)),
    }
}

fn render_handed_off(
    reply: Reply,
    input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(ARTIFACT_HANDOFF, reply)? {
        ArtifactReply::HandedOff { card, path } => Ok(ActOutcome {
            text: format!(
                "handed {} to the IDE: Planner card #{} · {path}",
                input_text(input, "board"),
                card.0
            ),
            data: json!({"card": card.0, "path": path}),
            undo: None,
        }),
        ArtifactReply::Refused(refusal) => Err(act_refusal(ARTIFACT_HANDOFF, refusal, input, ctx)),
        _ => Err(unexpected_reply(ARTIFACT_HANDOFF)),
    }
}

fn payload_text(event: &Event, name: &str) -> Option<String> {
    event
        .payload
        .get(name)
        .and_then(Value::as_str)
        .map(|text| cut(text, 120))
}

fn render_changed(event: &Event) -> Option<String> {
    let canvas = payload_text(event, "canvas")?;
    let board = payload_text(event, "board")?;
    let rev = event.payload.get("rev").and_then(Value::as_u64)?;
    let by = payload_text(event, "by").unwrap_or_default();
    let what = payload_text(event, "what").unwrap_or_default();
    let tokens = event
        .payload
        .get("tokens")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or_default();
    Some(format!(
        "{canvas}/{board} rev {rev} by {by} · {what} · {}",
        tokens_word(tokens)
    ))
}

fn render_comment_added(event: &Event) -> Option<String> {
    let canvas = payload_text(event, "canvas")?;
    let board = payload_text(event, "board")?;
    let comment = event.payload.get("comment").and_then(Value::as_u64)?;
    let by = payload_text(event, "by").unwrap_or_default();
    Some(format!("comment #{comment} on {canvas}/{board} by {by}"))
}

fn render_export_finished(event: &Event) -> Option<String> {
    let canvas = payload_text(event, "canvas")?;
    let board = payload_text(event, "board")?;
    let format = payload_text(event, "format")?;
    let bytes = event.payload.get("bytes").and_then(Value::as_u64)?;
    Some(format!(
        "exported {canvas}/{board} as {format} · {}",
        kib(bytes)
    ))
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &ArtifactCall) -> Exposure {
    match call {
        ArtifactCall::List { .. } => EXPOSE_LIST,
        ArtifactCall::Tree { .. } => EXPOSE_TREE,
        ArtifactCall::Guide => EXPOSE_GUIDE,
        ArtifactCall::Comments { .. } => EXPOSE_COMMENTS,
        ArtifactCall::History { .. } => EXPOSE_HISTORY,
        ArtifactCall::Render { .. } => EXPOSE_RENDER,
        ArtifactCall::Create { .. } => EXPOSE_CREATE,
        ArtifactCall::Patch { .. } => EXPOSE_PATCH,
        ArtifactCall::InsertBlocks { .. } => EXPOSE_BLOCKS_INSERT,
        ArtifactCall::BoardAdd { .. } => EXPOSE_BOARD_ADD,
        ArtifactCall::BoardRemove { .. } => EXPOSE_BOARD_REMOVE,
        ArtifactCall::CommentAdd { .. } => EXPOSE_COMMENT_ADD,
        ArtifactCall::CommentResolve { .. } => EXPOSE_COMMENT_RESOLVE,
        ArtifactCall::Export { .. } => EXPOSE_EXPORT,
        ArtifactCall::Handoff { .. } => EXPOSE_HANDOFF,
        ArtifactCall::Undo { .. } => EXPOSE_UNDO,
    }
}
