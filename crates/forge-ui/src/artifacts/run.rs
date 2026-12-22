use std::collections::HashSet;

use forge_core::ipc_artifacts::{
    ArtifactKind, BoardId, BoardRow, CanvasId, CanvasRow, CommentRow, EditBy, EditRow,
    ExportFormat, NodeLine, Patched, TreeView,
};
use forge_core::surface::artifacts::{
    ARTIFACT_BLOCKS_INSERT, ARTIFACT_BOARD_ADD, ARTIFACT_BOARD_REMOVE, ARTIFACT_COMMENT_ADD,
    ARTIFACT_COMMENT_RESOLVE, ARTIFACT_COMMENTS, ARTIFACT_CREATE, ARTIFACT_EXPORT,
    ARTIFACT_HANDOFF, ARTIFACT_HISTORY, ARTIFACT_PATCH, ARTIFACT_TREE, ARTIFACT_UNDO, ARTIFACTS,
};
use forge_core::{SessionId, UnixMs, now_ms};

use super::conflict::{BarAction, parse_stale};
use super::host::{self, HostCmd};
use super::{
    ArtifactsState, Do, ExportNote, Intent, PRESENCE_MS, Pending, RELOAD_GAP, TREE_DEPTH, Tab,
    acted, decode_act, node_ids_in, read,
};
use crate::agent::port::refusal_code;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::settings::Cx;
use crate::shell::{Goto, Toast, ToastTone, ToastUndo};
use forge_core::surface::SurfaceErrorCode;

#[derive(serde::Deserialize)]
struct CanvasesData {
    canvases: Vec<CanvasRow>,
}

#[derive(serde::Deserialize)]
struct EditsData {
    edits: Vec<EditRow>,
}

#[derive(serde::Deserialize)]
struct CommentsData {
    comments: Vec<CommentRow>,
}

#[derive(serde::Deserialize)]
struct CreatedData {
    canvas: CanvasId,
    boards: Vec<BoardRow>,
}

impl ArtifactsState {
    pub fn comment_count(&self) -> usize {
        self.comments.iter().filter(|c| !c.resolved).count()
    }

    pub fn visible_layers(&self) -> Vec<usize> {
        let Some(tree) = &self.tree else {
            return Vec::new();
        };
        let mut shown = Vec::new();
        let mut hidden_below: Option<u8> = None;
        for (index, node) in tree.nodes.iter().enumerate() {
            if let Some(depth) = hidden_below {
                if node.depth > depth {
                    continue;
                }
                hidden_below = None;
            }
            shown.push(index);
            if self.collapsed.contains(&node.id) {
                hidden_below = Some(node.depth);
            }
        }
        shown
    }

    pub fn has_loaded_children(&self, index: usize) -> bool {
        let Some(tree) = &self.tree else {
            return false;
        };
        match (tree.nodes.get(index), tree.nodes.get(index + 1)) {
            (Some(node), Some(next)) => next.depth > node.depth,
            _ => false,
        }
    }

    pub fn latest_edit(&self, board: &BoardId) -> Option<&EditRow> {
        self.history.iter().find(|edit| &edit.board == board)
    }

    pub fn latest_agent_edit(&self) -> Option<&EditRow> {
        let board = self.board.as_ref()?;
        self.history
            .iter()
            .find(|edit| &edit.board == board && matches!(edit.by, EditBy::Session(_)))
    }

