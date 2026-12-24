use std::future::Future;
use std::path::PathBuf;

use forge_core::ipc::{IpcError, IpcErrorCode};
use forge_core::ipc_term::TermRequest;
use forge_core::surface::BindCtx;
use forge_core::surface::approval::{EVERYTHING, FULL};
use forge_core::surface::engine_permission::{BASH_ANY, PermissionAsk, exact_key, rule_key};
use forge_core::surface::ordinary::{Shell, Typed, typed};
use forge_core::views_m8::RuleRow;
use forge_core::{ProjectId, SessionId};
use forge_store::StoreError;
use serde_json::json;

use crate::hub::blocking;
use crate::permission_wire::{is_ordinary, looks_stay, names_closed_files, place};
use crate::rules_wire::{Step, covering_step};
use crate::server::Shared;
use crate::surface_wire::{current_actor, current_approval};
use crate::terminals::{resolve_shell, shell_language};

const LINE_BYTES: usize = 1000;
const NOT_AT_A_PROMPT: &str = "Something may already be typed or running in this terminal";

pub(crate) enum Pass {
    Line {
        leaves_a_prompt: bool,
        rule: Option<RuleRow>,
    },
    Ruled(RuleRow),
    Closed,
    Ask {
        key: String,
        exact: Option<String>,
        ordinary: bool,
        forge_files: bool,
        notes: Vec<String>,
    },
}

tokio::task_local! {
    static LINE: bool;
}

pub(crate) async fn with_line<T>(leaves_a_prompt: bool, work: impl Future<Output = T>) -> T {
    LINE.scope(leaves_a_prompt, work).await
}

pub(crate) fn admitted() -> Result<Option<bool>, IpcError> {
    let line = LINE.try_with(|line| *line).ok();
    if line.is_none() && current_actor().is_some() && !current_approval() {
        return Err(IpcError {
            code: IpcErrorCode::HeadRefused,
            message: "an agent's terminal command needs a check first; use terminal.run".into(),
        });
    }
    Ok(line)
}

pub(crate) fn changed() -> IpcError {
    IpcError {
        code: IpcErrorCode::SessionBusy,
        message: "something else was typed in this terminal; nothing was typed, so use terminal.run or a new terminal.open".into(),
    }
}

struct Job {
    lines: Vec<String>,
    shell: Option<Shell>,
    cwd: PathBuf,
    live: bool,
    at_prompt: bool,
}

async fn job(shared: &Shared, request: &TermRequest) -> Result<Option<Job>, StoreError> {
    match request {
        TermRequest::Open { spec } => {
            let Some(command) = &spec.command else {
                return Ok(None);
            };
            let chosen = blocking(&shared.store, |s| s.kv_get("terminal.shell")).await?;
            let shell = resolve_shell(chosen.as_deref())
                .ok()
                .and_then(|shell| shell_language(&shell));
            Ok(Some(Job {
                lines: vec![command.clone()],
                shell,
                cwd: spec.cwd.clone(),
                live: false,
                at_prompt: true,
            }))
        }
        TermRequest::Input { terminal, data } => {
            let Ok(info) = shared.terminals.state(*terminal) else {
                return Ok(None);
            };
            Ok(Some(Job {
                lines: whole_lines(data.as_slice()).unwrap_or_default(),
                shell: shell_language(&info.shell),
                cwd: info.cwd,
                live: true,
                at_prompt: shared.terminals.at_prompt(*terminal),
            }))
        }
        _ => Ok(None),
    }
}

fn whole_lines(data: &[u8]) -> Option<Vec<String>> {
    let text = std::str::from_utf8(data).ok()?.strip_suffix('\r')?;
    let lines: Vec<String> = text.split('\r').map(str::to_owned).collect();
    lines
        .iter()
        .all(|line| {
            line.len() <= LINE_BYTES && !line.contains('!') && !line.chars().any(char::is_control)
        })
        .then_some(lines)
}

fn tool_of(shell: Shell) -> &'static str {
    match shell {
        Shell::Bash => "Bash",
        Shell::PowerShell => "PowerShell",
    }
}

