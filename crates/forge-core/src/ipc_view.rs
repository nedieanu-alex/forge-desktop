use serde::{Deserialize, Serialize};

use crate::hydra::HeadId;
use crate::{ProjectId, SessionId};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppScreen {
    Chat,
    Seo,
    Automations,
    Assistant,
}

impl AppScreen {
    pub const ALL: [AppScreen; 4] = [
        AppScreen::Chat,
        AppScreen::Seo,
        AppScreen::Automations,
        AppScreen::Assistant,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            AppScreen::Chat => "chat",
            AppScreen::Seo => "seo",
            AppScreen::Automations => "automations",
            AppScreen::Assistant => "assistant",
        }
    }

    pub fn from_slug(slug: &str) -> Option<AppScreen> {
        AppScreen::ALL
            .into_iter()
            .find(|screen| screen.slug() == slug)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "panel_op", rename_all = "snake_case")]
pub enum PanelCall {
    Toggle {
        side: Side,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        open: Option<bool>,
    },
    Show {
        item: String,
    },
    Chat {
        session: SessionId,
    },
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom_open: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right_open: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_open: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handled: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unconfirmed: bool,
}

impl ViewState {
    pub fn looks_like(&self, other: &ViewState) -> bool {
        let shown = |state: &ViewState| ViewState {
            handled: None,
            unconfirmed: false,
            ..state.clone()
        };
        shown(self) == shown(other)
    }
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
    /// `session` is the agent that asks; its page comes to the front.
    Browser {
        show: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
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
