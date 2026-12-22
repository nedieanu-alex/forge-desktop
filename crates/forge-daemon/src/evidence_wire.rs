use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_evidence::{
    CITES_MAX, CapturePart, EvidenceBy, EvidenceCall, EvidenceRefusal, EvidenceReply, FindingId,
    FindingKind, FindingRow, FindingStatus, InstallTool, InvestigationId, InvestigationRow,
    InvestigationView, ItemPage, ItemRef, ItemRow, NAME_MAX, NOTE_MAX, NoteRow, REASON_MAX,
    RunKind, RunRow, RunState, SUMMARY_MAX, StyleSummary, TITLE_MAX, TargetKind, WHAT_MAX,
};
use forge_core::ipc_m8::{PlannerCall, PlannerReply};
use forge_core::surface::evidence::{EVIDENCE_FINDING_CHANGED, PAGE_BYTES};
use forge_core::surface::plugins::redact_secrets;
use forge_core::{NewEvent, ProjectId, SessionId, Topic, now_ms};
use forge_evidence::EvidencePaths;
use forge_evidence::brief::{self, ItemSummary};
use forge_evidence::capture::{self, DIGEST_FILE};
use forge_evidence::export::{self, ExportError};
use forge_evidence::kind::{self, Target};
use forge_evidence::status;
use forge_paths::project::ProjectDirs;
use forge_store::{
    FindingRecord, InvestigationRecord, ItemRecord, NoteRecord, RunRecord, Store, StoreError,
};
use serde_json::json;

use crate::evidence_runs;
use crate::hub::blocking;
use crate::server::Shared;

const VALID_SHOWN: usize = 20;
const MEASURED_FILE_MAX: u64 = 1024 * 1024;
const CARD_TITLE_MAX: usize = 120;
const NOTE_CITE_CHARS: usize = 120;
const UNDO_REASON: &str = "undo";

enum Fail {
    Refused(EvidenceRefusal),
    Ipc(IpcError),
}

type Done<T> = Result<T, Fail>;

impl From<StoreError> for Fail {
    fn from(err: StoreError) -> Self {
        Fail::Ipc(IpcError {
            code: IpcErrorCode::Store,
            message: err.to_string(),
        })
    }
}

impl From<EvidenceRefusal> for Fail {
    fn from(refusal: EvidenceRefusal) -> Self {
        Fail::Refused(refusal)
    }
}

fn internal(message: String) -> Fail {
    Fail::Ipc(IpcError {
        code: IpcErrorCode::Internal,
        message,
    })
}

fn invalid(field: &str, why: impl Into<String>) -> Fail {
    Fail::Refused(EvidenceRefusal::Invalid {
        field: field.to_owned(),
        why: why.into(),
    })
}

fn not_found(what: String, valid: Vec<String>) -> Fail {
    Fail::Refused(EvidenceRefusal::NotFound { what, valid })
}

fn unavailable(reason: impl Into<String>) -> Fail {
    Fail::Refused(EvidenceRefusal::Unavailable {
        reason: reason.into(),
    })
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: EvidenceCall,
) -> Result<Reply, IpcError> {
    let by = actor.map_or(EvidenceBy::You, EvidenceBy::Session);
    let reply = match dispatch(shared, actor, by, call).await {
        Ok(reply) => reply,
        Err(Fail::Refused(refusal)) => EvidenceReply::Refused(refusal),
        Err(Fail::Ipc(err)) => return Err(err),
    };
    Ok(Reply::Evidence { reply })
}

