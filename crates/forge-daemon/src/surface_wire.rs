use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use forge_core::agent::AgentMode;
use forge_core::browser::TabOwner;
use forge_core::hydra::{HeadRecord, McpCap, McpScope};
use forge_core::ipc::{IpcError, IpcErrorCode, PersonTarget, Reply, Request};
use forge_core::ipc_artifacts::ArtifactCall;
use forge_core::ipc_browser::{BrowserAdmin, BrowserRequest, BrowserResponse, BrowserServiceReply};
use forge_core::ipc_evidence::EvidenceCall;
use forge_core::ipc_m8::PlannerCall;
use forge_core::ipc_plugins::{PluginCall, PluginId, PluginReply};
use forge_core::ipc_remote::{AbilitySet, DeviceId};
use forge_core::ipc_repo::{RepoRequest, StageOp};
use forge_core::ipc_seo::{SeoCall, SiteId};
use forge_core::ipc_session::SessionCall;
use forge_core::ipc_term::{TermInfo, TermReply, TermRequest};
use forge_core::ipc_workflow::{RunNo, Touches, WfState, WorkflowCall, WorkflowId, WorkflowSlug};
use forge_core::remote_policy;
use forge_core::settings::ASK_BY_SETTING;
use forge_core::surface::approval::{
    self, APPROVAL_DECIDED, ApprovalCall, ApprovalId, ApprovalRefusal, ApprovalReply, ApprovalView,
    Asker, FEATURE as APPROVALS_FEATURE,
};
use forge_core::surface::brain::{
    BRAIN_DELETE, BRAIN_KEEP, BRAIN_LEARNING, BRAIN_REFUSE, BRAIN_SWITCH,
};
use forge_core::surface::careful::HIS_ADMIN;
use forge_core::surface::catalogue::{input_project, validate_act, validate_read};
use forge_core::surface::grants::{
    APPROVAL_RULE_ADD, APPROVAL_RULE_REMOVE, FEATURE as PERMISSIONS_FEATURE, GRANT_LEADS_SET,
    GRANT_SET,
};
use forge_core::surface::handoff::SESSION_FORK;
use forge_core::surface::owned_schema::OwnedSchemaError;
use forge_core::surface::plugins::{
    CLASS_FROM_PLUGIN, DynamicAction, EntryRef, PAGE as PLUGINS_PAGE, PLUGIN_INVOKE, is_dynamic_id,
    redact_secrets, teach as plugin_teach, unknown_entry,
};
use forge_core::surface::projects::{ACTIVITY_CHANGED, PROJECT_ACTIVITY};
use forge_core::surface::question::{SESSION_ANSWER, SESSION_QUESTION_SKIP};
use forge_core::surface::remote::{
    APP_WIDE_EVENTS, FEATURE as REMOTE_FEATURE, PEOPLE_ONLY as PEOPLE_ONLY_REMOTE,
    phone_ability_off, phone_approve_off, phone_class, phone_never,
};
use forge_core::surface::repo::REPO_DISCARD;
use forge_core::surface::sessions::{SESSION_INTERRUPT, SESSION_REWIND, SESSION_TURN_ENDED};
use forge_core::surface::settings::SETTINGS_SET;
use forge_core::surface::workflows::{
    PEOPLE_ONLY as PEOPLE_ONLY_WORKFLOWS, WORKFLOW_ENABLE, WORKFLOW_START,
};
use forge_core::surface::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, Exposure, ReadOutcome, RenderCtx, Schema,
    SchemaViolation, Scope, SurfaceError, SurfaceErrorCode, Target, TargetSession, WaitOutcome,
    catalogue, exposure, request_target,
};
use forge_core::views_m8::GrantValue;
use forge_core::{Event, EventSeq, ProjectId, SessionId, Topic, now_ms};
use forge_store::StoreError;
use forge_store::WorkflowRecord;

use crate::alone_wire::Gate;
use crate::approvals::{Answer, Ask, AskFor};
use crate::his_rules::CAREFUL;
use crate::hub::blocking;
use crate::hydra_wire::McpCaps;
use crate::plugins_wire::PluginsPort;
use crate::server::{ConnectionState, Shared, handle_request};
use crate::terminal_wire::Pass;

pub(crate) const MAX_WAIT_S: u32 = crate::turns::MAX_WAIT_S;
const MAX_WAIT_LINES: usize = 20;
const MAX_CROSS_SESSION: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceGrant {
    None,
    Read,
    Write,
    All,
    Assistant,
}

impl WorkspaceGrant {
    fn of(value: GrantValue) -> Self {
        match value {
            GrantValue::Read => WorkspaceGrant::Read,
            GrantValue::Write => WorkspaceGrant::Write,
            GrantValue::None | GrantValue::Project => WorkspaceGrant::None,
        }
    }

