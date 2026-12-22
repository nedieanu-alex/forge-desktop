use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use forge_core::agent::AgentMode;
use forge_core::hydra::{Access, ROLES, RoleDef, RoleId, cap_role_prompt};
use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_m8::{
    CallRefusal, LibraryCall, LibraryReply, RoleDoc, SkillDoc, SkillName, Where,
};
use forge_core::settings::{PACKS_ON, SKILLS_OFF};
use forge_core::surface::grants::LEAD_ROLE;
use forge_core::surface::library::{
    ROLE_CHANGED, ROLE_PROMPT_MAX_BYTES, SKILL_CHANGED, SKILL_DESCRIPTION_MAX_BYTES,
    SKILL_TEXT_MAX_BYTES,
};
use forge_core::surface::primer::primer_with_skills;
use forge_core::surface::settings::HUB_CHANGED;
use forge_core::views_m8::{PackItem, PackRow, PackView, RoleRow, RoleView, SkillRow, SkillView};
use forge_core::{NewEvent, ProjectId, SessionId, Topic, now_ms};
use forge_packs::Pack;
use forge_paths::project::ProjectDirs;
use forge_paths::{DataDir, PathsError};
use forge_store::{SettingRow, Store};
use serde_json::json;

use crate::hub::blocking;
use crate::server::{Shared, store_error};

mod import;

const FILE_READ_MAX_BYTES: u64 = 48 * 1024;
const FILES_MAX: usize = 200;
const TRASH_KEEP: usize = 50;
const ROLE_NAME_MAX_CHARS: usize = 60;
const ROLE_PURPOSE_MAX_CHARS: usize = 200;
const ROLE_ID_MIN: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Skill,
    Role,
}

impl Kind {
    fn folder(self) -> &'static str {
        match self {
            Kind::Skill => "skills",
            Kind::Role => "roles",
        }
    }

    fn word(self) -> &'static str {
        match self {
            Kind::Skill => "skill",
            Kind::Role => "role",
        }
    }

    fn topic(self) -> &'static str {
        match self {
            Kind::Skill => SKILL_CHANGED,
            Kind::Role => ROLE_CHANGED,
        }
    }
}

async fn announce(shared: &Shared, kind: Kind, actor: Option<SessionId>, reply: &LibraryReply) {
    let (at, name, what) = match reply {
        LibraryReply::Saved { at, name, .. } => (*at, name, "saved"),
        LibraryReply::Removed { at, name } => (*at, name, "removed"),
        LibraryReply::Restored { at, name } => (*at, name, "restored"),
        _ => return,
    };
    let (topic, scope, project) = match at {
        Where::Yours => (Topic::daemon(), "yours", None),
        Where::Project(project) => (Topic::project(project), "project", Some(project.0)),
    };
    let by = actor.map_or_else(|| "user".to_owned(), |s| format!("session:{}", s.0));
    let event = NewEvent {
        topic,
        kind: kind.topic().into(),
        payload: json!({"id": name, "at": scope, "project": project, "change": what, "by": by}),
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, "library change event could not be published");
    }
}

struct Folder {
    live: PathBuf,
    trash: PathBuf,
    project: Option<ProjectDirs>,
}

impl Folder {
    fn file(&self, id: &str) -> PathBuf {
        self.live.join(format!("{id}.md"))
    }

    fn trashed(&self, id: &str) -> PathBuf {
        self.trash.join(format!("{id}.md"))
    }

    fn prepare(&self) -> Result<(), CallRefusal> {
        if let Some(project) = &self.project {
            project
                .ensure()
                .map_err(|err| failed("preparing .forge", &err))?;
        }
        std::fs::create_dir_all(&self.live).map_err(|err| failed("creating the folder", &err))
    }
}

fn failed(what: &str, err: &dyn std::fmt::Display) -> CallRefusal {
    CallRefusal::Failed {
        what: what.to_owned(),
        detail: err.to_string(),
    }
}

fn internal(message: String) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message,
    }
}

fn paths_error(err: &PathsError) -> IpcError {
    internal(err.to_string())
}

async fn run<T, F>(work: F) -> Result<T, IpcError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|err| internal(format!("the skills and roles task failed: {err}")))
}

async fn project_root(shared: &Shared, project: ProjectId) -> Result<PathBuf, IpcError> {
    let projects = blocking(&shared.store, |s| s.projects())
        .await
        .map_err(|err| store_error(&err))?;
    projects
        .into_iter()
        .find(|p| p.id == project)
        .map(|p| p.root)
        .ok_or_else(|| IpcError {
            code: IpcErrorCode::BadInput,
            message: format!("no project {}", project.0),
        })
}

