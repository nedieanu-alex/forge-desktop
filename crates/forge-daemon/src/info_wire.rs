use std::path::PathBuf;

use forge_core::SessionId;
use forge_core::acp::AgentId;
use forge_core::agent::TurnRow;
use forge_core::engine::{EngineKind, PlanUsage};
use forge_core::ipc::{EngineInfo, IpcError, PROTOCOL_VERSION, Reply};
use forge_core::ipc_m8::{CallRefusal, InfoCall, InfoReply};
use forge_core::views_m8::{
    AgentToolsView, EngineLimits, InstallRow, LimitRow, LimitWindow, PlanLimitsView, PlanUsageRow,
    TurnKind, UsageRow, UsageView, UsageWho, UsageWindow, VersionView,
};
use forge_core::{UnixMs, now_ms};
use forge_engines::plan_usage::{askable, has_reader};
use forge_mcp::budget::{tool_list_tokens, turn_kinds};
use forge_paths::install_map::InstallMap;
use forge_store::migrate::{MIGRATIONS, latest_version};

use crate::hub::blocking;
use crate::server::{Shared, store_error};
use crate::surface_wire::agent_needs_approval;
use crate::turns::PlanProblems;

const PEOPLE_ONLY: &str =
    "an agent removes or moves an installed tool only after the user allows it on an approval card";

fn refused(refusal: CallRefusal) -> Reply {
    Reply::Info {
        reply: InfoReply::Refused(refusal),
    }
}

fn answer(reply: InfoReply) -> Result<Reply, IpcError> {
    Ok(Reply::Info { reply })
}

fn failed(what: &str, detail: impl ToString) -> Reply {
    refused(CallRefusal::Failed {
        what: what.to_owned(),
        detail: detail.to_string(),
    })
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: InfoCall,
) -> Result<Reply, IpcError> {
    match call {
        InfoCall::PlanUsage => plan_usage(shared).await,
        InfoCall::PlanLimits => plan_limits(shared).await,
        InfoCall::PlanLimitsRefresh => {
            if agent_needs_approval(actor) {
                return Ok(refused(CallRefusal::PeopleOnly {
                    why: REFRESH_ASKS.to_owned(),
                }));
            }
            shared.turns.refresh_plan_usage().await;
            plan_limits(shared).await
        }
        InfoCall::Installs => installs(shared).await,
        InfoCall::InstallRemove { tool } => {
            if agent_needs_approval(actor) {
                return Ok(refused(CallRefusal::PeopleOnly {
                    why: PEOPLE_ONLY.to_owned(),
                }));
            }
            install_remove(shared, tool).await
        }
        InfoCall::InstallMove { tool, to } => {
            if agent_needs_approval(actor) {
                return Ok(refused(CallRefusal::PeopleOnly {
                    why: PEOPLE_ONLY.to_owned(),
                }));
            }
            install_move(shared, tool, to).await
        }
        InfoCall::AgentTools => agent_tools().await,
        InfoCall::UsageByAgent { lead, window } => usage_by_agent(shared, lead, window).await,
        InfoCall::Version => answer(InfoReply::Version(VersionView {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            build: crate::own_build_identity(),
            protocol: PROTOCOL_VERSION,
            schema: latest_version(MIGRATIONS),
            data_dir: shared.data.root().to_path_buf(),
        })),
    }
}

