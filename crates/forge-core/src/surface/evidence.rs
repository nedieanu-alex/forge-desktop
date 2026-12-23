use std::path::PathBuf;

use serde_json::{Value, json};

use super::catalogue::{
    ReadFormat, age, catalogue, cut, input_project, int_param, kib, list_of, str_of,
    unexpected_reply,
};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::plugins::redact_secrets;
use super::schema::{Prop, Schema, Ty};
use super::sessions::{PROJECT, TEXT_CAP_BYTES};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::browser::{DevicePreset, HttpUrl};
use crate::ipc::{Reply, Request};
use crate::ipc_evidence::{
    CITES_MAX, CapturePart, EvidenceBy, EvidenceCall, EvidenceRefusal, EvidenceReply, FindingId,
    FindingKind, FindingRow, FindingStatus, InstallTool, InvestigationId, InvestigationRow,
    InvestigationView, ItemRef, NAME_MAX, NOTE_MAX, REASON_MAX, ReadinessView, Ready, ReadyTool,
    RunKind, RunRow, StyleSummary, TITLE_MAX, TargetKind, WHAT_MAX,
};
use crate::{Event, ProjectId, SessionId, UnixMs};

pub const FEATURE: &str = "evidence";

pub const EVIDENCE_INVESTIGATIONS: &str = "evidence.investigations";
pub const EVIDENCE_INVESTIGATION: &str = "evidence.investigation";
pub const EVIDENCE_CAPTURE: &str = "evidence.capture";
pub const EVIDENCE_FINDINGS: &str = "evidence.findings";
pub const EVIDENCE_READINESS: &str = "evidence.readiness";
pub const EVIDENCE_INVESTIGATION_CREATE: &str = "evidence.investigation.create";
pub const EVIDENCE_CAPTURE_RUN: &str = "evidence.capture.run";
pub const EVIDENCE_REA_RUN: &str = "evidence.rea.run";
pub const EVIDENCE_NOTE_ADD: &str = "evidence.note.add";
pub const EVIDENCE_FINDING_ADD: &str = "evidence.finding.add";
pub const EVIDENCE_FINDING_STATUS: &str = "evidence.finding.status";
pub const EVIDENCE_FINDING_EXPORT: &str = "evidence.finding.export";
pub const EVIDENCE_BRIEF_BUILD: &str = "evidence.brief.build";
pub const EVIDENCE_INVESTIGATION_DELETE: &str = "evidence.investigation.delete";
pub const EVIDENCE_REA_INSTALL: &str = "evidence.rea.install";
pub const EVIDENCE_CAPTURE_FINISHED: &str = "evidence.capture.finished";
pub const EVIDENCE_REA_FINISHED: &str = "evidence.rea.finished";
pub const EVIDENCE_FINDING_CHANGED: &str = "evidence.finding.changed";

pub const EXPOSE_LIST: Exposure = Exposure::Resource(EVIDENCE_INVESTIGATIONS);
pub const EXPOSE_SHOW: Exposure = Exposure::Resource(EVIDENCE_INVESTIGATION);
pub const EXPOSE_ITEM: Exposure = Exposure::Resource(EVIDENCE_CAPTURE);
pub const EXPOSE_FINDINGS: Exposure = Exposure::Resource(EVIDENCE_FINDINGS);
pub const EXPOSE_READINESS: Exposure = Exposure::Resource(EVIDENCE_READINESS);
pub const EXPOSE_CREATE: Exposure = Exposure::Action(EVIDENCE_INVESTIGATION_CREATE);
pub const EXPOSE_CAPTURE_RUN: Exposure = Exposure::Action(EVIDENCE_CAPTURE_RUN);
pub const EXPOSE_REA_RUN: Exposure = Exposure::Action(EVIDENCE_REA_RUN);
pub const EXPOSE_NOTE_ADD: Exposure = Exposure::Action(EVIDENCE_NOTE_ADD);
pub const EXPOSE_FINDING_ADD: Exposure = Exposure::Action(EVIDENCE_FINDING_ADD);
pub const EXPOSE_FINDING_STATUS: Exposure = Exposure::Action(EVIDENCE_FINDING_STATUS);
pub const EXPOSE_FINDING_EXPORT: Exposure = Exposure::Action(EVIDENCE_FINDING_EXPORT);
pub const EXPOSE_BRIEF_BUILD: Exposure = Exposure::Action(EVIDENCE_BRIEF_BUILD);
pub const EXPOSE_DELETE: Exposure = Exposure::Action(EVIDENCE_INVESTIGATION_DELETE);
pub const EXPOSE_INSTALL: Exposure = Exposure::Action(EVIDENCE_REA_INSTALL);

pub const LATER: &[&str] = &[];

const INSTALL_PERSON: &str = "Evidence › REA › Install";
pub const PAGE_BYTES: usize = 3_200;
const MORE_LINE_BYTES: usize = 200;
const TEXT_LINE_CHARS: usize = 120;
const NAME_SHOWN: usize = 60;
const TARGET_SHOWN: usize = 200;
const RUNS_SHOWN: usize = 8;

pub const UNTRUSTED_SOURCE: &str = "the inspected page or program";
pub use super::fence::{FENCE_QUOTE, fence_untrusted, untrusted_begin, untrusted_end};

const INVESTIGATION: Prop = Prop {
    name: "investigation",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: true,
    help: "investigation id, as `evidence.investigations` lists it",
};

const INVESTIGATION_FILTER: Prop = Prop {
    required: false,
    help: "only this investigation",
    ..INVESTIGATION
};

const ITEM: Prop = Prop {
    name: "item",
    ty: Ty::Str { max_len: 24 },
    required: true,
    help: "evidence id: c-N (capture) or r-N (REA result)",
};

const PART: Prop = Prop {
    name: "part",
    ty: Ty::Enum(&["summary", "a11y", "styles", "assets", "html", "result"]),
    required: false,
    help: "which part; default summary (a capture has no result, an REA result has no html)",
};

const CURSOR: Prop = Prop {
    name: "cursor",
    ty: Ty::Int {
        min: 0,
        max: u32::MAX as i64,
    },
    required: false,
    help: "byte offset from the last page's `more`",
};

const STATUS_FILTER: Prop = Prop {
    name: "status",
    ty: Ty::Enum(&["new", "planned", "built", "dismissed"]),
    required: false,
    help: "only findings in this status",
};

const FRESH: Prop = Prop {
    name: "fresh",
    ty: Ty::Bool,
    required: false,
    help: "look again instead of using the 60 s cache",
};

const TARGET: Prop = Prop {
    name: "target",
    ty: Ty::Str { max_len: 1024 },
    required: true,
    help: "an http(s) URL, or a file or folder inside the project",
};

const NAME: Prop = Prop {
    name: "name",
    ty: Ty::Str {
        max_len: NAME_MAX as u32,
    },
    required: false,
    help: "what people see; default from the target",
};

