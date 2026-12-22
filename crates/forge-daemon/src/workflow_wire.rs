use std::collections::BTreeMap;
use std::path::PathBuf;

use forge_auto::AutoError;
use forge_auto::interp::check_inputs;
use forge_auto::load::{self, Loaded, Problem};
use forge_auto::model::{Step, StepBody, Trigger, Workflow};
use forge_auto::plain::sentence;
use forge_auto::schema_doc::{SCHEMA_TEXT, TEMPLATES};
use forge_auto::templates;
use forge_auto::validate::{ValidateCtx, describe, show_duration, validate};
use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_m8::{PlannerCall, PlannerReply};
use forge_core::ipc_seo::SiteId;
use forge_core::ipc_workflow::{
    DRAFT_TEXT_MAX, GateView, HookToken, LogPage, ProblemRow, RunNo, RunState, RunStepRow,
    RunSummary, RunView, RunsPage, StepId, StepKind, StepRow, StepState, TemplateNeedRow,
    TemplateRow, TriggerKind, ValidationView, WORKFLOWS_PER_PROJECT, WaitingGate, WfBy, WfState,
    WorkflowCall, WorkflowRefusal, WorkflowReply, WorkflowRow, WorkflowSlug, WorkflowView,
    YAML_MAX,
};
use forge_core::surface::Class;
use forge_core::surface::fence::fence_untrusted;
use forge_core::surface::workflows::{DESCRIPTION_SOURCE, WorkflowChange, WorkflowChangedEvent};
use forge_core::views_m8::GrantValue;
use forge_core::{ProjectId, SessionId, now_ms};
use forge_store::{SiteRecord, StoreError, WorkflowRecord, WorkflowRunRecord, WorkflowUpsert};

use crate::hub::blocking;
use crate::server::Shared;
use crate::surface_wire::WorkflowCaller;

const VALID_SHOWN: usize = 20;
const RUNS_PAGE: u32 = 20;
const WAITING_LOOK: u32 = 5;
const LOG_PAGE: usize = 16_384;
const DETAIL_CHARS: usize = 200;
const TITLE_CHARS: usize = 60;
const TOKEN_BYTES: usize = 32;
const DRAFT_SLUG: &str = "draft";

enum Fail {
    Refused(WorkflowRefusal),
    Ipc(IpcError),
}

type Done<T> = Result<T, Fail>;

impl From<StoreError> for Fail {
    fn from(err: StoreError) -> Self {
        Fail::Ipc(IpcError {
            code: IpcErrorCode::Store,
            message: err.to_string(),
        })
    }
}

impl From<WorkflowRefusal> for Fail {
    fn from(refusal: WorkflowRefusal) -> Self {
        Fail::Refused(refusal)
    }
}

impl From<AutoError> for Fail {
    fn from(err: AutoError) -> Self {
        match err {
            AutoError::TooLarge { .. } | AutoError::TooMany { .. } => {
                invalid("file", err.to_string())
            }
            AutoError::Read { .. } | AutoError::Write { .. } | AutoError::NotBuilt(_) => {
                internal(err.to_string())
            }
        }
    }
}

fn internal(message: impl Into<String>) -> Fail {
    Fail::Ipc(IpcError {
        code: IpcErrorCode::Internal,
        message: message.into(),
    })
}

fn invalid(path: &str, why: impl Into<String>) -> Fail {
    Fail::Refused(WorkflowRefusal::Invalid {
        problems: vec![ProblemRow {
            path: path.to_owned(),
            why: why.into(),
        }],
    })
}

fn not_found(what: impl Into<String>, valid: Vec<String>) -> Fail {
    Fail::Refused(WorkflowRefusal::NotFound {
        what: what.into(),
        valid,
    })
}

fn rows_of(problems: &[Problem]) -> Vec<ProblemRow> {
    problems.iter().map(Problem::row).collect()
}

#[derive(Debug, Clone)]
pub(crate) enum Actor {
    Person { driver: Option<SessionId> },
    Session(SessionId),
    Workflow(WorkflowCaller),
}

impl Actor {
    pub(crate) fn current(shared: &Shared) -> Self {
        if let Some(who) = crate::surface_wire::current_workflow() {
            return Actor::Workflow(who);
        }
        match crate::surface_wire::current_actor() {
            Some(session) => Actor::Session(session),
            None => Actor::Person {
                driver: shared.ui.driver(),
            },
        }
    }

    fn session(&self) -> Option<SessionId> {
        match self {
            Actor::Session(session) => Some(*session),
            Actor::Person { .. } | Actor::Workflow(_) => None,
        }
    }

    fn is_person(&self) -> bool {
        matches!(self, Actor::Person { .. })
    }

