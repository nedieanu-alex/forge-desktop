use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, CornerRadius, Rect, Ui, vec2};
use forge_auto::form::{BodyDoc, CmdDoc, DeployDoc, StepDoc, TriggerDoc, command_text};
use forge_core::ipc_workflow::{
    RunState, RunStepRow, RunSummary, StepKind, StepState, TriggerKind, WfState, WorkflowRow,
};
use forge_core::{UnixMs, now_ms};

use super::{AutomationsState, clean, duration_text, run_label};
use crate::artifacts::ago_label;
use crate::icons::{self, Icon};
use crate::theme::{Theme, font_regular};

pub const ICON_BOX: f32 = 34.0;
pub const ICON_GLYPH: f32 = 18.0;

pub fn icon_box(ui: &Ui, theme: &Theme, rect: Rect, icon: Icon, on: bool) {
    let c = theme.colors;
    let (fill, ink) = if on {
        (theme.accent_tint(c.surface), c.accent_ink)
    } else {
        (c.selected, c.text_2)
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme.radii.r9), fill);
    icon.paint(
        ui,
        Rect::from_center_size(rect.center(), vec2(ICON_GLYPH, ICON_GLYPH)),
        ink,
    );
}

pub fn row_icon(row: &WorkflowRow) -> Icon {
    if row.kinds.contains(&StepKind::Deploy) {
        return icons::ARROW_UP;
    }
    if row.kinds.contains(&StepKind::Seo) || row.triggers.contains(&TriggerKind::Seo) {
        return icons::SEARCH;
    }
    match row.triggers.first() {
        Some(TriggerKind::Schedule) => icons::CLOCK,
        Some(TriggerKind::Git) => icons::GIT,
        Some(TriggerKind::Webhook) => icons::BOLT,
        _ => icons::AUTOMATIONS,
    }
}

pub fn template_icon(id: &str) -> Icon {
    match id {
        "update-packages" => icons::CLOCK,
        "branch-review" => icons::GIT,
        "site-audit" => icons::SEARCH,
        _ => icons::ARROW_UP,
    }
}

pub fn body_icon(body: &BodyDoc) -> Icon {
    match body {
        BodyDoc::Script { .. } => icons::TERMINAL,
        BodyDoc::Do { .. } => icons::ACTION,
        BodyDoc::Agent { .. } => icons::SESSIONS,
        BodyDoc::Gate { .. } => icons::CHECK,
        BodyDoc::Merge { .. }
        | BodyDoc::Tag { .. }
        | BodyDoc::Push { .. }
        | BodyDoc::Branch { .. }
        | BodyDoc::Back => icons::GIT,
        BodyDoc::Deploy { .. } => icons::ARROW_UP,
        BodyDoc::Browser { .. } => icons::BROWSER,
        BodyDoc::Seo { .. } => icons::SEO,
    }
}

pub fn trigger_icon(triggers: &[TriggerDoc]) -> Icon {
    match triggers.first() {
        Some(TriggerDoc::Every { .. } | TriggerDoc::At { .. }) => icons::CLOCK,
        Some(TriggerDoc::Branch { .. } | TriggerDoc::Tag { .. }) => icons::GIT,
        Some(TriggerDoc::Seo { .. }) => icons::SEARCH,
        Some(TriggerDoc::Webhook) => icons::BOLT,
        _ => icons::AUTOMATIONS,
    }
}

pub fn trigger_sub(triggers: &[TriggerDoc]) -> &'static str {
    match triggers.first() {
        Some(TriggerDoc::Every { .. } | TriggerDoc::At { .. }) => "While Forge is open",
        Some(TriggerDoc::Branch { .. } | TriggerDoc::Tag { .. }) => {
            "Forge watches this project's git"
        }
        Some(TriggerDoc::Seo { .. }) => "After the audit finishes in SEO",
        Some(TriggerDoc::Webhook) => "A call from this computer",
        _ => "Only when you start it",
    }
}

