//! Daemon-owned source-control operations. Mutations are serialized per project and are
//! refused while an agent turn or rewind owns that project's work tree.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use forge_core::ProjectId;
use forge_core::ipc_repo::{
    ChangeOutcome, RepoAt, RepoError, RepoOutcome, RepoReply, RepoRequest, StageOp,
};
use forge_git::{GitError, Repo};
use tokio::sync::Mutex;

use crate::turns::TurnService;

/// Source-control facade behind IPC. The git crate owns argv and parsing; this service owns
/// project resolution, write refusal and per-repository mutation ordering.
#[derive(Clone)]
pub struct RepoService {
    git: Repo,
    turns: TurnService,
    mutation_locks: Arc<Mutex<HashMap<ProjectId, Arc<Mutex<()>>>>>,
}

impl RepoService {
    pub fn new(git: Repo, turns: TurnService) -> Self {
        RepoService {
            git,
            turns,
            mutation_locks: Arc::default(),
        }
    }

    /// Handle one repo IPC request. Domain failures stay inside `RepoReply` so the UI can
    /// distinguish stale hunks, locks and busy projects from transport failures.
    pub async fn handle(&self, request: RepoRequest) -> RepoReply {
        let project = request_project(&request);
        let root = match self.turns.project_root(project).await {
            Ok(root) => root,
            Err(err) => {
                return RepoReply {
                    result: Err(RepoError::Refused(err.to_string())),
                };
            }
        };
        let result = match request {
            RepoRequest::Blob {
                reference, path, ..
            } => self
                .git
                .blob(&root, reference, &path)
                .await
                .map(|data| RepoOutcome::Blob {
                    reference,
                    path,
                    data,
                })
                .map_err(repo_error),
            RepoRequest::Status { at, .. } => match self.read_root(project, root, at).await {
                Ok(root) => self
                    .git
                    .status(&root)
                    .await
                    .map(RepoOutcome::Status)
                    .map_err(repo_error),
                Err(err) => Err(err),
            },
            RepoRequest::Diff { path, side, at, .. } => {
                match self.read_root(project, root, at).await {
                    Ok(root) => self
                        .git
                        .diff(&root, &path, side)
                        .await
                        .map(RepoOutcome::Diff)
                        .map_err(repo_error),
                    Err(err) => Err(err),
                }
            }
            RepoRequest::Stage { mutation, .. } => {
                self.mutate(project, root, |git, root| async move {
                    stage_op(&git, &root, mutation)
                        .await
                        .map(RepoOutcome::Changed)
                })
                .await
            }
            RepoRequest::Commit { message, .. } => {
                self.mutate(project, root, |git, root| async move {
                    git.commit(&root, &message)
                        .await
                        .map(|oid| RepoOutcome::Committed { oid })
                })
                .await
            }
            RepoRequest::Branches { .. } => self
                .git
                .branches(&root)
                .await
                .map(RepoOutcome::Branches)
                .map_err(repo_error),
            RepoRequest::CreateBranch { name, .. } => {
                self.mutate(project, root, |git, root| async move {
                    git.create_branch(&root, &name)
                        .await
                        .map(|()| RepoOutcome::BranchCreated)
                })
                .await
            }
            RepoRequest::SwitchBranch { name, .. } => {
                self.mutate(project, root, |git, root| async move {
                    git.switch_branch(&root, &name)
                        .await
                        .map(|()| RepoOutcome::BranchSwitched)
                })
                .await
            }
            RepoRequest::Fetch { .. } => {
                self.mutate(project, root, |git, root| async move {
                    git.fetch(&root)
                        .await
                        .map(|done| RepoOutcome::Fetched { at_ms: done.at_ms })
                })
                .await
            }
            RepoRequest::Pull { .. } => {
                self.mutate(project, root, |git, root| async move {
                    git.pull(&root).await.map(|done| RepoOutcome::Pulled {
                        changed: done.changed,
                        behind_left: done.behind_left,
                    })
                })
                .await
            }
            RepoRequest::Push { .. } => {
                self.mutate(project, root, |git, root| async move {
                    git.push_current(&root)
                        .await
                        .map(|done| RepoOutcome::Pushed {
                            commits: done.commits,
                        })
                })
                .await
            }
            RepoRequest::Log { limit, branch, .. } => self
                .git
                .log_branch(&root, limit, branch.as_deref())
                .await
                .map(RepoOutcome::Log)
                .map_err(repo_error),
        };
        RepoReply { result }
    }

