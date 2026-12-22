use serde_json::{Value, json};

use super::catalogue::{ReadFormat, cut, input_project, snake, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::sessions::PROJECT;
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::hydra::RoleId;
use crate::ipc::{Reply, Request};
use crate::ipc_m8::{CallRefusal, GrantCall, GrantReply, RuleCall};
use crate::settings::{WORKSPACE_GRANT, WORKSPACE_GRANT_LEADS, WORKSPACE_GRANT_ROLES};
use crate::views_m8::{GrantValue, GrantsView};

pub const FEATURE: &str = "permissions";
pub const GRANTS: &str = "grants";
pub const GRANT_SET: &str = "grant.set";
pub const GRANT_LEADS_SET: &str = "grant.leads.set";
pub const APPROVAL_RULES: &str = "approval.rules";
pub const APPROVAL_RULE_ADD: &str = "approval.rule.add";
pub const APPROVAL_RULE_REMOVE: &str = "approval.rule.remove";

pub const LATER: &[&str] = &[];
pub const RULES_LATER: &[&str] = &[];

pub const PERSON_PAGE: &str = "Settings › Permissions";
pub const LEAD_ROLE: &str = "lead";

const CAP: usize = super::sessions::TEXT_CAP_BYTES;
const WHY_CHARS: usize = 400;
const VALUES: &[&str] = &["none", "read", "write", "project"];

const ROLE: Prop = Prop {
    name: "role",
    ty: Ty::Str { max_len: 24 },
    required: false,
    help: "a head role id, or lead for top-level sessions; leave out for the project value",
};

const VALUE: Prop = Prop {
    name: "value",
    ty: Ty::Enum(VALUES),
    required: true,
    help: "none, read or write; project makes a role follow the project value",
};

const ON: Prop = Prop {
    name: "on",
    ty: Ty::Bool,
    required: true,
    help: "true gives lead sessions people started read and write in every project",
};

pub static RESOURCES: [ResourceSpec; 1] = [ResourceSpec {
    id: GRANTS,
    feature: FEATURE,
    help: "how far this session may reach into other projects, and why",
    label: "Show permissions",
    scope: Scope::Project,
    params: Schema { props: &[PROJECT] },
    fields: &[
        "project",
        "project_value",
        "roles",
        "leads",
        "effective",
        "why",
        "rules",
    ],
    bind: bind_show,
    render: render_show,
}];

pub static ACTIONS: [ActionSpec; 2] = [
    ActionSpec {
        id: GRANT_SET,
        feature: FEATURE,
        help: "set a project's workspace grant or one role's override; people only",
        label: "Set a permission",
        class: Class::Admin,
        scope: Scope::Project,
        input: Schema {
            props: &[VALUE, ROLE, PROJECT],
        },
        output: "old, new",
        example: r#"{"role": "reviewer", "value": "read"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::Token,
        bind: bind_set,
        render: render_set,
        self_service: false,
        person: Some(PERSON_PAGE),
    },
    ActionSpec {
        id: GRANT_LEADS_SET,
        feature: FEATURE,
        help: "let lead sessions people started read and write everywhere; people only",
        label: "Let lead sessions act anywhere",
        class: Class::Admin,
        scope: Scope::App,
        input: Schema { props: &[ON] },
        output: "on, was",
        example: r#"{"on": true}"#,
        errors: &[SurfaceErrorCode::BadInput, SurfaceErrorCode::NotAllowed],
        undo: Undo::Token,
        bind: bind_leads,
        render: render_leads,
        self_service: false,
        person: Some(PERSON_PAGE),
    },
];

pub static EVENTS: [EventSpec; 0] = [];

pub fn grant_value(text: &str) -> Option<GrantValue> {
    match text {
        "none" => Some(GrantValue::None),
        "read" => Some(GrantValue::Read),
        "write" => Some(GrantValue::Write),
        "project" => Some(GrantValue::Project),
        _ => None,
    }
}

fn ask_the_user() -> Option<String> {
    Some(format!("ask the user ({PERSON_PAGE})"))
}

fn bad(message: String, example: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message,
        valid: Vec::new(),
        example: Some(format!("forge_do(\"{GRANT_SET}\", {example})")),
        next: None,
    }
}

fn bind_show(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Grants {
        call: GrantCall::Show {
            project: input_project(params).unwrap_or(ctx.project),
        },
    })
}

fn bind_set(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let text = input
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let value = grant_value(text).ok_or_else(|| {
        bad(
            format!("`value` must be one of {}", VALUES.join(", ")),
            r#"{"value": "read"}"#,
        )
    })?;
    let role = match input.get("role").and_then(Value::as_str) {
        Some(role) => Some(RoleId::try_from(role).map_err(|_| {
            bad(
                format!("`{}` is not a role id", cut(role, 24)),
                r#"{"role": "reviewer", "value": "read"}"#,
            )
        })?),
        None => None,
    };
    if role.is_none() && value == GrantValue::Project {
        return Err(bad(
            "`project` is only for a role; the project value is none, read or write".to_owned(),
            r#"{"value": "read"}"#,
        ));
    }
    Ok(Request::Grants {
        call: GrantCall::Set {
            project: input_project(input).unwrap_or(ctx.project),
            role,
            value,
        },
    })
}

fn bind_leads(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Grants {
        call: GrantCall::Leads {
            on: input.get("on").and_then(Value::as_bool) == Some(true),
        },
    })
}