async fn folder(shared: &Shared, at: Where, kind: Kind) -> Result<Folder, IpcError> {
    match at {
        Where::Yours => {
            let live = match kind {
                Kind::Skill => shared.data.skills_dir(),
                Kind::Role => shared.data.roles_dir(),
            }
            .map_err(|err| paths_error(&err))?;
            let trash = shared.data.trash_dir().map_err(|err| paths_error(&err))?;
            Ok(Folder {
                live,
                trash: trash.join(kind.folder()),
                project: None,
            })
        }
        Where::Project(project) => {
            let root = project_root(shared, project).await?;
            let dirs = ProjectDirs::open(&root).map_err(|err| paths_error(&err))?;
            let live = match kind {
                Kind::Skill => dirs.skills_dir(),
                Kind::Role => dirs.roles_dir(),
            };
            Ok(Folder {
                live,
                trash: dirs.trash_dir().join(kind.folder()),
                project: Some(dirs),
            })
        }
    }
}

struct Doc {
    fields: Vec<(String, String)>,
    body: String,
}

impl Doc {
    fn get(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }
}

fn parse(raw: &str) -> Doc {
    let plain = || Doc {
        fields: Vec::new(),
        body: raw.to_owned(),
    };
    let Some(rest) = raw
        .strip_prefix("---\r\n")
        .or_else(|| raw.strip_prefix("---\n"))
    else {
        return plain();
    };
    let mut fields = Vec::new();
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        offset += line.len();
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed == "---" {
            return Doc {
                fields,
                body: rest[offset..].to_owned(),
            };
        }
        if let Some((key, value)) = trimmed.split_once(':') {
            fields.push((key.trim().to_owned(), value.trim().to_owned()));
        }
    }
    plain()
}

fn render(fields: &[(&str, &str)], body: &str) -> String {
    let mut out = String::from("---\n");
    for (key, value) in fields {
        out.push_str(&format!("{key}: {value}\n"));
    }
    out.push_str("---\n");
    out.push_str(body);
    out
}

fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn rev_of(raw: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in raw.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    (hash >> 1).max(1)
}

fn tokens_of(text: &str) -> u32 {
    u32::try_from(text.len().div_ceil(4)).unwrap_or(u32::MAX)
}

fn read_text(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > FILE_READ_MAX_BYTES {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn ids_in(dir: &Path, valid: fn(&str) -> bool) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            name.strip_suffix(".md").map(str::to_owned)
        })
        .filter(|id| valid(id))
        .collect();
    ids.sort();
    ids.truncate(FILES_MAX);
    ids
}

pub(crate) fn device_name(id: &str) -> bool {
    let numbered = |prefix: &str| {
        id.strip_prefix(prefix)
            .is_some_and(|rest| rest.len() == 1 && rest.bytes().all(|b| b.is_ascii_digit()))
    };
    matches!(id, "con" | "prn" | "aux" | "nul") || numbered("com") || numbered("lpt")
}

fn valid_skill(id: &str) -> bool {
    SkillName::try_from(id).is_ok() && !device_name(id)
}

fn valid_role(id: &str) -> bool {
    id.len() >= ROLE_ID_MIN && RoleId::try_from(id).is_ok() && !device_name(id)
}

fn device_refusal(field: &str) -> CallRefusal {
    invalid(field, "that name is reserved by Windows; pick another")
}

fn list_in(rows: &[SettingRow], project: ProjectId, wanted: &str) -> BTreeSet<String> {
    rows.iter()
        .find(|(layer, key, _, _)| *layer == project.0 && key == wanted)
        .and_then(|(_, _, json, _)| serde_json::from_str::<Vec<String>>(json).ok())
        .map(|list| list.into_iter().collect())
        .unwrap_or_default()
}

pub(crate) fn packs_on(rows: &[SettingRow], project: ProjectId) -> Vec<&'static Pack> {
    let on = list_in(rows, project, PACKS_ON);
    forge_packs::packs()
        .iter()
        .filter(|pack| on.contains(pack.id))
        .collect()
}

#[derive(Default)]
struct Chosen {
    off: BTreeSet<String>,
    packs: Vec<&'static Pack>,
}

fn chosen_in(rows: &[SettingRow], project: ProjectId) -> Chosen {
    Chosen {
        off: list_in(rows, project, SKILLS_OFF),
        packs: packs_on(rows, project),
    }
}

async fn chosen(shared: &Shared, project: ProjectId) -> Result<Chosen, IpcError> {
    let rows = blocking(&shared.store, move |s| s.settings_rows(project))
        .await
        .map_err(|err| store_error(&err))?;
    Ok(chosen_in(&rows, project))
}

