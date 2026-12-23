//! Decides when work in a project is worth telling the person about. Pure state driven by the
//! rows the daemon sends and a clock passed in; it shows nothing itself.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use forge_core::ProjectId;
use forge_core::ipc_activity::{ActivityEnd, ProjectActivity};
use forge_core::ipc_workflow::{RunState, WorkflowSlug};
use forge_core::surface::workflows::{GateWaitingEvent, RunFinishedEvent};

/// How long a project must stay idle before it counts as finished. A lead's follow-up turn or
/// the next head starts inside this time and cancels it.
pub const SETTLE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FocusCtx {
    pub open: Option<ProjectId>,
    pub window_focused: bool,
}

impl FocusCtx {
    fn silent(self, project: ProjectId) -> bool {
        self.window_focused && self.open == Some(project)
    }
}

/// The two switches in Settings > General.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotifyPrefs {
    pub finished: bool,
    pub needs_you: bool,
}

impl Default for NotifyPrefs {
    fn default() -> Self {
        Self {
            finished: true,
            needs_you: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    Finished { failed: bool },
    NeedsYou,
    RunFailed,
    RunWaiting,
}

impl NoticeKind {
    fn is_urgent(self) -> bool {
        self != NoticeKind::Finished { failed: false }
            && self != NoticeKind::Finished { failed: true }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub project: ProjectId,
    pub name: String,
    pub kind: NoticeKind,
    pub workflow: Option<WorkflowSlug>,
}

const NAME_CHARS: usize = 32;

fn short(name: &str) -> String {
    if name.chars().count() <= NAME_CHARS {
        return name.to_owned();
    }
    let head: String = name.chars().take(NAME_CHARS - 1).collect();
    format!("{head}\u{2026}")
}

impl Notice {
    pub fn title(&self) -> String {
        let name = short(
            self.workflow
                .as_ref()
                .map_or(self.name.as_str(), WorkflowSlug::as_str),
        );
        match self.kind {
            NoticeKind::RunFailed => format!("{name} failed"),
            NoticeKind::RunWaiting => format!("{name} waits for you"),
            NoticeKind::NeedsYou => format!("{name} needs you"),
            NoticeKind::Finished { failed: false } => format!("{name} finished"),
            NoticeKind::Finished { failed: true } => format!("{name} failed"),
        }
    }

    pub fn sub(&self) -> String {
        let project = short(&self.name);
        match self.kind {
            NoticeKind::NeedsYou => "An agent is waiting for an approval or an answer.".to_owned(),
            NoticeKind::Finished { failed: false } => {
                "The agents there have stopped working.".to_owned()
            }
            NoticeKind::Finished { failed: true } => {
                "The last turn there ended with an error.".to_owned()
            }
            NoticeKind::RunFailed => format!("An automation in {project} ended with an error."),
            NoticeKind::RunWaiting => format!("An automation in {project} needs your approval."),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Last {
    running: u32,
    needs_you: u32,
}

#[derive(Clone, Debug)]
struct Idle {
    since: Instant,
    name: String,
    failed: bool,
}

#[derive(Debug, Default)]
pub struct Notifier {
    last: HashMap<ProjectId, Last>,
    idle: HashMap<ProjectId, Idle>,
    ready: Vec<Notice>,
}

impl Notifier {
    /// Take in the rows as they are now without telling anyone: the start of a connection is
    /// not news.
    pub fn baseline(&mut self, rows: &[ProjectActivity]) {
        self.last = rows
            .iter()
            .map(|row| {
                (
                    row.project,
                    Last {
                        running: row.running,
                        needs_you: row.needs_you,
                    },
                )
            })
            .collect();
        self.idle.clear();
        self.ready.clear();
    }

    pub fn on_activity(
        &mut self,
        row: &ProjectActivity,
        name: &str,
        ctx: FocusCtx,
        prefs: NotifyPrefs,
        now: Instant,
    ) {
        let before = self.last.insert(
            row.project,
            Last {
                running: row.running,
                needs_you: row.needs_you,
            },
        );
        let before = before.unwrap_or_default();
        if row.needs_you == 0 {
            self.ready.retain(|notice| {
                !(notice.project == row.project && notice.kind == NoticeKind::NeedsYou)
            });
        } else if before.needs_you == 0 && prefs.needs_you && !ctx.silent(row.project) {
            self.ready.push(Notice {
                project: row.project,
                name: name.to_owned(),
                kind: NoticeKind::NeedsYou,
                workflow: None,
            });
        }
        if row.running > 0 {
            self.idle.remove(&row.project);
        } else if before.running > 0 {
            self.idle.insert(
                row.project,
                Idle {
                    since: now,
                    name: name.to_owned(),
                    failed: row.last_end == Some(ActivityEnd::Failed),
                },
            );
        }
    }

    pub fn on_run_ended(&mut self, run: RunFinishedEvent, name: String, prefs: NotifyPrefs) {
        self.ready.retain(|notice| {
            notice.kind != NoticeKind::RunWaiting
                || notice.project != run.project
                || notice.workflow.as_ref() != Some(&run.workflow)
        });
        if matches!(run.state, RunState::Failed | RunState::RolledBack) {
            self.push_run(
                run.project,
                run.workflow,
                name,
                NoticeKind::RunFailed,
                prefs,
            );
        }
    }

    pub fn on_run_waiting(&mut self, gate: GateWaitingEvent, name: String, prefs: NotifyPrefs) {
        self.push_run(
            gate.project,
            gate.workflow,
            name,
            NoticeKind::RunWaiting,
            prefs,
        );
    }

    fn push_run(
        &mut self,
        project: ProjectId,
        workflow: WorkflowSlug,
        name: String,
        kind: NoticeKind,
        prefs: NotifyPrefs,
    ) {
        if prefs.needs_you {
            self.ready.push(Notice {
                project,
                name,
                kind,
                workflow: Some(workflow),
            });
        }
    }

    /// The notices that are due: needs-you at once, finished after the settle time.
    pub fn tick(&mut self, ctx: FocusCtx, prefs: NotifyPrefs, now: Instant) -> Vec<Notice> {
        let due: Vec<ProjectId> = self
            .idle
            .iter()
            .filter(|(_, idle)| now.saturating_duration_since(idle.since) >= SETTLE)
            .map(|(project, _)| *project)
            .collect();
        for project in due {
            let Some(idle) = self.idle.remove(&project) else {
                continue;
            };
            let waiting = self
                .last
                .get(&project)
                .is_some_and(|last| last.needs_you > 0);
            if prefs.finished && !waiting && !ctx.silent(project) {
                self.ready.push(Notice {
                    project,
                    name: idle.name,
                    kind: NoticeKind::Finished {
                        failed: idle.failed,
                    },
                    workflow: None,
                });
            }
        }
        let mut out = std::mem::take(&mut self.ready);
        out.sort_by_key(|notice| (!notice.kind.is_urgent(), notice.project.0));
        out
    }

    pub fn next_due(&self, now: Instant) -> Option<Duration> {
        self.idle
            .values()
            .map(|idle| SETTLE.saturating_sub(now.saturating_duration_since(idle.since)))
            .min()
    }

    pub fn has_ready(&self) -> bool {
        !self.ready.is_empty()
    }
}
