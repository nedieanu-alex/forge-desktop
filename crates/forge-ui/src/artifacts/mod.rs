use std::collections::{HashMap, HashSet};
use std::time::Duration;

use egui::{Align, Layout, Rect, Sense, Ui, UiBuilder, pos2, vec2};
use forge_core::ipc_artifacts::{
    BoardId, BoardRow, BoardTree, CanvasId, CanvasRow, CommentRow, EditBy, EditRow, ExportFormat,
    Patched,
};
use forge_core::surface::ActOutcome;
use forge_core::surface::artifacts::{
    ARTIFACT_CHANGED, ARTIFACT_COMMENT_ADDED, ARTIFACT_CREATE, ARTIFACT_EXPORT_FINISHED,
    ARTIFACT_UNDO,
};
use forge_core::{Event, SessionId, UnixMs, now_ms};

use crate::agent::port::{PortConnection, decode_view};
use crate::agent::{AgentPort, PortCommandId, PortEvent, PortOutcome};
use crate::drive::mark::VIEW_ONLY_CLASS;
use crate::kit::{Block, gap};
use crate::settings::Cx;
use crate::settings::kit::Btn;
use crate::shell::{Toast, ToastTone, ToastUndo};
use crate::theme::{Theme, font_regular, font_semibold};
use crate::workspace::{ParkedArtifacts, TextPiece};

pub mod conflict;
pub mod host;
pub mod left;
pub mod right;
mod run;
mod step;

use conflict::{BarAction, Drafts, who_label};
use host::{BoardLoad, HostCmd, HostMsg};

pub const RELOAD_GAP: f64 = 0.25;
pub const LIVE_MS: UnixMs = 30_000;
pub const PRESENCE_MS: UnixMs = 10_000;
pub const STEP_MS: UnixMs = 120_000;
const TOOL_STARTED: &str = "engine.tool_call_started";
const TOOL_ENDED: &str = "engine.tool_call_ended";
pub const TREE_DEPTH: u8 = 3;
pub const HISTORY_LIMIT: u16 = 50;
pub const STYLESHEET: &str = "canvas.css";
pub const LATER: &str = "later";
pub const VIEW_NOTE: &str = "canvas content is drawn by the web view; read it with artifact.tree";
pub const EMPTY_TITLE: &str = "No canvases yet";
pub const EMPTY_BODY: &str =
    "A canvas is a folder of design boards that you and your agents edit together.";
