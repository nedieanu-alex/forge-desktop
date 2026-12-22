//! Coalescing queue for index jobs. One worker pops jobs globally; per project a Build
//! supersedes a waiting Sync and duplicates coalesce.

use std::collections::{HashMap, VecDeque};

use forge_core::ProjectId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum JobKind {
    Sync,
    /// Full build/rebuild; stronger than sync.
    Build,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Job {
    pub project: ProjectId,
    pub kind: JobKind,
}

/// FIFO queue keyed by project. It is small and synchronous; async waking lives in the service.
#[derive(Debug, Default)]
pub struct JobQueue {
    fifo: VecDeque<Job>,
    queued: HashMap<ProjectId, JobKind>,
}

impl JobQueue {
    /// Queue work. Returns the effective queued kind and whether the queue changed.
    pub fn push(&mut self, project: ProjectId, kind: JobKind) -> (JobKind, bool) {
        match self.queued.get(&project).copied() {
            Some(existing) if existing >= kind => (existing, false),
            Some(JobKind::Sync) if kind == JobKind::Build => {
                self.queued.insert(project, JobKind::Build);
                if let Some(job) = self.fifo.iter_mut().find(|job| job.project == project) {
                    job.kind = JobKind::Build;
                }
                (JobKind::Build, true)
            }
            Some(existing) => (existing, false),
            None => {
                self.queued.insert(project, kind);
                self.fifo.push_back(Job { project, kind });
                (kind, true)
            }
        }
    }

    /// Pop the oldest job.
    pub fn pop(&mut self) -> Option<Job> {
        let job = self.fifo.pop_front()?;
        if self.queued.get(&job.project) == Some(&job.kind) {
            self.queued.remove(&job.project);
        }
        Some(job)
    }

    /// Remove queued work for a project. Running work is cancelled separately.
    pub fn remove_project(&mut self, project: ProjectId) {
        self.queued.remove(&project);
        self.fifo.retain(|job| job.project != project);
    }

    pub fn queued(&self, project: ProjectId) -> Option<JobKind> {
        self.queued.get(&project).copied()
    }

    pub fn len(&self) -> usize {
        self.fifo.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fifo.is_empty()
    }
}
