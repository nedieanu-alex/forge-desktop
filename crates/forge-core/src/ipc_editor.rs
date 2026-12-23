use serde::{Deserialize, Serialize};

use crate::{EventSeq, ProjectId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "editor_op", rename_all = "snake_case")]
pub enum EditorCall {
    Open {
        project: ProjectId,
        path: String,
        line: Option<u32>,
    },
    File {
        project: ProjectId,
        op: FileOp,
    },
    Saved {
        project: ProjectId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "file_op", rename_all = "snake_case")]
pub enum FileOp {
    Create {
        path: String,
        folder: bool,
    },
    Rename {
        from: String,
        to: String,
    },
    Delete {
        path: String,
        #[serde(default)]
        permanent: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "editor_r", rename_all = "snake_case")]
pub enum EditorReply {
    Asked { event: EventSeq },
    FileDone { event: EventSeq },
    Noted,
    Unavailable { why: String },
}
