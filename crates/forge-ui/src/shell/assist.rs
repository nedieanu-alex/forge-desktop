use std::time::Duration;

use serde::Deserialize;

use super::Shell;
use crate::agent::{PortCommandId, PortEvent, PortOutcome};
use crate::composer::assist::{self, CommandEntry, Origin};

#[derive(Debug, Deserialize)]
struct SkillList {
    skills: Vec<SkillRow>,
}

#[derive(Debug, Deserialize)]
struct SkillRow {
    name: String,
    description: String,
    at: String,
    off: bool,
}

#[derive(Default)]
pub(super) struct SkillRead {
    pending: Option<PortCommandId>,
    project: Option<forge_core::ProjectId>,
}

impl Shell {
    pub(super) fn pump_assist(&mut self, ctx: &egui::Context) {
        let root = self
            .state
            .project
            .as_ref()
            .filter(|_| !self.sample_mode)
            .map(|project| project.root.clone());
        let refresh = assist::take_refresh(ctx);
        self.assist.tick(root.as_deref(), refresh);
        if self.assist.busy() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        let project = self.state.project.as_ref().map(|project| project.id);
        let connected = matches!(
            self.state.connection,
            crate::agent::port::PortConnection::Connected { .. }
        );
        let stale = self.assist_skills.project != project;
        if connected
            && let Some(project) = project
            && (stale || refresh)
            && self.assist_skills.pending.is_none()
        {
            let person = self.person_target();
            if let Some(port) = &mut self.port {
                self.assist_skills.pending = Some(port.read(
                    "skills",
                    serde_json::json!({ "project": project.0 }),
                    person,
                ));
                self.assist_skills.project = Some(project);
            }
        }
        let open = match &root {
            Some(root) => self
                .ide
                .tab_paths()
                .iter()
                .filter_map(|path| path.strip_prefix(root).ok())
                .map(|path| path.to_string_lossy().replace('\\', "/"))
                .collect(),
            None => Vec::new(),
        };
        self.assist.publish(ctx, open);
    }

    pub(super) fn on_assist_event(&mut self, event: &PortEvent) {
        let PortEvent::Command { id, result, .. } = event else {
            return;
        };
        if self.assist_skills.pending != Some(*id) {
            return;
        }
        self.assist_skills.pending = None;
        let Ok(PortOutcome::Read { outcome, .. }) = result else {
            return;
        };
        let Ok(list) = crate::agent::port::decode_view::<SkillList>(outcome) else {
            return;
        };
        self.assist.set_skills(
            list.skills
                .into_iter()
                .filter(|row| !row.off)
                .map(|row| CommandEntry {
                    name: row.name,
                    description: row.description,
                    origin: match row.at.as_str() {
                        "project" => Origin::ProjectSkill,
                        "pack" => Origin::PackSkill,
                        _ => Origin::UserSkill,
                    },
                    forge: None,
                })
                .collect(),
        );
    }
}
