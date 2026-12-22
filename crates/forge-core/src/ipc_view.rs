use serde::{Deserialize, Serialize};

use crate::SessionId;
use crate::hydra::HeadId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Left,
    Bottom,
    Right,
}

impl Side {
    pub fn parse(text: &str) -> Option<Side> {
        match text {
            "left" => Some(Side::Left),
            "bottom" => Some(Side::Bottom),
            "right" => Some(Side::Right),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Bottom => "bottom",
            Side::Right => "right",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "panel_op", rename_all = "snake_case")]
pub enum PanelCall {
    Toggle { side: Side },
    Show { item: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewState {
    #[serde(default)]
    pub layout: String,
    #[serde(default)]
    pub side_item: String,
    #[serde(default)]
    pub bottom_tab: String,
    #[serde(default)]
    pub right_tab: String,
    #[serde(default)]
    pub route: String,
    #[serde(default)]
    pub settings_page: Option<String>,
    #[serde(default)]
    pub focused_head: Option<HeadId>,
    #[serde(default)]
    pub window_open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "view_op", rename_all = "snake_case")]
pub enum ViewCall {
    FocusHead {
        lead: SessionId,
        head: Option<HeadId>,
    },
    Panel(PanelCall),
    Settings {
        page: Option<String>,
        query: Option<String>,
    },
    Browser {
        show: bool,
    },
    Report(ViewState),
    Read,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "view_r", content = "value", rename_all = "snake_case")]
pub enum ViewReply {
    Asked,
    State(ViewState),
    Unavailable { why: String },
}

pub const NO_WINDOW: &str = "no Forge window is open; ask the user to open it";
