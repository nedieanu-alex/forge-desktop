use forge_core::agent::AgentMode;
use forge_core::index::IndexCall;
use forge_core::ipc::Request;
use forge_core::ipc_m8::{EVERY_SKILL, LibraryCall, McpCall, PlannerCall, RoleDoc, Where};
use forge_core::ipc_plugins::PluginCall;
use forge_core::ipc_session::SessionCall;
use forge_core::settings::TOOLS_DIR;
use forge_core::surface::index::INDEX_PAGE;
use forge_core::surface::{SurfaceError, SurfaceErrorCode, mcp, plugins};
use forge_index::install::{check_target, install_plan};
use forge_paths::resolve::reaches_system_drive;

use crate::server::Shared;

fn refused(message: String, next: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: format!("{message}; nothing was asked"),
        valid: Vec::new(),
        example: None,
        next: Some(next.to_owned()),
    }
}

const FIRST_LINES: usize = 3;
const LINE_CHARS: usize = 160;

fn mode_word(mode: AgentMode) -> &'static str {
    match mode {
        AgentMode::Plan => "plan",
        AgentMode::Ask => "ask",
        AgentMode::Build => "build",
    }
}

fn first_lines(what: &str, text: &str) -> Vec<String> {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let mut notes = vec![format!(
        "{what}: {} bytes, {} lines; the first {}:",
        text.len(),
        text.lines().count(),
        lines.len().min(FIRST_LINES)
    )];
    notes.extend(lines.iter().take(FIRST_LINES).map(|line| {
        let shown: String = line.chars().take(LINE_CHARS).collect();
        if shown.len() < line.len() {
            format!("  {shown}…")
        } else {
            format!("  {shown}")
        }
    }));
    notes
}

fn asked_nothing(err: SurfaceError) -> SurfaceError {
    SurfaceError {
        message: format!("{}; nothing was asked", err.message),
        ..err
    }
}

/// Refused before the card, so nobody is asked about an agent that would not be saved.
async fn refuse_unknown_skills(shared: &Shared, doc: &RoleDoc) -> Result<(), SurfaceError> {
    let actor = crate::surface_wire::current_actor();
    let refusal = crate::library_wire::unknown_skills(shared, actor, Where::Yours, doc)
        .await
        .map_err(|err| internal(&err.message))?;
    match refusal {
        Some(refusal) => Err(refused(
            refusal.to_string(),
            forge_core::surface::library::UNKNOWN_SKILL_NEXT,
        )),
        None => Ok(()),
    }
}

async fn yours_save(
    shared: &Shared,
    doc: &RoleDoc,
    rev: Option<u64>,
) -> Result<crate::library_wire::YoursSave, SurfaceError> {
    let actor = crate::surface_wire::current_actor();
    crate::library_wire::check_yours(shared, actor, &doc.id, rev)
        .await
        .map_err(|err| internal(&err.message))?
        .map_err(|refusal| refused(refusal.to_string(), "save again with \"at\": \"project\""))
}