fn asked(tool: &str, command: &str) -> PermissionAsk {
    PermissionAsk {
        tool_name: tool.to_owned(),
        input: json!({ "command": command }),
        tool_use_id: None,
    }
}

pub(crate) async fn judge(
    shared: &Shared,
    ctx: &BindCtx,
    own: ProjectId,
    me: SessionId,
    request: &TermRequest,
) -> Result<Option<Pass>, StoreError> {
    let Some(job) = job(shared, request).await? else {
        return Ok(None);
    };
    let place = place(shared, me).await?;
    let mut roots = vec![ctx.root.to_string_lossy().into_owned()];
    if ctx.project == place.project {
        roots.extend(place.roots);
    }
    let known = job.shell.filter(|_| job.at_prompt && !job.lines.is_empty());
    let seen: Vec<Typed> = known.map_or_else(Vec::new, |shell| {
        job.lines
            .iter()
            .map(|line| typed(line, shell, &roots))
            .collect()
    });
    let one_after_another = seen
        .split_last()
        .is_some_and(|(_, before)| before.iter().all(|line| line.leaves_a_prompt));
    let reads = seen.iter().all(|line| line.reads);
    let cwd = ctx.root.join(&job.cwd);
    let stays = !reads
        || known.is_some_and(|shell| {
            job.lines
                .iter()
                .all(|line| looks_stay(&roots, &cwd, line, shell))
        });
    if one_after_another && reads && stays {
        return Ok(Some(Pass::Line {
            leaves_a_prompt: seen.iter().all(|line| line.leaves_a_prompt),
            rule: None,
        }));
    }
    let key = match (known, job.lines.as_slice()) {
        (Some(_), [line]) => rule_key(&asked("Bash", line)),
        _ => BASH_ANY.to_owned(),
    };
    let exact = match (known, job.lines.as_slice()) {
        (Some(shell), [line]) => exact_key(&asked(tool_of(shell), line)),
        _ => None,
    };
    let forge_files = names_closed_files(shared, &job.lines.join("\n"), me).await;
    let ruled = |rule: RuleRow| {
        if job.live && !matches!(rule.action.as_str(), EVERYTHING | FULL) {
            Pass::Line {
                leaves_a_prompt: false,
                rule: Some(rule),
            }
        } else {
            Pass::Ruled(rule)
        }
    };
    let step = Step {
        key: &key,
        exact: exact.as_deref(),
        forge_files,
    };
    if let Some(rule) = covering_step(shared, step, ctx.project, own, me).await? {
        return Ok(Some(ruled(rule)));
    }
    let mut his = crate::his_rules::Step::NotHis;
    if let Some(shell) = known {
        let ask = asked(tool_of(shell), &job.lines.join("\n"));
        his = crate::his_rules::step(shared, me, &ask, &cwd).await?;
        if his != crate::his_rules::Step::NotHis && forge_files {
            return Ok(Some(Pass::Closed));
        }
        if his == crate::his_rules::Step::Runs {
            let rule = crate::his_rules::rule(own, crate::his_rules::CAREFUL);
            return Ok(Some(ruled(rule)));
        }
    }
    let ordinary = ctx.project == own
        && stays
        && one_after_another
        && known
            .zip(place.folder.as_ref())
            .zip(job.lines.last())
            .is_some_and(|((shell, folder), line)| {
                is_ordinary(&asked(tool_of(shell), line), folder, Some(&job.cwd))
            });
    if ordinary && let Some(rule) = crate::rules_wire::covering_auto(shared, own, me).await? {
        return Ok(Some(ruled(rule)));
    }
    if forge_files && crate::rules_wire::full_for(shared, &key, ctx.project, own, me).await? {
        return Ok(Some(Pass::Closed));
    }
    let mut notes = if job.live && !job.at_prompt {
        vec![NOT_AT_A_PROMPT.to_owned()]
    } else {
        Vec::new()
    };
    if let crate::his_rules::Step::Asks(why) = his {
        notes.push(format!("Asks because {why}"));
    }
    Ok(Some(Pass::Ask {
        key,
        exact,
        forge_files,
        ordinary,
        notes,
    }))
}