fn skill_row(
    id: &str,
    at: Option<Where>,
    pack: Option<&str>,
    raw: &str,
    off: &BTreeSet<String>,
) -> Option<(SkillRow, String)> {
    let name = SkillName::try_from(id).ok()?;
    let doc = parse(raw);
    let row = SkillRow {
        name,
        description: doc.get("description").unwrap_or_default().to_owned(),
        at,
        off: off.contains(id),
        tokens: tokens_of(&doc.body),
        rev: rev_of(raw),
        pack: pack.map(str::to_owned),
    };
    Some((row, doc.body))
}

fn collect_skills(at: Where, folder: &Folder, off: &BTreeSet<String>) -> Vec<(SkillRow, String)> {
    ids_in(&folder.live, valid_skill)
        .iter()
        .filter_map(|id| {
            let raw = read_text(&folder.file(id))?;
            skill_row(id, Some(at), None, &raw, off)
        })
        .collect()
}

fn pack_skills(packs: &[&'static Pack], off: &BTreeSet<String>) -> Vec<(SkillRow, String)> {
    packs
        .iter()
        .flat_map(|pack| pack.skills.iter().map(move |file| (pack.id, file)))
        .filter_map(|(id, file)| skill_row(file.name, None, Some(id), file.text, off))
        .collect()
}

fn mode_word(mode: AgentMode) -> &'static str {
    match mode {
        AgentMode::Build => "build",
        AgentMode::Plan => "plan",
        AgentMode::Ask => "ask",
    }
}

fn role_row(
    id: &str,
    at: Option<Where>,
    pack: Option<&str>,
    raw: &str,
) -> Option<(RoleRow, String)> {
    if !valid_role(id) {
        return None;
    }
    let doc = parse(raw);
    let flag = |key: &str, default: bool| doc.get(key).map_or(default, |value| value == "true");
    let mode = match doc.get("mode") {
        Some("plan") => AgentMode::Plan,
        Some("ask") => AgentMode::Ask,
        Some(_) | None => AgentMode::Build,
    };
    let row = RoleRow {
        id: RoleId::try_from(id).ok()?,
        name: doc.get("name").unwrap_or(id).to_owned(),
        purpose: doc.get("purpose").unwrap_or_default().to_owned(),
        at,
        edit: flag("edit", false),
        index: flag("index", true),
        mcp: flag("mcp", false),
        mode,
        rev: rev_of(raw),
        pack: pack.map(str::to_owned),
    };
    Some((row, doc.body))
}

pub(crate) fn role_dirs(project_root: Option<&Path>, data: Option<&DataDir>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(yours) = data.and_then(|data| data.roles_dir().ok()) {
        dirs.push(yours);
    }
    if let Some(project) = project_root.and_then(|root| ProjectDirs::open(root).ok()) {
        dirs.push(project.roles_dir());
    }
    dirs
}

fn role_def((row, body): (RoleRow, String)) -> RoleDef {
    RoleDef {
        id: row.id,
        label: row.name,
        purpose: row.purpose,
        access: if row.edit {
            Access::Edit
        } else {
            Access::ReadOnly
        },
        mode: row.mode,
        index: row.index,
        mcp: row.mcp,
        prompt: cap_role_prompt(&body),
    }
}