async fn dispatch(
    shared: &Shared,
    actor: Option<SessionId>,
    by: EvidenceBy,
    call: EvidenceCall,
) -> Done<EvidenceReply> {
    match call {
        EvidenceCall::List { project } => list(shared, project).await,
        EvidenceCall::Show {
            project,
            investigation,
        } => show(shared, project, investigation).await,
        EvidenceCall::Item {
            project,
            item,
            part,
            cursor,
        } => read_item(shared, project, item, part, cursor).await,
        EvidenceCall::Findings {
            project,
            investigation,
            status,
        } => findings(shared, project, investigation, status).await,
        EvidenceCall::Readiness { project, fresh } => {
            Ok(evidence_runs::readiness(shared, project, fresh)
                .await
                .map_err(Fail::Ipc)?)
        }
        EvidenceCall::Create {
            project,
            target,
            name,
        } => create(shared, project, by, &target, name).await,
        EvidenceCall::CaptureRun {
            project,
            investigation,
            url,
            device,
        } => {
            let root = project_root(shared, project).await?;
            let inv = load_investigation(shared, project, investigation).await?;
            if inv.kind != TargetKind::Web {
                return Err(Fail::Refused(EvidenceRefusal::WrongKind {
                    kind: inv.kind,
                    use_instead: format!(
                        "forge_do(\"evidence.rea.run\", {{\"investigation\":{},\"tool\":\"…\"}})",
                        inv.id.0
                    ),
                }));
            }
            let arc = shared
                .arc()
                .ok_or_else(|| internal("the daemon is shutting down".to_owned()))?;
            evidence_runs::capture_run(&arc, actor, &inv, &root, url, device)
                .await
                .map_err(Fail::Ipc)
        }
        EvidenceCall::ReaRun {
            project,
            investigation,
            tool,
            args,
        } => {
            let root = project_root(shared, project).await?;
            let inv = load_investigation(shared, project, investigation).await?;
            if inv.kind == TargetKind::Web {
                return Err(Fail::Refused(EvidenceRefusal::WrongKind {
                    kind: inv.kind,
                    use_instead: format!(
                        "forge_do(\"evidence.capture.run\", {{\"investigation\":{}}})",
                        inv.id.0
                    ),
                }));
            }
            check_rea_args(&tool, &args)?;
            let arc = shared
                .arc()
                .ok_or_else(|| internal("the daemon is shutting down".to_owned()))?;
            evidence_runs::rea_run(&arc, actor, &inv, &root, tool.trim().to_owned(), args)
                .await
                .map_err(Fail::Ipc)
        }
        EvidenceCall::NoteAdd {
            project,
            investigation,
            text,
        } => note_add(shared, project, investigation, by, &text).await,
        EvidenceCall::FindingAdd {
            project,
            investigation,
            kind,
            title,
            what,
            cites,
        } => {
            let add = NewFinding {
                kind,
                title,
                what,
                cites,
            };
            finding_add(shared, project, investigation, by, add).await
        }
        EvidenceCall::FindingStatus {
            project,
            finding,
            status,
            reason,
        } => finding_status(shared, project, finding, status, reason, by).await,
        EvidenceCall::FindingExport { project, finding } => {
            finding_export(shared, project, finding).await
        }
        EvidenceCall::BriefBuild {
            project,
            investigation,
            findings,
            start,
        } => brief_build(shared, actor, project, investigation, findings, start).await,
        EvidenceCall::Delete {
            project,
            investigation,
        } => delete(shared, project, investigation).await,
        EvidenceCall::Install {
            tool,
            dest,
            c_confirmed,
        } => install(shared, actor, tool, dest, c_confirmed).await,
    }
}

async fn install(
    shared: &Shared,
    actor: Option<SessionId>,
    tool: InstallTool,
    dest: PathBuf,
    c_confirmed: bool,
) -> Done<EvidenceReply> {
    evidence_runs::install(shared, actor, tool, dest, c_confirmed)
        .await
        .map_err(Fail::Ipc)
}

async fn project_root(shared: &Shared, project: ProjectId) -> Done<PathBuf> {
    let projects = blocking(&shared.store, |s| s.projects()).await?;
    match projects.iter().find(|p| p.id == project) {
        Some(found) => Ok(found.root.clone()),
        None => Err(not_found(
            format!("project {}", project.0),
            projects
                .iter()
                .take(VALID_SHOWN)
                .map(|p| p.id.0.to_string())
                .collect(),
        )),
    }
}

async fn paths_of(shared: &Shared, project: ProjectId) -> Done<(PathBuf, EvidencePaths)> {
    let root = project_root(shared, project).await?;
    let dirs = ProjectDirs::open(&root).map_err(|err| internal(err.to_string()))?;
    Ok((root, EvidencePaths::at(&dirs)))
}

