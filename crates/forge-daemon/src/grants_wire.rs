use forge_core::hydra::RoleId;
use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_m8::{CallRefusal, GrantCall, GrantReply, RuleCall, RuleReply};
use forge_core::ipc_settings::{SettingSet, SettingsError, SettingsLayer, SettingsReply};
use forge_core::settings::{
    WORKSPACE_GRANT, WORKSPACE_GRANT_LEADS, WORKSPACE_GRANT_ROLES, role_grant,
};
use forge_core::surface::grants::{LEAD_ROLE, PERSON_PAGE, grant_value};
use forge_core::views_m8::{GrantValue, GrantsView};
use forge_core::{ProjectId, SessionId};
use forge_store::StoreError;
use serde_json::{Value, json};

use crate::hub::blocking;
use crate::server::{Shared, store_error};
use crate::settings_wire;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Seat {
    Lead { by_person: bool },
    Head { role: String },
}

impl Seat {
    fn role(&self) -> &str {
        match self {
            Seat::Lead { .. } => LEAD_ROLE,
            Seat::Head { role } => role,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Standing {
    pub(crate) project_value: GrantValue,
    pub(crate) roles: Vec<(String, GrantValue)>,
    pub(crate) leads: bool,
}

fn name(value: GrantValue) -> &'static str {
    match value {
        GrantValue::None => "none",
        GrantValue::Read => "read",
        GrantValue::Write => "write",
        GrantValue::Project => "project",
    }
}

pub(crate) fn effective(standing: &Standing, seat: &Seat) -> (GrantValue, String) {
    if standing.leads && *seat == (Seat::Lead { by_person: true }) {
        return (
            GrantValue::Write,
            format!(
                "a person started this lead session and the lead switch ({WORKSPACE_GRANT_LEADS}) is on"
            ),
        );
    }
    let role = seat.role();
    let switch = match seat {
        _ if !standing.leads => "",
        Seat::Lead { .. } => "an agent started this session, so the lead switch does not apply; ",
        Seat::Head { .. } => "heads keep their role's grant, so the lead switch does not apply; ",
    };
    let project = name(standing.project_value);
    let found = standing
        .roles
        .iter()
        .find(|(known, _)| known == role)
        .map(|(_, value)| *value);
    match found {
        Some(GrantValue::Project) | None => {
            let rule = match found {
                Some(_) => format!("role {role} follows the project"),
                None => format!("no override for role {role}"),
            };
            (
                standing.project_value,
                format!("{switch}{rule}; project value ({WORKSPACE_GRANT}) is {project}"),
            )
        }
        Some(value) => (
            value,
            format!(
                "{switch}role override {role}={} ({WORKSPACE_GRANT_ROLES})",
                name(value)
            ),
        ),
    }
}

fn refused(refusal: CallRefusal) -> Reply {
    Reply::Grants {
        reply: GrantReply::Refused(refusal),
    }
}

fn people_only(what: &str) -> Reply {
    refused(CallRefusal::PeopleOnly {
        why: format!(
            "only people can change {what}; the user changes it in {PERSON_PAGE}, agents never do"
        ),
    })
}

pub(crate) async fn seat(shared: &Shared, session: SessionId) -> Result<Seat, StoreError> {
    blocking(&shared.store, move |s| {
        if let Some(head) = s.head_by_session(session)? {
            return Ok(Seat::Head {
                role: head.role.as_str().to_owned(),
            });
        }
        Ok(Seat::Lead {
            by_person: s.session_origin(session)?.is_none(),
        })
    })
    .await
}

fn role_lines(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|line| role_grant(line).is_some())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_roles(lines: &[String]) -> Vec<(String, GrantValue)> {
    lines
        .iter()
        .filter_map(|line| role_grant(line))
        .map(|(role, value)| (role.to_owned(), value))
        .collect()
}

async fn stored_roles(shared: &Shared, project: ProjectId) -> Result<Vec<String>, StoreError> {
    let value = settings_wire::value(shared, project, WORKSPACE_GRANT_ROLES).await?;
    Ok(role_lines(value.as_ref()))
}

pub(crate) async fn standing(shared: &Shared, project: ProjectId) -> Result<Standing, StoreError> {
    let project_value = settings_wire::value(shared, project, WORKSPACE_GRANT)
        .await?
        .as_ref()
        .and_then(Value::as_str)
        .and_then(grant_value)
        .filter(|value| *value != GrantValue::Project)
        .unwrap_or(GrantValue::None);
    let leads = settings_wire::value(shared, project, WORKSPACE_GRANT_LEADS)
        .await?
        .and_then(|on| on.as_bool())
        .unwrap_or(false);
    Ok(Standing {
        project_value,
        roles: parse_roles(&stored_roles(shared, project).await?),
        leads,
    })
}

pub(crate) async fn session_grant(
    shared: &Shared,
    session: SessionId,
    project: ProjectId,
) -> Result<GrantValue, StoreError> {
    let reaches_all = blocking(&shared.store, move |s| {
        Ok(crate::rules_wire::full_everywhere(s)?
            || crate::his_rules::master_of(s, session)?.is_some())
    })
    .await?;
    if reaches_all {
        return Ok(GrantValue::Write);
    }
    let seat = seat(shared, session).await?;
    let standing = standing(shared, project).await?;
    Ok(effective(&standing, &seat).0)
}

async fn project_known(shared: &Shared, project: ProjectId) -> Result<bool, IpcError> {
    let projects = blocking(&shared.store, |s| s.projects())
        .await
        .map_err(|err| store_error(&err))?;
    Ok(projects.iter().any(|known| known.id == project))
}

fn no_project(project: ProjectId) -> Reply {
    refused(CallRefusal::NotFound {
        what: format!("project {}", project.0),
    })
}

async fn show(
    shared: &Shared,
    actor: Option<SessionId>,
    project: ProjectId,
) -> Result<Reply, IpcError> {
    if !project_known(shared, project).await? {
        return Ok(no_project(project));
    }
    let seat = match actor {
        Some(session) => seat(shared, session)
            .await
            .map_err(|err| store_error(&err))?,
        None => Seat::Lead { by_person: true },
    };
    let standing = standing(shared, project)
        .await
        .map_err(|err| store_error(&err))?;
    let (effective, why) = effective(&standing, &seat);
    let roles = standing
        .roles
        .iter()
        .filter_map(|(role, value)| {
            RoleId::try_from(role.as_str())
                .ok()
                .map(|role| (role, *value))
        })
        .collect();
    let rules = match crate::rules_wire::handle(
        shared,
        None,
        RuleCall::List {
            project: Some(project),
        },
    )
    .await?
    {
        Reply::Rules {
            reply: RuleReply::Rules(rows),
        } => rows
            .into_iter()
            .filter(|rule| rule.project == project)
            .collect(),
        _ => Vec::new(),
    };
    Ok(Reply::Grants {
        reply: GrantReply::View(GrantsView {
            project,
            project_value: standing.project_value,
            roles,
            leads: standing.leads,
            effective,
            why,
            rules,
        }),
    })
}

fn refusal_of(err: SettingsError) -> CallRefusal {
    match err {
        SettingsError::Stale { current } => CallRefusal::Stale { current },
        SettingsError::PeopleOnly { why, .. } => CallRefusal::PeopleOnly { why },
        SettingsError::WrongKind { expected, .. } => CallRefusal::Invalid {
            field: "value".to_owned(),
            why: expected,
        },
        other @ (SettingsError::UnknownKey { .. } | SettingsError::LayerNotAllowed { .. }) => {
            CallRefusal::Failed {
                what: "the permission change".to_owned(),
                detail: other.to_string(),
            }
        }
    }
}

async fn write(
    shared: &Shared,
    project: ProjectId,
    layer: SettingsLayer,
    key: &str,
    value: Option<Value>,
) -> Result<Option<CallRefusal>, IpcError> {
    let set = SettingSet {
        project,
        layer,
        key: key.to_owned(),
        value,
        rev: None,
    };
    match settings_wire::set(shared, set).await? {
        Reply::Settings {
            reply: SettingsReply::Set { .. },
        } => Ok(None),
        Reply::Settings {
            reply: SettingsReply::Refused(err),
        } => Ok(Some(refusal_of(err))),
        _ => Err(IpcError {
            code: IpcErrorCode::Internal,
            message: "settings answered a permission change unexpectedly".to_owned(),
        }),
    }
}

async fn set(
    shared: &Shared,
    project: ProjectId,
    role: Option<RoleId>,
    value: GrantValue,
) -> Result<Reply, IpcError> {
    if !project_known(shared, project).await? {
        return Ok(no_project(project));
    }
    let Some(role) = role else {
        if value == GrantValue::Project {
            return Ok(refused(CallRefusal::Invalid {
                field: "value".to_owned(),
                why: "project is only for a role; the project value is none, read or write"
                    .to_owned(),
            }));
        }
        let old = standing(shared, project)
            .await
            .map_err(|err| store_error(&err))?
            .project_value;
        let new = Some(json!(name(value)));
        if let Some(refusal) = write(
            shared,
            project,
            SettingsLayer::Project,
            WORKSPACE_GRANT,
            new,
        )
        .await?
        {
            return Ok(refused(refusal));
        }
        return Ok(Reply::Grants {
            reply: GrantReply::Set {
                project,
                role: None,
                old,
                new: value,
            },
        });
    };
    let lines = stored_roles(shared, project)
        .await
        .map_err(|err| store_error(&err))?;
    let old = parse_roles(&lines)
        .into_iter()
        .find(|(known, _)| known == role.as_str())
        .map_or(GrantValue::Project, |(_, value)| value);
    let mut kept: Vec<String> = lines
        .into_iter()
        .filter(|line| role_grant(line).is_none_or(|(known, _)| known != role.as_str()))
        .collect();
    if value != GrantValue::Project {
        kept.push(format!("{}={}", role.as_str(), name(value)));
    }
    let new = (!kept.is_empty()).then(|| json!(kept));
    if let Some(refusal) = write(
        shared,
        project,
        SettingsLayer::Project,
        WORKSPACE_GRANT_ROLES,
        new,
    )
    .await?
    {
        return Ok(refused(refusal));
    }
    Ok(Reply::Grants {
        reply: GrantReply::Set {
            project,
            role: Some(role),
            old,
            new: value,
        },
    })
}

async fn leads(shared: &Shared, on: bool) -> Result<Reply, IpcError> {
    let was = settings_wire::value(shared, ProjectId(0), WORKSPACE_GRANT_LEADS)
        .await
        .map_err(|err| store_error(&err))?
        .and_then(|on| on.as_bool())
        .unwrap_or(false);
    if let Some(refusal) = write(
        shared,
        ProjectId(0),
        SettingsLayer::App,
        WORKSPACE_GRANT_LEADS,
        Some(json!(on)),
    )
    .await?
    {
        return Ok(refused(refusal));
    }
    Ok(Reply::Grants {
        reply: GrantReply::Leads { on, was },
    })
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: GrantCall,
) -> Result<Reply, IpcError> {
    match call {
        GrantCall::Show { project } => show(shared, actor, project).await,
        GrantCall::Set { .. } if actor.is_some() => Ok(people_only("workspace grants")),
        GrantCall::Leads { .. } if actor.is_some() => Ok(people_only("the lead switch")),
        GrantCall::Set {
            project,
            role,
            value,
        } => set(shared, project, role, value).await,
        GrantCall::Leads { on } => leads(shared, on).await,
    }
}
