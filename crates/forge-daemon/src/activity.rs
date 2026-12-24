//! The activity board: a hub subscriber that keeps one row per project and publishes a
//! `project.activity` event only when a row changed.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Weak};
use std::time::Duration;

use forge_core::ipc_activity::{ACTIVITY_EVENT, ProjectActivity};
use forge_core::question::{QUESTION_ANSWERED, QUESTION_ASKED};
use forge_core::surface::approval::{APPROVAL_DECIDED, APPROVAL_EXPIRED, APPROVAL_REQUESTED};
use forge_core::{Event, NewEvent, ProjectId, SessionId, Topic};
use forge_store::StoredActivity;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::hub::blocking;
use crate::server::Shared;

/// Shortest time between two published rows of one project: ten a second.
pub(crate) const MIN_GAP: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Touch {
    Session(SessionId),
    Project(ProjectId),
}

fn touch(event: &Event) -> Option<Touch> {
    match event.kind.as_str() {
        "turn.started" | "turn.ended" | QUESTION_ASKED | QUESTION_ANSWERED => event
            .topic
            .as_str()
            .strip_prefix("session:")?
            .parse()
            .ok()
            .map(|id| Touch::Session(SessionId(id))),
        "session.updated" | APPROVAL_REQUESTED | APPROVAL_DECIDED | APPROVAL_EXPIRED => event
            .topic
            .as_str()
            .strip_prefix("project:")?
            .parse()
            .ok()
            .map(|id| Touch::Project(ProjectId(id))),
        _ => None,
    }
}

pub(crate) fn row_from(
    stored: Option<&StoredActivity>,
    project: ProjectId,
    approvals: u32,
) -> ProjectActivity {
    let mut row = ProjectActivity::quiet(project);
    if let Some(stored) = stored {
        row.running = stored.running;
        row.needs_you = stored.plan_waiting;
        if let Some((at, end)) = stored.last_end {
            row.last_end_ms = Some(at);
            row.last_end = Some(end);
        }
    }
    row.needs_you = row.needs_you.saturating_add(approvals);
    row
}

/// Every project's row right now, blank rows left out.
pub(crate) async fn current_rows(
    shared: &Shared,
) -> Result<(Vec<ProjectActivity>, Vec<(ProjectId, String)>), forge_store::StoreError> {
    let (stored, projects) = blocking(&shared.store, |s| {
        Ok((s.project_activity()?, crate::assistant_wire::listed(s)?))
    })
    .await?;
    let by_project: BTreeMap<ProjectId, StoredActivity> =
        stored.into_iter().map(|row| (row.project, row)).collect();
    let mut rows = Vec::new();
    let mut names = Vec::new();
    for project in projects {
        let row = row_from(
            by_project.get(&project.id),
            project.id,
            shared.approvals.pending_for(project.id),
        );
        if !row.is_blank() {
            names.push((project.id, project.name));
            rows.push(row);
        }
    }
    Ok((rows, names))
}

struct Board {
    published: HashMap<ProjectId, ProjectActivity>,
    published_at: HashMap<ProjectId, Instant>,
    pending: BTreeSet<ProjectId>,
    sessions: HashMap<SessionId, ProjectId>,
}

impl Board {
    /// When `project` may publish again; a project never published is due at `now`.
    fn due_at(&self, project: ProjectId, now: Instant) -> Instant {
        self.published_at
            .get(&project)
            .map_or(now, |at| *at + MIN_GAP)
    }

    fn next_deadline(&self, now: Instant) -> Option<Instant> {
        self.pending.iter().map(|p| self.due_at(*p, now)).min()
    }
}

async fn row_of(shared: &Shared, project: ProjectId) -> Option<(ProjectActivity, String)> {
    let (stored, name) = blocking(&shared.store, move |s| {
        let stored = s.project_activity()?;
        let name = crate::assistant_wire::listed(s)?
            .into_iter()
            .find(|p| p.id == project)
            .map(|p| p.name);
        Ok((stored, name))
    })
    .await
    .ok()?;
    let name = name?;
    let row = row_from(
        stored.iter().find(|row| row.project == project),
        project,
        shared.approvals.pending_for(project),
    );
    Some((row, name))
}