    fn allows(self, class: Class) -> bool {
        match self {
            WorkspaceGrant::None => false,
            WorkspaceGrant::Read => class == Class::Read,
            WorkspaceGrant::Write => matches!(class, Class::Read | Class::Write),
            WorkspaceGrant::All | WorkspaceGrant::Assistant => class != Class::Admin,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkflowCaller {
    pub(crate) run: RunNo,
    pub(crate) workflow: WorkflowId,
    pub(crate) project: ProjectId,
    pub(crate) touches: Touches,
    pub(crate) ceiling: Class,
}

impl WorkflowCaller {
    pub(crate) fn for_run(row: &WorkflowRecord, run: RunNo) -> Self {
        WorkflowCaller {
            run,
            workflow: row.id,
            project: row.project,
            touches: row.touches.clone(),
            ceiling: row.class,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeviceCaller {
    pub(crate) device: DeviceId,
    pub(crate) abilities: AbilitySet,
}

pub(crate) enum Caller {
    User,
    Agent {
        session: SessionId,
        project: ProjectId,
        scope: McpScope,
        grant: WorkspaceGrant,
    },
    Workflow(WorkflowCaller),
    Device(DeviceCaller),
}

impl Caller {
    fn session(&self) -> Option<SessionId> {
        match self {
            Caller::User | Caller::Workflow(_) | Caller::Device(_) => None,
            Caller::Agent { session, .. } => Some(*session),
        }
    }

    fn project(&self) -> Option<ProjectId> {
        match self {
            Caller::User | Caller::Device(_) => None,
            Caller::Agent { project, .. } => Some(*project),
            Caller::Workflow(who) => Some(who.project),
        }
    }
}

pub(crate) const DEVICE_DECIDE: &str = "approval.decide";
pub(crate) const DEVICE_ACTED: &str = "remote.device.acted";
const DEVICE_NEVER_APPROVES: &[&str] = &[
    "settings",
    PERMISSIONS_FEATURE,
    APPROVALS_FEATURE,
    REMOTE_FEATURE,
    "mcp",
    "vault",
];

pub(crate) fn device_gate(who: &DeviceCaller, id: &str) -> Result<(), SurfaceError> {
    let Some(ability) = remote_policy::ability_for(id) else {
        return Err(phone_never(id));
    };
    if who.abilities.contains(ability) {
        Ok(())
    } else {
        Err(phone_ability_off(id, ability))
    }
}

pub(crate) fn device_class(id: &str, class: Class) -> Result<Class, SurfaceError> {
    match class {
        Class::Read | Class::Write => Ok(class),
        Class::Admin if remote_policy::ADMIN_ALLOWED.contains(&id) => Ok(Class::Write),
        Class::External | Class::Destructive | Class::Admin => Err(phone_class(id, class)),
    }
}

fn device_reach(target: Target, facts: &Facts) -> Result<(), SurfaceError> {
    match (target, facts) {
        (Target::None | Target::Project(_), _)
        | (Target::Session(_), Facts::Session(Some(_)))
        | (Target::Terminal(_), Facts::Terminal(Some(_)))
        | (Target::Tab(_), Facts::Tab(Some(_)))
        | (Target::Head { .. }, Facts::Head(Some(_)))
        | (Target::Site(_), Facts::Site(Some(_))) => Ok(()),
        (Target::NewProject, _) => Err(phone_never("project.open")),
        (Target::Session(session), _) => Err(no_session(session)),
        (Target::Terminal(terminal), _) => Err(not_found(
            format!("no terminal #{}", terminal.0),
            Some("forge_read(\"terminals\") lists a project's terminals"),
        )),
        (Target::Tab(tab), _) => Err(not_found(format!("no tab #{}", tab.0), None)),
        (Target::Head { head, .. }, _) => Err(not_found(format!("no head #{}", head.0), None)),
        (Target::Site(site), _) => Err(not_found(
            format!("no site {}", site.0),
            Some("forge_read(\"seo.sites\") lists the sites"),
        )),
    }
}

async fn device_project(shared: &Shared, project: ProjectId) -> Result<(), SurfaceError> {
    if project == ProjectId(0) {
        return Ok(());
    }
    let projects = blocking(&shared.store, |s| s.projects())
        .await
        .map_err(|err| internal(&err))?;
    if projects.iter().any(|known| known.id == project) {
        Ok(())
    } else {
        Err(not_found(
            format!("no project #{}", project.0),
            Some("forge_read(\"projects\") lists the projects"),
        ))
    }
}

async fn phone_may_start(
    shared: &Shared,
    project: Option<ProjectId>,
    input: &serde_json::Value,
) -> Result<(), SurfaceError> {
    let refused = || SurfaceError {
        next: Some("start it on the desktop in Automations".to_owned()),
        ..refuse(
            SurfaceErrorCode::NotAllowed,
            "a phone starts only site workflows (SEO bots) of class write or less that a person turned on",
        )
    };
    let Some(project) = project else {
        return Err(missing_project(
            WORKFLOW_START,
            &Schema::EMPTY,
            format!("{{\"project\": 1, \"workflow\": \"seo-bot\"}} for {WORKFLOW_START}"),
        ));
    };
    let text = input
        .get("workflow")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let slug = WorkflowSlug::try_from(text)
        .map_err(|err| refuse(SurfaceErrorCode::BadInput, err.to_string()))?;
    let row = blocking(&shared.store, move |s| s.workflow(project, &slug))
        .await
        .map_err(|err| internal(&err))?
        .ok_or_else(|| {
            not_found(
                format!("no workflow \"{text}\" in project {}", project.0),
                Some("forge_read(\"workflows\") lists this project's workflows"),
            )
        })?;
    if row.touches.sites.is_empty() || row.class > Class::Write || row.state() != WfState::On {
        return Err(refused());
    }
    Ok(())
}

fn phone_may_decide(view: &ApprovalView) -> Result<(), SurfaceError> {
    let feature = catalogue()
        .action(&view.action)
        .map(|spec| spec.feature)
        .ok();
    let never = view.class == Class::Admin
        || approval::sets_forge_up(&view.action)
        || view.action.starts_with("remote.")
        || feature.is_some_and(|feature| DEVICE_NEVER_APPROVES.contains(&feature));
    if never {
        return Err(SurfaceError {
            next: Some("decide it on the desktop".to_owned()),
            ..refuse(
                SurfaceErrorCode::NotAllowed,
                format!(
                    "approval #{} asks for `{}`; a phone never approves settings, Forge setup, permissions, rules, MCP, the Vault or remote access",
                    view.id.0, view.action
                ),
            )
        });
    }
    Ok(())
}

async fn device_record(shared: &Shared, device: DeviceId, id: &str, ok: bool) {
    let event = forge_core::NewEvent {
        topic: Topic::daemon(),
        kind: DEVICE_ACTED.to_owned(),
        payload: serde_json::json!({ "by": format!("device:{}", device.0), "id": id, "ok": ok }),
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, device = device.0, "a phone's action could not be recorded");
    }
}

async fn device_run(
    shared: &Shared,
    connection: &ConnectionState,
    device: DeviceId,
    typed: Request,
    expected: Exposure,
    id: &str,
) -> Result<Reply, SurfaceError> {
    let reply = DEVICE_ACTOR
        .scope(
            Some(device),
            run_typed(shared, connection, None, typed, expected, id),
        )
        .await;
    device_record(shared, device, id, reply.is_ok()).await;
    reply
}

fn device_missing(id: &str, schema: &Schema, scope: Scope, verb: &str) -> SurfaceError {
    if scope == Scope::Session || schema.props.iter().any(|prop| prop.name == "session") {
        missing_session(id, schema, verb)
    } else {
        missing_project(id, schema, format!("{verb}(\"{id}\", {{\"project\": 1}})"))
    }
}

pub(crate) async fn read_as_device(
    shared: &Shared,
    who: DeviceCaller,
    id: &str,
    params: serde_json::Value,
) -> Result<ReadOutcome, SurfaceError> {
    device_gate(&who, id)?;
    let spec = catalogue().resource(id)?;
    validate_read(spec, &params)?;
    let device = who.device;
    let caller = Caller::Device(who);
    let session = prefetch_session(shared, &caller, &params, None, spec.scope, Class::Read).await?;
    let target = input_project(&params).or(session.as_ref().map(|found| found.row.session.project));
    let grant = authorize(&caller, Class::Read, spec.scope, target, false, || {
        device_missing(spec.id, &spec.params, spec.scope, "read")
    })?;
    device_project(shared, grant.project).await?;
    let ctx = bind_ctx(shared, &caller, &grant, session).await?;
    let typed = (spec.bind)(&params, &ctx)?;
    let connection = ConnectionState::default();
    check_target(
        shared,
        &connection,
        &caller,
        Class::Read,
        &grant,
        &ctx,
        &typed,
    )
    .await?;
    let reply = DEVICE_ACTOR
        .scope(
            Some(device),
            run_typed(
                shared,
                &connection,
                None,
                typed,
                Exposure::Resource(spec.id),
                spec.id,
            ),
        )
        .await?;
    let render = RenderCtx {
        now_ms: now_ms(),
        rev: rev(shared).await,
        only_project: None,
        caller: None,
    };
    let outcome = (spec.render)(reply, &params, &render)?;
    Ok(ReadOutcome {
        text: redact_secrets(&outcome.text),
        data: redact_value(outcome.data),
        more: outcome.more.as_deref().map(redact_secrets),
        rev: outcome.rev,
    })
}

pub(crate) fn phone_marked(name: Option<&str>, text: &str) -> String {
    let name: String = name
        .unwrap_or("")
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '[' | ']' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(40)
        .collect();
    let name = if name.trim().is_empty() {
        "a paired phone".to_owned()
    } else {
        format!("phone \u{201c}{}\u{201d}", name.trim())
    };
    format!("[sent from {name}] {text}")
}

async fn mark_from_phone(
    shared: &Shared,
    device: DeviceId,
    mut input: serde_json::Value,
) -> serde_json::Value {
    let name = blocking(&shared.store, move |s| s.device(device))
        .await
        .ok()
        .flatten()
        .map(|record| record.name);
    if let Some(text) = input.get_mut("text")
        && let Some(said) = text.as_str()
    {
        *text = serde_json::Value::String(phone_marked(name.as_deref(), said));
    }
    input
}

pub(crate) fn redact_value(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(text) => serde_json::Value::String(redact_secrets(&text)),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(redact_value).collect())
        }
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.into_iter()
                .map(|(key, value)| (key, redact_value(value)))
                .collect(),
        ),
        other => other,
    }
}

pub(crate) async fn act_as_device(
    shared: &Shared,
    who: DeviceCaller,
    id: &str,
    input: serde_json::Value,
) -> Result<ActOutcome, SurfaceError> {
    device_gate(&who, id)?;
    if let Some((field, ability)) = remote_policy::input_needs(id, &input, &who.abilities) {
        return Err(phone_ability_off(&format!("{id}.{field}"), ability));
    }
    let spec = catalogue().action(id)?;
    validate_act(spec, &input)?;
    let input = if spec.id == "session.send" {
        mark_from_phone(shared, who.device, input).await
    } else {
        input
    };
    let class = device_class(spec.id, spec.class)?;
    let named = input_project(&input);
    if spec.id == WORKFLOW_START {
        phone_may_start(shared, named, &input).await?;
    }
    let device = who.device;
    let caller = Caller::Device(who);
    let session = prefetch_session(shared, &caller, &input, None, spec.scope, class).await?;
    let target = named.or(session.as_ref().map(|found| found.row.session.project));
    let grant = authorize(&caller, class, spec.scope, target, false, || {
        device_missing(spec.id, &spec.input, spec.scope, "do")
    })?;
    device_project(shared, grant.project).await?;
    let ctx = bind_ctx(shared, &caller, &grant, session).await?;
    let typed = (spec.bind)(&input, &ctx)?;
    let connection = ConnectionState::default();
    check_target(shared, &connection, &caller, class, &grant, &ctx, &typed).await?;
    let reply = device_run(
        shared,
        &connection,
        device,
        typed,
        Exposure::Action(spec.id),
        spec.id,
    )
    .await?;
    let render = RenderCtx {
        now_ms: now_ms(),
        rev: rev(shared).await,
        only_project: None,
        caller: None,
    };
    let outcome = (spec.render)(reply, &input, &render)?;
    Ok(ActOutcome {
        text: redact_secrets(&outcome.text),
        data: redact_value(outcome.data),
        undo: outcome.undo.as_deref().map(redact_secrets),
    })
}

pub(crate) async fn decide_as_device(
    shared: &Shared,
    who: DeviceCaller,
    approval: ApprovalId,
    allow: bool,
) -> Result<String, SurfaceError> {
    let ability = remote_policy::typed_ability(DEVICE_DECIDE).ok_or_else(phone_approve_off)?;
    if !who.abilities.contains(ability) {
        return Err(phone_approve_off());
    }
    if let Some(view) = shared
        .approvals
        .list(None)
        .into_iter()
        .find(|view| view.id == approval)
    {
        phone_may_decide(&view)?;
    }
    let typed = Request::Approval {
        call: ApprovalCall::Decide {
            id: approval,
            allow,
            rule: None,
        },
    };
    let connection = ConnectionState::default();
    let reply = device_run(
        shared,
        &connection,
        who.device,
        typed,
        approval::EXPOSE_DECIDE,
        DEVICE_DECIDE,
    )
    .await?;
    match reply {
        Reply::Approval {
            reply: ApprovalReply::Decided(decided),
        } => Ok(redact_secrets(&decided.text)),
        Reply::Approval {
            reply: ApprovalReply::Refused(refusal),
        } => {
            let code = match refusal {
                ApprovalRefusal::NotFound { .. } | ApprovalRefusal::Expired { .. } => {
                    SurfaceErrorCode::NotFound
                }
                ApprovalRefusal::AlreadyDecided { .. } => SurfaceErrorCode::Busy,
                ApprovalRefusal::NoRule { .. } => SurfaceErrorCode::BadInput,
            };
            Err(refuse(code, refusal.to_string()))
        }
        _ => Err(refuse(
            SurfaceErrorCode::Internal,
            format!("approval #{} got a reply outside its call", approval.0),
        )),
    }
}

tokio::task_local! {
    pub(crate) static ACTOR: Option<SessionId>;
    static WORKFLOW_ACTOR: Option<WorkflowCaller>;
    static DEVICE_ACTOR: Option<DeviceId>;
    static APPROVED: bool;
    static CARD: Option<String>;
}

pub(crate) fn card_print() -> Option<String> {
    CARD.try_with(Clone::clone).ok().flatten()
}

pub(crate) fn current_actor() -> Option<SessionId> {
    ACTOR.try_with(|actor| *actor).ok().flatten()
}

/// True only inside a call the person allowed on an approval card or by a standing rule.
pub(crate) fn current_approval() -> bool {
    APPROVED.try_with(|approved| *approved).unwrap_or(false)
}

/// The typed-handler lock for actions an agent reaches only through an ask: a person's own
/// call passes; an agent's passes only when the person approved it; a workflow step or a
/// phone never passes.
pub(crate) fn agent_needs_approval(actor: Option<SessionId>) -> bool {
    current_workflow().is_some()
        || current_device().is_some()
        || (actor.is_some() && !current_approval())
}

pub(crate) fn current_device() -> Option<DeviceId> {
    DEVICE_ACTOR.try_with(|device| *device).ok().flatten()
}

pub(crate) fn current_workflow() -> Option<WorkflowCaller> {
    WORKFLOW_ACTOR.try_with(Clone::clone).ok().flatten()
}

struct Grant {
    project: ProjectId,
    only_project: Option<ProjectId>,
    self_served: bool,
    ask: bool,
}

enum Facts {
    None,
    Session(Option<TargetSession>),
    Terminal(Option<TermInfo>),
    Tab(Option<TabOwner>),
    Head(Option<HeadRecord>),
    Site(Option<SiteFacts>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SiteFacts {
    linked: Option<ProjectId>,
}

struct Door {
    me: SessionId,
    own: ProjectId,
    workspace: WorkspaceGrant,
    class: Class,
    self_served: bool,
}

type ReplyFuture<'a> = Pin<Box<dyn Future<Output = Reply> + Send + 'a>>;

pub(crate) fn wait_budget(budget_s: u32) -> Duration {
    Duration::from_secs(u64::from(budget_s.min(MAX_WAIT_S)))
}

pub(crate) async fn find(
    shared: &Shared,
    cap: Option<McpCap>,
    query: Option<String>,
    feature: Option<String>,
) -> Result<Reply, IpcError> {
    let build = match caller(shared, cap.as_ref()).await {
        Ok(Caller::User) => true,
        Ok(Caller::Agent { scope, .. }) => scope.allows_build(),
        Ok(Caller::Workflow(_) | Caller::Device(_)) => false,
        Err(err) => {
            return Err(IpcError {
                code: IpcErrorCode::BadRequest,
                message: err.message,
            });
        }
    };
    let mode = if build {
        AgentMode::Build
    } else {
        AgentMode::Plan
    };
    let lines = shared
        .plugins
        .lines(query.as_deref(), feature.as_deref(), mode)
        .into_iter()
        .filter(|line| build || line.class.is_none_or(|class| class == Class::Read))
        .collect();
    Ok(Reply::Found { lines })
}

pub(crate) fn class_from_plugin(
    port: &dyn PluginsPort,
    spec: &ActionSpec,
    input: &serde_json::Value,
) -> Result<Class, SurfaceError> {
    if !CLASS_FROM_PLUGIN.contains(&spec.id) {
        return Ok(spec.class);
    }
    let text = |key: &str| {
        input
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
    };
    let plugin = PluginId::try_from(text("plugin")).map_err(|err| {
        not_found(
            format!("no plugin `{}`: {err}", text("plugin")),
            Some("forge_read(\"plugins\") lists the plugins"),
        )
    })?;
    let entry = if spec.id == PLUGIN_INVOKE {
        EntryRef::PanelAction {
            panel: text("panel"),
            action: text("action"),
        }
    } else {
        EntryRef::Command(text("command"))
    };
    port.class_of(&plugin, entry)
}

pub(crate) async fn class_of_entry(
    shared: &Shared,
    caller: &Caller,
    spec: &ActionSpec,
    input: &serde_json::Value,
    project: Option<ProjectId>,
) -> Result<Class, SurfaceError> {
    if spec.id != WORKFLOW_START {
        return class_from_plugin(shared.plugins.as_ref(), spec, input);
    }
    let Some(project) = project else {
        return Ok(spec.class.max(Class::Write));
    };
    let text = input
        .get("workflow")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let slug = WorkflowSlug::try_from(text.as_str())
        .map_err(|err| refuse(SurfaceErrorCode::BadInput, err.to_string()))?;
    let row = blocking(&shared.store, move |s| s.workflow(project, &slug))
        .await
        .map_err(|err| internal(&err))?;
    start_class(matches!(caller, Caller::User), project, &text, row.as_ref())
}

fn start_class(
    person: bool,
    project: ProjectId,
    slug: &str,
    row: Option<&WorkflowRecord>,
) -> Result<Class, SurfaceError> {
    let Some(row) = row else {
        return Err(not_found(
            format!("no workflow \"{slug}\" in project {}", project.0),
            Some("forge_read(\"workflows\") lists this project's workflows"),
        ));
    };
    let state = row.state();
    if !person && state != WfState::On {
        let why = match state {
            WfState::Changed => "changed since a person turned it on, so it is off",
            WfState::Invalid => "invalid, so it is off",
            WfState::Off | WfState::On => "off",
        };
        return Err(SurfaceError {
            next: Some("ask the user (Automations › Turn on)".to_owned()),
            ..refuse(
                SurfaceErrorCode::NotAllowed,
                format!("workflow \"{slug}\" is {why}; only a person turns it on"),
            )
        });
    }
    Ok(row.class.max(Class::Write))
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

const WORKFLOW_NEVER: &[&str] = &[
    BRAIN_KEEP,
    BRAIN_REFUSE,
    BRAIN_SWITCH,
    BRAIN_DELETE,
    BRAIN_LEARNING,
    SETTINGS_SET,
    GRANT_SET,
    GRANT_LEADS_SET,
    APPROVAL_RULE_ADD,
    APPROVAL_RULE_REMOVE,
];

fn people_only_for_workflows(id: &str) -> SurfaceError {
    SurfaceError {
        next: Some(
            "a person does this in Forge; keep the step to what the workflow's touches allow"
                .to_owned(),
        ),
        ..refuse(
            SurfaceErrorCode::NotAllowed,
            format!(
                "a workflow step never runs `{id}`: only people approve, pass gates, turn workflows on and change permissions or settings"
            ),
        )
    }
}

fn workflow_may_run(
    id: &str,
    feature: &str,
    class: Class,
    person: Option<&str>,
) -> Result<(), SurfaceError> {
    if class == Class::Admin
        || person.is_some()
        || (approval::sets_forge_up(id) && !approval::ASKS_FOR_YOURS.contains(&id))
        || WORKFLOW_NEVER.contains(&id)
        || PEOPLE_ONLY_WORKFLOWS.contains(&id)
        || PEOPLE_ONLY_REMOTE.contains(&id)
        || feature == APPROVALS_FEATURE
        || feature == PERMISSIONS_FEATURE
        || feature == forge_core::surface::pc::FEATURE
    {
        return Err(people_only_for_workflows(id));
    }
    if id == WORKFLOW_START && class >= Class::External {
        return Err(SurfaceError {
            next: Some("a person starts it in Automations, or an agent asks the person through the approval row".to_owned()),
            ..refuse(
                SurfaceErrorCode::NotAllowed,
                format!(
                    "a workflow step never starts a workflow of class {}: that needs a person's approval, and no one is asked mid-run",
                    class_word(class)
                ),
            )
        });
    }
    Ok(())
}

fn outside_touches(who: &WorkflowCaller, what: String) -> SurfaceError {
    SurfaceError {
        next: Some(
            "add it to the workflow's touches; a person reviews the change and turns the workflow on again"
                .to_owned(),
        ),
        ..refuse(
            SurfaceErrorCode::NotAllowed,
            format!(
                "{what} is outside the touches of the workflow running as run #{}; a person approved only what touches lists",
                who.run.0
            ),
        )
    }
}

fn workflow_project(who: &WorkflowCaller, project: ProjectId) -> Result<(), SurfaceError> {
    if project == who.project || who.touches.projects.contains(&project) {
        Ok(())
    } else {
        Err(outside_touches(who, format!("project {}", project.0)))
    }
}

fn workflow_reach(who: &WorkflowCaller, target: Target, facts: &Facts) -> Result<(), SurfaceError> {
    match (target, facts) {
        (Target::None, _) => Ok(()),
        (Target::Project(project), _) => workflow_project(who, project),
        (Target::Site(site), Facts::Site(Some(_))) => {
            if who.touches.sites.contains(&site) {
                Ok(())
            } else {
                Err(outside_touches(who, format!("site {}", site.0)))
            }
        }
        (Target::Site(site), _) => Err(not_found(format!("no site {}", site.0), None)),
        (
            Target::NewProject
            | Target::Session(_)
            | Target::Terminal(_)
            | Target::Tab(_)
            | Target::Head { .. },
            _,
        ) => Err(refuse(
            SurfaceErrorCode::NotAllowed,
            "a workflow step reaches only the projects and sites in its touches; it never opens projects or works in sessions, terminals, tabs or heads",
        )),
    }
}

/// A step saves an agent into its project unless it names another place.
fn workflow_input(id: &str, mut input: serde_json::Value) -> serde_json::Value {
    if id == forge_core::surface::library::ROLE_SAVE
        && let Some(fields) = input.as_object_mut()
    {
        fields.entry("at").or_insert_with(|| "project".into());
    }
    input
}

pub(crate) async fn act_as_workflow(
    shared: &Shared,
    who: WorkflowCaller,
    action: &str,
    input: serde_json::Value,
) -> Result<ActOutcome, SurfaceError> {
    tracing::debug!(
        workflow = who.workflow.0,
        run = who.run.0,
        action,
        "workflow step acts"
    );
    if is_dynamic_id(action) && catalogue().action(action).is_err() {
        return Err(refuse(
            SurfaceErrorCode::NotAllowed,
            format!("`{action}` is a plugin entry; workflow steps use catalogue entries only"),
        ));
    }
    let spec = catalogue().action(action)?;
    workflow_may_run(spec.id, spec.feature, spec.class, spec.person)?;
    validate_act(spec, &input)?;
    let input = workflow_input(spec.id, input);
    let target = input_project(&input);
    let marker = who.clone();
    let caller = Caller::Workflow(who);
    let class = class_of_entry(shared, &caller, spec, &input, target.or(caller.project())).await?;
    workflow_may_run(spec.id, spec.feature, class, spec.person)?;
    let grant = authorize(&caller, class, spec.scope, target, false, || {
        missing_project(
            spec.id,
            &spec.input,
            format!("forge_do(\"{}\", {{\"project\": 1}})", spec.id),
        )
    })?;
    let ctx = bind_ctx(shared, &caller, &grant, None).await?;
    let typed = (spec.bind)(&input, &ctx)?;
    let connection = ConnectionState::default();
    check_target(shared, &connection, &caller, class, &grant, &ctx, &typed).await?;
    let reply = WORKFLOW_ACTOR
        .scope(
            Some(marker),
            run_typed(
                shared,
                &connection,
                None,
                typed,
                Exposure::Action(spec.id),
                spec.id,
            ),
        )
        .await?;
    let render = RenderCtx {
        now_ms: now_ms(),
        rev: rev(shared).await,
        only_project: grant.only_project,
        caller: None,
    };
    (spec.render)(reply, &input, &render)
}

fn split_project(
    id: &str,
    input: &serde_json::Value,
) -> Result<(Option<ProjectId>, serde_json::Value), SurfaceError> {
    let mut rest = input.clone();
    let named = rest
        .as_object_mut()
        .and_then(|object| object.remove("project"));
    let project = match named {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => Some(value.as_i64().map(ProjectId).ok_or_else(|| SurfaceError {
            example: Some(format!("forge_do(\"{id}\", {{\"project\": 1}})")),
            ..refuse(
                SurfaceErrorCode::BadInput,
                format!("`{id}`: field `project` must be an integer"),
            )
        })?),
    };
    Ok((project, rest))
}

fn teach_unknown(port: &dyn PluginsPort, id: &str, err: SurfaceError) -> SurfaceError {
    if err.code != SurfaceErrorCode::UnknownAction {
        return err;
    }
    let lines = port.lines(None, None, AgentMode::Build);
    let known: Vec<&str> = lines
        .iter()
        .map(|line| line.id.as_str())
        .filter(|known| is_dynamic_id(known))
        .collect();
    unknown_entry(id, &known)
}

fn render_dynamic(reply: Reply, action: &DynamicAction) -> Result<ActOutcome, SurfaceError> {
    match reply {
        Reply::Plugins {
            reply: PluginReply::Tool { text, cut },
        } => Ok(ActOutcome {
            text: redact_secrets(&text),
            data: serde_json::json!({
                "plugin": action.plugin,
                "tool": action.tool,
                "cut": cut,
            }),
            undo: None,
        }),
        Reply::Plugins {
            reply: PluginReply::Refused(refusal),
        } => Err(plugin_teach(refusal, &action.id)),
        _ => Err(refuse(
            SurfaceErrorCode::Internal,
            format!("`{}` got a reply outside its entry", action.id),
        )),
    }
}

async fn run_dynamic(
    shared: &Shared,
    connection: &ConnectionState,
    actor: Option<SessionId>,
    typed: Request,
    action: &DynamicAction,
) -> Result<ActOutcome, SurfaceError> {
    let reply = run_typed(
        shared,
        connection,
        actor,
        typed,
        Exposure::Dynamic,
        &action.id,
    )
    .await?;
    render_dynamic(reply, action)
}

async fn act_dynamic(
    shared: &Shared,
    connection: &ConnectionState,
    cap: Option<&McpCap>,
    caller: &Caller,
    person: PersonTarget,
    id: &str,
    input: &serde_json::Value,
) -> Result<ActOutcome, SurfaceError> {
    let action = Arc::new(
        shared
            .plugins
            .action(id)
            .map_err(|err| teach_unknown(shared.plugins.as_ref(), id, err))?,
    );
    let (named, rest) = split_project(id, input)?;
    action.schema.validate(&rest).map_err(|err| match err {
        OwnedSchemaError::Violation(violation) => {
            SurfaceError::bad_input_owned(id, &violation, &action.schema)
        }
        other => refuse(SurfaceErrorCode::Internal, other.to_string()),
    })?;
    let target = named.or(person.project);
    let grant = authorize(caller, action.class, Scope::Project, target, false, || {
        missing_project(
            id,
            &Schema::EMPTY,
            format!("forge_do(\"{id}\", {{\"project\": 1}})"),
        )
    })?;
    let ctx = bind_ctx(shared, caller, &grant, None).await?;
    let typed = Request::Plugins {
        call: PluginCall::CallTool {
            plugin: action.plugin.clone(),
            tool: action.tool.clone(),
            project: ctx.project,
            input: rest.clone(),
        },
    };
    check_target(
        shared,
        connection,
        caller,
        action.class,
        &grant,
        &ctx,
        &typed,
    )
    .await?;
    if !grant.ask {
        return run_dynamic(shared, connection, caller.session(), typed, &action).await;
    }
    let (
        Some(cap),
        Caller::Agent {
            session: me,
            project: own,
            ..
        },
    ) = (cap, caller)
    else {
        return Err(refuse(
            SurfaceErrorCode::Internal,
            format!("`{id}` needs an approval but the caller has no turn"),
        ));
    };
    let (me, own) = (*me, *own);
    let rule = crate::rules_wire::covering(shared, id, ctx.project, own, me)
        .await
        .map_err(|err| internal(&err))?;
    if let Some(rule) = rule {
        let outcome = run_dynamic(shared, connection, Some(me), typed, &action).await?;
        crate::rules_wire::announce_use(shared, &rule, me).await;
        return Ok(approval::by_rule(&rule, now_ms(), outcome));
    }
    let class = action.class;
    let ask = Asking {
        cap,
        me,
        entry: AskFor::Dynamic(action),
        class,
        input: &rest,
        ctx: &ctx,
        only_project: grant.only_project,
        notes: Vec::new(),
        print: None,
    };
    ask_person(shared, ask, typed).await
}

fn refuse(code: SurfaceErrorCode, message: impl Into<String>) -> SurfaceError {
    SurfaceError {
        code,
        message: message.into(),
        valid: Vec::new(),
        example: None,
        next: None,
    }
}

fn internal(err: &StoreError) -> SurfaceError {
    refuse(SurfaceErrorCode::Internal, err.to_string())
}

const GRANT_NEXT: &str = "a person grants this in Settings › Permissions; until then keep working on what your grant covers (this turn's project)";

fn needs_grant(project: ProjectId) -> SurfaceError {
    SurfaceError {
        next: Some(GRANT_NEXT.to_owned()),
        ..refuse(
            SurfaceErrorCode::NeedsGrant,
            format!(
                "project {} is not this turn's project; reaching it needs workspace.grant (read or write) on your project, which only the user can set",
                project.0
            ),
        )
    }
}

fn needs_site_grant(site: SiteId, linked: Option<ProjectId>, class: Class) -> SurfaceError {
    let (verb, grant) = match class {
        Class::Read => ("reading", "read"),
        Class::Write | Class::External | Class::Destructive | Class::Admin => ("changing", "write"),
    };
    let whose = if linked.is_some() {
        "linked to your project"
    } else {
        "linked to any project"
    };
    SurfaceError {
        next: Some(GRANT_NEXT.to_owned()),
        ..refuse(
            SurfaceErrorCode::NeedsGrant,
            format!(
                "site {} is not {whose}; {verb} it needs the workspace {grant} grant",
                site.0
            ),
        )
    }
}

fn reads_workspace(caller: &Caller) -> bool {
    matches!(caller, Caller::Agent { grant, .. } if grant.allows(Class::Read))
}

fn reach(
    own: ProjectId,
    grant: WorkspaceGrant,
    class: Class,
    project: ProjectId,
) -> Result<(), SurfaceError> {
    if project == own || grant.allows(class) {
        Ok(())
    } else {
        Err(needs_grant(project))
    }
}

async fn keep_out_of_home(
    shared: &Shared,
    caller: &Caller,
    target: Option<ProjectId>,
) -> Result<(), SurfaceError> {
    let own = matches!(
        caller,
        Caller::User
            | Caller::Agent {
                grant: WorkspaceGrant::Assistant,
                ..
            }
    );
    let Some(target) = target.filter(|_| !own) else {
        return Ok(());
    };
    let home = blocking(&shared.store, crate::assistant_wire::home)
        .await
        .map_err(|err| internal(&err))?;
    if home == Some(target) {
        return Err(refuse(
            SurfaceErrorCode::NotAllowed,
            "the assistant's own chats are between the person and the assistant, in the Forge window",
        ));
    }
    Ok(())
}

async fn is_his(shared: &Shared, session: SessionId) -> Result<bool, SurfaceError> {
    blocking(&shared.store, move |s| {
        crate::his_rules::master_of(s, session)
    })
    .await
    .map(|master| master.is_some())
    .map_err(|err| internal(&err))
}

async fn keep_off_his_chats(
    shared: &Shared,
    me: SessionId,
    named: Option<SessionId>,
    req: &Request,
) -> Result<(), SurfaceError> {
    let mut reached = Vec::new();
    if let Request::InterruptTurn { .. } = req {
        reached.extend(named);
    }
    if let Target::Session(session) = request_target(req) {
        reached.push(session);
    }
    if let Request::Session {
        call: SessionCall::Handoff(spec),
    } = req
    {
        reached.extend(spec.to);
    }
    reached.retain(|session| *session != me);
    if reached.is_empty() || is_his(shared, me).await? {
        return Ok(());
    }
    for session in reached {
        if is_his(shared, session).await? {
            return Err(SurfaceError {
                next: Some(
                    "start a chat of your own with session.create, or leave it to the person"
                        .to_owned(),
                ),
                ..refuse(
                    SurfaceErrorCode::NotAllowed,
                    format!(
                        "session #{} works for the person's assistant with its permissions; other agents may only read it",
                        session.0
                    ),
                )
            });
        }
    }
    Ok(())
}

fn only_reads() -> SurfaceError {
    refuse(
        SurfaceErrorCode::NotAllowed,
        "Plan and Ask turns only read; ask the user to switch to Build",
    )
}

fn not_found(message: String, next: Option<&str>) -> SurfaceError {
    SurfaceError {
        next: next.map(str::to_owned),
        ..refuse(SurfaceErrorCode::NotFound, message)
    }
}

const LIST_SESSIONS: &str = "forge_read(\"sessions\") lists this project's sessions";

fn no_session(session: SessionId) -> SurfaceError {
    not_found(format!("no session #{}", session.0), Some(LIST_SESSIONS))
}

fn own_session_refusal(req: &Request) -> Option<&'static str> {
    match req {
        Request::StartTurn(_) => {
            Some("this is your own session; end your turn instead of sending to yourself")
        }
        Request::InterruptTurn { .. } => {
            Some("this is your own turn; end your turn instead of interrupting it")
        }
        Request::Rewind { .. } => {
            Some("you cannot rewind your own session; use session.compact or ask the user")
        }
        Request::DeleteSession { .. } => Some("you cannot delete your own session; ask the user"),
        _ => None,
    }
}

fn writes_terminal(req: &Request) -> bool {
    match req {
        Request::Term { request } => match request {
            TermRequest::Input { .. } | TermRequest::Close { .. } | TermRequest::Resize { .. } => {
                true
            }
            TermRequest::Open { .. }
            | TermRequest::List { .. }
            | TermRequest::Subscribe { .. }
            | TermRequest::Snapshot { .. }
            | TermRequest::State { .. } => false,
        },
        _ => true,
    }
}

fn writes_tab(req: &Request) -> bool {
    match req {
        Request::Browser { request, .. } => match request {
            BrowserRequest::Still { .. } | BrowserRequest::Subscribe { .. } => false,
            BrowserRequest::View { .. }
            | BrowserRequest::Admin(
                BrowserAdmin::CloseTab { .. }
                | BrowserAdmin::MoveTab { .. }
                | BrowserAdmin::OpenFile { .. }
                | BrowserAdmin::SetEnabled { .. },
            )
            | BrowserRequest::AgentCall { .. }
            | BrowserRequest::Control { .. }
            | BrowserRequest::Input { .. }
            | BrowserRequest::Navigate { .. }
            | BrowserRequest::History { .. }
            | BrowserRequest::SetDevice { .. }
            | BrowserRequest::OpenUserTab { .. }
            | BrowserRequest::Steer { .. }
            | BrowserRequest::Unsubscribe { .. }
            | BrowserRequest::HostViews
            | BrowserRequest::ViewFailed { .. } => true,
        },
        _ => true,
    }
}

fn crosses_session(me: SessionId, req: &Request) -> bool {
    match req {
        Request::StartTurn(start) => start.session != me,
        Request::Session {
            call: SessionCall::Handoff(_) | SessionCall::Fork { .. },
        }
        | Request::Planner {
            call: PlannerCall::Create { start: true, .. },
        }
        | Request::Artifacts {
            call: ArtifactCall::Handoff { start: true, .. },
        }
        | Request::Evidence {
            call: EvidenceCall::BriefBuild { start: true, .. },
        }
        | Request::Seo {
            call: SeoCall::FixBranch { start: true, .. } | SeoCall::DeepRun { .. },
        }
        | Request::Workflow {
            call: WorkflowCall::Draft { .. },
        } => true,
        Request::Planner {
            call: PlannerCall::Start { session },
        } => *session != me,
        _ => false,
    }
}

fn count_cross_session(
    caps: &McpCaps,
    cap: &McpCap,
    me: SessionId,
    req: &Request,
) -> Result<(), SurfaceError> {
    if crosses_session(me, req) && caps.bump_cross_session(cap) > MAX_CROSS_SESSION {
        return Err(refuse(
            SurfaceErrorCode::NotAllowed,
            format!(
                "{MAX_CROSS_SESSION} cross-session calls per turn; this turn has used them all"
            ),
        ));
    }
    Ok(())
}

impl Door {
    fn decide(
        &self,
        req: &Request,
        target: Target,
        prefetched: Option<&TargetSession>,
        facts: &Facts,
    ) -> Result<(), SurfaceError> {
        if self.self_served && target != Target::Session(self.me) {
            return Err(only_reads());
        }
        match (target, facts) {
            (Target::None, _) => self.untargeted(req, prefetched),
            (Target::Project(project), _) => reach(self.own, self.workspace, self.class, project),
            (Target::NewProject, _) => {
                if self.workspace.allows(Class::Write) {
                    Ok(())
                } else {
                    Err(SurfaceError {
                        next: Some(GRANT_NEXT.to_owned()),
                        ..refuse(
                            SurfaceErrorCode::NeedsGrant,
                            "opening a project needs the workspace write grant; ask the user",
                        )
                    })
                }
            }
            (Target::Session(_), Facts::Session(Some(found))) => self.session(req, found),
            (Target::Session(session), _) => Err(no_session(session)),
            (Target::Terminal(terminal), Facts::Terminal(Some(info))) => {
                reach(self.own, self.workspace, self.class, info.project)?;
                if writes_terminal(req) && info.opened_by != Some(self.me) {
                    let whose = info.opened_by.map_or_else(
                        || "the user's".to_owned(),
                        |session| format!("session #{}'s", session.0),
                    );
                    return Err(refuse(
                        SurfaceErrorCode::NotAllowed,
                        format!(
                            "terminal #{} is {whose}; you may read it, not type into it or close it",
                            terminal.0
                        ),
                    ));
                }
                Ok(())
            }
            (Target::Terminal(terminal), _) => Err(not_found(
                format!("no terminal #{} in this project", terminal.0),
                Some("forge_read(\"terminals\") lists a project's terminals"),
            )),
            (Target::Tab(tab), Facts::Tab(Some(owner))) => {
                if writes_tab(req) && *owner != (TabOwner::Agent { session: self.me }) {
                    let whose = match owner {
                        TabOwner::User => "the user's".to_owned(),
                        TabOwner::Agent { session } => format!("session #{}'s", session.0),
                    };
                    return Err(refuse(
                        SurfaceErrorCode::NotAllowed,
                        format!(
                            "tab #{} is {whose}; you may only close your own tabs",
                            tab.0
                        ),
                    ));
                }
                Ok(())
            }
            (Target::Tab(tab), _) => Err(not_found(
                format!("no tab #{} in this project", tab.0),
                Some("forge_read(\"browser.tabs\") lists the tabs here"),
            )),
            (Target::Head { lead, .. }, Facts::Head(Some(record)))
                if record.lead == self.me && lead.is_none_or(|lead| lead == self.me) =>
            {
                Ok(())
            }
            (Target::Head { head, .. }, _) => Err(not_found(
                format!("head #{} is not one of your heads", head.0),
                None,
            )),
            (Target::Site(site), Facts::Site(Some(found))) => {
                if found.linked == Some(self.own) || self.workspace.allows(self.class) {
                    Ok(())
                } else {
                    Err(needs_site_grant(site, found.linked, self.class))
                }
            }
            (Target::Site(site), _) => Err(not_found(
                format!("no site {}", site.0),
                Some("forge_read(\"seo.sites\") lists the sites you can reach"),
            )),
        }
    }

    fn session(&self, req: &Request, found: &TargetSession) -> Result<(), SurfaceError> {
        reach(
            self.own,
            self.workspace,
            self.class,
            found.row.session.project,
        )?;
        if found.row.session.id == self.me
            && let Some(instead) = own_session_refusal(req)
        {
            return Err(refuse(SurfaceErrorCode::NotAllowed, instead));
        }
        Ok(())
    }

    fn untargeted(
        &self,
        req: &Request,
        prefetched: Option<&TargetSession>,
    ) -> Result<(), SurfaceError> {
        let Request::InterruptTurn { turn } = req else {
            return Ok(());
        };
        let Some(found) = prefetched else {
            return Err(not_found(
                format!("turn #{} is not running in a session you named", turn.0),
                Some("name the session: {\"session\": 42}"),
            ));
        };
        self.session(req, found)?;
        if found.running_turn == Some(*turn) {
            Ok(())
        } else {
            Err(not_found(
                format!(
                    "turn #{} is not running in session #{}",
                    turn.0, found.row.session.id.0
                ),
                None,
            ))
        }
    }
}

fn missing_project(id: &str, schema: &Schema, example: String) -> SurfaceError {
    let violation = SchemaViolation::Missing {
        field: "project".to_owned(),
    };
    SurfaceError::bad_input(id, &violation, schema, &example)
}

fn missing_session(id: &str, schema: &Schema, verb: &str) -> SurfaceError {
    if schema.props.iter().any(|prop| prop.name == "session") {
        let violation = SchemaViolation::Missing {
            field: "session".to_owned(),
        };
        let example = format!("{verb}(\"{id}\", {{\"session\": 42}})");
        return SurfaceError::bad_input(id, &violation, schema, &example);
    }
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: format!(
            "`{id}` works on the calling agent's own session, so only an agent can call it from inside its turn"
        ),
        valid: Vec::new(),
        example: Some(format!(
            "forge_do(\"{SESSION_FORK}\", {{\"session\": 42, \"brief\": \"…\"}})"
        )),
        next: Some(
            "to give a session's notes to a new session, fork it; forge_read(\"sessions\") lists this project's sessions"
                .to_owned(),
        ),
    }
}

fn from_ipc(err: IpcError) -> SurfaceError {
    let code = match err.code {
        IpcErrorCode::NoSuchSession | IpcErrorCode::NoSuchHead => SurfaceErrorCode::NotFound,
        IpcErrorCode::SessionBusy => SurfaceErrorCode::Busy,
        IpcErrorCode::BadInput | IpcErrorCode::BadRequest => SurfaceErrorCode::BadInput,
        IpcErrorCode::HeadRefused => SurfaceErrorCode::NotAllowed,
        IpcErrorCode::NoEngine => SurfaceErrorCode::Unavailable,
        IpcErrorCode::BadToken
        | IpcErrorCode::BadProtocol
        | IpcErrorCode::HelloRequired
        | IpcErrorCode::FrameTooLarge
        | IpcErrorCode::Store
        | IpcErrorCode::PairError
        | IpcErrorCode::Internal => SurfaceErrorCode::Internal,
    };
    let next = match err.code {
        IpcErrorCode::NoSuchSession => Some(LIST_SESSIONS.to_owned()),
        _ => None,
    };
    SurfaceError {
        next,
        ..refuse(code, err.message)
    }
}

pub(crate) async fn caller(shared: &Shared, cap: Option<&McpCap>) -> Result<Caller, SurfaceError> {
    let Some(cap) = cap else {
        return Ok(Caller::User);
    };
    let (session, scope) = shared.caps.session(cap).ok_or_else(|| {
        refuse(
            SurfaceErrorCode::NotAllowed,
            "unknown or expired capability; it ends with its turn",
        )
    })?;
    let row = blocking(&shared.store, move |s| s.session_row(session))
        .await
        .map_err(|err| internal(&err))?;
    let mut project = row.session.project;
    let (home, all, open) = blocking(&shared.store, move |s| {
        let home = crate::assistant_wire::home(s)? == Some(project);
        let all = crate::rules_wire::full_everywhere(s)?
            || crate::his_rules::master_of(s, session)?.is_some();
        let open = if home {
            crate::assistant_wire::open_project(s)?
        } else {
            None
        };
        Ok((home, all, open))
    })
    .await
    .map_err(|err| internal(&err))?;
    let grant = if home {
        project = open.map_or(project, |open| open.id);
        WorkspaceGrant::Assistant
    } else if all {
        WorkspaceGrant::All
    } else {
        let given = crate::grants_wire::session_grant(shared, session, project).await;
        WorkspaceGrant::of(given.map_err(|err| internal(&err))?)
    };
    Ok(Caller::Agent {
        session,
        project,
        scope,
        grant,
    })
}

async fn target_session(
    shared: &Shared,
    session: SessionId,
) -> Result<Option<TargetSession>, SurfaceError> {
    blocking(&shared.store, move |s| {
        let row = match s.session_row(session) {
            Ok(row) => row,
            Err(StoreError::NotFound(_)) => return Ok(None),
            Err(err) => return Err(err),
        };
        let running_turn = s
            .open_turns()?
            .into_iter()
            .find(|turn| turn.session == session)
            .map(|turn| turn.id);
        let is_head = s.head_by_session(session)?.is_some();
        Ok(Some(TargetSession {
            row,
            running_turn,
            is_head,
        }))
    })
    .await
    .map_err(|err| internal(&err))
}

fn people_only() -> SurfaceError {
    refuse(
        SurfaceErrorCode::NotAllowed,
        "the window's project and session are for people only; an agent names the project or session in its input",
    )
}

async fn person_target(
    shared: &Shared,
    caller: &Caller,
    person: Option<PersonTarget>,
) -> Result<PersonTarget, SurfaceError> {
    let Some(person) = person else {
        return Ok(PersonTarget::default());
    };
    if matches!(caller, Caller::Agent { .. }) {
        return Err(people_only());
    }
    if let Some(project) = person.project {
        let projects = blocking(&shared.store, |s| s.projects())
            .await
            .map_err(|err| internal(&err))?;
        if !projects.iter().any(|known| known.id == project) {
            return Err(not_found(
                format!("no project #{}", project.0),
                Some("forge_read(\"projects\") lists the projects"),
            ));
        }
    }
    if let Some(session) = person.session {
        let found = session_project(shared, session)
            .await
            .ok_or_else(|| no_session(session))?;
        if let Some(project) = person.project.filter(|project| *project != found) {
            return Err(refuse(
                SurfaceErrorCode::BadInput,
                format!(
                    "session #{} is in project {}, not project {}",
                    session.0, found.0, project.0
                ),
            ));
        }
    }
    Ok(person)
}

fn person_session(
    person: PersonTarget,
    input: &serde_json::Value,
    scope: Scope,
    schema: &Schema,
) -> Option<SessionId> {
    let names_one = input.get("session").is_some() || input.get("project").is_some();
    let takes_one =
        scope == Scope::Session || schema.props.iter().any(|prop| prop.name == "session");
    person.session.filter(|_| takes_one && !names_one)
}

async fn prefetch_session(
    shared: &Shared,
    caller: &Caller,
    input: &serde_json::Value,
    fallback: Option<SessionId>,
    scope: Scope,
    class: Class,
) -> Result<Option<TargetSession>, SurfaceError> {
    let named = input
        .get("session")
        .and_then(serde_json::Value::as_i64)
        .map(SessionId)
        .or(fallback);
    let session = match (named, caller) {
        (Some(session), _) => session,
        (None, Caller::Agent { session, .. }) if scope == Scope::Session => *session,
        (None, Caller::Agent { .. } | Caller::User | Caller::Workflow(_) | Caller::Device(_)) => {
            return Ok(None);
        }
    };
    let found = target_session(shared, session)
        .await?
        .ok_or_else(|| no_session(session))?;
    if let Caller::Agent { project, grant, .. } = *caller {
        reach(project, grant, class, found.row.session.project)?;
    }
    Ok(Some(found))
}

async fn project_root(shared: &Shared, project: ProjectId) -> Result<PathBuf, SurfaceError> {
    if project == ProjectId(0) {
        return Ok(PathBuf::new());
    }
    let projects = blocking(&shared.store, |s| s.projects())
        .await
        .map_err(|err| internal(&err))?;
    Ok(projects
        .into_iter()
        .find(|p| p.id == project)
        .map(|p| p.root)
        .unwrap_or_default())
}

async fn bind_ctx(
    shared: &Shared,
    caller: &Caller,
    grant: &Grant,
    session: Option<TargetSession>,
) -> Result<BindCtx, SurfaceError> {
    Ok(BindCtx {
        project: grant.project,
        root: project_root(shared, grant.project).await?,
        caller: caller.session(),
        session,
    })
}

async fn target_facts(
    shared: &Shared,
    connection: &ConnectionState,
    own: ProjectId,
    ctx: &BindCtx,
    target: Target,
) -> Result<Facts, SurfaceError> {
    match target {
        Target::None | Target::Project(_) | Target::NewProject => Ok(Facts::None),
        Target::Site(site) => blocking(&shared.store, move |s| s.site(site))
            .await
            .map(|record| {
                Facts::Site(record.map(|record| SiteFacts {
                    linked: record.project,
                }))
            })
            .map_err(|err| internal(&err)),
        Target::Session(session) => match &ctx.session {
            Some(known) if known.row.session.id == session => {
                Ok(Facts::Session(Some(known.clone())))
            }
            Some(_) | None => target_session(shared, session).await.map(Facts::Session),
        },
        Target::Terminal(terminal) => {
            let state = Request::Term {
                request: TermRequest::State { terminal },
            };
            match handle_request(shared, connection, state).await {
                Ok((
                    Reply::Term {
                        reply: TermReply::State { terminal },
                    },
                    None,
                )) => Ok(Facts::Terminal(Some(terminal))),
                Ok(_) => Ok(Facts::Terminal(None)),
                Err(err) if err.code == IpcErrorCode::BadRequest => Ok(Facts::Terminal(None)),
                Err(err) => Err(from_ipc(err)),
            }
        }
        Target::Tab(tab) => {
            let view = Request::Browser {
                cap: None,
                request: BrowserRequest::View { project: own },
            };
            match handle_request(shared, connection, view).await {
                Ok((
                    Reply::Browser {
                        reply:
                            BrowserResponse {
                                result: Ok(BrowserServiceReply::View { view }),
                            },
                    },
                    None,
                )) => Ok(Facts::Tab(
                    view.tabs
                        .iter()
                        .find(|row| row.id == tab)
                        .map(|row| row.owner),
                )),
                Ok(_) => Ok(Facts::Tab(None)),
                Err(err) => Err(from_ipc(err)),
            }
        }
        Target::Head { head, .. } => blocking(&shared.store, move |s| match s.head(head) {
            Ok(record) => Ok(Some(record)),
            Err(StoreError::NotFound(_)) => Ok(None),
            Err(err) => Err(err),
        })
        .await
        .map(Facts::Head)
        .map_err(|err| internal(&err)),
    }
}

async fn check_target(
    shared: &Shared,
    connection: &ConnectionState,
    caller: &Caller,
    class: Class,
    grant: &Grant,
    ctx: &BindCtx,
    req: &Request,
) -> Result<(), SurfaceError> {
    if let Caller::Workflow(who) = caller {
        let target = request_target(req);
        let facts = match target {
            Target::Site(_) => target_facts(shared, connection, who.project, ctx, target).await?,
            Target::None
            | Target::Project(_)
            | Target::NewProject
            | Target::Session(_)
            | Target::Terminal(_)
            | Target::Tab(_)
            | Target::Head { .. } => Facts::None,
        };
        return workflow_reach(who, target, &facts);
    }
    if let Caller::Device(_) = caller {
        let target = request_target(req);
        let facts = target_facts(shared, connection, ctx.project, ctx, target).await?;
        return device_reach(target, &facts);
    }
    let Caller::Agent {
        session,
        project,
        grant: workspace,
        ..
    } = *caller
    else {
        return Ok(());
    };
    let door = Door {
        me: session,
        own: project,
        workspace,
        class,
        self_served: grant.self_served,
    };
    let target = request_target(req);
    let mut facts = target_facts(shared, connection, project, ctx, target).await?;
    if class == Class::Read
        && let (Target::Site(site), Facts::Site(Some(found))) = (target, &mut facts)
        && shared.seo_deeps.lent(session, site)
    {
        found.linked = Some(project);
    }
    door.decide(req, target, ctx.session.as_ref(), &facts)
}

fn whole_app(caller: &Caller, id: &str, input: &serde_json::Value) -> Option<ProjectId> {
    (matches!(caller, Caller::User) && forge_core::surface::settings::for_the_whole_app(id, input))
        .then_some(ProjectId(0))
}

fn authorize(
    caller: &Caller,
    class: Class,
    scope: Scope,
    target: Option<ProjectId>,
    self_service: bool,
    missing: impl FnOnce() -> SurfaceError,
) -> Result<Grant, SurfaceError> {
    match *caller {
        Caller::Device(ref who) if !matches!(class, Class::Read | Class::Write) => {
            Err(SurfaceError {
                next: Some("do it on the desktop".to_owned()),
                ..refuse(
                    SurfaceErrorCode::NotAllowed,
                    format!(
                        "a phone never runs {} entries; phone #{} may only read and write",
                        class_word(class),
                        who.device.0
                    ),
                )
            })
        }
        Caller::User | Caller::Device(_) => match (scope, target) {
            (_, Some(project)) => Ok(Grant {
                project,
                only_project: None,
                self_served: false,
                ask: false,
            }),
            (Scope::App | Scope::Site, None) => Ok(Grant {
                project: ProjectId(0),
                only_project: None,
                self_served: false,
                ask: false,
            }),
            (Scope::Project | Scope::Session, None) => Err(missing()),
        },
        Caller::Agent {
            project: own,
            scope: turn,
            grant: workspace,
            ..
        } => {
            let ask = match class {
                Class::Admin => {
                    return Err(refuse(
                        SurfaceErrorCode::NotAllowed,
                        "only people can do this",
                    ));
                }
                Class::External | Class::Destructive => true,
                Class::Read | Class::Write => false,
            };
            if let Some(other) = target {
                reach(own, workspace, class, other)?;
            }
            let self_served = class == Class::Write && !turn.allows_build();
            if (self_served && !self_service) || (ask && !turn.allows_build()) {
                return Err(only_reads());
            }
            Ok(Grant {
                project: target.unwrap_or(own),
                only_project: (workspace != WorkspaceGrant::Assistant).then_some(own),
                self_served,
                ask,
            })
        }
        Caller::Workflow(ref who) => {
            if class == Class::Admin {
                return Err(refuse(
                    SurfaceErrorCode::NotAllowed,
                    "only people can do this; a workflow step never runs admin entries",
                ));
            }
            if class > who.ceiling {
                return Err(SurfaceError {
                    next: Some(
                        "raise the step's class in the workflow; a person reviews it and turns the workflow on again"
                            .to_owned(),
                    ),
                    ..refuse(
                        SurfaceErrorCode::NotAllowed,
                        format!(
                            "this is a {} entry; the person approved this workflow only up to {}",
                            class_word(class),
                            class_word(who.ceiling)
                        ),
                    )
                });
            }
            if scope == Scope::Session {
                return Err(refuse(
                    SurfaceErrorCode::NotAllowed,
                    "a workflow step has no session of its own; session entries are for agents and people",
                ));
            }
            if let Some(other) = target {
                workflow_project(who, other)?;
            }
            Ok(Grant {
                project: target.unwrap_or(who.project),
                only_project: Some(who.project),
                self_served: false,
                ask: false,
            })
        }
    }
}

async fn run_typed(
    shared: &Shared,
    connection: &ConnectionState,
    actor: Option<SessionId>,
    typed: Request,
    expected: Exposure,
    id: &str,
) -> Result<Reply, SurfaceError> {
    if exposure(&typed) != expected {
        return Err(refuse(
            SurfaceErrorCode::Internal,
            format!("`{id}` bound to a request outside its catalogue entry"),
        ));
    }
    let reach = actor.map(|actor| (actor, crate::brain_wire::reach_of(&typed)));
    // A message takes the sender's mark along before the receiver's turn can start.
    if let Some((actor, reach @ crate::brain_wire::Reach::Message(_))) = reach {
        keep_reach(shared, actor, reach, None).await?;
    }
    let done = ACTOR
        .scope(actor, handle_request(shared, connection, typed))
        .await;
    if let Some((actor, reach)) = reach
        && let Ok((reply, _)) = &done
        && !matches!(reach, crate::brain_wire::Reach::Message(_))
    {
        keep_reach(shared, actor, reach, Some(reply.clone())).await?;
    }
    match done {
        Ok((reply, None)) => Ok(reply),
        Ok((_, Some(_))) => Err(refuse(
            SurfaceErrorCode::Internal,
            format!("`{id}` opened a stream"),
        )),
        Err(err) => {
            let mut refusal = from_ipc(err);
            if refusal.next.is_none()
                && matches!(
                    refusal.code,
                    SurfaceErrorCode::BadInput | SurfaceErrorCode::NotFound
                )
            {
                teach_input(&mut refusal, id);
            }
            Err(refusal)
        }
    }
}

async fn keep_reach(
    shared: &Shared,
    actor: SessionId,
    reach: crate::brain_wire::Reach,
    reply: Option<Reply>,
) -> Result<(), SurfaceError> {
    if reach == crate::brain_wire::Reach::Nothing {
        return Ok(());
    }
    blocking(&shared.store, move |s| {
        crate::brain_wire::reached(s, actor, reach, reply.as_ref())
    })
    .await
    .map_err(|err| internal(&err))
}

fn teach_input(refusal: &mut SurfaceError, id: &str) {
    let cat = catalogue();
    let signature = match (cat.action(id), cat.resource(id)) {
        (Ok(spec), _) => {
            refusal.example = Some(format!("forge_do(\"{id}\", {})", spec.example));
            spec.input.signature()
        }
        (Err(_), Ok(spec)) => spec.params.signature(),
        (Err(_), Err(_)) => String::new(),
    };
    refusal.next = Some(if signature.is_empty() {
        format!("forge_find(\"{id}\") shows its input")
    } else {
        format!("fix the input and call again; {id}({signature})")
    });
}

async fn rev(shared: &Shared) -> u64 {
    blocking(&shared.store, |s| s.last_event_seq())
        .await
        .ok()
        .flatten()
        .map_or(0, |seq| seq.0)
}

pub(crate) fn act<'a>(
    shared: &'a Shared,
    connection: &'a ConnectionState,
    cap: Option<McpCap>,
    person: Option<PersonTarget>,
    action: &'a str,
    input: serde_json::Value,
) -> ReplyFuture<'a> {
    Box::pin(async move {
        let before = match &cap {
            Some(_) => rev(shared).await,
            None => 0,
        };
        let result = act_outcome(shared, connection, cap.as_ref(), person, action, &input).await;
        let took = match &result {
            Ok(_) => true,
            Err(err) => err.code == SurfaceErrorCode::NeedsApproval,
        };
        if let (Some(cap), true) = (&cap, took) {
            shared
                .caps
                .note_heard(cap, |heard| heard.acted(action, &input, before));
        }
        Reply::Act { result }
    })
}

