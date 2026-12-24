use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use forge_core::hydra::RoleId;
use forge_core::ipc::{IpcError, Reply};
use forge_core::ipc_m8::{CallRefusal, RuleCall, RuleDraft, RuleId, RuleReply};
use forge_core::settings::FULL_CONTROL;
use forge_core::surface::Class;
use forge_core::surface::approval::{
    AUTO, EVERYTHING, FULL, FULL_EVERYWHERE, HIS_PERMISSIONS, RULE_CHANGED, RULE_DAYS_MAX,
    RULE_USED, everything_covers, full_covers, rule_changed_payload, rule_expires, rule_refusal,
    rule_used_payload,
};
use forge_core::surface::grants::{LEAD_ROLE, PERSON_PAGE};
use forge_core::surface::plugins::is_dynamic_id;
use forge_core::views_m8::RuleRow;
use forge_core::{NewEvent, ProjectId, SessionId, Topic, UnixMs, now_ms};
use forge_store::{ApprovalRuleRecord, Store, StoreError};

use crate::grants_wire::{Seat, seat};
use crate::hub::blocking;
use crate::plugins_wire::PluginsPort as _;
use crate::server::{Shared, store_error};

const CREATED_BY_USER: &str = "user";

fn refused(refusal: CallRefusal) -> Reply {
    Reply::Rules {
        reply: RuleReply::Refused(refusal),
    }
}

fn invalid(field: &str, why: String) -> CallRefusal {
    CallRefusal::Invalid {
        field: field.to_owned(),
        why,
    }
}

fn people_only(actor: Option<SessionId>, call: &RuleCall) -> Option<Reply> {
    match call {
        RuleCall::List { .. } => None,
        RuleCall::Add { .. } | RuleCall::Remove { .. } => actor.map(|_| {
            refused(CallRefusal::PeopleOnly {
                why: format!(
                    "only people add or remove standing rules; the user does it in {PERSON_PAGE}, agents never do"
                ),
            })
        }),
    }
}

fn row(record: ApprovalRuleRecord) -> RuleRow {
    RuleRow {
        id: RuleId(record.id),
        action: record.action,
        project: record.project,
        role: record
            .role
            .as_deref()
            .and_then(|role| RoleId::try_from(role).ok()),
        session: record.session,
        expires_ms: record.expires_ms,
        created_ms: record.created_ms,
        created_by: record.created_by,
    }
}

fn live_rules(
    s: &dyn Store,
    project: ProjectId,
    now: UnixMs,
) -> Result<Vec<ApprovalRuleRecord>, StoreError> {
    let mut live = Vec::new();
    for rule in s.approval_rules(project)? {
        let ended = match rule.session {
            Some(session) => s
                .head_by_session(session)?
                .is_some_and(|head| head.closed_ms.is_some()),
            None => false,
        };
        let expired = rule.expires_ms.is_some_and(|at| at <= now);
        let bad_role = rule
            .role
            .as_deref()
            .is_some_and(|role| RoleId::try_from(role).is_err());
        if ended || expired || bad_role || rule.project != project {
            s.remove_approval_rule(rule.id)?;
        } else {
            live.push(rule);
        }
    }
    Ok(live)
}

pub(crate) fn full_everywhere(s: &dyn Store) -> Result<bool, StoreError> {
    Ok(crate::settings_wire::app_value(s, FULL_CONTROL)? == true)
}

pub(crate) fn everywhere(project: ProjectId) -> RuleRow {
    RuleRow {
        id: FULL_EVERYWHERE,
        action: FULL.to_owned(),
        project,
        role: None,
        session: None,
        expires_ms: None,
        created_ms: 0,
        created_by: CREATED_BY_USER.to_owned(),
    }
}

