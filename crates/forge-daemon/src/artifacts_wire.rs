use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, PoisonError};

use forge_canvas::format::{self, Index, UNDO_DIR};
use forge_canvas::ids::CanvasPaths;
use forge_canvas::patch::{self, place_word};
use forge_canvas::scan::scan;
use forge_canvas::tree::{self, NODES_MAX};
use forge_canvas::{BOARD_MAX_BYTES, CanvasError, PathError, content_hash};
use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_artifacts::{
    ArtifactCall, ArtifactKind, ArtifactRefusal, ArtifactReply, BoardId, BoardRow, BoardTree,
    CanvasId, CanvasRow, CommentRow, EditBy, EditRow, Patched, TreeView,
};
use forge_core::surface::artifacts::{ARTIFACT_CHANGED, ARTIFACT_COMMENT_ADDED, price};
use forge_core::{NewEvent, ProjectId, SessionId, Topic, UnixMs, now_ms};
use forge_paths::project::ProjectDirs;
use forge_store::{ArtifactEditRecord, BoardRev, Store, StoreError};
use serde_json::json;
use tokio::sync::Mutex as AsyncMutex;

use crate::artifacts_export::{HandoffWho, live};
use crate::hub::blocking;
use crate::server::Shared;

pub const UNDO_KEEP: usize = 50;
pub const INDEX_BOARD: &str = "";
const PRICE_EDIT_ID: u64 = 1_000;
const HISTORY_MAX: usize = 100;

type LockKey = (ProjectId, CanvasId);

static LOCKS: LazyLock<std::sync::Mutex<HashMap<LockKey, Arc<AsyncMutex<()>>>>> =
    LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

fn canvas_lock(project: ProjectId, canvas: &CanvasId) -> Arc<AsyncMutex<()>> {
    let mut locks = LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(locks.entry((project, canvas.clone())).or_default())
}

enum Fail {
    Refused(ArtifactRefusal),
    Ipc(IpcError),
}

type Done<T> = Result<T, Fail>;

fn internal(message: String) -> Fail {
    Fail::Ipc(IpcError {
        code: IpcErrorCode::Internal,
        message,
    })
}

fn not_found(what: String, valid: Vec<String>) -> Fail {
    Fail::Refused(ArtifactRefusal::NotFound { what, valid })
}

fn invalid(field: &str, why: impl Into<String>) -> Fail {
    Fail::Refused(ArtifactRefusal::Invalid {
        field: field.to_owned(),
        why: why.into(),
    })
}

impl From<StoreError> for Fail {
    fn from(err: StoreError) -> Self {
        Fail::Ipc(IpcError {
            code: IpcErrorCode::Store,
            message: err.to_string(),
        })
    }
}

impl From<PathError> for Fail {
    fn from(err: PathError) -> Self {
        invalid("path", err.to_string())
    }
}

impl From<CanvasError> for Fail {
    fn from(err: CanvasError) -> Self {
        match err {
            CanvasError::NotBuilt(what) => Fail::Refused(ArtifactRefusal::Unavailable {
                reason: format!("{what} is not built yet in this Forge"),
            }),
            CanvasError::BadHtml { line, why } => {
                Fail::Refused(ArtifactRefusal::BadHtml { line, why })
            }
            CanvasError::Unsafe { what } => Fail::Refused(ArtifactRefusal::Unsafe { what }),
            CanvasError::NotFound { what, valid } => not_found(what, valid),
            CanvasError::TooLarge { what, max } => {
                Fail::Refused(ArtifactRefusal::TooLarge { what, max })
            }
            CanvasError::Invalid { field, why } => invalid(&field, why),
            CanvasError::Path(err) => err.into(),
            CanvasError::Io { source, .. } if source.kind() == std::io::ErrorKind::InvalidData => {
                Fail::Refused(ArtifactRefusal::BadHtml {
                    line: 1,
                    why: "the file is not UTF-8 text".to_owned(),
                })
            }
            CanvasError::Io { path, source } => internal(format!("{}: {source}", path.display())),
        }
    }
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: ArtifactCall,
) -> Result<Reply, IpcError> {
    let by = actor.map_or(EditBy::You, EditBy::Session);
    let reply = match dispatch(shared, by, call).await {
        Ok(reply) => reply,
        Err(Fail::Refused(refusal)) => ArtifactReply::Refused(refusal),
        Err(Fail::Ipc(err)) => return Err(err),
    };
    Ok(Reply::Artifacts { reply })
}

