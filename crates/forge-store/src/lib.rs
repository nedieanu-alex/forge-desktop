//! Storage behind a `Store` trait; v1 is SQLite (WAL, migrations).

mod brain;
pub mod migrate;
pub mod sqlite;

pub use migrate::{MIGRATIONS, Migration, migrate};
pub use sqlite::{SqliteStore, StoreHealth};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use forge_core::acp::AgentId;
use forge_core::agent::{SessionPatch, SessionRow, StartTurn, TurnCompletion, TurnId, TurnRow};
use forge_core::brain::{BrainScope, Change, Lesson, LessonId, Outcome};
use forge_core::engine::{EngineKind, ResumeToken, TurnEnd};
use forge_core::hydra::{HeadId, HeadPatch, HeadRecord, NewHead, NewNotice, Notice, NoticeId};
use forge_core::ipc_activity::ActivityEnd;
use forge_core::ipc_evidence::{
    EvidenceBy, FindingId, FindingKind, FindingStatus, InvestigationId, ItemRef, RunId, RunKind,
    RunState, TargetKind,
};
use forge_core::ipc_remote::{DeviceId, DeviceRecord, NewDevice, RemoteConfig};
use forge_core::ipc_seo::{
    AuditId, AuditState, DeepFindingRow, DeepId, DeepPart, DeepState, PartState, ReportId, SeoBy,
    SeoFindingId, Severity, SiteId,
};
use forge_core::ipc_workflow as wf;
use forge_core::surface::Class;
use forge_core::{
    Event, EventSeq, NewEvent, Project, ProjectId, Session, SessionId, Topic, UnixMs,
};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// A migration step failed; its transaction was rolled back.
    #[error("migration to version {version} failed: {source}")]
    Migration {
        version: u32,
        #[source]
        source: rusqlite::Error,
    },
    #[error("database schema {found} is newer than this build supports ({supported})")]
    TooNew { found: u32, supported: u32 },
    #[error("{0} not found")]
    NotFound(&'static str),
    #[error("path is not valid UTF-8: {0}")]
    NonUtf8Path(PathBuf),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid stored value: {0}")]
    InvalidData(String),
    #[error("{what} is full: at most {max}")]
    Full { what: &'static str, max: u32 },
    #[error("store lock poisoned")]
    Poisoned,
}

pub trait Store: Send + Sync + 'static {
    fn schema_version(&self) -> Result<u32, StoreError>;
    /// Append an event; the returned event carries its sequence number.
    fn append_event(&self, event: &NewEvent, at_ms: UnixMs) -> Result<Event, StoreError>;
    /// Events with `seq > after`, oldest first, at most `limit`, optionally one topic.
    fn events_after(
        &self,
        after: Option<EventSeq>,
        topic: Option<&Topic>,
        limit: usize,
    ) -> Result<Vec<Event>, StoreError>;
    fn last_event_seq(&self) -> Result<Option<EventSeq>, StoreError>;
    /// Insert the project or return the existing one with the same root.
    fn upsert_project(&self, root: &Path, name: &str) -> Result<Project, StoreError>;
    /// All projects, oldest first.
    fn projects(&self) -> Result<Vec<Project>, StoreError>;
    fn move_project(&self, _project: ProjectId, _root: &Path) -> Result<(), StoreError> {
        Err(StoreError::NotFound("project"))
    }
    fn create_session(&self, project: ProjectId, title: &str) -> Result<Session, StoreError>;
    /// The sessions of a project, oldest first.
    fn sessions(&self, project: ProjectId) -> Result<Vec<Session>, StoreError>;
    fn session_row(&self, session: SessionId) -> Result<SessionRow, StoreError>;
    /// The session rows of a project, oldest first.
    fn session_rows(&self, project: ProjectId) -> Result<Vec<SessionRow>, StoreError>;
    /// Start a turn and assign its per-session number.
    fn begin_turn(&self, start: &StartTurn, started_ms: UnixMs) -> Result<TurnRow, StoreError>;
    fn end_turn(&self, turn: TurnId, completion: &TurnCompletion) -> Result<TurnRow, StoreError>;
    /// Turns of a session, oldest first.
    fn turns(&self, session: SessionId) -> Result<Vec<TurnRow>, StoreError>;
    /// Every turn without a terminal row, oldest first.
    fn open_turns(&self) -> Result<Vec<TurnRow>, StoreError>;
    fn last_resume_token(
        &self,
        session: SessionId,
        engine: EngineKind,
        agent: Option<&AgentId>,
    ) -> Result<Option<ResumeToken>, StoreError>;
    fn update_session(
        &self,
        session: SessionId,
        patch: &SessionPatch,
    ) -> Result<SessionRow, StoreError>;
    fn delete_session(&self, session: SessionId) -> Result<(), StoreError>;
    fn create_head(&self, head: &NewHead) -> Result<HeadRecord, StoreError>;
    /// Heads belonging to one lead, oldest first.
    fn heads(&self, lead: SessionId) -> Result<Vec<HeadRecord>, StoreError>;
    fn head(&self, head: HeadId) -> Result<HeadRecord, StoreError>;
    fn update_head(&self, head: HeadId, patch: &HeadPatch) -> Result<HeadRecord, StoreError>;
    fn add_notice(&self, notice: &NewNotice) -> Result<Notice, StoreError>;
    /// Undelivered notices of one lead, oldest first.
    fn undelivered_notices(&self, lead: SessionId) -> Result<Vec<Notice>, StoreError>;
    /// Mark notices delivered. Missing ids are ignored so delivery is idempotent.
    fn mark_delivered(&self, ids: &[NoticeId], delivered_ms: UnixMs) -> Result<(), StoreError>;
    fn kv_get(&self, key: &str) -> Result<Option<String>, StoreError>;
    fn kv_set(&self, key: &str, value: &str) -> Result<(), StoreError>;
    fn ledger(&self, session: SessionId) -> Result<Option<LedgerRow>, StoreError> {
        let _ = session;
        Ok(None)
    }
    fn put_ledger(
        &self,
        session: SessionId,
        expected_rev: Option<u64>,
        doc_json: &str,
        at_ms: UnixMs,
    ) -> Result<Result<u64, u64>, StoreError> {
        let _ = (session, expected_rev, doc_json, at_ms);
        Err(unsupported())
    }
    fn add_session_link(
        &self,
        from: SessionId,
        to: SessionId,
        kind: &str,
        at_ms: UnixMs,
    ) -> Result<(), StoreError> {
        let _ = (from, to, kind, at_ms);
        Err(unsupported())
    }
    fn session_links(&self, session: SessionId) -> Result<Vec<SessionLinkRow>, StoreError> {
        let _ = session;
        Ok(Vec::new())
    }
    fn set_seed(
        &self,
        session: SessionId,
        seed: &str,
        fresh: bool,
        then_prompt: Option<&str>,
        at_ms: UnixMs,
    ) -> Result<(), StoreError> {
        let _ = (session, seed, fresh, then_prompt, at_ms);
        Err(unsupported())
    }
    fn peek_seed(&self, session: SessionId) -> Result<Option<SeedRow>, StoreError> {
        let _ = session;
        Ok(None)
    }
    fn take_seed(&self, session: SessionId) -> Result<Option<SeedRow>, StoreError> {
        let _ = session;
        Ok(None)
    }
    fn context_epoch(&self, session: SessionId) -> Result<u32, StoreError> {
        let _ = session;
        Ok(0)
    }
    fn set_context_epoch(&self, session: SessionId, n: u32) -> Result<(), StoreError> {
        let _ = (session, n);
        Err(unsupported())
    }
    fn set_turn_context(&self, turn: TurnId, tokens: u64) -> Result<(), StoreError> {
        let _ = (turn, tokens);
        Err(unsupported())
    }
    fn set_turn_resume(&self, turn: TurnId, token: &ResumeToken) -> Result<(), StoreError> {
        let _ = (turn, token);
        Err(unsupported())
    }
    fn turn_contexts(&self, session: SessionId) -> Result<Vec<(u32, Option<u64>)>, StoreError> {
        let _ = session;
        Ok(Vec::new())
    }
    fn settings_rows(&self, project: ProjectId) -> Result<Vec<SettingRow>, StoreError> {
        let _ = project;
        Ok(Vec::new())
    }
    fn settings_rev(&self) -> Result<u64, StoreError> {
        Ok(0)
    }
    fn setting_rev(&self, layer_project: i64, key: &str) -> Result<u64, StoreError> {
        let _ = (layer_project, key);
        Ok(0)
    }
    fn put_setting(
        &self,
        layer_project: i64,
        key: &str,
        value_json: Option<&str>,
        expected_rev: Option<u64>,
        by: &str,
        at_ms: UnixMs,
    ) -> Result<Result<(Option<String>, u64), u64>, StoreError> {
        let _ = (layer_project, key, value_json, expected_rev, by, at_ms);
        Err(unsupported())
    }
    fn head_by_session(&self, session: SessionId) -> Result<Option<HeadRecord>, StoreError> {
        let _ = session;
        Ok(None)
    }
    fn planner_cards(&self, project: ProjectId) -> Result<Vec<PlannerCardRecord>, StoreError> {
        let _ = project;
        Ok(Vec::new())
    }
    fn planner_card(&self, session: SessionId) -> Result<Option<PlannerCardRecord>, StoreError> {
        let _ = session;
        Ok(None)
    }
    /// Per project: open-turn sessions (heads included), plan-waiting sessions and the newest turn end; blank projects omitted.
    fn project_activity(&self) -> Result<Vec<StoredActivity>, StoreError> {
        derive_project_activity(self)
    }
    /// Newest `last_active_ms` of each project's own sessions (heads excluded); projects without sessions are absent.
    fn project_last_active(&self) -> Result<Vec<(ProjectId, UnixMs)>, StoreError> {
        let mut out = Vec::new();
        for project in self.projects()? {
            if let Some(newest) = self
                .session_rows(project.id)?
                .iter()
                .map(|row| row.last_active_ms)
                .max()
            {
                out.push((project.id, newest));
            }
        }
        Ok(out)
    }
    fn put_planner_card(&self, card: &PlannerCardRecord) -> Result<(), StoreError> {
        let _ = card;
        Err(unsupported())
    }
    fn planner_ledgers(
        &self,
        project: ProjectId,
    ) -> Result<Vec<(SessionId, LedgerRow)>, StoreError> {
        let _ = project;
        Ok(Vec::new())
    }
    fn set_planner_brief(
        &self,
        session: SessionId,
        was: Option<&str>,
        brief: &str,
    ) -> Result<bool, StoreError> {
        let _ = (session, was, brief);
        Err(unsupported())
    }
    fn brain_lesson(&self, id: LessonId) -> Result<Option<Lesson>, StoreError> {
        let _ = id;
        Ok(None)
    }
    /// Oldest first.
    fn brain_lessons(&self, scope: BrainScope) -> Result<Vec<Lesson>, StoreError> {
        let _ = scope;
        Ok(Vec::new())
    }
    /// The id the new lesson got; the one in `lesson` is ignored.
    fn brain_insert(&self, lesson: &Lesson) -> Result<LessonId, StoreError> {
        let _ = lesson;
        Err(unsupported())
    }
    /// Set the lesson's count of wrong reports back to none.
    fn brain_forgive(&self, id: LessonId) -> Result<(), StoreError> {
        let _ = id;
        Err(unsupported())
    }
    /// Everything but the counters.
    fn brain_update(&self, lesson: &Lesson) -> Result<(), StoreError> {
        let _ = lesson;
        Err(unsupported())
    }
    fn brain_delete(&self, id: LessonId) -> Result<(), StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn brain_log(&self, change: &Change) -> Result<(), StoreError> {
        let _ = change;
        Err(unsupported())
    }
    /// Newest first.
    fn brain_changes(&self, scope: BrainScope, limit: usize) -> Result<Vec<Change>, StoreError> {
        let _ = (scope, limit);
        Ok(Vec::new())
    }
    fn brain_give(
        &self,
        session: SessionId,
        turn: u32,
        ids: &[LessonId],
        at_ms: UnixMs,
    ) -> Result<(), StoreError> {
        let _ = (session, turn, ids, at_ms);
        Err(unsupported())
    }
    /// What this session was given in turn `from` and after.
    fn brain_given(&self, session: SessionId, from: u32) -> Result<Vec<LessonId>, StoreError> {
        let _ = (session, from);
        Ok(Vec::new())
    }
    /// `None` when the lesson is gone or this turn already reported it.
    fn brain_report(
        &self,
        id: LessonId,
        session: SessionId,
        turn: u32,
        outcome: Outcome,
        at_ms: UnixMs,
    ) -> Result<Option<Lesson>, StoreError> {
        let _ = (id, session, turn, outcome, at_ms);
        Err(unsupported())
    }
    /// Times given and times helped since `since`.
    fn brain_totals(&self, scope: BrainScope, since: UnixMs) -> Result<(u32, u32), StoreError> {
        let _ = (scope, since);
        Ok((0, 0))
    }
    fn put_verify_run(&self, run: &VerifyRunRecord) -> Result<i64, StoreError> {
        let _ = run;
        Err(unsupported())
    }
    fn verify_runs(
        &self,
        project: ProjectId,
        limit: usize,
    ) -> Result<Vec<VerifyRunRecord>, StoreError> {
        let _ = (project, limit);
        Ok(Vec::new())
    }
    fn mcp_servers(&self) -> Result<Vec<McpServerRecord>, StoreError> {
        Ok(Vec::new())
    }
    fn mcp_server(&self, name: &str) -> Result<Option<McpServerRecord>, StoreError> {
        let _ = name;
        Ok(None)
    }
    fn put_mcp_server(
        &self,
        server: &McpServerRecord,
        expected_rev: Option<u64>,
    ) -> Result<Result<u64, u64>, StoreError> {
        let _ = (server, expected_rev);
        Err(unsupported())
    }
    fn remove_mcp_server(
        &self,
        name: &str,
        expected_rev: u64,
    ) -> Result<Result<(), u64>, StoreError> {
        let _ = (name, expected_rev);
        Err(unsupported())
    }
    fn approval_rules(&self, project: ProjectId) -> Result<Vec<ApprovalRuleRecord>, StoreError> {
        let _ = project;
        Ok(Vec::new())
    }
    fn put_approval_rule(&self, rule: &ApprovalRuleRecord) -> Result<i64, StoreError> {
        let _ = rule;
        Err(unsupported())
    }
    fn remove_approval_rule(&self, id: i64) -> Result<bool, StoreError> {
        let _ = id;
        Ok(false)
    }
    fn hydra_pairs(&self) -> Result<Vec<HydraPairRecord>, StoreError> {
        Ok(Vec::new())
    }
    fn put_hydra_pair(
        &self,
        id: &str,
        expected_rev: Option<u64>,
        doc_json: &str,
        at_ms: UnixMs,
    ) -> Result<Result<u64, u64>, StoreError> {
        let _ = (id, expected_rev, doc_json, at_ms);
        Err(unsupported())
    }
    fn remove_hydra_pair(
        &self,
        id: &str,
        expected_rev: u64,
    ) -> Result<Result<(), u64>, StoreError> {
        let _ = (id, expected_rev);
        Err(unsupported())
    }
    fn session_origin(&self, session: SessionId) -> Result<Option<String>, StoreError> {
        let _ = session;
        Ok(None)
    }
    fn sessions_started_by(
        &self,
        origin: &str,
        since: UnixMs,
        limit: u32,
    ) -> Result<Vec<StartedSession>, StoreError> {
        let _ = (origin, since, limit);
        Err(unsupported())
    }
    fn put_session_origin(&self, session: SessionId, created_by: &str) -> Result<(), StoreError> {
        let _ = (session, created_by);
        Err(unsupported())
    }
    fn plugins(&self) -> Result<Vec<PluginRecord>, StoreError> {
        Err(unsupported())
    }
    fn plugin(&self, id: &str) -> Result<Option<PluginRecord>, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn plugin_grants(&self, id: &str) -> Result<Vec<(String, GrantState)>, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn put_plugin(
        &self,
        plugin: &PluginRecord,
        grants: &[(String, GrantState)],
        expected_rev: Option<u64>,
    ) -> Result<Result<u64, u64>, StoreError> {
        let _ = (plugin, grants, expected_rev);
        Err(unsupported())
    }
    fn set_plugin_grants(
        &self,
        id: &str,
        grants: &[(String, GrantState)],
        expected_rev: u64,
        at_ms: UnixMs,
    ) -> Result<Result<u64, u64>, StoreError> {
        let _ = (id, grants, expected_rev, at_ms);
        Err(unsupported())
    }
    fn remove_plugin(&self, id: &str, expected_rev: u64) -> Result<Result<(), u64>, StoreError> {
        let _ = (id, expected_rev);
        Err(unsupported())
    }
    fn remove_rules_with_prefix(&self, prefix: &str) -> Result<usize, StoreError> {
        let _ = prefix;
        Err(unsupported())
    }
    fn mcp_servers_with_origin(&self, origin: &str) -> Result<Vec<McpServerRecord>, StoreError> {
        let _ = origin;
        Err(unsupported())
    }
    fn plugin_signers(&self) -> Result<Vec<PluginSignerRecord>, StoreError> {
        Err(unsupported())
    }
    fn put_plugin_signer(&self, signer: &PluginSignerRecord) -> Result<(), StoreError> {
        let _ = signer;
        Err(unsupported())
    }
    fn remove_plugin_signer(&self, key: &str) -> Result<bool, StoreError> {
        let _ = key;
        Err(unsupported())
    }
    fn artifact_rev(
        &self,
        project: ProjectId,
        canvas: &str,
        board: &str,
    ) -> Result<Option<BoardRev>, StoreError> {
        let _ = (project, canvas, board);
        Err(unsupported())
    }
    fn set_artifact_rev(
        &self,
        project: ProjectId,
        canvas: &str,
        board: &str,
        expected: Option<u64>,
        next: &BoardRev,
    ) -> Result<Result<(), u64>, StoreError> {
        let _ = (project, canvas, board, expected, next);
        Err(unsupported())
    }
    fn put_artifact_edit(&self, edit: &ArtifactEditRecord) -> Result<u64, StoreError> {
        let _ = edit;
        Err(unsupported())
    }
    fn artifact_edits(
        &self,
        project: ProjectId,
        canvas: &str,
        board: Option<&str>,
        before: Option<u64>,
        limit: usize,
    ) -> Result<Vec<ArtifactEditRecord>, StoreError> {
        let _ = (project, canvas, board, before, limit);
        Err(unsupported())
    }
    fn artifact_edit(&self, id: u64) -> Result<Option<ArtifactEditRecord>, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn forget_artifact(
        &self,
        project: ProjectId,
        canvas: &str,
        board: Option<&str>,
    ) -> Result<(), StoreError> {
        let _ = (project, canvas, board);
        Err(unsupported())
    }
    fn put_investigation(
        &self,
        investigation: &InvestigationRecord,
    ) -> Result<InvestigationId, StoreError> {
        let _ = investigation;
        Err(unsupported())
    }
    fn investigations(&self, project: ProjectId) -> Result<Vec<InvestigationRecord>, StoreError> {
        let _ = project;
        Err(unsupported())
    }
    fn investigation(
        &self,
        id: InvestigationId,
    ) -> Result<Option<InvestigationRecord>, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn delete_investigation(&self, id: InvestigationId) -> Result<bool, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn put_run(&self, run: &RunRecord) -> Result<RunId, StoreError> {
        let _ = run;
        Err(unsupported())
    }
    fn finish_run(
        &self,
        id: RunId,
        state: RunState,
        error: Option<&str>,
        at_ms: UnixMs,
    ) -> Result<bool, StoreError> {
        let _ = (id, state, error, at_ms);
        Err(unsupported())
    }
    fn runs(&self, investigation: InvestigationId) -> Result<Vec<RunRecord>, StoreError> {
        let _ = investigation;
        Err(unsupported())
    }
    fn fail_running_runs(&self, reason: &str, at_ms: UnixMs) -> Result<u32, StoreError> {
        let _ = (reason, at_ms);
        Err(unsupported())
    }
    fn put_item(&self, item: &ItemRecord) -> Result<i64, StoreError> {
        let _ = item;
        Err(unsupported())
    }
    fn items(&self, investigation: InvestigationId) -> Result<Vec<ItemRecord>, StoreError> {
        let _ = investigation;
        Err(unsupported())
    }
    fn item(&self, id: i64) -> Result<Option<ItemRecord>, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn put_note(&self, note: &NoteRecord) -> Result<i64, StoreError> {
        let _ = note;
        Err(unsupported())
    }
    fn notes(&self, investigation: InvestigationId) -> Result<Vec<NoteRecord>, StoreError> {
        let _ = investigation;
        Err(unsupported())
    }
    fn put_finding(&self, finding: &FindingRecord) -> Result<FindingId, StoreError> {
        let _ = finding;
        Err(unsupported())
    }
    fn findings(
        &self,
        project: ProjectId,
        investigation: Option<InvestigationId>,
        status: Option<FindingStatus>,
    ) -> Result<Vec<FindingRecord>, StoreError> {
        let _ = (project, investigation, status);
        Err(unsupported())
    }
    fn finding(&self, id: FindingId) -> Result<Option<FindingRecord>, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn move_finding(
        &self,
        id: FindingId,
        expected_from: FindingStatus,
        to: FindingStatus,
        reason: Option<&str>,
        by: EvidenceBy,
        at_ms: UnixMs,
    ) -> Result<Result<(), FindingStatus>, StoreError> {
        let _ = (id, expected_from, to, reason, by, at_ms);
        Err(unsupported())
    }
    fn moves(&self, finding: FindingId) -> Result<Vec<MoveRecord>, StoreError> {
        let _ = finding;
        Err(unsupported())
    }
    fn put_site(&self, site: &SiteRecord) -> Result<SiteId, StoreError> {
        let _ = site;
        Err(unsupported())
    }
    fn sites(&self) -> Result<Vec<SiteRecord>, StoreError> {
        Err(unsupported())
    }
    fn site(&self, id: SiteId) -> Result<Option<SiteRecord>, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn site_by_origin(&self, origin: &str) -> Result<Option<SiteRecord>, StoreError> {
        let _ = origin;
        Err(unsupported())
    }
    fn link_site(&self, id: SiteId, project: Option<ProjectId>) -> Result<bool, StoreError> {
        let _ = (id, project);
        Err(unsupported())
    }
    fn delete_site(&self, id: SiteId) -> Result<u32, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn put_audit(&self, audit: &AuditRecord) -> Result<AuditId, StoreError> {
        let _ = audit;
        Err(unsupported())
    }
    fn finish_audit(&self, id: AuditId, finish: &AuditFinish) -> Result<bool, StoreError> {
        let _ = (id, finish);
        Err(unsupported())
    }
    fn audits(&self, site: SiteId, limit: u32) -> Result<Vec<AuditRecord>, StoreError> {
        let _ = (site, limit);
        Err(unsupported())
    }
    fn audit(&self, id: AuditId) -> Result<Option<AuditRecord>, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn latest_finished_audit(&self, site: SiteId) -> Result<Option<AuditRecord>, StoreError> {
        let _ = site;
        Err(unsupported())
    }
    fn running_audit(&self, site: SiteId) -> Result<Option<AuditRecord>, StoreError> {
        let _ = site;
        Err(unsupported())
    }
    fn fail_running_audits(&self, reason: &str, at_ms: UnixMs) -> Result<u32, StoreError> {
        let _ = (reason, at_ms);
        Err(unsupported())
    }
    fn put_pages(&self, audit: AuditId, pages: &[PageRecord]) -> Result<(), StoreError> {
        let _ = (audit, pages);
        Err(unsupported())
    }
    fn pages(&self, audit: AuditId, after: u32, limit: u32) -> Result<Vec<PageRecord>, StoreError> {
        let _ = (audit, after, limit);
        Err(unsupported())
    }
    fn count_pages(&self, audit: AuditId) -> Result<u32, StoreError> {
        let _ = audit;
        Err(unsupported())
    }
    fn put_findings(
        &self,
        audit: AuditId,
        site: SiteId,
        findings: &[SeoFindingRecord],
    ) -> Result<(), StoreError> {
        let _ = (audit, site, findings);
        Err(unsupported())
    }
    fn seo_findings(
        &self,
        query: &SeoFindingQuery<'_>,
    ) -> Result<Vec<SeoFindingRecord>, StoreError> {
        let _ = query;
        Err(unsupported())
    }
    fn seo_finding(&self, id: SeoFindingId) -> Result<Option<SeoFindingRecord>, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn finding_counts(&self, audit: AuditId) -> Result<Vec<(String, Severity, u32)>, StoreError> {
        let _ = audit;
        Err(unsupported())
    }
    fn prune_audits(&self, site: SiteId, keep: u32) -> Result<u32, StoreError> {
        let _ = (site, keep);
        Err(unsupported())
    }
    fn put_keyword(&self, keyword: &KeywordRecord) -> Result<bool, StoreError> {
        let _ = keyword;
        Err(unsupported())
    }
    fn keywords(&self, site: SiteId) -> Result<Vec<KeywordRecord>, StoreError> {
        let _ = site;
        Err(unsupported())
    }
    fn delete_keyword(
        &self,
        site: SiteId,
        keyword: &str,
    ) -> Result<Option<KeywordRecord>, StoreError> {
        let _ = (site, keyword);
        Err(unsupported())
    }
    fn put_report(&self, report: &ReportRecord) -> Result<ReportId, StoreError> {
        let _ = report;
        Err(unsupported())
    }
    fn reports(&self, site: SiteId) -> Result<Vec<ReportRecord>, StoreError> {
        let _ = site;
        Err(unsupported())
    }
    fn report(&self, id: ReportId) -> Result<Option<ReportRecord>, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn prune_reports(&self, site: SiteId, keep: u32) -> Result<u32, StoreError> {
        let _ = (site, keep);
        Err(unsupported())
    }
    fn put_deep(&self, deep: &DeepRecord) -> Result<DeepId, StoreError> {
        let _ = deep;
        Err(unsupported())
    }
    fn update_deep(&self, deep: &DeepRecord) -> Result<(), StoreError> {
        let _ = deep;
        Err(unsupported())
    }
    fn deeps(&self, site: SiteId) -> Result<Vec<DeepRecord>, StoreError> {
        let _ = site;
        Err(unsupported())
    }
    fn deep(&self, id: DeepId) -> Result<Option<DeepRecord>, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn put_deep_part(&self, deep: DeepId, part: &DeepPartRecord) -> Result<(), StoreError> {
        let _ = (deep, part);
        Err(unsupported())
    }
    fn deep_parts(&self, deep: DeepId) -> Result<Vec<DeepPartRecord>, StoreError> {
        let _ = deep;
        Err(unsupported())
    }
    fn take_deep_hand_in(
        &self,
        deep: DeepId,
        part: &DeepPartRecord,
        findings: &[DeepFindingRow],
    ) -> Result<(), StoreError> {
        let _ = (deep, part, findings);
        Err(unsupported())
    }
    fn deep_findings(&self, deep: DeepId) -> Result<Vec<DeepFindingRow>, StoreError> {
        let _ = deep;
        Err(unsupported())
    }
    fn prune_deeps(&self, site: SiteId, keep: u32) -> Result<u32, StoreError> {
        let _ = (site, keep);
        Err(unsupported())
    }
    fn stop_running_deeps(&self, reason: &str, at_ms: UnixMs) -> Result<u32, StoreError> {
        let _ = (reason, at_ms);
        Err(unsupported())
    }
    fn upsert_workflow(&self, workflow: &WorkflowUpsert) -> Result<WorkflowRecord, StoreError> {
        let _ = workflow;
        Err(unsupported())
    }
    fn workflows(&self, project: ProjectId) -> Result<Vec<WorkflowRecord>, StoreError> {
        let _ = project;
        Err(unsupported())
    }
    fn workflow(
        &self,
        project: ProjectId,
        slug: &wf::WorkflowSlug,
    ) -> Result<Option<WorkflowRecord>, StoreError> {
        let _ = (project, slug);
        Err(unsupported())
    }
    fn enabled_workflows(&self) -> Result<Vec<WorkflowRecord>, StoreError> {
        Err(unsupported())
    }
    fn enable_workflow(
        &self,
        id: wf::WorkflowId,
        approved_hash: &str,
        hook_token_sha: Option<String>,
        at_ms: UnixMs,
    ) -> Result<bool, StoreError> {
        let _ = (id, approved_hash, hook_token_sha, at_ms);
        Err(unsupported())
    }
    fn disable_workflow(&self, id: wf::WorkflowId) -> Result<bool, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn delete_workflow(&self, id: wf::WorkflowId) -> Result<u32, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn put_workflow_run(&self, run: &NewRun) -> Result<WorkflowRunRecord, StoreError> {
        let _ = run;
        Err(unsupported())
    }
    fn run(
        &self,
        workflow: wf::WorkflowId,
        n: wf::RunNo,
    ) -> Result<Option<WorkflowRunRecord>, StoreError> {
        let _ = (workflow, n);
        Err(unsupported())
    }
    fn workflow_runs(
        &self,
        workflow: wf::WorkflowId,
        before: Option<wf::RunNo>,
        limit: u32,
    ) -> Result<Vec<WorkflowRunRecord>, StoreError> {
        let _ = (workflow, before, limit);
        Err(unsupported())
    }
    fn active_run(
        &self,
        workflow: wf::WorkflowId,
    ) -> Result<Option<WorkflowRunRecord>, StoreError> {
        let _ = workflow;
        Err(unsupported())
    }
    fn update_run(&self, id: RunRowId, update: &RunUpdate) -> Result<bool, StoreError> {
        let _ = (id, update);
        Err(unsupported())
    }
    fn put_steps(&self, run: RunRowId, steps: &[NewStep]) -> Result<Vec<StepRowId>, StoreError> {
        let _ = (run, steps);
        Err(unsupported())
    }
    fn update_step(&self, id: StepRowId, update: &StepUpdate) -> Result<bool, StoreError> {
        let _ = (id, update);
        Err(unsupported())
    }
    fn set_step_log(&self, id: StepRowId, log: &str) -> Result<bool, StoreError> {
        let _ = (id, log);
        Err(unsupported())
    }
    fn steps(&self, run: RunRowId) -> Result<Vec<WorkflowStepRecord>, StoreError> {
        let _ = run;
        Err(unsupported())
    }
    fn fail_unfinished_runs(&self, reason: &str, at_ms: UnixMs) -> Result<u32, StoreError> {
        let _ = (reason, at_ms);
        Err(unsupported())
    }
    fn prune_runs(&self, workflow: wf::WorkflowId, keep: u32) -> Result<u32, StoreError> {
        let _ = (workflow, keep);
        Err(unsupported())
    }
    fn remote_config(&self) -> Result<RemoteConfig, StoreError> {
        Err(unsupported())
    }
    fn set_remote_config(&self, config: &RemoteConfig) -> Result<(), StoreError> {
        let _ = config;
        Err(unsupported())
    }
    fn add_device(&self, device: &NewDevice) -> Result<DeviceRecord, StoreError> {
        let _ = device;
        Err(unsupported())
    }
    fn device(&self, id: DeviceId) -> Result<Option<DeviceRecord>, StoreError> {
        let _ = id;
        Err(unsupported())
    }
    fn devices(&self) -> Result<Vec<DeviceRecord>, StoreError> {
        Err(unsupported())
    }
    fn touch_device(&self, id: DeviceId, now_ms: UnixMs) -> Result<bool, StoreError> {
        let _ = (id, now_ms);
        Err(unsupported())
    }
    fn revoke_device(&self, id: DeviceId, now_ms: UnixMs) -> Result<bool, StoreError> {
        let _ = (id, now_ms);
        Err(unsupported())
    }
    fn prune_devices(&self, now_ms: UnixMs) -> Result<u32, StoreError> {
        let _ = now_ms;
        Err(unsupported())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowUpsert {
    pub project: ProjectId,
    pub slug: wf::WorkflowSlug,
    pub name: String,
    pub hash: String,
    pub class: Class,
    pub touches: wf::Touches,
    pub triggers: Vec<wf::TriggerKind>,
    pub valid: bool,
    pub by: wf::WfBy,
    pub saved_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowRecord {
    pub id: wf::WorkflowId,
    pub project: ProjectId,
    pub slug: wf::WorkflowSlug,
    pub name: String,
    pub hash: String,
    pub class: Class,
    pub touches: wf::Touches,
    pub triggers: Vec<wf::TriggerKind>,
    pub valid: bool,
    pub enabled: bool,
    pub approved_hash: Option<String>,
    pub approved_ms: Option<UnixMs>,
    pub hook_token_sha: Option<String>,
    pub by: wf::WfBy,
    pub saved_ms: UnixMs,
}

impl WorkflowRecord {
    pub fn state(&self) -> wf::WfState {
        wf::WfState::of(
            self.valid,
            self.enabled,
            &self.hash,
            self.approved_hash.as_deref(),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RunRowId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StepRowId(pub i64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRun {
    pub workflow: wf::WorkflowId,
    pub trigger: wf::TriggerKind,
    pub note: String,
    pub by: wf::WfBy,
    pub state: wf::RunState,
    pub hash: String,
    pub inputs: BTreeMap<String, String>,
    pub started_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowRunRecord {
    pub id: RunRowId,
    pub workflow: wf::WorkflowId,
    pub n: wf::RunNo,
    pub trigger: wf::TriggerKind,
    pub note: String,
    pub by: wf::WfBy,
    pub state: wf::RunState,
    pub hash: String,
    pub inputs: BTreeMap<String, String>,
    pub session: Option<SessionId>,
    pub failed_step: Option<wf::StepId>,
    pub error: Option<String>,
    pub started_ms: UnixMs,
    pub finished_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunUpdate {
    pub state: Option<wf::RunState>,
    pub session: Option<SessionId>,
    pub failed_step: Option<wf::StepId>,
    pub error: Option<String>,
    pub finished_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewStep {
    pub idx: u32,
    pub phase: wf::Phase,
    pub step: wf::StepId,
    pub kind: wf::StepKind,
    pub state: wf::StepState,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepUpdate {
    pub state: Option<wf::StepState>,
    pub note: Option<String>,
    pub decided_by: Option<wf::WfBy>,
    pub started_ms: Option<UnixMs>,
    pub finished_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowStepRecord {
    pub id: StepRowId,
    pub run: RunRowId,
    pub idx: u32,
    pub phase: wf::Phase,
    pub step: wf::StepId,
    pub kind: wf::StepKind,
    pub state: wf::StepState,
    pub note: String,
    pub log: String,
    pub decided_by: Option<wf::WfBy>,
    pub started_ms: Option<UnixMs>,
    pub finished_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteRecord {
    pub id: SiteId,
    pub origin: String,
    pub name: String,
    pub project: Option<ProjectId>,
    pub by: SeoBy,
    pub added_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecord {
    pub id: AuditId,
    pub site: SiteId,
    pub state: AuditState,
    pub by: SeoBy,
    pub pages: u32,
    pub errors: u32,
    pub warnings: u32,
    pub notices: u32,
    pub robots: String,
    pub sitemap: String,
    pub error: Option<String>,
    pub started_ms: UnixMs,
    pub finished_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditFinish {
    pub state: AuditState,
    pub pages: u32,
    pub errors: u32,
    pub warnings: u32,
    pub notices: u32,
    pub robots: String,
    pub sitemap: String,
    pub error: Option<String>,
    pub at_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRecord {
    pub url: String,
    pub status: u16,
    pub title: Option<String>,
    pub description_chars: Option<u32>,
    pub h1: u8,
    pub canonical: Option<String>,
    pub noindex: bool,
    pub depth: u8,
    pub ms: u32,
    pub bytes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepRecord {
    pub id: DeepId,
    pub site: SiteId,
    pub state: DeepState,
    pub by: SeoBy,
    pub engine: EngineKind,
    pub model: Option<String>,
    pub project: ProjectId,
    pub pages: u32,
    pub tokens: Option<u64>,
    pub error: Option<String>,
    pub started_ms: UnixMs,
    pub finished_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepPartRecord {
    pub part: DeepPart,
    pub state: PartState,
    pub score: Option<u8>,
    pub reason: Option<String>,
    pub summary: String,
    pub session: Option<SessionId>,
    pub pages_checked: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeoFindingRecord {
    pub id: SeoFindingId,
    pub audit: AuditId,
    pub site: SiteId,
    pub rule: String,
    pub severity: Severity,
    pub url: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeoFindingQuery<'a> {
    pub sites: &'a [SiteId],
    pub latest_only: bool,
    pub audit: Option<AuditId>,
    pub severity: Option<Severity>,
    pub rule: Option<&'a str>,
    pub after: u32,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeywordRecord {
    pub site: SiteId,
    pub keyword: String,
    pub page: Option<String>,
    pub by: SeoBy,
    pub added_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportRecord {
    pub id: ReportId,
    pub site: SiteId,
    pub audit: AuditId,
    pub text: String,
    pub by: SeoBy,
    pub built_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvestigationRecord {
    pub id: InvestigationId,
    pub project: ProjectId,
    pub name: String,
    pub target: String,
    pub kind: TargetKind,
    pub kind_why: String,
    pub outside: bool,
    pub by: EvidenceBy,
    pub created_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRecord {
    pub id: RunId,
    pub investigation: InvestigationId,
    pub kind: RunKind,
    pub tool: Option<String>,
    pub session: Option<SessionId>,
    pub state: RunState,
    pub error: Option<String>,
    pub started_ms: UnixMs,
    pub finished_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRecord {
    pub id: i64,
    pub investigation: InvestigationId,
    pub run: RunId,
    pub kind: RunKind,
    pub summary: String,
    pub bytes: u64,
    pub at_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteRecord {
    pub id: i64,
    pub investigation: InvestigationId,
    pub text: String,
    pub by: EvidenceBy,
    pub at_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingRecord {
    pub id: FindingId,
    pub investigation: InvestigationId,
    pub kind: FindingKind,
    pub title: String,
    pub what: String,
    pub status: FindingStatus,
    pub cites: Vec<ItemRef>,
    pub by: EvidenceBy,
    pub created_ms: UnixMs,
    pub changed_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveRecord {
    pub id: i64,
    pub finding: FindingId,
    pub from: FindingStatus,
    pub to: FindingStatus,
    pub reason: Option<String>,
    pub by: EvidenceBy,
    pub at_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardRev {
    pub rev: u64,
    pub sha256: String,
    pub changed_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactEditRecord {
    pub id: u64,
    pub project: ProjectId,
    pub canvas: String,
    pub board: String,
    pub rev: u64,
    pub by: String,
    pub what: String,
    pub tokens: u32,
    pub undo: bool,
    pub at_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRecord {
    pub id: String,
    pub version: String,
    pub folder: String,
    pub manifest_json: String,
    pub manifest_sha256: String,
    pub source: String,
    pub signer: Option<String>,
    pub enabled: bool,
    pub previous_json: Option<String>,
    pub installed_ms: UnixMs,
    pub updated_ms: UnixMs,
    pub rev: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GrantState {
    Granted,
    Off,
}

impl GrantState {
    pub fn as_str(self) -> &'static str {
        match self {
            GrantState::Granted => "granted",
            GrantState::Off => "off",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "granted" => Some(GrantState::Granted),
            "off" => Some(GrantState::Off),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSignerRecord {
    pub key: String,
    pub name: String,
    pub added_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannerCardRecord {
    pub session: SessionId,
    pub project: ProjectId,
    pub rank: i64,
    pub queued_brief: Option<String>,
    pub created_by: String,
    pub claimed_ms: Option<UnixMs>,
    pub done_ms: Option<UnixMs>,
    pub done_by: Option<String>,
    pub removed_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyRunRecord {
    pub id: i64,
    pub session: Option<SessionId>,
    pub project: ProjectId,
    pub started_ms: UnixMs,
    pub finished_ms: Option<UnixMs>,
    pub passed: Option<u32>,
    pub failed: Option<u32>,
    pub total: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerRecord {
    pub name: String,
    pub doc_json: String,
    pub origin: String,
    pub enabled: bool,
    pub reason: Option<String>,
    pub test_json: Option<String>,
    pub created_ms: UnixMs,
    pub updated_ms: UnixMs,
    pub rev: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRuleRecord {
    pub id: i64,
    pub action: String,
    pub project: ProjectId,
    pub session: Option<SessionId>,
    pub role: Option<String>,
    pub expires_ms: Option<UnixMs>,
    pub created_ms: UnixMs,
    pub created_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HydraPairRecord {
    pub id: String,
    pub doc_json: String,
    pub rev: u64,
    pub updated_ms: UnixMs,
}

pub type LedgerRow = (u64, String, UnixMs);
pub type SessionLinkRow = (SessionId, SessionId, String, UnixMs);
pub type SeedRow = (String, bool, Option<String>);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredActivity {
    pub project: ProjectId,
    pub running: u32,
    pub plan_waiting: u32,
    pub last_end: Option<(UnixMs, ActivityEnd)>,
}

impl StoredActivity {
    pub fn is_blank(&self) -> bool {
        self.running == 0 && self.plan_waiting == 0 && self.last_end.is_none()
    }
}

/// The portable form of [`Store::project_activity`], built from the other trait methods.
pub fn derive_project_activity<S: Store + ?Sized>(
    store: &S,
) -> Result<Vec<StoredActivity>, StoreError> {
    let open: std::collections::HashSet<SessionId> = store
        .open_turns()?
        .into_iter()
        .map(|turn| turn.session)
        .collect();
    let mut out = Vec::new();
    for project in store.projects()? {
        let mut sessions: Vec<SessionId> = Vec::new();
        let mut plan_waiting = 0;
        for row in store.session_rows(project.id)? {
            sessions.push(row.session.id);
            if row.status == forge_core::agent::SessionStatus::PlanWaiting {
                plan_waiting += 1;
            }
        }
        for session in store.sessions(project.id)? {
            if !sessions.contains(&session.id) {
                sessions.push(session.id);
            }
        }
        for lead in sessions.clone() {
            for head in store.heads(lead)? {
                sessions.push(head.session);
            }
        }
        let mut running = 0;
        let mut last_end: Option<(UnixMs, ActivityEnd)> = None;
        for session in sessions {
            if open.contains(&session) {
                running += 1;
            }
            for turn in store.turns(session)? {
                let (Some(at), Some(end)) = (turn.ended_ms, turn.outcome) else {
                    continue;
                };
                if last_end.is_none_or(|(best, _)| at >= best) {
                    last_end = Some((at, activity_end(&end)));
                }
            }
        }
        let row = StoredActivity {
            project: project.id,
            running,
            plan_waiting,
            last_end,
        };
        if !row.is_blank() {
            out.push(row);
        }
    }
    Ok(out)
}

pub fn activity_end(end: &forge_core::engine::TurnEnd) -> ActivityEnd {
    use forge_core::engine::TurnEnd;
    match end {
        TurnEnd::Completed { .. } => ActivityEnd::Completed,
        TurnEnd::Interrupted => ActivityEnd::Interrupted,
        TurnEnd::TimedOut { .. } | TurnEnd::Failed { .. } => ActivityEnd::Failed,
    }
}

pub type SettingRow = (i64, String, String, u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedSession {
    pub session: SessionId,
    pub project: ProjectId,
    pub title: String,
    pub running: bool,
    pub last_end: Option<(TurnId, TurnEnd, UnixMs)>,
}

fn unsupported() -> StoreError {
    StoreError::InvalidData("not supported by this store".to_owned())
}
