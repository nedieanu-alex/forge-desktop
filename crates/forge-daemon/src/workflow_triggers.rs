use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use forge_auto::hook::{self, HookRequest, RateLimit};
use forge_auto::interp::check_inputs;
use forge_auto::model::{Trigger, Workflow};
use forge_auto::validate::{TAG_INPUT, tag_matches};
use forge_core::ipc_seo::{AuditFinishedEvent, AuditState};
use forge_core::ipc_workflow::{RunNo, RunState, TriggerKind, WfBy, WorkflowId, WorkflowRefusal};
use forge_core::settings::{AUTOMATIONS_WEBHOOK, AUTOMATIONS_WEBHOOK_PORT};
use forge_core::surface::seo::SEO_AUDIT_FINISHED;
use forge_core::surface::settings::SETTINGS_CHANGED;
use forge_core::surface::workflows::WORKFLOW_CHANGED;
use forge_core::{Event, ProjectId, UnixMs, now_ms};
use forge_git::RefTips;
use forge_store::{WorkflowRecord, WorkflowRunRecord};
use tokio::io::{AsyncRead, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc};
use tokio::task::AbortHandle;

use crate::hub::blocking;
use crate::server::Shared;
use crate::workflow_wire::{Known, Synced, armed, known};

const RETRY: Duration = Duration::from_secs(1);
const LATE_GRACE_MS: i64 = 60_000;
const SHA_SHOWN: usize = 7;
const WAKES: usize = 64;
const LOOP_RUNS: usize = 5;
const LOOP_LOOKBACK: u32 = 20;
const LOOP_GAP_MS: i64 = 2 * 60_000;

#[derive(Default)]
pub(crate) struct TriggerSlot {
    nudge: Arc<Notify>,
    forget: Mutex<Vec<WorkflowId>>,
    limit: Mutex<RateLimit>,
    refused: Mutex<RateLimit>,
    listener: Mutex<Option<(u16, AbortHandle)>>,
    ran: Mutex<HashSet<WorkflowId>>,
}

pub(crate) fn ran(shared: &Shared, workflow: WorkflowId) {
    lock(&shared.triggers.ran).insert(workflow);
}

enum OwnRun {
    None,
    Running,
    Finished,
}

fn own_run(shared: &Shared, workflow: WorkflowId) -> OwnRun {
    if crate::workflow_runs::lock(&shared.workflow_runs.active).contains_key(&workflow) {
        lock(&shared.triggers.ran).insert(workflow);
        return OwnRun::Running;
    }
    if lock(&shared.triggers.ran).remove(&workflow) {
        OwnRun::Finished
    } else {
        OwnRun::None
    }
}