pub const NEW_DESIGN: &str = "New Design";
pub const SHARE_OFF: &str = "Forge does not share; use Export";
pub const VIEW_COVERED: &str = "Canvas view hidden while a menu is open";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    History,
    Agent,
    Comments,
    Export,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Agents,
    You,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Pending {
    List,
    Tree(BoardId),
    TreeNode(String),
    History,
    Comments,
    Create,
    BoardAdd,
    BoardRemove,
    Commit(BoardId),
    Delete,
    Undo,
    CommentAdd(Option<String>),
    Write(BoardId),
    CommentResolve,
    Export(ExportFormat),
    Handoff,
    AgentCreate(String),
    AgentSend,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Intent {
    Commit {
        board: BoardId,
        fid: String,
        piece: Option<TextPiece>,
        text: String,
        rev: u64,
    },
    Comment {
        board: BoardId,
        fid: Option<String>,
        text: String,
    },
    Resolve(u32),
    Write {
        board: BoardId,
        at: Option<String>,
        rev: u64,
        kind: &'static str,
    },
    Delete {
        board: BoardId,
        fids: Vec<String>,
        rev: u64,
    },
    UndoLatest,
}

impl From<conflict::Resend> for Intent {
    fn from(resend: conflict::Resend) -> Self {
        Intent::Commit {
            board: resend.board,
            fid: resend.fid,
            piece: resend.piece,
            text: resend.text,
            rev: resend.rev,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportNote {
    pub format: ExportFormat,
    pub result: Result<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeView {
    pub rect: Rect,
}

#[derive(Default)]
pub struct ArtifactsState {
    pub canvases: Vec<CanvasRow>,
    pub loaded: bool,
    pub open: Option<CanvasId>,
    pub board: Option<BoardId>,
    pub selected: Option<(BoardId, String)>,
    pub tab: Tab,
    pub filter: Filter,
    pub tree: Option<BoardTree>,
    pub collapsed: HashSet<String>,
    pub history: Vec<EditRow>,
    pub comments: Vec<CommentRow>,
    pub drafts: Drafts,
    pub playing: bool,
    pub new_design: Option<String>,
    pub focus_title: bool,
    pub adding_board: bool,
    pub agent_input: String,
    pub comment_input: String,
    unsent_note: String,
    pub export_note: Option<ExportNote>,
    pub session: Option<SessionId>,
    pub view: Option<NativeView>,
    pub native_covered: bool,
    pub native_problem: Option<String>,
    pub error: Option<String>,
    pub zoom: u16,
    host: Vec<HostCmd>,
    started: bool,
    select_after: Option<BoardId>,
    send_after_create: Option<(SessionId, String)>,
    folder: Option<String>,
    intents: Vec<Intent>,
    pending: Vec<(PortCommandId, Pending)>,
    dirty_list: bool,
    dirty_tree: bool,
    dirty_history: bool,
    dirty_comments: bool,
    last_load: f64,
    presence: HashMap<BoardId, (SessionId, UnixMs)>,
    marks: Vec<(BoardId, String, UnixMs)>,
    live_until: UnixMs,
    step: Option<(String, BoardId)>,
    view_ready: bool,
    pending_edits: Vec<(BoardId, String, Option<TextPiece>, String)>,
    notice: Option<Toast>,
    copy: Option<String>,
}

pub fn presence_label(session: SessionId, step: Option<&str>) -> String {
    match step {
        Some(step) => format!("agent editing \u{b7} session #{} \u{b7} {step}", session.0),
        None => format!("agent editing \u{b7} session #{}", session.0),
    }
}

pub fn tokens_label(tokens: u32) -> String {
    match tokens {
        0 => "no tokens".to_owned(),
        1..=999 => format!("{tokens} tokens"),
        _ => format!("{:.1}k tokens", f64::from(tokens) / 1000.0),
    }
}

pub fn ago_label(at_ms: UnixMs, now: UnixMs) -> String {
    let seconds = (now - at_ms).max(0) / 1000;
    match seconds {
        0..=4 => "now".to_owned(),
        5..=59 => format!("{seconds} s ago"),
        60..=3599 => format!("{} min ago", seconds / 60),
        3600..=86_399 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86_400),
    }
}

pub fn edit_words(what: &str) -> String {
    let words: Vec<String> = what
        .split(" + ")
        .map(|step| {
            let (step, times) = step.rsplit_once(" \u{d7}").unwrap_or((step, ""));
            let (verb, rest) = step.split_once(' ').unwrap_or((step, ""));
            let words = match (verb, rest) {
                ("set_text", _) => "changed the text".to_owned(),
                ("update_styles", _) => "changed the look".to_owned(),
                ("set_attr", _) => "changed a setting".to_owned(),
                ("remove_nodes", ids) => match node_ids_in(ids).len() {
                    0 | 1 => "removed an element".to_owned(),
                    count => format!("removed {count} elements"),
                },
                ("move_nodes", _) => "moved elements".to_owned(),
                ("insert_blocks", rest) => {
                    match rest.split([' ', ':']).next().unwrap_or_default() {
                        "" => "added a block".to_owned(),
                        kind => format!("added {}", kind.replace('-', " ")),
                    }
                }
                ("add_board", board) => format!("added the page {board}"),
                ("file", "edit") => "changed the file outside Forge".to_owned(),
                ("undo", _) => "undid an edit".to_owned(),
                _ => step.to_owned(),
            };
            match times {
                "" => words,
                times => format!("{words} \u{d7}{times}"),
            }
        })
        .collect();
    words.join(", ")
}

pub fn node_ids_in(what: &str) -> Vec<String> {
    what.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '.'))
        .filter(|word| {
            word.len() > 1
                && (word.starts_with('n') || word.starts_with('p'))
                && word[1..].chars().all(|ch| ch.is_ascii_digit() || ch == '.')
        })
        .map(str::to_owned)
        .collect()
}

fn decode_act<T: serde::de::DeserializeOwned>(outcome: &ActOutcome) -> Option<T> {
    serde_json::from_value::<T>(outcome.data.clone())
        .ok()
        .or_else(|| serde_json::from_str::<T>(&outcome.text).ok())
}

impl ArtifactsState {
    pub fn on_port_event(&mut self, event: &PortEvent) {
        match event {
            PortEvent::Command { id, result, .. } => self.apply(*id, result),
            PortEvent::Daemon(daemon) => self.on_event(daemon),
            PortEvent::Connection(PortConnection::Connected { .. }) => self.reconnected(),
            PortEvent::Connection(_)
            | PortEvent::TerminalData { .. }
            | PortEvent::TerminalDropped { .. } => {}
        }
    }

    pub fn reconnected(&mut self) {
        self.pending.clear();
        self.dirty_list = true;
        self.dirty_tree = true;
        self.dirty_history = true;
        self.dirty_comments = true;
        for resend in self.drafts.send_again() {
            let waits = |intent: &Intent| matches!(intent, Intent::Commit { board, .. } if *board == resend.board);
            if !self.intents.iter().any(waits) {
                self.intents.push(Intent::from(resend));
            }
        }
    }

    pub fn state_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (&self.open, &self.board, &self.selected, self.tab as u8).hash(&mut hasher);
        (&self.agent_input, &self.comment_input, &self.new_design).hash(&mut hasher);
        self.unsent_note.hash(&mut hasher);
        self.drafts.conflicts().len().hash(&mut hasher);
        self.drafts.fingerprint().hash(&mut hasher);
        hasher.finish()
    }

    pub fn project_state(&self) -> ParkedArtifacts {
        let (drafts, conflicts) = self.drafts.park();
        ParkedArtifacts {
            open: self.open.as_ref().map(ToString::to_string),
            board: self.board.as_ref().map(ToString::to_string),
            selected: self
                .selected
                .as_ref()
                .map(|(board, fid)| (board.to_string(), fid.clone())),
            tab: self.tab as u8,
            filter: self.filter as u8,
            collapsed: self.collapsed.iter().cloned().collect(),
            zoom: self.zoom,
            agent_input: self.agent_input.clone(),
            comment_input: self.comment_text(),
            new_design: self.new_design.clone(),
            adding_board: self.adding_board,
            drafts,
            conflicts,
        }
    }

    fn comment_text(&self) -> String {
        [&self.comment_input, &self.unsent_note]
            .into_iter()
            .map(|text| text.trim_end())
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn park_project(&mut self) -> ParkedArtifacts {
        let parked = self.project_state();
        *self = ArtifactsState {
            view: self.view,
            native_covered: self.native_covered,
            native_problem: self.native_problem.take(),
            notice: self.notice.take(),
            copy: self.copy.take(),
            ..ArtifactsState::default()
        };
        parked
    }

    pub fn restore_project(&mut self, parked: &ParkedArtifacts) {
        self.open = parked
            .open
            .as_deref()
            .and_then(|id| CanvasId::try_from(id).ok());
        self.board = parked
            .board
            .as_deref()
            .and_then(|id| BoardId::try_from(id).ok());
        self.selected = parked
            .selected
            .as_ref()
            .and_then(|(board, fid)| Some((BoardId::try_from(board.as_str()).ok()?, fid.clone())));
        self.tab = match parked.tab {
            1 => Tab::Agent,
            2 => Tab::Comments,
            3 => Tab::Export,
            _ => Tab::History,
        };
        self.filter = match parked.filter {
            1 => Filter::Agents,
            2 => Filter::You,
            _ => Filter::All,
        };
        self.collapsed = parked.collapsed.iter().cloned().collect();
        self.zoom = parked.zoom;
        self.agent_input.clone_from(&parked.agent_input);
        self.comment_input.clone_from(&parked.comment_input);
        self.new_design.clone_from(&parked.new_design);
        self.adding_board = parked.adding_board;
        self.drafts.restore(&parked.drafts, &parked.conflicts);
        self.pending_edits = self.drafts.typed_drafts();
        if self.open.is_some() {
            self.dirty_tree = true;
            self.dirty_history = true;
            self.dirty_comments = true;
        }
    }

    pub fn open_canvas(&mut self, id: CanvasId) {
        if self.open.as_ref() == Some(&id) {
            return;
        }
        self.comment_input = self.comment_text();
        self.unsent_note.clear();
        if let Some(text) = self.drafts.unsent() {
            self.copy = Some(text);
            self.notify(
                ToastTone::Refused,
                "Could not save your last edit",
                "Its text is copied.".to_owned(),
            );
        }
        self.open = Some(id);
        self.board = None;
        self.selected = None;
        self.tree = None;
        self.history.clear();
        self.comments.clear();
        self.drafts = Drafts::default();
        self.export_note = None;
        self.dirty_tree = true;
        self.dirty_history = true;
        self.dirty_comments = true;
        self.adopt_board();
        self.send_load();
    }

    pub fn canvas(&self) -> Option<&CanvasRow> {
        let open = self.open.as_ref()?;
        self.canvases.iter().find(|row| &row.id == open)
    }

    pub fn boards(&self) -> &[BoardRow] {
        self.canvas().map_or(&[], |row| row.boards.as_slice())
    }

    pub fn board_row(&self, board: &BoardId) -> Option<&BoardRow> {
        self.boards().iter().find(|row| &row.id == board)
    }

    pub fn board_title(&self, board: &BoardId) -> String {
        self.board_row(board)
            .map_or_else(|| board.to_string(), |row| row.title.clone())
    }

    pub fn rev_of(&self, board: &BoardId) -> u64 {
        self.board_row(board).map_or(0, |row| row.rev)
    }

    pub fn select_board(&mut self, board: BoardId) {
        if self.board.as_ref() == Some(&board) {
            return;
        }
        self.board = Some(board);
        self.selected = None;
        self.tree = None;
        self.dirty_tree = true;
        self.dirty_history = true;
    }

    pub fn select_node(&mut self, board: &BoardId, fid: &str) {
        self.selected = Some((board.clone(), fid.to_owned()));
    }

    pub fn pick_node(&mut self, board: &BoardId, fid: &str) {
        self.select_node(board, fid);
        self.host.push(HostCmd::Select {
            board: board.to_string(),
            fid: fid.to_owned(),
        });
    }

    fn adopt_board(&mut self) {
        let first = self.boards().first().map(|row| row.id.clone());
        let keep = self
            .board
            .as_ref()
            .filter(|board| self.board_row(board).is_some())
            .cloned();
        self.board = keep.or(first);
    }

    fn board_loads(&self) -> Vec<BoardLoad> {
        self.boards()
            .iter()
            .map(|row| BoardLoad {
                id: row.id.to_string(),
                title: row.title.clone(),
                width: row.width,
                rev: row.rev,
            })
            .collect()
    }

    fn send_load(&mut self) {
        if self.open.is_some() {
            let boards = self.board_loads();
            self.host.push(HostCmd::Load { boards });
            for (board, fid, piece, text) in std::mem::take(&mut self.pending_edits) {
                self.host.push(HostCmd::Edit {
                    board: board.to_string(),
                    fid,
                    text: Some(text),
                    piece,
                });
            }
        }
    }

    pub fn take_host_cmds(&mut self) -> Vec<HostCmd> {
        std::mem::take(&mut self.host)
    }

    pub fn set_native(&mut self, covered: bool, problem: Option<String>) {
        self.native_covered = covered;
        self.native_problem = problem;
    }

    pub fn toggle_play(&mut self) {
        self.playing = !self.playing;
        self.host.push(HostCmd::Play { on: self.playing });
    }

    pub fn live(&self, now: UnixMs) -> bool {
        self.live_until > now
    }

    pub fn presence(&self, board: &BoardId, now: UnixMs) -> Option<SessionId> {
        self.presence
            .get(board)
            .filter(|(_, until)| *until > now)
            .map(|(session, _)| *session)
    }

    pub fn agent_marked(&self, fid: &str, now: UnixMs) -> bool {
        self.marks.iter().any(|(board, mark, until)| {
            *until > now && mark == fid && Some(board) == self.board.as_ref()
        })
    }

    fn expire(&mut self, now: UnixMs) {
        let gone: Vec<BoardId> = self
            .presence
            .iter()
            .filter(|(_, (_, until))| *until <= now)
            .map(|(board, _)| board.clone())
            .collect();
        for board in gone {
            self.presence.remove(&board);
            self.host.push(HostCmd::Presence {
                board: board.to_string(),
                label: None,
            });
        }
        let mut expired = Vec::new();
        self.marks.retain(|(board, fid, until)| {
            if *until <= now {
                expired.push((board.to_string(), fid.clone()));
                false
            } else {
                true
            }
        });
        for (board, fid) in expired {
            self.host.push(HostCmd::Mark {
                board,
                fid,
                label: String::new(),
            });
        }
    }

    pub fn take_copy(&mut self) -> Option<String> {
        self.copy.take()
    }

    fn notify(&mut self, tone: ToastTone, title: &str, sub: impl Into<String>) {
        self.notice = Some(Toast {
            tone,
            title: title.to_owned(),
            sub: sub.into(),
            undo: None,
        });
    }

    fn notify_patched(&mut self, title: &str, patched: &Patched) {
        let canvas = self.open.as_ref().map(ToString::to_string);
        self.notice = Some(Toast {
            tone: ToastTone::Changed,
            title: title.to_owned(),
            sub: edit_words(&patched.what),
            undo: canvas.map(|canvas| ToastUndo {
                action: ARTIFACT_UNDO.to_owned(),
                input: serde_json::json!({"canvas": canvas, "edit": patched.edit}),
            }),
        });
    }

    fn set_rev(&mut self, board: &BoardId, rev: u64) {
        let Some(open) = self.open.clone() else {
            return;
        };
        if let Some(row) = self
            .canvases
            .iter_mut()
            .find(|row| row.id == open)
            .and_then(|row| row.boards.iter_mut().find(|row| &row.id == board))
        {
            row.rev = rev;
        }
    }

    fn on_event(&mut self, event: &Event) {
        let now = now_ms();
        let payload = &event.payload;
        let text = |name: &str| payload.get(name).and_then(serde_json::Value::as_str);
        match event.kind.as_str() {
            ARTIFACT_CHANGED => {
                self.dirty_list = true;
                if text("canvas") != self.open.as_ref().map(CanvasId::as_str) {
                    return;
                }
                let Some(board) = text("board").and_then(|board| BoardId::try_from(board).ok())
                else {
                    return;
                };
                let rev = payload
                    .get("rev")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                let by = text("by")
                    .and_then(|by| by.parse::<EditBy>().ok())
                    .unwrap_or(EditBy::Forge);
                self.on_changed(board, rev, by, text("what").unwrap_or_default(), now);
            }
            TOOL_STARTED => self.step_started(event, now),
            TOOL_ENDED => self.step_ended(event, now),
            ARTIFACT_COMMENT_ADDED => {
                if text("canvas") == self.open.as_ref().map(CanvasId::as_str) {
                    self.dirty_comments = true;
                    self.dirty_list = true;
                }
            }
            ARTIFACT_EXPORT_FINISHED => {
                if let Some(path) = text("path") {
                    let format = match text("format") {
                        Some("png") => ExportFormat::Png,
                        Some("pdf") => ExportFormat::Pdf,
                        _ => ExportFormat::Html,
                    };
                    self.export_note = Some(ExportNote {
                        format,
                        result: Ok(path.to_owned()),
                    });
                }
            }
            _ => {}
        }
    }

    fn step_started(&mut self, event: &Event, now: UnixMs) {
        let Some(session) = event
            .topic
            .as_str()
            .strip_prefix("session:")
            .and_then(|rest| rest.parse::<i64>().ok())
            .map(SessionId)
        else {
            return;
        };
        let (Some(canvas), Some(id)) = (
            self.open.as_ref().map(ToString::to_string),
            event
                .payload
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
        ) else {
            return;
        };
        let name = event
            .payload
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let summary = event
            .payload
            .get("input_summary")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let Some(step) = step::step_of(name, summary, &canvas) else {
            return;
        };
        let Some(board) = step
            .board
            .and_then(|board| BoardId::try_from(board.as_str()).ok())
            .filter(|board| self.board_row(board).is_some())
            .or_else(|| self.board.clone())
        else {
            return;
        };
        self.presence
            .insert(board.clone(), (session, now + STEP_MS));
        self.live_until = now + LIVE_MS;
        self.step = Some((id, board.clone()));
        self.host.push(HostCmd::Presence {
            board: board.to_string(),
            label: Some(presence_label(session, Some(&step.label))),
        });
    }

    fn step_ended(&mut self, event: &Event, now: UnixMs) {
        let id = event.payload.get("id").and_then(serde_json::Value::as_str);
        let Some((_, board)) = self.step.take_if(|(have, _)| Some(have.as_str()) == id) else {
            return;
        };
        let Some((session, until)) = self.presence.get_mut(&board) else {
            return;
        };
        *until = now + PRESENCE_MS;
        let session = *session;
        self.host.push(HostCmd::Presence {
            board: board.to_string(),
            label: Some(presence_label(session, None)),
        });
    }

    fn on_changed(&mut self, board: BoardId, rev: u64, by: EditBy, what: &str, now: UnixMs) {
        self.set_rev(&board, rev);
        self.dirty_history = true;
        if self.board.as_ref() == Some(&board) {
            self.dirty_tree = true;
        }
        if let EditBy::Session(session) = by {
            self.presence
                .insert(board.clone(), (session, now + PRESENCE_MS));
            self.live_until = now + LIVE_MS;
            self.host.push(HostCmd::Presence {
                board: board.to_string(),
                label: Some(presence_label(session, None)),
            });
            for fid in node_ids_in(what) {
                self.host.push(HostCmd::Mark {
                    board: board.to_string(),
                    fid: fid.clone(),
                    label: "Agent \u{b7} editing text".to_owned(),
                });
                self.marks.push((board.clone(), fid, now + PRESENCE_MS));
            }
        }
        if self.drafts.changed(&board, &by, rev) {
            self.host.push(HostCmd::Conflict {
                board: board.to_string(),
                on: true,
            });
        } else {
            self.host.push(HostCmd::Reload {
                board: board.to_string(),
                rev,
            });
        }
    }

    fn restyle_boards(&mut self) {
        let rows: Vec<(BoardId, u64)> = self
            .boards()
            .iter()
            .map(|row| (row.id.clone(), row.rev))
            .collect();
        for (board, rev) in rows {
            if !self.drafts.has_draft(&board) {
                self.host.push(HostCmd::Reload {
                    board: board.to_string(),
                    rev,
                });
            }
        }
    }

    pub fn file_changed(&mut self, boards: &[String]) {
        for name in boards {
            let Ok(board) = BoardId::try_from(name.as_str()) else {
                self.dirty_list = true;
                if name == STYLESHEET {
                    self.restyle_boards();
                }
                continue;
            };
            let rev = self.rev_of(&board);
            self.dirty_list = true;
            self.dirty_tree = true;
            if !self.drafts.has_draft(&board) {
                self.host.push(HostCmd::Reload {
                    board: board.to_string(),
                    rev,
                });
            }
        }
    }

    fn raise_outdated(&mut self) {
        let newer: Vec<(BoardId, u64)> = self
            .boards()
            .iter()
            .filter(|row| self.drafts.outdated(&row.id, row.rev))
            .map(|row| (row.id.clone(), row.rev))
            .collect();
        for (board, rev) in newer {
            if self
                .drafts
                .raise(&board, who_label(&EditBy::File), Some(rev))
            {
                self.host.push(HostCmd::Conflict {
                    board: board.to_string(),
                    on: true,
                });
            }
        }
    }

    pub fn host_msg(&mut self, msg: HostMsg, theme: &Theme) {
        match msg {
            HostMsg::Ready => {
                self.view_ready = true;
                self.host.push(HostCmd::Theme {
                    vars: host::theme_vars(theme),
                });
                self.send_load();
                self.send_pins();
                for conflict in self.drafts.conflicts() {
                    self.host.push(HostCmd::Conflict {
                        board: conflict.board.to_string(),
                        on: true,
                    });
                }
            }
            HostMsg::Select { board, fid } => {
                self.select_board(board.clone());
                self.select_node(&board, &fid);
            }
            HostMsg::Draft { board, fid, rev } => {
                let rev = rev.map_or_else(
                    || self.rev_of(&board),
                    |shown| self.drafts.from_page(&board, shown),
                );
                self.drafts.begin(board, fid, rev);
            }
            HostMsg::Typing {
                board,
                fid,
                text,
                piece,
            } => self.drafts.typed(&board, &fid, piece, text),
            HostMsg::Commit {
                board,
                fid,
                text,
                rev,
                piece,
            } => {
                let rev = self.drafts.rev_for(&board, &fid, rev);
                let now = self
                    .drafts
                    .commit(&board, &fid, piece.clone(), text.clone(), rev);
                if now {
                    self.intents.push(Intent::Commit {
                        board,
                        fid,
                        piece,
                        text,
                        rev,
                    });
                }
            }
            HostMsg::Cancel { board } => {
                if self.drafts.cancel(&board) {
                    self.host.push(HostCmd::Conflict {
                        board: board.to_string(),
                        on: false,
                    });
                    self.host.push(HostCmd::Reload {
                        rev: self.rev_of(&board),
                        board: board.to_string(),
                    });
                }
            }
            HostMsg::Gone { board } => {
                if self.drafts.raise(&board, "someone".to_owned(), None) {
                    self.copy = self.drafts.mark_gone(&board);
                    self.host.push(HostCmd::Conflict {
                        board: board.to_string(),
                        on: true,
                    });
                }
            }
            HostMsg::Delete { board, fids, rev } => {
                let rev = self.drafts.from_page(&board, rev);
                self.intents.push(Intent::Delete { board, fids, rev });
            }
            HostMsg::Note { text } => self.unsent_note = text,
            HostMsg::CommentAdd { board, fid, text } => {
                self.unsent_note.clear();
                self.intents.push(Intent::Comment { board, fid, text });
            }
            HostMsg::Resolve { comment } => self.intents.push(Intent::Resolve(comment)),
            HostMsg::Write {
                board,
                at,
                rev,
                first,
            } => self.intents.push(Intent::Write {
                rev: self.drafts.from_page(&board, rev),
                board,
                at,
                kind: if first { "heading" } else { "text" },
            }),
            HostMsg::Undo => self.intents.push(Intent::UndoLatest),
            HostMsg::Zoom { pct } => self.zoom = pct,
            HostMsg::Play { on } => self.playing = on,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    Open(CanvasId),
    Board(BoardId),
    Node(String),
    Toggle(String),
    NewDesignOpen,
    NewDesignCancel,
    NewDesignCreate,
    AddBoardToggle,
    AddBoard(u16),
    RemoveBoard(BoardId),
    Tab(Tab),
    Filter(Filter),
    Undo(u64),
    Session(SessionId),
    Export(ExportFormat),
    Handoff,
    CommentSend,
    Resolve(u32, bool),
    AgentSend,
    Bar(BarAction),
    ShowFolder(String),
    Retry,
}

fn read<T: serde::de::DeserializeOwned>(result: &Result<PortOutcome, String>) -> Result<T, String> {
    match result {
        Ok(PortOutcome::Read { outcome, .. }) => decode_view::<T>(outcome),
        Ok(_) => Err("the daemon answered with something else".to_owned()),
        Err(message) => Err(message.clone()),
    }
}

fn acted(result: &Result<PortOutcome, String>) -> Result<ActOutcome, String> {
    match result {
        Ok(PortOutcome::Acted { outcome, .. }) => Ok(outcome.clone()),
        Ok(_) => Err("the daemon answered with something else".to_owned()),
        Err(message) => Err(message.clone()),
    }
}

pub fn show(ui: &mut Ui, state: &mut ArtifactsState, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let now_f = ui.input(|input| input.time);
    state.drive(now_f, port, cx);
    if state.live(now_ms()) || !state.presence.is_empty() {
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
    if let Some(toast) = state.notice.take() {
        *cx.toast = Some(toast);
    }
    if let Some(text) = state.take_copy() {
        ui.ctx().copy_text(text);
    }
    if let Some(path) = state.folder.take() {
        crate::settings::general::open_folder(ui.ctx(), std::path::Path::new(&path));
    }

    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, 0.0, theme.colors.bg);
    let left_rect = Rect::from_min_max(
        full.min,
        pos2(full.left() + theme.sizes.explorer, full.bottom()),
    );
    let right_rect = Rect::from_min_max(
        pos2(full.right() - theme.sizes.browser_panel, full.top()),
        full.max,
    );
    let centre = Rect::from_min_max(
        pos2(left_rect.right() + gap(&theme), full.top()),
        pos2(right_rect.left() - gap(&theme), full.bottom()),
    );

    let mut todo = Vec::new();
    Block::new(&theme)
        .pad(0.0)
        .salt("artifacts_left_block")
        .show(ui, left_rect, |ui| {
            let mut left_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(left_rect.shrink2(vec2(theme.space.s10, theme.space.s14)))
                    .layout(Layout::top_down(Align::LEFT)),
            );
            left_ui.shrink_clip_rect(left_rect);
            todo.extend(left::show(&mut left_ui, state, &theme));
        });
    Block::new(&theme)
        .pad(0.0)
        .salt("artifacts_right_block")
        .show(ui, right_rect, |ui| {
            let mut right_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(right_rect)
                    .layout(Layout::top_down(Align::LEFT)),
            );
            right_ui.shrink_clip_rect(right_rect);
            todo.extend(right::show(&mut right_ui, state, &theme));
        });
    todo.extend(show_centre(ui, state, &theme, centre));
    for action in todo {
        state.run(port, cx, action);
    }
    ui.advance_cursor_after_rect(full);
}

fn show_centre(ui: &mut Ui, state: &mut ArtifactsState, theme: &Theme, rect: Rect) -> Vec<Do> {
    let c = theme.colors;
    let mut todo = Vec::new();
    state.view = None;
    if let Some(message) = state.error.clone() {
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(rect.shrink(theme.space.s18))
                .layout(Layout::top_down(Align::LEFT)),
        );
        child.label(
            egui::RichText::new(format!("Could not load the canvases: {message}"))
                .font(font_regular(theme.text.small))
                .color(c.error),
        );
        child.add_space(theme.space.s8);
        if Btn::new("artifacts.retry", "Retry").clicked(&mut child, theme) {
            todo.push(Do::Retry);
        }
        return todo;
    }
    if state.open.is_none() {
        if state.loaded {
            Block::new(theme)
                .pad(0.0)
                .salt("artifacts_empty_block")
                .show(ui, rect, |ui| empty_state(ui, theme, rect, &mut todo));
        }
        return todo;
    }
    let bars = state.drafts.conflicts().to_vec();
    let bar_h = conflict::bar_height(theme, bars.len());
    let titles: HashMap<BoardId, String> = state
        .boards()
        .iter()
        .map(|row| (row.id.clone(), row.title.clone()))
        .collect();
    let title_of = |board: &BoardId| {
        titles
            .get(board)
            .cloned()
            .unwrap_or_else(|| board.to_string())
    };
    let bar_area = Rect::from_min_size(rect.min, vec2(rect.width(), bar_h));
    if let Some(action) = conflict::show_bars(ui, theme, bar_area, &bars, &title_of) {
        todo.push(Do::Bar(action));
    }
    let view = Rect::from_min_max(pos2(rect.left(), rect.top() + bar_h), rect.max);
    let response = ui.interact(view, ui.scope_id().with("artifacts.view"), Sense::hover());
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_author_id("artifacts.view");
        node.set_label("Canvas view");
        node.set_description(VIEW_NOTE);
        node.set_class_name(VIEW_ONLY_CLASS);
    });
    if let Some(problem) = &state.native_problem {
        note(ui, theme, view, problem);
    } else if state.native_covered {
        note(ui, theme, view, VIEW_COVERED);
    }
    state.view = Some(NativeView { rect: view });
    todo
}

