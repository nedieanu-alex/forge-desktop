use std::path::{Path, PathBuf};
use std::sync::Arc;

use forge_core::hydra::{
    EngineSpec, HydraPair, PairLibraries, PairLibrary, RecipeId, RoleDef, RoleId, builtin_recipe,
    builtin_recipes, builtin_role,
};
use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_m8::{CallRefusal, PairCall, PairDoc, PairOptions, PairReply};
use forge_core::ipc_settings::{SettingSet, SettingsLayer};
use forge_core::settings::PAIR_DEFAULT;
use forge_core::surface::grants::LEAD_ROLE;
use forge_core::surface::library::{PAIR_CHANGED, PAIRS_PAGE};
use forge_core::surface::{SurfaceError, SurfaceErrorCode};
use forge_core::views_m8::PairRow;
use forge_core::{NewEvent, ProjectId, SessionId, Topic, now_ms};
use forge_packs::Pack;
use forge_paths::DataDir;
use forge_store::{HydraPairRecord, Store, StoreError};
use serde_json::json;

use crate::hub::blocking;
use crate::library_wire::{any_pack, device_name, find_role, packs_on, role_dirs};
use crate::server::{Shared, store_error};
use crate::surface_wire::agent_needs_approval;

const APP_LAYER: ProjectId = ProjectId(0);
const REMOVED_BUILT_IN: &str = "null";

pub struct PairFiles {
    store: Arc<dyn Store>,
    data: DataDir,
}

impl PairFiles {
    pub fn new(store: Arc<dyn Store>, data: DataDir) -> Self {
        Self { store, data }
    }
}

impl PairLibraries for PairFiles {
    fn open(&self, project_root: &Path) -> Box<dyn PairLibrary> {
        let pairs = match self.store.hydra_pairs() {
            Ok(records) => records.iter().filter_map(live).collect(),
            Err(err) => {
                tracing::warn!(%err, "saved Hydra pairs could not be read");
                Vec::new()
            }
        };
        let dirs = role_dirs(Some(project_root), Some(&self.data));
        let packs = packs_at(self.store.as_ref(), project_root).unwrap_or_else(|err| {
            tracing::warn!(%err, "the project's skill packs could not be read");
            Vec::new()
        });
        let packs = any_pack(&packs);
        Box::new(Library { pairs, dirs, packs })
    }
}

fn packs_at(store: &dyn Store, root: &Path) -> Result<Vec<&'static Pack>, StoreError> {
    let Some(project) = store.projects()?.into_iter().find(|p| p.root == root) else {
        return Ok(Vec::new());
    };
    Ok(packs_on(&store.settings_rows(project.id)?, project.id))
}

struct Library {
    pairs: Vec<HydraPair>,
    dirs: Vec<PathBuf>,
    packs: Vec<&'static Pack>,
}

impl PairLibrary for Library {
    fn pair(&self, id: &RecipeId) -> Option<HydraPair> {
        builtin_recipe(id)
            .cloned()
            .or_else(|| self.pairs.iter().find(|pair| &pair.id == id).cloned())
    }

    fn role(&self, id: &RoleId) -> Option<RoleDef> {
        builtin_role(id).or_else(|| find_role(&self.dirs, &self.packs, id))
    }
}

fn live(record: &HydraPairRecord) -> Option<HydraPair> {
    let doc: PairDoc = serde_json::from_str(&record.doc_json).ok()?;
    if doc.id.as_str() != record.id {
        return None;
    }
    HydraPair::from_doc(&doc).ok()
}

fn invalid(field: &str, why: impl Into<String>) -> PairReply {
    PairReply::Refused(CallRefusal::Invalid {
        field: field.to_owned(),
        why: why.into(),
    })
}

fn not_found(id: &RecipeId) -> PairReply {
    PairReply::Refused(CallRefusal::NotFound {
        what: format!("pair `{}`", id.as_str()),
    })
}

fn row(pair: &HydraPair, built_in: bool, rev: Option<u64>) -> PairRow {
    PairRow {
        id: pair.id.clone(),
        label: pair.label.clone(),
        built_in,
        lead: pair.lead.clone(),
        roles: pair
            .view()
            .roles
            .into_iter()
            .map(|role| (role.id, role.spec))
            .collect(),
        max_heads: pair.max_heads,
        rev,
    }
}