pub(crate) fn full_rule(
    s: &dyn Store,
    project: ProjectId,
    me: SessionId,
    now: UnixMs,
) -> Result<Option<RuleRow>, StoreError> {
    if full_everywhere(s)? {
        return Ok(Some(everywhere(project)));
    }
    if let Some(rule) = crate::his_rules::full_rule(s, project, me)? {
        return Ok(Some(rule));
    }
    let lead = s.head_by_session(me)?.map(|head| head.lead);
    let ours = [Some(me), lead];
    Ok(live_rules(s, project, now)?
        .into_iter()
        .find(|rule| {
            rule.action == FULL
                && rule.role.is_none()
                && (rule.session.is_none() || ours.contains(&rule.session))
        })
        .map(row))
}

pub(crate) struct Step<'a> {
    pub(crate) key: &'a str,
    pub(crate) exact: Option<&'a str>,
    pub(crate) forge_files: bool,
}

pub(crate) async fn covering_step(
    shared: &Shared,
    step: Step<'_>,
    project: ProjectId,
    own: ProjectId,
    me: SessionId,
) -> Result<Option<RuleRow>, StoreError> {
    let many = !step.forge_files;
    if let Some(rule) = covering_with(shared, step.key, project, own, me, many).await? {
        return Ok(Some(rule));
    }
    match step.exact {
        Some(exact) => covering_with(shared, exact, project, own, me, many).await,
        None => Ok(None),
    }
}

pub(crate) async fn full_for(
    shared: &Shared,
    action: &str,
    project: ProjectId,
    own: ProjectId,
    me: SessionId,
) -> Result<bool, StoreError> {
    let rule = covering(shared, action, project, own, me).await?;
    Ok(rule.is_some_and(|rule| rule.action == FULL))
}

pub(crate) async fn covering(
    shared: &Shared,
    action: &str,
    project: ProjectId,
    own: ProjectId,
    me: SessionId,
) -> Result<Option<RuleRow>, StoreError> {
    covering_with(shared, action, project, own, me, true).await
}

async fn covering_with(
    shared: &Shared,
    action: &str,
    project: ProjectId,
    own: ProjectId,
    me: SessionId,
    many: bool,
) -> Result<Option<RuleRow>, StoreError> {
    if dynamic_refusal(shared, action).is_some() {
        return Ok(None);
    }
    let class = shared.plugins.action(action).ok().map(|found| found.class);
    let (id, asked) = (action.to_owned(), project);
    let (his, home) = blocking(&shared.store, move |s| {
        let his = crate::his_rules::action_rule(s, &id, class, asked, me)?;
        let home = crate::assistant_wire::home(s)?;
        Ok((
            his,
            home.filter(|_| matches!(crate::assistant_wire::in_home(s, me), Ok(true))),
        ))
    })
    .await?;
    if his.is_some() {
        return Ok(his);
    }
    let (project, own) = home.map_or((project, own), |home| (home, home));
    if many && full_covers(action) {
        let now = now_ms();
        let full = blocking(&shared.store, move |s| full_rule(s, own, me, now)).await?;
        if let Some(rule) = full.filter(|rule| project == own || rule.id.0 <= FULL_EVERYWHERE.0) {
            return Ok(Some(rule));
        }
    }
    if project != own {
        return Ok(None);
    }
    let ruled = rule_refusal(action).is_none();
    let everything = many && everything_covers(action);
    if !ruled && !everything {
        return Ok(None);
    }
    let role = match seat(shared, me).await? {
        Seat::Lead { .. } => LEAD_ROLE.to_owned(),
        Seat::Head { role } => role,
    };
    let now = now_ms();
    let (live, lead) = blocking(&shared.store, move |s| {
        let lead = s.head_by_session(me)?.map(|head| head.lead);
        Ok((live_rules(s, project, now)?, lead))
    })
    .await?;
    Ok(live
        .into_iter()
        .find(|rule| {
            let all = everything && rule.action == EVERYTHING;
            (all || (ruled && rule.action == action))
                && rule.project == project
                && rule
                    .session
                    .is_none_or(|session| session == me || (all && lead == Some(session)))
                && rule.role.as_deref().is_none_or(|wanted| wanted == role)
        })
        .map(row))
}

