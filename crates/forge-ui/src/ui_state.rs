use serde::{Deserialize, Serialize};

pub const FORMAT: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    pub version: u32,
    pub planner_selected: Option<i64>,
    pub planner_all_projects: bool,
    pub seo_view: Option<String>,
    pub seo_site: Option<i64>,
    pub settings_page: Option<String>,
    pub usage_window: Option<String>,
    pub usage_side: Option<String>,
    pub palette_recent: Vec<String>,
    pub assistant_chat_hidden: bool,
}

impl UiState {
    pub fn parse(json: &str) -> Option<Self> {
        let state: Self = serde_json::from_str(json).ok()?;
        (state.version == FORMAT).then_some(state)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

pub fn name_of<T: std::fmt::Debug>(value: &T) -> String {
    format!("{value:?}")
}

pub fn from_name<T: std::fmt::Debug + Copy>(all: &[T], name: &str) -> Option<T> {
    all.iter().copied().find(|value| name_of(value) == name)
}