pub fn step_title(step: &StepDoc) -> String {
    if !step.name.trim().is_empty() {
        return step.name.clone();
    }
    match &step.body {
        BodyDoc::Script { .. } => "Run a command",
        BodyDoc::Do { .. } => "Do a Forge action",
        BodyDoc::Agent { .. } => "Ask an agent",
        BodyDoc::Gate { .. } => "Ask me",
        BodyDoc::Merge { .. } => "Merge a branch",
        BodyDoc::Tag { .. } => "Add a git tag",
        BodyDoc::Push { .. } => "Push to a remote",
        BodyDoc::Branch { .. } => "Start a branch",
        BodyDoc::Back => "Go back to my branch",
        BodyDoc::Deploy { .. } => "Deploy",
        BodyDoc::Browser { .. } => "Check pages",
        BodyDoc::Seo { .. } => "Audit a site",
    }
    .to_owned()
}

fn command_line(cmd: &CmdDoc) -> String {
    let text = command_text(cmd);
    if text.trim().is_empty() {
        "No command yet".to_owned()
    } else {
        text
    }
}

pub fn engine_name(engine: &str) -> &str {
    match engine {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "cursor_agent" => "Cursor",
        "opencode" => "OpenCode",
        "anthropic_api" => "Anthropic API",
        "open_ai_api" => "OpenAI API",
        "ollama" => "Ollama",
        "acp" => "ACP agent",
        "" => "The default agent",
        other => other,
    }
}

pub fn on_own_branch(before: &[StepDoc]) -> bool {
    before
        .iter()
        .rev()
        .find_map(|step| match step.body {
            BodyDoc::Branch { .. } => Some(true),
            BodyDoc::Back => Some(false),
            _ => None,
        })
        .unwrap_or(false)
}

pub fn step_line(state: &AutomationsState, step: &StepDoc, branched: bool) -> String {
    if !step.what.trim().is_empty() {
        return step.what.clone();
    }
    match &step.body {
        BodyDoc::Script { cmd, .. } => command_line(cmd),
        BodyDoc::Do { action, .. } => action.clone(),
        BodyDoc::Agent { engine, mode, .. } => {
            if branched {
                return format!("{}, on its own branch", engine_name(engine));
            }
            let how = match mode.as_str() {
                "build" => "changes files",
                "ask" => "asks before each change",
                _ => "reads and plans only",
            };
            format!("{}, {how}", engine_name(engine))
        }
        BodyDoc::Gate { message } => message.clone(),
        BodyDoc::Merge { from, into } => format!("{from} into {into}"),
        BodyDoc::Tag { tag } => tag.clone(),
        BodyDoc::Push { remote, refs } => format!("{} to {remote}", refs.join(", ")),
        BodyDoc::Branch { name, from } => format!("{name} from {from}"),
        BodyDoc::Back => "Only when nothing is left uncommitted".to_owned(),
        BodyDoc::Deploy { how, .. } => match how {
            DeployDoc::Run { cmd, .. } => command_line(cmd),
            DeployDoc::Ssh { server, .. } => format!("On the server {server}"),
        },
        BodyDoc::Browser { pages, .. } => format!("Opens {}", pages.join(", ")),
        BodyDoc::Seo { site, .. } => site
            .parse::<i64>()
            .ok()
            .and_then(|_| site.parse().ok())
            .map(|id| state.site_name(forge_core::ipc_seo::SiteId(id)))
            .unwrap_or_else(|| "No website picked yet".to_owned()),
    }
}

pub fn step_status(theme: &Theme, row: Option<&RunStepRow>) -> Option<(String, Color32)> {
    let c = theme.colors;
    let row = row?;
    let took = row
        .ms
        .map(|ms| format!(" \u{b7} {}", duration_text(ms)))
        .unwrap_or_default();
    Some(match row.state {
        StepState::Passed if row.kind == StepKind::Gate => ("approved".to_owned(), c.text_muted),
        StepState::Passed => (format!("passed{took}"), c.ok),
        StepState::Failed => (format!("failed{took}"), c.error),
        StepState::Running => ("running".to_owned(), c.warn),
        StepState::Waiting => ("waiting for you".to_owned(), c.warn),
        StepState::Skipped => ("skipped".to_owned(), c.text_muted),
        StepState::Stopped => (format!("stopped{took}"), c.warn),
        StepState::Pending => return None,
    })
}

