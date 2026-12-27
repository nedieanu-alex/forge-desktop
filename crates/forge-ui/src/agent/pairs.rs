use std::collections::BTreeMap;

use forge_core::agent::SessionSettings;
use forge_core::engine::EngineKind;
use forge_core::hydra::{EngineSpec, builtin_recipe};
use forge_core::ipc::PersonTarget;
use forge_core::ipc_settings::SettingsView;
use forge_core::surface::library::PAIR_CHANGED;
use serde::Deserialize;

use crate::agent::AgentPort;
use crate::agent::port::{PortCommandId, PortOutcome, decode_view};

pub const DEFAULT_KEY: &str = "pair.default";
const SETTINGS_CHANGED: &str = "settings.changed";
const WRITES: [&str; 4] = ["pair.save", "pair.remove", "pair.restore", "settings.set"];

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PairListRow {
    pub id: String,
    pub label: String,
    pub built_in: bool,
    pub lead_spec: EngineSpec,
    #[serde(default)]
    pub role_specs: BTreeMap<String, EngineSpec>,
    pub max_heads: u8,
    pub rev: Option<u64>,
}

impl PairListRow {
    pub fn uniform_heads(&self) -> Option<&EngineSpec> {
        let first = self.role_specs.values().next()?;
        self.role_specs
            .values()
            .all(|spec| spec == first)
            .then_some(first)
    }
}

#[derive(Debug, Deserialize)]
pub struct PairList {
    pub pairs: Vec<PairListRow>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PairBook {
    rows: Vec<PairListRow>,
    default: Option<String>,
    pairs_read: Option<PortCommandId>,
    settings_read: Option<PortCommandId>,
    requested: bool,
    read: bool,
    stale: bool,
}

impl PairBook {
    pub fn with_rows(rows: Vec<PairListRow>, default: Option<String>) -> Self {
        PairBook {
            rows,
            default,
            requested: true,
            ..PairBook::default()
        }
    }

    pub fn user_rows(&self) -> impl Iterator<Item = &PairListRow> {
        self.rows.iter().filter(|row| !row.built_in)
    }

    pub fn is_removed(&self, built_in: &str) -> bool {
        self.read && !self.rows.iter().any(|row| row.id == built_in)
    }

    pub fn default_id(&self) -> Option<&str> {
        self.default.as_deref()
    }

    pub fn user_pair(&self, id: &str) -> Option<&PairListRow> {
        self.user_rows().find(|row| row.id == id)
    }

    pub fn needs_read(&self) -> bool {
        !self.requested || self.stale
    }

    pub fn request(&mut self, port: &mut dyn AgentPort, person: PersonTarget) {
        self.requested = true;
        self.stale = false;
        self.pairs_read = Some(port.read("pairs", serde_json::json!({}), person));
        self.settings_read = Some(port.read("settings", serde_json::json!({}), person));
    }

    pub fn reset_connection(&mut self) {
        self.requested = false;
    }

    pub fn on_event(&mut self, kind: &str) {
        if matches!(kind, SETTINGS_CHANGED | PAIR_CHANGED) {
            self.stale = true;
        }
    }

    pub fn on_command(&mut self, id: PortCommandId, result: &Result<PortOutcome, String>) {
        if self.pairs_read == Some(id) {
            self.pairs_read = None;
            if let Ok(PortOutcome::Read { outcome, .. }) = result
                && let Ok(list) = decode_view::<PairList>(outcome)
            {
                self.rows = list.pairs;
                self.read = true;
            }
        } else if self.settings_read == Some(id) {
            self.settings_read = None;
            if let Ok(PortOutcome::Read { outcome, .. }) = result
                && let Ok(view) = decode_view::<SettingsView>(outcome)
            {
                self.default = view
                    .rows
                    .iter()
                    .find(|row| row.key == DEFAULT_KEY)
                    .and_then(|row| row.value.as_str())
                    .filter(|name| *name != "none")
                    .map(str::to_owned);
            }
        } else if let Ok(PortOutcome::Acted { action, .. }) = result
            && WRITES.contains(&action.as_str())
        {
            self.stale = true;
        }
    }

    pub fn lead_spec(&self, settings: &SessionSettings) -> EngineSpec {
        if let Some(id) = &settings.pair
            && builtin_recipe(id).is_none()
            && let Some(row) = self.user_pair(id.as_str())
        {
            return row.lead_spec.clone();
        }
        settings.effective_engine_spec()
    }

    pub fn other_engine_heads(&self, settings: &SessionSettings) -> bool {
        let Some(id) = &settings.pair else {
            return false;
        };
        self.rows
            .iter()
            .find(|row| row.id == id.as_str())
            .is_none_or(|row| {
                row.role_specs
                    .values()
                    .any(|spec| spec.engine != EngineKind::Claude)
            })
    }

    pub fn label_of(&self, id: &str) -> Option<&str> {
        self.user_pair(id).map(|row| row.label.as_str())
    }
}