fn engine_name(engine: EngineKind) -> String {
    serde_json::to_value(engine)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

async fn plan_usage(shared: &Shared) -> Result<Reply, IpcError> {
    let rows = blocking(&shared.store, |store| {
        let mut rows: Vec<PlanUsageRow> = Vec::new();
        for project in store.projects()? {
            for session in store.sessions(project.id)? {
                let mut per_engine: Vec<PlanUsageRow> = Vec::new();
                for turn in store.turns(session.id)? {
                    let engine = engine_name(turn.engine);
                    let at = match per_engine.iter().position(|row| row.engine == engine) {
                        Some(at) => at,
                        None => {
                            per_engine.push(PlanUsageRow {
                                engine,
                                session: Some(session.id),
                                title: Some(session.title.clone()),
                                turns: 0,
                                input_tokens: 0,
                                output_tokens: 0,
                            });
                            per_engine.len() - 1
                        }
                    };
                    if let Some(row) = per_engine.get_mut(at) {
                        row.turns += 1;
                        row.input_tokens += turn.input_tokens.unwrap_or(0);
                        row.output_tokens += turn.output_tokens.unwrap_or(0);
                    }
                }
                rows.extend(per_engine);
            }
        }
        Ok(rows)
    })
    .await
    .map_err(|err| store_error(&err))?;
    answer(InfoReply::PlanUsage(rows))
}

const REFRESH_ASKS: &str =
    "an agent checks the plan limits only after the user allows it on an approval card";

async fn plan_limits(shared: &Shared) -> Result<Reply, IpcError> {
    let engines = shared.turns.engines().await;
    let now = now_ms();
    let start = window_start(UsageWindow::Today, now, local_offset_ms());
    let today = blocking(&shared.store, move |store| {
        let mut turns = Vec::new();
        for project in store.projects()? {
            for session in store.sessions(project.id)? {
                turns.extend(in_window(store.turns(session.id)?, start));
                for head in store.heads(session.id)? {
                    turns.extend(in_window(store.turns(head.session)?, start));
                }
            }
        }
        Ok(turns)
    })
    .await
    .map_err(|err| store_error(&err))?;
    answer(InfoReply::PlanLimits(PlanLimitsView {
        engines: engine_limits(
            &engines,
            &shared.turns.plan_usage(),
            &today,
            &shared.turns.plan_usage_problems(),
            now,
        ),
    }))
}

type EngineKey = (EngineKind, Option<AgentId>);

fn product_name(engine: EngineKind) -> String {
    match engine {
        EngineKind::Claude => "Claude Code",
        EngineKind::Codex => "Codex",
        EngineKind::CursorAgent => "Cursor",
        EngineKind::Opencode => "OpenCode",
        EngineKind::AnthropicApi => "Anthropic API",
        EngineKind::OpenAiApi => "OpenAI API",
        EngineKind::Ollama => "Ollama",
        EngineKind::Acp => "Other agent",
    }
    .to_owned()
}

fn key_of(info: &EngineInfo) -> EngineKey {
    (info.kind, info.acp.as_ref().map(|acp| acp.agent.clone()))
}

fn tokens_of<'a>(turns: impl Iterator<Item = &'a TurnRow>) -> Option<u64> {
    let mut used = false;
    let mut total: Option<u64> = None;
    for turn in turns {
        used = true;
        if turn.input_tokens.is_some() || turn.output_tokens.is_some() {
            let sum = turn.input_tokens.unwrap_or(0) + turn.output_tokens.unwrap_or(0);
            total = Some(total.unwrap_or(0) + sum);
        }
    }
    if used { total } else { Some(0) }
}

fn short_window_label(name: &str) -> String {
    if let Some((window, group)) = name.split_once('@') {
        return format!("{}, {group}", short_window_label(window));
    }
    match name {
        "five_hour" | "5h" => "5 hours".to_owned(),
        "day" => "Day".to_owned(),
        "seven_day" | "7d" | "week" => "Week".to_owned(),
        "month" => "Month".to_owned(),
        "period" => "This period".to_owned(),
        other => match other
            .strip_suffix("_min")
            .and_then(|minutes| minutes.parse::<u64>().ok())
        {
            Some(minutes) if minutes >= 2880 => format!("{} days", minutes / 1440),
            Some(minutes) if minutes >= 120 => format!("{} hours", minutes / 60),
            Some(minutes) => format!("{minutes} min"),
            None => match other.strip_prefix("seven_day_") {
                Some(rest) => format!("Week, {}", rest.replace('_', " ")),
                None => other.replace('_', " "),
            },
        },
    }
}

fn window_order(name: &str) -> (&str, u8) {
    let (window, group) = name.split_once('@').unwrap_or((name, ""));
    let rank = match window {
        "five_hour" | "5h" => 0,
        "day" => 1,
        "seven_day" | "7d" | "week" => 2,
        "month" => 3,
        _ => 4,
    };
    (group, rank)
}