    fn by(&self) -> WfBy {
        match self {
            Actor::Person { driver: None } => {
                crate::surface_wire::current_device().map_or(WfBy::You, WfBy::Device)
            }
            Actor::Person {
                driver: Some(session),
            }
            | Actor::Session(session) => WfBy::Session(*session),
            Actor::Workflow(who) => WfBy::Workflow(who.workflow),
        }
    }
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Actor,
    call: WorkflowCall,
) -> Result<Reply, IpcError> {
    let reply = match dispatch(shared, &actor, call).await {
        Ok(reply) => reply,
        Err(Fail::Refused(refusal)) => WorkflowReply::Refused(refusal),
        Err(Fail::Ipc(err)) => return Err(err),
    };
    Ok(Reply::Workflow { reply })
}

async fn dispatch(shared: &Shared, actor: &Actor, call: WorkflowCall) -> Done<WorkflowReply> {
    match call {
        WorkflowCall::Templates => Ok(template_list()),
        WorkflowCall::FromTemplate {
            project,
            template,
            workflow,
            values,
        } => from_template(shared, actor, project, &template, &workflow, &values).await,
        WorkflowCall::List { project, site } => list(shared, project, site).await,
        WorkflowCall::Show { project, workflow } => show(shared, project, &workflow).await,
        WorkflowCall::Schema => Ok(WorkflowReply::Schema {
            text: schema_text(),
        }),
        WorkflowCall::Runs {
            project,
            workflow,
            cursor,
        } => runs(shared, project, &workflow, cursor).await,
        WorkflowCall::Run {
            project,
            workflow,
            run,
            step,
            cursor,
        } => run_view(shared, project, &workflow, run, step, cursor).await,
        WorkflowCall::Validate { project, yaml } => check(shared, project, &yaml).await,
        WorkflowCall::Save {
            project,
            workflow,
            yaml,
            hash,
        } => save(shared, actor, project, &workflow, &yaml, hash).await,
        WorkflowCall::Draft { project, text } => {
            draft(shared, actor.session(), project, &text).await
        }
        WorkflowCall::Enable {
            project,
            workflow,
            hash,
            rotate_token,
        } => enable(shared, actor, project, &workflow, &hash, rotate_token).await,
        WorkflowCall::Disable { project, workflow } => {
            disable(shared, actor, project, &workflow).await
        }
        WorkflowCall::Start {
            project,
            workflow,
            inputs,
            hash,
        } => start(shared, actor, project, &workflow, &inputs, hash.as_deref()).await,
        WorkflowCall::Stop {
            project,
            workflow,
            run,
        } => {
            let row = stored(shared, project, &workflow).await?;
            crate::workflow_runs::stop(shared, row.id, run).await?;
            Ok(WorkflowReply::Stopped { run })
        }
        WorkflowCall::GateDecide {
            project,
            workflow,
            run,
            step,
            pass,
            note: _,
        } => {
            if !actor.is_person() {
                return Err(people_only("passes or fails a gate"));
            }
            let row = stored(shared, project, &workflow).await?;
            let by = crate::surface_wire::current_device().map_or(WfBy::You, WfBy::Device);
            crate::workflow_runs::decide_gate(shared, row.id, run, &step, pass, by).await?;
            Ok(WorkflowReply::GateDecided { run, step, pass })
        }
        WorkflowCall::Delete { project, workflow } => {
            delete(shared, actor, project, &workflow).await
        }
    }
}

fn people_only(what: &str) -> Fail {
    Fail::Refused(WorkflowRefusal::Unavailable {
        reason: format!("only a person {what}, in Forge"),
    })
}

pub(crate) fn schema_text() -> String {
    let mut text = SCHEMA_TEXT.to_owned();
    for (name, template) in TEMPLATES {
        text.push_str(&format!("\nExample ({name}):\n{template}"));
    }
    text
}

async fn workflows_dir(shared: &Shared, project: ProjectId) -> Done<PathBuf> {
    let root = shared
        .turns
        .project_root(project)
        .await
        .map_err(|_| not_found(format!("project {}", project.0), Vec::new()))?;
    let dirs =
        forge_paths::project::ProjectDirs::open(&root).map_err(|err| internal(err.to_string()))?;
    Ok(dirs.workflows_dir())
}

pub(crate) struct Known {
    projects: Vec<ProjectId>,
    sites: Vec<(SiteId, Option<ProjectId>)>,
    site_ids: Vec<SiteId>,
}

impl Known {
    fn ctx(&self, own: ProjectId) -> ValidateCtx<'_> {
        ValidateCtx {
            own,
            projects: &self.projects,
            sites: &self.site_ids,
        }
    }
}

pub(crate) async fn known(shared: &Shared) -> Result<Known, StoreError> {
    let projects = blocking(&shared.store, |s| s.projects()).await?;
    let sites = blocking(&shared.store, |s| s.sites()).await?;
    Ok(Known {
        projects: projects.iter().map(|p| p.id).collect(),
        site_ids: sites.iter().map(|s| s.id).collect(),
        sites: sites.iter().map(|s| (s.id, s.project)).collect(),
    })
}

pub(crate) struct Synced {
    pub(crate) row: WorkflowRecord,
    pub(crate) loaded: Loaded,
}