const URL: Prop = Prop {
    name: "url",
    ty: Ty::Str { max_len: 2048 },
    required: false,
    help: "capture this page instead of the target",
};

const DEVICE: Prop = Prop {
    name: "device",
    ty: Ty::Enum(&["desktop", "laptop", "tablet", "phone"]),
    required: false,
    help: "emulated device; default desktop",
};

const TOOL: Prop = Prop {
    name: "tool",
    ty: Ty::Str { max_len: 80 },
    required: true,
    help: "an REA tool name, as `evidence.readiness` lists",
};

const ARGS: Prop = Prop {
    name: "args",
    ty: Ty::StrList {
        max_items: 16,
        max_len: 200,
    },
    required: false,
    help: "key=value pairs for the tool; the target path is added for you",
};

const NOTE_TEXT: Prop = Prop {
    name: "text",
    ty: Ty::Str {
        max_len: NOTE_MAX as u32,
    },
    required: true,
    help: "the note",
};

const FINDING_KIND: Prop = Prop {
    name: "kind",
    ty: Ty::Enum(&["ui", "feature"]),
    required: true,
    help: "ui (how it looks) or feature (what it does)",
};

const TITLE: Prop = Prop {
    name: "title",
    ty: Ty::Str {
        max_len: TITLE_MAX as u32,
    },
    required: true,
    help: "a short title",
};

const WHAT: Prop = Prop {
    name: "what",
    ty: Ty::Str {
        max_len: WHAT_MAX as u32,
    },
    required: true,
    help: "what was found, in a sentence or two",
};

const CITES: Prop = Prop {
    name: "cites",
    ty: Ty::StrList {
        max_items: CITES_MAX as u32,
        max_len: 24,
    },
    required: false,
    help: "evidence ids this rests on: c-N, r-N or note-N from this investigation",
};

const FINDING: Prop = Prop {
    name: "finding",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: true,
    help: "finding id, as `evidence.findings` lists it",
};

const STATUS: Prop = Prop {
    name: "status",
    ty: Ty::Enum(&["new", "planned", "built", "dismissed"]),
    required: true,
    help: "the new status",
};

const REASON: Prop = Prop {
    name: "reason",
    ty: Ty::Str {
        max_len: REASON_MAX as u32,
    },
    required: false,
    help: "why; required to dismiss",
};

const FINDINGS: Prop = Prop {
    name: "findings",
    ty: Ty::IntList {
        max_items: 50,
        min: 1,
        max: i64::MAX,
    },
    required: true,
    help: "finding ids from this investigation",
};

const START: Prop = Prop {
    name: "start",
    ty: Ty::Bool,
    required: false,
    help: "start the card's agent at once; default false",
};

const INSTALL_TOOL: Prop = Prop {
    name: "tool",
    ty: Ty::Enum(&["rea", "node"]),
    required: true,
    help: "rea or node",
};

const DEST: Prop = Prop {
    name: "dest",
    ty: Ty::Str { max_len: 1024 },
    required: true,
    help: "the folder to install into",
};

const CONFIRMED: Prop = Prop {
    name: "c_confirmed",
    ty: Ty::Bool,
    required: false,
    help: "the person agrees to a folder on C:",
};

const WRITE_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NotFound,
];

const RUN_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Busy,
    SurfaceErrorCode::NoWindow,
    SurfaceErrorCode::Unavailable,
];

const CREATE_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
];

const DELETE_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::NeedsApproval,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Unavailable,
];

pub static RESOURCES: [ResourceSpec; 5] = [
    ResourceSpec {
        id: EVIDENCE_INVESTIGATIONS,
        feature: FEATURE,
        help: "this project's investigations: kind, state, counts",
        label: "Show investigations",
        scope: Scope::Project,
        params: Schema { props: &[PROJECT] },
        fields: &[
            "id", "name", "kind", "state", "captures", "results", "notes", "findings",
        ],
        bind: bind_list,
        render: render_list,
    },
    ResourceSpec {
        id: EVIDENCE_INVESTIGATION,
        feature: FEATURE,
        help: "one investigation: captures, results, notes, findings, runs",
        label: "Show an investigation",
        scope: Scope::Project,
        params: Schema {
            props: &[INVESTIGATION, PROJECT],
        },
        fields: &["row", "items", "notes", "findings", "runs", "measured"],
        bind: bind_show,
        render: render_show,
    },
    ResourceSpec {
        id: EVIDENCE_CAPTURE,
        feature: FEATURE,
        help: "one part of a capture or REA result, in pages of 3,200 bytes",
        label: "Read evidence",
        scope: Scope::Project,
        params: Schema {
            props: &[ITEM, PART, CURSOR, PROJECT],
        },
        fields: &["item", "part", "text", "more"],
        bind: bind_item,
        render: render_item,
    },
    ResourceSpec {
        id: EVIDENCE_FINDINGS,
        feature: FEATURE,
        help: "findings with their status and the evidence they cite",
        label: "Show findings",
        scope: Scope::Project,
        params: Schema {
            props: &[INVESTIGATION_FILTER, STATUS_FILTER, PROJECT],
        },
        fields: &["id", "investigation", "kind", "title", "status", "cites"],
        bind: bind_findings,
        render: render_findings,
    },
    ResourceSpec {
        id: EVIDENCE_READINESS,
        feature: FEATURE,
        help: "which tools REA needs are ready on this PC, and REA's tools",
        label: "Check evidence tools",
        scope: Scope::App,
        params: Schema { props: &[FRESH] },
        fields: &["rows", "rea_pin", "rea_tools", "checked_ms"],
        bind: bind_readiness,
        render: render_readiness,
    },
];