impl Moved {
    fn plain(note: &str) -> Self {
        Moved {
            note: note.to_owned(),
            tag: None,
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn changed(shared: &Shared, workflow: WorkflowId) {
    lock(&shared.triggers.forget).push(workflow);
    shared.triggers.nudge.notify_one();
}

enum Wake {
    Rescan,
    Audit(Box<Event>),
}

#[derive(Default)]
struct Plan {
    schedules: HashMap<(WorkflowId, usize), UnixMs>,
    git: HashMap<WorkflowId, RefTips>,
}

impl Plan {
    fn forget(&mut self, id: WorkflowId) {
        self.schedules.retain(|(workflow, _), _| *workflow != id);
        self.git.remove(&id);
    }

    fn keep(&mut self, live: &HashSet<WorkflowId>) {
        self.schedules
            .retain(|(workflow, _), _| live.contains(workflow));
        self.git.retain(|workflow, _| live.contains(workflow));
    }
}

pub(crate) fn spawn(shared: &Arc<Shared>) {
    let after = match shared.store.last_event_seq() {
        Ok(after) => after,
        Err(err) => {
            tracing::warn!(%err, "workflow triggers could not start");
            return;
        }
    };
    let (wake_tx, mut wakes) = mpsc::channel(WAKES);
    let hub = Arc::clone(&shared.hub);
    tokio::spawn(async move {
        let mut events = match hub.subscribe(after, None).await {
            Ok(events) => events,
            Err(err) => {
                tracing::warn!(%err, "workflow triggers could not subscribe");
                return;
            }
        };
        drop(hub);
        while let Some(next) = events.next().await {
            let wake = match next {
                Ok(event) => match event.kind.as_str() {
                    SEO_AUDIT_FINISHED => Wake::Audit(Box::new(event)),
                    WORKFLOW_CHANGED | SETTINGS_CHANGED => Wake::Rescan,
                    _ => continue,
                },
                Err(err) => {
                    tracing::warn!(%err, "workflow triggers could not read an event");
                    tokio::time::sleep(RETRY).await;
                    continue;
                }
            };
            if wake_tx.send(wake).await.is_err() {
                return;
            }
        }
    });
    let nudge = Arc::clone(&shared.triggers.nudge);
    let poll = shared.workflow_poll;
    let weak = Arc::downgrade(shared);
    tokio::spawn(async move {
        let mut plan = Plan::default();
        let mut tick = tokio::time::interval(poll);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let (wake, polled) = tokio::select! {
                _ = tick.tick() => (Wake::Rescan, true),
                () = nudge.notified() => (Wake::Rescan, false),
                next = wakes.recv() => match next {
                    Some(wake) => (wake, false),
                    None => return,
                },
            };
            let Some(shared) = weak.upgrade() else {
                return;
            };
            match wake {
                Wake::Rescan => scan(&shared, &mut plan, polled).await,
                Wake::Audit(event) => audit_finished(&shared, &event).await,
            }
        }
    });
}

async fn enabled_rows(shared: &Shared) -> Option<(Vec<WorkflowRecord>, Known)> {
    let rows = match blocking(&shared.store, |s| s.enabled_workflows()).await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(%err, "workflow triggers could not list workflows");
            return None;
        }
    };
    match known(shared).await {
        Ok(known) => Some((rows, known)),
        Err(err) => {
            tracing::warn!(%err, "workflow triggers could not list projects");
            None
        }
    }
}

async fn scan(shared: &Arc<Shared>, plan: &mut Plan, polled: bool) {
    let forget = std::mem::take(&mut *lock(&shared.triggers.forget));
    for id in forget {
        plan.forget(id);
    }
    let mut live = HashSet::new();
    let mut hooks = false;
    if let Some((rows, known)) = enabled_rows(shared).await {
        let git = git_repo(shared);
        let mut tips: HashMap<ProjectId, Option<RefTips>> = HashMap::new();
        for row in rows {
            let Some(found) = armed(shared, &known, row.project, &row.slug).await else {
                continue;
            };
            let Some(wf) = found.armed().cloned() else {
                continue;
            };
            let id = found.row.id;
            live.insert(id);
            hooks |= wf.triggers.contains(&Trigger::Webhook);
            let now = now_ms();
            for (index, trigger) in wf.triggers.iter().enumerate() {
                let Trigger::Schedule(schedule) = trigger else {
                    continue;
                };
                let next = schedule.next_here(now);
                let previous = plan.schedules.get(&(id, index)).copied();
                let (keep, due_now) = schedule_due(previous, next, now, late_grace(shared));
                plan.schedules.insert((id, index), keep);
                if due_now {
                    let _ = fire(
                        shared,
                        &found,
                        &wf,
                        TriggerKind::Schedule,
                        Moved::plain("schedule"),
                        None,
                    )
                    .await;
                }
            }
            let wants_git = wf
                .triggers
                .iter()
                .any(|t| matches!(t, Trigger::GitBranch(_) | Trigger::GitTag(_)));
            if !wants_git || (!polled && plan.git.contains_key(&id)) {
                continue;
            }
            let Some(git) = git.as_ref() else {
                continue;
            };
            let project = found.row.project;
            if let std::collections::hash_map::Entry::Vacant(slot) = tips.entry(project) {
                let now_tips = match shared.turns.project_root(project).await {
                    Ok(root) => git.ref_tips(&root).await.ok(),
                    Err(_) => None,
                };
                slot.insert(now_tips);
            }
            let Some(Some(new)) = tips.get(&project) else {
                continue;
            };
            match own_run(shared, id) {
                OwnRun::Running => continue,
                OwnRun::Finished => {
                    plan.git.insert(id, new.clone());
                    continue;
                }
                OwnRun::None => {}
            }
            if let Some(old) = plan.git.insert(id, new.clone())
                && let Some(fired) = wf.triggers.iter().find_map(|t| moved(t, &old, new))
            {
                let _ = fire(shared, &found, &wf, TriggerKind::Git, fired, None).await;
            }
        }
    }
    plan.keep(&live);
    arm_webhook(shared, hooks).await;
}

