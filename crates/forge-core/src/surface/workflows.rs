use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::catalogue::{
    age, cut, input_project, int_param, read_outcome, str_of, unexpected_reply,
};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::fence::{fence_untrusted, quote_line, untrusted_begin, untrusted_end};
use super::plugins::redact_secrets;
use super::schema::{Prop, Schema, Ty};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::ipc::{Reply, Request};
use crate::ipc_seo::SiteId;
use crate::ipc_workflow::{
    DRAFT_TEXT_MAX, Phase, ProblemRow, RunNo, RunState, RunStepRow, RunSummary, RunView, RunsPage,
    SLUG_MAX, STEP_ID_MAX, StepId, StepRow, StepState, Touches, TriggerKind, ValidationView, WfBy,
    WfState, WorkflowCall, WorkflowRefusal, WorkflowReply, WorkflowRow, WorkflowSlug, WorkflowView,
    YAML_MAX,
};
use crate::{Event, NewEvent, ProjectId, Topic, UnixMs};

pub const FEATURE: &str = "workflows";

pub const WORKFLOWS: &str = "workflows";
pub const WORKFLOW: &str = "workflow";
pub const WORKFLOW_SCHEMA: &str = "workflow.schema";
pub const WORKFLOW_RUNS: &str = "workflow.runs";
pub const WORKFLOW_RUN: &str = "workflow.run";
pub const WORKFLOW_VALIDATE: &str = "workflow.validate";
pub const WORKFLOW_SAVE: &str = "workflow.save";
pub const WORKFLOW_DRAFT: &str = "workflow.draft";
pub const WORKFLOW_START: &str = "workflow.start";
pub const WORKFLOW_STOP: &str = "workflow.stop";
pub const WORKFLOW_DISABLE: &str = "workflow.disable";
pub const WORKFLOW_ENABLE: &str = "workflow.enable";
pub const WORKFLOW_GATE_DECIDE: &str = "workflow.gate.decide";
pub const WORKFLOW_DELETE: &str = "workflow.delete";
pub const WORKFLOW_TEMPLATES: &str = "workflow.templates";
pub const WORKFLOW_FROM_TEMPLATE: &str = "workflow.template.use";
pub const WORKFLOW_RUN_STARTED: &str = "workflow.run.started";
pub const WORKFLOW_RUN_STEP: &str = "workflow.run.step";
pub const WORKFLOW_GATE_WAITING: &str = "workflow.gate.waiting";
pub const WORKFLOW_RUN_FINISHED: &str = "workflow.run.finished";
pub const WORKFLOW_CHANGED: &str = "workflow.changed";

pub const EXPOSE_LIST: Exposure = Exposure::Resource(WORKFLOWS);
pub const EXPOSE_SHOW: Exposure = Exposure::Resource(WORKFLOW);
pub const EXPOSE_SCHEMA: Exposure = Exposure::Resource(WORKFLOW_SCHEMA);
pub const EXPOSE_RUNS: Exposure = Exposure::Resource(WORKFLOW_RUNS);
pub const EXPOSE_RUN: Exposure = Exposure::Resource(WORKFLOW_RUN);
pub const EXPOSE_VALIDATE: Exposure = Exposure::Action(WORKFLOW_VALIDATE);
pub const EXPOSE_SAVE: Exposure = Exposure::Action(WORKFLOW_SAVE);
pub const EXPOSE_DRAFT: Exposure = Exposure::Action(WORKFLOW_DRAFT);
pub const EXPOSE_START: Exposure = Exposure::Action(WORKFLOW_START);
pub const EXPOSE_STOP: Exposure = Exposure::Action(WORKFLOW_STOP);
pub const EXPOSE_DISABLE: Exposure = Exposure::Action(WORKFLOW_DISABLE);
pub const EXPOSE_ENABLE: Exposure = Exposure::Action(WORKFLOW_ENABLE);
pub const EXPOSE_GATE_DECIDE: Exposure = Exposure::Action(WORKFLOW_GATE_DECIDE);
pub const EXPOSE_DELETE: Exposure = Exposure::Action(WORKFLOW_DELETE);
pub const EXPOSE_TEMPLATES: Exposure = Exposure::Resource(WORKFLOW_TEMPLATES);
pub const EXPOSE_FROM_TEMPLATE: Exposure = Exposure::Action(WORKFLOW_FROM_TEMPLATE);

pub const LATER: &[&str] = &[];

pub const EVENT_IDS: &[&str] = &[
    WORKFLOW_RUN_STARTED,
    WORKFLOW_RUN_STEP,
    WORKFLOW_GATE_WAITING,
    WORKFLOW_RUN_FINISHED,
    WORKFLOW_CHANGED,
];

pub const PEOPLE_ONLY: &[&str] = &[WORKFLOW_ENABLE, WORKFLOW_GATE_DECIDE];

pub const TEXT_CAP_BYTES: usize = 3_200;
pub const YAML_PAGE_BYTES: usize = 3_000;
pub const VALID_SHOWN: usize = 20;
pub const WORKFLOW_SOURCE: &str = "the workflow file";
pub const OUTPUT_SOURCE: &str = "the step's output";
pub const DESCRIPTION_SOURCE: &str = "the person's description";
pub const TURN_ON_PERSON: &str = "Automations › Turn on";
pub const GATE_PERSON: &str = "Automations › gate › Pass / Fail";
const MORE_LINE_BYTES: usize = 200;
const HASH_SHOWN: usize = 4;

const PROJECT: Prop = Prop {
    name: "project",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: false,
    help: "project id; default this project",
};

const WORKFLOW_PROP: Prop = Prop {
    name: "workflow",
    ty: Ty::Str {
        max_len: SLUG_MAX as u32,
    },
    required: true,
    help: "the workflow's slug, as `workflows` lists it",
};

const SITE: Prop = Prop {
    name: "site",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: false,
    help: "only workflows that touch this site",
};

const CURSOR: Prop = Prop {
    name: "cursor",
    ty: Ty::Int {
        min: 0,
        max: u32::MAX as i64,
    },
    required: false,
    help: "from the last answer's `more`",
};

const SHOW_YAML: Prop = Prop {
    name: "yaml",
    ty: Ty::Bool,
    required: false,
    help: "show the YAML text instead of the steps",
};

const RUN: Prop = Prop {
    name: "run",
    ty: Ty::Int {
        min: 1,
        max: u32::MAX as i64,
    },
    required: true,
    help: "the run number, as `workflow.runs` lists it",
};

const RUN_OPTIONAL: Prop = Prop {
    required: false,
    help: "the run number; default the latest run",
    ..RUN
};

const STEP: Prop = Prop {
    name: "step",
    ty: Ty::Str {
        max_len: STEP_ID_MAX as u32,
    },
    required: true,
    help: "the step id",
};

const STEP_LOG: Prop = Prop {
    required: false,
    help: "show this step's log tail",
    ..STEP
};

const YAML: Prop = Prop {
    name: "yaml",
    ty: Ty::Str {
        max_len: YAML_MAX as u32,
    },
    required: true,
    help: "the whole workflow file; forge_read(\"workflow.schema\") shows the format",
};

const HASH: Prop = Prop {
    name: "hash",
    ty: Ty::Str { max_len: 64 },
    required: false,
    help: "the hash `workflow` showed; refuses the save if the file changed since",
};

const HASH_REQUIRED: Prop = Prop {
    required: true,
    help: "the hash the person saw; turning on approves exactly that content",
    ..HASH
};