impl Synced {
    pub(crate) fn armed(&self) -> Option<&Workflow> {
        let approved = self.row.approved_hash.as_deref()?;
        (self.row.state() == WfState::On && approved == self.loaded.hash)
            .then_some(())
            .and(self.loaded.result.as_ref().ok())
    }
}

async fn sync(
    shared: &Shared,
    known: &Known,
    project: ProjectId,
    slug: &WorkflowSlug,
) -> Done<Option<Synced>> {
    let dir = workflows_dir(shared, project).await?;
    let text = load::read_text(&dir, slug)?;
    let key = slug.clone();
    let old = blocking(&shared.store, move |s| s.workflow(project, &key)).await?;
    let Some(text) = text else {
        if let Some(old) = old.filter(|old| old.enabled) {
            let id = old.id;
            blocking(&shared.store, move |s| s.disable_workflow(id)).await?;
            publish(shared, project, slug, WorkflowChange::Changed, old.by).await;
            crate::workflow_triggers::changed(shared, old.id);
        }
        return Ok(None);
    };
    let hash = load::hash(&text);
    let result = validate(&text, slug, &known.ctx(project));
    let loaded = Loaded { text, hash, result };
    let fresh = old
        .as_ref()
        .is_some_and(|old| old.hash == loaded.hash && old.valid == loaded.result.is_ok());
    let row = match old {
        Some(old) if fresh => old,
        old => {
            let by = old.as_ref().map_or(WfBy::You, |old| old.by);
            let row = upsert(shared, project, slug, &loaded, by).await?;
            if old.is_some() {
                publish(shared, project, slug, WorkflowChange::Changed, by).await;
                crate::workflow_triggers::changed(shared, row.id);
            }
            row
        }
    };
    Ok(Some(Synced { row, loaded }))
}

pub(crate) async fn armed(
    shared: &Shared,
    known: &Known,
    project: ProjectId,
    slug: &WorkflowSlug,
) -> Option<Synced> {
    match sync(shared, known, project, slug).await {
        Ok(Some(found)) => found.armed().is_some().then_some(found),
        Ok(None) => None,
        Err(Fail::Refused(refusal)) => {
            tracing::debug!(?refusal, workflow = %slug, "workflow is not armed");
            None
        }
        Err(Fail::Ipc(err)) => {
            tracing::warn!(%err, workflow = %slug, "workflow could not be read for its triggers");
            None
        }
    }
}

async fn upsert(
    shared: &Shared,
    project: ProjectId,
    slug: &WorkflowSlug,
    loaded: &Loaded,
    by: WfBy,
) -> Done<WorkflowRecord> {
    let upsert = match &loaded.result {
        Ok(wf) => WorkflowUpsert {
            project,
            slug: slug.clone(),
            name: wf.name.clone(),
            hash: loaded.hash.clone(),
            class: wf.class,
            touches: wf.touches.clone(),
            triggers: wf.trigger_kinds(),
            valid: true,
            by,
            saved_ms: now_ms(),
        },
        Err(_) => WorkflowUpsert {
            project,
            slug: slug.clone(),
            name: slug.to_string(),
            hash: loaded.hash.clone(),
            class: Class::Read,
            touches: Default::default(),
            triggers: Vec::new(),
            valid: false,
            by,
            saved_ms: now_ms(),
        },
    };
    Ok(blocking(&shared.store, move |s| s.upsert_workflow(&upsert)).await?)
}

async fn synced(shared: &Shared, project: ProjectId, slug: &WorkflowSlug) -> Done<Synced> {
    let known = known(shared).await?;
    match sync(shared, &known, project, slug).await? {
        Some(found) => Ok(found),
        None => Err(missing(shared, project, slug).await),
    }
}

async fn missing(shared: &Shared, project: ProjectId, slug: &WorkflowSlug) -> Fail {
    let valid = match workflows_dir(shared, project).await {
        Ok(dir) => load::list(&dir)
            .unwrap_or_default()
            .iter()
            .take(VALID_SHOWN)
            .map(ToString::to_string)
            .collect(),
        Err(fail) => return fail,
    };
    not_found(
        format!("workflow \"{slug}\" in project {}", project.0),
        valid,
    )
}

async fn stored(shared: &Shared, project: ProjectId, slug: &WorkflowSlug) -> Done<WorkflowRecord> {
    let key = slug.clone();
    match blocking(&shared.store, move |s| s.workflow(project, &key)).await? {
        Some(row) => Ok(row),
        None => Err(missing(shared, project, slug).await),
    }
}

async fn publish(
    shared: &Shared,
    project: ProjectId,
    slug: &WorkflowSlug,
    change: WorkflowChange,
    by: WfBy,
) {
    let event = WorkflowChangedEvent {
        project,
        workflow: slug.clone(),
        change,
        by,
    }
    .into_event();
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, "a workflow event was not published");
    }
}