async fn load_investigation(
    shared: &Shared,
    project: ProjectId,
    id: InvestigationId,
) -> Done<InvestigationRecord> {
    let found = blocking(&shared.store, move |s| match s.investigation(id)? {
        Some(record) if record.project == project => Ok(Ok(record)),
        Some(_) | None => Ok(Err(s
            .investigations(project)?
            .iter()
            .take(VALID_SHOWN)
            .map(|record| record.id.0.to_string())
            .collect::<Vec<_>>())),
    })
    .await?;
    found.map_err(|valid| not_found(format!("investigation {}", id.0), valid))
}

fn item_ref(record: &ItemRecord) -> ItemRef {
    match record.kind {
        RunKind::Capture => ItemRef::Capture(record.id),
        RunKind::Rea => ItemRef::Rea(record.id),
    }
}

fn item_row(record: &ItemRecord) -> ItemRow {
    ItemRow {
        item: item_ref(record),
        run: record.run,
        summary: record.summary.clone(),
        bytes: record.bytes,
        at_ms: record.at_ms,
    }
}

fn note_row(record: &NoteRecord) -> NoteRow {
    NoteRow {
        id: record.id,
        text: record.text.clone(),
        by: record.by,
        at_ms: record.at_ms,
    }
}

fn finding_row(record: &FindingRecord) -> FindingRow {
    FindingRow {
        id: record.id,
        investigation: record.investigation,
        kind: record.kind,
        title: record.title.clone(),
        what: record.what.clone(),
        status: record.status,
        cites: record.cites.clone(),
        by: record.by,
        changed_ms: record.changed_ms,
    }
}

fn run_row(record: &RunRecord) -> RunRow {
    RunRow {
        id: record.id,
        kind: record.kind,
        tool: record.tool.clone(),
        session: record.session,
        state: record.state,
        error: record.error.clone(),
        started_ms: record.started_ms,
        finished_ms: record.finished_ms,
    }
}

fn investigation_state(runs: &[RunRecord]) -> (RunState, Option<SessionId>) {
    let running = runs.iter().any(|run| run.state == RunState::Running);
    let latest = runs.iter().max_by_key(|run| run.id);
    let state = if running {
        RunState::Running
    } else {
        latest.map_or(RunState::Idle, |run| run.state)
    };
    (state, latest.and_then(|run| run.session))
}

fn row_of(s: &dyn Store, record: &InvestigationRecord) -> Result<InvestigationRow, StoreError> {
    let items = s.items(record.id)?;
    let runs = s.runs(record.id)?;
    let (state, session) = investigation_state(&runs);
    let captures = items.iter().filter(|i| i.kind == RunKind::Capture).count();
    Ok(InvestigationRow {
        id: record.id,
        name: record.name.clone(),
        target: record.target.clone(),
        kind: record.kind,
        kind_why: record.kind_why.clone(),
        captures: u32::try_from(captures).unwrap_or(u32::MAX),
        results: u32::try_from(items.len() - captures).unwrap_or(u32::MAX),
        notes: u32::try_from(s.notes(record.id)?.len()).unwrap_or(u32::MAX),
        findings: u32::try_from(s.findings(record.project, Some(record.id), None)?.len())
            .unwrap_or(u32::MAX),
        state,
        session,
    })
}