fn schedule_due(previous: Option<UnixMs>, next: UnixMs, now: UnixMs, grace: i64) -> (UnixMs, bool) {
    match previous {
        Some(due) if due > now => (due, false),
        Some(due) => (next, now.saturating_sub(due) <= grace),
        None => (next, false),
    }
}

fn late_grace(shared: &Shared) -> i64 {
    let poll = i64::try_from(shared.workflow_poll.as_millis()).unwrap_or(i64::MAX);
    poll.saturating_mul(2).saturating_add(LATE_GRACE_MS)
}

fn git_repo(shared: &Shared) -> Option<forge_git::Repo> {
    let fence = forge_paths::fence::ProcessFence::for_data(&shared.data).ok()?;
    let scratch = shared.data.tmp_dir().ok()?.join("wf-git");
    forge_git::Repo::new(fence, scratch).ok()
}

fn short(sha: &str) -> &str {
    sha.get(..SHA_SHOWN).unwrap_or(sha)
}

#[derive(Debug, PartialEq, Eq)]
struct Moved {
    note: String,
    tag: Option<String>,
}

fn moved(trigger: &Trigger, old: &RefTips, new: &RefTips) -> Option<Moved> {
    match trigger {
        Trigger::GitBranch(branch) => {
            let sha = new.branches.get(branch)?;
            (old.branches.get(branch) != Some(sha)).then(|| Moved {
                note: format!("branch {branch} at {}", short(sha)),
                tag: None,
            })
        }
        Trigger::GitTag(pattern) => new
            .tags
            .iter()
            .find(|(name, sha)| tag_matches(pattern, name) && old.tags.get(*name) != Some(*sha))
            .map(|(name, sha)| Moved {
                note: format!("tag {name} at {}", short(sha)),
                tag: Some(name.clone()),
            }),
        _ => None,
    }
}

fn trigger_inputs(wf: &Workflow, tag: Option<String>) -> BTreeMap<String, String> {
    let mut given = BTreeMap::new();
    if let Some(tag) = tag
        && wf.inputs.iter().any(|input| input.name == TAG_INPUT)
    {
        given.insert(TAG_INPUT.to_owned(), tag);
    }
    given
}

pub(crate) const LOOP_WHY: &str = "a trigger loop was stopped";

fn looping(runs: &[WorkflowRunRecord], now: UnixMs) -> bool {
    let chain: Vec<&WorkflowRunRecord> = runs
        .iter()
        .filter(|run| {
            run.state != RunState::Skipped
                && !run
                    .error
                    .as_deref()
                    .is_some_and(|error| error.starts_with(LOOP_WHY))
        })
        .take(LOOP_RUNS)
        .collect();
    if chain.len() < LOOP_RUNS
        || chain
            .iter()
            .any(|run| !matches!(run.trigger, TriggerKind::Git | TriggerKind::Seo))
    {
        return false;
    }
    let mut later = now;
    chain.iter().all(|run| {
        let close = later.saturating_sub(run.started_ms) <= LOOP_GAP_MS;
        later = run.started_ms;
        close
    })
}

async fn fire(
    shared: &Arc<Shared>,
    found: &Synced,
    wf: &Workflow,
    trigger: TriggerKind,
    fired: Moved,
    payload: Option<Vec<u8>>,
) -> Result<RunNo, WorkflowRefusal> {
    let Moved { note, tag } = fired;
    let result = start_run(shared, found, wf, trigger, note.clone(), tag, payload).await;
    if let Err(refusal) = &result
        && let Some(reason) = refused_reason(refusal)
    {
        crate::workflow_runs::record_refused(shared, &found.row, trigger, note, reason).await;
    }
    if let Err(refusal) = &result {
        tracing::info!(
            workflow = found.row.id.0,
            trigger = trigger.as_str(),
            ?refusal,
            "a trigger did not start a run"
        );
    }
    result
}