async fn act_outcome(
    shared: &Shared,
    connection: &ConnectionState,
    cap: Option<&McpCap>,
    person: Option<PersonTarget>,
    action: &str,
    input: &serde_json::Value,
) -> Result<ActOutcome, SurfaceError> {
    let caller = caller(shared, cap).await?;
    let person = person_target(shared, &caller, person).await?;
    if is_dynamic_id(action) && catalogue().action(action).is_err() {
        return act_dynamic(shared, connection, cap, &caller, person, action, input).await;
    }
    let spec = catalogue().action(action)?;
    if spec.scope == Scope::Session
        && caller.session().is_none()
        && !spec.input.props.iter().any(|prop| prop.name == "session")
    {
        return Err(missing_session(spec.id, &spec.input, "forge_do"));
    }
    validate_act(spec, input)?;
    let class = class_of_entry(
        shared,
        &caller,
        spec,
        input,
        input_project(input).or(caller.project()).or(person.project),
    )
    .await?;
    let as_the_person = class == Class::Admin
        && HIS_ADMIN.contains(&spec.id)
        && matches!(
            caller,
            Caller::Agent {
                grant: WorkspaceGrant::Assistant,
                ..
            }
        );
    let class = if as_the_person {
        Class::External
    } else {
        class
    };
    let fallback = person_session(person, input, spec.scope, &spec.input);
    let session = if class == Class::Admin && caller.session().is_some() {
        None
    } else {
        prefetch_session(shared, &caller, input, fallback, spec.scope, class).await?
    };
    let own = session
        .as_ref()
        .is_some_and(|found| Some(found.row.session.id) == caller.session());
    let target = input_project(input)
        .or(session.as_ref().map(|found| found.row.session.project))
        .or(person.project)
        .or_else(|| whole_app(&caller, spec.id, input));
    keep_out_of_home(shared, &caller, target).await?;
    if as_the_person && let Some(found) = &session {
        his_answer_only(shared, found).await?;
    }
    let mut grant = authorize(
        &caller,
        class,
        spec.scope,
        target,
        spec.self_service && own,
        || match spec.scope {
            Scope::Session => missing_session(spec.id, &spec.input, "forge_do"),
            _ => missing_project(
                spec.id,
                &spec.input,
                format!("forge_do(\"{}\", {{\"project\": 1}})", spec.id),
            ),
        },
    )
    .map_err(|err| match (class, spec.person, caller.session()) {
        (Class::Admin, Some(place), Some(_)) => SurfaceError {
            message: format!("only people can do this; `{}` is never for agents", spec.id),
            next: Some(format!("ask the user ({place})")),
            ..err
        },
        _ => err,
    })?;
    if matches!(caller, Caller::Agent { .. }) && !grant.ask {
        grant.ask = approval::asks_for(spec.id, input) || asks_by_setting(shared, spec.id).await?;
    }
    let mut ctx = bind_ctx(shared, &caller, &grant, session).await?;
    if as_the_person {
        ctx.caller = None;
    }
    let mut typed = (spec.bind)(input, &ctx)?;
    check_target(shared, connection, &caller, class, &grant, &ctx, &typed).await?;
    if class != Class::Read
        && let Some(me) = caller.session()
    {
        let named = ctx.session.as_ref().map(|found| found.row.session.id);
        keep_off_his_chats(shared, me, named, &typed).await?;
    }
    if let (Some(cap), Some(me)) = (cap, caller.session()) {
        count_cross_session(&shared.caps, cap, me, &typed)?;
    }
    if let (
        Some(cap),
        Request::Browser {
            cap: slot,
            request: BrowserRequest::Admin(BrowserAdmin::OpenFile { .. }),
        },
    ) = (cap, &mut typed)
    {
        *slot = Some(cap.clone());
    }
    if let (
        Some(cap),
        Caller::Agent {
            session: me,
            project: own,
            ..
        },
        Request::Term { request },
    ) = (cap, &caller, &typed)
        && !grant.ask
        && let Some(pass) = crate::terminal_wire::judge(shared, &ctx, *own, *me, request)
            .await
            .map_err(|err| internal(&err))?
    {
        let me = *me;
        if let Pass::Closed = pass {
            return Err(refuse(
                SurfaceErrorCode::NotAllowed,
                crate::permission_wire::FORGE_FILES_CLOSED,
            ));
        }
        if let Pass::Ask {
            key,
            exact,
            forge_files,
            ordinary,
            notes,
        } = pass
        {
            let ask = Asking {
                cap,
                me,
                entry: AskFor::Terminal {
                    spec,
                    key,
                    exact,
                    ordinary,
                    forge_files,
                },
                class: Class::External,
                input,
                ctx: &ctx,
                only_project: grant.only_project,
                notes,
                print: None,
            };
            return ask_person(shared, ask, typed).await;
        }
        let run = run_typed(
            shared,
            connection,
            Some(me),
            typed,
            Exposure::Action(spec.id),
            spec.id,
        );
        let (reply, rule) = match pass {
            Pass::Line {
                leaves_a_prompt,
                rule,
            } => (
                crate::terminal_wire::with_line(leaves_a_prompt, run).await?,
                rule,
            ),
            Pass::Ruled(rule) => (APPROVED.scope(true, run).await?, Some(rule)),
            Pass::Ask { .. } | Pass::Closed => (run.await?, None),
        };
        if let Some(rule) = &rule {
            crate::rules_wire::announce_use(shared, rule, me).await;
        }
        let render = RenderCtx {
            now_ms: now_ms(),
            rev: rev(shared).await,
            only_project: grant.only_project,
            caller: Some(me),
        };
        let outcome = (spec.render)(reply, input, &render)?;
        return Ok(match rule {
            Some(rule) => approval::by_rule(&rule, render.now_ms, outcome),
            None => outcome,
        });
    }
    let notes = match (&caller, &typed) {
        (
            Caller::Agent { project, .. },
            Request::Pairs {
                call: forge_core::ipc_m8::PairCall::Save { doc, .. },
            },
        ) => crate::pairs_wire::agent_check(shared, Some(*project), doc)
            .await
            .map_err(|err| SurfaceError {
                message: format!("{}; nothing was asked", err.message),
                ..err
            })?,
        (
            Caller::Agent { session, .. },
            Request::Brain {
                call: forge_core::ipc_brain::BrainCall::Keep { id },
            },
        ) => {
            let (me, id) = (*session, *id);
            blocking(&shared.store, move |s| {
                crate::brain_wire::card_notes(s, me, id)
            })
            .await
            .map_err(|err| internal(&err))?
            .ok_or_else(|| {
                nothing_asked(
                    SurfaceErrorCode::NotFound,
                    format!("there is no lesson #{}", id.0),
                    "forge_read(\"brain\") lists them".to_owned(),
                )
            })?
        }
        (Caller::Agent { .. }, _) if grant.ask && approval::sets_forge_up(spec.id) => {
            ACTOR
                .scope(
                    caller.session(),
                    crate::setup_wire::card_notes(shared, spec.id, &mut typed),
                )
                .await?
        }
        (
            Caller::Agent { session, .. },
            Request::Seo {
                call:
                    SeoCall::DeepRun {
                        site,
                        project,
                        engine,
                        model,
                    },
            },
        ) if grant.ask => crate::seo_wire::deep::card_notes(
            shared,
            *session,
            *site,
            *project,
            *engine,
            model.clone(),
        )
        .await
        .map_err(|why| {
            nothing_asked(
                SurfaceErrorCode::Unavailable,
                why,
                "tell the user what is needed, then ask again".to_owned(),
            )
        })?,
        _ => Vec::new(),
    };
    if grant.ask {
        let (
            Some(cap),
            Caller::Agent {
                session: me,
                project: own,
                ..
            },
        ) = (cap, &caller)
        else {
            return Err(refuse(
                SurfaceErrorCode::Internal,
                format!("`{}` needs an approval but the caller has no turn", spec.id),
            ));
        };
        let (me, own) = (*me, *own);
        let runs_in = match &caller {
            Caller::Agent {
                grant: WorkspaceGrant::Assistant,
                ..
            } => ProjectId(0),
            _ => own,
        };
        let others_busy = shared
            .turns
            .project_busy_except(ctx.project, Some(me))
            .await;
        runs_once_allowed(&typed, runs_in, ctx.session.as_ref(), others_busy)?;
        let mut rule = crate::rules_wire::covering(shared, spec.id, ctx.project, own, me)
            .await
            .map_err(|err| internal(&err))?;
        if spec.id == WORKFLOW_ENABLE
            && rule.as_ref().is_some_and(|rule| rule.action == CAREFUL)
            && sends_something(shared, ctx.project, input).await?
        {
            rule = None;
        }
        if as_the_person
            && matches!(spec.id, SESSION_ANSWER | SESSION_QUESTION_SKIP)
            && rule.as_ref().is_some_and(|rule| rule.action == CAREFUL)
            && let Some(found) = &ctx.session
            && !is_his(shared, found.row.session.id).await?
        {
            rule = None;
        }
        // A program the user can write over keeps its name whatever it becomes, so only the
        // person says yes to it, also under Full control.
        if matches!(
            &typed,
            Request::Pc {
                call: forge_core::ipc_pc::PcCall::Use { seen: Some(seen), .. },
            } if seen.loose
        ) {
            rule = None;
        }
        let print = match &caller {
            Caller::Agent { .. } if approval::sets_forge_up(spec.id) => {
                crate::setup_wire::card_print(shared, &typed).await?
            }
            _ => None,
        };
        if let Some(rule) = rule {
            let run = run_typed(
                shared,
                connection,
                (!as_the_person).then_some(me),
                typed,
                Exposure::Action(spec.id),
                spec.id,
            );
            let reply = APPROVED.scope(true, CARD.scope(print, run)).await?;
            crate::rules_wire::announce_use(shared, &rule, me).await;
            let render = RenderCtx {
                now_ms: now_ms(),
                rev: rev(shared).await,
                only_project: grant.only_project,
                caller: Some(me),
            };
            let outcome = (spec.render)(reply, input, &render)?;
            return Ok(approval::by_rule(&rule, render.now_ms, outcome));
        }
        let ask = Asking {
            cap,
            me,
            entry: AskFor::Static(spec),
            class,
            input,
            ctx: &ctx,
            only_project: grant.only_project,
            notes,
            print,
        };
        return ask_person(shared, ask, typed).await;
    }
    let reply = run_typed(
        shared,
        connection,
        caller.session(),
        typed,
        Exposure::Action(spec.id),
        spec.id,
    )
    .await?;
    let ctx = RenderCtx {
        now_ms: now_ms(),
        rev: rev(shared).await,
        only_project: grant.only_project,
        caller: caller.session(),
    };
    (spec.render)(reply, input, &ctx)
}