async fn records(shared: &Shared) -> Result<Vec<HydraPairRecord>, IpcError> {
    blocking(&shared.store, |s| s.hydra_pairs())
        .await
        .map_err(|err| store_error(&err))
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: PairCall,
) -> Result<Reply, IpcError> {
    let reply = match call {
        PairCall::List => list(shared).await?,
        PairCall::Options { project } => options(shared, project).await?,
        PairCall::Save { .. } | PairCall::Remove { .. } | PairCall::Restore
            if agent_needs_approval(actor) =>
        {
            PairReply::Refused(CallRefusal::PeopleOnly {
                why: format!(
                    "an agent saves or removes a Hydra pair only after the user allows it on an approval card ({PAIRS_PAGE})"
                ),
            })
        }
        PairCall::Save { doc, rev } => {
            let project = match actor {
                Some(session) => Some(session_project(shared, session).await?),
                None => None,
            };
            match check_doc(shared, project, &doc).await? {
                Ok(warnings) => save(shared, doc, rev, warnings).await?,
                Err(refusal) => PairReply::Refused(refusal),
            }
        }
        PairCall::Remove { id } => remove(shared, actor, id).await?,
        PairCall::Restore => restore(shared).await?,
    };
    announce(shared, actor, &reply).await;
    Ok(Reply::Pairs { reply })
}

async fn announce(shared: &Shared, actor: Option<SessionId>, reply: &PairReply) {
    let (ids, change) = match reply {
        PairReply::Saved { id, .. } => (std::slice::from_ref(id), "saved"),
        PairReply::Removed { id } => (std::slice::from_ref(id), "removed"),
        PairReply::Restored { ids } => (ids.as_slice(), "restored"),
        _ => return,
    };
    let by = actor.map_or_else(|| "user".to_owned(), |s| format!("session:{}", s.0));
    for id in ids {
        let event = NewEvent {
            topic: Topic::daemon(),
            kind: PAIR_CHANGED.into(),
            payload: json!({"id": id, "at": "yours", "change": change, "by": by}),
        };
        if let Err(err) = shared.hub.publish(event).await {
            tracing::warn!(%err, "pair change event could not be published");
        }
    }
}

async fn session_project(shared: &Shared, session: SessionId) -> Result<ProjectId, IpcError> {
    blocking(&shared.store, move |s| s.session_row(session))
        .await
        .map(|row| row.session.project)
        .map_err(|err| store_error(&err))
}

async fn project_root(shared: &Shared, project: ProjectId) -> Result<Option<PathBuf>, IpcError> {
    let projects = blocking(&shared.store, |s| s.projects())
        .await
        .map_err(|err| store_error(&err))?;
    Ok(projects
        .into_iter()
        .find(|known| known.id == project)
        .map(|known| known.root))
}

