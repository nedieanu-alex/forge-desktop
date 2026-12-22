use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{ProjectId, SessionId, UnixMs};

pub const ID_MAX: usize = 40;
pub const EDIT_LIST_MAX: usize = 64;
pub const NOT_BUILT: &str = "artifacts are not built yet in this Forge";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidCanvasId {
    #[error("an id is empty")]
    Empty,
    #[error("an id is longer than {ID_MAX} characters")]
    TooLong,
    #[error("an id may contain only lowercase ASCII letters, digits and hyphens")]
    BadCharacter,
}

pub fn check_id(id: &str) -> Result<(), InvalidCanvasId> {
    if id.is_empty() {
        return Err(InvalidCanvasId::Empty);
    }
    if id.len() > ID_MAX {
        return Err(InvalidCanvasId::TooLong);
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(InvalidCanvasId::BadCharacter);
    }
    Ok(())
}

macro_rules! id_type {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidCanvasId;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                check_id(&value)?;
                Ok($name(value))
            }
        }

        impl TryFrom<&str> for $name {
            type Error = InvalidCanvasId;

            fn try_from(value: &str) -> Result<Self, Self::Error> {
                Self::try_from(value.to_owned())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                let value = String::deserialize(deserializer)?;
                Self::try_from(value).map_err(serde::de::Error::custom)
            }
        }
    };
}

id_type!(CanvasId);
id_type!(BoardId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Design,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Before,
    After,
    First,
    Last,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Html,
    Png,
    Pdf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardEdit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub styles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attrs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub r#move: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "artifact_op", rename_all = "snake_case")]
pub enum ArtifactCall {
    List {
        project: ProjectId,
    },
    Tree {
        project: ProjectId,
        canvas: CanvasId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        board: Option<BoardId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node: Option<String>,
        depth: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        find: Option<String>,
    },
    Guide,
    Comments {
        project: ProjectId,
        canvas: CanvasId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        board: Option<BoardId>,
        #[serde(default)]
        resolved: bool,
    },
    History {
        project: ProjectId,
        canvas: CanvasId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        board: Option<BoardId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<u64>,
        limit: u16,
    },
    Render {
        project: ProjectId,
        canvas: CanvasId,
        board: BoardId,
    },
    Create {
        project: ProjectId,
        title: String,
        kind: ArtifactKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        board: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u16>,
    },
    Patch {
        project: ProjectId,
        canvas: CanvasId,
        board: BoardId,
        rev: u64,
        edit: Box<BoardEdit>,
    },
    InsertBlocks {
        project: ProjectId,
        canvas: CanvasId,
        board: BoardId,
        rev: u64,
        at: String,
        place: Place,
        blocks: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        texts: Vec<String>,
    },
    BoardAdd {
        project: ProjectId,
        canvas: CanvasId,
        title: String,
        width: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<BoardId>,
    },
    BoardRemove {
        project: ProjectId,
        canvas: CanvasId,
        board: BoardId,
    },
    CommentAdd {
        project: ProjectId,
        canvas: CanvasId,
        board: BoardId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node: Option<String>,
        text: String,
    },
    CommentResolve {
        project: ProjectId,
        canvas: CanvasId,
        comment: u32,
        resolved: bool,
    },
    Export {
        project: ProjectId,
        canvas: CanvasId,
        board: BoardId,
        format: ExportFormat,
    },
    Handoff {
        project: ProjectId,
        canvas: CanvasId,
        board: BoardId,
        #[serde(default)]
        start: bool,
    },
    Undo {
        project: ProjectId,
        canvas: CanvasId,
        edit: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "artifact_r", content = "value", rename_all = "snake_case")]
pub enum ArtifactReply {
    Canvases(Vec<CanvasRow>),
    Tree(TreeView),
    Guide(String),
    Comments(Vec<CommentRow>),
    History(Vec<EditRow>),
    Rendered {
        path: PathBuf,
        width: u32,
        height: u32,
    },
    Created(CanvasRow),
    Patched(Patched),
    BoardAdded {
        board: BoardId,
        rev: u64,
    },
    Removed {
        board: BoardId,
        edit: u64,
    },
    Commented(CommentRow),
    Exported {
        path: PathBuf,
        bytes: u64,
        stripped: u32,
    },
    HandedOff {
        card: SessionId,
        path: String,
    },
    Undone(Patched),
    Refused(ArtifactRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasRow {
    pub id: CanvasId,
    pub title: String,
    pub kind: ArtifactKind,
    pub boards: Vec<BoardRow>,
    pub open_comments: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardRow {
    pub id: BoardId,
    pub title: String,
    pub width: u16,
    pub rev: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeView {
    pub canvas: CanvasId,
    pub boards: Vec<BoardTree>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardTree {
    pub board: BoardId,
    pub title: String,
    pub width: u16,
    pub rev: u64,
    pub nodes: Vec<NodeLine>,
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeLine {
    pub id: String,
    pub depth: u8,
    pub tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub styles: Vec<String>,
    pub children: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Patched {
    pub board: BoardId,
    pub rev: u64,
    pub was: u64,
    pub what: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub new_nodes: Vec<String>,
    pub tokens: u32,
    pub edit: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditRow {
    pub edit: u64,
    pub board: BoardId,
    pub rev: u64,
    pub by: EditBy,
    pub what: String,
    pub tokens: u32,
    pub at_ms: UnixMs,
    pub undo: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EditBy {
    You,
    Session(SessionId),
    File,
    Forge,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not one of: you, session:<id>, file, forge")]
pub struct InvalidEditBy(pub String);

impl fmt::Display for EditBy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditBy::You => f.write_str("you"),
            EditBy::Session(id) => write!(f, "session:{}", id.0),
            EditBy::File => f.write_str("file"),
            EditBy::Forge => f.write_str("forge"),
        }
    }
}

impl std::str::FromStr for EditBy {
    type Err = InvalidEditBy;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "you" => Ok(EditBy::You),
            "file" => Ok(EditBy::File),
            "forge" => Ok(EditBy::Forge),
            other => other
                .strip_prefix("session:")
                .and_then(|id| id.parse::<i64>().ok())
                .map(|id| EditBy::Session(SessionId(id)))
                .ok_or_else(|| InvalidEditBy(text.to_owned())),
        }
    }
}

impl Serialize for EditBy {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for EditBy {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentRow {
    pub id: u32,
    pub board: BoardId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    pub text: String,
    pub by: EditBy,
    pub at_ms: UnixMs,
    pub resolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "refusal", rename_all = "snake_case")]
pub enum ArtifactRefusal {
    Stale {
        current: u64,
        by: EditBy,
        at_ms: UnixMs,
    },
    NotFound {
        what: String,
        valid: Vec<String>,
    },
    BadHtml {
        line: u32,
        why: String,
    },
    Unsafe {
        what: String,
    },
    TooLarge {
        what: String,
        max: u64,
    },
    NoWindow,
    Unavailable {
        reason: String,
    },
    Invalid {
        field: String,
        why: String,
    },
}

impl ArtifactRefusal {
    pub fn not_built() -> Self {
        ArtifactRefusal::Unavailable {
            reason: NOT_BUILT.into(),
        }
    }
}