fn teach(refusal: CallRefusal) -> SurfaceError {
    let (code, next) = match &refusal {
        CallRefusal::NotFound { .. } => (
            SurfaceErrorCode::NotFound,
            Some("forge_read(\"projects\") lists the projects".to_owned()),
        ),
        CallRefusal::PeopleOnly { .. } => (SurfaceErrorCode::NotAllowed, ask_the_user()),
        CallRefusal::Invalid { .. } | CallRefusal::Exists { .. } | CallRefusal::TooLarge { .. } => {
            (SurfaceErrorCode::BadInput, None)
        }
        CallRefusal::Stale { .. } => (
            SurfaceErrorCode::Stale,
            Some(format!("forge_read(\"{GRANTS}\")")),
        ),
        CallRefusal::Busy { .. } => (SurfaceErrorCode::Busy, None),
        CallRefusal::Failed { .. } => (SurfaceErrorCode::Internal, None),
    };
    let message = match refusal {
        CallRefusal::PeopleOnly { why } => why,
        other => other.to_string(),
    };
    SurfaceError {
        code,
        message,
        valid: Vec::new(),
        example: None,
        next,
    }
}

fn reply_of(reply: Reply, id: &str) -> Result<GrantReply, SurfaceError> {
    match reply {
        Reply::Grants {
            reply: GrantReply::Refused(refusal),
        } => Err(teach(refusal)),
        Reply::Grants { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

fn show_text(view: &GrantsView, ctx: &RenderCtx) -> String {
    let roles = if view.roles.is_empty() {
        "none".to_owned()
    } else {
        view.roles
            .iter()
            .map(|(role, value)| format!("{}={}", role.as_str(), snake(value)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let whose = ctx.caller.map_or_else(
        || "lead sessions you start".to_owned(),
        |session| format!("session #{}", session.0),
    );
    let mut text = format!(
        "{GRANTS} · project {}\nproject value ({WORKSPACE_GRANT}): {}\nrole overrides ({WORKSPACE_GRANT_ROLES}): {roles}\nlead switch ({WORKSPACE_GRANT_LEADS}): {} (gives lead sessions people started read and write everywhere)\neffective for {whose}: {}; {}",
        view.project.0,
        snake(&view.project_value),
        on_off(view.leads),
        snake(&view.effective),
        cut(&view.why, WHY_CHARS),
    );
    if !view.rules.is_empty() {
        text.push_str(&format!(
            "\nstanding rules here: {}; forge_read(\"{APPROVAL_RULES}\") lists them",
            view.rules.len()
        ));
    }
    if ctx.caller.is_some() {
        text.push_str(&format!(
            "\nreads elsewhere need read, writes need write; to change any of this, ask the user ({PERSON_PAGE})"
        ));
    }
    if text.len() > CAP {
        text = cut(&text, CAP);
    }
    text
}

fn render_show(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let GrantReply::View(view) = reply_of(reply, GRANTS)? else {
        return Err(unexpected_reply(GRANTS));
    };
    let data = serde_json::to_value(&view).unwrap_or(Value::Null);
    let text = if ReadFormat::of(params) == ReadFormat::Json {
        data.to_string()
    } else {
        show_text(&view, ctx)
    };
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more: None,
    })
}

fn render_set(reply: Reply, _input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let GrantReply::Set {
        project,
        role,
        old,
        new,
    } = reply_of(reply, GRANT_SET)?
    else {
        return Err(unexpected_reply(GRANT_SET));
    };
    let (what, role_part) = match &role {
        Some(role) => (
            format!("{WORKSPACE_GRANT_ROLES}: {}", role.as_str()),
            format!(", \"role\": {}", json!(role.as_str())),
        ),
        None => (WORKSPACE_GRANT.to_owned(), String::new()),
    };
    Ok(ActOutcome {
        text: format!(
            "{what} = {} in project {} (was {})",
            snake(&new),
            project.0,
            snake(&old)
        ),
        data: json!({"project": project, "role": role, "old": old, "new": new}),
        undo: Some(format!(
            "forge_do(\"{GRANT_SET}\", {{\"project\": {}{role_part}, \"value\": {}}})",
            project.0,
            json!(snake(&old))
        )),
    })
}

fn render_leads(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let GrantReply::Leads { on, was } = reply_of(reply, GRANT_LEADS_SET)? else {
        return Err(unexpected_reply(GRANT_LEADS_SET));
    };
    Ok(ActOutcome {
        text: format!(
            "lead switch {} (was {}): lead sessions people started {} read and write every project; heads keep their role's grant",
            on_off(on),
            on_off(was),
            if on { "may" } else { "no longer" }
        ),
        data: json!({"on": on, "was": was}),
        undo: Some(format!(
            "forge_do(\"{GRANT_LEADS_SET}\", {{\"on\": {was}}})"
        )),
    })
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &GrantCall) -> Exposure {
    match call {
        GrantCall::Show { .. } => Exposure::Resource(GRANTS),
        GrantCall::Set { .. } => Exposure::Action(GRANT_SET),
        GrantCall::Leads { .. } => Exposure::Action(GRANT_LEADS_SET),
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn rules_exposure(call: &RuleCall) -> Exposure {
    match call {
        RuleCall::List { .. } => Exposure::Resource(APPROVAL_RULES),
        RuleCall::Add { .. } => Exposure::Action(APPROVAL_RULE_ADD),
        RuleCall::Remove { .. } => Exposure::Action(APPROVAL_RULE_REMOVE),
    }
}