fn measured_of(
    paths: &EvidencePaths,
    inv: InvestigationId,
    items: &[ItemRecord],
) -> Option<StyleSummary> {
    let latest = items
        .iter()
        .filter(|item| item.kind == RunKind::Capture)
        .max_by_key(|item| item.id)?;
    let from = item_ref(latest);
    let path = paths
        .resolve(inv.0, &format!("{from}/{DIGEST_FILE}"))
        .ok()?;
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MEASURED_FILE_MAX {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    brief::parse_measured(&text, from)
}

async fn list(shared: &Shared, project: ProjectId) -> Done<EvidenceReply> {
    project_root(shared, project).await?;
    let rows = blocking(&shared.store, move |s| {
        s.investigations(project)?
            .iter()
            .map(|record| row_of(s, record))
            .collect::<Result<Vec<_>, _>>()
    })
    .await?;
    Ok(EvidenceReply::Investigations(rows))
}

async fn show(
    shared: &Shared,
    project: ProjectId,
    investigation: InvestigationId,
) -> Done<EvidenceReply> {
    let (_, paths) = paths_of(shared, project).await?;
    let record = load_investigation(shared, project, investigation).await?;
    let view = blocking(&shared.store, move |s| {
        let items = s.items(record.id)?;
        let measured = measured_of(&paths, record.id, &items);
        Ok(InvestigationView {
            row: row_of(s, &record)?,
            items: items.iter().map(item_row).collect(),
            notes: s.notes(record.id)?.iter().map(note_row).collect(),
            findings: s
                .findings(project, Some(record.id), None)?
                .iter()
                .map(finding_row)
                .collect(),
            runs: s.runs(record.id)?.iter().map(run_row).collect(),
            measured,
        })
    })
    .await?;
    Ok(EvidenceReply::Investigation(Box::new(view)))
}

async fn findings(
    shared: &Shared,
    project: ProjectId,
    investigation: Option<InvestigationId>,
    status: Option<FindingStatus>,
) -> Done<EvidenceReply> {
    project_root(shared, project).await?;
    if let Some(id) = investigation {
        load_investigation(shared, project, id).await?;
    }
    let rows = blocking(&shared.store, move |s| {
        Ok(s.findings(project, investigation, status)?
            .iter()
            .map(finding_row)
            .collect::<Vec<_>>())
    })
    .await?;
    Ok(EvidenceReply::Findings(rows))
}

fn evidence_ids(s: &dyn Store, project: ProjectId) -> Result<Vec<String>, StoreError> {
    let mut ids = Vec::new();
    for record in s.investigations(project)? {
        ids.extend(s.items(record.id)?.iter().map(|i| item_ref(i).to_string()));
        ids.extend(s.notes(record.id)?.iter().map(|n| format!("note-{}", n.id)));
    }
    ids.truncate(VALID_SHOWN);
    Ok(ids)
}

async fn read_item(
    shared: &Shared,
    project: ProjectId,
    item: ItemRef,
    part: CapturePart,
    cursor: Option<u32>,
) -> Done<EvidenceReply> {
    let (_, paths) = paths_of(shared, project).await?;
    let id = match item {
        ItemRef::Capture(id) | ItemRef::Rea(id) => id,
        ItemRef::Note(_) => {
            return Err(invalid(
                "item",
                format!(
                    "{item} is a note; its text is in forge_read(\"evidence.investigation\", {{\"investigation\": …}})"
                ),
            ));
        }
    };
    let found = blocking(&shared.store, move |s| {
        let record = s.item(id)?.filter(|record| item_ref(record) == item);
        let Some(record) = record else {
            return Ok(Err(evidence_ids(s, project)?));
        };
        match s.investigation(record.investigation)? {
            Some(inv) if inv.project == project => Ok(Ok(record)),
            Some(_) | None => Ok(Err(evidence_ids(s, project)?)),
        }
    })
    .await?;
    let record = found.map_err(|valid| not_found(format!("evidence {item}"), valid))?;
    let Some(file) = capture::part_file(&item, part) else {
        let valid: Vec<String> = capture::parts_of(&item)
            .iter()
            .map(ToString::to_string)
            .collect();
        return Err(invalid(
            "part",
            format!("{item} has no part `{part}`; parts: {}", valid.join(", ")),
        ));
    };
    let path = paths
        .resolve(record.investigation.0, &format!("{item}/{file}"))
        .map_err(|err| match err {
            forge_evidence::PathError::MissingRoot(_) => not_found(
                format!("evidence {item} files (its folder is gone from disk)"),
                Vec::new(),
            ),
            other => internal(other.to_string()),
        })?;
    let start = cursor.unwrap_or(0);
    let read = tokio::task::spawn_blocking(move || read_page(&path, start))
        .await
        .map_err(|_| internal("the page reader stopped".to_owned()))?;
    match read {
        Ok((text, more)) => Ok(EvidenceReply::Item(ItemPage {
            item,
            part,
            text: redact_secrets(&text),
            more,
        })),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(not_found(
            format!("evidence part {part} of {item} (not saved)"),
            capture::parts_of(&item)
                .iter()
                .map(ToString::to_string)
                .collect(),
        )),
        Err(err) => Err(internal(format!("could not read {item}: {err}"))),
    }
}

fn read_page(path: &Path, cursor: u32) -> std::io::Result<(String, Option<u32>)> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let start = u64::from(cursor).min(len);
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    file.take(PAGE_BYTES as u64 + 4).read_to_end(&mut buf)?;
    let skip = buf
        .iter()
        .take(3)
        .take_while(|byte| **byte & 0xC0 == 0x80)
        .count();
    let body = &buf[skip..];
    let chunk = &body[..body.len().min(PAGE_BYTES)];
    let used = match std::str::from_utf8(chunk) {
        Ok(_) => chunk.len(),
        Err(err) if err.error_len().is_none() => err.valid_up_to(),
        Err(_) => chunk.len(),
    };
    let text = String::from_utf8_lossy(&chunk[..used]).into_owned();
    let next = start + skip as u64 + used as u64;
    let more = if next < len {
        u32::try_from(next).ok()
    } else {
        None
    };
    Ok((text, more))
}