async fn his_answer_only(shared: &Shared, found: &TargetSession) -> Result<(), SurfaceError> {
    let project = found.row.session.project;
    let home = blocking(&shared.store, crate::assistant_wire::home)
        .await
        .map_err(|err| internal(&err))?;
    if home != Some(project) {
        return Ok(());
    }
    Err(refuse(
        SurfaceErrorCode::NotAllowed,
        "this is your own question; only the person answers it",
    ))
}

async fn sends_something(
    shared: &Shared,
    project: ProjectId,
    input: &serde_json::Value,
) -> Result<bool, SurfaceError> {
    let named = input.get("workflow").and_then(serde_json::Value::as_str);
    let Some(slug) = named.and_then(|text| WorkflowSlug::try_from(text).ok()) else {
        return Ok(true);
    };
    let row = blocking(&shared.store, move |s| s.workflow(project, &slug))
        .await
        .map_err(|err| internal(&err))?;
    Ok(row.is_none_or(|row| row.class > Class::Write))
}

async fn asks_by_setting(shared: &Shared, id: &str) -> Result<bool, SurfaceError> {
    let Some((_, key, ask)) = ASK_BY_SETTING.iter().find(|(action, _, _)| *action == id) else {
        return Ok(false);
    };
    let value = crate::settings_wire::value(shared, ProjectId(0), key)
        .await
        .map_err(|err| internal(&err))?;
    Ok(value.as_ref().and_then(serde_json::Value::as_str) == Some(*ask))
}