pub(crate) fn find_role(dirs: &[PathBuf], packs: &[&'static Pack], id: &RoleId) -> Option<RoleDef> {
    let name = id.as_str();
    if !valid_role(name) || name == LEAD_ROLE {
        return None;
    }
    dirs.iter()
        .find_map(|dir| {
            let raw = read_text(&dir.join(format!("{name}.md")))?;
            role_row(name, None, None, &raw)
        })
        .or_else(|| {
            pack_roles(packs)
                .into_iter()
                .find(|(row, _)| row.id.as_str() == name)
        })
        .map(role_def)
}

fn pack_roles(packs: &[&'static Pack]) -> Vec<(RoleRow, String)> {
    packs
        .iter()
        .flat_map(|pack| pack.roles.iter().map(move |file| (pack.id, file)))
        .filter_map(|(id, file)| role_row(file.name, None, Some(id), file.text))
        .collect()
}

fn add_pack_roles(rows: &mut Vec<(RoleRow, String)>, packs: &[&'static Pack]) {
    for (row, body) in pack_roles(packs) {
        if !rows.iter().any(|(own, _)| own.id == row.id) {
            rows.push((row, body));
        }
    }
}

fn collect_roles(at: Where, folder: &Folder) -> Vec<(RoleRow, String)> {
    ids_in(&folder.live, valid_role)
        .iter()
        .filter_map(|id| {
            let raw = read_text(&folder.file(id))?;
            role_row(id, Some(at), None, &raw)
        })
        .collect()
}

fn built_in_roles() -> Vec<(RoleRow, String)> {
    ROLES
        .into_iter()
        .map(|role| {
            let edit = role.access == Access::Edit;
            let row = RoleRow {
                id: role.id,
                name: role.label.to_owned(),
                purpose: format!("Head role for {}", role.verb),
                at: None,
                edit,
                index: true,
                mcp: false,
                mode: if edit {
                    AgentMode::Build
                } else {
                    AgentMode::Plan
                },
                rev: 0,
                pack: None,
            };
            (row, role.instructions.to_owned())
        })
        .collect()
}

fn is_built_in(id: &str) -> bool {
    ROLES.into_iter().any(|role| role.id.as_str() == id)
}

fn refused(refusal: CallRefusal) -> LibraryReply {
    LibraryReply::Refused(refusal)
}

fn not_found(kind: Kind, id: &str) -> CallRefusal {
    CallRefusal::NotFound {
        what: format!("{} `{id}`", kind.word()),
    }
}

fn invalid(field: &str, why: &str) -> CallRefusal {
    CallRefusal::Invalid {
        field: field.to_owned(),
        why: why.to_owned(),
    }
}

fn gate(actor: Option<SessionId>, at: Where, kind: Kind) -> Option<LibraryReply> {
    (at == Where::Yours && crate::surface_wire::agent_needs_approval(actor)).then(|| {
        refused(CallRefusal::PeopleOnly {
            why: format!(
                "an agent changes app-wide {}s only after the user allows it on an approval card",
                kind.word()
            ),
        })
    })
}

fn check_skill(doc: &SkillDoc, description: &str) -> Result<(), CallRefusal> {
    if !valid_skill(doc.name.as_str()) {
        return Err(device_refusal("name"));
    }
    if description.is_empty() {
        return Err(invalid(
            "description",
            "say in one line what the skill is for and when to use it",
        ));
    }
    if description.len() > SKILL_DESCRIPTION_MAX_BYTES {
        return Err(CallRefusal::TooLarge {
            what: "the description".to_owned(),
            max_bytes: SKILL_DESCRIPTION_MAX_BYTES as u64,
        });
    }
    if doc.text.trim().is_empty() {
        return Err(invalid("text", "the skill has no text"));
    }
    if doc.text.len() > SKILL_TEXT_MAX_BYTES {
        return Err(CallRefusal::TooLarge {
            what: "the skill text".to_owned(),
            max_bytes: SKILL_TEXT_MAX_BYTES as u64,
        });
    }
    Ok(())
}

fn check_role(doc: &RoleDoc, name: &str, purpose: &str) -> Result<(), CallRefusal> {
    let id = doc.id.as_str();
    if id.len() < ROLE_ID_MIN {
        return Err(invalid("id", "an id has at least 2 characters"));
    }
    if device_name(id) {
        return Err(device_refusal("id"));
    }
    if is_built_in(id) {
        return Err(invalid(
            "id",
            "that id belongs to a built-in role, which is read-only; save a copy under another id",
        ));
    }
    if id == LEAD_ROLE {
        return Err(invalid(
            "id",
            "`lead` is reserved for the lead session's grant; pick another id",
        ));
    }
    if name.is_empty() || name.chars().count() > ROLE_NAME_MAX_CHARS {
        return Err(invalid("name", "give a name of 1 to 60 characters"));
    }
    if purpose.is_empty() || purpose.chars().count() > ROLE_PURPOSE_MAX_CHARS {
        return Err(invalid(
            "purpose",
            "give a one-line purpose of up to 200 characters",
        ));
    }
    if doc.prompt.trim().is_empty() {
        return Err(invalid("prompt", "the role has no prompt"));
    }
    if doc.prompt.len() > ROLE_PROMPT_MAX_BYTES {
        return Err(CallRefusal::TooLarge {
            what: "the role prompt".to_owned(),
            max_bytes: ROLE_PROMPT_MAX_BYTES as u64,
        });
    }
    Ok(())
}

fn write_file(
    folder: &Folder,
    kind: Kind,
    id: &str,
    content: &str,
    rev: Option<u64>,
) -> Result<u64, CallRefusal> {
    let path = folder.file(id);
    let current = read_text(&path).map(|raw| rev_of(&raw));
    match (rev, current) {
        (Some(want), Some(have)) if want != have => {
            return Err(CallRefusal::Stale { current: have });
        }
        (Some(_), None) => return Err(CallRefusal::Stale { current: 0 }),
        _ => {}
    }
    folder.prepare()?;
    let tmp = folder.live.join(format!("{id}.md.tmp"));
    let what = format!("saving the {}", kind.word());
    std::fs::write(&tmp, content).map_err(|err| failed(&what, &err))?;
    if let Err(err) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(failed(&what, &err));
    }
    Ok(rev_of(content))
}

fn prune_trash(trash: &Path) {
    let Ok(entries) = std::fs::read_dir(trash) else {
        return;
    };
    let mut files: Vec<_> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, entry.path()))
        })
        .collect();
    if files.len() <= TRASH_KEEP {
        return;
    }
    files.sort();
    let excess = files.len() - TRASH_KEEP;
    for (_, path) in files.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