fn default_name(target: &str, kind: TargetKind) -> String {
    let base = if kind == TargetKind::Web {
        target
            .split_once("://")
            .map_or(target, |(_, rest)| rest)
            .split(['/', '?', '#'])
            .next()
            .unwrap_or(target)
            .to_owned()
    } else {
        Path::new(target)
            .file_name()
            .map_or_else(|| target.to_owned(), |n| n.to_string_lossy().into_owned())
    };
    base.chars().take(NAME_MAX).collect()
}

async fn create(
    shared: &Shared,
    project: ProjectId,
    by: EvidenceBy,
    target: &str,
    name: Option<String>,
) -> Done<EvidenceReply> {
    let root = project_root(shared, project).await?;
    let caller = if matches!(by, EvidenceBy::Session(_)) {
        kind::Caller::Agent
    } else {
        kind::Caller::Person
    };
    let text = target.to_owned();
    let detected =
        tokio::task::spawn_blocking(move || kind::detect_with(&kind::RealFs, &text, &root, caller))
            .await
            .map_err(|_| internal("the target check stopped".to_owned()))?
            .map_err(|err| match err {
                kind::DetectError::Outside { .. } => Fail::Refused(EvidenceRefusal::Outside {
                    path: target.trim().chars().take(NAME_MAX).collect(),
                }),
                other => Fail::Refused(EvidenceRefusal::BadTarget {
                    why: other.to_string(),
                }),
            })?;
    if detected.outside && caller == kind::Caller::Agent {
        return Err(Fail::Refused(EvidenceRefusal::Outside {
            path: target.trim().chars().take(NAME_MAX).collect(),
        }));
    }
    let stored_target = match &detected.target {
        Target::Url(url) => url.as_str().to_owned(),
        Target::Path(path) => path.display().to_string(),
    };
    let name = match name.map(|name| name.trim().to_owned()) {
        Some(name) if !name.is_empty() => {
            if name.chars().count() > NAME_MAX {
                return Err(invalid(
                    "name",
                    format!("the name is longer than {NAME_MAX} characters"),
                ));
            }
            redact_secrets(&name)
        }
        Some(_) | None => default_name(&stored_target, detected.kind),
    };
    let record = InvestigationRecord {
        id: InvestigationId(0),
        project,
        name,
        target: stored_target,
        kind: detected.kind,
        kind_why: detected.why,
        outside: detected.outside,
        by,
        created_ms: now_ms(),
    };
    let row = blocking(&shared.store, move |s| {
        let id = s.put_investigation(&record)?;
        let stored = InvestigationRecord { id, ..record };
        row_of(s, &stored)
    })
    .await?;
    Ok(EvidenceReply::Created(row))
}

fn check_rea_args(tool: &str, args: &[String]) -> Done<()> {
    if tool.trim().is_empty() {
        return Err(invalid("tool", "name an REA tool"));
    }
    for arg in args {
        let ok = arg
            .split_once('=')
            .is_some_and(|(key, _)| !key.trim().is_empty());
        if !ok {
            return Err(invalid(
                "args",
                format!("each argument is key=value; `{}` is not", short(arg)),
            ));
        }
    }
    Ok(())
}

fn short(text: &str) -> String {
    text.chars().take(40).collect()
}

