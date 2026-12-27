//! The lines between the window and `forge web-host`, one JSON value each.

use std::path::PathBuf;

use forge_browser::bridge::{PageEvent, World};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub zoom: f64,
    pub shown: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Page,
    Canvas,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Open {
    pub view: String,
    pub parent: u64,
    pub kind: Kind,
    pub profile: PathBuf,
    pub url: String,
    pub private: bool,
    pub place: Place,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Call {
    Load { url: String },
    Reload,
    History,
    Go { entry: usize },
    Eval { world: World, script: String },
    Shot,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Ask {
    Open(Open),
    Place {
        view: String,
        place: Place,
    },
    FocusParent {
        view: String,
    },
    Close {
        view: String,
    },
    Root {
        path: Option<PathBuf>,
    },
    UserAgent {
        view: String,
        agent: Option<String>,
    },
    /// Answered with `Tell::Reply` unless `id` is 0.
    Call {
        id: u64,
        view: String,
        call: Call,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Tell {
    Ready,
    Missing {
        library: String,
    },
    Reply {
        id: u64,
        result: Result<Value, String>,
    },
    Page {
        view: String,
        profile: PathBuf,
        event: PageEvent,
    },
    Canvas {
        message: String,
    },
    Failed {
        view: String,
        error: String,
    },
}