/// Checks an agent's pair before it is saved: every role id must resolve in the built-in
/// roles, the user's roles or the agent's project roles; an engine that is not installed is
/// a warning. A person's own save (`project` is `None`) is not checked here.
async fn check_doc(
    shared: &Shared,
    project: Option<ProjectId>,
    doc: &PairDoc,
) -> Result<Result<Vec<String>, CallRefusal>, IpcError> {
    let Some(project) = project else {
        return Ok(Ok(Vec::new()));
    };
    let root = project_root(shared, project).await?;
    let dirs = role_dirs(root.as_deref(), Some(&shared.data));
    let settings = blocking(&shared.store, move |s| s.settings_rows(project))
        .await
        .map_err(|err| store_error(&err))?;
    let packs = any_pack(&packs_on(&settings, project));
    let ids: Vec<RoleId> = doc.roles.keys().cloned().collect();
    let unknown: Vec<RoleId> = tokio::task::spawn_blocking(move || {
        ids.into_iter()
            .filter(|id| builtin_role(id).is_none() && find_role(&dirs, &packs, id).is_none())
            .collect()
    })
    .await
    .map_err(|err| IpcError {
        code: IpcErrorCode::Internal,
        message: err.to_string(),
    })?;
    if !unknown.is_empty() {
        let rows = crate::library_wire::role_rows(shared, Some(project)).await?;
        let valid = rows
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let names = unknown
            .iter()
            .map(RoleId::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        return Ok(Err(CallRefusal::Invalid {
            field: "roles".to_owned(),
            why: format!(
                "no role {names}; valid role ids: {valid}; save a project role first with forge_do(\"role.save\", …)"
            ),
        }));
    }
    let engines = shared.turns.engines().await;
    let installed = |spec: &EngineSpec| {
        engines.iter().any(|info| {
            info.installed
                && info.kind == spec.engine
                && spec
                    .agent
                    .as_ref()
                    .is_none_or(|agent| info.acp.as_ref().is_some_and(|acp| &acp.agent == agent))
        })
    };
    let mut warnings = Vec::new();
    let slots = std::iter::once(("lead".to_owned(), &doc.lead)).chain(
        doc.roles
            .iter()
            .map(|(id, spec)| (format!("role {}", id.as_str()), spec)),
    );
    for (slot, spec) in slots {
        if !installed(spec) {
            warnings.push(format!(
                "{slot}: engine {} is not installed on this PC; heads with it will not start until it is",
                engine_word(spec)
            ));
        }
    }
    Ok(Ok(warnings))
}

fn engine_word(spec: &EngineSpec) -> String {
    let engine = serde_json::to_value(spec.engine)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    match &spec.agent {
        Some(agent) => format!("{engine} {}", agent.as_str()),
        None => engine,
    }
}

/// The check an agent's `pair.save` passes before the person is asked, so a card never
/// shows a pair that would be refused. Returns the warnings the card shows.
pub(crate) async fn agent_check(
    shared: &Shared,
    project: Option<ProjectId>,
    doc: &PairDoc,
) -> Result<Vec<String>, SurfaceError> {
    let options = || Some("forge_read(\"pair.options\") lists the role ids and engines".to_owned());
    if let Err(err) = HydraPair::from_doc(doc) {
        let refusal = CallRefusal::Invalid {
            field: err.field().to_owned(),
            why: err.to_string(),
        };
        return Err(bad_pair(&refusal, options()));
    }
    match check_doc(shared, project, doc).await {
        Ok(Ok(warnings)) => Ok(warnings),
        Ok(Err(refusal)) => Err(bad_pair(&refusal, options())),
        Err(err) => Err(SurfaceError {
            code: SurfaceErrorCode::Internal,
            message: err.message,
            valid: Vec::new(),
            example: None,
            next: None,
        }),
    }
}

fn bad_pair(refusal: &CallRefusal, next: Option<String>) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: refusal.to_string(),
        valid: Vec::new(),
        example: None,
        next,
    }
}

async fn options(shared: &Shared, project: Option<ProjectId>) -> Result<PairReply, IpcError> {
    let roles = crate::library_wire::role_rows(shared, project).await?;
    let engines = shared.turns.engines().await;
    Ok(PairReply::Options(Box::new(PairOptions { roles, engines })))
}

async fn list(shared: &Shared) -> Result<PairReply, IpcError> {
    let records = records(shared).await?;
    let mut rows: Vec<PairRow> = builtin_recipes()
        .iter()
        .filter(|pair| find(&records, &pair.id).is_none())
        .map(|pair| row(pair, true, None))
        .collect();
    for record in records {
        if let Some(pair) = live(&record) {
            rows.push(row(&pair, false, Some(record.rev)));
        }
    }
    Ok(PairReply::Pairs(rows))
}

async fn save(
    shared: &Shared,
    doc: PairDoc,
    rev: Option<u64>,
    warnings: Vec<String>,
) -> Result<PairReply, IpcError> {
    let pair = match HydraPair::from_doc(&doc) {
        Ok(pair) => pair,
        Err(err) => return Ok(invalid(err.field(), err.to_string())),
    };
    if let Some(short) = doc.roles.keys().find(|id| device_name(id.as_str())) {
        return Ok(invalid(
            "roles",
            format!(
                "`{}` is reserved by Windows; pick another role id",
                short.as_str()
            ),
        ));
    }
    if doc.roles.keys().any(|id| id.as_str() == LEAD_ROLE) {
        return Ok(invalid(
            "roles",
            "`lead` is reserved for the lead session's grant; pick another role id",
        ));
    }
    let existing = records(shared)
        .await?
        .into_iter()
        .find(|record| record.id == doc.id.as_str());
    let expected = match (&existing, rev) {
        (Some(_), None) => {
            return Ok(PairReply::Refused(CallRefusal::Exists {
                what: format!("pair `{}`", doc.id.as_str()),
            }));
        }
        (None, Some(_)) => return Ok(not_found(&doc.id)),
        (_, rev) => rev,
    };
    let doc_json = serde_json::to_string(&pair.to_doc()).map_err(|err| IpcError {
        code: IpcErrorCode::Internal,
        message: err.to_string(),
    })?;
    let key = doc.id.as_str().to_owned();
    let saved = blocking(&shared.store, move |s| {
        s.put_hydra_pair(&key, expected, &doc_json, now_ms())
    })
    .await
    .map_err(|err| store_error(&err))?;
    Ok(match saved {
        Ok(rev) => PairReply::Saved {
            id: doc.id,
            rev,
            warnings,
        },
        Err(current) => PairReply::Refused(CallRefusal::Stale { current }),
    })
}