async fn note_add(
    shared: &Shared,
    project: ProjectId,
    investigation: InvestigationId,
    by: EvidenceBy,
    text: &str,
) -> Done<EvidenceReply> {
    let inv = load_investigation(shared, project, investigation).await?;
    let text = text.trim();
    if text.is_empty() {
        return Err(invalid("text", "the note is empty"));
    }
    if text.chars().count() > NOTE_MAX {
        return Err(invalid(
            "text",
            format!("the note is longer than {NOTE_MAX} characters"),
        ));
    }
    let record = NoteRecord {
        id: 0,
        investigation: inv.id,
        text: redact_secrets(text),
        by,
        at_ms: now_ms(),
    };
    let note = blocking(&shared.store, move |s| s.put_note(&record)).await?;
    Ok(EvidenceReply::Noted { note })
}

struct NewFinding {
    kind: FindingKind,
    title: String,
    what: String,
    cites: Vec<ItemRef>,
}

fn valid_cites(s: &dyn Store, inv: InvestigationId) -> Result<Vec<ItemRef>, StoreError> {
    let mut ids: Vec<ItemRef> = s.items(inv)?.iter().map(item_ref).collect();
    ids.extend(s.notes(inv)?.iter().map(|note| ItemRef::Note(note.id)));
    Ok(ids)
}

async fn finding_add(
    shared: &Shared,
    project: ProjectId,
    investigation: InvestigationId,
    by: EvidenceBy,
    add: NewFinding,
) -> Done<EvidenceReply> {
    let inv = load_investigation(shared, project, investigation).await?;
    let title = add.title.trim().to_owned();
    let what = add.what.trim().to_owned();
    if title.is_empty() || title.chars().count() > TITLE_MAX {
        return Err(invalid(
            "title",
            format!("give a title of 1 to {TITLE_MAX} characters"),
        ));
    }
    if what.is_empty() || what.chars().count() > WHAT_MAX {
        return Err(invalid(
            "what",
            format!("say what was found in 1 to {WHAT_MAX} characters"),
        ));
    }
    let mut cites: Vec<ItemRef> = Vec::new();
    for cite in add.cites {
        if !cites.contains(&cite) {
            cites.push(cite);
        }
    }
    if cites.len() > CITES_MAX {
        return Err(invalid(
            "cites",
            format!("cite at most {CITES_MAX} pieces of evidence"),
        ));
    }
    let record = FindingRecord {
        id: FindingId(0),
        investigation: inv.id,
        kind: add.kind,
        title: redact_secrets(&title),
        what: redact_secrets(&what),
        status: FindingStatus::New,
        cites,
        by,
        created_ms: now_ms(),
        changed_ms: now_ms(),
    };
    let filed = blocking(&shared.store, move |s| {
        let valid = valid_cites(s, record.investigation)?;
        if let Some(missing) = record.cites.iter().find(|cite| !valid.contains(cite)) {
            return Ok(Err((
                format!(
                    "evidence {missing} in investigation {}",
                    record.investigation.0
                ),
                valid.iter().map(ToString::to_string).collect::<Vec<_>>(),
            )));
        }
        let id = s.put_finding(&record)?;
        Ok(Ok(FindingRecord { id, ..record }))
    })
    .await?;
    let record = filed.map_err(|(what, valid)| not_found(what, valid))?;
    publish_changed(shared, project, &record, None).await;
    Ok(EvidenceReply::Filed(finding_row(&record)))
}

async fn publish_changed(
    shared: &Shared,
    project: ProjectId,
    record: &FindingRecord,
    from: Option<FindingStatus>,
) {
    let mut payload = json!({
        "investigation": record.investigation.0,
        "finding": record.id.0,
        "to": record.status.as_str(),
    });
    if let (Some(from), Some(map)) = (from, payload.as_object_mut()) {
        map.insert("from".to_owned(), json!(from.as_str()));
    }
    let event = NewEvent {
        topic: Topic::project(project),
        kind: EVIDENCE_FINDING_CHANGED.to_owned(),
        payload,
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, "the finding event could not be published");
    }
}

async fn load_finding(
    shared: &Shared,
    project: ProjectId,
    finding: FindingId,
) -> Done<FindingRecord> {
    let found = blocking(&shared.store, move |s| match s.finding(finding)? {
        Some(record) => match s.investigation(record.investigation)? {
            Some(inv) if inv.project == project => Ok(Ok(record)),
            Some(_) | None => Ok(Err(known_findings(s, project)?)),
        },
        None => Ok(Err(known_findings(s, project)?)),
    })
    .await?;
    found.map_err(|valid| not_found(format!("finding {}", finding.0), valid))
}

