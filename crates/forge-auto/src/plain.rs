use std::time::Duration;

use forge_core::agent::AgentMode;
use forge_core::ipc_seo::SiteId;
use forge_core::surface::catalogue::catalogue;

use crate::model::{Cmd, GitOp, Schedule, Step, StepBody, Trigger, Workflow};
use crate::validate::INDEX_PING;

pub const NAME_CUT: usize = 40;
const WEEKDAYS: u8 = 0b0001_1111;
const DAY_WORDS: [(&str, &str); 7] = [
    ("Monday", "Mon"),
    ("Tuesday", "Tue"),
    ("Wednesday", "Wed"),
    ("Thursday", "Thu"),
    ("Friday", "Fri"),
    ("Saturday", "Sat"),
    ("Sunday", "Sun"),
];

pub fn sentence(wf: &Workflow, site: &dyn Fn(SiteId) -> Option<String>) -> Vec<String> {
    let mut parts = vec![when(&wf.triggers, site)];
    let mut skip = false;
    for (index, step) in wf.steps.iter().enumerate() {
        if std::mem::take(&mut skip) || plumbing(step) {
            continue;
        }
        if matches!(step.body, StepBody::Gate { .. }) {
            let merges = wf.steps[index + 1..]
                .iter()
                .find(|next| !plumbing(next))
                .is_some_and(|next| matches!(next.body, StepBody::Git(GitOp::Merge { .. })));
            if merges {
                parts.push("ask me before merging".to_owned());
                skip = true;
                continue;
            }
        }
        let text = phrase(step, site);
        if parts.last() != Some(&text) {
            parts.push(text);
        }
    }
    parts
}

pub fn when(triggers: &[Trigger], site: &dyn Fn(SiteId) -> Option<String>) -> String {
    let automatic: Vec<&Trigger> = triggers
        .iter()
        .filter(|trigger| !matches!(trigger, Trigger::Manual))
        .collect();
    if automatic.is_empty() {
        return "When I press Run".to_owned();
    }
    let mut out = String::new();
    for trigger in automatic {
        let text = one_trigger(trigger, site);
        if out.is_empty() {
            out = text;
        } else {
            out.push_str(" or ");
            out.push_str(&lower_first(&text));
        }
    }
    out
}

fn one_trigger(trigger: &Trigger, site: &dyn Fn(SiteId) -> Option<String>) -> String {
    match trigger {
        Trigger::Manual => "When I press Run".to_owned(),
        Trigger::Schedule(schedule) => scheduled(schedule),
        Trigger::GitBranch(branch) => format!("When {branch} changes"),
        Trigger::GitTag(tag) => format!("When a {tag} tag is added"),
        Trigger::Seo {
            site: id,
            min_errors,
        } => {
            let name = site_name(*id, site);
            match min_errors {
                0 => format!("After an audit of {name}"),
                1 => format!("When an audit of {name} finds an error"),
                n => format!("When an audit of {name} finds {n} errors"),
            }
        }
        Trigger::Webhook => "When a webhook is called".to_owned(),
    }
}

fn scheduled(schedule: &Schedule) -> String {
    if let Some(every) = schedule.every {
        return format!("Every {}", span_words(every));
    }
    let (hour, minute) = schedule.at.unwrap_or_default();
    let at = format!("{hour:02}:{minute:02}");
    let days: Vec<usize> = (0..7u8)
        .filter(|day| schedule.on_day(*day))
        .map(usize::from)
        .collect();
    if schedule.days == Schedule::EVERY_DAY {
        let part = match hour {
            0..=4 | 21.. => "night",
            5..=11 => "morning",
            _ => "day",
        };
        return format!("Every {part} at {at}");
    }
    if schedule.days == WEEKDAYS {
        return format!("Weekdays at {at}");
    }
    if let [day] = days[..] {
        return format!("Every {} at {at}", DAY_WORDS[day].0);
    }
    let names: Vec<&str> = days.iter().map(|day| DAY_WORDS[*day].1).collect();
    format!("{} at {at}", names.join(", "))
}

