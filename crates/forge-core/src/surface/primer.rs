use super::catalogue::{cut, snake, tokens};
use super::ledger::{MAX_COMPACT_AT, MIN_COMPACT_AT};
use crate::agent::AgentMode;
use crate::{ProjectId, SessionId};

pub const PRIMER_MAX_BYTES: usize = 1_000;
pub const SKILLS_LINE_MAX_BYTES: usize = 300;
pub const PACKS_LINE_MAX_BYTES: usize = 120;

const SKILLS_SHOWN: usize = 5;
const SKILL_FIELD_CHARS: usize = 60;
const SKILLS_HEAD: &str = "Skills (forge_read(\"skill\", {\"name\": …}) for one): ";
const PACKS_SHORT: &str = "Skill packs are on: forge_read(\"packs\")";

const PROJECT_BYTES: usize = 120;
const ENGINE_BYTES: usize = 80;
const LEDGER_BYTES: usize = 160;
const NO_LEDGER_PCT: u64 = 50;

const TOOLS_LINE: &str = "Forge tools: forge_find(\"words\") lists what you can read and do here, \
including setting Forge up (Hydra pairs, roles, skills, MCP servers, plugins, settings); \
forge_read(resource), forge_do(action, input), forge_wait(topics, session), forge_batch(steps). \
Ids are integers. Errors say how to fix the call. \
To show a page: browser_navigate, browser.show, not Chrome.";

const HIGH_LINE: &str = "Context is high: update the ledger (forge_do(\"session.ledger.patch\", …)), \
then forge_do(\"session.compact\", {\"then\": \"<next step>\"}) or forge_do(\"session.handoff\", {\"brief\": \"…\"}).";

const HIGH_LINE_READING: &str = "Context is high: update the ledger (forge_do(\"session.ledger.patch\", …)), \
then forge_do(\"session.compact\", {\"then\": \"<next step>\"}).";

const HIGH_LINE_HEAD: &str = "Context is high: update the ledger (forge_do(\"session.ledger.patch\", …)), \
then forge_do(\"session.compact\", {}), tell the lead what is done and what is left, and end your turn.";

const NO_LEDGER_LINE: &str =
    "no ledger yet: forge_do(\"session.ledger.patch\", {\"goal\": \"…\", \"next\": \"…\"})";

#[derive(Debug, Clone, Copy)]
pub struct PrimerFacts<'a> {
    pub project: &'a str,
    pub project_id: ProjectId,
    pub session: SessionId,
    pub mode: AgentMode,
    pub engine: &'a str,
    pub context: Option<(u64, Option<u64>)>,
    pub compact_at_pct: u8,
    pub ledger: Option<&'a str>,
    pub is_head: bool,
    pub tools: bool,
    /// Learning is on: the standing line about saving a lesson.
    pub brain: bool,
    /// A moment the last turn left worth a lesson.
    pub moment: Option<&'a str>,
}

fn clamp_bytes(text: &str, max: usize) -> String {
    let line = cut(text.trim(), max);
    if line.len() <= max {
        return line;
    }
    let mut end = max.saturating_sub('…'.len_utf8());
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &line[..end])
}