pub(crate) fn auto_rule(
    s: &dyn Store,
    project: ProjectId,
    me: SessionId,
    now: UnixMs,
) -> Result<Option<RuleRow>, StoreError> {
    let lead = s.head_by_session(me)?.map(|head| head.lead);
    Ok(live_rules(s, project, now)?
        .into_iter()
        .find(|rule| {
            rule.action == AUTO
                && rule.role.is_none()
                && rule
                    .session
                    .is_some_and(|session| session == me || lead == Some(session))
        })
        .map(row))
}

pub(crate) async fn covering_auto(
    shared: &Shared,
    project: ProjectId,
    me: SessionId,
) -> Result<Option<RuleRow>, StoreError> {
    let now = now_ms();
    blocking(&shared.store, move |s| auto_rule(s, project, me, now)).await
}

async fn announce_change(shared: &Shared, rule: &RuleRow, removed: bool) {
    let event = NewEvent {
        topic: Topic::project(rule.project),
        kind: RULE_CHANGED.into(),
        payload: rule_changed_payload(rule, removed),
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, "standing rule change could not be announced");
    }
}

const USED_EVENT_GAP_MS: UnixMs = 10_000;

type UsedKey = (PathBuf, i64, i64);

static USED_SEEN: LazyLock<Mutex<HashMap<UsedKey, UnixMs>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn used_due(root: &Path, session: SessionId, rule: RuleId, now: UnixMs) -> bool {
    let Ok(mut seen) = USED_SEEN.lock() else {
        return false;
    };
    seen.retain(|_, at| now.saturating_sub(*at) < USED_EVENT_GAP_MS);
    let slot = (root.to_path_buf(), session.0, rule.0);
    if seen.contains_key(&slot) {
        return false;
    }
    seen.insert(slot, now);
    true
}

pub(crate) async fn announce_use(shared: &Shared, rule: &RuleRow, session: SessionId) {
    if rule.id == HIS_PERMISSIONS || !used_due(shared.data.root(), session, rule.id, now_ms()) {
        return;
    }
    let event = NewEvent {
        topic: Topic::project(rule.project),
        kind: RULE_USED.into(),
        payload: rule_used_payload(rule.id, &rule.action, session),
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, "standing rule use could not be announced");
    }
}

fn dynamic_refusal(shared: &Shared, action: &str) -> Option<String> {
    if !is_dynamic_id(action) {
        return None;
    }
    match shared.plugins.action(action) {
        Ok(found) if matches!(found.class, Class::External | Class::Destructive) => None,
        Ok(found) => Some(format!(
            "`{}` never asks, so there is nothing to allow in advance",
            found.id
        )),
        Err(err) => Some(err.message),
    }
}