fn trash_file(folder: &Folder, kind: Kind, id: &str) -> Result<(), CallRefusal> {
    let path = folder.file(id);
    if read_text(&path).is_none() {
        return Err(not_found(kind, id));
    }
    let what = format!("moving the {} to the trash folder", kind.word());
    std::fs::create_dir_all(&folder.trash).map_err(|err| failed(&what, &err))?;
    std::fs::rename(&path, folder.trashed(id)).map_err(|err| failed(&what, &err))?;
    prune_trash(&folder.trash);
    Ok(())
}

fn restore_file(folder: &Folder, kind: Kind, id: &str) -> Result<(), CallRefusal> {
    let trashed = folder.trashed(id);
    if read_text(&trashed).is_none() {
        return Err(CallRefusal::NotFound {
            what: format!("{} `{id}` in the trash folder", kind.word()),
        });
    }
    let path = folder.file(id);
    if std::fs::symlink_metadata(&path).is_ok() {
        return Err(CallRefusal::Exists {
            what: format!("{} `{id}`", kind.word()),
        });
    }
    folder.prepare()?;
    std::fs::rename(&trashed, &path)
        .map_err(|err| failed(&format!("restoring the {}", kind.word()), &err))
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: LibraryCall,
) -> Result<Reply, IpcError> {
    let reply = match call {
        LibraryCall::Skills { project } => skills(shared, actor, project).await?,
        LibraryCall::Skill { project, name } => skill(shared, actor, project, name).await?,
        LibraryCall::SkillSave { at, doc, rev } => skill_save(shared, actor, at, doc, rev).await?,
        LibraryCall::SkillRemove { at, name } => {
            change(
                shared,
                actor,
                at,
                Kind::Skill,
                name.as_str(),
                Change::Remove,
            )
            .await?
        }
        LibraryCall::SkillRestore { at, name } => {
            change(
                shared,
                actor,
                at,
                Kind::Skill,
                name.as_str(),
                Change::Restore,
            )
            .await?
        }
        LibraryCall::Roles { project } => roles(shared, project).await?,
        LibraryCall::Role { project, id } => role(shared, project, id).await?,
        LibraryCall::RoleSave { at, doc, rev } => role_save(shared, actor, at, doc, rev).await?,
        LibraryCall::RoleRemove { at, id } => {
            change(shared, actor, at, Kind::Role, id.as_str(), Change::Remove).await?
        }
        LibraryCall::RoleRestore { at, id } => {
            change(shared, actor, at, Kind::Role, id.as_str(), Change::Restore).await?
        }
        LibraryCall::Packs { project } => packs(shared, project).await?,
        LibraryCall::Pack { project, id } => pack(shared, project, &id).await?,
        LibraryCall::PackSet { project, id, on } => {
            pack_set(shared, actor, project, &id, on).await?
        }
        LibraryCall::SkillImportFind { at, path } => import::find(shared, actor, at, path).await?,
        LibraryCall::SkillImport { at, path, names } => {
            import::import(shared, actor, at, path, names).await?
        }
    };
    Ok(Reply::Library { reply })
}

async fn skills(
    shared: &Shared,
    actor: Option<SessionId>,
    project: ProjectId,
) -> Result<LibraryReply, IpcError> {
    let Chosen { off, packs } = chosen(shared, project).await?;
    let here = folder(shared, Where::Project(project), Kind::Skill).await?;
    let yours = folder(shared, Where::Yours, Kind::Skill).await?;
    let mut rows = run(move || {
        let mut rows = collect_skills(Where::Project(project), &here, &off);
        rows.extend(collect_skills(Where::Yours, &yours, &off));
        for (row, body) in pack_skills(&packs, &off) {
            if !rows.iter().any(|(own, _)| own.name == row.name) {
                rows.push((row, body));
            }
        }
        rows
    })
    .await?;
    if actor.is_some() {
        rows.retain(|(row, _)| !row.off);
    }
    Ok(LibraryReply::Skills(
        rows.into_iter().map(|(row, _)| row).collect(),
    ))
}