fn refused_reason(refusal: &WorkflowRefusal) -> Option<String> {
    match refusal {
        WorkflowRefusal::Invalid { problems } => Some(
            problems
                .iter()
                .map(|problem| format!("{} {}", problem.path, problem.why))
                .collect::<Vec<_>>()
                .join("; "),
        ),
        WorkflowRefusal::Unavailable { reason } if reason.starts_with(LOOP_WHY) => {
            Some(reason.clone())
        }
        _ => None,
    }
}

async fn start_run(
    shared: &Arc<Shared>,
    found: &Synced,
    wf: &Workflow,
    trigger: TriggerKind,
    note: String,
    tag: Option<String>,
    payload: Option<Vec<u8>>,
) -> Result<RunNo, WorkflowRefusal> {
    let inputs = check_inputs(&wf.inputs, &trigger_inputs(wf, tag)).map_err(|problem| {
        WorkflowRefusal::Invalid {
            problems: vec![problem.row()],
        }
    })?;
    let id = found.row.id;
    let recent = blocking(&shared.store, move |s| {
        s.workflow_runs(id, None, LOOP_LOOKBACK)
    })
    .await
    .unwrap_or_default();
    if looping(&recent, now_ms()) {
        return Err(WorkflowRefusal::Unavailable {
            reason: format!(
                "{LOOP_WHY}: {LOOP_RUNS} runs in a row each started by a git or SEO trigger soon after the last; start it by hand to go on"
            ),
        });
    }
    crate::workflow_runs::start(
        shared,
        crate::workflow_runs::RunStart {
            row: found.row.clone(),
            wf: wf.clone(),
            trigger,
            note,
            by: WfBy::You,
            inputs,
            payload,
        },
    )
    .await
}

async fn audit_finished(shared: &Arc<Shared>, event: &Event) {
    let Some(done) = AuditFinishedEvent::from_payload(&event.payload) else {
        return;
    };
    if done.state != AuditState::Finished {
        return;
    }
    let Some((rows, known)) = enabled_rows(shared).await else {
        return;
    };
    for row in rows
        .iter()
        .filter(|row| row.triggers.contains(&TriggerKind::Seo))
    {
        let Some(found) = armed(shared, &known, row.project, &row.slug).await else {
            continue;
        };
        let Some(wf) = found.armed().cloned() else {
            continue;
        };
        let hit = wf.triggers.iter().any(|trigger| {
            matches!(trigger, Trigger::Seo { site, min_errors }
                if *site == done.site && done.errors >= *min_errors)
        });
        if hit {
            let note = format!(
                "audit a-{} of site {}: {} errors",
                done.audit.0, done.site.0, done.errors
            );
            let _ = fire(
                shared,
                &found,
                &wf,
                TriggerKind::Seo,
                Moved::plain(&note),
                None,
            )
            .await;
        }
    }
}

async fn webhook_port(shared: &Shared) -> Option<u16> {
    if !matches!(
        crate::settings_wire::value(shared, ProjectId(0), AUTOMATIONS_WEBHOOK).await,
        Ok(Some(serde_json::Value::Bool(true)))
    ) {
        return None;
    }
    if let Some(port) = shared.webhook_port {
        return Some(port);
    }
    crate::settings_wire::value(shared, ProjectId(0), AUTOMATIONS_WEBHOOK_PORT)
        .await
        .ok()
        .flatten()
        .and_then(|value| value.as_u64())
        .and_then(|port| u16::try_from(port).ok())
}

async fn arm_webhook(shared: &Arc<Shared>, wanted: bool) {
    let port = if wanted {
        webhook_port(shared).await
    } else {
        None
    };
    let mut slot = lock(&shared.triggers.listener);
    if let (Some((bound, _)), Some(port)) = (slot.as_ref(), port)
        && *bound == port
    {
        return;
    }
    if let Some((_, task)) = slot.take() {
        task.abort();
        shared.hook_addr.set(None);
        tracing::info!("automations webhook stopped");
    }
    let Some(port) = port else {
        return;
    };
    let bound = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
        .and_then(TcpListener::from_std);
    let listener = match bound {
        Ok(listener) => listener,
        Err(err) => {
            tracing::warn!(%err, port, "automations webhook could not listen");
            return;
        }
    };
    if let Ok(addr) = listener.local_addr() {
        shared.hook_addr.set(Some(addr));
        tracing::info!(%addr, "automations webhook listening");
    }
    let task = tokio::spawn(serve_hooks(listener, Arc::downgrade(shared)));
    *slot = Some((port, task.abort_handle()));
}