pub static ACTIONS: [ActionSpec; 10] = [
    ActionSpec {
        id: EVIDENCE_INVESTIGATION_CREATE,
        feature: FEATURE,
        help: "open an investigation on a URL, app, program or folder",
        label: "Open an investigation",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[TARGET, NAME, PROJECT],
        },
        output: "investigation, kind",
        example: r#"{"target": "https://example.com", "name": "Competitor landing page"}"#,
        errors: CREATE_ERRORS,
        undo: Undo::None,
        bind: bind_create,
        render: render_created,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: EVIDENCE_CAPTURE_RUN,
        feature: FEATURE,
        help: "capture a web page: HTML, accessibility tree, styles, assets, screenshot",
        label: "Capture a web target",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[INVESTIGATION, URL, DEVICE, PROJECT],
        },
        output: "run, session",
        example: r#"{"investigation": 3}"#,
        errors: RUN_ERRORS,
        undo: Undo::None,
        bind: bind_capture_run,
        render: render_capture_started,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: EVIDENCE_REA_RUN,
        feature: FEATURE,
        help: "run an REA tool on a program, app or folder target",
        label: "Analyse a program",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[INVESTIGATION, TOOL, ARGS, PROJECT],
        },
        output: "run, session",
        example: r#"{"investigation": 3, "tool": "inspect_artifact"}"#,
        errors: RUN_ERRORS,
        undo: Undo::None,
        bind: bind_rea_run,
        render: render_rea_started,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: EVIDENCE_NOTE_ADD,
        feature: FEATURE,
        help: "add a note to an investigation; findings can cite it",
        label: "Add a note",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[INVESTIGATION, NOTE_TEXT, PROJECT],
        },
        output: "note",
        example: r#"{"investigation": 3, "text": "Hero swaps images on scroll"}"#,
        errors: WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_note,
        render: render_noted,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: EVIDENCE_FINDING_ADD,
        feature: FEATURE,
        help: "file a finding that cites captures, results or notes",
        label: "File a finding",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[INVESTIGATION, FINDING_KIND, TITLE, WHAT, CITES, PROJECT],
        },
        output: "finding, status",
        example: r#"{"investigation": 3, "kind": "ui", "title": "Hero with split image", "what": "Two-column hero", "cites": ["c-12"]}"#,
        errors: WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_finding_add,
        render: render_filed,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: EVIDENCE_FINDING_STATUS,
        feature: FEATURE,
        help: "move a finding: new, planned, built or dismissed (with a reason)",
        label: "Change finding status",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[FINDING, STATUS, REASON, PROJECT],
        },
        output: "finding, from, to",
        example: r#"{"finding": 7, "status": "dismissed", "reason": "out of scope"}"#,
        errors: WRITE_ERRORS,
        undo: Undo::Token,
        bind: bind_status,
        render: render_moved,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: EVIDENCE_FINDING_EXPORT,
        feature: FEATURE,
        help: "write a finding to docs/findings as markdown, without capture content",
        label: "Export a finding",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[FINDING, PROJECT],
        },
        output: "path",
        example: r#"{"finding": 7}"#,
        errors: WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_export,
        render: render_exported,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: EVIDENCE_BRIEF_BUILD,
        feature: FEATURE,
        help: "turn selected findings into a Planner card with measured values",
        label: "Build a brief",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[INVESTIGATION, FINDINGS, START, PROJECT],
        },
        output: "card, chars",
        example: r#"{"investigation": 3, "findings": [7, 8]}"#,
        errors: WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_brief,
        render: render_brief,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: EVIDENCE_INVESTIGATION_DELETE,
        feature: FEATURE,
        help: "delete an investigation and every file it holds (asks the user)",
        label: "Delete investigation…",
        class: Class::Destructive,
        scope: Scope::Project,
        input: Schema {
            props: &[INVESTIGATION, PROJECT],
        },
        output: "deleted, files",
        example: r#"{"investigation": 3}"#,
        errors: DELETE_ERRORS,
        undo: Undo::None,
        bind: bind_delete,
        render: render_deleted,
        self_service: false,
        person: Some("Evidence › the investigation's menu › Delete investigation…"),
    },
    ActionSpec {
        id: EVIDENCE_REA_INSTALL,
        feature: FEATURE,
        help: "install REA or Node into a folder (people only)",
        label: "Install evidence tools",
        class: Class::Admin,
        scope: Scope::App,
        input: Schema {
            props: &[INSTALL_TOOL, DEST, CONFIRMED],
        },
        output: "tool, version, path",
        example: r#"{"tool": "rea", "dest": "D:/tools/rea"}"#,
        errors: &[SurfaceErrorCode::NotAllowed],
        undo: Undo::None,
        bind: bind_install,
        render: render_install,
        self_service: false,
        person: Some(INSTALL_PERSON),
    },
];

pub static EVENTS: [EventSpec; 3] = [
    EventSpec {
        topic: EVIDENCE_CAPTURE_FINISHED,
        feature: FEATURE,
        help: "a capture run ended: ids, state, part count; never page text",
        hub_kind: EVIDENCE_CAPTURE_FINISHED,
        render: render_capture_finished,
    },
    EventSpec {
        topic: EVIDENCE_REA_FINISHED,
        feature: FEATURE,
        help: "an REA run ended: ids, tool, state; never its output",
        hub_kind: EVIDENCE_REA_FINISHED,
        render: render_rea_finished,
    },
    EventSpec {
        topic: EVIDENCE_FINDING_CHANGED,
        feature: FEATURE,
        help: "a finding was filed or moved: ids and statuses; never its text",
        hub_kind: EVIDENCE_FINDING_CHANGED,
        render: render_finding_changed,
    },
];

pub fn delete_intent(input: &Value, _ctx: &BindCtx) -> super::approval::Intent {
    let investigation = int_param(input, "investigation").unwrap_or_default();
    super::approval::Intent {
        what: format!("Delete investigation {investigation}"),
        targets: vec![
            "its captures, REA results, notes, findings and the files under .forge/evidence"
                .to_owned(),
        ],
        undo: None,
    }
}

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

fn bool_of(input: &Value, name: &str) -> bool {
    input.get(name).and_then(Value::as_bool).unwrap_or(false)
}

