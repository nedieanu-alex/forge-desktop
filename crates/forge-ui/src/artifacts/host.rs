use forge_core::ipc_artifacts::BoardId;
use serde::{Deserialize, Serialize};

use crate::theme::Theme;
use crate::workspace::TextPiece;

pub const MESSAGE_MAX: usize = 16 * 1024;
pub const TEXT_MAX: usize = 8 * 1024;
pub const FIDS_MAX: usize = 64;
pub const FID_MAX: usize = 64;
pub const ZOOM_MIN: u16 = 10;
pub const ZOOM_MAX: u16 = 400;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "msg", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostMsg {
    Ready,
    Select {
        board: BoardId,
        fid: String,
    },
    Draft {
        board: BoardId,
        fid: String,
        #[serde(default)]
        rev: Option<u64>,
    },
    Typing {
        board: BoardId,
        fid: String,
        text: String,
        #[serde(default)]
        piece: Option<TextPiece>,
    },
    Commit {
        board: BoardId,
        fid: String,
        text: String,
        rev: u64,
        #[serde(default)]
        piece: Option<TextPiece>,
    },
    Cancel {
        board: BoardId,
    },
    Gone {
        board: BoardId,
    },
    Delete {
        board: BoardId,
        fids: Vec<String>,
        rev: u64,
    },
    Note {
        text: String,
    },
    CommentAdd {
        board: BoardId,
        #[serde(default)]
        fid: Option<String>,
        text: String,
    },
    Resolve {
        comment: u32,
    },
    Write {
        board: BoardId,
        #[serde(default)]
        at: Option<String>,
        rev: u64,
        #[serde(default)]
        first: bool,
    },
    Undo,
    Zoom {
        pct: u16,
    },
    Play {
        on: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostMsgError {
    #[error("a message from the canvas view is longer than {MESSAGE_MAX} bytes")]
    TooLong,
    #[error("a message from the canvas view is not one of the known messages: {0}")]
    Unknown(String),
    #[error("a message from the canvas view has a bad {0}")]
    Field(&'static str),
}

pub fn is_fid(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= FID_MAX
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
}

pub fn parse_host_message(raw: &str) -> Result<HostMsg, HostMsgError> {
    if raw.len() > MESSAGE_MAX {
        return Err(HostMsgError::TooLong);
    }
    let message: HostMsg =
        serde_json::from_str(raw).map_err(|err| HostMsgError::Unknown(err.to_string()))?;
    if matches!(message, HostMsg::Ready | HostMsg::Undo) {
        let keys = serde_json::from_str::<serde_json::Value>(raw)
            .ok()
            .and_then(|value| value.as_object().map(serde_json::Map::len));
        if keys != Some(1) {
            return Err(HostMsgError::Unknown("extra fields".to_owned()));
        }
    }
    match &message {
        HostMsg::Select { fid, .. } | HostMsg::Draft { fid, .. } if !is_fid(fid) => {
            Err(HostMsgError::Field("node id"))
        }
        HostMsg::Commit { fid, text, .. } | HostMsg::Typing { fid, text, .. }
            if !is_fid(fid) || text.len() > TEXT_MAX =>
        {
            Err(HostMsgError::Field("node id or text"))
        }
        HostMsg::Note { text } if text.len() > TEXT_MAX => Err(HostMsgError::Field("text")),
        HostMsg::Delete { fids, .. }
            if fids.is_empty() || fids.len() > FIDS_MAX || !fids.iter().all(|fid| is_fid(fid)) =>
        {
            Err(HostMsgError::Field("node ids"))
        }
        HostMsg::CommentAdd { fid, text, .. }
            if fid.as_deref().is_some_and(|fid| !is_fid(fid)) || text.len() > TEXT_MAX =>
        {
            Err(HostMsgError::Field("node id or text"))
        }
        HostMsg::Write { at: Some(at), .. } if !is_fid(at) => Err(HostMsgError::Field("node id")),
        HostMsg::Zoom { pct } if !(ZOOM_MIN..=ZOOM_MAX).contains(pct) => {
            Err(HostMsgError::Field("zoom"))
        }
        _ => Ok(message),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardLoad {
    pub id: String,
    pub title: String,
    pub width: u16,
    pub rev: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pin {
    pub id: u32,
    pub board: String,
    pub fid: Option<String>,
    pub label: String,
    pub by: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum HostCmd {
    Load {
        boards: Vec<BoardLoad>,
    },
    Reload {
        board: String,
        rev: u64,
    },
    Mark {
        board: String,
        fid: String,
        label: String,
    },
    Conflict {
        board: String,
        on: bool,
    },
    Select {
        board: String,
        fid: String,
    },
    Zoom {
        pct: u16,
    },
    Play {
        on: bool,
    },
    Solo {
        board: String,
    },
    Presence {
        board: String,
        label: Option<String>,
    },
    Pins {
        pins: Vec<Pin>,
    },
    Edit {
        board: String,
        fid: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        piece: Option<TextPiece>,
    },
    Restore,
    Theme {
        vars: Vec<(String, String)>,
    },
}

pub fn script_for(cmd: &HostCmd) -> Option<String> {
    let json = serde_json::to_string(cmd).ok()?;
    Some(format!("window.forgeHost&&window.forgeHost.cmd({json});"))
}

fn css(color: egui::Color32) -> String {
    format!(
        "rgba({},{},{},{:.3})",
        color.r(),
        color.g(),
        color.b(),
        f32::from(color.a()) / 255.0
    )
}

pub fn theme_vars(theme: &Theme) -> Vec<(String, String)> {
    let c = theme.colors;
    let px = |value: f32| format!("{value}px");
    vec![
        ("--bg".to_owned(), css(c.bg)),
        ("--panel".to_owned(), css(c.panel)),
        ("--surface".to_owned(), css(c.surface)),
        ("--border".to_owned(), css(c.border)),
        ("--border-strong".to_owned(), css(c.border_strong)),
        ("--text".to_owned(), css(c.text)),
        ("--text-muted".to_owned(), css(c.text_muted)),
        ("--selected".to_owned(), css(c.selected)),
        ("--accent".to_owned(), css(c.error)),
        ("--accent-text".to_owned(), css(c.text_strong)),
        ("--live-bg".to_owned(), css(c.live_bg)),
        ("--live-text".to_owned(), css(c.live_text)),
        ("--shadow".to_owned(), css(c.shadow)),
        ("--focus".to_owned(), css(c.border_focus)),
        ("--r6".to_owned(), px(f32::from(theme.radii.r6))),
        ("--r8".to_owned(), px(f32::from(theme.radii.r8))),
        ("--r12".to_owned(), px(f32::from(theme.radii.r12))),
        ("--s4".to_owned(), px(theme.space.s4)),
        ("--s8".to_owned(), px(theme.space.s8)),
        ("--s12".to_owned(), px(theme.space.s12)),
        ("--s22".to_owned(), px(theme.space.s22)),
        ("--t-small".to_owned(), px(theme.text.small)),
        ("--t-meta".to_owned(), px(theme.text.meta)),
        (
            "--tool".to_owned(),
            px(theme.sizes.icon_button + theme.space.s4),
        ),
    ]
}