pub(crate) async fn save(
    shared: &Shared,
    draft: RuleDraft,
) -> Result<Result<RuleRow, CallRefusal>, IpcError> {
    if let Some(why) =
        rule_refusal(&draft.action).or_else(|| dynamic_refusal(shared, &draft.action))
    {
        return Ok(Err(invalid("action", why)));
    }
    if draft.action == FULL && draft.role.is_some() {
        return Ok(Err(invalid(
            "role",
            "`full` is chosen for one chat or one project, not for a role".to_owned(),
        )));
    }
    if draft.action == AUTO && (draft.session.is_none() || draft.role.is_some()) {
        return Ok(Err(invalid(
            "session",
            "`auto` is chosen for one chat; name its session and no role".to_owned(),
        )));
    }
    if let Some(days) = draft.days
        && (days == 0 || days > RULE_DAYS_MAX)
    {
        return Ok(Err(invalid(
            "days",
            format!("is from 1 to {RULE_DAYS_MAX}; leave it out to keep the rule until removed"),
        )));
    }
    let now = now_ms();
    let RuleDraft {
        action,
        project,
        role,
        session,
        days,
    } = draft;
    let record = ApprovalRuleRecord {
        id: 0,
        action,
        project,
        session,
        role: role.map(|role| role.as_str().to_owned()),
        expires_ms: rule_expires(days, now),
        created_ms: now,
        created_by: CREATED_BY_USER.to_owned(),
    };
    let saved = blocking(&shared.store, move |s| {
        if !s.projects()?.iter().any(|known| known.id == project) {
            return Ok(Err(CallRefusal::NotFound {
                what: format!("project {}", project.0),
            }));
        }
        if let Some(session) = session {
            let found = match s.session_row(session) {
                Ok(found) => found,
                Err(StoreError::NotFound(_)) => {
                    return Ok(Err(CallRefusal::NotFound {
                        what: format!("session #{}", session.0),
                    }));
                }
                Err(err) => return Err(err),
            };
            if found.session.project != project {
                return Ok(Err(invalid(
                    "session",
                    format!(
                        "session #{} is in project {}, not project {}; a rule never reaches another project",
                        session.0, found.session.project.0, project.0
                    ),
                )));
            }
            if s
                .head_by_session(session)?
                .is_some_and(|head| head.closed_ms.is_some())
            {
                return Ok(Err(invalid(
                    "session",
                    format!("head session #{} has closed", session.0),
                )));
            }
        }
        let id = s.put_approval_rule(&record)?;
        Ok(Ok(row(ApprovalRuleRecord { id, ..record })))
    })
    .await
    .map_err(|err| store_error(&err))?;
    if let Ok(rule) = &saved {
        announce_change(shared, rule, false).await;
    }
    Ok(saved)
}

async fn list(shared: &Shared, project: Option<ProjectId>) -> Result<Reply, IpcError> {
    let now = now_ms();
    let project_shown = project.unwrap_or(ProjectId(0));
    let rules = blocking(&shared.store, move |s| {
        let projects = match project {
            Some(project) => vec![project],
            None => s.projects()?.into_iter().map(|known| known.id).collect(),
        };
        let mut all = Vec::new();
        if full_everywhere(s)? {
            all.push(everywhere(project_shown));
        }
        for project in projects {
            all.extend(live_rules(s, project, now)?.into_iter().map(row));
        }
        Ok(all)
    })
    .await
    .map_err(|err| store_error(&err))?;
    Ok(Reply::Rules {
        reply: RuleReply::Rules(rules),
    })
}

async fn remove(shared: &Shared, id: RuleId) -> Result<Reply, IpcError> {
    let removed = blocking(&shared.store, move |s| {
        let mut found = None;
        for project in s.projects()? {
            found = found.or(s
                .approval_rules(project.id)?
                .into_iter()
                .find(|rule| rule.id == id.0));
        }
        Ok((s.remove_approval_rule(id.0)?, found))
    })
    .await
    .map_err(|err| store_error(&err))?;
    let (true, found) = removed else {
        return Ok(refused(CallRefusal::NotFound {
            what: format!("standing rule #{}", id.0),
        }));
    };
    if let Some(rule) = found {
        announce_change(shared, &row(rule), true).await;
    }
    Ok(Reply::Rules {
        reply: RuleReply::Removed { id },
    })
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: RuleCall,
) -> Result<Reply, IpcError> {
    if let Some(refusal) = people_only(actor, &call) {
        return Ok(refusal);
    }
    match call {
        RuleCall::List { project } => list(shared, project).await,
        RuleCall::Add { draft } => Ok(match save(shared, draft).await? {
            Ok(rule) => Reply::Rules {
                reply: RuleReply::Added(rule),
            },
            Err(refusal) => refused(refusal),
        }),
        RuleCall::Remove { id } => remove(shared, id).await,
    }
}