/// Checks an agent's Forge-setup call before the person is asked and returns the lines the
/// card adds to the action's intent. It may complete the call with what the card shows.
pub(crate) async fn card_notes(
    shared: &Shared,
    id: &str,
    typed: &mut Request,
) -> Result<Vec<String>, SurfaceError> {
    match typed {
        Request::Mcp { call } => crate::mcp_wire::card_notes(shared, call)
            .await
            .map_err(|err| internal(&err.message))?
            .map_err(|refusal| asked_nothing(mcp::teach(refusal, id))),
        Request::Plugins { call } => crate::plugins_wire::card_notes(shared, call)
            .await
            .map_err(|refusal| asked_nothing(plugins::teach(refusal, id))),
        Request::Pc { call } => crate::pc_wire::card_notes(shared, call)
            .await
            .map_err(asked_nothing),
        Request::Index {
            call: IndexCall::Install { dest, version, .. },
            ..
        } => {
            if dest.as_os_str().is_empty() {
                let chosen = crate::mcp_wire::tools_dir(shared)
                    .await
                    .map_err(|err| internal(&err.message))?;
                let Some(chosen) = chosen else {
                    return Err(refused(
                        format!("the user has not chosen where tools go ({TOOLS_DIR})"),
                        "ask the user to choose a tools folder in Settings › Installed tools, or pass an absolute dest",
                    ));
                };
                *dest = chosen;
            }
            if !dest.is_absolute() {
                return Err(refused(
                    "`dest` must be an absolute folder".to_owned(),
                    "forge_do(\"index.install\", {}) uses the tools folder the user chose",
                ));
            }
            if reaches_system_drive(dest) {
                return Err(refused(
                    format!("{} is on the system drive", dest.display()),
                    &format!(
                        "give a dest off the system drive, or the user installs it in {INDEX_PAGE}"
                    ),
                ));
            }
            let plan = install_plan(dest.clone()).map_err(|err| {
                refused(
                    err.to_string(),
                    &format!("the user installs it in {INDEX_PAGE}"),
                )
            })?;
            check_target(&shared.data, &plan.dest).map_err(|err| {
                refused(
                    err.to_string(),
                    "forge_do(\"index.install\", {\"dest\": …}) with a folder that does not hold one",
                )
            })?;
            version.clone_from(&plan.version);
            Ok(vec![
                format!("CodeGraph {} (pinned, sha256 checked)", plan.version),
                format!("source: {}", plan.url),
                format!("size: {} bytes", plan.size),
                format!("folder: {}", plan.dest.display()),
            ])
        }
        Request::Library {
            call: LibraryCall::PackSet { id, .. },
        } => {
            let Some(pack) = forge_packs::pack(id) else {
                return Err(refused(
                    format!("there is no skill pack `{id}`"),
                    "forge_read(\"packs\") lists the packs",
                ));
            };
            let skills: Vec<&str> = pack.skills.iter().map(|file| file.name).collect();
            let mut notes = vec![
                format!("{}: {}", pack.label, pack.description),
                format!(
                    "from {} ({} licence), {}",
                    pack.source, pack.licence, pack.url
                ),
                format!("skills: {}", skills.join(", ")),
            ];
            if !pack.roles.is_empty() {
                let roles: Vec<&str> = pack.roles.iter().map(|file| file.name).collect();
                notes.push(format!("roles: {}", roles.join(", ")));
            }
            Ok(notes)
        }
        Request::Library { call } => {
            let (kind, at) = match call {
                LibraryCall::SkillSave { at, .. }
                | LibraryCall::SkillRemove { at, .. }
                | LibraryCall::SkillRestore { at, .. } => ("skills", *at),
                LibraryCall::RoleSave { at, .. }
                | LibraryCall::RoleRemove { at, .. }
                | LibraryCall::RoleRestore { at, .. } => ("roles", *at),
                _ => return Ok(Vec::new()),
            };
            if at != Where::Yours {
                return Ok(Vec::new());
            }
            let folder = if kind == "skills" {
                shared.data.skills_dir()
            } else {
                shared.data.roles_dir()
            }
            .map_err(|err| internal(&err.to_string()))?;
            let mut notes = vec![format!("app-wide folder: {}", folder.display())];
            match call {
                LibraryCall::RoleSave { doc, rev, .. } => {
                    let found = yours_save(shared, doc, *rev).await?;
                    refuse_unknown_skills(shared, doc).await?;
                    if found.wins_over_project {
                        notes.push(format!(
                            "this project has an agent `{}` too; this one wins over it",
                            doc.id.as_str()
                        ));
                    }
                    let yes = |on: bool| if on { "yes" } else { "no" };
                    notes.push(format!(
                        "heads in this role: edit files {} · code index {} · MCP servers {} · mode {}",
                        yes(doc.edit),
                        yes(doc.index),
                        yes(doc.mcp),
                        mode_word(doc.mode)
                    ));
                    let skills = match &doc.skills {
                        Some(asked) => {
                            Some(asked.clone()).filter(|list| list != &[EVERY_SKILL.to_owned()])
                        }
                        None => found.kept,
                    };
                    notes.push(skills.map_or_else(
                        || "skills: every one that is on".to_owned(),
                        |list| format!("skills: {}", list.join(", ")),
                    ));
                    notes.extend(first_lines("prompt", &doc.prompt));
                }
                LibraryCall::SkillSave { doc, .. } => {
                    notes.push(format!("description: {}", doc.description));
                    notes.extend(first_lines("text", &doc.text));
                }
                _ => {}
            }
            Ok(notes)
        }
        _ => Ok(Vec::new()),
    }
}

pub(crate) async fn card_print(
    shared: &Shared,
    typed: &Request,
) -> Result<Option<String>, SurfaceError> {
    match typed {
        Request::Mcp { call } => crate::mcp_wire::card_print(shared, call)
            .await
            .map_err(|err| internal(&err.message)),
        Request::Plugins { call } => Ok(crate::plugins_wire::card_state(shared, call).await),
        Request::Pc { call } => Ok(crate::pc_wire::card_print(shared, call).await),
        Request::Session {
            call: SessionCall::Configure { session, .. },
        } => {
            let session = *session;
            let row = crate::hub::blocking(&shared.store, move |s| s.session_row(session))
                .await
                .map_err(|err| internal(&err.to_string()))?;
            Ok(Some(format!("{:?}", row.settings)))
        }
        Request::Planner {
            call: PlannerCall::Brief { session, .. },
        } => {
            let session = *session;
            let card = crate::hub::blocking(&shared.store, move |s| s.planner_card(session))
                .await
                .map_err(|err| internal(&err.to_string()))?;
            Ok(card.map(|card| format!("{:?}", card.queued_brief)))
        }
        _ => Ok(None),
    }
}

pub(crate) fn checks_its_card(typed: &Request) -> bool {
    matches!(
        typed,
        Request::Mcp {
            call: McpCall::Enable { .. } | McpCall::Remove { .. }
        } | Request::Plugins {
            call: PluginCall::Install { .. } | PluginCall::Update { .. }
        }
    )
}

pub(crate) fn card_stale(id: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::Stale,
        message: format!(
            "what `{id}` acts on changed after the user's card was shown, so nothing ran"
        ),
        valid: Vec::new(),
        example: None,
        next: Some(format!(
            "read it again, then call `{id}` again so the user sees the current state on a new card"
        )),
    }
}

fn internal(message: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::Internal,
        message: message.to_owned(),
        valid: Vec::new(),
        example: None,
        next: None,
    }
}