async fn summary_of(shared: &Shared, run: &WorkflowRunRecord) -> Done<RunSummary> {
    let at_step = if run.state.is_finished() {
        run.failed_step.clone()
    } else {
        let id = run.id;
        blocking(&shared.store, move |s| s.steps(id))
            .await?
            .into_iter()
            .find(|step| matches!(step.state, StepState::Running | StepState::Waiting))
            .map(|step| step.step)
    };
    Ok(RunSummary {
        n: run.n,
        state: run.state,
        trigger: run.trigger,
        by: run.by,
        started_ms: run.started_ms,
        finished_ms: run.finished_ms,
        at_step,
    })
}

async fn row_of(shared: &Shared, synced: &Synced) -> Done<WorkflowRow> {
    let row = &synced.row;
    let id = row.id;
    let last = blocking(&shared.store, move |s| s.workflow_runs(id, None, 1)).await?;
    let last_run = match last.first() {
        Some(run) => Some(summary_of(shared, run).await?),
        None => None,
    };
    let next_at = synced.armed().and_then(|wf| {
        let now = now_ms();
        wf.triggers
            .iter()
            .filter_map(|trigger| match trigger {
                Trigger::Schedule(schedule) => Some(schedule.next_here(now)),
                _ => None,
            })
            .min()
    });
    let wf = synced.loaded.result.as_ref().ok();
    let sites = match wf {
        Some(wf) if !wf.touches.sites.is_empty() => blocking(&shared.store, |s| s.sites()).await?,
        _ => Vec::new(),
    };
    let about = wf.map_or_else(Vec::new, |wf| {
        sentence(wf, &|id| {
            sites.iter().find(|site| site.id == id).map(site_label)
        })
    });
    let waiting = waiting_gate(shared, synced).await?;
    Ok(WorkflowRow {
        slug: row.slug.clone(),
        name: row.name.clone(),
        state: row.state(),
        class: row.class,
        triggers: row.triggers.clone(),
        touches: row.touches.clone(),
        by: row.by,
        hash: row.hash.clone(),
        last_run,
        next_at,
        about,
        kinds: wf.map_or_else(Vec::new, |wf| wf.steps.iter().map(Step::kind).collect()),
        problem: synced
            .loaded
            .result
            .as_ref()
            .err()
            .and_then(|problems| problems.first())
            .map(Problem::row),
        inputs: wf.map_or_else(Vec::new, |wf| {
            wf.inputs
                .iter()
                .map(|input| (input.name.clone(), input.required))
                .collect()
        }),
        waiting,
    })
}

fn site_label(site: &SiteRecord) -> String {
    if site.name.trim().is_empty() {
        let origin = site.origin.trim_end_matches('/');
        origin.rsplit("//").next().unwrap_or(origin).to_owned()
    } else {
        site.name.clone()
    }
}

async fn waiting_gate(shared: &Shared, synced: &Synced) -> Done<Option<WaitingGate>> {
    let id = synced.row.id;
    let runs = blocking(&shared.store, move |s| {
        s.workflow_runs(id, None, WAITING_LOOK)
    })
    .await?;
    let Some(record) = runs.into_iter().find(|run| run.state == RunState::Waiting) else {
        return Ok(None);
    };
    let run_row = record.id;
    let steps = blocking(&shared.store, move |s| s.steps(run_row)).await?;
    let Some(at) = steps
        .iter()
        .position(|s| s.kind == StepKind::Gate && s.state == StepState::Waiting)
    else {
        return Ok(None);
    };
    let step = &steps[at];
    let message = synced
        .loaded
        .result
        .as_ref()
        .ok()
        .filter(|_| synced.loaded.hash == record.hash)
        .and_then(|wf| match &wf.step(&step.step)?.body {
            StepBody::Gate { message } => Some(
                forge_auto::interp::expand(message, &record.inputs, record.n.0)
                    .unwrap_or_else(|_| message.clone()),
            ),
            _ => None,
        })
        .unwrap_or_default();
    Ok(Some(WaitingGate {
        run: record.n,
        step: step.step.clone(),
        message,
        since_ms: step.started_ms.unwrap_or(record.started_ms),
        notes: at.checked_sub(1).map(|before| steps[before].step.clone()),
    }))
}

async fn list(shared: &Shared, project: ProjectId, site: Option<SiteId>) -> Done<WorkflowReply> {
    let dir = workflows_dir(shared, project).await?;
    let slugs = load::list(&dir)?;
    let known = known(shared).await?;
    let mut rows = Vec::new();
    for slug in &slugs {
        let Some(found) = sync(shared, &known, project, slug).await? else {
            continue;
        };
        if site.is_some_and(|site| !found.row.touches.sites.contains(&site)) {
            continue;
        }
        rows.push(row_of(shared, &found).await?);
    }
    let all = blocking(&shared.store, move |s| s.workflows(project)).await?;
    for gone in all
        .iter()
        .filter(|row| row.enabled && !slugs.contains(&row.slug))
    {
        sync(shared, &known, project, &gone.slug).await?;
    }
    Ok(WorkflowReply::List { rows })
}