fn has_reset(resets_ms: Option<UnixMs>, now: UnixMs) -> bool {
    resets_ms.is_some_and(|at| at <= now)
}

fn engine_limits(
    engines: &[EngineInfo],
    plans: &[PlanUsage],
    today: &[TurnRow],
    problems: &PlanProblems,
    now: UnixMs,
) -> Vec<EngineLimits> {
    let mut keys: Vec<EngineKey> = engines.iter().filter(|e| e.installed).map(key_of).collect();
    for turn in today {
        let key = (turn.engine, turn.agent.clone());
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let mut rows: Vec<EngineLimits> = keys
        .into_iter()
        .map(|key| {
            let (kind, agent) = (key.0, key.1.clone());
            let info = engines.iter().find(|info| key_of(info) == key);
            let name = info
                .and_then(|info| info.acp.as_ref())
                .map(|acp| acp.name.clone())
                .or_else(|| agent.as_ref().map(ToString::to_string))
                .unwrap_or_else(|| product_name(kind));
            let shares = has_reader(kind, agent.as_ref());
            let plan = plans
                .iter()
                .find(|plan| shares && plan.engine == kind && plan.agent == agent);
            let mut windows: Vec<_> = plan
                .map(|plan| plan.windows.iter().collect())
                .unwrap_or_default();
            windows.sort_by(|a, b| window_order(&a.name).cmp(&window_order(&b.name)));
            EngineLimits {
                engine: agent
                    .as_ref()
                    .map_or_else(|| engine_name(kind), ToString::to_string),
                name,
                shares,
                askable: askable(kind, agent.as_ref()) && info.is_some_and(|info| info.installed),
                captured_ms: plan.map(|plan| plan.captured_at_ms),
                windows: windows
                    .into_iter()
                    .filter_map(|window| {
                        let used = window.used_percent?;
                        Some(LimitWindow {
                            label: short_window_label(&window.name),
                            used_percent: (!has_reset(window.resets_at_ms, now))
                                .then_some(used.min(100)),
                            resets_ms: window.resets_at_ms,
                        })
                    })
                    .collect(),
                tokens_today: tokens_of(
                    today
                        .iter()
                        .filter(|turn| turn.engine == kind && turn.agent == agent),
                ),
                problem: problems.get(&(kind, agent)).cloned(),
            }
        })
        .collect();
    rows.sort_by_key(|row| {
        let first = match row.engine.as_str() {
            "claude" => 0,
            "codex" => 1,
            _ => 2,
        };
        (first, row.name.clone())
    });
    rows
}

const DAY_MS: i64 = 86_400_000;

pub(crate) fn window_start(window: UsageWindow, now: UnixMs, utc_offset_ms: i64) -> UnixMs {
    match window {
        UsageWindow::Session => UnixMs::MIN,
        UsageWindow::Today => {
            let local = now.saturating_add(utc_offset_ms);
            local
                .saturating_sub(local.rem_euclid(DAY_MS))
                .saturating_sub(utc_offset_ms)
        }
        UsageWindow::Week => now.saturating_sub(7 * DAY_MS),
    }
}

fn local_offset_ms() -> i64 {
    forge_auto::schedule::local_offset()
        .map_or(0, |offset| i64::from(offset.whole_seconds()) * 1000)
}

fn usage_row(who: UsageWho, label: String, fallback: String, turns: &[TurnRow]) -> UsageRow {
    let counted = turns
        .iter()
        .filter(|turn| turn.input_tokens.is_some() || turn.output_tokens.is_some())
        .count();
    let reported = counted == turns.len();
    let partial = counted > 0 && !reported;
    let shown = reported || partial;
    let input: u64 = turns.iter().filter_map(|turn| turn.input_tokens).sum();
    let output: u64 = turns.iter().filter_map(|turn| turn.output_tokens).sum();
    let engine_line = match turns.last() {
        Some(turn) => {
            let model = turn
                .model
                .as_ref()
                .map_or_else(String::new, |model| format!(" {}", model.as_str()));
            format!("{}{model}", engine_name(turn.engine))
        }
        None => fallback,
    };
    UsageRow {
        who,
        label,
        engine_line,
        input: shown.then_some(input),
        output: shown.then_some(output),
        reported,
        partial,
    }
}

fn in_window(turns: Vec<TurnRow>, start: UnixMs) -> Vec<TurnRow> {
    turns
        .into_iter()
        .filter(|turn| turn.started_ms >= start)
        .collect()
}

fn window_label(name: &str) -> String {
    match name {
        "five_hour" | "5h" => "5 hour window".to_owned(),
        "seven_day" | "7d" | "week" => "this week".to_owned(),
        other if other.ends_with("_min") => {
            format!("{} window", short_window_label(other).trim_end_matches('s'))
        }
        other => other.replace('_', " "),
    }
}

fn engine_label(engine: EngineKind) -> String {
    match engine {
        EngineKind::Claude => "Claude plan".to_owned(),
        EngineKind::Codex => "Codex".to_owned(),
        other => {
            let name = engine_name(other);
            let mut chars = name.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => name,
            }
        }
    }
}