async fn dispatch(shared: &Shared, by: EditBy, call: ArtifactCall) -> Done<ArtifactReply> {
    match call {
        ArtifactCall::Guide => Ok(ArtifactReply::Guide(forge_canvas::guide::GUIDE.to_owned())),
        ArtifactCall::List { project } => list(shared, project).await,
        ArtifactCall::Tree {
            project,
            ref canvas,
            ..
        } => {
            let canvas = canvas.clone();
            run(shared, project, &canvas, by, move |cx| cx.tree(&call)).await
        }
        ArtifactCall::Comments {
            project,
            canvas,
            board,
            resolved,
        } => {
            run(shared, project, &canvas, by, move |cx| {
                cx.comments(board.as_ref(), resolved)
            })
            .await
        }
        ArtifactCall::History {
            project,
            canvas,
            board,
            before,
            limit,
        } => {
            run(shared, project, &canvas, by, move |cx| {
                cx.history(board.as_ref(), before, limit)
            })
            .await
        }
        ArtifactCall::Create {
            project,
            title,
            board,
            width,
            ..
        } => create(shared, project, by, title, board, width).await,
        ArtifactCall::Patch {
            project,
            ref canvas,
            ..
        }
        | ArtifactCall::InsertBlocks {
            project,
            ref canvas,
            ..
        } => {
            let canvas = canvas.clone();
            run(shared, project, &canvas, by, move |cx| cx.change(&call)).await
        }
        ArtifactCall::BoardAdd {
            project,
            canvas,
            title,
            width,
            after,
        } => {
            run(shared, project, &canvas, by, move |cx| {
                cx.board_add(&title, width, after.as_ref())
            })
            .await
        }
        ArtifactCall::BoardRemove {
            project,
            canvas,
            board,
        } => {
            run(shared, project, &canvas, by, move |cx| {
                cx.board_remove(&board)
            })
            .await
        }
        ArtifactCall::CommentAdd {
            project,
            canvas,
            board,
            node,
            text,
        } => {
            run(shared, project, &canvas, by, move |cx| {
                cx.comment_add(&board, node.as_deref(), &text)
            })
            .await
        }
        ArtifactCall::CommentResolve {
            project,
            canvas,
            comment,
            resolved,
        } => {
            run(shared, project, &canvas, by, move |cx| {
                cx.comment_resolve(comment, resolved)
            })
            .await
        }
        ArtifactCall::Undo {
            project,
            ref canvas,
            ..
        } => {
            let canvas = canvas.clone();
            run(shared, project, &canvas, by, move |cx| cx.undo(&call)).await
        }
        ArtifactCall::Render {
            project,
            canvas,
            board,
        } => {
            let dirs = canvas_dirs(shared, project, &canvas).await?;
            Ok(live::run_render(shared, &dirs, &canvas, &board).await)
        }
        ArtifactCall::Export {
            project,
            canvas,
            board,
            format,
        } => {
            let dirs = canvas_dirs(shared, project, &canvas).await?;
            Ok(live::run_export(shared, project, &dirs, &canvas, &board, format).await)
        }
        ArtifactCall::Handoff {
            project,
            canvas,
            board,
            start,
        } => {
            let dirs = canvas_dirs(shared, project, &canvas).await?;
            let actor = match by {
                EditBy::Session(session) => Some(session),
                _ => None,
            };
            let who = HandoffWho { project, actor };
            Ok(live::run_handoff(shared, who, &dirs, &canvas, &board, start).await)
        }
    }
}

async fn project_dirs(shared: &Shared, project: ProjectId) -> Done<ProjectDirs> {
    let projects = blocking(&shared.store, |s| s.projects()).await?;
    let root = projects
        .into_iter()
        .find(|p| p.id == project)
        .map(|p| p.root)
        .ok_or_else(|| not_found(format!("project {}", project.0), Vec::new()))?;
    ProjectDirs::open(&root).map_err(|err| internal(err.to_string()))
}