pub fn primer(facts: &PrimerFacts<'_>) -> String {
    let mut head = format!(
        "[forge] project \"{}\" #{} · session #{} · {} · {}",
        clamp_bytes(&cut(facts.project, 60), PROJECT_BYTES),
        facts.project_id.0,
        facts.session.0,
        snake(&facts.mode),
        clamp_bytes(&cut(facts.engine, 60), ENGINE_BYTES),
    );
    let pct = facts.context.and_then(|(used, window)| {
        window
            .filter(|window| *window > 0)
            .map(|window| used.saturating_mul(100) / window)
    });
    match (facts.context, pct) {
        (Some((used, Some(window))), Some(pct)) => head.push_str(&format!(
            " · context {} of {} ({pct}%)",
            tokens(used),
            tokens(window)
        )),
        (Some((used, _)), _) => {
            head.push_str(&format!(" · context {} (last turn)", tokens(used)));
        }
        (None, _) => {}
    }
    let threshold = u64::from(facts.compact_at_pct.clamp(MIN_COMPACT_AT, MAX_COMPACT_AT));
    let high = pct.is_some_and(|pct| pct >= threshold);
    let mut lines = vec![head];
    match facts
        .ledger
        .map(|line| clamp_bytes(line, LEDGER_BYTES))
        .filter(|line| !line.is_empty())
    {
        Some(line) => lines.push(line),
        None if high || pct.is_some_and(|pct| pct >= NO_LEDGER_PCT) => {
            lines.push(NO_LEDGER_LINE.to_owned());
        }
        None => {}
    }
    if high {
        lines.push(high_line(facts).to_owned());
    }
    let mut used: usize = lines.iter().map(|line| line.len() + 1).sum();
    if facts.tools {
        used += TOOLS_LINE.len() + 1;
    }
    let mut fits = |line: &str| {
        let fits = used + line.len() <= PRIMER_MAX_BYTES;
        if fits {
            used += line.len() + 1;
        }
        fits
    };
    if let Some(moment) = facts.moment.filter(|line| fits(line)) {
        lines.push(moment.to_owned());
    }
    let standing = facts.tools && facts.brain && !high && fits(super::brain::PRIMER_LINE);
    if facts.tools {
        lines.push(TOOLS_LINE.to_owned());
    }
    if standing {
        lines.push(super::brain::PRIMER_LINE.to_owned());
    }
    lines.join("\n")
}

fn high_line(facts: &PrimerFacts<'_>) -> &'static str {
    match facts.mode {
        _ if facts.is_head => HIGH_LINE_HEAD,
        AgentMode::Build => HIGH_LINE,
        AgentMode::Plan | AgentMode::Ask => HIGH_LINE_READING,
    }
}

fn skills_tail(left: usize) -> String {
    if left == 0 {
        String::new()
    } else {
        format!(" +{left} more: forge_read(\"skills\")")
    }
}

pub fn skills_line(skills: &[(String, String)], budget: usize) -> Option<String> {
    let budget = budget.min(SKILLS_LINE_MAX_BYTES);
    let mut entries: Vec<String> = Vec::new();
    for (name, description) in skills.iter().take(SKILLS_SHOWN) {
        let name = cut(name.trim(), SKILL_FIELD_CHARS);
        let described = match cut(description.trim(), SKILL_FIELD_CHARS) {
            text if text.is_empty() => name.clone(),
            text => format!("{name}: {text}"),
        };
        let left = skills.len() - entries.len() - 1;
        let accepted = [described, name].into_iter().find(|candidate| {
            let joined: usize = entries.iter().map(|entry| entry.len() + 2).sum();
            SKILLS_HEAD.len() + joined + candidate.len() + skills_tail(left).len() <= budget
        });
        match accepted {
            Some(entry) => entries.push(entry),
            None => break,
        }
    }
    if entries.is_empty() {
        return None;
    }
    let left = skills.len() - entries.len();
    Some(format!(
        "{SKILLS_HEAD}{}{}",
        entries.join("; "),
        skills_tail(left)
    ))
}

pub fn packs_line(packs: &[&str], budget: usize) -> Option<String> {
    let budget = budget.min(PACKS_LINE_MAX_BYTES);
    let full = match packs {
        [] => return None,
        [one] => format!(
            "Skill packs on: {one}. forge_read(\"pack\", {{\"id\": \"{one}\"}}) lists its skills."
        ),
        many => format!(
            "Skill packs on: {}. forge_read(\"pack\", {{\"id\": …}}) lists a pack's skills.",
            many.join(", ")
        ),
    };
    [full, PACKS_SHORT.to_owned()]
        .into_iter()
        .find(|line| line.len() <= budget)
}

pub fn primer_with_skills(primer: String, skills: &[(String, String)], packs: &[&str]) -> String {
    let room = PRIMER_MAX_BYTES.saturating_sub(primer.len() + 1);
    let packs = packs_line(packs, room);
    let room = room.saturating_sub(packs.as_ref().map_or(0, |line| line.len() + 1));
    [skills_line(skills, room), packs]
        .into_iter()
        .flatten()
        .fold(primer, |text, line| format!("{text}\n{line}"))
}
