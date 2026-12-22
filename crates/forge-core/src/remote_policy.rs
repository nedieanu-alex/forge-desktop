use crate::ipc_remote::{Ability, AbilitySet};
use crate::surface::workflows::WORKFLOW_GATE_DECIDE;

pub const DEFAULT: [Ability; 4] = [Ability::Watch, Ability::Send, Ability::Stop, Ability::Seo];

pub const TYPED: &[(&str, Ability)] = &[("approval.decide", Ability::Approve)];

pub const ADMIN_ALLOWED: &[&str] = &[WORKFLOW_GATE_DECIDE];

pub const READS: &[(&str, Ability)] = &[
    ("projects", Ability::Watch),
    ("sessions", Ability::Watch),
    ("session.transcript", Ability::Watch),
    ("planner.cards", Ability::Watch),
    ("planner.card", Ability::Watch),
    ("head.diff", Ability::Watch),
    ("browser.tabs", Ability::Watch),
    ("approvals", Ability::Watch),
    ("workflows", Ability::Watch),
    ("workflow", Ability::Watch),
    ("workflow.runs", Ability::Watch),
    ("workflow.run", Ability::Watch),
    ("seo.sites", Ability::Watch),
    ("seo.site", Ability::Watch),
    ("terminals", Ability::Terminal),
    ("terminal.output", Ability::Terminal),
];

pub const ACTIONS: &[(&str, Ability)] = &[
    ("session.send", Ability::Send),
    ("planner.task.create", Ability::Send),
    ("planner.card.start", Ability::Send),
    ("session.interrupt", Ability::Stop),
    ("planner.card.stop", Ability::Stop),
    ("workflow.stop", Ability::Stop),
    ("workflow.start", Ability::Seo),
    ("workflow.disable", Ability::Seo),
    ("seo.audit.run", Ability::Seo),
    (WORKFLOW_GATE_DECIDE, Ability::Approve),
    ("terminal.input", Ability::Terminal),
];

pub const EVENTS: &[(&str, Ability)] = &[
    ("session.turn.ended", Ability::Watch),
    ("planner.card.changed", Ability::Watch),
    ("approval.requested", Ability::Watch),
    ("approval.decided", Ability::Watch),
    ("approval.expired", Ability::Watch),
    ("workflow.run.started", Ability::Watch),
    ("workflow.run.step", Ability::Watch),
    ("workflow.gate.waiting", Ability::Watch),
    ("workflow.run.finished", Ability::Watch),
    ("seo.audit.finished", Ability::Watch),
    ("terminal.exited", Ability::Terminal),
];

fn find(table: &[(&str, Ability)], id: &str) -> Option<Ability> {
    table
        .iter()
        .find(|(known, _)| *known == id)
        .map(|(_, ability)| *ability)
}

pub fn ability_for(id: &str) -> Option<Ability> {
    find(READS, id).or_else(|| find(ACTIONS, id))
}

pub fn event_ability(kind: &str) -> Option<Ability> {
    find(EVENTS, kind)
}

pub fn hub_event_ability(hub_kind: &str) -> Option<Ability> {
    crate::surface::catalogue()
        .events
        .iter()
        .find(|spec| spec.hub_kind == hub_kind)
        .and_then(|spec| event_ability(spec.topic))
}

pub fn typed_ability(id: &str) -> Option<Ability> {
    find(TYPED, id)
}

pub const INPUT_FIELDS: &[(&str, &str, Ability)] = &[("session.send", "mode", Ability::Approve)];

pub fn input_needs(
    id: &str,
    input: &serde_json::Value,
    abilities: &AbilitySet,
) -> Option<(&'static str, Ability)> {
    INPUT_FIELDS
        .iter()
        .find(|(known, field, ability)| {
            *known == id
                && input.get(*field).is_some_and(|value| !value.is_null())
                && !abilities.contains(*ability)
        })
        .map(|(_, field, ability)| (*field, *ability))
}