async fn canvas_dirs(shared: &Shared, project: ProjectId, canvas: &CanvasId) -> Done<ProjectDirs> {
    let dirs = project_dirs(shared, project).await?;
    if !CanvasPaths::at(&dirs, canvas).root().is_dir() {
        return Err(not_found(format!("canvas {canvas}"), canvas_ids(&dirs)));
    }
    Ok(dirs)
}

async fn canvas_paths(shared: &Shared, project: ProjectId, canvas: &CanvasId) -> Done<CanvasPaths> {
    let dirs = canvas_dirs(shared, project, canvas).await?;
    Ok(CanvasPaths::at(&dirs, canvas))
}

fn canvas_ids(dirs: &ProjectDirs) -> Vec<String> {
    let mut ids: Vec<String> = std::fs::read_dir(dirs.canvases())
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| forge_canvas::ids::is_id(name))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids
}

async fn publish(shared: &Shared, events: Vec<NewEvent>) {
    for event in events {
        if let Err(err) = shared.hub.publish(event).await {
            tracing::warn!(%err, "artifact event could not be published");
        }
    }
}

async fn run<T, F>(
    shared: &Shared,
    project: ProjectId,
    canvas: &CanvasId,
    by: EditBy,
    work: F,
) -> Done<T>
where
    T: Send + 'static,
    F: FnOnce(&mut Cx) -> Done<T> + Send + 'static,
{
    let paths = canvas_paths(shared, project, canvas).await?;
    let lock = canvas_lock(project, canvas);
    let _held = lock.lock().await;
    let mut cx = Cx {
        store: Arc::clone(&shared.store),
        project,
        canvas: canvas.clone(),
        paths,
        by,
        events: Vec::new(),
    };
    let (result, events) = tokio::task::spawn_blocking(move || {
        let result = work(&mut cx);
        (result, cx.events)
    })
    .await
    .map_err(|err| internal(format!("the canvas task failed: {err}")))?;
    publish(shared, events).await;
    result
}

async fn list(shared: &Shared, project: ProjectId) -> Done<ArtifactReply> {
    let dirs = project_dirs(shared, project).await?;
    let mut rows = Vec::new();
    for id in canvas_ids(&dirs) {
        let Ok(canvas) = CanvasId::try_from(id.as_str()) else {
            continue;
        };
        if !CanvasPaths::at(&dirs, &canvas).index().is_file() {
            continue;
        }
        match run(shared, project, &canvas, EditBy::Forge, |cx| cx.row()).await {
            Ok(row) => rows.push(row),
            Err(Fail::Refused(refusal)) => {
                tracing::warn!(canvas = %canvas, ?refusal, "a canvas could not be listed");
            }
            Err(Fail::Ipc(err)) => return Err(Fail::Ipc(err)),
        }
    }
    Ok(ArtifactReply::Canvases(rows))
}

async fn create(
    shared: &Shared,
    project: ProjectId,
    by: EditBy,
    title: String,
    board: Option<String>,
    width: Option<u16>,
) -> Done<ArtifactReply> {
    let dirs = project_dirs(shared, project).await?;
    dirs.ensure().map_err(|err| internal(err.to_string()))?;
    let made = tokio::task::spawn_blocking(move || {
        format::new_canvas_with(
            &dirs,
            &title,
            board.as_deref().unwrap_or(format::FIRST_BOARD_TITLE),
            width.unwrap_or(format::FIRST_BOARD_WIDTH),
        )
    })
    .await
    .map_err(|err| internal(format!("the canvas task failed: {err}")))?;
    let (canvas, _) = made?;
    run(shared, project, &canvas, by, |cx| {
        cx.record_new_boards()?;
        cx.bump_index()?;
        let row = cx.row()?;
        Ok(ArtifactReply::Created(row))
    })
    .await
}

struct Cx {
    store: Arc<dyn Store>,
    project: ProjectId,
    canvas: CanvasId,
    paths: CanvasPaths,
    by: EditBy,
    events: Vec<NewEvent>,
}

impl Cx {
    fn index(&self) -> Done<Index> {
        Ok(format::load_index(&self.paths)?)
    }

    fn record_new_boards(&mut self) -> Done<()> {
        let index = self.index()?;
        for board in &index.boards {
            let text = self.read_board(&board.id)?;
            let rev = self.sync(board.id.as_str(), &text)?.rev;
            self.record(
                board.id.as_str(),
                rev,
                &format!("add_board {}", board.id),
                0,
                false,
            )?;
        }
        Ok(())
    }