fn nothing_asked(code: SurfaceErrorCode, message: String, next: String) -> SurfaceError {
    SurfaceError {
        code,
        message: format!("{message}; nothing was asked"),
        valid: Vec::new(),
        example: None,
        next: Some(next),
    }
}

fn wait_for_turns(project: ProjectId, id: &str) -> SurfaceError {
    nothing_asked(
        SurfaceErrorCode::Busy,
        format!(
            "another session's turn is running in project {}, so `{id}` could not run even if the user allowed it",
            project.0
        ),
        format!("forge_wait([\"{SESSION_TURN_ENDED}\"]), then ask again"),
    )
}

fn runs_once_allowed(
    req: &Request,
    own: ProjectId,
    target: Option<&TargetSession>,
    others_busy: bool,
) -> Result<(), SurfaceError> {
    match req {
        Request::Rewind {
            session,
            checkpoint,
        } => {
            let project = target.map_or(own, |found| found.row.session.project);
            if project == own {
                return Err(nothing_asked(
                    SurfaceErrorCode::NotAllowed,
                    format!(
                        "`{SESSION_REWIND}` rewrites the files of project {}, where your own turn is running, so it cannot run from inside your turn",
                        own.0
                    ),
                    format!(
                        "undo single files with {REPO_DISCARD}, or end your turn and ask the user to rewind session #{} to checkpoint {checkpoint}",
                        session.0
                    ),
                ));
            }
            if others_busy {
                return Err(wait_for_turns(project, SESSION_REWIND));
            }
            Ok(())
        }
        Request::DeleteSession { session } => match target.and_then(|found| found.running_turn) {
            Some(turn) => Err(nothing_asked(
                SurfaceErrorCode::Busy,
                format!(
                    "session #{} is running turn #{}, so it cannot be deleted",
                    session.0, turn.0
                ),
                format!(
                    "{SESSION_INTERRUPT} it, or forge_wait([\"{SESSION_TURN_ENDED}\"]), then ask again"
                ),
            )),
            None => Ok(()),
        },
        Request::Repo(RepoRequest::Stage {
            project,
            mutation: StageOp::DiscardFile { .. } | StageOp::DiscardHunk { .. },
        }) if others_busy => Err(wait_for_turns(*project, REPO_DISCARD)),
        _ => Ok(()),
    }
}