fn find<'a>(records: &'a [HydraPairRecord], id: &RecipeId) -> Option<&'a HydraPairRecord> {
    records.iter().find(|record| record.id == id.as_str())
}

pub(crate) async fn offered(shared: &Shared, id: &RecipeId) -> Result<bool, IpcError> {
    let records = records(shared).await?;
    let found = find(&records, id);
    Ok(match builtin_recipe(id) {
        Some(_) => found.is_none(),
        None => found.and_then(live).is_some(),
    })
}

async fn restore(shared: &Shared) -> Result<PairReply, IpcError> {
    let records = records(shared).await?;
    let mut ids = Vec::new();
    for pair in builtin_recipes() {
        let Some(record) = find(&records, &pair.id) else {
            continue;
        };
        let (key, rev) = (record.id.clone(), record.rev);
        let done = blocking(&shared.store, move |s| s.remove_hydra_pair(&key, rev))
            .await
            .map_err(|err| store_error(&err))?;
        if done.is_ok() {
            ids.push(pair.id.clone());
        }
    }
    Ok(PairReply::Restored { ids })
}

async fn remove(
    shared: &Shared,
    actor: Option<SessionId>,
    id: RecipeId,
) -> Result<PairReply, IpcError> {
    let built_in = builtin_recipe(&id).is_some();
    let rev = find(&records(shared).await?, &id).map(|record| record.rev);
    if built_in == rev.is_some() {
        return Ok(not_found(&id));
    }
    let default = crate::settings_wire::value(shared, APP_LAYER, PAIR_DEFAULT)
        .await
        .map_err(|err| store_error(&err))?;
    if default.as_ref().and_then(serde_json::Value::as_str) == Some(id.as_str()) {
        if actor.is_some() {
            return Ok(invalid(
                "id",
                "pair.default names this pair; choose another default first",
            ));
        }
        let unset = SettingSet {
            project: APP_LAYER,
            layer: SettingsLayer::App,
            key: PAIR_DEFAULT.to_owned(),
            value: None,
            rev: None,
        };
        crate::settings_wire::set(shared, unset).await?;
    }
    let key = id.as_str().to_owned();
    let removed = blocking(&shared.store, move |s| match rev {
        Some(rev) => s.remove_hydra_pair(&key, rev),
        None => s
            .put_hydra_pair(&key, None, REMOVED_BUILT_IN, now_ms())
            .map(|done| done.map(|_| ())),
    })
    .await
    .map_err(|err| store_error(&err))?;
    Ok(match removed {
        Ok(()) => PairReply::Removed { id },
        Err(current) => PairReply::Refused(CallRefusal::Stale { current }),
    })
}

/// What each agent of `pair` is, for those that exist in this project.
pub(crate) async fn lead_roles(
    store: &Arc<dyn Store>,
    data_dir: Option<PathBuf>,
    project_root: &Path,
    pair: &HydraPair,
) -> Vec<RoleDef> {
    let store = Arc::clone(store);
    let root = project_root.to_path_buf();
    let ids = pair.role_ids();
    tokio::task::spawn_blocking(move || {
        let data = data_dir.and_then(|path| DataDir::from_flag(&path).ok());
        let dirs = role_dirs(Some(root.as_path()), data.as_ref());
        let packs = any_pack(&packs_at(store.as_ref(), &root).unwrap_or_else(|err| {
            tracing::warn!(%err, "the project's skill packs could not be read");
            Vec::new()
        }));
        ids.iter()
            .filter_map(|id| builtin_role(id).or_else(|| find_role(&dirs, &packs, id)))
            .collect()
    })
    .await
    .unwrap_or_else(|err| {
        tracing::warn!(%err, "the pair's agents could not be read");
        Vec::new()
    })
}

pub(crate) async fn pair(store: &Arc<dyn Store>, id: Option<&RecipeId>) -> Option<HydraPair> {
    let id = id?;
    if let Some(found) = builtin_recipe(id) {
        return Some(found.clone());
    }
    let records = match blocking(store, |s| s.hydra_pairs()).await {
        Ok(records) => records,
        Err(err) => {
            tracing::warn!(%err, "saved Hydra pairs could not be read");
            return None;
        }
    };
    records.iter().filter_map(live).find(|pair| &pair.id == id)
}