const TEXT: Prop = Prop {
    name: "text",
    ty: Ty::Str {
        max_len: DRAFT_TEXT_MAX as u32,
    },
    required: true,
    help: "what to automate, in words",
};

const TEMPLATE: Prop = Prop {
    name: "template",
    ty: Ty::Str { max_len: 40 },
    required: true,
    help: "the template id, as `workflow.templates` lists it",
};

const VALUES: Prop = Prop {
    name: "values",
    ty: Ty::StrList {
        max_items: 10,
        max_len: 500,
    },
    required: false,
    help: "name=value pairs for what the template needs",
};

const INPUTS: Prop = Prop {
    name: "inputs",
    ty: Ty::StrList {
        max_items: 20,
        max_len: 100,
    },
    required: false,
    help: "name=value pairs for the workflow's inputs",
};

const ROTATE: Prop = Prop {
    name: "rotate_token",
    ty: Ty::Bool,
    required: false,
    help: "make a new webhook token; the old one stops working",
};

const PASS: Prop = Prop {
    name: "pass",
    ty: Ty::Bool,
    required: true,
    help: "true passes the gate, false fails the run",
};

const NOTE: Prop = Prop {
    name: "note",
    ty: Ty::Str { max_len: 500 },
    required: false,
    help: "why, for the run's history",
};

const READ_ERRORS: &[SurfaceErrorCode] = &[SurfaceErrorCode::BadInput, SurfaceErrorCode::NotFound];

const WRITE_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NeedsGrant,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Stale,
];

const START_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Busy,
    SurfaceErrorCode::Unavailable,
];

const ADMIN_ERRORS: &[SurfaceErrorCode] = &[SurfaceErrorCode::NotAllowed];

pub static RESOURCES: [ResourceSpec; 6] = [
    ResourceSpec {
        id: WORKFLOW_TEMPLATES,
        feature: FEATURE,
        help: "the built-in workflow templates and what each one needs",
        label: "Show workflow templates",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &["rows"],
        bind: bind_templates,
        render: render_templates,
    },
    ResourceSpec {
        id: WORKFLOWS,
        feature: FEATURE,
        help: "the project's workflows: state, class, triggers, touches, last run",
        label: "Show workflows",
        scope: Scope::Project,
        params: Schema {
            props: &[PROJECT, SITE],
        },
        fields: &["rows"],
        bind: bind_list,
        render: render_list,
    },
    ResourceSpec {
        id: WORKFLOW,
        feature: FEATURE,
        help: "one workflow: steps, rollback, inputs, problems and its hash",
        label: "Show a workflow",
        scope: Scope::Project,
        params: Schema {
            props: &[PROJECT, WORKFLOW_PROP, SHOW_YAML, CURSOR],
        },
        fields: &["row", "steps", "rollback", "inputs", "problems", "warnings"],
        bind: bind_show,
        render: render_show,
    },
    ResourceSpec {
        id: WORKFLOW_SCHEMA,
        feature: FEATURE,
        help: "the workflow YAML format with an example of every step kind",
        label: "Show the workflow format",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &["text"],
        bind: bind_schema,
        render: render_schema,
    },
    ResourceSpec {
        id: WORKFLOW_RUNS,
        feature: FEATURE,
        help: "a workflow's runs, newest first",
        label: "Show runs",
        scope: Scope::Project,
        params: Schema {
            props: &[PROJECT, WORKFLOW_PROP, CURSOR],
        },
        fields: &["rows", "more"],
        bind: bind_runs,
        render: render_runs,
    },
    ResourceSpec {
        id: WORKFLOW_RUN,
        feature: FEATURE,
        help: "one run: step states, the waiting gate; pass `step` for its log tail",
        label: "Show a run",
        scope: Scope::Project,
        params: Schema {
            props: &[PROJECT, WORKFLOW_PROP, RUN_OPTIONAL, STEP_LOG, CURSOR],
        },
        fields: &["summary", "note", "session", "steps", "gate", "log"],
        bind: bind_run,
        render: render_run,
    },
];

pub static ACTIONS: [ActionSpec; 10] = [
    ActionSpec {
        id: WORKFLOW_FROM_TEMPLATE,
        feature: FEATURE,
        help: "save a new workflow from a built-in template; an agent's stays off",
        label: "Start from a template",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[PROJECT, TEMPLATE, WORKFLOW_PROP, VALUES],
        },
        output: "row",
        example: r#"{"template": "update-packages", "workflow": "update-packages", "values": ["test=npm test"]}"#,
        errors: WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_from_template,
        render: render_from_template,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: WORKFLOW_VALIDATE,
        feature: FEATURE,
        help: "check workflow YAML: problems, class, touches and hash; saves nothing",
        label: "Check a workflow",
        class: Class::Read,
        scope: Scope::Project,
        input: Schema {
            props: &[PROJECT, YAML],
        },
        output: "ok, class, touches, problems, hash",
        example: r#"{"yaml": "name: Nightly tests\nsteps:\n  - id: test\n    run: [cargo, test]\n"}"#,
        errors: READ_ERRORS,
        undo: Undo::None,
        bind: bind_validate,
        render: render_validate,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: WORKFLOW_SAVE,
        feature: FEATURE,
        help: "save a workflow file; an agent's save stays off until a person turns it on",
        label: "Save a workflow (stays off)",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[PROJECT, WORKFLOW_PROP, YAML, HASH],
        },
        output: "row",
        example: r#"{"workflow": "nightly", "yaml": "name: Nightly tests\nsteps:\n  - id: test\n    run: [cargo, test]\n"}"#,
        errors: WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_save,
        render: render_save,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: WORKFLOW_DRAFT,
        feature: FEATURE,
        help: "a Planner card whose agent drafts a workflow from words; it stays off",
        label: "Draft a workflow",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[PROJECT, TEXT],
        },
        output: "card",
        example: r#"{"text": "after a release tag, run the tests and audit the site"}"#,
        errors: WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_draft,
        render: render_draft,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: WORKFLOW_START,
        feature: FEATURE,
        help: "run a workflow that is on; external ones ask a person first",
        label: "Run a workflow",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[PROJECT, WORKFLOW_PROP, INPUTS],
        },
        output: "run",
        example: r#"{"workflow": "release", "inputs": ["version=1.4.0"]}"#,
        errors: START_ERRORS,
        undo: Undo::None,
        bind: bind_start,
        render: render_start,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: WORKFLOW_STOP,
        feature: FEATURE,
        help: "stop a run; a rollback rule past its mark runs",
        label: "Stop a run",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[PROJECT, WORKFLOW_PROP, RUN],
        },
        output: "run",
        example: r#"{"workflow": "release", "run": 15}"#,
        errors: START_ERRORS,
        undo: Undo::None,
        bind: bind_stop,
        render: render_stop,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: WORKFLOW_DISABLE,
        feature: FEATURE,
        help: "turn a workflow off; only a person turns it on again",
        label: "Turn a workflow off",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[PROJECT, WORKFLOW_PROP],
        },
        output: "row",
        example: r#"{"workflow": "release"}"#,
        errors: WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_disable,
        render: render_disable,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: WORKFLOW_ENABLE,
        feature: FEATURE,
        help: "turn a workflow on, approving the content with this hash (people only)",
        label: "Turn on and approve",
        class: Class::Admin,
        scope: Scope::Project,
        input: Schema {
            props: &[PROJECT, WORKFLOW_PROP, HASH_REQUIRED, ROTATE],
        },
        output: "row",
        example: r#"{"workflow": "release", "hash": "3fa2…"}"#,
        errors: ADMIN_ERRORS,
        undo: Undo::None,
        bind: bind_enable,
        render: render_enable,
        self_service: false,
        person: Some(TURN_ON_PERSON),
    },
    ActionSpec {
        id: WORKFLOW_GATE_DECIDE,
        feature: FEATURE,
        help: "pass or fail the gate a run waits at (people only)",
        label: "Pass or fail a gate",
        class: Class::Admin,
        scope: Scope::Project,
        input: Schema {
            props: &[PROJECT, WORKFLOW_PROP, RUN, STEP, PASS, NOTE],
        },
        output: "run, step, pass",
        example: r#"{"workflow": "release", "run": 15, "step": "approve", "pass": true}"#,
        errors: ADMIN_ERRORS,
        undo: Undo::None,
        bind: bind_gate_decide,
        render: render_gate_decide,
        self_service: false,
        person: Some(GATE_PERSON),
    },
    ActionSpec {
        id: WORKFLOW_DELETE,
        feature: FEATURE,
        help: "delete a workflow file and all its runs; asks a person",
        label: "Delete workflow and runs",
        class: Class::Destructive,
        scope: Scope::Project,
        input: Schema {
            props: &[PROJECT, WORKFLOW_PROP],
        },
        output: "runs",
        example: r#"{"workflow": "release"}"#,
        errors: WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_delete,
        render: render_delete,
        self_service: false,
        person: None,
    },
];