fn known_findings(s: &dyn Store, project: ProjectId) -> Result<Vec<String>, StoreError> {
    Ok(s.findings(project, None, None)?
        .iter()
        .take(VALID_SHOWN)
        .map(|record| record.id.0.to_string())
        .collect())
}

fn reason_text(reason: Option<String>) -> Done<Option<String>> {
    let Some(text) = reason else {
        return Ok(None);
    };
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if text.chars().count() > REASON_MAX {
        return Err(invalid(
            "reason",
            format!("the reason is longer than {REASON_MAX} characters"),
        ));
    }
    Ok(Some(redact_secrets(text)))
}

fn move_refusal(err: status::MoveError, from: FindingStatus) -> Fail {
    match err {
        status::MoveError::NotAllowed { valid, .. } => {
            Fail::Refused(EvidenceRefusal::BadMove { from, valid })
        }
        status::MoveError::ReasonNeeded => invalid("reason", "dismissing needs a reason"),
        status::MoveError::ReasonTooLong => invalid(
            "reason",
            format!("the reason is longer than {REASON_MAX} characters"),
        ),
    }
}

async fn finding_status(
    shared: &Shared,
    project: ProjectId,
    finding: FindingId,
    to: FindingStatus,
    reason: Option<String>,
    by: EvidenceBy,
) -> Done<EvidenceReply> {
    let record = load_finding(shared, project, finding).await?;
    let reason = reason_text(reason)?;
    let from = record.status;
    let undoing = reason.as_deref() == Some(UNDO_REASON);
    let moved = blocking(&shared.store, move |s| {
        let reverses_last = undoing
            && s.moves(finding)?
                .iter()
                .max_by_key(|m| m.id)
                .is_some_and(|last| last.to == from && last.from == to);
        if !reverses_last && let Err(err) = status::check_move(from, to, reason.as_deref()) {
            return Ok(Err(err));
        }
        match s.move_finding(finding, from, to, reason.as_deref(), by, now_ms())? {
            Ok(()) => Ok(Ok(None)),
            Err(actual) => Ok(Ok(Some(actual))),
        }
    })
    .await?
    .map_err(|err| move_refusal(err, from))?;
    if let Some(actual) = moved {
        return Err(Fail::Refused(EvidenceRefusal::BadMove {
            from: actual,
            valid: status::next(actual).to_vec(),
        }));
    }
    let mut changed = record;
    changed.status = to;
    publish_changed(shared, project, &changed, Some(from)).await;
    Ok(EvidenceReply::Moved { finding, from, to })
}

fn cite_summaries(
    s: &dyn Store,
    inv: InvestigationId,
    cites: &[ItemRef],
) -> Result<Vec<ItemSummary>, StoreError> {
    let items = s.items(inv)?;
    let notes = s.notes(inv)?;
    let mut out = Vec::new();
    for cite in cites {
        let summary = match cite {
            ItemRef::Capture(_) | ItemRef::Rea(_) => items
                .iter()
                .find(|item| item_ref(item) == *cite)
                .map(|item| item.summary.clone()),
            ItemRef::Note(id) => notes
                .iter()
                .find(|note| note.id == *id)
                .map(|note| note.text.chars().take(NOTE_CITE_CHARS).collect()),
        };
        if let Some(summary) = summary {
            out.push(ItemSummary {
                item: *cite,
                summary: summary.chars().take(SUMMARY_MAX).collect(),
            });
        }
    }
    Ok(out)
}

async fn finding_export(
    shared: &Shared,
    project: ProjectId,
    finding: FindingId,
) -> Done<EvidenceReply> {
    let root = project_root(shared, project).await?;
    let record = load_finding(shared, project, finding).await?;
    let row = finding_row(&record);
    let (inv_row, summaries) = blocking(&shared.store, move |s| {
        let inv = s.investigation(record.investigation)?;
        let summaries = cite_summaries(s, record.investigation, &record.cites)?;
        match inv {
            Some(inv) => Ok(Some((row_of(s, &inv)?, summaries))),
            None => Ok(None),
        }
    })
    .await?
    .ok_or_else(|| not_found(format!("finding {}", finding.0), Vec::new()))?;
    let written = tokio::task::spawn_blocking(move || {
        export::write_finding(&root, &inv_row, &row, &summaries)
    })
    .await
    .map_err(|_| internal("the export stopped".to_owned()))?;
    match written {
        Ok(path) => Ok(EvidenceReply::Exported { path }),
        Err(ExportError::Io { path, reason }) => {
            Err(unavailable(format!("could not write {path}: {reason}")))
        }
        Err(err) => Err(invalid(
            "export",
            format!("{err}; move or rename it, then export again"),
        )),
    }
}