fn step_row(step: &Step) -> StepRow {
    let mut details = vec![("timeout".to_owned(), show_duration(step.timeout))];
    match &step.body {
        StepBody::Gate { message } => details.push(("message".into(), message.clone())),
        StepBody::Agent { prompt, mode, .. } => {
            details.push(("mode".into(), format!("{mode:?}").to_lowercase()));
            details.push(("prompt".into(), cut(prompt, DETAIL_CHARS)));
        }
        StepBody::Do { action, .. } => details.push(("action".into(), action.clone())),
        StepBody::Deploy {
            health: Some(health),
            ..
        } => details.push((
            "health".into(),
            format!("{} {} → {}", health.server, health.path, health.status),
        )),
        _ => {}
    }
    let env: Vec<&str> = step.env.iter().map(|(name, _)| name.as_str()).collect();
    if !env.is_empty() {
        details.push(("env".into(), env.join(", ")));
    }
    StepRow {
        id: step.id.clone(),
        name: step.name.clone(),
        kind: step.kind(),
        class: step.class,
        what: if step.what.is_empty() {
            describe(&step.body)
        } else {
            step.what.clone()
        },
        details,
    }
}

fn cut(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

async fn show(shared: &Shared, project: ProjectId, slug: &WorkflowSlug) -> Done<WorkflowReply> {
    let found = synced(shared, project, slug).await?;
    let row = row_of(shared, &found).await?;
    let (steps, rollback, inputs, problems, warnings) = match &found.loaded.result {
        Ok(wf) => (
            wf.steps.iter().map(step_row).collect(),
            wf.rollback.as_ref().map(|rollback| {
                (
                    rollback.after.clone(),
                    rollback.steps.iter().map(step_row).collect(),
                )
            }),
            wf.inputs
                .iter()
                .map(|input| (input.name.clone(), input.required))
                .collect(),
            Vec::new(),
            wf.warnings.clone(),
        ),
        Err(problems) => (Vec::new(), None, Vec::new(), rows_of(problems), Vec::new()),
    };
    Ok(WorkflowReply::Show(Box::new(WorkflowView {
        row,
        steps,
        rollback,
        inputs,
        problems,
        warnings,
        yaml: found.loaded.text,
    })))
}

async fn runs(
    shared: &Shared,
    project: ProjectId,
    slug: &WorkflowSlug,
    cursor: Option<u32>,
) -> Done<WorkflowReply> {
    let row = stored(shared, project, slug).await?;
    let id = row.id;
    let mut found = blocking(&shared.store, move |s| {
        s.workflow_runs(id, cursor.map(RunNo), RUNS_PAGE + 1)
    })
    .await?;
    let more = (found.len() > RUNS_PAGE as usize).then(|| {
        found.truncate(RUNS_PAGE as usize);
        found.last().map_or(0, |run| run.n.0)
    });
    let mut rows = Vec::with_capacity(found.len());
    for run in &found {
        rows.push(summary_of(shared, run).await?);
    }
    Ok(WorkflowReply::Runs(RunsPage { rows, more }))
}

fn log_page(step: StepId, log: &str, cursor: Option<u32>) -> LogPage {
    let mut start = cursor.map_or(0, |c| c as usize).min(log.len());
    while !log.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = start.saturating_add(LOG_PAGE).min(log.len());
    while !log.is_char_boundary(end) {
        end -= 1;
    }
    LogPage {
        step,
        text: log[start..end].to_owned(),
        more: (end < log.len()).then(|| u32::try_from(end).unwrap_or(u32::MAX)),
    }
}

async fn run_view(
    shared: &Shared,
    project: ProjectId,
    slug: &WorkflowSlug,
    run: Option<RunNo>,
    step: Option<StepId>,
    cursor: Option<u32>,
) -> Done<WorkflowReply> {
    let row = stored(shared, project, slug).await?;
    let id = row.id;
    let found = match run {
        Some(n) => blocking(&shared.store, move |s| s.run(id, n)).await?,
        None => blocking(&shared.store, move |s| s.workflow_runs(id, None, 1))
            .await?
            .into_iter()
            .next(),
    };
    let Some(record) = found else {
        let what = run.map_or_else(
            || format!("a run of \"{slug}\""),
            |n| format!("run #{} of \"{slug}\"", n.0),
        );
        return Err(not_found(what, Vec::new()));
    };
    let run_row = record.id;
    let steps = blocking(&shared.store, move |s| s.steps(run_row)).await?;
    let dir = workflows_dir(shared, project).await?;
    let known = known(shared).await?;
    let current = load::read_text(&dir, slug)?
        .filter(|text| load::hash(text) == record.hash)
        .and_then(|text| validate(&text, slug, &known.ctx(project)).ok());
    let gate = steps
        .iter()
        .find(|s| s.kind == StepKind::Gate && s.state == StepState::Waiting)
        .map(|s| GateView {
            step: s.step.clone(),
            message: match current
                .as_ref()
                .and_then(|wf| wf.step(&s.step))
                .map(|st| &st.body)
            {
                Some(StepBody::Gate { message }) => message.clone(),
                _ => String::new(),
            },
            since_ms: s.started_ms.unwrap_or(record.started_ms),
        });
    let log = match step {
        Some(wanted) => {
            let Some(found) = steps.iter().find(|s| s.step == wanted) else {
                return Err(not_found(
                    format!("step \"{wanted}\" in run #{}", record.n.0),
                    steps.iter().map(|s| s.step.to_string()).collect(),
                ));
            };
            Some(log_page(wanted, &found.log, cursor))
        }
        None => None,
    };
    let rows = steps
        .iter()
        .map(|s| RunStepRow {
            phase: s.phase,
            id: s.step.clone(),
            kind: s.kind,
            state: s.state,
            note: s.note.clone(),
            ms: s
                .started_ms
                .zip(s.finished_ms)
                .and_then(|(a, b)| u64::try_from(b.saturating_sub(a)).ok()),
            decided_by: s.decided_by,
        })
        .collect();
    let summary = summary_of(shared, &record).await?;
    Ok(WorkflowReply::Run(Box::new(RunView {
        summary,
        note: record.note.clone(),
        session: record.session,
        steps: rows,
        gate,
        log,
    })))
}

fn validation(text: &str, known: &Known, project: ProjectId) -> ValidationView {
    let hash = load::hash(text);
    if text.len() > YAML_MAX {
        return ValidationView {
            ok: false,
            class: None,
            touches: None,
            problems: vec![ProblemRow {
                path: "file".into(),
                why: format!(
                    "is {} bytes; a workflow file holds at most {YAML_MAX}",
                    text.len()
                ),
            }],
            warnings: Vec::new(),
            hash,
        };
    }
    let slug = WorkflowSlug::try_from(DRAFT_SLUG);
    let result = match &slug {
        Ok(slug) => validate(text, slug, &known.ctx(project)),
        Err(err) => Err(vec![Problem::new("workflow", err.to_string())]),
    };
    match result {
        Ok(wf) => ValidationView {
            ok: true,
            class: Some(wf.class),
            touches: Some(wf.touches),
            problems: Vec::new(),
            warnings: wf.warnings,
            hash,
        },
        Err(problems) => ValidationView {
            ok: false,
            class: None,
            touches: None,
            problems: rows_of(&problems),
            warnings: Vec::new(),
            hash,
        },
    }
}

async fn check(shared: &Shared, project: ProjectId, yaml: &str) -> Done<WorkflowReply> {
    workflows_dir(shared, project).await?;
    let known = known(shared).await?;
    Ok(WorkflowReply::Validated(validation(yaml, &known, project)))
}

async fn own_project(shared: &Shared, me: SessionId) -> Done<ProjectId> {
    Ok(blocking(&shared.store, move |s| s.session_row(me))
        .await?
        .session
        .project)
}

fn outside_touches(
    wf: &Workflow,
    known: &Known,
    project: ProjectId,
    own: ProjectId,
) -> Option<String> {
    if project != own {
        return Some(format!("project {}", project.0));
    }
    if let Some(other) = wf.touches.projects.iter().find(|p| **p != own) {
        return Some(format!("project {}", other.0));
    }
    wf.touches
        .sites
        .iter()
        .find(|site| {
            known
                .sites
                .iter()
                .find(|(id, _)| id == *site)
                .and_then(|(_, linked)| *linked)
                != Some(own)
        })
        .map(|site| format!("site {}", site.0))
}

async fn save(
    shared: &Shared,
    actor: &Actor,
    project: ProjectId,
    slug: &WorkflowSlug,
    yaml: &str,
    hash: Option<String>,
) -> Done<WorkflowReply> {
    let dir = workflows_dir(shared, project).await?;
    let existing = load::read_text(&dir, slug)?;
    if let Some(current) = existing.as_deref().map(load::hash) {
        if hash.as_deref() != Some(current.as_str()) {
            return Err(WorkflowRefusal::Stale { hash: current }.into());
        }
    } else if load::list(&dir)?.len() >= WORKFLOWS_PER_PROJECT {
        return Err(invalid(
            "workflow",
            format!("a project holds at most {WORKFLOWS_PER_PROJECT} workflows"),
        ));
    }
    if yaml.len() > YAML_MAX {
        return Err(invalid(
            "yaml",
            format!(
                "is {} bytes; a workflow file holds at most {YAML_MAX}",
                yaml.len()
            ),
        ));
    }
    let known = known(shared).await?;
    let wf = validate(yaml, slug, &known.ctx(project)).map_err(|problems| {
        Fail::Refused(WorkflowRefusal::Invalid {
            problems: rows_of(&problems),
        })
    })?;
    if let Some(me) = actor.session() {
        let own = own_project(shared, me).await?;
        if let Some(what) = outside_touches(&wf, &known, project, own) {
            let grant = crate::grants_wire::session_grant(shared, me, own).await?;
            if grant != GrantValue::Write {
                return Err(WorkflowRefusal::OutsideTouches { what }.into());
            }
        }
    }
    load::write(&dir, slug, yaml)?;
    let by = actor.by();
    let loaded = Loaded {
        text: yaml.to_owned(),
        hash: load::hash(yaml),
        result: Ok(wf),
    };
    let mut row = upsert(shared, project, slug, &loaded, by).await?;
    if !actor.is_person() && row.enabled {
        let id = row.id;
        blocking(&shared.store, move |s| s.disable_workflow(id)).await?;
        row.enabled = false;
    }
    publish(shared, project, slug, WorkflowChange::Saved, by).await;
    crate::workflow_triggers::changed(shared, row.id);
    let row = row_of(shared, &Synced { row, loaded }).await?;
    Ok(WorkflowReply::Saved { row: Box::new(row) })
}

fn template_list() -> WorkflowReply {
    let rows = templates::TEMPLATES
        .iter()
        .map(|template| TemplateRow {
            id: template.id.to_owned(),
            title: template.title.to_owned(),
            blurb: template.blurb.to_owned(),
            needs: template
                .needs
                .iter()
                .map(|need| TemplateNeedRow {
                    key: need.key.to_owned(),
                    label: need.label.to_owned(),
                    default: need.default.to_owned(),
                })
                .collect(),
        })
        .collect();
    WorkflowReply::Templates { rows }
}

async fn from_template(
    shared: &Shared,
    actor: &Actor,
    project: ProjectId,
    template: &str,
    slug: &WorkflowSlug,
    values: &templates::Values,
) -> Done<WorkflowReply> {
    let Some(found) = templates::find(template) else {
        return Err(not_found(
            format!("template \"{}\"", cut(template, 40)),
            templates::TEMPLATES
                .iter()
                .map(|t| t.id.to_owned())
                .collect(),
        ));
    };
    let mut full = found.defaults();
    for (name, value) in values {
        if !full.contains_key(name) {
            let keys: Vec<&str> = found.needs.iter().map(|need| need.key).collect();
            return Err(invalid(
                "values",
                format!(
                    "\"{}\" is not asked by this template; it asks for {}",
                    cut(name, 40),
                    keys.join(", ")
                ),
            ));
        }
        full.insert(name.clone(), value.clone());
    }
    if let Some(need) = found
        .needs
        .iter()
        .find(|need| full.get(need.key).is_none_or(|v| v.trim().is_empty()))
    {
        return Err(invalid(
            "values",
            format!("give {}=… ({})", need.key, need.label),
        ));
    }
    let yaml = found
        .render(&full)
        .map_err(|why| invalid("values", why))?
        .to_yaml();
    save(shared, actor, project, slug, &yaml, None).await
}

async fn draft(
    shared: &Shared,
    actor: Option<SessionId>,
    project: ProjectId,
    text: &str,
) -> Done<WorkflowReply> {
    let text = text.trim();
    if text.is_empty() || text.len() > DRAFT_TEXT_MAX {
        return Err(invalid(
            "text",
            format!("describe the workflow in 1 to {DRAFT_TEXT_MAX} bytes"),
        ));
    }
    workflows_dir(shared, project).await?;
    let first = text.lines().next().unwrap_or_default();
    let brief = format!(
        "Draft a Forge workflow for this project from the person's description.\n\n{}\n\nThe workflow format:\n{SCHEMA_TEXT}\nCheck it with forge_do(\"workflow.validate\"), fix every problem, then save it with forge_do(\"workflow.save\"). It stays off until a person reviews it and turns it on; never ask for secrets, keep them in the Vault.",
        fence_untrusted(DESCRIPTION_SOURCE, text)
    );
    let call = PlannerCall::Create {
        project,
        title: format!("Draft workflow: {}", cut(first, TITLE_CHARS)),
        brief,
        start: true,
    };
    match crate::planner_wire::handle(shared, actor, call).await {
        Ok(Reply::Planner {
            reply: PlannerReply::Created { session, .. },
        }) => Ok(WorkflowReply::Drafted { card: session }),
        Ok(_) => Err(Fail::Refused(WorkflowRefusal::Unavailable {
            reason: "the Planner could not open a card for the draft".into(),
        })),
        Err(err) => Err(Fail::Ipc(err)),
    }
}

fn new_token() -> Done<String> {
    let mut bytes = [0_u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|err| internal(format!("no randomness: {err}")))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

async fn enable(
    shared: &Shared,
    actor: &Actor,
    project: ProjectId,
    slug: &WorkflowSlug,
    hash: &str,
    rotate: bool,
) -> Done<WorkflowReply> {
    if !actor.is_person() {
        return Err(people_only("turns a workflow on"));
    }
    let found = synced(shared, project, slug).await?;
    if found.loaded.hash != hash {
        return Err(WorkflowRefusal::Stale {
            hash: found.loaded.hash,
        }
        .into());
    }
    let wf = match &found.loaded.result {
        Ok(wf) => wf,
        Err(problems) => {
            return Err(WorkflowRefusal::Invalid {
                problems: rows_of(problems),
            }
            .into());
        }
    };
    let webhook = wf.triggers.contains(&Trigger::Webhook);
    let (token, sha) = match (webhook, &found.row.hook_token_sha) {
        (false, _) => (None, None),
        (true, Some(sha)) if !rotate => (None, Some(sha.clone())),
        (true, _) => {
            let token = new_token()?;
            let sha = load::hash(&token);
            (Some(token), Some(sha))
        }
    };
    let id = found.row.id;
    let approved = found.loaded.hash.clone();
    blocking(&shared.store, move |s| {
        s.enable_workflow(id, &approved, sha, now_ms())
    })
    .await?;
    let key = slug.clone();
    let row = blocking(&shared.store, move |s| s.workflow(project, &key))
        .await?
        .ok_or_else(|| internal("the workflow row went away"))?;
    publish(shared, project, slug, WorkflowChange::Enabled, WfBy::You).await;
    crate::workflow_triggers::changed(shared, id);
    let row = row_of(
        shared,
        &Synced {
            row,
            loaded: found.loaded,
        },
    )
    .await?;
    Ok(WorkflowReply::Enabled {
        row: Box::new(row),
        hook_token: token.map(HookToken::new),
    })
}

async fn disable(
    shared: &Shared,
    actor: &Actor,
    project: ProjectId,
    slug: &WorkflowSlug,
) -> Done<WorkflowReply> {
    let mut found = synced(shared, project, slug).await?;
    let id = found.row.id;
    blocking(&shared.store, move |s| s.disable_workflow(id)).await?;
    found.row.enabled = false;
    publish(shared, project, slug, WorkflowChange::Disabled, actor.by()).await;
    crate::workflow_triggers::changed(shared, id);
    let row = row_of(shared, &found).await?;
    Ok(WorkflowReply::Disabled { row: Box::new(row) })
}

async fn start(
    shared: &Shared,
    actor: &Actor,
    project: ProjectId,
    slug: &WorkflowSlug,
    inputs: &BTreeMap<String, String>,
    hash: Option<&str>,
) -> Done<WorkflowReply> {
    let mut found = synced(shared, project, slug).await?;
    if let Some(seen) = hash
        && seen != found.loaded.hash
    {
        return Err(WorkflowRefusal::Stale {
            hash: found.loaded.hash,
        }
        .into());
    }
    let state = found.row.state();
    if !actor.is_person() && found.armed().is_none() {
        if let Actor::Workflow(_) = actor
            && found.row.enabled
        {
            let id = found.row.id;
            blocking(&shared.store, move |s| s.disable_workflow(id)).await?;
            found.row.enabled = false;
            publish(shared, project, slug, WorkflowChange::Disabled, actor.by()).await;
            crate::workflow_triggers::changed(shared, id);
        }
        return Err(WorkflowRefusal::NotOn { state }.into());
    }
    if let Actor::Workflow(who) = actor {
        let class = found.row.class.max(Class::Write);
        if class > who.ceiling || class >= Class::External {
            return Err(WorkflowRefusal::Unavailable {
                reason: format!(
                    "workflow \"{slug}\" is now class {}; a step of run #{} may start only workflows up to write and within its own class",
                    format!("{class:?}").to_lowercase(),
                    who.run.0
                ),
            }
            .into());
        }
    }
    let wf = match found.loaded.result {
        Ok(wf) => wf,
        Err(problems) => {
            return Err(WorkflowRefusal::Invalid {
                problems: rows_of(&problems),
            }
            .into());
        }
    };
    let inputs = check_inputs(&wf.inputs, inputs).map_err(|problem| {
        Fail::Refused(WorkflowRefusal::Invalid {
            problems: vec![problem.row()],
        })
    })?;
    let shared = shared.arc().ok_or_else(|| internal("Forge is stopping"))?;
    let run = crate::workflow_runs::start(
        &shared,
        crate::workflow_runs::RunStart {
            row: found.row,
            wf,
            trigger: TriggerKind::Manual,
            note: "manual".into(),
            by: actor.by(),
            inputs,
            payload: None,
        },
    )
    .await?;
    Ok(WorkflowReply::Started { run })
}

async fn delete(
    shared: &Shared,
    actor: &Actor,
    project: ProjectId,
    slug: &WorkflowSlug,
) -> Done<WorkflowReply> {
    let dir = workflows_dir(shared, project).await?;
    let key = slug.clone();
    let row = blocking(&shared.store, move |s| s.workflow(project, &key)).await?;
    let had_file = load::file_of(&dir, slug).is_file();
    if row.is_none() && !had_file {
        return Err(missing(shared, project, slug).await);
    }
    let mut runs = 0;
    if let Some(row) = &row {
        let id = row.id;
        blocking(&shared.store, move |s| s.disable_workflow(id)).await?;
        crate::workflow_triggers::changed(shared, id);
        crate::workflow_runs::cancel_workflow(shared, id).await;
    }
    load::remove(&dir, slug)?;
    if let Some(row) = row {
        let id = row.id;
        runs = blocking(&shared.store, move |s| s.delete_workflow(id)).await?;
        crate::workflow_triggers::changed(shared, id);
    }
    publish(shared, project, slug, WorkflowChange::Deleted, actor.by()).await;
    Ok(WorkflowReply::Deleted { runs })
}