async fn publish_if_changed(shared: &Shared, board: &mut Board, project: ProjectId) {
    board.pending.remove(&project);
    let Some((row, name)) = row_of(shared, project).await else {
        return;
    };
    let before = board
        .published
        .get(&project)
        .cloned()
        .unwrap_or_else(|| ProjectActivity::quiet(project));
    if before == row {
        return;
    }
    let mut payload = match serde_json::to_value(&row) {
        Ok(value) => value,
        Err(err) => {
            tracing::warn!(%err, "activity row could not be encoded");
            return;
        }
    };
    payload["name"] = serde_json::Value::String(name);
    let sent = shared
        .hub
        .publish(NewEvent {
            topic: Topic::project(project),
            kind: ACTIVITY_EVENT.to_owned(),
            payload,
        })
        .await;
    match sent {
        Ok(_) => {
            board.published.insert(project, row);
            board.published_at.insert(project, Instant::now());
        }
        Err(err) => tracing::warn!(%err, "activity event could not be published"),
    }
}

async fn project_of(shared: &Shared, board: &mut Board, touch: Touch) -> Option<ProjectId> {
    match touch {
        Touch::Project(project) => Some(project),
        Touch::Session(session) => {
            if let Some(project) = board.sessions.get(&session) {
                return Some(*project);
            }
            let row = blocking(&shared.store, move |s| s.session_row(session))
                .await
                .ok()?;
            board.sessions.insert(session, row.session.project);
            Some(row.session.project)
        }
    }
}

async fn run(shared: Weak<Shared>) {
    let Some(strong) = shared.upgrade() else {
        return;
    };
    let after = blocking(&strong.store, |s| s.last_event_seq())
        .await
        .ok()
        .flatten();
    let mut board = Board {
        published: HashMap::new(),
        published_at: HashMap::new(),
        pending: BTreeSet::new(),
        sessions: HashMap::new(),
    };
    match current_rows(&strong).await {
        Ok((rows, _)) => board.published = rows.into_iter().map(|row| (row.project, row)).collect(),
        Err(err) => tracing::warn!(%err, "activity board could not read the first rows"),
    }
    let Ok(mut events) = strong.hub.subscribe(after, None).await else {
        return;
    };
    drop(strong);
    loop {
        let deadline = board.next_deadline(Instant::now());
        let event = tokio::select! {
            next = events.next() => match next {
                Some(Ok(event)) => Some(event),
                Some(Err(err)) => {
                    tracing::warn!(%err, "activity board could not read an event");
                    continue;
                }
                None => return,
            },
            () = async {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => None,
        };
        let Some(strong) = shared.upgrade() else {
            return;
        };
        if let Some(event) = event
            && let Some(touched) = touch(&event)
            && let Some(project) = project_of(&strong, &mut board, touched).await
        {
            board.pending.insert(project);
        }
        let now = Instant::now();
        let due: Vec<ProjectId> = board
            .pending
            .iter()
            .copied()
            .filter(|project| board.due_at(*project, now) <= now)
            .collect();
        for project in due {
            publish_if_changed(&strong, &mut board, project).await;
        }
    }
}

/// Publish the `ui.project.switch` event the Forge window folds. Unknown ids name the valid ones.
pub(crate) async fn ask_switch(
    shared: &Shared,
    project: ProjectId,
) -> Result<forge_core::ipc::Reply, forge_core::ipc::IpcError> {
    use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
    let projects = blocking(&shared.store, crate::assistant_wire::listed)
        .await
        .map_err(|err| IpcError {
            code: IpcErrorCode::Store,
            message: err.to_string(),
        })?;
    if !projects.iter().any(|known| known.id == project) {
        let known: Vec<ProjectId> = projects.iter().map(|p| p.id).collect();
        return Err(IpcError {
            code: IpcErrorCode::BadInput,
            message: forge_core::surface::projects::unknown_project_text(project, &known),
        });
    }
    let event = shared
        .hub
        .publish(NewEvent {
            topic: Topic::project(project),
            kind: forge_core::surface::projects::SWITCH_EVENT.to_owned(),
            payload: serde_json::json!({ "project": project }),
        })
        .await
        .map_err(|err| IpcError {
            code: IpcErrorCode::Store,
            message: err.to_string(),
        })?;
    Ok(Reply::ProjectSwitchAsked { event: event.seq })
}

pub(crate) fn spawn(shared: &Arc<Shared>) -> JoinHandle<()> {
    tokio::spawn(run(Arc::downgrade(shared)))
}