fn ahead(at: UnixMs, now: UnixMs) -> String {
    let minutes = ((at - now).max(0) / 60_000).max(1);
    match minutes {
        1..=59 => format!("next in {minutes} min"),
        60..=1_439 => format!("next in {} h", minutes / 60),
        _ => {
            let days = (minutes + 720) / 1_440;
            format!("next in {days} day{}", if days == 1 { "" } else { "s" })
        }
    }
}

fn last_words(run: &RunSummary, now: UnixMs) -> String {
    format!(
        "{} {}",
        run_label(run.state),
        ago_label(run.started_ms, now)
    )
}

pub fn row_status(row: &WorkflowRow) -> String {
    let now = now_ms();
    if row.waiting.is_some() {
        return "waiting for you".to_owned();
    }
    match row.state {
        WfState::Invalid => return "has a problem".to_owned(),
        WfState::Changed => return "changed, off until you turn it on".to_owned(),
        WfState::On | WfState::Off => {}
    }
    let last = row.last_run.as_ref();
    if let Some(run) = last
        && !run.state.is_finished()
    {
        return run_label(run.state).to_owned();
    }
    let recent =
        last.filter(|run| run.state != RunState::Passed || now - run.started_ms < 86_400_000);
    match (
        recent,
        row.next_at.filter(|_| row.state == WfState::On),
        last,
    ) {
        (Some(run), _, _) => last_words(run, now),
        (None, Some(next), _) => ahead(next, now),
        (None, None, Some(run)) => last_words(run, now),
        (None, None, None) => "never run".to_owned(),
    }
}

pub fn short_status(row: &WorkflowRow) -> String {
    let status = row_status(row);
    if row.state == WfState::Off && row.waiting.is_none() {
        "off".to_owned()
    } else {
        status
    }
}

pub fn list_status(row: &WorkflowRow) -> String {
    let status = short_status(row);
    if row.waiting.is_some() || row.state != WfState::On {
        return status;
    }
    let Some(when) = row.about.first() else {
        return status;
    };
    let when = if when.starts_with("When I press") {
        "by hand".to_owned()
    } else {
        let head = when.split(" at ").next().unwrap_or(when);
        forge_auto::plain::lower_first(head)
    };
    let state = match (&row.last_run, status.strip_prefix("next ")) {
        (_, Some(next)) => next.to_owned(),
        (Some(run), None) => run_label(run.state).to_owned(),
        (None, None) => status,
    };
    format!("{when} \u{b7} {state}")
}

pub fn status_dot(theme: &Theme, row: &WorkflowRow) -> Color32 {
    let c = theme.colors;
    if row.waiting.is_some() {
        return c.warn;
    }
    match row.state {
        WfState::Invalid => c.error,
        WfState::Changed => c.warn,
        WfState::Off => c.text_disabled,
        WfState::On => match row.last_run.as_ref().map(|run| run.state) {
            Some(RunState::Failed | RunState::RolledBack) => c.error,
            Some(RunState::Waiting | RunState::Stopped | RunState::Running) => c.warn,
            _ => c.ok,
        },
    }
}

pub fn run_colour(theme: &Theme, state: RunState) -> Color32 {
    let c = theme.colors;
    match state {
        RunState::Passed => c.ok,
        RunState::Running | RunState::Waiting | RunState::Stopped | RunState::Skipped => c.warn,
        RunState::Failed | RunState::RolledBack => c.error,
    }
}

pub fn sentence_job(theme: &Theme, parts: &[String], ink: Color32, width: f32) -> LayoutJob {
    let c = theme.colors;
    let plain = TextFormat {
        font_id: font_regular(theme.text.small),
        color: ink,
        ..Default::default()
    };
    let arrow = TextFormat {
        font_id: font_regular(theme.text.small),
        color: c.text_disabled,
        ..Default::default()
    };
    let mut job = LayoutJob::default();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            job.append("\u{2192}", theme.space.s6, arrow.clone());
        }
        job.append(
            &clean(part, 160),
            if index > 0 { theme.space.s6 } else { 0.0 },
            plain.clone(),
        );
    }
    job.wrap = TextWrapping {
        max_width: width.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        ..Default::default()
    };
    job
}