struct Asking<'a> {
    cap: &'a McpCap,
    me: SessionId,
    entry: AskFor,
    class: Class,
    input: &'a serde_json::Value,
    ctx: &'a BindCtx,
    only_project: Option<ProjectId>,
    notes: Vec<String>,
    print: Option<String>,
}

async fn asker(shared: &Shared, me: SessionId) -> Result<Asker, SurfaceError> {
    blocking(&shared.store, move |s| {
        let row = s.session_row(me)?;
        let head = s.head_by_session(me)?;
        Ok(Asker::from_row(&row, head.as_ref()))
    })
    .await
    .map_err(|err| internal(&err))
}

async fn ask_person(
    shared: &Shared,
    ask: Asking<'_>,
    typed: Request,
) -> Result<ActOutcome, SurfaceError> {
    let mut intent = match &ask.entry {
        AskFor::Static(spec) => approval::intent(spec, ask.input, ask.ctx),
        AskFor::Terminal { spec, .. } => {
            forge_core::surface::terminal::command_intent(spec.id, ask.input)
        }
        AskFor::Dynamic(action) => approval::dynamic_intent(action, ask.input),
        AskFor::Engine { key, .. } => approval::Intent {
            what: key.clone(),
            targets: Vec::new(),
            undo: None,
        },
    };
    let what = intent.what.clone();
    let gate = crate::alone_wire::gate(shared, ask.me, &what).await;
    if let Gate::Aside(why) = gate {
        return Err(SurfaceError {
            next: Some("go on with the rest".to_owned()),
            ..refuse(SurfaceErrorCode::NotAllowed, why)
        });
    }
    if !shared.approvals.watched() {
        return Err(match &ask.entry {
            AskFor::Static(spec) => approval::no_window(spec),
            AskFor::Terminal { spec, .. } => {
                approval::no_window_for(spec.id, Some(forge_core::surface::grants::PERSON_PAGE))
            }
            AskFor::Dynamic(action) => approval::no_window_for(&action.id, Some(PLUGINS_PAGE)),
            AskFor::Engine { key, .. } => {
                approval::no_window_for(key, Some(forge_core::surface::grants::PERSON_PAGE))
            }
        });
    }
    let asker = asker(shared, ask.me).await?;
    intent.targets.extend(ask.notes);
    let project = ask.ctx.project;
    let (class, entry) = (ask.class, ask.entry.clone());
    let (exact, guarded) = match &entry {
        AskFor::Terminal {
            exact, forge_files, ..
        } => (exact.clone(), *forge_files),
        _ => (None, false),
    };
    crate::approvals::sweep(&shared.hub, &shared.approvals, &shared.caps).await;
    let opened = shared.approvals.open_capped(|id| Ask {
        view: ApprovalView::for_entry(id, project, asker, entry.id(), class, intent, now_ms())
            .exactly(exact)
            .guarding(guarded),
        cap: ask.cap.clone(),
        entry,
        input: ask.input.clone(),
        typed,
        only_project: ask.only_project,
        print: ask.print,
    });
    let (view, mut answer) = opened.map_err(|why| SurfaceError {
        next: Some(format!(
            "wait for the user to answer the open cards (forge_wait([\"{APPROVAL_DECIDED}\"])), then ask again"
        )),
        ..refuse(SurfaceErrorCode::Busy, format!("{why}; nothing was asked"))
    })?;
    crate::approvals::requested(&shared.hub, &view).await;
    if let Gate::Watched = gate {
        crate::alone_wire::watch_card(shared, ask.me, view.id, what);
    }
    crate::approvals::sweep(&shared.hub, &shared.approvals, &shared.caps).await;
    let answer = match tokio::time::timeout(shared.approval_wait, &mut answer).await {
        Ok(answer) => answer,
        Err(_) if shared.approvals.detach(view.id) => {
            return Err(approval::still_waiting(&view));
        }
        Err(_) => answer.await,
    };
    answered(&view, answer.ok())
}