async fn skill(
    shared: &Shared,
    actor: Option<SessionId>,
    project: ProjectId,
    name: SkillName,
) -> Result<LibraryReply, IpcError> {
    if device_name(name.as_str()) {
        return Ok(refused(not_found(Kind::Skill, name.as_str())));
    }
    let Chosen { off, packs } = chosen(shared, project).await?;
    let here = folder(shared, Where::Project(project), Kind::Skill).await?;
    let yours = folder(shared, Where::Yours, Kind::Skill).await?;
    let id = name.as_str().to_owned();
    let found = run(move || {
        [(Where::Yours, yours), (Where::Project(project), here)]
            .iter()
            .find_map(|(at, folder)| {
                let raw = read_text(&folder.file(&id))?;
                skill_row(&id, Some(*at), None, &raw, &off)
            })
            .or_else(|| {
                pack_skills(&packs, &off)
                    .into_iter()
                    .find(|(row, _)| row.name.as_str() == id)
            })
    })
    .await?;
    Ok(match found {
        Some((row, _)) if row.off && actor.is_some() => refused(CallRefusal::NotFound {
            what: format!(
                "skill `{}` (it is switched off in this project by skills.off)",
                name.as_str()
            ),
        }),
        Some((row, text)) => LibraryReply::Skill(SkillView { row, text }),
        None => refused(not_found(Kind::Skill, name.as_str())),
    })
}

async fn skill_save(
    shared: &Shared,
    actor: Option<SessionId>,
    at: Where,
    doc: SkillDoc,
    rev: Option<u64>,
) -> Result<LibraryReply, IpcError> {
    if let Some(refusal) = gate(actor, at, Kind::Skill) {
        return Ok(refusal);
    }
    let description = one_line(&doc.description);
    if let Err(refusal) = check_skill(&doc, &description) {
        return Ok(refused(refusal));
    }
    let target = folder(shared, at, Kind::Skill).await?;
    let id = doc.name.as_str().to_owned();
    let content = render(
        &[("name", id.as_str()), ("description", description.as_str())],
        &doc.text,
    );
    let saved = run(move || write_file(&target, Kind::Skill, &id, &content, rev)).await?;
    let reply = match saved {
        Ok(rev) => LibraryReply::Saved {
            at,
            name: doc.name.as_str().to_owned(),
            rev,
        },
        Err(refusal) => refused(refusal),
    };
    announce(shared, Kind::Skill, actor, &reply).await;
    Ok(reply)
}

async fn roles(shared: &Shared, project: ProjectId) -> Result<LibraryReply, IpcError> {
    let packs = chosen(shared, project).await?.packs;
    let here = folder(shared, Where::Project(project), Kind::Role).await?;
    let yours = folder(shared, Where::Yours, Kind::Role).await?;
    let rows = run(move || {
        let mut rows = built_in_roles();
        rows.extend(collect_roles(Where::Project(project), &here));
        rows.extend(collect_roles(Where::Yours, &yours));
        add_pack_roles(&mut rows, &packs);
        rows
    })
    .await?;
    Ok(LibraryReply::Roles(
        rows.into_iter().map(|(row, _)| row).collect(),
    ))
}

pub(crate) async fn role_rows(
    shared: &Shared,
    project: Option<ProjectId>,
) -> Result<Vec<RoleRow>, IpcError> {
    let here = match project {
        Some(project) => Some(folder(shared, Where::Project(project), Kind::Role).await?),
        None => None,
    };
    let yours = folder(shared, Where::Yours, Kind::Role).await?;
    let packs = match project {
        Some(project) => chosen(shared, project).await?.packs,
        None => Vec::new(),
    };
    let rows = run(move || {
        let mut rows = built_in_roles();
        if let (Some(here), Some(project)) = (&here, project) {
            rows.extend(collect_roles(Where::Project(project), here));
        }
        rows.extend(collect_roles(Where::Yours, &yours));
        add_pack_roles(&mut rows, &packs);
        rows
    })
    .await?;
    Ok(rows.into_iter().map(|(row, _)| row).collect())
}

async fn role(shared: &Shared, project: ProjectId, id: RoleId) -> Result<LibraryReply, IpcError> {
    if device_name(id.as_str()) {
        return Ok(refused(not_found(Kind::Role, id.as_str())));
    }
    let packs = chosen(shared, project).await?.packs;
    let here = folder(shared, Where::Project(project), Kind::Role).await?;
    let yours = folder(shared, Where::Yours, Kind::Role).await?;
    let wanted = id.as_str().to_owned();
    let found = run(move || {
        if let Some(built_in) = built_in_roles()
            .into_iter()
            .find(|(row, _)| row.id.as_str() == wanted)
        {
            return Some(built_in);
        }
        [(Where::Yours, yours), (Where::Project(project), here)]
            .iter()
            .find_map(|(at, folder)| {
                let raw = read_text(&folder.file(&wanted))?;
                role_row(&wanted, Some(*at), None, &raw)
            })
            .or_else(|| {
                pack_roles(&packs)
                    .into_iter()
                    .find(|(row, _)| row.id.as_str() == wanted)
            })
    })
    .await?;
    Ok(match found {
        Some((row, prompt)) => LibraryReply::Role(RoleView { row, prompt }),
        None => refused(not_found(Kind::Role, id.as_str())),
    })
}