    fn save_index(&self, index: &Index) -> Done<()> {
        format::save_index_atomic(&self.paths, index)?;
        self.bump_index()
    }

    fn bump_index(&self) -> Done<()> {
        let text = std::fs::read(self.paths.resolve(format::INDEX_FILE)?)
            .map_err(|err| internal(err.to_string()))?;
        let current = self
            .store
            .artifact_rev(self.project, self.canvas.as_str(), INDEX_BOARD)?;
        let next = BoardRev {
            rev: current.as_ref().map_or(1, |found| found.rev + 1),
            sha256: content_hash(&text),
            changed_ms: now_ms(),
        };
        self.cas(INDEX_BOARD, current.map(|found| found.rev), &next)
    }

    fn cas(&self, board: &str, expected: Option<u64>, next: &BoardRev) -> Done<()> {
        match self.store.set_artifact_rev(
            self.project,
            self.canvas.as_str(),
            board,
            expected,
            next,
        )? {
            Ok(()) => Ok(()),
            Err(current) => Err(self.stale(board, current)),
        }
    }

    fn has_board(&self, index: &Index, board: &BoardId) -> Done<()> {
        format::board_position(index, board)?;
        Ok(())
    }

    fn read_board(&self, board: &BoardId) -> Done<String> {
        let path = self.paths.resolve_board(board)?;
        if !path.is_file() {
            return Err(not_found(
                format!("file boards/{board}.html for board {board}"),
                Vec::new(),
            ));
        }
        Ok(format::read_capped(
            &path,
            BOARD_MAX_BYTES,
            "the board file",
        )?)
    }

    fn last_change(&self, board: &str, fallback: UnixMs) -> (EditBy, UnixMs) {
        self.store
            .artifact_edits(self.project, self.canvas.as_str(), Some(board), None, 1)
            .ok()
            .and_then(|edits| edits.into_iter().next())
            .map_or((EditBy::File, fallback), |edit| {
                (edit.by.parse().unwrap_or(EditBy::File), edit.at_ms)
            })
    }

    fn stale(&self, board: &str, current: u64) -> Fail {
        let changed = self
            .store
            .artifact_rev(self.project, self.canvas.as_str(), board)
            .ok()
            .flatten()
            .map_or(0, |found| found.changed_ms);
        let (by, at_ms) = self.last_change(board, changed);
        Fail::Refused(ArtifactRefusal::Stale { current, by, at_ms })
    }

    fn sync(&mut self, board: &str, text: &str) -> Done<BoardRev> {
        let sha256 = content_hash(text.as_bytes());
        let stored = self
            .store
            .artifact_rev(self.project, self.canvas.as_str(), board)?;
        match stored {
            Some(found) if found.sha256 == sha256 => Ok(found),
            Some(found) => {
                let next = BoardRev {
                    rev: found.rev + 1,
                    sha256,
                    changed_ms: now_ms(),
                };
                self.cas(board, Some(found.rev), &next)?;
                let saved_by = std::mem::replace(&mut self.by, EditBy::File);
                let recorded = self.record(board, next.rev, "file edit", 0, false);
                self.by = saved_by;
                recorded?;
                Ok(next)
            }
            None => {
                let next = BoardRev {
                    rev: 1,
                    sha256,
                    changed_ms: now_ms(),
                };
                self.cas(board, None, &next)?;
                Ok(next)
            }
        }
    }

    fn record(&mut self, board: &str, rev: u64, what: &str, tokens: u32, undo: bool) -> Done<u64> {
        let at_ms = now_ms();
        self.record_at(board, rev, what, tokens, undo, at_ms)
    }

    fn record_at(
        &mut self,
        board: &str,
        rev: u64,
        what: &str,
        tokens: u32,
        undo: bool,
        at_ms: UnixMs,
    ) -> Done<u64> {
        let edit = self.store.put_artifact_edit(&ArtifactEditRecord {
            id: 0,
            project: self.project,
            canvas: self.canvas.to_string(),
            board: board.to_owned(),
            rev,
            by: self.by.to_string(),
            what: what.to_owned(),
            tokens,
            undo,
            at_ms,
        })?;
        self.events.push(NewEvent {
            topic: Topic::project(self.project),
            kind: ARTIFACT_CHANGED.into(),
            payload: json!({
                "canvas": self.canvas,
                "board": board,
                "rev": rev,
                "by": self.by.to_string(),
                "what": what,
                "tokens": tokens,
                "edit": edit,
            }),
        });
        Ok(edit)
    }