pub(crate) fn answered(
    view: &ApprovalView,
    answer: Option<Answer>,
) -> Result<ActOutcome, SurfaceError> {
    match answer {
        Some(Answer::Ran(Ok(outcome))) => Ok(approval::allowed(view, outcome)),
        Some(Answer::Ran(Err(err))) => Err(SurfaceError {
            message: format!(
                "the user allowed approval #{} but it failed: {}",
                view.id.0, err.message
            ),
            ..err
        }),
        Some(Answer::Denied) => Err(approval::denied(view)),
        Some(Answer::Expired) | None => Err(approval::expired(view)),
    }
}

pub(crate) async fn run_approved(
    shared: &Shared,
    connection: &ConnectionState,
    ask: &Ask,
) -> Result<ActOutcome, SurfaceError> {
    let me = ask.view.asker.session;
    let spec = match &ask.entry {
        AskFor::Static(spec) | AskFor::Terminal { spec, .. } => *spec,
        AskFor::Dynamic(action) => {
            return run_dynamic(shared, connection, Some(me), ask.typed.clone(), action).await;
        }
        AskFor::Engine { .. } => {
            return Ok(ActOutcome {
                text: format!("{} may go ahead", ask.view.asker.short()),
                data: serde_json::Value::Null,
                undo: None,
            });
        }
    };
    if ask.print.is_some() && !crate::setup_wire::checks_its_card(&ask.typed) {
        let now = crate::setup_wire::card_print(shared, &ask.typed).await?;
        if now != ask.print {
            return Err(crate::setup_wire::card_stale(spec.id));
        }
    }
    let reply = APPROVED
        .scope(
            true,
            CARD.scope(
                ask.print.clone(),
                run_typed(
                    shared,
                    connection,
                    (spec.class != Class::Admin).then_some(me),
                    ask.typed.clone(),
                    Exposure::Action(spec.id),
                    spec.id,
                ),
            ),
        )
        .await?;
    let ctx = RenderCtx {
        now_ms: now_ms(),
        rev: rev(shared).await,
        only_project: ask.only_project,
        caller: Some(me),
    };
    (spec.render)(reply, &ask.input, &ctx)
}