pub(crate) fn limit_rows(plans: &[PlanUsage], now: UnixMs) -> Vec<LimitRow> {
    plans
        .iter()
        .filter(|plan| plan.agent.is_none())
        .flat_map(|plan| {
            plan.windows.iter().filter_map(|window| {
                let used = window
                    .used_percent
                    .filter(|_| !has_reset(window.resets_at_ms, now))?;
                Some(LimitRow {
                    label: format!(
                        "{}, {}",
                        engine_label(plan.engine),
                        window_label(&window.name)
                    ),
                    used_percent: used.min(100),
                    resets_ms: window.resets_at_ms,
                })
            })
        })
        .collect()
}

async fn usage_by_agent(
    shared: &Shared,
    lead: SessionId,
    window: UsageWindow,
) -> Result<Reply, IpcError> {
    let start = window_start(window, now_ms(), local_offset_ms());
    let limits = limit_rows(&shared.turns.plan_usage(), now_ms());
    let view = blocking(&shared.store, move |store| {
        let mut rows = Vec::new();
        let lead_turns = in_window(store.turns(lead)?, start);
        rows.push(usage_row(
            UsageWho::Lead,
            "Lead".to_owned(),
            String::new(),
            &lead_turns,
        ));
        for (index, head) in store.heads(lead)?.into_iter().enumerate() {
            let turns = in_window(store.turns(head.session)?, start);
            rows.push(usage_row(
                UsageWho::Head {
                    id: head.id,
                    role: head.role.as_str().to_owned(),
                    slug: head.slug.as_str().to_owned(),
                },
                format!("Head {}", index + 1),
                engine_name(head.spec.engine),
                &turns,
            ));
        }
        let total_in = rows.iter().filter_map(|row| row.input).sum();
        let total_out = rows.iter().filter_map(|row| row.output).sum();
        Ok(UsageView {
            rows,
            total_in,
            total_out,
            limits,
        })
    })
    .await
    .map_err(|err| store_error(&err))?;
    answer(InfoReply::UsageByAgent(view))
}

async fn installs(shared: &Shared) -> Result<Reply, IpcError> {
    let data = shared.data.clone();
    let opened = tokio::task::spawn_blocking(move || {
        InstallMap::open(&data).map(|map| {
            map.list()
                .iter()
                .map(|entry| InstallRow {
                    tool: entry.name.clone(),
                    version: entry.version.clone(),
                    path: entry.path.clone(),
                    bytes: entry.size_bytes,
                    removable: entry.path.exists(),
                })
                .collect::<Vec<_>>()
        })
    })
    .await;
    match opened {
        Ok(Ok(rows)) => answer(InfoReply::Installs(rows)),
        Ok(Err(err)) => Ok(failed("reading the install map", err)),
        Err(err) => Ok(failed("reading the install map", err)),
    }
}