async fn brief_build(
    shared: &Shared,
    actor: Option<SessionId>,
    project: ProjectId,
    investigation: InvestigationId,
    findings: Vec<FindingId>,
    start: bool,
) -> Done<EvidenceReply> {
    let (root, paths) = paths_of(shared, project).await?;
    let inv = load_investigation(shared, project, investigation).await?;
    let mut wanted: Vec<FindingId> = Vec::new();
    for id in findings {
        if !wanted.contains(&id) {
            wanted.push(id);
        }
    }
    if wanted.is_empty() {
        return Err(invalid("findings", "select at least one finding"));
    }
    let gathered = blocking(&shared.store, move |s| {
        let all = s.findings(project, Some(inv.id), None)?;
        let mut chosen = Vec::new();
        for id in &wanted {
            match all.iter().find(|record| record.id == *id) {
                Some(record) => chosen.push(finding_row(record)),
                None => {
                    return Ok(Err((
                        format!("finding {} in investigation {}", id.0, inv.id.0),
                        all.iter()
                            .take(VALID_SHOWN)
                            .map(|record| record.id.0.to_string())
                            .collect::<Vec<_>>(),
                    )));
                }
            }
        }
        let cites: Vec<ItemRef> = chosen.iter().flat_map(|f| f.cites.clone()).collect();
        let summaries = cite_summaries(s, inv.id, &cites)?;
        let measured = measured_of(&paths, inv.id, &s.items(inv.id)?);
        Ok(Ok((row_of(s, &inv)?, chosen, summaries, measured)))
    })
    .await?
    .map_err(|(what, valid)| not_found(what, valid))?;
    let (row, chosen, summaries, measured) = gathered;
    let token_files = tokio::task::spawn_blocking(move || brief::token_files(&root))
        .await
        .map_err(|_| internal("the token file search stopped".to_owned()))?;
    let text = brief::brief(&row, &chosen, &summaries, measured.as_ref(), &token_files);
    let title = card_title(&row.name);
    let chars = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
    let created = crate::planner_wire::handle(
        shared,
        actor,
        PlannerCall::Create {
            project,
            title,
            brief: text,
            start,
        },
    )
    .await
    .map_err(Fail::Ipc)?;
    match created {
        Reply::Planner {
            reply: PlannerReply::Created { session, .. },
        } => Ok(EvidenceReply::BriefBuilt {
            card: session,
            chars,
        }),
        Reply::Planner {
            reply: PlannerReply::Refused(refusal),
        } => Err(unavailable(format!(
            "the Planner refused the card: {refusal}"
        ))),
        _ => Err(internal("the planner answered something else".to_owned())),
    }
}

fn card_title(name: &str) -> String {
    let title = format!("Evidence: {name} · brief");
    title.chars().take(CARD_TITLE_MAX).collect()
}

async fn delete(
    shared: &Shared,
    project: ProjectId,
    investigation: InvestigationId,
) -> Done<EvidenceReply> {
    let (_, paths) = paths_of(shared, project).await?;
    let inv = load_investigation(shared, project, investigation).await?;
    evidence_runs::cancel_runs(shared, inv.id).await;
    let id = inv.id;
    let runs = shared.evidence_runs.clone();
    let store = std::sync::Arc::clone(&shared.store);
    let files = tokio::task::spawn_blocking(move || {
        runs.with_files_held(|| {
            let files = paths
                .remove_investigation(id.0)
                .map_err(|err| unavailable(format!("could not delete the files: {err}")))?;
            store.delete_investigation(id)?;
            Ok::<_, Fail>(files)
        })
    })
    .await
    .map_err(|_| internal("the delete stopped".to_owned()))??;
    Ok(EvidenceReply::Deleted {
        investigation: id,
        files,
    })
}