pub static EVENTS: [EventSpec; 5] = [
    EventSpec {
        topic: WORKFLOW_RUN_STARTED,
        feature: FEATURE,
        help: "a run started: workflow, run number, trigger",
        hub_kind: WORKFLOW_RUN_STARTED,
        render: render_run_started,
    },
    EventSpec {
        topic: WORKFLOW_RUN_STEP,
        feature: FEATURE,
        help: "a run's step changed state: ids and state only",
        hub_kind: WORKFLOW_RUN_STEP,
        render: render_run_step,
    },
    EventSpec {
        topic: WORKFLOW_GATE_WAITING,
        feature: FEATURE,
        help: "a run waits at a gate only a person can pass",
        hub_kind: WORKFLOW_GATE_WAITING,
        render: render_gate_waiting,
    },
    EventSpec {
        topic: WORKFLOW_RUN_FINISHED,
        feature: FEATURE,
        help: "a run ended: state and the failed step",
        hub_kind: WORKFLOW_RUN_FINISHED,
        render: render_run_finished,
    },
    EventSpec {
        topic: WORKFLOW_CHANGED,
        feature: FEATURE,
        help: "a workflow was saved, turned on or off, changed on disk or deleted",
        hub_kind: WORKFLOW_CHANGED,
        render: render_changed,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowChange {
    Saved,
    Enabled,
    Disabled,
    Changed,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowChangedEvent {
    pub project: ProjectId,
    pub workflow: WorkflowSlug,
    pub change: WorkflowChange,
    pub by: WfBy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunStartedEvent {
    pub project: ProjectId,
    pub workflow: WorkflowSlug,
    pub run: RunNo,
    pub trigger: TriggerKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunStepEvent {
    pub project: ProjectId,
    pub workflow: WorkflowSlug,
    pub run: RunNo,
    pub phase: Phase,
    pub step: StepId,
    pub state: StepState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateWaitingEvent {
    pub project: ProjectId,
    pub workflow: WorkflowSlug,
    pub run: RunNo,
    pub step: StepId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunFinishedEvent {
    pub project: ProjectId,
    pub workflow: WorkflowSlug,
    pub run: RunNo,
    pub state: RunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_step: Option<StepId>,
}

macro_rules! workflow_event {
    ($name:ident, $kind:expr) => {
        impl $name {
            pub fn into_event(self) -> NewEvent {
                NewEvent {
                    topic: Topic::project(self.project),
                    kind: $kind.to_owned(),
                    payload: serde_json::to_value(&self).unwrap_or_default(),
                }
            }

            pub fn from_payload(payload: &Value) -> Option<Self> {
                serde_json::from_value(payload.clone()).ok()
            }
        }
    };
}

workflow_event!(WorkflowChangedEvent, WORKFLOW_CHANGED);
workflow_event!(RunStartedEvent, WORKFLOW_RUN_STARTED);
workflow_event!(RunStepEvent, WORKFLOW_RUN_STEP);
workflow_event!(GateWaitingEvent, WORKFLOW_GATE_WAITING);
workflow_event!(RunFinishedEvent, WORKFLOW_RUN_FINISHED);

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &WorkflowCall) -> Exposure {
    match call {
        WorkflowCall::List { .. } => EXPOSE_LIST,
        WorkflowCall::Show { .. } => EXPOSE_SHOW,
        WorkflowCall::Schema => EXPOSE_SCHEMA,
        WorkflowCall::Runs { .. } => EXPOSE_RUNS,
        WorkflowCall::Run { .. } => EXPOSE_RUN,
        WorkflowCall::Validate { .. } => EXPOSE_VALIDATE,
        WorkflowCall::Save { .. } => EXPOSE_SAVE,
        WorkflowCall::Draft { .. } => EXPOSE_DRAFT,
        WorkflowCall::Enable { .. } => EXPOSE_ENABLE,
        WorkflowCall::Disable { .. } => EXPOSE_DISABLE,
        WorkflowCall::Start { .. } => EXPOSE_START,
        WorkflowCall::Stop { .. } => EXPOSE_STOP,
        WorkflowCall::GateDecide { .. } => EXPOSE_GATE_DECIDE,
        WorkflowCall::Delete { .. } => EXPOSE_DELETE,
        WorkflowCall::Templates => EXPOSE_TEMPLATES,
        WorkflowCall::FromTemplate { .. } => EXPOSE_FROM_TEMPLATE,
    }
}

pub fn delete_intent(input: &Value, ctx: &BindCtx) -> super::approval::Intent {
    super::approval::Intent {
        what: format!(
            "Delete workflow \"{}\" in project {}",
            slug_text(input),
            project_of(input, ctx).0
        ),
        targets: vec![
            "its file in .forge-workflows and every run, step state and log it kept".to_owned(),
        ],
        undo: None,
    }
}

pub fn start_intent(input: &Value, ctx: &BindCtx) -> super::approval::Intent {
    let inputs: Vec<String> = input
        .get("inputs")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(Value::as_str)
        .map(|pair| clean(pair, 80))
        .collect();
    let mut targets = vec![
        "steps that deploy, push or reach other systems; a person passes its gates".to_owned(),
    ];
    if !inputs.is_empty() {
        targets.push(format!("inputs {}", inputs.join(", ")));
    }
    super::approval::Intent {
        what: format!(
            "Run workflow \"{}\" in project {}",
            slug_text(input),
            project_of(input, ctx).0
        ),
        targets,
        undo: None,
    }
}

fn workflow_call(call: WorkflowCall) -> Request {
    Request::Workflow { call }
}

fn bad(id: &str, message: impl Into<String>) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: message.into(),
        valid: Vec::new(),
        example: example_of(id),
        next: None,
    }
}

fn example_of(id: &str) -> Option<String> {
    ACTIONS
        .iter()
        .find(|spec| spec.id == id)
        .map(|spec| format!("forge_do(\"{id}\", {})", spec.example))
        .or_else(|| {
            RESOURCES
                .iter()
                .find(|spec| spec.id == id)
                .map(|_| format!("forge_read(\"{id}\", {{\"workflow\": \"release\"}})"))
        })
}

fn project_of(input: &Value, ctx: &BindCtx) -> ProjectId {
    input_project(input).unwrap_or(ctx.project)
}

fn slug_of(input: &Value, id: &str) -> Result<WorkflowSlug, SurfaceError> {
    let text = str_of(input, "workflow").unwrap_or_default().trim();
    WorkflowSlug::try_from(text).map_err(|err| SurfaceError {
        next: Some(format!("forge_read(\"{WORKFLOWS}\") lists the workflows")),
        ..bad(id, err.to_string())
    })
}

fn step_of(input: &Value, id: &str) -> Result<Option<StepId>, SurfaceError> {
    match str_of(input, "step") {
        None => Ok(None),
        Some(text) => StepId::try_from(text.trim())
            .map(Some)
            .map_err(|err| bad(id, err.to_string())),
    }
}

fn run_of(input: &Value) -> Option<RunNo> {
    int_param(input, "run")
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n >= 1)
        .map(RunNo)
}

fn cursor_of(input: &Value) -> Option<u32> {
    int_param(input, "cursor").and_then(|n| u32::try_from(n).ok())
}

fn yaml_of(input: &Value, id: &str) -> Result<String, SurfaceError> {
    let yaml = str_of(input, "yaml").unwrap_or_default();
    if yaml.trim().is_empty() {
        return Err(SurfaceError {
            next: Some(format!(
                "forge_read(\"{WORKFLOW_SCHEMA}\") shows the format"
            )),
            ..bad(id, "`yaml` is empty")
        });
    }
    if yaml.len() > YAML_MAX {
        return Err(bad(
            id,
            format!("a workflow file holds at most {YAML_MAX} bytes"),
        ));
    }
    Ok(yaml.to_owned())
}

fn bind_list(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(workflow_call(WorkflowCall::List {
        project: project_of(params, ctx),
        site: int_param(params, "site").filter(|n| *n >= 1).map(SiteId),
    }))
}

fn bind_show(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(workflow_call(WorkflowCall::Show {
        project: project_of(params, ctx),
        workflow: slug_of(params, WORKFLOW)?,
    }))
}

fn bind_schema(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(workflow_call(WorkflowCall::Schema))
}

fn bind_runs(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(workflow_call(WorkflowCall::Runs {
        project: project_of(params, ctx),
        workflow: slug_of(params, WORKFLOW_RUNS)?,
        cursor: cursor_of(params),
    }))
}

fn bind_run(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(workflow_call(WorkflowCall::Run {
        project: project_of(params, ctx),
        workflow: slug_of(params, WORKFLOW_RUN)?,
        run: run_of(params),
        step: step_of(params, WORKFLOW_RUN)?,
        cursor: cursor_of(params),
    }))
}

fn bind_validate(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(workflow_call(WorkflowCall::Validate {
        project: project_of(input, ctx),
        yaml: yaml_of(input, WORKFLOW_VALIDATE)?,
    }))
}

fn bind_save(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(workflow_call(WorkflowCall::Save {
        project: project_of(input, ctx),
        workflow: slug_of(input, WORKFLOW_SAVE)?,
        yaml: yaml_of(input, WORKFLOW_SAVE)?,
        hash: str_of(input, "hash")
            .map(str::trim)
            .filter(|hash| !hash.is_empty())
            .map(str::to_owned),
    }))
}

fn bind_draft(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let text = str_of(input, "text").unwrap_or_default().trim();
    if text.is_empty() || text.chars().count() > DRAFT_TEXT_MAX {
        return Err(bad(
            WORKFLOW_DRAFT,
            format!("`text` is 1 to {DRAFT_TEXT_MAX} characters"),
        ));
    }
    Ok(workflow_call(WorkflowCall::Draft {
        project: project_of(input, ctx),
        text: text.to_owned(),
    }))
}

fn bind_start(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let mut inputs = BTreeMap::new();
    let items = input
        .get("inputs")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    for item in items {
        let Some((name, value)) = item.as_str().and_then(|pair| pair.split_once('=')) else {
            return Err(bad(
                WORKFLOW_START,
                "`inputs` holds name=value pairs like \"version=1.4.0\"",
            ));
        };
        inputs.insert(name.trim().to_owned(), value.trim().to_owned());
    }
    Ok(workflow_call(WorkflowCall::Start {
        project: project_of(input, ctx),
        workflow: slug_of(input, WORKFLOW_START)?,
        inputs,
        hash: None,
    }))
}

fn bind_stop(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(workflow_call(WorkflowCall::Stop {
        project: project_of(input, ctx),
        workflow: slug_of(input, WORKFLOW_STOP)?,
        run: run_of(input).ok_or_else(|| bad(WORKFLOW_STOP, "`run` is a run number"))?,
    }))
}

fn bind_disable(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(workflow_call(WorkflowCall::Disable {
        project: project_of(input, ctx),
        workflow: slug_of(input, WORKFLOW_DISABLE)?,
    }))
}

fn bind_enable(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let hash = str_of(input, "hash").unwrap_or_default().trim();
    if hash.is_empty() {
        return Err(bad(WORKFLOW_ENABLE, "`hash` is the hash the person saw"));
    }
    Ok(workflow_call(WorkflowCall::Enable {
        project: project_of(input, ctx),
        workflow: slug_of(input, WORKFLOW_ENABLE)?,
        hash: hash.to_owned(),
        rotate_token: input
            .get("rotate_token")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }))
}

fn bind_gate_decide(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let step = step_of(input, WORKFLOW_GATE_DECIDE)?
        .ok_or_else(|| bad(WORKFLOW_GATE_DECIDE, "`step` is the gate's step id"))?;
    Ok(workflow_call(WorkflowCall::GateDecide {
        project: project_of(input, ctx),
        workflow: slug_of(input, WORKFLOW_GATE_DECIDE)?,
        run: run_of(input).ok_or_else(|| bad(WORKFLOW_GATE_DECIDE, "`run` is a run number"))?,
        step,
        pass: input.get("pass").and_then(Value::as_bool).unwrap_or(false),
        note: str_of(input, "note")
            .map(str::trim)
            .filter(|note| !note.is_empty())
            .map(|note| cut(note, 500)),
    }))
}

fn bind_delete(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(workflow_call(WorkflowCall::Delete {
        project: project_of(input, ctx),
        workflow: slug_of(input, WORKFLOW_DELETE)?,
    }))
}

fn bind_templates(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(workflow_call(WorkflowCall::Templates))
}

fn bind_from_template(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let template = str_of(input, "template").unwrap_or_default().trim();
    if template.is_empty() {
        return Err(SurfaceError {
            next: Some(format!(
                "forge_read(\"{WORKFLOW_TEMPLATES}\") lists the templates"
            )),
            ..bad(WORKFLOW_FROM_TEMPLATE, "`template` is a template id")
        });
    }
    let mut values = BTreeMap::new();
    let items = input
        .get("values")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    for item in items {
        let Some((name, value)) = item.as_str().and_then(|pair| pair.split_once('=')) else {
            return Err(bad(
                WORKFLOW_FROM_TEMPLATE,
                "`values` holds name=value pairs like \"test=npm test\"",
            ));
        };
        values.insert(name.trim().to_owned(), value.trim().to_owned());
    }
    Ok(workflow_call(WorkflowCall::FromTemplate {
        project: project_of(input, ctx),
        template: template.to_owned(),
        workflow: slug_of(input, WORKFLOW_FROM_TEMPLATE)?,
        values,
    }))
}

fn clean(text: &str, max_chars: usize) -> String {
    cut(&redact_secrets(text), max_chars)
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

pub fn short_hash(hash: &str) -> String {
    let shown: String = hash.chars().take(HASH_SHOWN).collect();
    if hash.chars().count() > HASH_SHOWN {
        format!("{shown}…")
    } else {
        shown
    }
}

fn class_word(class: Class) -> &'static str {
    match class {
        Class::Read => "read",
        Class::Write => "write",
        Class::External => "external",
        Class::Destructive => "destructive",
        Class::Admin => "admin",
    }
}

fn span(ms: i64) -> String {
    let secs = ms.max(0) / 1_000;
    match secs {
        0..60 => format!("{secs}s"),
        60..3_600 => format!("{}m{:02}s", secs / 60, secs % 60),
        _ => format!("{}h{:02}m", secs / 3_600, (secs % 3_600) / 60),
    }
}

fn triggers_text(kinds: &[TriggerKind]) -> String {
    if kinds.is_empty() {
        return TriggerKind::Manual.as_str().to_owned();
    }
    kinds
        .iter()
        .map(|kind| kind.as_str())
        .collect::<Vec<_>>()
        .join("+")
}

pub fn touches_text(touches: &Touches) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.extend(touches.projects.iter().map(|p| format!("#{}", p.0)));
    parts.extend(touches.sites.iter().map(|s| format!("site {}", s.0)));
    parts.extend(
        touches
            .servers
            .iter()
            .map(|s| format!("server {}", clean(&s.name, 48))),
    );
    parts.extend(
        touches
            .vault
            .iter()
            .map(|v| format!("vault {}", v.as_str())),
    );
    if parts.is_empty() {
        "its own project only".to_owned()
    } else {
        parts.join(", ")
    }
}

fn summary_text(summary: &RunSummary, now: UnixMs) -> String {
    match summary.finished_ms {
        Some(done) => format!(
            "#{} {} {}",
            summary.n.0,
            summary.state,
            span(done.saturating_sub(summary.started_ms))
        ),
        None => match &summary.at_step {
            Some(step) => format!(
                "#{} {} at {step} for {}",
                summary.n.0,
                summary.state,
                age(now, summary.started_ms)
            ),
            None => format!(
                "#{} {} for {}",
                summary.n.0,
                summary.state,
                age(now, summary.started_ms)
            ),
        },
    }
}

fn state_text(row: &WorkflowRow) -> String {
    match (row.state, row.by) {
        (WfState::On, _) => "on".to_owned(),
        (WfState::Off, WfBy::Session(session)) => format!(
            "off · drafted by session #{} · a person turns it on ({TURN_ON_PERSON})",
            session.0
        ),
        (WfState::Off, WfBy::Workflow(workflow)) => format!(
            "off · saved by a step of workflow #{} · a person turns it on ({TURN_ON_PERSON})",
            workflow.0
        ),
        (WfState::Off, WfBy::You | WfBy::Device(_)) => "off".to_owned(),
        (WfState::Changed, _) => {
            format!(
                "changed since a person turned it on · off until a person turns it on again ({TURN_ON_PERSON})"
            )
        }
        (WfState::Invalid, _) => "invalid · off until the YAML is fixed".to_owned(),
    }
}

pub fn row_line(row: &WorkflowRow, now: UnixMs) -> String {
    let mut line = format!(
        "{} \"{}\" · {} · {} · {} · touches {}",
        row.slug,
        clean(&row.name, 80),
        state_text(row),
        class_word(row.class),
        triggers_text(&row.triggers),
        touches_text(&row.touches),
    );
    match &row.last_run {
        Some(last) if last.finished_ms.is_some() => {
            line.push_str(&format!(" · last {}", summary_text(last, now)));
        }
        Some(last) => line.push_str(&format!(" · run {}", summary_text(last, now))),
        None => line.push_str(" · never run"),
    }
    if let Some(next) = row.next_at.filter(|next| *next > now) {
        line.push_str(&format!(" · next in {}", age(next, now)));
    }
    line
}

fn reply_of(id: &str, reply: Reply) -> Result<WorkflowReply, SurfaceError> {
    match reply {
        Reply::Workflow { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

fn slug_text(input: &Value) -> String {
    str_of(input, "workflow")
        .map(|slug| cut(slug.trim(), SLUG_MAX))
        .unwrap_or_default()
}

fn problems_text(problems: &[ProblemRow]) -> String {
    let shown: Vec<String> = problems
        .iter()
        .take(5)
        .map(|p| {
            if p.path.is_empty() {
                clean(&p.why, 200)
            } else {
                format!("{} {}", clean(&p.path, 80), clean(&p.why, 200))
            }
        })
        .collect();
    let rest = if problems.len() > shown.len() {
        "; …"
    } else {
        ""
    };
    if problems.len() == 1 {
        format!("{}{rest}", shown.join("; "))
    } else {
        format!("{} problems: {}{rest}", problems.len(), shown.join("; "))
    }
}

fn refused(id: &str, refusal: WorkflowRefusal, input: &Value) -> SurfaceError {
    let slug = slug_text(input);
    let error = |code, message: String, next: Option<String>| SurfaceError {
        code,
        message,
        valid: Vec::new(),
        example: None,
        next,
    };
    match refusal {
        WorkflowRefusal::NotFound { what, valid } => {
            let next = if what.starts_with("run") || what.starts_with("step") {
                format!("forge_read(\"{WORKFLOW_RUNS}\", {{\"workflow\": \"{slug}\"}})")
            } else if what.starts_with("project") {
                "forge_read(\"projects\")".to_owned()
            } else {
                format!("forge_read(\"{WORKFLOWS}\")")
            };
            SurfaceError {
                valid: valid.into_iter().take(VALID_SHOWN).collect(),
                ..error(
                    SurfaceErrorCode::NotFound,
                    format!("no {}", clean(&what, 160)),
                    Some(next),
                )
            }
        }
        WorkflowRefusal::Invalid { problems } => SurfaceError {
            example: example_of(id),
            ..error(
                SurfaceErrorCode::BadInput,
                problems_text(&problems),
                Some(format!("forge_read(\"{WORKFLOW_SCHEMA}\")")),
            )
        },
        WorkflowRefusal::Stale { hash } => error(
            SurfaceErrorCode::Stale,
            format!(
                "the file changed since you read it (hash {})",
                short_hash(&hash)
            ),
            Some(format!(
                "forge_read(\"{WORKFLOW}\", {{\"workflow\": \"{slug}\"}})"
            )),
        ),
        WorkflowRefusal::NotOn { state } => {
            let why = match state {
                WfState::Changed => "changed since a person turned it on, so it is off",
                WfState::Invalid => "invalid, so it is off",
                WfState::Off | WfState::On => "off",
            };
            error(
                SurfaceErrorCode::NotAllowed,
                format!("workflow \"{slug}\" is {why}; only a person turns it on"),
                Some(format!("ask the user ({TURN_ON_PERSON})")),
            )
        }
        WorkflowRefusal::Busy { run } => error(
            SurfaceErrorCode::Busy,
            format!("run #{} of \"{slug}\" is still running", run.0),
            Some(format!("forge_wait([\"{WORKFLOW_RUN_FINISHED}\"])")),
        ),
        WorkflowRefusal::NoGate { run, waiting } => error(
            SurfaceErrorCode::NotFound,
            match waiting {
                Some(step) => format!(
                    "run #{} is not waiting at that gate; it waits at {step}",
                    run.0
                ),
                None => format!("run #{} is not waiting at a gate", run.0),
            },
            Some(format!(
                "forge_read(\"{WORKFLOW_RUN}\", {{\"workflow\": \"{slug}\", \"run\": {}}})",
                run.0
            )),
        ),
        WorkflowRefusal::OutsideTouches { what } => error(
            SurfaceErrorCode::NeedsGrant,
            format!(
                "touches {}, outside your project; saving it needs the workspace write grant",
                clean(&what, 120)
            ),
            Some("ask the user (Settings › Permissions)".to_owned()),
        ),
        WorkflowRefusal::Unavailable { reason } => {
            error(SurfaceErrorCode::Unavailable, clean(&reason, 240), None)
        }
    }
}

fn fit(header: Vec<String>, lines: &[String], footer: Vec<String>) -> (String, usize) {
    let fixed: usize = header.iter().chain(&footer).map(|l| l.len() + 1).sum();
    let room = TEXT_CAP_BYTES.saturating_sub(MORE_LINE_BYTES + fixed);
    let mut used = 0usize;
    let mut shown = 0usize;
    for line in lines {
        if used + line.len() + 1 > room {
            break;
        }
        used += line.len() + 1;
        shown += 1;
    }
    let mut all = header;
    all.extend(lines.iter().take(shown).cloned());
    all.extend(footer);
    (all.join("\n"), shown)
}

fn fenced_lines(source: &str, lines: &[String]) -> Vec<String> {
    if lines.is_empty() {
        return Vec::new();
    }
    let mut out = vec![untrusted_begin(source).trim_end().to_owned()];
    out.extend(lines.iter().map(|line| quote_line(line)));
    out.push(untrusted_end(source).trim_end().to_owned());
    out
}

fn more_hint(id: &str, params: &Value, cursor: u32) -> String {
    let mut map = params.as_object().cloned().unwrap_or_default();
    map.remove("format");
    map.insert("cursor".to_owned(), json!(cursor));
    format!("forge_read(\"{id}\", {})", Value::Object(map))
}

fn page_of(text: &str, cursor: usize, max: usize) -> (&str, Option<u32>) {
    let mut start = cursor.min(text.len());
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (start + max).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let more = (end < text.len()).then(|| u32::try_from(end).unwrap_or(u32::MAX));
    (&text[start..end], more)
}

fn render_list(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    match reply_of(WORKFLOWS, reply)? {
        WorkflowReply::List { rows } => {
            let project = input_project(params)
                .or(ctx.only_project)
                .map_or(0, |p| p.0);
            if rows.is_empty() {
                let text = format!(
                    "no workflows in project {project} yet · forge_read(\"{WORKFLOW_SCHEMA}\"), then forge_do(\"{WORKFLOW_SAVE}\", …); a saved workflow stays off until a person turns it on"
                );
                return Ok(read_outcome(text, json!({"rows": []}), params, ctx, None));
            }
            let lines: Vec<String> = rows.iter().map(|row| row_line(row, ctx.now_ms)).collect();
            let header = vec![format!(
                "{} in project {project}",
                plural(rows.len(), "workflow")
            )];
            let (text, shown) = fit(header, &lines, Vec::new());
            let text = if shown < lines.len() {
                format!("{text}\n… {} more", lines.len() - shown)
            } else {
                text
            };
            Ok(read_outcome(text, json!({"rows": rows}), params, ctx, None))
        }
        WorkflowReply::Refused(refusal) => Err(refused(WORKFLOWS, refusal, params)),
        _ => Err(unexpected_reply(WORKFLOWS)),
    }
}

fn step_line(n: usize, step: &StepRow) -> String {
    format!(
        "{n} {} {} · {} · \"{}\"",
        step.id,
        step.kind,
        class_word(step.class),
        clean(&step.what, 100)
    )
}

fn render_show(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    match reply_of(WORKFLOW, reply)? {
        WorkflowReply::Show(view) => {
            let view: WorkflowView = *view;
            let slug = view.row.slug.to_string();
            let mut header = vec![
                row_line(&view.row, ctx.now_ms),
                format!(
                    "hash {} · pass it to {WORKFLOW_SAVE} and a person passes it to {WORKFLOW_ENABLE}",
                    view.row.hash
                ),
            ];
            let data = json!({
                "row": view.row,
                "steps": view.steps,
                "rollback": view.rollback,
                "inputs": view.inputs,
                "problems": view.problems,
                "warnings": view.warnings,
            });
            if params.get("yaml").and_then(Value::as_bool).unwrap_or(false) {
                let cursor = cursor_of(params).unwrap_or(0) as usize;
                let (page, more) = page_of(&view.yaml, cursor, YAML_PAGE_BYTES);
                let mut text = header.join("\n");
                text.push('\n');
                text.push_str(&fence_untrusted(WORKFLOW_SOURCE, page));
                let more = more.map(|at| more_hint(WORKFLOW, params, at));
                if let Some(hint) = &more {
                    text.push_str(&format!("more: {hint}"));
                }
                return Ok(read_outcome(text, data, params, ctx, more));
            }
            if !view.inputs.is_empty() {
                header.push(format!(
                    "inputs: {}",
                    view.inputs
                        .iter()
                        .map(|(name, required)| if *required {
                            format!("{name} (required)")
                        } else {
                            name.clone()
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if !view.problems.is_empty() {
                header.push(format!(
                    "problems: {} · forge_read(\"{WORKFLOW_SCHEMA}\")",
                    problems_text(&view.problems)
                ));
            }
            for warning in &view.warnings {
                header.push(format!("warning: {}", clean(warning, 200)));
            }
            let mut lines: Vec<String> = view
                .steps
                .iter()
                .enumerate()
                .map(|(i, step)| step_line(i + 1, step))
                .collect();
            if let Some((after, steps)) = &view.rollback {
                lines.push(format!(
                    "rollback after {after}: {}",
                    steps
                        .iter()
                        .map(|step| format!("{} {}", step.id, step.kind))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            let lines = fenced_lines(WORKFLOW_SOURCE, &lines);
            let footer = vec![format!(
                "the YAML: forge_read(\"{WORKFLOW}\", {{\"workflow\": \"{slug}\", \"yaml\": true}})"
            )];
            let (text, _) = fit(header, &lines, footer);
            Ok(read_outcome(text, data, params, ctx, None))
        }
        WorkflowReply::Refused(refusal) => Err(refused(WORKFLOW, refusal, params)),
        _ => Err(unexpected_reply(WORKFLOW)),
    }
}

fn render_schema(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    match reply_of(WORKFLOW_SCHEMA, reply)? {
        WorkflowReply::Schema { text } => Ok(read_outcome(
            text.clone(),
            json!({"text": text}),
            params,
            ctx,
            None,
        )),
        WorkflowReply::Refused(refusal) => Err(refused(WORKFLOW_SCHEMA, refusal, params)),
        _ => Err(unexpected_reply(WORKFLOW_SCHEMA)),
    }
}

fn who(by: WfBy) -> String {
    match by {
        WfBy::You => "by you".to_owned(),
        WfBy::Session(session) => format!("by session #{}", session.0),
        WfBy::Workflow(workflow) => format!("by a step of workflow #{}", workflow.0),
        WfBy::Device(device) => format!("by you from phone #{}", device.0),
    }
}

fn run_line(summary: &RunSummary, now: UnixMs) -> String {
    format!(
        "{} · {} · {} · {} ago",
        summary_text(summary, now),
        summary.trigger,
        who(summary.by),
        age(now, summary.started_ms)
    )
}

fn render_runs(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    match reply_of(WORKFLOW_RUNS, reply)? {
        WorkflowReply::Runs(RunsPage { rows, more }) => {
            let slug = slug_text(params);
            if rows.is_empty() {
                let text = format!(
                    "\"{slug}\" has no runs yet · forge_do(\"{WORKFLOW_START}\", {{\"workflow\": \"{slug}\"}})"
                );
                return Ok(read_outcome(text, json!({"rows": []}), params, ctx, None));
            }
            let lines: Vec<String> = rows.iter().map(|row| run_line(row, ctx.now_ms)).collect();
            let header = vec![format!("runs of \"{slug}\", newest first")];
            let more = more.map(|cursor| more_hint(WORKFLOW_RUNS, params, cursor));
            let footer = more.iter().map(|hint| format!("more: {hint}")).collect();
            let (text, _) = fit(header, &lines, footer);
            Ok(read_outcome(
                text,
                json!({"rows": rows, "more": more}),
                params,
                ctx,
                more,
            ))
        }
        WorkflowReply::Refused(refusal) => Err(refused(WORKFLOW_RUNS, refusal, params)),
        _ => Err(unexpected_reply(WORKFLOW_RUNS)),
    }
}

fn run_step_line(step: &RunStepRow) -> String {
    let mut line = format!("{} {} {} · {}", step.phase, step.id, step.kind, step.state);
    if let Some(ms) = step.ms {
        line.push_str(&format!(
            " · {}",
            span(i64::try_from(ms).unwrap_or(i64::MAX))
        ));
    }
    if let Some(by) = step.decided_by {
        line.push_str(&format!(" · decided {}", who(by)));
    }
    if !step.note.is_empty() {
        line.push_str(&format!(" · {}", clean(&step.note, 160)));
    }
    line
}

fn render_run(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    match reply_of(WORKFLOW_RUN, reply)? {
        WorkflowReply::Run(view) => {
            let view: RunView = *view;
            let slug = slug_text(params);
            let mut header = vec![format!(
                "run {} of \"{slug}\" · {} · {}",
                summary_text(&view.summary, ctx.now_ms),
                view.summary.trigger,
                who(view.summary.by)
            )];
            if let Some(session) = view.session {
                header.push(format!("run session #{}", session.0));
            }
            let mut lines: Vec<String> = Vec::new();
            if !view.note.is_empty() {
                lines.push(format!("note: {}", clean(&view.note, 200)));
            }
            lines.extend(view.steps.iter().map(run_step_line));
            let mut footer: Vec<String> = Vec::new();
            if let Some(gate) = &view.gate {
                footer.push(format!(
                    "waiting at gate {} for {} · only a person can pass it ({GATE_PERSON})",
                    gate.step,
                    age(ctx.now_ms, gate.since_ms)
                ));
                footer.extend(fenced_lines(WORKFLOW_SOURCE, &[clean(&gate.message, 300)]));
            }
            let mut more = None;
            if let Some(log) = &view.log {
                footer.push(format!("log tail of {}:", log.step));
                let body = redact_secrets(&log.text);
                footer.extend(
                    fence_untrusted(OUTPUT_SOURCE, &body)
                        .lines()
                        .map(str::to_owned),
                );
                more = log
                    .more
                    .map(|cursor| more_hint(WORKFLOW_RUN, params, cursor));
                if let Some(hint) = &more {
                    footer.push(format!("more: {hint}"));
                }
            }
            let lines = fenced_lines(WORKFLOW_SOURCE, &lines);
            let (text, _) = fit(header, &lines, footer);
            let data = json!({
                "summary": view.summary,
                "note": view.note,
                "session": view.session,
                "steps": view.steps,
                "gate": view.gate,
                "log": view.log.map(|log| json!({"step": log.step, "text": redact_secrets(&log.text), "more": log.more})),
            });
            Ok(read_outcome(text, data, params, ctx, more))
        }
        WorkflowReply::Refused(refusal) => Err(refused(WORKFLOW_RUN, refusal, params)),
        _ => Err(unexpected_reply(WORKFLOW_RUN)),
    }
}

fn render_validate(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(WORKFLOW_VALIDATE, reply)? {
        WorkflowReply::Validated(view) => {
            let ValidationView {
                ok,
                class,
                touches,
                problems,
                warnings,
                hash,
            } = view;
            let mut text = if ok {
                format!(
                    "valid · class {} · touches {} · hash {}",
                    class.map_or("read", class_word),
                    touches
                        .as_ref()
                        .map_or_else(|| "its own project only".to_owned(), touches_text),
                    short_hash(&hash)
                )
            } else {
                format!(
                    "not valid · {} · forge_read(\"{WORKFLOW_SCHEMA}\")",
                    problems_text(&problems)
                )
            };
            for warning in &warnings {
                text.push_str(&format!("\nwarning: {}", clean(warning, 200)));
            }
            if ok {
                text.push_str(&format!(
                    "\nsave it: forge_do(\"{WORKFLOW_SAVE}\", {{\"workflow\": \"<slug>\", \"yaml\": …}}); it stays off until a person turns it on"
                ));
            }
            Ok(ActOutcome {
                text,
                data: json!({
                    "ok": ok,
                    "class": class,
                    "touches": touches,
                    "problems": problems,
                    "warnings": warnings,
                    "hash": hash,
                }),
                undo: None,
            })
        }
        WorkflowReply::Refused(refusal) => Err(refused(WORKFLOW_VALIDATE, refusal, input)),
        _ => Err(unexpected_reply(WORKFLOW_VALIDATE)),
    }
}

fn render_templates(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    match reply_of(WORKFLOW_TEMPLATES, reply)? {
        WorkflowReply::Templates { rows } => {
            let lines: Vec<String> = rows
                .iter()
                .map(|row| {
                    let needs: Vec<String> = row
                        .needs
                        .iter()
                        .map(|need| {
                            if need.default.is_empty() {
                                format!("{} ({})", need.key, need.label)
                            } else {
                                format!("{} (default {})", need.key, need.default)
                            }
                        })
                        .collect();
                    format!(
                        "{} \"{}\" · {} · values: {}",
                        row.id,
                        row.title,
                        row.blurb,
                        needs.join(", ")
                    )
                })
                .collect();
            let footer = vec![format!(
                "save one: forge_do(\"{WORKFLOW_FROM_TEMPLATE}\", …); it stays off until a person turns it on"
            )];
            let (text, _) = fit(vec![plural(rows.len(), "template")], &lines, footer);
            Ok(read_outcome(text, json!({"rows": rows}), params, ctx, None))
        }
        WorkflowReply::Refused(refusal) => Err(refused(WORKFLOW_TEMPLATES, refusal, params)),
        _ => Err(unexpected_reply(WORKFLOW_TEMPLATES)),
    }
}

fn render_from_template(
    reply: Reply,
    input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    render_saved(WORKFLOW_FROM_TEMPLATE, reply, input, ctx)
}

fn render_save(reply: Reply, input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    render_saved(WORKFLOW_SAVE, reply, input, ctx)
}

fn render_saved(
    id: &str,
    reply: Reply,
    input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(id, reply)? {
        WorkflowReply::Saved { row } => {
            let tail = match (row.state, ctx.caller) {
                (WfState::On, _) => "on (unchanged content)".to_owned(),
                (_, Some(_)) => "off · a person reviews and turns it on".to_owned(),
                (_, None) => format!("off · turn it on in {TURN_ON_PERSON}"),
            };
            Ok(ActOutcome {
                text: format!(
                    "saved {} (hash {}) · class {} · {tail}",
                    row.slug,
                    short_hash(&row.hash),
                    class_word(row.class)
                ),
                data: json!({"row": row}),
                undo: None,
            })
        }
        WorkflowReply::Refused(refusal) => Err(refused(id, refusal, input)),
        _ => Err(unexpected_reply(id)),
    }
}

fn render_draft(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match reply_of(WORKFLOW_DRAFT, reply)? {
        WorkflowReply::Drafted { card } => Ok(ActOutcome {
            text: format!(
                "drafting in Planner card #{} · its agent validates and saves the workflow, which stays off until a person turns it on · forge_wait([\"{WORKFLOW_CHANGED}\"])",
                card.0
            ),
            data: json!({"card": card.0}),
            undo: None,
        }),
        WorkflowReply::Refused(refusal) => Err(refused(WORKFLOW_DRAFT, refusal, input)),
        _ => Err(unexpected_reply(WORKFLOW_DRAFT)),
    }
}

fn render_start(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match reply_of(WORKFLOW_START, reply)? {
        WorkflowReply::Started { run } => Ok(ActOutcome {
            text: format!(
                "run #{} started · forge_wait([\"{WORKFLOW_RUN_FINISHED}\"])",
                run.0
            ),
            data: json!({"workflow": slug_text(input), "run": run.0}),
            undo: None,
        }),
        WorkflowReply::Refused(refusal) => Err(refused(WORKFLOW_START, refusal, input)),
        _ => Err(unexpected_reply(WORKFLOW_START)),
    }
}

fn render_stop(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match reply_of(WORKFLOW_STOP, reply)? {
        WorkflowReply::Stopped { run } => Ok(ActOutcome {
            text: format!(
                "stopping run #{} of \"{}\" · forge_wait([\"{WORKFLOW_RUN_FINISHED}\"])",
                run.0,
                slug_text(input)
            ),
            data: json!({"run": run.0}),
            undo: None,
        }),
        WorkflowReply::Refused(refusal) => Err(refused(WORKFLOW_STOP, refusal, input)),
        _ => Err(unexpected_reply(WORKFLOW_STOP)),
    }
}

fn render_disable(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(WORKFLOW_DISABLE, reply)? {
        WorkflowReply::Disabled { row } => Ok(ActOutcome {
            text: format!(
                "turned {} off · its triggers stop; only a person turns it on again ({TURN_ON_PERSON})",
                row.slug
            ),
            data: json!({"row": row}),
            undo: None,
        }),
        WorkflowReply::Refused(refusal) => Err(refused(WORKFLOW_DISABLE, refusal, input)),
        _ => Err(unexpected_reply(WORKFLOW_DISABLE)),
    }
}

fn render_enable(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(WORKFLOW_ENABLE, reply)? {
        WorkflowReply::Enabled { row, hook_token } => {
            let mut text = format!(
                "turned {} on · approved hash {} · triggers {}",
                row.slug,
                short_hash(&row.hash),
                triggers_text(&row.triggers)
            );
            let mut data = json!({"row": row});
            if let Some(token) = hook_token {
                text.push_str(" · a new webhook token is in data.hook_token, shown this once");
                if let Some(map) = data.as_object_mut() {
                    map.insert("hook_token".to_owned(), json!(token.expose()));
                }
            }
            Ok(ActOutcome {
                text,
                data,
                undo: None,
            })
        }
        WorkflowReply::Refused(refusal) => Err(refused(WORKFLOW_ENABLE, refusal, input)),
        _ => Err(unexpected_reply(WORKFLOW_ENABLE)),
    }
}

fn render_gate_decide(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(WORKFLOW_GATE_DECIDE, reply)? {
        WorkflowReply::GateDecided { run, step, pass } => Ok(ActOutcome {
            text: if pass {
                format!("passed gate {step} of run #{} · the run goes on", run.0)
            } else {
                format!("failed gate {step} of run #{} · the run stops", run.0)
            },
            data: json!({"run": run.0, "step": step, "pass": pass}),
            undo: None,
        }),
        WorkflowReply::Refused(refusal) => Err(refused(WORKFLOW_GATE_DECIDE, refusal, input)),
        _ => Err(unexpected_reply(WORKFLOW_GATE_DECIDE)),
    }
}

fn render_delete(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(WORKFLOW_DELETE, reply)? {
        WorkflowReply::Deleted { runs } => Ok(ActOutcome {
            text: format!(
                "deleted \"{}\": its file and {}",
                slug_text(input),
                plural(runs as usize, "run")
            ),
            data: json!({"runs": runs}),
            undo: None,
        }),
        WorkflowReply::Refused(refusal) => Err(refused(WORKFLOW_DELETE, refusal, input)),
        _ => Err(unexpected_reply(WORKFLOW_DELETE)),
    }
}

fn render_run_started(event: &Event) -> Option<String> {
    let started = RunStartedEvent::from_payload(&event.payload)?;
    Some(format!(
        "run #{} of {} started by {} · forge_read(\"{WORKFLOW_RUN}\", {{\"workflow\": \"{}\", \"run\": {}}})",
        started.run.0, started.workflow, started.trigger, started.workflow, started.run.0
    ))
}

fn render_run_step(event: &Event) -> Option<String> {
    let step = RunStepEvent::from_payload(&event.payload)?;
    Some(format!(
        "run #{} of {}: {} step {} {}",
        step.run.0, step.workflow, step.phase, step.step, step.state
    ))
}

fn render_gate_waiting(event: &Event) -> Option<String> {
    let gate = GateWaitingEvent::from_payload(&event.payload)?;
    Some(format!(
        "run #{} of {} waits at gate {} · only a person can pass it ({GATE_PERSON})",
        gate.run.0, gate.workflow, gate.step
    ))
}

fn render_run_finished(event: &Event) -> Option<String> {
    let finished = RunFinishedEvent::from_payload(&event.payload)?;
    Some(match finished.failed_step {
        Some(step) => format!(
            "run #{} of {} {} at {step}",
            finished.run.0, finished.workflow, finished.state
        ),
        None => format!(
            "run #{} of {} {}",
            finished.run.0, finished.workflow, finished.state
        ),
    })
}

fn render_changed(event: &Event) -> Option<String> {
    let changed = WorkflowChangedEvent::from_payload(&event.payload)?;
    let what = match changed.change {
        WorkflowChange::Saved => "was saved (off until a person turns it on)",
        WorkflowChange::Enabled => "was turned on",
        WorkflowChange::Disabled => "was turned off",
        WorkflowChange::Changed => "changed on disk and is off until a person turns it on again",
        WorkflowChange::Deleted => "was deleted",
    };
    Some(format!(
        "workflow {} in project {} {what} {}",
        changed.workflow,
        changed.project.0,
        who(changed.by)
    ))
}