async fn serve_hooks(listener: TcpListener, weak: Weak<Shared>) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(err) => {
                tracing::warn!(%err, "automations webhook accept failed");
                tokio::time::sleep(RETRY).await;
                continue;
            }
        };
        if !peer.ip().is_loopback() {
            continue;
        }
        let Some(shared) = weak.upgrade() else {
            return;
        };
        tokio::spawn(async move { answer(&shared, stream).await });
    }
}

struct Recording<'a> {
    stream: &'a mut TcpStream,
    seen: Vec<u8>,
}

impl AsyncRead for Recording<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut *self.stream).poll_read(cx, buf);
        if matches!(polled, Poll::Ready(Ok(()))) {
            self.seen.extend_from_slice(&buf.filled()[before..]);
        }
        polled
    }
}

fn not_from_a_web_page(request: &[u8], port: u16) -> bool {
    let head = request
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(request, |end| &request[..end]);
    let head = String::from_utf8_lossy(head);
    let mut hosts = Vec::new();
    for line in head.split("\r\n").skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("origin") {
            return false;
        }
        if name.eq_ignore_ascii_case("host") {
            hosts.push(value.trim());
        }
    }
    let [host] = hosts.as_slice() else {
        return false;
    };
    ["127.0.0.1", "localhost", "[::1]"].iter().any(|name| {
        host.eq_ignore_ascii_case(&format!("{name}:{port}"))
            || (port == 80 && host.eq_ignore_ascii_case(name))
    })
}

async fn answer(shared: &Arc<Shared>, mut stream: TcpStream) {
    let Ok(port) = stream.local_addr().map(|addr| addr.port()) else {
        return;
    };
    let mut recording = Recording {
        stream: &mut stream,
        seen: Vec::new(),
    };
    let read = hook::read_hook(&mut recording).await;
    let allowed = not_from_a_web_page(&recording.seen, port);
    let (status, body) = match read {
        Ok(request) if allowed => hook_call(shared, request).await,
        Ok(_) => (
            403,
            "call this webhook from a program on this PC: no Origin header, and a loopback Host \
             with this port"
                .to_owned(),
        ),
        Err(err) => (err.status(), err.to_string()),
    };
    let _ = stream.write_all(&hook::response(status, &body)).await;
    let _ = stream.shutdown().await;
}

async fn hook_call(shared: &Arc<Shared>, request: HookRequest) -> (u16, String) {
    let HookRequest {
        project,
        slug,
        token,
        body,
    } = request;
    let nothing = (404, "no such webhook".to_owned());
    let key = slug.clone();
    let row = blocking(&shared.store, move |s| s.workflow(project, &key))
        .await
        .ok()
        .flatten()
        .filter(|row| row.enabled && row.triggers.contains(&TriggerKind::Webhook));
    let limit_key = row.as_ref().map_or(WorkflowId(0), |row| row.id);
    let sha = row.and_then(|row| row.hook_token_sha);
    let matched = sha
        .as_deref()
        .is_some_and(|sha| hook::token_matches(&token, sha));
    let limit = if matched {
        &shared.triggers.limit
    } else {
        &shared.triggers.refused
    };
    if !lock(limit).allow(limit_key, Instant::now()) {
        return (429, "too many calls; wait a minute".into());
    }
    if sha.is_none() {
        return nothing;
    }
    if !matched {
        return (401, "the token does not match".into());
    }
    let Ok(known) = known(shared).await else {
        return (503, "Forge could not read its projects".into());
    };
    let Some(found) = armed(shared, &known, project, &slug).await else {
        return (409, "the workflow is not on".into());
    };
    let Some(wf) = found.armed().cloned() else {
        return (409, "the workflow is not on".into());
    };
    if !wf.triggers.contains(&Trigger::Webhook) {
        return nothing;
    }
    match fire(
        shared,
        &found,
        &wf,
        TriggerKind::Webhook,
        Moved::plain("webhook"),
        Some(body),
    )
    .await
    {
        Ok(run) => (202, format!("run #{} started", run.0)),
        Err(WorkflowRefusal::Busy { run }) => (409, format!("run #{} is still running", run.0)),
        Err(_) => (503, "the run did not start".into()),
    }
}