async fn recorded_path(shared: &Shared, tool: String) -> Result<Option<PathBuf>, String> {
    let data = shared.data.clone();
    tokio::task::spawn_blocking(move || {
        InstallMap::open(&data)
            .map(|map| {
                map.list()
                    .iter()
                    .find(|entry| entry.name == tool)
                    .map(|entry| entry.path.clone())
            })
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

fn not_installed(tool: &str) -> Reply {
    refused(CallRefusal::NotFound {
        what: format!("installed tool `{tool}`; forge_read(\"installs\") lists them"),
    })
}

async fn install_remove(shared: &Shared, tool: String) -> Result<Reply, IpcError> {
    let path = match recorded_path(shared, tool.clone()).await {
        Ok(Some(path)) => path,
        Ok(None) => return Ok(not_installed(&tool)),
        Err(err) => return Ok(failed("reading the install map", err)),
    };
    if tool == crate::voice_wire::PACK_NAME {
        return Ok(match crate::voice_wire::remove(shared).await {
            Ok(_) => answer(InfoReply::InstallRemoved { tool })?,
            Err(err) => failed("removing the voice files", err.message),
        });
    }
    let data = shared.data.clone();
    let name = tool.clone();
    let done =
        tokio::task::spawn_blocking(move || forge_install::uninstall(&data, &name, &path)).await;
    match done {
        Ok(Ok(true)) => answer(InfoReply::InstallRemoved { tool }),
        Ok(Ok(false)) => Ok(not_installed(&tool)),
        Ok(Err(err)) => Ok(failed("removing the tool", err)),
        Err(err) => Ok(failed("removing the tool", err)),
    }
}

async fn install_move(shared: &Shared, tool: String, to: String) -> Result<Reply, IpcError> {
    if tool == crate::voice_wire::PACK_NAME {
        return Ok(refused(CallRefusal::Invalid {
            field: "tool".to_owned(),
            why: "the voice files are not moved; remove them on the voice screen and download them to the new folder".to_owned(),
        }));
    }
    let target = PathBuf::from(&to);
    if !target.is_absolute() {
        return Ok(refused(CallRefusal::Invalid {
            field: "to".to_owned(),
            why: "must be an absolute folder".to_owned(),
        }));
    }
    let from = match recorded_path(shared, tool.clone()).await {
        Ok(Some(path)) => path,
        Ok(None) => return Ok(not_installed(&tool)),
        Err(err) => return Ok(failed("reading the install map", err)),
    };
    let data = shared.data.clone();
    let name = tool.clone();
    let destination = target.clone();
    let done = tokio::task::spawn_blocking(move || {
        forge_install::move_install(&data, &name, &from, &destination, false)
    })
    .await;
    match done {
        Ok(Ok(record)) => answer(InfoReply::InstallMoved {
            tool,
            to: record.path,
        }),
        Ok(Err(err)) => Ok(failed("moving the tool", err)),
        Err(err) => Ok(failed("moving the tool", err)),
    }
}

async fn tokens_for(name: &str) -> Result<Vec<(String, u32)>, String> {
    let (_, scope) = turn_kinds()
        .into_iter()
        .find(|(kind, _)| *kind == name)
        .ok_or_else(|| format!("no turn kind named {name}"))?;
    tool_list_tokens(scope).await.map_err(|err| err.to_string())
}

fn total(tools: &[(String, u32)]) -> u32 {
    tools.iter().fold(0, |sum, (_, n)| sum.saturating_add(*n))
}

async fn agent_tools() -> Result<Reply, IpcError> {
    let built = async {
        let ask_plan = tokens_for("ask/plan").await?;
        let build = tokens_for("build").await?;
        let head = tokens_for("pair-lead build").await?;
        let ui_read = tokens_for("build + ui-read").await?;
        let ui_drive = tokens_for("build + ui-drive").await?;
        let base = total(&build);
        let features = vec![
            ("pair heads".to_owned(), total(&head).saturating_sub(base)),
            ("ui read".to_owned(), total(&ui_read).saturating_sub(base)),
            ("ui drive".to_owned(), total(&ui_drive).saturating_sub(base)),
        ];
        Ok::<_, String>(AgentToolsView {
            kinds: vec![
                (TurnKind::Build, build),
                (TurnKind::Plan, ask_plan.clone()),
                (TurnKind::Ask, ask_plan),
                (TurnKind::Head, head),
            ],
            features,
        })
    }
    .await;
    match built {
        Ok(view) => answer(InfoReply::AgentTools(view)),
        Err(err) => Ok(failed("listing the agent tools", err)),
    }
}