    fn board_rows(&mut self, index: &Index) -> Done<Vec<BoardRow>> {
        let mut rows = Vec::new();
        for board in &index.boards {
            let rev = match self.read_board(&board.id) {
                Ok(text) => self.sync(board.id.as_str(), &text)?.rev,
                Err(Fail::Refused(_)) => 0,
                Err(err) => return Err(err),
            };
            rows.push(BoardRow {
                id: board.id.clone(),
                title: board.title.clone(),
                width: board.width,
                rev,
            });
        }
        Ok(rows)
    }

    fn row(&mut self) -> Done<CanvasRow> {
        let index = self.index()?;
        let boards = self.board_rows(&index)?;
        let open = index.comments.iter().filter(|c| !c.resolved).count();
        Ok(CanvasRow {
            id: self.canvas.clone(),
            title: index.title.clone(),
            kind: ArtifactKind::Design,
            boards,
            open_comments: u32::try_from(open).unwrap_or(u32::MAX),
        })
    }

    fn tree(&mut self, call: &ArtifactCall) -> Done<ArtifactReply> {
        let ArtifactCall::Tree {
            board,
            node,
            depth,
            find,
            ..
        } = call
        else {
            return Err(internal("tree got another call".to_owned()));
        };
        let index = self.index()?;
        if let Some(board) = board {
            self.has_board(&index, board)?;
        }
        let mut boards = Vec::new();
        for entry in index
            .boards
            .iter()
            .filter(|entry| board.as_ref().is_none_or(|b| *b == entry.id))
        {
            let text = self.read_board(&entry.id)?;
            let rev = self.sync(entry.id.as_str(), &text)?.rev;
            let doc = scan(&text).map_err(|err| match err {
                CanvasError::BadHtml { line, why } if board.is_none() => CanvasError::BadHtml {
                    line,
                    why: format!("{why} (board {})", entry.id),
                },
                other => other,
            })?;
            let lines = match tree::outline(&doc, &text, node.as_deref(), *depth, find.as_deref()) {
                Ok(lines) => lines,
                Err(CanvasError::NotFound { what, valid }) => {
                    if board.is_some() {
                        return Err(not_found(
                            format!("{what} on board {} (rev {rev})", entry.id),
                            valid,
                        ));
                    }
                    continue;
                }
                Err(err) => return Err(err.into()),
            };
            let more = lines.len() > NODES_MAX;
            let mut nodes = lines;
            nodes.truncate(NODES_MAX);
            boards.push(BoardTree {
                board: entry.id.clone(),
                title: entry.title.clone(),
                width: entry.width,
                rev,
                nodes,
                more,
            });
        }
        if let Some(node) = node
            && boards.is_empty()
        {
            return Err(not_found(
                format!("node {node} on any board of {}", self.canvas),
                format::board_ids(&index),
            ));
        }
        Ok(ArtifactReply::Tree(TreeView {
            canvas: self.canvas.clone(),
            boards,
        }))
    }

    fn comments(&mut self, board: Option<&BoardId>, resolved: bool) -> Done<ArtifactReply> {
        let index = self.index()?;
        if let Some(board) = board {
            self.has_board(&index, board)?;
        }
        let rows = index
            .comments
            .iter()
            .filter(|c| board.is_none_or(|b| *b == c.board))
            .filter(|c| resolved || !c.resolved)
            .map(comment_row)
            .collect();
        Ok(ArtifactReply::Comments(rows))
    }