    async fn read_root(
        &self,
        project: ProjectId,
        root: PathBuf,
        at: RepoAt,
    ) -> Result<PathBuf, RepoError> {
        match at {
            RepoAt::Checkout => Ok(root),
            RepoAt::Head(head) => self
                .turns
                .head_worktree(project, head)
                .await
                .map_err(|err| RepoError::Refused(err.to_string())),
        }
    }

    pub(crate) async fn delete_branch(
        &self,
        project: ProjectId,
        name: String,
    ) -> Result<(), RepoError> {
        let root = self
            .turns
            .project_root(project)
            .await
            .map_err(|err| RepoError::Refused(err.to_string()))?;
        self.mutate(project, root, |git, root| async move {
            git.delete_branch(&root, &name)
                .await
                .map(|()| RepoOutcome::BranchCreated)
        })
        .await
        .map(|_| ())
    }

    async fn mutate<F, Fut>(
        &self,
        project: ProjectId,
        root: PathBuf,
        op: F,
    ) -> Result<RepoOutcome, RepoError>
    where
        F: FnOnce(Repo, PathBuf) -> Fut,
        Fut: std::future::Future<Output = Result<RepoOutcome, GitError>>,
    {
        let actor = crate::surface_wire::current_actor();
        let lock = {
            let mut locks = self.mutation_locks.lock().await;
            Arc::clone(
                locks
                    .entry(project)
                    .or_insert_with(|| Arc::new(Mutex::new(()))),
            )
        };
        let _guard = lock.lock().await;
        if self.turns.project_busy_except(project, actor).await {
            return Err(RepoError::BusyProject);
        }
        op(self.git.clone(), root).await.map_err(repo_error)
    }
}

async fn stage_op(
    git: &Repo,
    root: &std::path::Path,
    op: StageOp,
) -> Result<ChangeOutcome, GitError> {
    match op {
        StageOp::StageFile { path } => git.stage_file(root, &path).await,
        StageOp::UnstageFile { path } => git.unstage_file(root, &path).await,
        StageOp::StageHunk { hunk } => git.stage_hunk(root, &hunk).await,
        StageOp::UnstageHunk { hunk } => git.unstage_hunk(root, &hunk).await,
        StageOp::DiscardFile { path } => git.discard_file(root, &path).await,
        StageOp::DiscardHunk { hunk } => git.discard_hunk(root, &hunk).await,
    }
}

fn request_project(request: &RepoRequest) -> ProjectId {
    match request {
        RepoRequest::Blob { project, .. }
        | RepoRequest::Status { project, .. }
        | RepoRequest::Diff { project, .. }
        | RepoRequest::Stage { project, .. }
        | RepoRequest::Commit { project, .. }
        | RepoRequest::Branches { project }
        | RepoRequest::CreateBranch { project, .. }
        | RepoRequest::SwitchBranch { project, .. }
        | RepoRequest::Fetch { project }
        | RepoRequest::Pull { project }
        | RepoRequest::Push { project }
        | RepoRequest::Log { project, .. } => *project,
    }
}

fn repo_error(err: GitError) -> RepoError {
    match err {
        GitError::StaleHunk => RepoError::Stale,
        GitError::IndexLocked => RepoError::IndexLocked,
        GitError::NotARepo => RepoError::NotARepo,
        GitError::Diverged => RepoError::Diverged,
        GitError::Network(text) => RepoError::Network(text),
        other => RepoError::Refused(other.to_string()),
    }
}