fn span_words(every: Duration) -> String {
    let secs = every.as_secs();
    let (n, unit) = if secs.is_multiple_of(86_400) {
        (secs / 86_400, "day")
    } else if secs.is_multiple_of(3_600) {
        (secs / 3_600, "hour")
    } else if secs.is_multiple_of(60) {
        (secs / 60, "minute")
    } else {
        (secs, "second")
    };
    if n == 1 {
        unit.to_owned()
    } else {
        format!("{n} {unit}s")
    }
}

pub fn site_name(id: SiteId, site: &dyn Fn(SiteId) -> Option<String>) -> String {
    site(id).map_or_else(|| format!("site {}", id.0), |name| cut(&name, NAME_CUT))
}

fn plumbing(step: &Step) -> bool {
    if matches!(step.body, StepBody::Git(GitOp::Branch { .. } | GitOp::Back)) {
        return true;
    }
    let StepBody::Script {
        cmd: Cmd::Argv(argv),
        ..
    } = &step.body
    else {
        return false;
    };
    let mut words = argv.iter().map(String::as_str);
    words.next() == Some("git") && matches!(words.next(), Some("switch" | "checkout" | "diff"))
}

fn named(step: &Step) -> Option<String> {
    (step.name != step.id.as_str()).then(|| lower_first(&cut(&step.name, NAME_CUT)))
}

pub fn phrase(step: &Step, site: &dyn Fn(SiteId) -> Option<String>) -> String {
    match &step.body {
        StepBody::Script { cmd, .. } => named(step).unwrap_or_else(|| {
            let text = match cmd {
                Cmd::Argv(argv) => argv.join(" "),
                Cmd::Shell(text) => text.clone(),
            };
            format!("run {}", cut(&text, NAME_CUT))
        }),
        StepBody::Do { action, .. } => named(step).unwrap_or_else(|| {
            catalogue().action(action).map_or_else(
                |_| {
                    if action == INDEX_PING {
                        "ping the index".to_owned()
                    } else {
                        action.clone()
                    }
                },
                |spec| lower_first(spec.label),
            )
        }),
        StepBody::Agent { mode, .. } => named(step).unwrap_or_else(|| {
            match mode {
                AgentMode::Plan => "agent reads and reports",
                AgentMode::Ask => "agent works and asks first",
                AgentMode::Build => "agent makes changes",
            }
            .to_owned()
        }),
        StepBody::Gate { .. } => "ask me".to_owned(),
        StepBody::Git(GitOp::Merge { into, .. }) => format!("merge into {into}"),
        StepBody::Git(GitOp::Tag { name }) => format!("tag {}", tag_words(name)),
        StepBody::Git(GitOp::Push { .. }) => "publish".to_owned(),
        StepBody::Git(GitOp::Branch { name, .. }) => format!("start {name}"),
        StepBody::Git(GitOp::Back) => "go back".to_owned(),
        StepBody::Deploy { .. } => named(step).unwrap_or_else(|| "deploy".to_owned()),
        StepBody::Browser { server, .. } => format!("check {server} in the browser"),
        StepBody::SeoAudit { site: id, .. } => format!("audit {}", site_name(*id, site)),
    }
}

fn tag_words(name: &str) -> String {
    if name.contains("{{") {
        "the release".to_owned()
    } else {
        cut(name, NAME_CUT)
    }
}

pub fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let rest = chars.as_str();
    if rest.chars().next().is_some_and(char::is_uppercase) {
        return text.to_owned();
    }
    first.to_lowercase().collect::<String>() + rest
}

fn cut(text: &str, max: usize) -> String {
    let flat: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let flat = flat.trim();
    if flat.chars().count() <= max {
        return flat.to_owned();
    }
    let mut out: String = flat.chars().take(max.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}