    fn history(
        &mut self,
        board: Option<&BoardId>,
        before: Option<u64>,
        limit: u16,
    ) -> Done<ArtifactReply> {
        let limit = usize::from(limit).clamp(1, HISTORY_MAX);
        let edits = self.store.artifact_edits(
            self.project,
            self.canvas.as_str(),
            board.map(BoardId::as_str),
            before,
            limit,
        )?;
        let rows = edits
            .into_iter()
            .filter_map(|edit| {
                Some(EditRow {
                    edit: edit.id,
                    board: BoardId::try_from(edit.board.as_str()).ok()?,
                    rev: edit.rev,
                    by: edit.by.parse().unwrap_or(EditBy::File),
                    what: edit.what,
                    tokens: edit.tokens,
                    at_ms: edit.at_ms,
                    undo: edit.undo,
                })
            })
            .collect();
        Ok(ArtifactReply::History(rows))
    }

    fn snapshot(&self, board: &BoardId, rev: u64, text: &str) -> Done<()> {
        let dir = self.paths.resolve(UNDO_DIR)?;
        std::fs::create_dir_all(&dir).map_err(|err| internal(err.to_string()))?;
        let file = self
            .paths
            .resolve(&format!("{UNDO_DIR}/{board}-{rev}.html"))?;
        format::write_atomic(&file, text.as_bytes())?;
        let prefix = format!("{board}-");
        let mut kept: Vec<(u64, PathBuf)> = std::fs::read_dir(&dir)
            .map_err(|err| internal(err.to_string()))?
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let rev = name
                    .strip_prefix(&prefix)?
                    .strip_suffix(".html")?
                    .parse::<u64>()
                    .ok()?;
                Some((rev, entry.path()))
            })
            .collect();
        kept.sort_by_key(|(rev, _)| *rev);
        let extra = kept.len().saturating_sub(UNDO_KEEP);
        for (_, path) in kept.into_iter().take(extra) {
            let _ = std::fs::remove_file(path);
        }
        Ok(())
    }

    fn write_board(
        &mut self,
        board: &BoardId,
        old: (&str, u64),
        new_text: &str,
        what: &str,
        tokens: u32,
    ) -> Done<(u64, u64)> {
        let (old_text, old_rev) = old;
        self.snapshot(board, old_rev, old_text)?;
        let file = self.paths.resolve_board(board)?;
        let next = BoardRev {
            rev: old_rev + 1,
            sha256: content_hash(new_text.as_bytes()),
            changed_ms: now_ms(),
        };
        self.cas(board.as_str(), Some(old_rev), &next)?;
        if let Err(err) = format::write_atomic(&file, new_text.as_bytes()) {
            let back = BoardRev {
                rev: old_rev,
                sha256: content_hash(old_text.as_bytes()),
                changed_ms: now_ms(),
            };
            if let Err(Fail::Ipc(undo)) = self.cas(board.as_str(), Some(next.rev), &back) {
                tracing::warn!(board = %board, error = %undo.message, "the board rev was not restored");
            }
            return Err(err.into());
        }
        let edit = self.record(board.as_str(), next.rev, what, tokens, true)?;
        Ok((next.rev, edit))
    }

    fn priced(&self, call: &ArtifactCall, mut patched: Patched) -> Patched {
        if self.by != EditBy::You {
            patched.edit = PRICE_EDIT_ID;
            price(call, &self.canvas, &mut patched);
        }
        patched
    }

    fn change(&mut self, call: &ArtifactCall) -> Done<ArtifactReply> {
        let (board, rev) = match call {
            ArtifactCall::Patch { board, rev, .. }
            | ArtifactCall::InsertBlocks { board, rev, .. } => (board, *rev),
            _ => return Err(internal("change got another call".to_owned())),
        };
        let index = self.index()?;
        self.has_board(&index, board)?;
        let text = self.read_board(board)?;
        let current = self.sync(board.as_str(), &text)?;
        if rev != current.rev {
            return Err(self.stale(board.as_str(), current.rev));
        }
        let on_board = |err: CanvasError| -> Fail {
            match err {
                CanvasError::NotFound { what, valid } => not_found(
                    format!("{what} on board {board} (rev {})", current.rev),
                    valid,
                ),
                other => other.into(),
            }
        };
        let applied = match call {
            ArtifactCall::Patch { edit, .. } => patch::apply(&text, edit).map_err(on_board)?,
            ArtifactCall::InsertBlocks {
                at,
                place,
                blocks,
                texts,
                ..
            } => {
                let fragment = forge_canvas::blocks::render(blocks, texts)?;
                let mut applied = patch::insert(&text, at, *place, &fragment).map_err(on_board)?;
                applied.what = format!(
                    "insert_blocks {} {} {at}",
                    blocks.join(" "),
                    place_word(*place)
                );
                applied
            }
            _ => return Err(internal("change got another call".to_owned())),
        };
        if applied.html == text {
            return Err(invalid(
                "edit",
                "nothing changed; the board already reads like that",
            ));
        }
        let patched = self.priced(
            call,
            Patched {
                board: board.clone(),
                rev: current.rev + 1,
                was: current.rev,
                what: applied.what.clone(),
                new_nodes: applied.new_nodes.clone(),
                tokens: 0,
                edit: 0,
            },
        );
        let (rev, edit) = self.write_board(
            board,
            (&text, current.rev),
            &applied.html,
            &applied.what,
            patched.tokens,
        )?;
        Ok(ArtifactReply::Patched(Patched {
            rev,
            edit,
            ..patched
        }))
    }

    fn board_add(
        &mut self,
        title: &str,
        width: u16,
        after: Option<&BoardId>,
    ) -> Done<ArtifactReply> {
        let mut index = self.index()?;
        let board = format::add_board(&self.paths, &mut index, title, width, after)?;
        self.save_index(&index)?;
        let text = self.read_board(&board)?;
        let rev = self.sync_written(board.as_str(), &text)?;
        self.record(board.as_str(), rev, &format!("add_board {board}"), 0, false)?;
        Ok(ArtifactReply::BoardAdded { board, rev })
    }

    fn sync_written(&mut self, board: &str, text: &str) -> Done<u64> {
        let stored = self
            .store
            .artifact_rev(self.project, self.canvas.as_str(), board)?;
        let next = BoardRev {
            rev: stored.as_ref().map_or(1, |found| found.rev + 1),
            sha256: content_hash(text.as_bytes()),
            changed_ms: now_ms(),
        };
        self.cas(board, stored.map(|found| found.rev), &next)?;
        Ok(next.rev)
    }

    fn board_remove(&mut self, board: &BoardId) -> Done<ArtifactReply> {
        let mut index = self.index()?;
        self.has_board(&index, board)?;
        let current = match self.read_board(board) {
            Ok(text) => self.sync(board.as_str(), &text)?.rev,
            Err(Fail::Refused(_)) => self
                .store
                .artifact_rev(self.project, self.canvas.as_str(), board.as_str())?
                .map_or(0, |found| found.rev),
            Err(err) => return Err(err),
        };
        let at_ms = now_ms();
        format::remove_board_to_trash(&self.paths, &mut index, board, at_ms)?;
        self.save_index(&index)?;
        let next = BoardRev {
            rev: current + 1,
            sha256: content_hash(b""),
            changed_ms: at_ms,
        };
        let expected = (current > 0).then_some(current);
        self.cas(board.as_str(), expected, &next)?;
        let edit = self.record_at(
            board.as_str(),
            next.rev,
            &format!("{REMOVE_BOARD} {board}"),
            0,
            true,
            at_ms,
        )?;
        Ok(ArtifactReply::Removed {
            board: board.clone(),
            edit,
        })
    }

    fn comment_add(
        &mut self,
        board: &BoardId,
        node: Option<&str>,
        text: &str,
    ) -> Done<ArtifactReply> {
        let mut index = self.index()?;
        self.has_board(&index, board)?;
        if let Some(node) = node {
            let html = self.read_board(board)?;
            let doc = scan(&html)?;
            if doc.find(node).is_none() {
                return Err(not_found(
                    format!("node {node} on board {board}"),
                    doc.nearest(node),
                ));
            }
        }
        let id = format::comment_add(&mut index, board, node, text, self.by, now_ms())?;
        self.save_index(&index)?;
        let row = index
            .comments
            .iter()
            .find(|c| c.id == id)
            .map(comment_row)
            .ok_or_else(|| internal("the new comment is missing".to_owned()))?;
        self.events.push(NewEvent {
            topic: Topic::project(self.project),
            kind: ARTIFACT_COMMENT_ADDED.into(),
            payload: json!({
                "canvas": self.canvas,
                "board": board,
                "comment": id,
                "by": self.by.to_string(),
            }),
        });
        Ok(ArtifactReply::Commented(row))
    }

    fn comment_resolve(&mut self, comment: u32, resolved: bool) -> Done<ArtifactReply> {
        let mut index = self.index()?;
        format::comment_resolve(&mut index, comment, resolved)?;
        self.save_index(&index)?;
        let row = index
            .comments
            .iter()
            .find(|c| c.id == comment)
            .map(comment_row)
            .ok_or_else(|| internal("the comment is missing".to_owned()))?;
        Ok(ArtifactReply::Commented(row))
    }

    fn undo(&mut self, call: &ArtifactCall) -> Done<ArtifactReply> {
        let ArtifactCall::Undo { edit, .. } = call else {
            return Err(internal("undo got another call".to_owned()));
        };
        let missing = || not_found(format!("edit {edit} on canvas {}", self.canvas), Vec::new());
        let record = self.store.artifact_edit(*edit)?.ok_or_else(missing)?;
        if record.project != self.project || record.canvas != self.canvas.as_str() {
            return Err(missing());
        }
        if !record.undo {
            return Err(invalid(
                "edit",
                format!(
                    "edit {edit} ({}) has no snapshot to restore; read artifact.history for one that does",
                    record.what
                ),
            ));
        }
        let board = BoardId::try_from(record.board.as_str()).map_err(|_| missing())?;
        let mut index = self.index()?;
        if record.what.starts_with(REMOVE_BOARD) {
            let stored = self
                .store
                .artifact_rev(self.project, self.canvas.as_str(), board.as_str())?
                .map_or(0, |found| found.rev);
            if stored != record.rev || index.boards.iter().any(|b| b.id == board) {
                return Err(self.stale(board.as_str(), stored));
            }
            let text =
                format::restore_board_from_trash(&self.paths, &mut index, &board, record.at_ms)?;
            self.save_index(&index)?;
            let next = BoardRev {
                rev: stored + 1,
                sha256: content_hash(text.as_bytes()),
                changed_ms: now_ms(),
            };
            self.cas(board.as_str(), Some(stored), &next)?;
            let what = format!("undo edit {edit} (restore_board {board})");
            let new_edit = self.record(board.as_str(), next.rev, &what, 0, false)?;
            let patched = self.priced(
                call,
                Patched {
                    board: board.clone(),
                    rev: next.rev,
                    was: stored,
                    what,
                    new_nodes: Vec::new(),
                    tokens: 0,
                    edit: 0,
                },
            );
            return Ok(ArtifactReply::Undone(Patched {
                edit: new_edit,
                ..patched
            }));
        }
        self.has_board(&index, &board)?;
        let text = self.read_board(&board)?;
        let current = self.sync(board.as_str(), &text)?;
        if current.rev != record.rev {
            return Err(self.stale(board.as_str(), current.rev));
        }
        let before = record.rev.saturating_sub(1);
        let snapshot_path = self
            .paths
            .resolve(&format!("{UNDO_DIR}/{board}-{before}.html"))?;
        if !snapshot_path.is_file() {
            return Err(Fail::Refused(ArtifactRefusal::Unavailable {
                reason: format!(
                    "the snapshot for edit {edit} is gone (Forge keeps the last {UNDO_KEEP} per board)"
                ),
            }));
        }
        let restored = format::read_capped(&snapshot_path, BOARD_MAX_BYTES, "the snapshot")?;
        let what = format!("undo edit {edit}");
        let patched = self.priced(
            call,
            Patched {
                board: board.clone(),
                rev: current.rev + 1,
                was: current.rev,
                what: what.clone(),
                new_nodes: Vec::new(),
                tokens: 0,
                edit: 0,
            },
        );
        let (rev, new_edit) = self.write_board(
            &board,
            (&text, current.rev),
            &restored,
            &what,
            patched.tokens,
        )?;
        Ok(ArtifactReply::Undone(Patched {
            rev,
            edit: new_edit,
            ..patched
        }))
    }
}

const REMOVE_BOARD: &str = "remove_board";

fn comment_row(comment: &format::IndexComment) -> CommentRow {
    CommentRow {
        id: comment.id,
        board: comment.board.clone(),
        node: comment.node.clone(),
        text: comment.text.clone(),
        by: comment.by,
        at_ms: comment.at_ms,
        resolved: comment.resolved,
    }
}