fn note(ui: &mut Ui, theme: &Theme, rect: Rect, text: &str) {
    let galley = note_galley(ui.painter(), theme, rect.width(), text);
    ui.painter().galley(
        pos2(rect.center().x, rect.center().y - galley.size().y / 2.0),
        galley,
        theme.colors.text_muted,
    );
}

/// Centred text that wraps inside the view; place it at the view's horizontal centre.
fn note_galley(
    painter: &egui::Painter,
    theme: &Theme,
    width: f32,
    text: &str,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(
        text.to_owned(),
        font_regular(theme.text.base),
        theme.colors.text_muted,
        (width - theme.space.s22 * 2.0).max(0.0),
    );
    job.halign = Align::Center;
    painter.layout_job(job)
}

fn empty_state(ui: &mut Ui, theme: &Theme, rect: Rect, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_center_size(
                rect.center(),
                vec2(rect.width().min(420.0), 140.0),
            ))
            .layout(Layout::top_down(Align::Center)),
    );
    child.label(
        egui::RichText::new(EMPTY_TITLE)
            .font(font_semibold(theme.text.page_title))
            .color(c.text),
    );
    child.add_space(theme.space.s6);
    child.label(
        egui::RichText::new(EMPTY_BODY)
            .font(font_regular(theme.text.base))
            .color(c.text_muted),
    );
    child.add_space(theme.space.s12);
    if Btn::new("artifacts.empty.new", NEW_DESIGN)
        .primary()
        .action(ARTIFACT_CREATE)
        .clicked(&mut child, theme)
    {
        todo.push(Do::NewDesignOpen);
    }
}