async fn role_save(
    shared: &Shared,
    actor: Option<SessionId>,
    at: Where,
    doc: RoleDoc,
    rev: Option<u64>,
) -> Result<LibraryReply, IpcError> {
    if let Some(refusal) = gate(actor, at, Kind::Role) {
        return Ok(refusal);
    }
    let name = one_line(&doc.name);
    let purpose = one_line(&doc.purpose);
    if let Err(refusal) = check_role(&doc, &name, &purpose) {
        return Ok(refused(refusal));
    }
    let target = folder(shared, at, Kind::Role).await?;
    let id = doc.id.as_str().to_owned();
    let flag = |on: bool| if on { "true" } else { "false" };
    let content = render(
        &[
            ("id", id.as_str()),
            ("name", name.as_str()),
            ("purpose", purpose.as_str()),
            ("edit", flag(doc.edit)),
            ("index", flag(doc.index)),
            ("mcp", flag(doc.mcp)),
            ("mode", mode_word(doc.mode)),
        ],
        &doc.prompt,
    );
    let saved = run(move || write_file(&target, Kind::Role, &id, &content, rev)).await?;
    let reply = match saved {
        Ok(rev) => LibraryReply::Saved {
            at,
            name: doc.id.as_str().to_owned(),
            rev,
        },
        Err(refusal) => refused(refusal),
    };
    announce(shared, Kind::Role, actor, &reply).await;
    Ok(reply)
}

#[derive(Clone, Copy)]
enum Change {
    Remove,
    Restore,
}

async fn change(
    shared: &Shared,
    actor: Option<SessionId>,
    at: Where,
    kind: Kind,
    id: &str,
    change: Change,
) -> Result<LibraryReply, IpcError> {
    if let Some(refusal) = gate(actor, at, kind) {
        return Ok(refusal);
    }
    if device_name(id) {
        return Ok(refused(device_refusal("name")));
    }
    if kind == Kind::Role && is_built_in(id) {
        return Ok(refused(invalid(
            "id",
            "built-in roles are read-only; save a copy under another id",
        )));
    }
    let target = folder(shared, at, kind).await?;
    let name = id.to_owned();
    let done = run(move || match change {
        Change::Remove => trash_file(&target, kind, &name),
        Change::Restore => restore_file(&target, kind, &name),
    })
    .await?;
    let name = id.to_owned();
    let reply = match (done, change) {
        (Ok(()), Change::Remove) => LibraryReply::Removed { at, name },
        (Ok(()), Change::Restore) => LibraryReply::Restored { at, name },
        (Err(CallRefusal::NotFound { what }), _) => refused(missing(kind, id, what)),
        (Err(refusal), _) => refused(refusal),
    };
    announce(shared, kind, actor, &reply).await;
    Ok(reply)
}

fn missing(kind: Kind, id: &str, what: String) -> CallRefusal {
    let from = forge_packs::packs().iter().find(|pack| {
        let files = match kind {
            Kind::Skill => pack.skills,
            Kind::Role => pack.roles,
        };
        files.iter().any(|file| file.name == id)
    });
    match from {
        Some(pack) => invalid(
            if kind == Kind::Skill { "name" } else { "id" },
            &format!(
                "`{id}` comes with the {} pack and is read-only; save your own {} with that name to change it",
                pack.id,
                kind.word()
            ),
        ),
        None => CallRefusal::NotFound { what },
    }
}

fn pack_row(pack: &Pack, on: bool) -> PackRow {
    PackRow {
        id: pack.id.to_owned(),
        label: pack.label.to_owned(),
        description: pack.description.to_owned(),
        source: pack.source.to_owned(),
        url: pack.url.to_owned(),
        licence: pack.licence.to_owned(),
        version: pack.version.to_owned(),
        icon: pack.icon.to_owned(),
        on,
        skills: u32::try_from(pack.skills.len()).unwrap_or(u32::MAX),
        roles: u32::try_from(pack.roles.len()).unwrap_or(u32::MAX),
    }
}

fn pack_view(pack: &Pack, on: bool) -> PackView {
    let items = |files: &[forge_packs::PackFile], key: &str| {
        files
            .iter()
            .map(|file| PackItem {
                name: file.name.to_owned(),
                description: parse(file.text).get(key).unwrap_or_default().to_owned(),
            })
            .collect()
    };
    PackView {
        row: pack_row(pack, on),
        note: pack.note.to_owned(),
        licence_text: pack.licence_text.to_owned(),
        skills: items(pack.skills, "description"),
        roles: items(pack.roles, "purpose"),
    }
}

fn no_pack(id: &str) -> CallRefusal {
    CallRefusal::NotFound {
        what: format!("skill pack `{}`", id.chars().take(32).collect::<String>()),
    }
}