pub(crate) fn read<'a>(
    shared: &'a Shared,
    connection: &'a ConnectionState,
    cap: Option<McpCap>,
    person: Option<PersonTarget>,
    resource: &'a str,
    params: serde_json::Value,
) -> ReplyFuture<'a> {
    Box::pin(async move {
        Reply::Read {
            result: read_outcome(shared, connection, cap.as_ref(), person, resource, &params).await,
        }
    })
}

async fn read_outcome(
    shared: &Shared,
    connection: &ConnectionState,
    cap: Option<&McpCap>,
    person: Option<PersonTarget>,
    resource: &str,
    params: &serde_json::Value,
) -> Result<ReadOutcome, SurfaceError> {
    let caller = caller(shared, cap).await?;
    let person = person_target(shared, &caller, person).await?;
    let spec = catalogue().resource(resource)?;
    validate_read(spec, params)?;
    let fallback = person_session(person, params, spec.scope, &spec.params);
    let session =
        prefetch_session(shared, &caller, params, fallback, spec.scope, Class::Read).await?;
    let target = input_project(params)
        .or(session.as_ref().map(|found| found.row.session.project))
        .or(person.project)
        .or_else(|| whole_app(&caller, spec.id, params));
    keep_out_of_home(shared, &caller, target).await?;
    let grant = authorize(&caller, Class::Read, spec.scope, target, false, || {
        if spec.params.props.iter().any(|prop| prop.name == "session") {
            missing_session(spec.id, &spec.params, "forge_read")
        } else {
            missing_project(
                spec.id,
                &spec.params,
                format!("forge_read(\"{}\", {{\"project\": 1}})", spec.id),
            )
        }
    })?;
    let ctx = bind_ctx(shared, &caller, &grant, session).await?;
    let typed = (spec.bind)(params, &ctx)?;
    check_target(
        shared,
        connection,
        &caller,
        Class::Read,
        &grant,
        &ctx,
        &typed,
    )
    .await?;
    let reply = run_typed(
        shared,
        connection,
        caller.session(),
        typed,
        Exposure::Resource(spec.id),
        spec.id,
    )
    .await?;
    let ctx = RenderCtx {
        now_ms: now_ms(),
        rev: rev(shared).await,
        only_project: if resource == PROJECT_ACTIVITY && reads_workspace(&caller) {
            None
        } else {
            grant.only_project
        },
        caller: caller.session(),
    };
    (spec.render)(reply, params, &ctx)
}

pub(crate) async fn wait(
    shared: &Shared,
    cap: Option<McpCap>,
    topics: &[String],
    session: Option<SessionId>,
    budget_s: u32,
    after: Option<u64>,
) -> Reply {
    Reply::Waited {
        result: wait_outcome(shared, cap.as_ref(), topics, session, budget_s, after).await,
    }
}

async fn session_project(shared: &Shared, session: SessionId) -> Option<ProjectId> {
    blocking(&shared.store, move |s| s.session_row(session))
        .await
        .ok()
        .map(|row| row.session.project)
}

fn topic_session(topic: &Topic) -> Option<SessionId> {
    topic
        .as_str()
        .strip_prefix("session:")?
        .parse()
        .ok()
        .map(SessionId)
}

fn topic_project(topic: &Topic) -> Option<ProjectId> {
    topic
        .as_str()
        .strip_prefix("project:")?
        .parse()
        .ok()
        .map(ProjectId)
}

fn topic_site(topic: &Topic) -> Option<SiteId> {
    topic
        .as_str()
        .strip_prefix("site:")?
        .parse()
        .ok()
        .map(SiteId)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopicOwner {
    Project(ProjectId),
    Session(SessionId),
    Site(SiteId),
    Nobody,
}

fn topic_owner(topic: &Topic) -> TopicOwner {
    match (
        topic_project(topic),
        topic_session(topic),
        topic_site(topic),
    ) {
        (Some(project), _, _) => TopicOwner::Project(project),
        (None, Some(session), _) => TopicOwner::Session(session),
        (None, None, Some(site)) => TopicOwner::Site(site),
        (None, None, None) => TopicOwner::Nobody,
    }
}

#[derive(Debug, Default)]
struct OwnerCache {
    sessions: HashMap<SessionId, Option<ProjectId>>,
    sites: HashMap<SiteId, Option<ProjectId>>,
}

async fn site_project(shared: &Shared, site: SiteId) -> Option<ProjectId> {
    blocking(&shared.store, move |s| s.site(site))
        .await
        .ok()
        .flatten()
        .and_then(|record| record.project)
}

fn deliver(
    spec: &EventSpec,
    event: &Event,
    own: Option<ProjectId>,
    project: Option<ProjectId>,
) -> Option<String> {
    if own.is_some_and(|own| project != Some(own)) && !app_wide(event) {
        return None;
    }
    (spec.render)(event)
}

fn app_wide(event: &Event) -> bool {
    APP_WIDE_EVENTS.contains(&event.kind.as_str())
        && matches!(topic_owner(&event.topic), TopicOwner::Nobody)
}

async fn event_line(
    shared: &Shared,
    specs: &[&'static EventSpec],
    event: &Event,
    own: Option<ProjectId>,
    workspace: bool,
    owners: &mut OwnerCache,
) -> Option<String> {
    let spec = specs.iter().find(|spec| spec.hub_kind == event.kind)?;
    let own = if workspace && spec.topic == ACTIVITY_CHANGED {
        None
    } else {
        own
    };
    let project = match (own, topic_owner(&event.topic)) {
        (None, _) | (Some(_), TopicOwner::Nobody) => None,
        (Some(_), TopicOwner::Project(project)) => Some(project),
        (Some(_), TopicOwner::Session(session)) => match owners.sessions.get(&session) {
            Some(project) => *project,
            None => {
                let project = session_project(shared, session).await;
                owners.sessions.insert(session, project);
                project
            }
        },
        (Some(_), TopicOwner::Site(site)) => match owners.sites.get(&site) {
            Some(project) => *project,
            None => {
                let project = site_project(shared, site).await;
                owners.sites.insert(site, project);
                project
            }
        },
    };
    deliver(spec, event, own, project)
}

fn event_session(event: &Event) -> Option<SessionId> {
    topic_session(&event.topic).or_else(|| {
        ["/approval/asker/session", "/session"]
            .iter()
            .find_map(|at| event.payload.pointer(at)?.as_i64())
            .map(SessionId)
    })
}

fn own_decision(event: &Event, me: Option<SessionId>) -> Option<ApprovalId> {
    if event.kind != APPROVAL_DECIDED {
        return None;
    }
    let approval = event.payload.get("approval")?;
    let asker = approval.get("asker")?.get("session")?.as_i64()?;
    if me != Some(SessionId(asker)) {
        return None;
    }
    approval.get("id")?.as_u64().map(ApprovalId)
}

async fn wait_outcome(
    shared: &Shared,
    cap: Option<&McpCap>,
    topics: &[String],
    session: Option<SessionId>,
    budget_s: u32,
    after: Option<u64>,
) -> Result<WaitOutcome, SurfaceError> {
    let caller = caller(shared, cap).await?;
    let cat = catalogue();
    let specs: Vec<&'static EventSpec> = if topics.is_empty() {
        cat.events.clone()
    } else {
        topics
            .iter()
            .map(|topic| cat.event(topic))
            .collect::<Result<_, _>>()?
    };
    let everywhere = matches!(
        caller,
        Caller::Agent {
            grant: WorkspaceGrant::Assistant,
            ..
        }
    );
    let own = caller.project().filter(|_| !everywhere);
    let workspace = reads_workspace(&caller);
    if let Some(session) = session {
        let project = session_project(shared, session)
            .await
            .ok_or_else(|| no_session(session))?;
        if own.is_some_and(|own| own != project) {
            return Err(needs_grant(project));
        }
    }
    let last: Option<EventSeq> = blocking(&shared.store, |s| s.last_event_seq())
        .await
        .map_err(|err| internal(&err))?;
    let newest = last.map_or(0, |seq| seq.0);
    let heard = match (cap, after) {
        (Some(cap), None) => Some(shared.caps.heard(cap)),
        _ => None,
    };
    let start = match (after, &heard) {
        (Some(after), _) => Some(after),
        (None, Some(heard)) => specs
            .iter()
            .map(|spec| heard.up_to(spec.topic, session).unwrap_or(newest))
            .min(),
        (None, None) => None,
    };
    let start = last.map(|last| EventSeq(start.unwrap_or(last.0).min(last.0)));
    let mut rev = start.map_or(0, |seq| seq.0);
    let hears_approvals = specs.iter().any(|spec| spec.topic == APPROVAL_DECIDED);
    if let (Some(cap), true) = (cap, hears_approvals) {
        let unheard = shared.approvals.unheard(cap);
        if !unheard.is_empty() {
            return Ok(WaitOutcome {
                timed_out: false,
                lines: unheard,
                rev,
            });
        }
    }
    let mut subscription = shared
        .hub
        .subscribe(start, None)
        .await
        .map_err(|err| internal(&err))?;
    let deadline = tokio::time::Instant::now() + wait_budget(budget_s);
    let mut owners = OwnerCache::default();
    let mut lines = Vec::new();
    while lines.len() < MAX_WAIT_LINES {
        let next = if lines.is_empty() {
            tokio::time::timeout_at(deadline, subscription.next()).await
        } else {
            tokio::time::timeout(Duration::ZERO, subscription.next()).await
        };
        let event = match next {
            Ok(Some(Ok(event))) => event,
            Ok(Some(Err(err))) => return Err(internal(&err)),
            Ok(None) | Err(_) => break,
        };
        rev = event.seq.0;
        let about = event_session(&event);
        if session.is_some_and(|session| about.map_or(topics.is_empty(), |about| about != session))
        {
            continue;
        }
        if let Some(heard) = &heard
            && let Some(spec) = specs.iter().find(|spec| spec.hub_kind == event.kind)
            && event.seq.0 <= heard.up_to(spec.topic, about.or(session)).unwrap_or(newest)
        {
            continue;
        }
        if let (Some(cap), true, Some(id)) =
            (cap, hears_approvals, own_decision(&event, caller.session()))
        {
            lines.extend(shared.approvals.take_unheard(cap, id));
            continue;
        }
        if let Some(line) = event_line(shared, &specs, &event, own, workspace, &mut owners).await {
            lines.push(line);
        }
    }
    if let Some(cap) = cap {
        let topics = specs.iter().map(|spec| spec.topic);
        shared
            .caps
            .note_heard(cap, |heard| heard.waited(topics, session, rev));
    }
    Ok(WaitOutcome {
        timed_out: lines.is_empty(),
        lines,
        rev,
    })
}