fn investigation_of(input: &Value, id: &str) -> Result<InvestigationId, SurfaceError> {
    int_param(input, "investigation")
        .filter(|n| *n >= 1)
        .map(InvestigationId)
        .ok_or_else(|| {
            bad(
                id,
                "`investigation` is the id `evidence.investigations` lists",
                Some(r#"{"investigation": 3}"#),
            )
        })
}

fn finding_of(input: &Value, id: &str) -> Result<FindingId, SurfaceError> {
    int_param(input, "finding")
        .filter(|n| *n >= 1)
        .map(FindingId)
        .ok_or_else(|| {
            bad(
                id,
                "`finding` is the id `evidence.findings` lists",
                Some(r#"{"finding": 7}"#),
            )
        })
}

fn item_ref(raw: &str, id: &str, field: &str) -> Result<ItemRef, SurfaceError> {
    raw.trim().parse().map_err(|_| SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: format!(
            "`{field}`: `{}` is not an evidence id like c-12, r-13 or note-4",
            cut(raw, 40)
        ),
        valid: Vec::new(),
        example: None,
        next: Some(format!(
            "forge_read(\"{EVIDENCE_INVESTIGATIONS}\") then forge_read(\"{EVIDENCE_INVESTIGATION}\", {{\"investigation\": 3}}) lists the ids ({id})"
        )),
    })
}

fn evidence(call: EvidenceCall) -> Request {
    Request::Evidence { call }
}

fn bind_list(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(evidence(EvidenceCall::List {
        project: project_of(params, ctx),
    }))
}

fn bind_show(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(evidence(EvidenceCall::Show {
        project: project_of(params, ctx),
        investigation: investigation_of(params, EVIDENCE_INVESTIGATION)?,
    }))
}

fn bind_item(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let item = item_ref(
        str_of(params, "item").unwrap_or_default(),
        EVIDENCE_CAPTURE,
        "item",
    )?;
    let part = str_of(params, "part")
        .and_then(|part| part.parse().ok())
        .unwrap_or(CapturePart::Summary);
    let cursor = int_param(params, "cursor").and_then(|n| u32::try_from(n).ok());
    Ok(evidence(EvidenceCall::Item {
        project: project_of(params, ctx),
        item,
        part,
        cursor,
    }))
}

fn bind_findings(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(evidence(EvidenceCall::Findings {
        project: project_of(params, ctx),
        investigation: int_param(params, "investigation")
            .filter(|n| *n >= 1)
            .map(InvestigationId),
        status: str_of(params, "status").and_then(|status| status.parse().ok()),
    }))
}

fn bind_readiness(params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(evidence(EvidenceCall::Readiness {
        project: None,
        fresh: bool_of(params, "fresh"),
    }))
}

fn bind_create(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let target = str_of(input, "target").unwrap_or_default().trim();
    if target.is_empty() {
        return Err(bad(
            EVIDENCE_INVESTIGATION_CREATE,
            "`target` is empty",
            Some(r#"{"target": "https://example.com"}"#),
        ));
    }
    let name = str_of(input, "name")
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    Ok(evidence(EvidenceCall::Create {
        project: project_of(input, ctx),
        target: target.to_owned(),
        name,
    }))
}

fn bind_capture_run(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let url = match str_of(input, "url")
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        None => None,
        Some(raw) => Some(HttpUrl::new(raw).map_err(|_| {
            bad(
                EVIDENCE_CAPTURE_RUN,
                format!("`url`: `{}` is not an http(s) URL", cut(raw, 60)),
                Some(r#"{"investigation": 3, "url": "https://example.com/pricing"}"#),
            )
        })?),
    };
    let device = str_of(input, "device")
        .and_then(|device| serde_json::from_value::<DevicePreset>(json!(device)).ok());
    Ok(evidence(EvidenceCall::CaptureRun {
        project: project_of(input, ctx),
        investigation: investigation_of(input, EVIDENCE_CAPTURE_RUN)?,
        url,
        device,
    }))
}

fn bind_rea_run(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let tool = str_of(input, "tool").unwrap_or_default().trim();
    if tool.is_empty() {
        return Err(bad(
            EVIDENCE_REA_RUN,
            "`tool` is empty; `evidence.readiness` lists REA's tools",
            Some(r#"{"investigation": 3, "tool": "inspect_artifact"}"#),
        ));
    }
    Ok(evidence(EvidenceCall::ReaRun {
        project: project_of(input, ctx),
        investigation: investigation_of(input, EVIDENCE_REA_RUN)?,
        tool: tool.to_owned(),
        args: list_of(input, "args"),
    }))
}

fn bind_note(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let text = str_of(input, "text").unwrap_or_default().trim();
    if text.is_empty() {
        return Err(bad(
            EVIDENCE_NOTE_ADD,
            "`text` is empty",
            Some(r#"{"investigation": 3, "text": "Hero swaps images on scroll"}"#),
        ));
    }
    Ok(evidence(EvidenceCall::NoteAdd {
        project: project_of(input, ctx),
        investigation: investigation_of(input, EVIDENCE_NOTE_ADD)?,
        text: text.to_owned(),
    }))
}

fn bind_finding_add(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let title = str_of(input, "title").unwrap_or_default().trim();
    let what = str_of(input, "what").unwrap_or_default().trim();
    if title.is_empty() || what.is_empty() {
        return Err(bad(
            EVIDENCE_FINDING_ADD,
            "`title` and `what` must not be empty",
            Some(
                r#"{"investigation": 3, "kind": "ui", "title": "Hero with split image", "what": "Two-column hero", "cites": ["c-12"]}"#,
            ),
        ));
    }
    let kind = str_of(input, "kind")
        .and_then(|kind| kind.parse::<FindingKind>().ok())
        .unwrap_or(FindingKind::Ui);
    let cites = list_of(input, "cites")
        .iter()
        .map(|raw| item_ref(raw, EVIDENCE_FINDING_ADD, "cites"))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(evidence(EvidenceCall::FindingAdd {
        project: project_of(input, ctx),
        investigation: investigation_of(input, EVIDENCE_FINDING_ADD)?,
        kind,
        title: title.to_owned(),
        what: what.to_owned(),
        cites,
    }))
}

fn bind_status(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let status = str_of(input, "status")
        .and_then(|status| status.parse::<FindingStatus>().ok())
        .unwrap_or(FindingStatus::New);
    let reason = str_of(input, "reason")
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .map(str::to_owned);
    Ok(evidence(EvidenceCall::FindingStatus {
        project: project_of(input, ctx),
        finding: finding_of(input, EVIDENCE_FINDING_STATUS)?,
        status,
        reason,
    }))
}

fn bind_export(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(evidence(EvidenceCall::FindingExport {
        project: project_of(input, ctx),
        finding: finding_of(input, EVIDENCE_FINDING_EXPORT)?,
    }))
}

fn bind_brief(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let findings: Vec<FindingId> = input
        .get("findings")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_i64)
                .map(FindingId)
                .collect()
        })
        .unwrap_or_default();
    if findings.is_empty() {
        return Err(bad(
            EVIDENCE_BRIEF_BUILD,
            "select at least one finding",
            Some(r#"{"investigation": 3, "findings": [7, 8]}"#),
        ));
    }
    Ok(evidence(EvidenceCall::BriefBuild {
        project: project_of(input, ctx),
        investigation: investigation_of(input, EVIDENCE_BRIEF_BUILD)?,
        findings,
        start: bool_of(input, "start"),
    }))
}

fn bind_delete(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(evidence(EvidenceCall::Delete {
        project: project_of(input, ctx),
        investigation: investigation_of(input, EVIDENCE_INVESTIGATION_DELETE)?,
    }))
}

fn bind_install(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let tool = str_of(input, "tool")
        .and_then(|tool| tool.parse::<InstallTool>().ok())
        .unwrap_or(InstallTool::Rea);
    let dest = str_of(input, "dest").unwrap_or_default().trim();
    if dest.is_empty() {
        return Err(bad(
            EVIDENCE_REA_INSTALL,
            "`dest` is empty",
            Some(r#"{"tool": "rea", "dest": "D:/tools/rea"}"#),
        ));
    }
    Ok(evidence(EvidenceCall::Install {
        tool,
        dest: PathBuf::from(dest),
        c_confirmed: bool_of(input, "c_confirmed"),
    }))
}

fn clean(text: &str, max_chars: usize) -> String {
    cut(&redact_secrets(text), max_chars)
}

fn plural(n: u32, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

fn who(by: EvidenceBy) -> String {
    match by {
        EvidenceBy::You => "you".to_owned(),
        EvidenceBy::Session(SessionId(id)) => format!("session #{id}"),
    }
}

fn tool_name(tool: ReadyTool) -> &'static str {
    match tool {
        ReadyTool::Rea => "REA",
        ReadyTool::Node => "Node",
        ReadyTool::Ghidra => "Ghidra",
        ReadyTool::Jdk => "JDK",
        ReadyTool::Apktool => "apktool",
        ReadyTool::Jadx => "jadx",
        ReadyTool::Adb => "adb",
    }
}

fn names(tools: &[ReadyTool]) -> String {
    let words: Vec<&str> = tools.iter().map(|tool| tool_name(*tool)).collect();
    match words.as_slice() {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

fn cites_text(cites: &[ItemRef]) -> String {
    if cites.is_empty() {
        "none".to_owned()
    } else {
        cites
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",")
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
    let begin = untrusted_begin(UNTRUSTED_SOURCE);
    let end = untrusted_end(UNTRUSTED_SOURCE);
    if out.rfind(begin.trim_end()) > out.rfind(end.trim_end()) {
        out.push('\n');
        out.push_str(end.trim_end());
    }
    let more = format!("narrow it: forge_read(\"{EVIDENCE_FINDINGS}\", {{\"investigation\": 3}})");
    out.push_str("\n… more: ");
    out.push_str(&more);
    (out, Some(more))
}

fn read_outcome(
    text: String,
    data: Value,
    params: &Value,
    ctx: &RenderCtx,
    more: Option<String>,
) -> ReadOutcome {
    let (mut text, capped) = cap(text);
    if ReadFormat::of(params) == ReadFormat::Json {
        text = data.to_string();
    }
    ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more: more.or(capped),
    }
}

fn reply_of(id: &str, reply: Reply) -> Result<EvidenceReply, SurfaceError> {
    match reply {
        Reply::Evidence { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

fn example_of(id: &str) -> String {
    match catalogue().action(id) {
        Ok(spec) => format!("forge_do(\"{id}\", {})", spec.example),
        Err(_) => format!("forge_read(\"{id}\", {{}})"),
    }
}

fn investigation_number(input: &Value) -> i64 {
    int_param(input, "investigation").unwrap_or_default()
}

fn run_word(id: &str) -> &'static str {
    if id == EVIDENCE_REA_RUN {
        "REA run"
    } else {
        "capture run"
    }
}

fn finished_topic(id: &str) -> &'static str {
    if id == EVIDENCE_REA_RUN {
        EVIDENCE_REA_FINISHED
    } else {
        EVIDENCE_CAPTURE_FINISHED
    }
}

fn refused(id: &str, refusal: EvidenceRefusal, input: &Value) -> SurfaceError {
    let error = |code, message: String, next: Option<String>| SurfaceError {
        code,
        message,
        valid: Vec::new(),
        example: None,
        next,
    };
    match refusal {
        EvidenceRefusal::NotFound { what, valid } => {
            let next = if what.starts_with("finding") {
                format!("forge_read(\"{EVIDENCE_FINDINGS}\")")
            } else if what.starts_with("evidence") && investigation_number(input) > 0 {
                format!(
                    "forge_read(\"{EVIDENCE_INVESTIGATION}\", {{\"investigation\": {}}})",
                    investigation_number(input)
                )
            } else if what.starts_with("REA") {
                format!("forge_read(\"{EVIDENCE_READINESS}\")")
            } else if what.starts_with("project") {
                "forge_read(\"projects\")".to_owned()
            } else {
                format!("forge_read(\"{EVIDENCE_INVESTIGATIONS}\")")
            };
            SurfaceError {
                valid,
                ..error(
                    SurfaceErrorCode::NotFound,
                    format!("no {}", cut(&what, 160)),
                    Some(next),
                )
            }
        }
        EvidenceRefusal::BadTarget { why } => SurfaceError {
            example: Some(example_of(EVIDENCE_INVESTIGATION_CREATE)),
            ..error(
                SurfaceErrorCode::BadInput,
                cut(&why, 200),
                Some("give https://… or a path inside the project".to_owned()),
            )
        },
        EvidenceRefusal::Outside { path } => error(
            SurfaceErrorCode::NotAllowed,
            format!(
                "`{}` is outside this project; only a person can open it",
                cut(&path, 80)
            ),
            Some("ask the user to open it in Evidence (Target box)".to_owned()),
        ),
        EvidenceRefusal::WrongKind { kind, use_instead } => {
            let n = investigation_number(input);
            let message = if id == EVIDENCE_REA_RUN {
                format!("investigation {n} is a {kind}; REA runs on programs, apps and folders")
            } else {
                format!("investigation {n} is a {kind}; capture is for web targets")
            };
            error(SurfaceErrorCode::BadInput, message, Some(use_instead))
        }
        EvidenceRefusal::Busy { run } => {
            let n = investigation_number(input);
            let message = if run.0 > 0 {
                format!(
                    "{} {} is still running for investigation {n}",
                    run_word(id),
                    run.0
                )
            } else {
                format!("a {} is starting for investigation {n}", run_word(id))
            };
            error(
                SurfaceErrorCode::Busy,
                message,
                Some(format!("forge_wait([\"{}\"])", finished_topic(id))),
            )
        }
        EvidenceRefusal::NotReady { missing } => error(
            SurfaceErrorCode::Unavailable,
            format!("REA is not ready: {} missing", names(&missing)),
            Some(format!(
                "forge_read(\"{EVIDENCE_READINESS}\"), then ask the user to install ({INSTALL_PERSON})"
            )),
        ),
        EvidenceRefusal::NoWindow => error(
            SurfaceErrorCode::NoWindow,
            "the agent browser needs Forge's window".to_owned(),
            Some("ask the user to open Forge, then run again".to_owned()),
        ),
        EvidenceRefusal::BrowserOff => error(
            SurfaceErrorCode::NotAllowed,
            "the agent browser is off for this project".to_owned(),
            Some("ask the user to turn it on in the browser panel".to_owned()),
        ),
        EvidenceRefusal::BadMove { from, valid } => {
            let to: Vec<&str> = valid.iter().map(|status| status.as_str()).collect();
            SurfaceError {
                valid: to.iter().map(|status| (*status).to_owned()).collect(),
                example: to.first().map(|status| {
                    let mut move_to = json!({"finding": input["finding"], "status": status});
                    if *status == FindingStatus::Dismissed.as_str() {
                        move_to["reason"] = json!("out of scope");
                    }
                    format!("forge_do(\"{EVIDENCE_FINDING_STATUS}\", {move_to})")
                }),
                ..error(
                    SurfaceErrorCode::BadInput,
                    format!("a {from} finding can only move to {}", to.join(" or ")),
                    None,
                )
            }
        }
        EvidenceRefusal::Invalid { field, why } => SurfaceError {
            example: Some(example_of(id)),
            ..error(
                SurfaceErrorCode::BadInput,
                format!("`{field}`: {}", cut(&why, 200)),
                None,
            )
        },
        EvidenceRefusal::Unavailable { reason } => {
            error(SurfaceErrorCode::Unavailable, cut(&reason, 240), None)
        }
    }
}

fn investigation_line(row: &InvestigationRow) -> String {
    format!(
        "inv {} \"{}\" · {} · {} · {}, {}, {}, {}",
        row.id.0,
        clean(&row.name, NAME_SHOWN),
        row.kind,
        row.state,
        plural(row.captures, "capture"),
        plural(row.results, "REA result"),
        plural(row.notes, "note"),
        plural(row.findings, "finding"),
    )
}

fn render_list(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let rows = match reply_of(EVIDENCE_INVESTIGATIONS, reply)? {
        EvidenceReply::Investigations(rows) => rows,
        EvidenceReply::Refused(refusal) => {
            return Err(refused(EVIDENCE_INVESTIGATIONS, refusal, params));
        }
        _ => return Err(unexpected_reply(EVIDENCE_INVESTIGATIONS)),
    };
    let text = if rows.is_empty() {
        format!(
            "no investigations yet; open one: forge_do(\"{EVIDENCE_INVESTIGATION_CREATE}\", {{\"target\": \"https://example.com\"}})"
        )
    } else {
        rows.iter()
            .map(investigation_line)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let data = json!({ "investigations": rows });
    Ok(read_outcome(text, data, params, ctx, None))
}

fn finding_line(row: &FindingRow) -> String {
    format!(
        "f-{} {} {} \"{}\" cites {} · {}",
        row.id.0,
        row.status,
        row.kind,
        clean(&row.title, TEXT_LINE_CHARS),
        cites_text(&row.cites),
        who(row.by),
    )
}

fn run_line(run: &RunRow) -> String {
    let mut line = format!("run {} {} {}", run.id.0, run.kind, run.state);
    if let Some(tool) = &run.tool {
        line.push_str(&format!(" · {}", clean(tool, 40)));
    }
    if let Some(session) = run.session {
        line.push_str(&format!(" · session #{}", session.0));
    }
    if let Some(error) = &run.error {
        line.push_str(&format!(" · {}", clean(error, TEXT_LINE_CHARS)));
    }
    line
}

fn measured_line(measured: &StyleSummary) -> String {
    let mut parts = Vec::new();
    for (name, values) in [
        ("colours", &measured.colours),
        ("fonts", &measured.fonts),
        ("radius", &measured.radius),
        ("spacing", &measured.spacing),
    ] {
        if !values.is_empty() {
            parts.push(format!("{name} {}", clean(&values.join(", "), 120)));
        }
    }
    format!("measured ({}): {}", measured.from, parts.join(" · "))
}

fn view_text(view: &InvestigationView, now_ms: UnixMs) -> String {
    let row = &view.row;
    let mut lines = vec![
        format!(
            "inv {} \"{}\" · {} ({}) · {}",
            row.id.0,
            clean(&row.name, NAME_SHOWN),
            row.kind,
            clean(&row.kind_why, 60),
            row.state
        ),
        format!("target: {}", clean(&row.target, TARGET_SHOWN)),
    ];
    let mut item_lines: Vec<String> = Vec::new();
    for kind in [RunKind::Capture, RunKind::Rea] {
        let items: Vec<&crate::ipc_evidence::ItemRow> = view
            .items
            .iter()
            .filter(|item| {
                matches!(
                    (kind, item.item),
                    (RunKind::Capture, ItemRef::Capture(_)) | (RunKind::Rea, ItemRef::Rea(_))
                )
            })
            .collect();
        if items.is_empty() {
            continue;
        }
        item_lines.push(
            match kind {
                RunKind::Capture => "captures:",
                RunKind::Rea => "results:",
            }
            .to_owned(),
        );
        for item in items {
            item_lines.push(format!(
                "  {} {} · {} · {} ago",
                item.item,
                clean(&item.summary, TEXT_LINE_CHARS),
                kib(item.bytes),
                age(now_ms, item.at_ms)
            ));
        }
    }
    if let Some(measured) = &view.measured {
        item_lines.push(measured_line(measured));
    }
    if !item_lines.is_empty() {
        let fenced = fence_untrusted(UNTRUSTED_SOURCE, &item_lines.join("\n"));
        lines.push(fenced.trim_end_matches('\n').to_owned());
    }
    if !view.findings.is_empty() {
        lines.push("findings:".to_owned());
        lines.extend(
            view.findings
                .iter()
                .map(|f| format!("  {}", finding_line(f))),
        );
    }
    if !view.notes.is_empty() {
        lines.push("notes:".to_owned());
        for note in &view.notes {
            lines.push(format!(
                "  note-{} {} \"{}\"",
                note.id,
                who(note.by),
                clean(&note.text, TEXT_LINE_CHARS)
            ));
        }
    }
    if !view.runs.is_empty() {
        lines.push("runs:".to_owned());
        let skipped = view.runs.len().saturating_sub(RUNS_SHOWN);
        lines.extend(
            view.runs
                .iter()
                .skip(skipped)
                .map(|run| format!("  {}", run_line(run))),
        );
    }
    if view.items.is_empty() {
        lines.push(if row.kind == TargetKind::Web {
            format!(
                "next: forge_do(\"{EVIDENCE_CAPTURE_RUN}\", {{\"investigation\": {}}})",
                row.id.0
            )
        } else {
            format!(
                "next: forge_do(\"{EVIDENCE_REA_RUN}\", {{\"investigation\": {}, \"tool\": \"<a tool from {EVIDENCE_READINESS}>\"}})",
                row.id.0
            )
        });
    }
    lines.join("\n")
}

fn render_show(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let view = match reply_of(EVIDENCE_INVESTIGATION, reply)? {
        EvidenceReply::Investigation(view) => view,
        EvidenceReply::Refused(refusal) => {
            return Err(refused(EVIDENCE_INVESTIGATION, refusal, params));
        }
        _ => return Err(unexpected_reply(EVIDENCE_INVESTIGATION)),
    };
    let text = view_text(&view, ctx.now_ms);
    let data = json!({
        "investigation": view.row,
        "items": view.items,
        "notes": view.notes,
        "findings": view.findings,
        "runs": view.runs,
        "measured": view.measured,
    });
    Ok(read_outcome(text, data, params, ctx, None))
}

fn render_item(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let page = match reply_of(EVIDENCE_CAPTURE, reply)? {
        EvidenceReply::Item(page) => page,
        EvidenceReply::Refused(refusal) => {
            return Err(refused(EVIDENCE_CAPTURE, refusal, params));
        }
        _ => return Err(unexpected_reply(EVIDENCE_CAPTURE)),
    };
    let from = int_param(params, "cursor").unwrap_or_default();
    let head = if from > 0 {
        format!("{} {} from byte {from}\n", page.item, page.part)
    } else {
        format!("{} {}\n", page.item, page.part)
    };
    let mut text = head + &fence_untrusted(UNTRUSTED_SOURCE, &page.text);
    let more = page.more.map(|cursor| {
        text.push_str(&format!(
            "more: forge_read(\"{EVIDENCE_CAPTURE}\", {{\"item\": \"{}\", \"part\": \"{}\", \"cursor\": {cursor}}})",
            page.item, page.part
        ));
        cursor.to_string()
    });
    let data = json!({
        "item": page.item,
        "part": page.part,
        "text": page.text,
        "untrusted": true,
        "more": page.more,
    });
    if ReadFormat::of(params) == ReadFormat::Json {
        text = data.to_string();
    }
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more,
    })
}

fn render_findings(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let rows = match reply_of(EVIDENCE_FINDINGS, reply)? {
        EvidenceReply::Findings(rows) => rows,
        EvidenceReply::Refused(refusal) => {
            return Err(refused(EVIDENCE_FINDINGS, refusal, params));
        }
        _ => return Err(unexpected_reply(EVIDENCE_FINDINGS)),
    };
    let text = if rows.is_empty() {
        format!(
            "no findings yet; file one: forge_do(\"{EVIDENCE_FINDING_ADD}\", {{\"investigation\": 3, \"kind\": \"ui\", \"title\": \"…\", \"what\": \"…\", \"cites\": [\"c-12\"]}})"
        )
    } else {
        rows.iter()
            .map(|row| format!("inv {} {}", row.investigation.0, finding_line(row)))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let data = json!({ "findings": rows });
    Ok(read_outcome(text, data, params, ctx, None))
}

fn ready_word(row: &crate::ipc_evidence::ReadyRow, view: &ReadinessView) -> String {
    let name = tool_name(row.tool);
    let note = clean(&row.note, 60);
    let label = if row.tool == ReadyTool::Rea {
        format!("{name} {} (pinned)", clean(&view.rea_pin, 20))
    } else {
        name.to_owned()
    };
    match row.state {
        Ready::Found if row.tool != ReadyTool::Rea && !note.is_empty() => {
            format!("{label} {note} ✓")
        }
        Ready::Found => format!("{label} ✓"),
        Ready::Missing if note.is_empty() => format!("{label} ✗"),
        Ready::Missing => format!("{label} ✗ {note}"),
        Ready::Optional if note.is_empty() => format!("{label} –"),
        Ready::Optional => format!("{label} – {note}"),
    }
}

fn render_readiness(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let view = match reply_of(EVIDENCE_READINESS, reply)? {
        EvidenceReply::Readiness(view) => view,
        EvidenceReply::Refused(refusal) => {
            return Err(refused(EVIDENCE_READINESS, refusal, params));
        }
        _ => return Err(unexpected_reply(EVIDENCE_READINESS)),
    };
    let rows: Vec<String> = view.rows.iter().map(|row| ready_word(row, &view)).collect();
    let mut lines = vec![rows.join(" · ")];
    if !view.rea_tools.is_empty() {
        let tools: Vec<String> = view.rea_tools.iter().map(|tool| clean(tool, 40)).collect();
        lines.push(format!("rea tools: {}", tools.join(", ")));
    }
    let needs_install = view.rows.iter().any(|row| {
        matches!(row.tool, ReadyTool::Rea | ReadyTool::Node) && row.state == Ready::Missing
    });
    if needs_install {
        lines.push(format!("install: a person installs in {INSTALL_PERSON}"));
    }
    let data = json!({
        "rows": view.rows,
        "rea_pin": view.rea_pin,
        "rea_tools": view.rea_tools,
        "checked_ms": view.checked_ms,
    });
    Ok(read_outcome(lines.join("\n"), data, params, ctx, None))
}

fn render_created(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(EVIDENCE_INVESTIGATION_CREATE, reply)? {
        EvidenceReply::Created(row) => {
            let next = if row.kind == TargetKind::Web {
                format!(
                    "forge_do(\"{EVIDENCE_CAPTURE_RUN}\", {{\"investigation\": {}}})",
                    row.id.0
                )
            } else {
                format!(
                    "forge_read(\"{EVIDENCE_READINESS}\"), then forge_do(\"{EVIDENCE_REA_RUN}\", {{\"investigation\": {}, \"tool\": \"…\"}})",
                    row.id.0
                )
            };
            Ok(ActOutcome {
                text: format!(
                    "opened inv {} \"{}\" · {} ({})\nnext: {next}",
                    row.id.0,
                    clean(&row.name, NAME_SHOWN),
                    row.kind,
                    clean(&row.kind_why, 60)
                ),
                data: json!({"investigation": row.id.0, "kind": row.kind, "why": row.kind_why}),
                undo: None,
            })
        }
        EvidenceReply::Refused(refusal) => {
            Err(refused(EVIDENCE_INVESTIGATION_CREATE, refusal, input))
        }
        _ => Err(unexpected_reply(EVIDENCE_INVESTIGATION_CREATE)),
    }
}

fn started(id: &str, reply: Reply, input: &Value) -> Result<ActOutcome, SurfaceError> {
    match reply_of(id, reply)? {
        EvidenceReply::RunStarted { run, session } => Ok(ActOutcome {
            text: format!(
                "{} {} started · session #{} · forge_wait([\"{}\"])",
                run_word(id),
                run.0,
                session.0,
                finished_topic(id)
            ),
            data: json!({"run": run.0, "session": session.0}),
            undo: None,
        }),
        EvidenceReply::Refused(refusal) => Err(refused(id, refusal, input)),
        _ => Err(unexpected_reply(id)),
    }
}

fn render_capture_started(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    started(EVIDENCE_CAPTURE_RUN, reply, input)
}

fn render_rea_started(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    started(EVIDENCE_REA_RUN, reply, input)
}

fn render_noted(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match reply_of(EVIDENCE_NOTE_ADD, reply)? {
        EvidenceReply::Noted { note } => Ok(ActOutcome {
            text: format!("noted as note-{note}; findings can cite it"),
            data: json!({"note": note, "item": format!("note-{note}")}),
            undo: None,
        }),
        EvidenceReply::Refused(refusal) => Err(refused(EVIDENCE_NOTE_ADD, refusal, input)),
        _ => Err(unexpected_reply(EVIDENCE_NOTE_ADD)),
    }
}

fn render_filed(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match reply_of(EVIDENCE_FINDING_ADD, reply)? {
        EvidenceReply::Filed(row) => Ok(ActOutcome {
            text: format!("filed {}", finding_line(&row)),
            data: json!({"finding": row.id.0, "status": row.status, "cites": row.cites}),
            undo: None,
        }),
        EvidenceReply::Refused(refusal) => Err(refused(EVIDENCE_FINDING_ADD, refusal, input)),
        _ => Err(unexpected_reply(EVIDENCE_FINDING_ADD)),
    }
}

fn render_moved(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match reply_of(EVIDENCE_FINDING_STATUS, reply)? {
        EvidenceReply::Moved { finding, from, to } => Ok(ActOutcome {
            text: format!("f-{} moved {from} → {to}", finding.0),
            data: json!({"finding": finding.0, "from": from, "to": to}),
            undo: Some(format!(
                "forge_do(\"{EVIDENCE_FINDING_STATUS}\", {{\"finding\":{},\"status\":\"{from}\",\"reason\":\"undo\"}})",
                finding.0
            )),
        }),
        EvidenceReply::Refused(refusal) => Err(refused(EVIDENCE_FINDING_STATUS, refusal, input)),
        _ => Err(unexpected_reply(EVIDENCE_FINDING_STATUS)),
    }
}

fn render_exported(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(EVIDENCE_FINDING_EXPORT, reply)? {
        EvidenceReply::Exported { path } => Ok(ActOutcome {
            text: format!("exported to {}", clean(&path, 160)),
            data: json!({"path": path}),
            undo: None,
        }),
        EvidenceReply::Refused(refusal) => Err(refused(EVIDENCE_FINDING_EXPORT, refusal, input)),
        _ => Err(unexpected_reply(EVIDENCE_FINDING_EXPORT)),
    }
}

fn render_brief(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match reply_of(EVIDENCE_BRIEF_BUILD, reply)? {
        EvidenceReply::BriefBuilt { card, chars } => {
            let started = bool_of(input, "start");
            Ok(ActOutcome {
                text: format!(
                    "built the brief: Planner card #{} · {chars} characters · {}",
                    card.0,
                    if started {
                        "its agent has started"
                    } else {
                        "not started; the user or you start it on the Planner"
                    }
                ),
                data: json!({"card": card.0, "chars": chars, "started": started}),
                undo: None,
            })
        }
        EvidenceReply::Refused(refusal) => Err(refused(EVIDENCE_BRIEF_BUILD, refusal, input)),
        _ => Err(unexpected_reply(EVIDENCE_BRIEF_BUILD)),
    }
}

fn render_deleted(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(EVIDENCE_INVESTIGATION_DELETE, reply)? {
        EvidenceReply::Deleted {
            investigation,
            files,
        } => Ok(ActOutcome {
            text: format!(
                "deleted investigation {} and {}",
                investigation.0,
                plural(u32::try_from(files).unwrap_or(u32::MAX), "file")
            ),
            data: json!({"deleted": investigation.0, "files": files}),
            undo: None,
        }),
        EvidenceReply::Refused(refusal) => {
            Err(refused(EVIDENCE_INVESTIGATION_DELETE, refusal, input))
        }
        _ => Err(unexpected_reply(EVIDENCE_INVESTIGATION_DELETE)),
    }
}

fn install_name(tool: InstallTool) -> &'static str {
    match tool {
        InstallTool::Rea => "REA",
        InstallTool::Node => "Node",
    }
}

fn render_install(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(EVIDENCE_REA_INSTALL, reply)? {
        EvidenceReply::Installed {
            tool,
            version,
            path,
            bytes,
        } => Ok(ActOutcome {
            text: format!(
                "installed {} {} at {} ({})",
                install_name(tool),
                clean(&version, 20),
                path.display(),
                kib(bytes)
            ),
            data: json!({"tool": tool, "version": version, "path": path, "bytes": bytes}),
            undo: None,
        }),
        EvidenceReply::InstallPlan {
            tool,
            version,
            url,
            size,
            dest,
        } => Ok(ActOutcome {
            text: format!(
                "not installed yet: {} {} ({}) from {} into {}, which is on C:; confirm it to go on",
                install_name(tool),
                clean(&version, 20),
                kib(size),
                clean(&url, 160),
                dest.display()
            ),
            data: json!({
                "plan": true, "tool": tool, "version": version, "url": url,
                "size": size, "dest": dest, "needs": "c_confirmed"
            }),
            undo: None,
        }),
        EvidenceReply::Refused(refusal) => Err(refused(EVIDENCE_REA_INSTALL, refusal, input)),
        _ => Err(unexpected_reply(EVIDENCE_REA_INSTALL)),
    }
}

fn payload_text(event: &Event, name: &str) -> Option<String> {
    event
        .payload
        .get(name)
        .and_then(Value::as_str)
        .map(|text| cut(text, 60))
}

fn payload_number(event: &Event, name: &str) -> Option<u64> {
    event.payload.get(name).and_then(Value::as_u64)
}

fn render_capture_finished(event: &Event) -> Option<String> {
    let run = payload_number(event, "run")?;
    let investigation = payload_number(event, "investigation")?;
    let state = payload_text(event, "state")?;
    let mut line = format!("capture run {run} of investigation {investigation} {state}");
    if let Some(item) = payload_text(event, "item") {
        let parts = match event.payload.get("parts") {
            Some(Value::Array(names)) => names.len() as u64,
            _ => payload_number(event, "parts").unwrap_or_default(),
        };
        line.push_str(&format!(
            " · {item} ({})",
            plural(u32::try_from(parts).unwrap_or(0), "part")
        ));
    }
    Some(line)
}

fn render_rea_finished(event: &Event) -> Option<String> {
    let run = payload_number(event, "run")?;
    let investigation = payload_number(event, "investigation")?;
    let state = payload_text(event, "state")?;
    let tool = payload_text(event, "tool").unwrap_or_default();
    let mut line = format!("REA run {run} ({tool}) of investigation {investigation} {state}");
    if let Some(item) = payload_text(event, "item") {
        line.push_str(&format!(" · {item}"));
    }
    Some(line)
}

fn render_finding_changed(event: &Event) -> Option<String> {
    let finding = payload_number(event, "finding")?;
    let investigation = payload_number(event, "investigation")?;
    let to = payload_text(event, "to")?;
    Some(match payload_text(event, "from") {
        Some(from) => format!("f-{finding} of investigation {investigation}: {from} → {to}"),
        None => format!("f-{finding} of investigation {investigation} filed as {to}"),
    })
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &EvidenceCall) -> Exposure {
    match call {
        EvidenceCall::List { .. } => EXPOSE_LIST,
        EvidenceCall::Show { .. } => EXPOSE_SHOW,
        EvidenceCall::Item { .. } => EXPOSE_ITEM,
        EvidenceCall::Findings { .. } => EXPOSE_FINDINGS,
        EvidenceCall::Readiness { .. } => EXPOSE_READINESS,
        EvidenceCall::Create { .. } => EXPOSE_CREATE,
        EvidenceCall::CaptureRun { .. } => EXPOSE_CAPTURE_RUN,
        EvidenceCall::ReaRun { .. } => EXPOSE_REA_RUN,
        EvidenceCall::NoteAdd { .. } => EXPOSE_NOTE_ADD,
        EvidenceCall::FindingAdd { .. } => EXPOSE_FINDING_ADD,
        EvidenceCall::FindingStatus { .. } => EXPOSE_FINDING_STATUS,
        EvidenceCall::FindingExport { .. } => EXPOSE_FINDING_EXPORT,
        EvidenceCall::BriefBuild { .. } => EXPOSE_BRIEF_BUILD,
        EvidenceCall::Delete { .. } => EXPOSE_DELETE,
        EvidenceCall::Install { .. } => EXPOSE_INSTALL,
    }
}