async fn packs(shared: &Shared, project: ProjectId) -> Result<LibraryReply, IpcError> {
    project_root(shared, project).await?;
    let on = chosen(shared, project).await?.packs;
    Ok(LibraryReply::Packs(
        forge_packs::packs()
            .iter()
            .map(|pack| pack_row(pack, on.contains(&pack)))
            .collect(),
    ))
}

async fn pack(shared: &Shared, project: ProjectId, id: &str) -> Result<LibraryReply, IpcError> {
    project_root(shared, project).await?;
    let Some(pack) = forge_packs::pack(id) else {
        return Ok(refused(no_pack(id)));
    };
    let on = chosen(shared, project).await?.packs;
    Ok(LibraryReply::Pack(pack_view(pack, on.contains(&pack))))
}

async fn pack_set(
    shared: &Shared,
    actor: Option<SessionId>,
    project: ProjectId,
    id: &str,
    on: bool,
) -> Result<LibraryReply, IpcError> {
    if crate::surface_wire::agent_needs_approval(actor) {
        return Ok(refused(CallRefusal::PeopleOnly {
            why: "an agent turns a skill pack on or off only after the user allows it on an approval card".to_owned(),
        }));
    }
    project_root(shared, project).await?;
    let Some(pack) = forge_packs::pack(id) else {
        return Ok(refused(no_pack(id)));
    };
    let by = actor.map_or_else(|| "user".to_owned(), |s| format!("session:{}", s.0));
    let changed_by = by.clone();
    let wanted = pack.id;
    let written = blocking(&shared.store, move |s| {
        let current = s.setting_rev(project.0, PACKS_ON)?;
        let previous = list_in(&s.settings_rows(project)?, project, PACKS_ON);
        let mut next = previous.clone();
        if on {
            next.insert(wanted.to_owned());
        } else {
            next.remove(wanted);
        }
        if next == previous {
            return Ok(Ok(None));
        }
        let value = json!(next).to_string();
        Ok(s.put_setting(
            project.0,
            PACKS_ON,
            Some(&value),
            Some(current),
            &by,
            now_ms(),
        )?
        .map(|(_, rev)| Some((rev, previous, next))))
    })
    .await
    .map_err(|err| store_error(&err))?;
    let Ok(changed) = written else {
        return Ok(refused(CallRefusal::Busy {
            what: "the skill packs changed at the same moment; try again".to_owned(),
        }));
    };
    if let Some((rev, previous, value)) = changed {
        let event = NewEvent {
            topic: Topic::project(project),
            kind: HUB_CHANGED.into(),
            payload: json!({
                "key": PACKS_ON,
                "rev": rev,
                "previous": previous,
                "value": value,
                "by": changed_by,
                "project": project,
            }),
        };
        if let Err(err) = shared.hub.publish(event).await {
            tracing::warn!(%err, "skill pack change event could not be published");
        }
    }
    Ok(LibraryReply::Switched {
        id: wanted.to_owned(),
        on,
    })
}

fn primer_rows(
    project_root: &Path,
    data_dir: Option<&Path>,
    off: &BTreeSet<String>,
) -> Vec<(String, String)> {
    let mut folders = Vec::new();
    if let Some(data) = data_dir.and_then(|path| DataDir::from_flag(path).ok())
        && let Ok(dir) = data.skills_dir()
    {
        folders.push(dir);
    }
    if let Ok(dirs) = ProjectDirs::open(project_root) {
        folders.push(dirs.skills_dir());
    }
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    for dir in folders {
        for id in ids_in(&dir, valid_skill) {
            if off.contains(&id) || !seen.insert(id.clone()) {
                continue;
            }
            let Some(raw) = read_text(&dir.join(format!("{id}.md"))) else {
                continue;
            };
            let description = parse(&raw)
                .get("description")
                .unwrap_or_default()
                .to_owned();
            rows.push((id, description));
        }
    }
    rows
}

pub(crate) async fn primer_skills(
    store: &Arc<dyn Store>,
    data_dir: Option<&Path>,
    project_root: &Path,
    project: ProjectId,
    primer: String,
) -> String {
    let store = Arc::clone(store);
    let data_dir = data_dir.map(Path::to_path_buf);
    let root = project_root.to_path_buf();
    let (rows, packs) = tokio::task::spawn_blocking(move || {
        let chosen = match store.settings_rows(project) {
            Ok(rows) => chosen_in(&rows, project),
            Err(err) => {
                tracing::warn!(%err, "skills.off could not be read");
                Chosen::default()
            }
        };
        let packs: Vec<&str> = chosen.packs.iter().map(|pack| pack.id).collect();
        (primer_rows(&root, data_dir.as_deref(), &chosen.off), packs)
    })
    .await
    .unwrap_or_else(|err| {
        tracing::warn!(%err, "the skills could not be listed for the primer");
        (Vec::new(), Vec::new())
    });
    primer_with_skills(primer, &rows, &packs)
}