    pub fn undoable_agent_edit(&self) -> Result<&EditRow, &'static str> {
        let board = self.board.as_ref().ok_or("open a board first")?;
        let agent = self
            .latest_agent_edit()
            .ok_or("no agent has edited this board")?;
        let latest = self.latest_edit(board).map(|edit| edit.edit);
        if latest != Some(agent.edit) {
            return Err("the board changed after that edit");
        }
        if !agent.undo {
            return Err("that edit cannot be undone");
        }
        Ok(agent)
    }

    pub fn agent_nodes(&self, now: UnixMs) -> HashSet<String> {
        let mut nodes = HashSet::new();
        for edit in &self.history {
            if matches!(edit.by, EditBy::Session(_)) && now - edit.at_ms < PRESENCE_MS {
                nodes.extend(node_ids_in(&edit.what));
            }
        }
        nodes
    }

    pub fn agent_session(&self) -> Option<SessionId> {
        self.history.iter().find_map(|edit| match edit.by {
            EditBy::Session(session) => Some(session),
            EditBy::You | EditBy::File | EditBy::Forge => None,
        })
    }

    pub(super) fn send_pins(&mut self) {
        let pins = self
            .comments
            .iter()
            .filter(|comment| !comment.resolved)
            .map(|comment| host::Pin {
                id: comment.id,
                board: comment.board.to_string(),
                fid: comment.node.clone(),
                label: comment.id.to_string(),
                by: super::right::who_of(&comment.by),
                text: comment.text.clone(),
            })
            .collect();
        self.host.push(HostCmd::Pins { pins });
    }

    fn take_canvases(&mut self, rows: Vec<CanvasRow>) {
        let before = self.board_loads();
        self.canvases = rows;
        self.loaded = true;
        self.error = None;
        if self
            .open
            .as_ref()
            .is_some_and(|open| self.canvases.iter().all(|row| &row.id != open))
        {
            self.open = None;
        }
        if self.open.is_none()
            && let Some(first) = self.canvases.first().map(|row| row.id.clone())
        {
            self.open_canvas(first);
        }
        let had_board = self.board.clone();
        self.adopt_board();
        if let Some(board) = self.select_after.take()
            && self.board_row(&board).is_some()
        {
            self.select_board(board);
        }
        if self.board != had_board {
            self.dirty_tree = true;
            self.dirty_history = true;
        }
        self.raise_outdated();
        if self.board_loads() != before {
            self.send_load();
        }
    }

    fn take_tree(&mut self, view: TreeView, asked: &BoardId) {
        let Some(found) = view.boards.into_iter().find(|tree| &tree.board == asked) else {
            return;
        };
        if self.board.as_ref() != Some(asked) {
            return;
        }
        self.set_rev(asked, found.rev);
        self.tree = Some(found);
    }

    fn splice_node(&mut self, view: TreeView, node: &str) {
        let Some(found) = view
            .boards
            .into_iter()
            .find(|tree| Some(&tree.board) == self.board.as_ref())
        else {
            return;
        };
        let Some(tree) = self.tree.as_mut() else {
            return;
        };
        let Some(at) = tree.nodes.iter().position(|line| line.id == node) else {
            return;
        };
        let base = tree.nodes[at].depth;
        let mut incoming: Vec<NodeLine> = found.nodes;
        if incoming.first().is_some_and(|first| first.id == node) {
            incoming.remove(0);
        }
        let offset = base.saturating_add(1);
        let first_depth = incoming.first().map_or(offset, |line| line.depth);
        for line in &mut incoming {
            line.depth = line
                .depth
                .saturating_sub(first_depth)
                .saturating_add(offset);
        }
        let mut end = at + 1;
        while tree.nodes.get(end).is_some_and(|line| line.depth > base) {
            end += 1;
        }
        tree.nodes.splice(at + 1..end, incoming);
    }

    fn patched_applied(&mut self, patched: &Patched) {
        self.set_rev(&patched.board, patched.rev);
        self.drafts.wrote(&patched.board, patched.rev);
        self.host.push(HostCmd::Reload {
            board: patched.board.to_string(),
            rev: patched.rev,
        });
    }

    pub(super) fn apply(&mut self, id: PortCommandId, result: &Result<PortOutcome, String>) {
        let Some(at) = self.pending.iter().position(|(cmd, _)| *cmd == id) else {
            return;
        };
        let (_, kind) = self.pending.remove(at);
        match kind {
            Pending::List => match read::<CanvasesData>(result) {
                Ok(CanvasesData { canvases }) => self.take_canvases(canvases),
                Err(message) => self.error = Some(message),
            },
            Pending::Tree(board) => match read::<TreeView>(result) {
                Ok(view) => self.take_tree(view, &board),
                Err(message) => self.error = Some(message),
            },
            Pending::TreeNode(node) => {
                if let Ok(view) = read::<TreeView>(result) {
                    self.splice_node(view, &node);
                }
            }
            Pending::History => match read::<EditsData>(result) {
                Ok(EditsData { mut edits }) => {
                    edits.sort_by_key(|edit| std::cmp::Reverse(edit.edit));
                    self.history = edits;
                }
                Err(message) => self.error = Some(message),
            },
            Pending::Comments => match read::<CommentsData>(result) {
                Ok(CommentsData { comments }) => {
                    self.comments = comments;
                    self.send_pins();
                }
                Err(message) => self.error = Some(message),
            },
            Pending::Create => match acted(result) {
                Ok(outcome) => {
                    self.dirty_list = true;
                    if let Some(created) = decode_act::<CreatedData>(&outcome) {
                        let id = created.canvas.clone();
                        let title = self
                            .canvases
                            .iter()
                            .find(|have| have.id == id)
                            .map_or_else(|| id.to_string(), |have| have.title.clone());
                        self.canvases.retain(|have| have.id != id);
                        self.canvases.push(CanvasRow {
                            id: id.clone(),
                            title,
                            kind: ArtifactKind::Design,
                            boards: created.boards,
                            open_comments: 0,
                        });
                        self.open_canvas(id);
                    }
                    self.new_design = None;
                }
                Err(message) => {
                    self.notify(ToastTone::Refused, "Could not create the canvas", message);
                }
            },
            Pending::BoardAdd => match acted(result) {
                Ok(outcome) => {
                    self.dirty_list = true;
                    self.adding_board = false;
                    self.select_after = outcome
                        .data
                        .get("board")
                        .and_then(serde_json::Value::as_str)
                        .and_then(|board| BoardId::try_from(board).ok());
                }
                Err(message) => {
                    self.notify(ToastTone::Refused, "Could not add the board", message);
                }
            },
            Pending::BoardRemove => match acted(result) {
                Ok(outcome) => {
                    self.dirty_list = true;
                    self.dirty_history = true;
                    let edit = outcome.data.get("edit").and_then(serde_json::Value::as_u64);
                    let canvas = self.canvas_name();
                    self.notice = Some(Toast {
                        tone: ToastTone::Changed,
                        title: "Board removed".to_owned(),
                        sub: "History keeps it; Undo puts it back.".to_owned(),
                        undo: edit.zip(canvas).map(|(edit, canvas)| ToastUndo {
                            action: ARTIFACT_UNDO.to_owned(),
                            input: serde_json::json!({"canvas": canvas, "edit": edit}),
                        }),
                    });
                }
                Err(message) => {
                    self.notify(ToastTone::Refused, "Could not remove the board", message);
                }
            },
            Pending::Commit(board) => self.commit_settled(&board, result),
            Pending::Delete => match acted(result) {
                Ok(outcome) => {
                    self.dirty_list = true;
                    self.dirty_tree = true;
                    self.dirty_history = true;
                    if let Some(patched) = decode_act::<Patched>(&outcome) {
                        self.patched_applied(&patched);
                        self.notify_patched("Deleted from the board", &patched);
                    }
                }
                Err(message) => {
                    self.dirty_list = true;
                    self.notify(ToastTone::Refused, "Could not delete", message);
                }
            },
            Pending::Undo => match acted(result) {
                Ok(outcome) => {
                    self.dirty_list = true;
                    self.dirty_tree = true;
                    self.dirty_history = true;
                    if let Some(patched) = decode_act::<Patched>(&outcome) {
                        self.patched_applied(&patched);
                    }
                    self.notify(ToastTone::Undone, "Edit undone", outcome.text);
                }
                Err(message) => self.notify(ToastTone::Refused, "Could not undo", message),
            },
            Pending::Write(board) => match acted(result) {
                Ok(outcome) => {
                    if let Some(patched) = decode_act::<Patched>(&outcome) {
                        self.patched_applied(&patched);
                        if let Some(fid) = patched.new_nodes.first() {
                            self.host.push(HostCmd::Edit {
                                board: board.to_string(),
                                fid: fid.clone(),
                                text: None,
                                piece: None,
                            });
                        }
                    }
                }
                Err(message) => {
                    self.notify(ToastTone::Refused, "Could not add text here", message);
                }
            },
            Pending::CommentAdd(typed) => match acted(result) {
                Ok(_) => {
                    self.dirty_comments = true;
                    self.dirty_list = true;
                    if typed.is_none() {
                        self.comment_input.clear();
                    }
                }
                Err(message) => {
                    if let Some(typed) = typed {
                        self.unsent_note = typed;
                        self.comment_input = self.comment_text();
                        self.unsent_note.clear();
                        self.tab = Tab::Comments;
                    }
                    self.notify(ToastTone::Refused, "Could not add the comment", message);
                }
            },
            Pending::CommentResolve => match acted(result) {
                Ok(_) => {
                    self.dirty_comments = true;
                    self.dirty_list = true;
                }
                Err(message) => {
                    self.notify(ToastTone::Refused, "Could not change the comment", message);
                }
            },
            Pending::Export(format) => {
                let result = acted(result).map(|outcome| {
                    outcome
                        .data
                        .get("path")
                        .and_then(serde_json::Value::as_str)
                        .map_or(outcome.text.clone(), str::to_owned)
                });
                self.export_note = Some(ExportNote { format, result });
            }
            Pending::Handoff => match acted(result) {
                Ok(_) => self.notify(
                    ToastTone::Changed,
                    "Card created on the Planner",
                    "The board file is open in the editor.",
                ),
                Err(message) => {
                    self.notify(ToastTone::Refused, "Could not hand the board off", message);
                }
            },
            Pending::AgentCreate(text) => match result {
                Ok(PortOutcome::SessionCreated { session }) => {
                    self.session = Some(session.session.id);
                    self.send_after_create = Some((session.session.id, text));
                }
                Ok(_) => {}
                Err(message) => self.notify(
                    ToastTone::Refused,
                    "Could not start a session",
                    message.clone(),
                ),
            },
            Pending::AgentSend => match acted(result) {
                Ok(_) => self.notify(
                    ToastTone::Changed,
                    "Sent to the session",
                    "The reply appears in Sessions.",
                ),
                Err(message) => self.notify(ToastTone::Refused, "Could not send", message),
            },
        }
    }

    fn commit_saved(&mut self, board: &BoardId, rev: u64) {
        self.set_rev(board, rev);
        if self.drafts.saved(board, rev) {
            self.host.push(HostCmd::Conflict {
                board: board.to_string(),
                on: false,
            });
        }
        match self.drafts.next(board) {
            Some(next) => self.intents.push(Intent::from(next)),
            None => self.host.push(HostCmd::Reload {
                board: board.to_string(),
                rev,
            }),
        }
    }

    fn commit_settled(&mut self, board: &BoardId, result: &Result<PortOutcome, String>) {
        match acted(result) {
            Ok(outcome) => {
                self.dirty_list = true;
                self.dirty_history = true;
                self.dirty_tree = true;
                let rev = match decode_act::<Patched>(&outcome) {
                    Some(patched) => {
                        self.set_rev(board, patched.rev);
                        patched.rev
                    }
                    None => self.rev_of(board),
                };
                self.commit_saved(board, rev);
            }
            Err(message) => {
                self.dirty_list = true;
                let stale = parse_stale(&message);
                if self.drafts.was_saved(board, &stale) {
                    self.commit_saved(board, stale.current.unwrap_or(self.rev_of(board)));
                    return;
                }
                if let Some(text) = self.drafts.refused_behind(board) {
                    self.copy = Some(text);
                    self.notify(
                        ToastTone::Refused,
                        "Could not save the edit before this one",
                        format!("Its text is copied. {message}"),
                    );
                    self.intents
                        .extend(self.drafts.next(board).map(Intent::from));
                    return;
                }
                let code = refusal_code(&message);
                if code == Some(SurfaceErrorCode::Stale) {
                    self.drafts.failed(board);
                    let who = stale.who.unwrap_or_else(|| "someone".to_owned());
                    if self.drafts.raise(board, who, stale.current) {
                        self.host.push(HostCmd::Conflict {
                            board: board.to_string(),
                            on: true,
                        });
                    }
                } else if code == Some(SurfaceErrorCode::NotFound) {
                    if self.drafts.conflict(board).is_none() {
                        self.drafts.raise(board, "someone".to_owned(), None);
                    }
                    self.copy = self.drafts.mark_gone(board);
                    self.host.push(HostCmd::Conflict {
                        board: board.to_string(),
                        on: true,
                    });
                } else {
                    self.drafts.failed(board);
                    self.notify(ToastTone::Refused, "Could not save your edit", message);
                }
            }
        }
    }

    fn issue_read(
        &mut self,
        port: &mut dyn AgentPort,
        cx: &Cx<'_>,
        resource: &str,
        params: serde_json::Value,
        kind: Pending,
    ) {
        let id = port.read(resource, params, cx.person);
        self.pending.push((id, kind));
    }

    fn issue_act(
        &mut self,
        port: &mut dyn AgentPort,
        cx: &Cx<'_>,
        action: &str,
        input: serde_json::Value,
        kind: Pending,
    ) {
        let id = port.act(action, input, cx.person);
        self.pending.push((id, kind));
    }

    fn waiting(&self, kind: &Pending) -> bool {
        self.pending.iter().any(|(_, have)| have == kind)
    }

    fn waiting_tree(&self) -> bool {
        self.pending
            .iter()
            .any(|(_, have)| matches!(have, Pending::Tree(_)))
    }

    pub(super) fn canvas_name(&self) -> Option<String> {
        self.open.as_ref().map(CanvasId::to_string)
    }

    pub(super) fn drive(&mut self, now_f: f64, port: &mut dyn AgentPort, cx: &Cx<'_>) {
        if !self.started {
            self.started = true;
            self.dirty_list = true;
            self.last_load = now_f - RELOAD_GAP;
        }
        self.expire(now_ms());
        for intent in std::mem::take(&mut self.intents) {
            self.run_intent(port, cx, intent);
        }
        if let Some((session, text)) = self.send_after_create.take() {
            self.issue_act(
                port,
                cx,
                "session.send",
                serde_json::json!({"session": session.0, "text": text}),
                Pending::AgentSend,
            );
        }
        if self.dirty_list && now_f - self.last_load >= RELOAD_GAP && !self.waiting(&Pending::List)
        {
            self.dirty_list = false;
            self.last_load = now_f;
            self.issue_read(port, cx, ARTIFACTS, serde_json::json!({}), Pending::List);
        }
        let Some(canvas) = self.canvas_name() else {
            return;
        };
        if self.dirty_tree
            && let Some(board) = self.board.clone()
            && !self.waiting_tree()
        {
            self.dirty_tree = false;
            self.issue_read(
                port,
                cx,
                ARTIFACT_TREE,
                serde_json::json!({"canvas": canvas, "board": board.as_str(), "depth": TREE_DEPTH}),
                Pending::Tree(board),
            );
        }
        if self.dirty_history && !self.waiting(&Pending::History) {
            self.dirty_history = false;
            self.issue_read(
                port,
                cx,
                ARTIFACT_HISTORY,
                serde_json::json!({"canvas": canvas}),
                Pending::History,
            );
        }
        if self.dirty_comments && !self.waiting(&Pending::Comments) {
            self.dirty_comments = false;
            self.issue_read(
                port,
                cx,
                ARTIFACT_COMMENTS,
                serde_json::json!({"canvas": canvas, "resolved": true}),
                Pending::Comments,
            );
        }
    }

    fn run_intent(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>, intent: Intent) {
        let Some(canvas) = self.canvas_name() else {
            return;
        };
        match intent {
            Intent::Commit {
                board,
                fid,
                piece,
                text,
                rev,
            } => {
                let mut input = serde_json::json!({"canvas": canvas, "board": board.as_str(), "rev": rev, "node": fid, "text": text});
                if let Some(piece) = piece {
                    input["run"] = serde_json::Value::from(piece.run);
                    if let Some(was) = piece.was {
                        input["old"] = serde_json::Value::from(was);
                    }
                }
                self.issue_act(port, cx, ARTIFACT_PATCH, input, Pending::Commit(board));
            }
            Intent::Comment { board, fid, text } => {
                self.add_comment(port, cx, &board, fid, &text, Some(text.clone()));
            }
            Intent::Resolve(comment) => self.issue_act(
                port,
                cx,
                ARTIFACT_COMMENT_RESOLVE,
                serde_json::json!({"canvas": canvas, "comment": comment, "resolved": true}),
                Pending::CommentResolve,
            ),
            Intent::Write {
                board,
                at,
                rev,
                kind,
            } => self.issue_act(
                port,
                cx,
                ARTIFACT_BLOCKS_INSERT,
                serde_json::json!({"canvas": canvas, "board": board.as_str(), "rev": rev, "at": at.as_deref().unwrap_or("board"), "blocks": [kind], "texts": ["Write here"]}),
                Pending::Write(board),
            ),
            Intent::Delete { board, fids, rev } => {
                self.issue_act(
                    port,
                    cx,
                    ARTIFACT_PATCH,
                    serde_json::json!({"canvas": canvas, "board": board.as_str(), "rev": rev, "remove": fids}),
                    Pending::Delete,
                );
            }
            Intent::UndoLatest => {
                let latest = self
                    .board
                    .as_ref()
                    .and_then(|board| self.latest_edit(board))
                    .filter(|edit| edit.undo)
                    .map(|edit| edit.edit);
                if let Some(edit) = latest {
                    self.issue_act(
                        port,
                        cx,
                        ARTIFACT_UNDO,
                        serde_json::json!({"canvas": canvas, "edit": edit}),
                        Pending::Undo,
                    );
                }
            }
        }
    }

    pub(super) fn run(&mut self, port: &mut dyn AgentPort, cx: &mut Cx<'_>, action: Do) {
        let canvas = self.canvas_name();
        match action {
            Do::Open(id) => self.open_canvas(id),
            Do::Board(board) => self.select_board(board),
            Do::Node(fid) => {
                if let Some(board) = self.board.clone() {
                    self.pick_node(&board, &fid);
                }
            }
            Do::Toggle(fid) => self.toggle_layer(port, cx, &fid),
            Do::NewDesignOpen => {
                self.new_design = Some(String::new());
                self.focus_title = true;
            }
            Do::NewDesignCancel => self.new_design = None,
            Do::NewDesignCreate => {
                let title = self.new_design.clone().unwrap_or_default();
                if !title.trim().is_empty() && !self.waiting(&Pending::Create) {
                    self.issue_act(
                        port,
                        cx,
                        ARTIFACT_CREATE,
                        serde_json::json!({"title": title.trim(), "kind": "design"}),
                        Pending::Create,
                    );
                }
            }
            Do::AddBoardToggle => self.adding_board = !self.adding_board,
            Do::AddBoard(width) => {
                let Some(canvas) = canvas else { return };
                let name = self
                    .canvas()
                    .map(|row| row.title.clone())
                    .unwrap_or_default();
                let kind = if width <= 480 { "phone" } else { "desktop" };
                self.issue_act(
                    port,
                    cx,
                    ARTIFACT_BOARD_ADD,
                    serde_json::json!({"canvas": canvas, "title": format!("{name} \u{2014} {kind}"), "width": width}),
                    Pending::BoardAdd,
                );
            }
            Do::RemoveBoard(board) => {
                let Some(canvas) = canvas else { return };
                self.issue_act(
                    port,
                    cx,
                    ARTIFACT_BOARD_REMOVE,
                    serde_json::json!({"canvas": canvas, "board": board.as_str()}),
                    Pending::BoardRemove,
                );
            }
            Do::Tab(tab) => self.tab = tab,
            Do::Filter(filter) => self.filter = filter,
            Do::Undo(edit) => {
                let Some(canvas) = canvas else { return };
                self.issue_act(
                    port,
                    cx,
                    ARTIFACT_UNDO,
                    serde_json::json!({"canvas": canvas, "edit": edit}),
                    Pending::Undo,
                );
            }
            Do::Session(session) => *cx.goto = Some(Goto::Session(session)),
            Do::Export(format) => self.export(port, cx, format),
            Do::Handoff => {
                let (Some(canvas), Some(board)) = (canvas, self.board.clone()) else {
                    return;
                };
                self.issue_act(
                    port,
                    cx,
                    ARTIFACT_HANDOFF,
                    serde_json::json!({"canvas": canvas, "board": board.as_str(), "start": false}),
                    Pending::Handoff,
                );
            }
            Do::CommentSend => self.send_comment(port, cx),
            Do::Resolve(comment, resolved) => {
                let Some(canvas) = canvas else { return };
                self.issue_act(
                    port,
                    cx,
                    ARTIFACT_COMMENT_RESOLVE,
                    serde_json::json!({"canvas": canvas, "comment": comment, "resolved": resolved}),
                    Pending::CommentResolve,
                );
            }
            Do::AgentSend => self.send_to_agent(port, cx),
            Do::Bar(bar) => self.bar_action(port, cx, bar),
            Do::ShowFolder(path) => {
                self.folder = Some(
                    std::path::Path::new(&path)
                        .parent()
                        .map_or(path.clone(), |parent| parent.display().to_string()),
                );
            }
            Do::Retry => {
                self.error = None;
                self.dirty_list = true;
                self.dirty_tree = true;
                self.dirty_history = true;
                self.dirty_comments = true;
            }
        }
    }

    fn export(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>, format: ExportFormat) {
        let (Some(canvas), Some(board)) = (self.canvas_name(), self.board.clone()) else {
            return;
        };
        self.export_note = None;
        let name = match format {
            ExportFormat::Html => "html",
            ExportFormat::Png => "png",
            ExportFormat::Pdf => "pdf",
        };
        self.issue_act(
            port,
            cx,
            ARTIFACT_EXPORT,
            serde_json::json!({"canvas": canvas, "board": board.as_str(), "format": name}),
            Pending::Export(format),
        );
    }

    fn send_comment(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>) {
        let Some(board) = self.board.clone() else {
            return;
        };
        let text = self.comment_input.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let node = self
            .selected
            .as_ref()
            .filter(|(have, _)| have == &board)
            .map(|(_, fid)| fid.clone());
        self.add_comment(port, cx, &board, node, &text, None);
    }

    fn add_comment(
        &mut self,
        port: &mut dyn AgentPort,
        cx: &Cx<'_>,
        board: &BoardId,
        node: Option<String>,
        text: &str,
        typed: Option<String>,
    ) {
        let Some(canvas) = self.canvas_name() else {
            return;
        };
        let mut input =
            serde_json::json!({"canvas": canvas, "board": board.as_str(), "text": text});
        if let Some(node) = node {
            input["node"] = serde_json::Value::from(node);
        }
        self.issue_act(
            port,
            cx,
            ARTIFACT_COMMENT_ADD,
            input,
            Pending::CommentAdd(typed),
        );
    }

    fn toggle_layer(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>, fid: &str) {
        if !self.collapsed.remove(fid) {
            self.collapsed.insert(fid.to_owned());
            return;
        }
        let loaded = self
            .tree
            .as_ref()
            .and_then(|tree| tree.nodes.iter().position(|line| line.id == fid))
            .is_some_and(|index| self.has_loaded_children(index));
        let (Some(canvas), Some(board)) = (self.canvas_name(), self.board.clone()) else {
            return;
        };
        if !loaded {
            self.issue_read(
                port,
                cx,
                ARTIFACT_TREE,
                serde_json::json!({"canvas": canvas, "board": board.as_str(), "node": fid, "depth": TREE_DEPTH}),
                Pending::TreeNode(fid.to_owned()),
            );
        }
    }

    fn bar_action(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>, bar: BarAction) {
        match bar {
            BarAction::UseTheirs(board) => {
                let rev = self.rev_of(&board);
                self.drafts.settled(&board);
                self.host.push(HostCmd::Conflict {
                    board: board.to_string(),
                    on: false,
                });
                self.host.push(HostCmd::Reload {
                    board: board.to_string(),
                    rev,
                });
                self.dirty_list = true;
                self.dirty_tree = true;
            }
            BarAction::KeepMine(board) => {
                let known = self.rev_of(&board);
                if let Some(resend) = self.drafts.keep_mine(&board, known) {
                    self.run_intent(port, cx, Intent::from(resend));
                }
            }
        }
    }

    fn send_to_agent(&mut self, port: &mut dyn AgentPort, cx: &Cx<'_>) {
        let text = self.agent_input.trim().to_owned();
        let (Some(canvas), Some(board)) = (self.canvas_name(), self.board.clone()) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let selected = self
            .selected
            .as_ref()
            .filter(|(have, _)| have == &board)
            .map(|(_, fid)| fid.clone())
            .unwrap_or_default();
        let message =
            format!("canvas {canvas} \u{b7} board {board} \u{b7} selected {selected}\n{text}");
        self.agent_input.clear();
        match (self.session, cx.project) {
            (Some(session), _) => self.issue_act(
                port,
                cx,
                "session.send",
                serde_json::json!({"session": session.0, "text": message}),
                Pending::AgentSend,
            ),
            (None, Some(project)) => {
                let id = port.create_session(project);
                self.pending.push((id, Pending::AgentCreate(message)));
            }
            (None, None) => self.notify(
                ToastTone::Refused,
                "Could not send",
                "open a project first".to_owned(),
            ),
        }
    }
}
