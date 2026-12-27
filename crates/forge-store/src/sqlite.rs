use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use forge_core::acp::AgentId;
use forge_core::agent::{
    AgentMode, EffortLevel, ModelId, SessionPatch, SessionRow, SessionSettings, SessionStatus,
    StartTurn, TurnCompletion, TurnId, TurnRow,
};
use forge_core::brain::{BrainScope, Change, Lesson, LessonId, Outcome};
use forge_core::engine::{EngineKind, ResumeToken, TurnEnd};
use forge_core::hydra::{
    EngineSpec, HeadId, HeadPatch, HeadRecord, HeadSlug, NewHead, NewNotice, Notice, NoticeId,
    RoleId,
};
use forge_core::ipc_evidence::{
    EvidenceBy, FindingId, FindingStatus, InvestigationId, RunId, RunState, cites_from_text,
    cites_to_text,
};
use forge_core::ipc_remote::{DeviceId, DeviceRecord, MAX_DEVICES, NewDevice, RemoteConfig};
use forge_core::ipc_seo::{
    AuditId, DeepFindingId, DeepFindingRow, DeepId, ReportId, SeoFindingId, Severity, SiteId,
};
use forge_core::{
    Event, EventSeq, NewEvent, Project, ProjectId, Session, SessionId, Topic, UnixMs, now_ms,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::brain;
use crate::migrate::{MIGRATIONS, current_version, latest_version, migrate};
use crate::{
    ApprovalRuleRecord, ArtifactEditRecord, AuditFinish, AuditRecord, BoardRev, FindingRecord,
    GrantState, HydraPairRecord, InvestigationRecord, ItemRecord, KeywordRecord, LedgerRow,
    McpServerRecord, MoveRecord, NoteRecord, PageRecord, PlannerCardRecord, PluginRecord,
    PluginSignerRecord, ReportRecord, RunRecord, SeedRow, SeoFindingQuery, SeoFindingRecord,
    SessionLinkRow, SettingRow, SiteRecord, StartedSession, Store, StoreError, StoredActivity,
    VerifyRunRecord, activity_end,
};
use crate::{
    NewRun, NewStep, RunRowId, RunUpdate, StepRowId, StepUpdate, WorkflowRecord, WorkflowRunRecord,
    WorkflowStepRecord, WorkflowUpsert,
};
use forge_core::ipc_workflow as wf;

use crate::{DeepPartRecord, DeepRecord};

const VERIFY_RUNS_KEPT: i64 = 50;

/// What `forge doctor` learns about a database without changing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreHealth {
    pub exists: bool,
    /// Schema version in the file (0 when it does not exist).
    pub schema_version: u32,
    pub supported: u32,
    pub journal_mode: String,
    pub quick_check_ok: bool,
}

#[derive(Debug)]
pub struct SqliteStore {
    conn: Mutex<Connection>,
}

fn configure(conn: &Connection) -> Result<(), StoreError> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))?;
    // journal_mode returns a row, so read it back instead of executing.
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))?;
    Ok(())
}

impl SqliteStore {
    /// Open (creating if needed) the database at `path`, set pragmas and migrate.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let mut conn = Connection::open(path)?;
        // temp_store=MEMORY is set first.
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        // Refuse a newer database before touching its journal mode.
        let found = current_version(&conn)?;
        let supported = latest_version(MIGRATIONS);
        if found > supported {
            return Err(StoreError::TooNew { found, supported });
        }
        configure(&conn)?;
        migrate(&mut conn, MIGRATIONS)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        configure(&conn)?;
        migrate(&mut conn, MIGRATIONS)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Read-only health check. Never creates the file and never migrates.
    pub fn inspect(path: &Path) -> Result<StoreHealth, StoreError> {
        let supported = latest_version(MIGRATIONS);
        if !path.is_file() {
            return Ok(StoreHealth {
                exists: false,
                schema_version: 0,
                supported,
                journal_mode: String::new(),
                quick_check_ok: false,
            });
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        let schema_version = current_version(&conn)?;
        let journal_mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
        let check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        Ok(StoreHealth {
            exists: true,
            schema_version,
            supported,
            journal_mode,
            quick_check_ok: check == "ok",
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, StoreError> {
        self.conn.lock().map_err(|_| StoreError::Poisoned)
    }
}

fn path_text(p: &Path) -> Result<&str, StoreError> {
    p.to_str()
        .ok_or_else(|| StoreError::NonUtf8Path(p.to_path_buf()))
}

type EventRow = (i64, i64, String, String, String);

fn read_event(r: &rusqlite::Row<'_>) -> rusqlite::Result<EventRow> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
}

type TurnSqlRow = (
    i64,
    i64,
    i64,
    String,
    String,
    Option<String>,
    Option<String>,
    i64,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<String>,
);

fn invalid_data(field: &str) -> StoreError {
    StoreError::InvalidData(field.to_owned())
}

fn to_i64(value: u64, field: &str) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| invalid_data(field))
}

fn to_u64(value: i64, field: &str) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| invalid_data(field))
}

fn parse_json<T: serde::de::DeserializeOwned>(text: &str, field: &str) -> Result<T, StoreError> {
    serde_json::from_str(text).map_err(|_| invalid_data(field))
}

fn enum_text<T: serde::Serialize>(value: &T, field: &str) -> Result<String, StoreError> {
    match serde_json::to_value(value).map_err(|_| invalid_data(field))? {
        serde_json::Value::String(text) => Ok(text),
        _ => Err(invalid_data(field)),
    }
}

fn parse_enum_text<T: serde::de::DeserializeOwned>(
    text: &str,
    field: &str,
) -> Result<T, StoreError> {
    serde_json::from_value(serde_json::Value::String(text.to_owned()))
        .map_err(|_| invalid_data(field))
}

fn parse_model(text: Option<String>) -> Result<Option<ModelId>, StoreError> {
    text.map(|value| ModelId::try_from(value).map_err(|_| invalid_data("turns.model")))
        .transpose()
}

fn parse_effort(text: Option<String>) -> Result<Option<EffortLevel>, StoreError> {
    text.map(|value| EffortLevel::try_from(value).map_err(|_| invalid_data("turns.effort")))
        .transpose()
}

fn parse_agent(text: Option<String>, field: &str) -> Result<Option<AgentId>, StoreError> {
    text.map(|value| AgentId::try_from(value).map_err(|_| invalid_data(field)))
        .transpose()
}

fn optional_u64(value: Option<i64>, field: &str) -> Result<Option<u64>, StoreError> {
    value
        .map(|v| u64::try_from(v).map_err(|_| invalid_data(field)))
        .transpose()
}

fn sqlite_u64(value: Option<u64>, field: &str) -> Result<Option<i64>, StoreError> {
    value
        .map(|v| i64::try_from(v).map_err(|_| invalid_data(field)))
        .transpose()
}

fn turn_from_sql(row: TurnSqlRow) -> Result<TurnRow, StoreError> {
    let (
        id,
        session,
        n,
        mode,
        engine,
        model,
        effort,
        started_ms,
        ended_ms,
        outcome,
        resume_token,
        input_tokens,
        output_tokens,
        cost_usd_micros,
        checkpoint_ref,
        agent,
    ) = row;
    Ok(TurnRow {
        id: TurnId(id),
        session: SessionId(session),
        n: u32::try_from(n).map_err(|_| invalid_data("turns.n"))?,
        mode: parse_enum_text(&mode, "turns.mode")?,
        engine: parse_enum_text(&engine, "turns.engine")?,
        model: parse_model(model)?,
        effort: parse_effort(effort)?,
        agent: parse_agent(agent, "turns.agent")?,
        started_ms,
        ended_ms,
        outcome: outcome
            .map(|text| parse_json::<TurnEnd>(&text, "turns.outcome"))
            .transpose()?,
        resume_token: resume_token.map(ResumeToken::new),
        input_tokens: optional_u64(input_tokens, "turns.input_tokens")?,
        output_tokens: optional_u64(output_tokens, "turns.output_tokens")?,
        cost_usd_micros: optional_u64(cost_usd_micros, "turns.cost_usd_micros")?,
        checkpoint_ref,
    })
}

fn read_turn_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TurnSqlRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
        r.get(9)?,
        r.get(10)?,
        r.get(11)?,
        r.get(12)?,
        r.get(13)?,
        r.get(14)?,
        r.get(15)?,
    ))
}

fn row_for(rows: &mut BTreeMap<i64, StoredActivity>, project: i64) -> &mut StoredActivity {
    rows.entry(project).or_insert(StoredActivity {
        project: ProjectId(project),
        running: 0,
        plan_waiting: 0,
        last_end: None,
    })
}

const RUNNING_SQL: &str = "SELECT s.project_id, COUNT(*) FROM sessions s \
     WHERE EXISTS (SELECT 1 FROM turns t WHERE t.session_id = s.id AND t.ended_ms IS NULL) \
     GROUP BY s.project_id";

const PLAN_WAITING_SQL: &str = "SELECT s.project_id, t.outcome FROM sessions s \
     JOIN turns t ON t.session_id = s.id \
      AND t.n = (SELECT MAX(n) FROM turns WHERE session_id = s.id) \
     WHERE t.mode = ?1 AND t.outcome IS NOT NULL \
       AND s.id NOT IN (SELECT session_id FROM heads) \
       AND NOT EXISTS (SELECT 1 FROM turns o WHERE o.session_id = s.id AND o.ended_ms IS NULL)";

const NEWEST_END_SQL: &str = "SELECT s.project_id, s.id, \
            (SELECT MAX(ended_ms) FROM turns WHERE session_id = s.id) AS newest \
     FROM sessions s WHERE newest IS NOT NULL";

const TURN_COLUMNS: &str = "id, session_id, n, mode, engine, model, effort, started_ms, \
     ended_ms, outcome, resume_token, input_tokens, output_tokens, cost_usd_micros, checkpoint_ref, \
     agent";

fn turn_row_by_id(conn: &Connection, turn: TurnId) -> Result<TurnRow, StoreError> {
    let sql = format!("SELECT {TURN_COLUMNS} FROM turns WHERE id = ?1");
    let row = conn
        .query_row(&sql, params![turn.0], read_turn_row)
        .optional()?
        .ok_or(StoreError::NotFound("turn"))?;
    turn_from_sql(row)
}

fn session_row_by_id(conn: &Connection, session: SessionId) -> Result<SessionRow, StoreError> {
    let row = conn
        .query_row(
            "SELECT id, project_id, title, created_at_ms, last_active_ms, settings_json \
             FROM sessions WHERE id = ?1",
            params![session.0],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )
        .optional()?
        .ok_or(StoreError::NotFound("session"))?;
    let (id, project, title, created_at_ms, last_active_ms, settings_json) = row;
    let running: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM turns WHERE session_id = ?1 AND ended_ms IS NULL)",
        params![id],
        |r| r.get(0),
    )?;
    let checkpoint: Option<i64> = conn.query_row(
        "SELECT MAX(n) FROM turns WHERE session_id = ?1 AND checkpoint_ref IS NOT NULL",
        params![id],
        |r| r.get(0),
    )?;
    let latest_turn: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT mode, outcome FROM turns WHERE session_id = ?1 ORDER BY n DESC LIMIT 1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let plan_waiting = latest_turn
        .map(|(mode, outcome)| {
            let mode = parse_enum_text::<AgentMode>(&mode, "turns.mode")?;
            let outcome = outcome
                .map(|text| parse_json::<TurnEnd>(&text, "turns.outcome"))
                .transpose()?;
            Ok::<bool, StoreError>(
                mode == AgentMode::Plan && matches!(outcome, Some(TurnEnd::Completed { .. })),
            )
        })
        .transpose()?
        .unwrap_or(false);
    let status = if running {
        SessionStatus::Running
    } else if plan_waiting {
        SessionStatus::PlanWaiting
    } else {
        SessionStatus::Idle
    };
    Ok(SessionRow {
        session: Session {
            id: SessionId(id),
            project: ProjectId(project),
            title,
            created_at_ms,
        },
        status,
        last_active_ms,
        checkpoint: checkpoint
            .map(|n| u32::try_from(n).map_err(|_| invalid_data("turns.n")))
            .transpose()?,
        settings: serde_json::from_str::<SessionSettings>(&settings_json)?,
    })
}

type HeadSqlRow = (
    i64,
    i64,
    i64,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    Option<i64>,
    Option<String>,
    Option<String>,
);

fn head_from_sql(row: HeadSqlRow) -> Result<HeadRecord, StoreError> {
    let (
        id,
        lead,
        session,
        slug,
        role,
        engine,
        model,
        effort,
        branch,
        base_oid,
        merged_tip,
        pending_message,
        created_ms,
        closed_ms,
        agent,
        task,
    ) = row;
    Ok(HeadRecord {
        id: HeadId(id),
        lead: SessionId(lead),
        session: SessionId(session),
        slug: HeadSlug::try_from(slug).map_err(|_| invalid_data("heads.slug"))?,
        role: RoleId::try_from(role).map_err(|_| invalid_data("heads.role"))?,
        spec: EngineSpec {
            engine: parse_enum_text(&engine, "heads.engine")?,
            model: parse_model(model)?,
            effort: parse_effort(effort)?,
            agent: parse_agent(agent, "heads.agent")?,
        },
        branch,
        base_oid,
        merged_tip,
        pending_message,
        created_ms,
        closed_ms,
        task,
    })
}

fn read_head_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<HeadSqlRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
        r.get(9)?,
        r.get(10)?,
        r.get(11)?,
        r.get(12)?,
        r.get(13)?,
        r.get(14)?,
        r.get(15)?,
    ))
}

const HEAD_COLUMNS: &str = "id, lead_session_id, session_id, slug, role, engine, model, effort, branch, base_oid, merged_tip, pending_message, created_ms, closed_ms, agent, task";

fn head_row_by_id(conn: &Connection, head: HeadId) -> Result<HeadRecord, StoreError> {
    let sql = format!("SELECT {HEAD_COLUMNS} FROM heads WHERE id = ?1");
    let row = conn
        .query_row(&sql, params![head.0], read_head_row)
        .optional()?
        .ok_or(StoreError::NotFound("head"))?;
    head_from_sql(row)
}

type NoticeSqlRow = (i64, i64, i64, String, String, i64, Option<i64>);

fn notice_from_sql(row: NoticeSqlRow) -> Result<Notice, StoreError> {
    let (id, lead, head, kind, text, created_ms, delivered_ms) = row;
    Ok(Notice {
        id: NoticeId(id),
        lead: SessionId(lead),
        head: HeadId(head),
        kind: parse_enum_text(&kind, "head_notices.kind")?,
        text,
        created_ms,
        delivered_ms,
    })
}

fn read_notice_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<NoticeSqlRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
    ))
}

const NOTICE_COLUMNS: &str = "id, lead_session_id, head_id, kind, text, created_ms, delivered_ms";

impl Store for SqliteStore {
    fn schema_version(&self) -> Result<u32, StoreError> {
        current_version(&*self.lock()?)
    }

    fn append_event(&self, event: &NewEvent, at_ms: UnixMs) -> Result<Event, StoreError> {
        let payload = serde_json::to_string(&event.payload)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO events (at_ms, topic, kind, payload) VALUES (?1, ?2, ?3, ?4)",
            params![at_ms, event.topic.as_str(), event.kind, payload],
        )?;
        let seq = u64::try_from(conn.last_insert_rowid()).unwrap_or(0);
        Ok(Event {
            seq: EventSeq(seq),
            at_ms,
            topic: event.topic.clone(),
            kind: event.kind.clone(),
            payload: event.payload.clone(),
        })
    }

    fn events_after(
        &self,
        after: Option<EventSeq>,
        topic: Option<&Topic>,
        limit: usize,
    ) -> Result<Vec<Event>, StoreError> {
        let after = i64::try_from(after.map_or(0, |s| s.0)).unwrap_or(i64::MAX);
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT seq, at_ms, topic, kind, payload FROM events \
             WHERE seq > ?1 AND (?2 IS NULL OR topic = ?2) ORDER BY seq LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![after, topic.map(Topic::as_str), limit], read_event)?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, at_ms, topic, kind, payload) = row?;
            out.push(Event {
                seq: EventSeq(u64::try_from(seq).unwrap_or(0)),
                at_ms,
                topic: Topic::new(topic),
                kind,
                payload: serde_json::from_str(&payload)?,
            });
        }
        Ok(out)
    }

    fn last_event_seq(&self) -> Result<Option<EventSeq>, StoreError> {
        let conn = self.lock()?;
        let max: Option<i64> = conn.query_row("SELECT MAX(seq) FROM events", [], |r| r.get(0))?;
        Ok(max.and_then(|m| u64::try_from(m).ok()).map(EventSeq))
    }

    fn upsert_project(&self, root: &Path, name: &str) -> Result<Project, StoreError> {
        let root_text = path_text(root)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT OR IGNORE INTO projects (root, name, created_at_ms) VALUES (?1, ?2, ?3)",
            params![root_text, name, now_ms()],
        )?;
        let (id, name, created): (i64, String, i64) = conn
            .query_row(
                "SELECT id, name, created_at_ms FROM projects WHERE root = ?1",
                params![root_text],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or(StoreError::NotFound("project"))?;
        Ok(Project {
            id: ProjectId(id),
            root: root.to_path_buf(),
            name,
            created_at_ms: created,
        })
    }

    fn projects(&self) -> Result<Vec<Project>, StoreError> {
        let conn = self.lock()?;
        let mut stmt =
            conn.prepare_cached("SELECT id, root, name, created_at_ms FROM projects ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok(Project {
                id: ProjectId(r.get(0)?),
                root: PathBuf::from(r.get::<_, String>(1)?),
                name: r.get(2)?,
                created_at_ms: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    fn move_project(&self, project: ProjectId, root: &Path) -> Result<(), StoreError> {
        let root = path_text(root)?;
        let moved = self.lock()?.execute(
            "UPDATE projects SET root = ?2 WHERE id = ?1",
            params![project.0, root],
        )?;
        match moved {
            0 => Err(StoreError::NotFound("project")),
            _ => Ok(()),
        }
    }

    fn create_session(&self, project: ProjectId, title: &str) -> Result<Session, StoreError> {
        let created = now_ms();
        let conn = self.lock()?;
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)",
            params![project.0],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(StoreError::NotFound("project"));
        }
        let settings = serde_json::to_string(&SessionSettings::default())?;
        conn.execute(
            "INSERT INTO sessions (project_id, title, created_at_ms, last_active_ms, settings_json) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![project.0, title, created, created, settings],
        )?;
        Ok(Session {
            id: SessionId(conn.last_insert_rowid()),
            project,
            title: title.to_owned(),
            created_at_ms: created,
        })
    }

    fn sessions(&self, project: ProjectId) -> Result<Vec<Session>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, title, created_at_ms FROM sessions WHERE project_id = ?1 \n             AND id NOT IN (SELECT session_id FROM heads) ORDER BY id",
        )?;
        let rows = stmt.query_map(params![project.0], |r| {
            Ok(Session {
                id: SessionId(r.get(0)?),
                project,
                title: r.get(1)?,
                created_at_ms: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    fn session_row(&self, session: SessionId) -> Result<SessionRow, StoreError> {
        let conn = self.lock()?;
        session_row_by_id(&conn, session)
    }

    fn session_rows(&self, project: ProjectId) -> Result<Vec<SessionRow>, StoreError> {
        let conn = self.lock()?;
        let mut stmt =
            conn.prepare_cached(
            "SELECT id FROM sessions WHERE project_id = ?1 \n             AND id NOT IN (SELECT session_id FROM heads) ORDER BY id",
        )?;
        let ids = stmt
            .query_map(params![project.0], |r| r.get::<_, i64>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        ids.into_iter()
            .map(|id| session_row_by_id(&conn, SessionId(id)))
            .collect()
    }

    fn project_activity(&self) -> Result<Vec<StoredActivity>, StoreError> {
        let plan = enum_text(&AgentMode::Plan, "turns.mode")?;
        let conn = self.lock()?;
        let mut rows: BTreeMap<i64, StoredActivity> = BTreeMap::new();
        {
            let mut stmt = conn.prepare_cached(RUNNING_SQL)?;
            let counted = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
            for found in counted {
                let (project, count) = found?;
                row_for(&mut rows, project).running = to_u32(count, "activity.running")?;
            }
        }
        {
            let mut stmt = conn.prepare_cached(PLAN_WAITING_SQL)?;
            let waiting = stmt.query_map(params![plan], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?;
            for found in waiting {
                let (project, outcome) = found?;
                if matches!(
                    parse_json::<TurnEnd>(&outcome, "turns.outcome")?,
                    TurnEnd::Completed { .. }
                ) {
                    row_for(&mut rows, project).plan_waiting += 1;
                }
            }
        }
        {
            let mut stmt = conn.prepare_cached(NEWEST_END_SQL)?;
            let ended = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?;
            let mut best: BTreeMap<i64, (i64, i64, i64)> = BTreeMap::new();
            for found in ended {
                let (project, session, at) = found?;
                if best.get(&project).is_none_or(|(_, _, newest)| at > *newest) {
                    best.insert(project, (project, session, at));
                }
            }
            let mut outcome_stmt = conn.prepare_cached(
                "SELECT outcome FROM turns WHERE session_id = ?1 AND ended_ms = ?2 \
                 ORDER BY id DESC LIMIT 1",
            )?;
            for (project, session, at) in best.into_values() {
                let outcome: Option<String> = outcome_stmt
                    .query_row(params![session, at], |r| r.get(0))
                    .optional()?
                    .flatten();
                if let Some(outcome) = outcome {
                    let end = parse_json::<TurnEnd>(&outcome, "turns.outcome")?;
                    row_for(&mut rows, project).last_end = Some((at, activity_end(&end)));
                }
            }
        }
        Ok(rows.into_values().filter(|row| !row.is_blank()).collect())
    }

    fn project_last_active(&self) -> Result<Vec<(ProjectId, UnixMs)>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT project_id, MAX(last_active_ms) FROM sessions \
             WHERE id NOT IN (SELECT session_id FROM heads) GROUP BY project_id ORDER BY project_id",
        )?;
        let rows = stmt.query_map([], |r| Ok((ProjectId(r.get(0)?), r.get::<_, i64>(1)?)))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    fn begin_turn(&self, start: &StartTurn, started_ms: UnixMs) -> Result<TurnRow, StoreError> {
        let mode_text = enum_text(&start.mode, "turns.mode")?;
        let engine_text = enum_text(&start.engine, "turns.engine")?;
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let session_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)",
            params![start.session.0],
            |r| r.get(0),
        )?;
        if !session_exists {
            return Err(StoreError::NotFound("session"));
        }
        let n_i64: i64 = tx.query_row(
            "SELECT COALESCE(MAX(n), 0) + 1 FROM turns WHERE session_id = ?1",
            params![start.session.0],
            |r| r.get(0),
        )?;
        let n = u32::try_from(n_i64).map_err(|_| invalid_data("turns.n"))?;
        tx.execute(
            "INSERT INTO turns (session_id, n, mode, engine, model, effort, started_ms, agent) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                start.session.0,
                n,
                mode_text,
                engine_text,
                start.model.as_ref().map(ModelId::as_str),
                start.effort.as_ref().map(EffortLevel::as_str),
                started_ms,
                start.agent().map(AgentId::as_str),
            ],
        )?;
        let id = TurnId(tx.last_insert_rowid());
        tx.execute(
            "UPDATE sessions SET last_active_ms = ?2 WHERE id = ?1",
            params![start.session.0, started_ms],
        )?;
        tx.commit()?;
        Ok(TurnRow {
            id,
            session: start.session,
            n,
            mode: start.mode,
            engine: start.engine,
            model: start.model.clone(),
            effort: start.effort.clone(),
            agent: start.agent().cloned(),
            started_ms,
            ended_ms: None,
            outcome: None,
            resume_token: None,
            input_tokens: None,
            output_tokens: None,
            cost_usd_micros: None,
            checkpoint_ref: None,
        })
    }

    fn end_turn(&self, turn: TurnId, completion: &TurnCompletion) -> Result<TurnRow, StoreError> {
        let outcome_text = serde_json::to_string(&completion.outcome)?;
        let input_tokens = sqlite_u64(completion.usage.input_tokens, "turns.input_tokens")?;
        let output_tokens = sqlite_u64(completion.usage.output_tokens, "turns.output_tokens")?;
        let cost_usd_micros =
            sqlite_u64(completion.usage.cost_usd_micros, "turns.cost_usd_micros")?;
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let updated = tx.execute(
            "UPDATE turns SET ended_ms = ?2, outcome = ?3, resume_token = ?4, \
             input_tokens = ?5, output_tokens = ?6, cost_usd_micros = ?7, checkpoint_ref = ?8 \
             WHERE id = ?1",
            params![
                turn.0,
                completion.ended_ms,
                outcome_text,
                completion.resume_token.as_ref().map(ResumeToken::as_str),
                input_tokens,
                output_tokens,
                cost_usd_micros,
                completion.checkpoint_ref,
            ],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound("turn"));
        }
        tx.execute(
            "UPDATE sessions SET last_active_ms = ?2 \
             WHERE id = (SELECT session_id FROM turns WHERE id = ?1)",
            params![turn.0, completion.ended_ms],
        )?;
        let row = turn_row_by_id(&tx, turn)?;
        tx.commit()?;
        Ok(row)
    }

    fn turns(&self, session: SessionId) -> Result<Vec<TurnRow>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("SELECT {TURN_COLUMNS} FROM turns WHERE session_id = ?1 ORDER BY n");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![session.0], read_turn_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(turn_from_sql(row?)?);
        }
        Ok(out)
    }

    fn open_turns(&self) -> Result<Vec<TurnRow>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("SELECT {TURN_COLUMNS} FROM turns WHERE ended_ms IS NULL ORDER BY id");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([], read_turn_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(turn_from_sql(row?)?);
        }
        Ok(out)
    }

    fn last_resume_token(
        &self,
        session: SessionId,
        engine: EngineKind,
        agent: Option<&AgentId>,
    ) -> Result<Option<ResumeToken>, StoreError> {
        let engine_text = enum_text(&engine, "turns.engine")?;
        let conn = self.lock()?;
        let token: Option<String> = conn
            .query_row(
                "SELECT resume_token FROM turns \
                 WHERE session_id = ?1 AND engine = ?2 AND agent IS ?3 \
                 AND n >= (SELECT context_epoch FROM sessions WHERE id = ?1) \
                 AND resume_token IS NOT NULL ORDER BY n DESC LIMIT 1",
                params![session.0, engine_text, agent.map(AgentId::as_str)],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(token.map(ResumeToken::new))
    }

    fn update_session(
        &self,
        session: SessionId,
        patch: &SessionPatch,
    ) -> Result<SessionRow, StoreError> {
        let conn = self.lock()?;
        let current = session_row_by_id(&conn, session)?;
        let title = patch.title.clone().unwrap_or(current.session.title);
        let settings = patch.settings.clone().unwrap_or(current.settings);
        let settings_json = serde_json::to_string(&settings)?;
        let updated = conn.execute(
            "UPDATE sessions SET title = ?2, settings_json = ?3 WHERE id = ?1",
            params![session.0, title, settings_json],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound("session"));
        }
        session_row_by_id(&conn, session)
    }

    fn delete_session(&self, session: SessionId) -> Result<(), StoreError> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction()?;
        let deleted = tx.execute("DELETE FROM sessions WHERE id = ?1", params![session.0])?;
        if deleted == 0 {
            return Err(StoreError::NotFound("session"));
        }
        tx.execute(
            "DELETE FROM kv WHERE key = ?1",
            params![format!("context.window.{}", session.0)],
        )?;
        tx.execute(
            "DELETE FROM kv WHERE key = ?1",
            params![forge_core::goal::goal_key(session)],
        )?;
        tx.execute(
            "DELETE FROM kv WHERE key = ?1",
            params![forge_core::question::question_key(session)],
        )?;
        for key in ["brain.context.", "brain.outside.", "brain.moment."] {
            tx.execute(
                "DELETE FROM kv WHERE key = ?1",
                params![format!("{key}{}", session.0)],
            )?;
        }
        for table in ["brain_given", "brain_reports"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE session_id = ?1"),
                params![session.0],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn create_head(&self, head: &NewHead) -> Result<HeadRecord, StoreError> {
        let engine_text = enum_text(&head.spec.engine, "heads.engine")?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO heads (lead_session_id, session_id, slug, role, engine, model, effort, branch, base_oid, created_ms, agent, task) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                head.lead.0,
                head.session.0,
                head.slug.as_str(),
                head.role.as_str(),
                engine_text,
                head.spec.model.as_ref().map(ModelId::as_str),
                head.spec.effort.as_ref().map(EffortLevel::as_str),
                head.branch,
                head.base_oid,
                head.created_ms,
                head.spec.agent.as_ref().map(AgentId::as_str),
                head.task,
            ],
        )?;
        head_row_by_id(&conn, HeadId(conn.last_insert_rowid()))
    }

    fn heads(&self, lead: SessionId) -> Result<Vec<HeadRecord>, StoreError> {
        let conn = self.lock()?;
        let sql =
            format!("SELECT {HEAD_COLUMNS} FROM heads WHERE lead_session_id = ?1 ORDER BY id");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![lead.0], read_head_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(head_from_sql(row?)?);
        }
        Ok(out)
    }

    fn head(&self, head: HeadId) -> Result<HeadRecord, StoreError> {
        let conn = self.lock()?;
        head_row_by_id(&conn, head)
    }

    fn update_head(&self, head: HeadId, patch: &HeadPatch) -> Result<HeadRecord, StoreError> {
        let conn = self.lock()?;
        let mut row = head_row_by_id(&conn, head)?;
        if let Some(branch) = &patch.branch {
            row.branch = Some(branch.clone());
        }
        if let Some(base_oid) = &patch.base_oid {
            row.base_oid = Some(base_oid.clone());
        }
        if let Some(merged_tip) = &patch.merged_tip {
            row.merged_tip = Some(merged_tip.clone());
        }
        if let Some(pending_message) = &patch.pending_message {
            row.pending_message = pending_message.clone();
        }
        if let Some(closed_ms) = patch.closed_ms {
            row.closed_ms = Some(closed_ms);
        }
        conn.execute(
            "UPDATE heads SET branch = ?2, base_oid = ?3, merged_tip = ?4, pending_message = ?5, closed_ms = ?6 WHERE id = ?1",
            params![
                head.0,
                row.branch,
                row.base_oid,
                row.merged_tip,
                row.pending_message,
                row.closed_ms,
            ],
        )?;
        head_row_by_id(&conn, head)
    }

    fn add_notice(&self, notice: &NewNotice) -> Result<Notice, StoreError> {
        let kind_text = enum_text(&notice.kind, "head_notices.kind")?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO head_notices (lead_session_id, head_id, kind, text, created_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                notice.lead.0,
                notice.head.0,
                kind_text,
                notice.text,
                notice.created_ms,
            ],
        )?;
        let id = NoticeId(conn.last_insert_rowid());
        let row = conn
            .query_row(
                &format!("SELECT {NOTICE_COLUMNS} FROM head_notices WHERE id = ?1"),
                params![id.0],
                read_notice_row,
            )
            .optional()?
            .ok_or(StoreError::NotFound("notice"))?;
        notice_from_sql(row)
    }

    fn undelivered_notices(&self, lead: SessionId) -> Result<Vec<Notice>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, lead_session_id, head_id, kind, text, created_ms, delivered_ms FROM head_notices WHERE lead_session_id = ?1 AND delivered_ms IS NULL ORDER BY id",
        )?;
        let rows = stmt.query_map(params![lead.0], read_notice_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(notice_from_sql(row?)?);
        }
        Ok(out)
    }

    fn mark_delivered(&self, ids: &[NoticeId], delivered_ms: UnixMs) -> Result<(), StoreError> {
        let conn = self.lock()?;
        for id in ids {
            conn.execute(
                "UPDATE head_notices SET delivered_ms = ?2 WHERE id = ?1 AND delivered_ms IS NULL",
                params![id.0, delivered_ms],
            )?;
        }
        Ok(())
    }

    fn kv_get(&self, key: &str) -> Result<Option<String>, StoreError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row("SELECT value FROM kv WHERE key = ?1", params![key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    fn kv_set(&self, key: &str, value: &str) -> Result<(), StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    fn ledger(&self, session: SessionId) -> Result<Option<LedgerRow>, StoreError> {
        let conn = self.lock()?;
        let row: Option<(i64, String, i64)> = conn
            .query_row(
                "SELECT rev, doc_json, updated_ms FROM session_ledgers WHERE session_id = ?1",
                params![session.0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        row.map(|(rev, doc, at)| Ok((to_u64(rev, "ledger.rev")?, doc, at)))
            .transpose()
    }

    fn put_ledger(
        &self,
        session: SessionId,
        expected_rev: Option<u64>,
        doc_json: &str,
        at_ms: UnixMs,
    ) -> Result<Result<u64, u64>, StoreError> {
        let conn = self.lock()?;
        let current: Option<i64> = conn
            .query_row(
                "SELECT rev FROM session_ledgers WHERE session_id = ?1",
                params![session.0],
                |r| r.get(0),
            )
            .optional()?;
        let current = current.map(|v| to_u64(v, "ledger.rev")).transpose()?;
        if current != expected_rev {
            return Ok(Err(current.unwrap_or(0)));
        }
        let next = current.unwrap_or(0) + 1;
        conn.execute(
            "INSERT INTO session_ledgers (session_id, rev, doc_json, updated_ms) \
             VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(session_id) DO UPDATE SET \
             rev = excluded.rev, doc_json = excluded.doc_json, updated_ms = excluded.updated_ms",
            params![session.0, to_i64(next, "ledger.rev")?, doc_json, at_ms],
        )?;
        Ok(Ok(next))
    }

    fn add_session_link(
        &self,
        from: SessionId,
        to: SessionId,
        kind: &str,
        at_ms: UnixMs,
    ) -> Result<(), StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO session_links (from_session, to_session, kind, created_ms) \
             VALUES (?1, ?2, ?3, ?4)",
            params![from.0, to.0, kind, at_ms],
        )?;
        Ok(())
    }

    fn session_links(&self, session: SessionId) -> Result<Vec<SessionLinkRow>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT from_session, to_session, kind, created_ms FROM session_links \
             WHERE from_session = ?1 OR to_session = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![session.0], |r| {
            Ok((
                SessionId(r.get(0)?),
                SessionId(r.get(1)?),
                r.get(2)?,
                r.get(3)?,
            ))
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    fn set_seed(
        &self,
        session: SessionId,
        seed: &str,
        fresh: bool,
        then_prompt: Option<&str>,
        at_ms: UnixMs,
    ) -> Result<(), StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO session_seeds (session_id, seed, fresh, then_prompt, created_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT(session_id) DO UPDATE SET seed = excluded.seed, \
             fresh = excluded.fresh, then_prompt = excluded.then_prompt, \
             created_ms = excluded.created_ms",
            params![session.0, seed, fresh, then_prompt, at_ms],
        )?;
        Ok(())
    }

    fn peek_seed(&self, session: SessionId) -> Result<Option<SeedRow>, StoreError> {
        let conn = self.lock()?;
        seed_by_session(&conn, session)
    }

    fn take_seed(&self, session: SessionId) -> Result<Option<SeedRow>, StoreError> {
        let conn = self.lock()?;
        let seed = seed_by_session(&conn, session)?;
        if seed.is_some() {
            conn.execute(
                "DELETE FROM session_seeds WHERE session_id = ?1",
                params![session.0],
            )?;
        }
        Ok(seed)
    }

    fn context_epoch(&self, session: SessionId) -> Result<u32, StoreError> {
        let conn = self.lock()?;
        let epoch: i64 = conn
            .query_row(
                "SELECT context_epoch FROM sessions WHERE id = ?1",
                params![session.0],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound("session"))?;
        u32::try_from(epoch).map_err(|_| invalid_data("sessions.context_epoch"))
    }

    fn set_context_epoch(&self, session: SessionId, n: u32) -> Result<(), StoreError> {
        let conn = self.lock()?;
        let updated = conn.execute(
            "UPDATE sessions SET context_epoch = ?2 WHERE id = ?1",
            params![session.0, n],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound("session"));
        }
        Ok(())
    }

    fn set_turn_context(&self, turn: TurnId, tokens: u64) -> Result<(), StoreError> {
        let conn = self.lock()?;
        let updated = conn.execute(
            "UPDATE turns SET context_tokens = ?2 WHERE id = ?1",
            params![turn.0, to_i64(tokens, "turns.context_tokens")?],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound("turn"));
        }
        Ok(())
    }

    fn set_turn_resume(&self, turn: TurnId, token: &ResumeToken) -> Result<(), StoreError> {
        let conn = self.lock()?;
        let updated = conn.execute(
            "UPDATE turns SET resume_token = ?2 WHERE id = ?1 AND ended_ms IS NULL",
            params![turn.0, token.as_str()],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound("turn"));
        }
        Ok(())
    }

    fn turn_contexts(&self, session: SessionId) -> Result<Vec<(u32, Option<u64>)>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT n, context_tokens FROM turns WHERE session_id = ?1 ORDER BY n",
        )?;
        let rows = stmt.query_map(params![session.0], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (n, tokens) = row?;
            out.push((
                u32::try_from(n).map_err(|_| invalid_data("turns.n"))?,
                tokens
                    .map(|t| to_u64(t, "turns.context_tokens"))
                    .transpose()?,
            ));
        }
        Ok(out)
    }

    fn settings_rows(&self, project: ProjectId) -> Result<Vec<SettingRow>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT project_id, key, value_json, rev FROM settings \
             WHERE project_id IN (0, ?1) AND cleared = 0 ORDER BY project_id, key",
        )?;
        let rows = stmt.query_map(params![project.0], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (layer, key, value, rev) = row?;
            out.push((layer, key, value, to_u64(rev, "settings.rev")?));
        }
        Ok(out)
    }

    fn settings_rev(&self) -> Result<u64, StoreError> {
        let conn = self.lock()?;
        let rev: i64 =
            conn.query_row("SELECT rev FROM settings_counter WHERE id = 1", [], |r| {
                r.get(0)
            })?;
        to_u64(rev, "settings.rev")
    }

    fn setting_rev(&self, layer_project: i64, key: &str) -> Result<u64, StoreError> {
        let conn = self.lock()?;
        let rev: Option<i64> = conn
            .query_row(
                "SELECT rev FROM settings WHERE project_id = ?1 AND key = ?2",
                params![layer_project, key],
                |r| r.get(0),
            )
            .optional()?;
        rev.map_or(Ok(0), |rev| to_u64(rev, "settings.rev"))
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
        let conn = self.lock()?;
        let existing: Option<(String, i64, bool)> = conn
            .query_row(
                "SELECT value_json, rev, cleared FROM settings WHERE project_id = ?1 AND key = ?2",
                params![layer_project, key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let current = match &existing {
            Some((_, rev, _)) => to_u64(*rev, "settings.rev")?,
            None => 0,
        };
        if let Some(expected) = expected_rev
            && expected != current
        {
            return Ok(Err(current));
        }
        let tx = conn.unchecked_transaction()?;
        let next: i64 = tx.query_row(
            "UPDATE settings_counter SET rev = rev + 1 WHERE id = 1 RETURNING rev",
            [],
            |r| r.get(0),
        )?;
        let next = to_u64(next, "settings.rev")?;
        match value_json {
            Some(value) => {
                tx.execute(
                    "INSERT INTO settings (project_id, key, value_json, rev, updated_ms, updated_by, cleared) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0) \
                     ON CONFLICT(project_id, key) DO UPDATE SET value_json = excluded.value_json, \
                     rev = excluded.rev, updated_ms = excluded.updated_ms, \
                     updated_by = excluded.updated_by, cleared = 0",
                    params![
                        layer_project,
                        key,
                        value,
                        to_i64(next, "settings.rev")?,
                        at_ms,
                        by
                    ],
                )?;
            }
            None => {
                tx.execute(
                    "INSERT INTO settings (project_id, key, value_json, rev, updated_ms, updated_by, cleared) \
                     VALUES (?1, ?2, 'null', ?3, ?4, ?5, 1) \
                     ON CONFLICT(project_id, key) DO UPDATE SET value_json = 'null', \
                     rev = excluded.rev, updated_ms = excluded.updated_ms, \
                     updated_by = excluded.updated_by, cleared = 1",
                    params![layer_project, key, to_i64(next, "settings.rev")?, at_ms, by],
                )?;
            }
        }
        tx.commit()?;
        Ok(Ok((
            existing.and_then(|(value, _, cleared)| (!cleared).then_some(value)),
            next,
        )))
    }

    fn head_by_session(&self, session: SessionId) -> Result<Option<HeadRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("SELECT {HEAD_COLUMNS} FROM heads WHERE session_id = ?1");
        conn.query_row(&sql, params![session.0], read_head_row)
            .optional()?
            .map(head_from_sql)
            .transpose()
    }

    fn planner_cards(&self, project: ProjectId) -> Result<Vec<PlannerCardRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{PLANNER_SELECT} WHERE s.project_id = ?1 ORDER BY c.rank, c.session_id");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![project.0], read_planner_card)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn planner_card(&self, session: SessionId) -> Result<Option<PlannerCardRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{PLANNER_SELECT} WHERE c.session_id = ?1");
        Ok(conn
            .query_row(&sql, params![session.0], read_planner_card)
            .optional()?)
    }

    fn put_planner_card(&self, card: &PlannerCardRecord) -> Result<(), StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO planner_cards (session_id, rank, queued_brief, created_by, claimed_ms, \
             done_ms, done_by, removed_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
             ON CONFLICT(session_id) DO UPDATE SET rank = excluded.rank, \
             queued_brief = excluded.queued_brief, created_by = excluded.created_by, \
             claimed_ms = excluded.claimed_ms, done_ms = excluded.done_ms, \
             done_by = excluded.done_by, removed_ms = excluded.removed_ms",
            params![
                card.session.0,
                card.rank,
                card.queued_brief,
                card.created_by,
                card.claimed_ms,
                card.done_ms,
                card.done_by,
                card.removed_ms,
            ],
        )?;
        Ok(())
    }

    fn planner_ledgers(
        &self,
        project: ProjectId,
    ) -> Result<Vec<(SessionId, LedgerRow)>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT l.session_id, l.rev, l.doc_json, l.updated_ms \
             FROM session_ledgers l \
             JOIN planner_cards c ON c.session_id = l.session_id \
             JOIN sessions s ON s.id = l.session_id \
             WHERE s.project_id = ?1 AND c.removed_ms IS NULL",
        )?;
        let rows = stmt.query_map(params![project.0], |r| {
            Ok((
                SessionId(r.get(0)?),
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, UnixMs>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (session, rev, doc, at_ms) = row?;
            out.push((session, (to_u64(rev, "ledger.rev")?, doc, at_ms)));
        }
        Ok(out)
    }

    fn set_planner_brief(
        &self,
        session: SessionId,
        was: Option<&str>,
        brief: &str,
    ) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE planner_cards SET queued_brief = ?1 \
             WHERE session_id = ?2 AND (?3 IS NULL OR IFNULL(queued_brief, '') = ?3)",
            params![brief, session.0, was],
        )?;
        Ok(changed == 1)
    }

    fn brain_lesson(&self, id: LessonId) -> Result<Option<Lesson>, StoreError> {
        brain::lesson(&*self.lock()?, id)
    }

    fn brain_lessons(&self, scope: BrainScope) -> Result<Vec<Lesson>, StoreError> {
        brain::lessons(&*self.lock()?, scope)
    }

    fn brain_insert(&self, lesson: &Lesson) -> Result<LessonId, StoreError> {
        brain::insert(&*self.lock()?, lesson)
    }

    fn brain_forgive(&self, id: LessonId) -> Result<(), StoreError> {
        brain::forgive(&*self.lock()?, id)
    }

    fn brain_update(&self, lesson: &Lesson) -> Result<(), StoreError> {
        brain::update(&*self.lock()?, lesson)
    }

    fn brain_delete(&self, id: LessonId) -> Result<(), StoreError> {
        brain::delete(&*self.lock()?, id)
    }

    fn brain_log(&self, change: &Change) -> Result<(), StoreError> {
        brain::log(&*self.lock()?, change)
    }

    fn brain_changes(&self, scope: BrainScope, limit: usize) -> Result<Vec<Change>, StoreError> {
        brain::changes(&*self.lock()?, scope, limit)
    }

    fn brain_give(
        &self,
        session: SessionId,
        turn: u32,
        ids: &[LessonId],
        at_ms: UnixMs,
    ) -> Result<(), StoreError> {
        brain::give(&*self.lock()?, session, turn, ids, at_ms)
    }

    fn brain_given(&self, session: SessionId, from: u32) -> Result<Vec<LessonId>, StoreError> {
        brain::given(&*self.lock()?, session, from)
    }

    fn brain_report(
        &self,
        id: LessonId,
        session: SessionId,
        turn: u32,
        outcome: Outcome,
        at_ms: UnixMs,
    ) -> Result<Option<Lesson>, StoreError> {
        brain::report(&*self.lock()?, id, session, turn, outcome, at_ms)
    }

    fn brain_totals(&self, scope: BrainScope, since: UnixMs) -> Result<(u32, u32), StoreError> {
        brain::totals(&*self.lock()?, scope, since)
    }

    fn put_verify_run(&self, run: &VerifyRunRecord) -> Result<i64, StoreError> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction()?;
        let id = if run.id == 0 {
            tx.execute(
                "INSERT INTO verify_runs (session_id, project_id, started_ms, finished_ms, \
                 passed, failed, total) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    run.session.map(|s| s.0),
                    run.project.0,
                    run.started_ms,
                    run.finished_ms,
                    run.passed,
                    run.failed,
                    run.total,
                ],
            )?;
            tx.last_insert_rowid()
        } else {
            let updated = tx.execute(
                "UPDATE verify_runs SET finished_ms = ?2, passed = ?3, failed = ?4, total = ?5 \
                 WHERE id = ?1",
                params![run.id, run.finished_ms, run.passed, run.failed, run.total],
            )?;
            if updated == 0 {
                return Err(StoreError::NotFound("verify run"));
            }
            run.id
        };
        tx.execute(
            "DELETE FROM verify_runs WHERE project_id = ?1 AND id NOT IN \
             (SELECT id FROM verify_runs WHERE project_id = ?1 ORDER BY id DESC LIMIT ?2)",
            params![run.project.0, VERIFY_RUNS_KEPT],
        )?;
        tx.commit()?;
        Ok(id)
    }

    fn verify_runs(
        &self,
        project: ProjectId,
        limit: usize,
    ) -> Result<Vec<VerifyRunRecord>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, session_id, project_id, started_ms, finished_ms, passed, failed, total \
             FROM verify_runs WHERE project_id = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = stmt.query_map(params![project.0, limit], |r| {
            Ok(VerifyRunRecord {
                id: r.get(0)?,
                session: r.get::<_, Option<i64>>(1)?.map(SessionId),
                project: ProjectId(r.get(2)?),
                started_ms: r.get(3)?,
                finished_ms: r.get(4)?,
                passed: r.get(5)?,
                failed: r.get(6)?,
                total: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn mcp_servers(&self) -> Result<Vec<McpServerRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{MCP_SELECT} ORDER BY name");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([], read_mcp_server)?;
        rows.map(|r| mcp_from_sql(r?)).collect()
    }

    fn mcp_server(&self, name: &str) -> Result<Option<McpServerRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{MCP_SELECT} WHERE name = ?1");
        conn.query_row(&sql, params![name], read_mcp_server)
            .optional()?
            .map(mcp_from_sql)
            .transpose()
    }

    fn put_mcp_server(
        &self,
        server: &McpServerRecord,
        expected_rev: Option<u64>,
    ) -> Result<Result<u64, u64>, StoreError> {
        let conn = self.lock()?;
        let current = current_rev(&conn, "mcp_servers", "name", &server.name)?;
        if current != expected_rev {
            return Ok(Err(current.unwrap_or(0)));
        }
        let next = current.unwrap_or(0) + 1;
        conn.execute(
            "INSERT INTO mcp_servers (name, doc_json, origin, enabled, reason, test_json, \
             created_ms, updated_ms, rev) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
             ON CONFLICT(name) DO UPDATE SET doc_json = excluded.doc_json, \
             origin = excluded.origin, enabled = excluded.enabled, reason = excluded.reason, \
             test_json = excluded.test_json, updated_ms = excluded.updated_ms, rev = excluded.rev",
            params![
                server.name,
                server.doc_json,
                server.origin,
                server.enabled,
                server.reason,
                server.test_json,
                server.created_ms,
                server.updated_ms,
                to_i64(next, "mcp_servers.rev")?,
            ],
        )?;
        Ok(Ok(next))
    }

    fn remove_mcp_server(
        &self,
        name: &str,
        expected_rev: u64,
    ) -> Result<Result<(), u64>, StoreError> {
        let conn = self.lock()?;
        let current = current_rev(&conn, "mcp_servers", "name", name)?;
        if current != Some(expected_rev) {
            return Ok(Err(current.unwrap_or(0)));
        }
        conn.execute("DELETE FROM mcp_servers WHERE name = ?1", params![name])?;
        Ok(Ok(()))
    }

    fn approval_rules(&self, project: ProjectId) -> Result<Vec<ApprovalRuleRecord>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, action, project_id, session_id, role, expires_ms, created_ms, created_by \
             FROM approval_rules WHERE project_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![project.0], |r| {
            Ok(ApprovalRuleRecord {
                id: r.get(0)?,
                action: r.get(1)?,
                project: ProjectId(r.get(2)?),
                session: r.get::<_, Option<i64>>(3)?.map(SessionId),
                role: r.get(4)?,
                expires_ms: r.get(5)?,
                created_ms: r.get(6)?,
                created_by: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn put_approval_rule(&self, rule: &ApprovalRuleRecord) -> Result<i64, StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO approval_rules (action, project_id, session_id, role, expires_ms, \
             created_ms, created_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                rule.action,
                rule.project.0,
                rule.session.map(|s| s.0),
                rule.role,
                rule.expires_ms,
                rule.created_ms,
                rule.created_by,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    fn remove_approval_rule(&self, id: i64) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        Ok(conn.execute("DELETE FROM approval_rules WHERE id = ?1", params![id])? > 0)
    }

    fn hydra_pairs(&self) -> Result<Vec<HydraPairRecord>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare_cached("SELECT id, doc_json, rev, updated_ms FROM hydra_pairs ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)?, r.get(3)?))
        })?;
        rows.map(|r| {
            let (id, doc_json, rev, updated_ms) = r?;
            Ok(HydraPairRecord {
                id,
                doc_json,
                rev: to_u64(rev, "hydra_pairs.rev")?,
                updated_ms,
            })
        })
        .collect()
    }

    fn put_hydra_pair(
        &self,
        id: &str,
        expected_rev: Option<u64>,
        doc_json: &str,
        at_ms: UnixMs,
    ) -> Result<Result<u64, u64>, StoreError> {
        let conn = self.lock()?;
        let current = current_rev(&conn, "hydra_pairs", "id", id)?;
        if current != expected_rev {
            return Ok(Err(current.unwrap_or(0)));
        }
        let next = current.unwrap_or(0) + 1;
        conn.execute(
            "INSERT INTO hydra_pairs (id, doc_json, rev, updated_ms) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(id) DO UPDATE SET doc_json = excluded.doc_json, \
             rev = excluded.rev, updated_ms = excluded.updated_ms",
            params![id, doc_json, to_i64(next, "hydra_pairs.rev")?, at_ms],
        )?;
        Ok(Ok(next))
    }

    fn remove_hydra_pair(
        &self,
        id: &str,
        expected_rev: u64,
    ) -> Result<Result<(), u64>, StoreError> {
        let conn = self.lock()?;
        let current = current_rev(&conn, "hydra_pairs", "id", id)?;
        if current != Some(expected_rev) {
            return Ok(Err(current.unwrap_or(0)));
        }
        conn.execute("DELETE FROM hydra_pairs WHERE id = ?1", params![id])?;
        Ok(Ok(()))
    }

    fn session_origin(&self, session: SessionId) -> Result<Option<String>, StoreError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT created_by FROM session_origins WHERE session_id = ?1",
                params![session.0],
                |r| r.get(0),
            )
            .optional()?)
    }

    fn sessions_started_by(
        &self,
        origin: &str,
        since: UnixMs,
        limit: u32,
    ) -> Result<Vec<StartedSession>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT s.id, s.project_id, s.title, \
                    EXISTS(SELECT 1 FROM turns WHERE session_id = s.id AND ended_ms IS NULL), \
                    t.id, t.outcome, t.ended_ms \
             FROM session_origins o JOIN sessions s ON s.id = o.session_id \
             LEFT JOIN turns t ON t.id = (SELECT id FROM turns \
                 WHERE session_id = s.id AND ended_ms IS NOT NULL ORDER BY n DESC LIMIT 1) \
             WHERE o.created_by = ?1 AND s.created_at_ms >= ?2 \
             ORDER BY s.last_active_ms DESC, s.id DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![origin, since, limit], |r| {
            let last = (
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<UnixMs>>(6)?,
            );
            Ok((
                StartedSession {
                    session: SessionId(r.get(0)?),
                    project: ProjectId(r.get(1)?),
                    title: r.get(2)?,
                    running: r.get(3)?,
                    last_end: None,
                },
                last,
            ))
        })?;
        rows.map(|row| {
            let (mut row, last) = row?;
            if let (Some(turn), Some(outcome), Some(ended)) = last {
                let end = parse_json::<TurnEnd>(&outcome, "turns.outcome")?;
                row.last_end = Some((TurnId(turn), end, ended));
            }
            Ok(row)
        })
        .collect()
    }

    fn put_session_origin(&self, session: SessionId, created_by: &str) -> Result<(), StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO session_origins (session_id, created_by) VALUES (?1, ?2) \
             ON CONFLICT(session_id) DO UPDATE SET created_by = excluded.created_by",
            params![session.0, created_by],
        )?;
        Ok(())
    }

    fn plugins(&self) -> Result<Vec<PluginRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{PLUGIN_SELECT} ORDER BY id");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([], read_plugin)?;
        rows.map(|r| plugin_from_sql(r?)).collect()
    }

    fn plugin(&self, id: &str) -> Result<Option<PluginRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{PLUGIN_SELECT} WHERE id = ?1");
        conn.query_row(&sql, params![id], read_plugin)
            .optional()?
            .map(plugin_from_sql)
            .transpose()
    }

    fn plugin_grants(&self, id: &str) -> Result<Vec<(String, GrantState)>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT key, state FROM plugin_grants WHERE plugin = ?1 ORDER BY key",
        )?;
        let rows = stmt.query_map(params![id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.map(|r| {
            let (key, state) = r?;
            let state = GrantState::parse(&state)
                .ok_or_else(|| StoreError::InvalidData(format!("plugin_grants.state `{state}`")))?;
            Ok((key, state))
        })
        .collect()
    }

    fn put_plugin(
        &self,
        plugin: &PluginRecord,
        grants: &[(String, GrantState)],
        expected_rev: Option<u64>,
    ) -> Result<Result<u64, u64>, StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let current = current_rev(&tx, "plugins", "id", &plugin.id)?;
        if current != expected_rev {
            return Ok(Err(current.unwrap_or(0)));
        }
        let next = current.unwrap_or(0) + 1;
        tx.execute(
            "INSERT INTO plugins (id, version, folder, manifest_json, manifest_sha256, source, \
             signer, enabled, previous_json, installed_ms, updated_ms, rev) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
             ON CONFLICT(id) DO UPDATE SET version = excluded.version, folder = excluded.folder, \
             manifest_json = excluded.manifest_json, manifest_sha256 = excluded.manifest_sha256, \
             source = excluded.source, signer = excluded.signer, enabled = excluded.enabled, \
             previous_json = excluded.previous_json, updated_ms = excluded.updated_ms, \
             rev = excluded.rev",
            params![
                plugin.id,
                plugin.version,
                plugin.folder,
                plugin.manifest_json,
                plugin.manifest_sha256,
                plugin.source,
                plugin.signer,
                plugin.enabled,
                plugin.previous_json,
                plugin.installed_ms,
                plugin.updated_ms,
                to_i64(next, "plugins.rev")?,
            ],
        )?;
        {
            let mut keep =
                tx.prepare_cached("SELECT key FROM plugin_grants WHERE plugin = ?1 ORDER BY key")?;
            let stored: Vec<String> = keep
                .query_map(params![plugin.id], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for key in stored {
                if !grants.iter().any(|(k, _)| *k == key) {
                    tx.execute(
                        "DELETE FROM plugin_grants WHERE plugin = ?1 AND key = ?2",
                        params![plugin.id, key],
                    )?;
                }
            }
        }
        upsert_grants(&tx, &plugin.id, grants, plugin.updated_ms)?;
        tx.commit()?;
        Ok(Ok(next))
    }

    fn set_plugin_grants(
        &self,
        id: &str,
        grants: &[(String, GrantState)],
        expected_rev: u64,
        at_ms: UnixMs,
    ) -> Result<Result<u64, u64>, StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let current = current_rev(&tx, "plugins", "id", id)?;
        if current != Some(expected_rev) {
            return Ok(Err(current.unwrap_or(0)));
        }
        let next = expected_rev + 1;
        tx.execute(
            "UPDATE plugins SET rev = ?2, updated_ms = ?3 WHERE id = ?1",
            params![id, to_i64(next, "plugins.rev")?, at_ms],
        )?;
        upsert_grants(&tx, id, grants, at_ms)?;
        tx.commit()?;
        Ok(Ok(next))
    }

    fn remove_plugin(&self, id: &str, expected_rev: u64) -> Result<Result<(), u64>, StoreError> {
        let conn = self.lock()?;
        let current = current_rev(&conn, "plugins", "id", id)?;
        if current != Some(expected_rev) {
            return Ok(Err(current.unwrap_or(0)));
        }
        conn.execute("DELETE FROM plugins WHERE id = ?1", params![id])?;
        Ok(Ok(()))
    }

    fn remove_rules_with_prefix(&self, prefix: &str) -> Result<usize, StoreError> {
        if prefix.is_empty() {
            return Err(StoreError::InvalidData(
                "an empty prefix would remove every rule".to_owned(),
            ));
        }
        let conn = self.lock()?;
        Ok(conn.execute(
            "DELETE FROM approval_rules WHERE substr(action, 1, length(?1)) = ?1",
            params![prefix],
        )?)
    }

    fn mcp_servers_with_origin(&self, origin: &str) -> Result<Vec<McpServerRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{MCP_SELECT} WHERE origin = ?1 ORDER BY name");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![origin], read_mcp_server)?;
        rows.map(|r| mcp_from_sql(r?)).collect()
    }

    fn plugin_signers(&self) -> Result<Vec<PluginSignerRecord>, StoreError> {
        let conn = self.lock()?;
        let mut stmt =
            conn.prepare_cached("SELECT key, name, added_ms FROM plugin_signers ORDER BY key")?;
        let rows = stmt.query_map([], |r| {
            Ok(PluginSignerRecord {
                key: r.get(0)?,
                name: r.get(1)?,
                added_ms: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn put_plugin_signer(&self, signer: &PluginSignerRecord) -> Result<(), StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO plugin_signers (key, name, added_ms) VALUES (?1, ?2, ?3) \
             ON CONFLICT(key) DO UPDATE SET name = excluded.name",
            params![signer.key, signer.name, signer.added_ms],
        )?;
        Ok(())
    }

    fn remove_plugin_signer(&self, key: &str) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        Ok(conn.execute("DELETE FROM plugin_signers WHERE key = ?1", params![key])? > 0)
    }

    fn artifact_rev(
        &self,
        project: ProjectId,
        canvas: &str,
        board: &str,
    ) -> Result<Option<BoardRev>, StoreError> {
        let conn = self.lock()?;
        board_rev(&conn, project, canvas, board)
    }

    fn set_artifact_rev(
        &self,
        project: ProjectId,
        canvas: &str,
        board: &str,
        expected: Option<u64>,
        next: &BoardRev,
    ) -> Result<Result<(), u64>, StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let current = board_rev(&tx, project, canvas, board)?.map(|found| found.rev);
        if current != expected {
            return Ok(Err(current.unwrap_or(0)));
        }
        tx.execute(
            "INSERT INTO artifact_boards (project, canvas, board, rev, sha256, changed_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(project, canvas, board) DO UPDATE SET rev = excluded.rev, \
             sha256 = excluded.sha256, changed_ms = excluded.changed_ms",
            params![
                project.0,
                canvas,
                board,
                to_i64(next.rev, "artifact_boards.rev")?,
                next.sha256,
                next.changed_ms,
            ],
        )?;
        tx.commit()?;
        Ok(Ok(()))
    }

    fn put_artifact_edit(&self, edit: &ArtifactEditRecord) -> Result<u64, StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO artifact_edits (project, canvas, board, rev, by, what, tokens, undo, at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                edit.project.0,
                edit.canvas,
                edit.board,
                to_i64(edit.rev, "artifact_edits.rev")?,
                edit.by,
                edit.what,
                edit.tokens,
                edit.undo,
                edit.at_ms,
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "DELETE FROM artifact_edits WHERE project = ?1 AND canvas = ?2 AND board = ?3 \
             AND id NOT IN (SELECT id FROM artifact_edits WHERE project = ?1 AND canvas = ?2 \
             AND board = ?3 ORDER BY id DESC LIMIT ?4)",
            params![edit.project.0, edit.canvas, edit.board, ARTIFACT_EDITS_KEPT],
        )?;
        tx.commit()?;
        to_u64(id, "artifact_edits.id")
    }

    fn artifact_edits(
        &self,
        project: ProjectId,
        canvas: &str,
        board: Option<&str>,
        before: Option<u64>,
        limit: usize,
    ) -> Result<Vec<ArtifactEditRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!(
            "{ARTIFACT_EDIT_SELECT} WHERE project = ?1 AND canvas = ?2 \
             AND (?3 IS NULL OR board = ?3) AND (?4 IS NULL OR id < ?4) \
             ORDER BY id DESC LIMIT ?5"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let before = before
            .map(|id| to_i64(id, "artifact_edits.id"))
            .transpose()?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = stmt.query_map(
            params![project.0, canvas, board, before, limit],
            read_artifact_edit,
        )?;
        rows.map(|r| artifact_edit_from_sql(r?)).collect()
    }

    fn artifact_edit(&self, id: u64) -> Result<Option<ArtifactEditRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{ARTIFACT_EDIT_SELECT} WHERE id = ?1");
        conn.query_row(
            &sql,
            params![to_i64(id, "artifact_edits.id")?],
            read_artifact_edit,
        )
        .optional()?
        .map(artifact_edit_from_sql)
        .transpose()
    }

    fn forget_artifact(
        &self,
        project: ProjectId,
        canvas: &str,
        board: Option<&str>,
    ) -> Result<(), StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM artifact_boards WHERE project = ?1 AND canvas = ?2 \
             AND (?3 IS NULL OR board = ?3)",
            params![project.0, canvas, board],
        )?;
        if board.is_none() {
            tx.execute(
                "DELETE FROM artifact_edits WHERE project = ?1 AND canvas = ?2",
                params![project.0, canvas],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn put_investigation(
        &self,
        investigation: &InvestigationRecord,
    ) -> Result<InvestigationId, StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO evidence_investigations \
             (project, name, target, kind, kind_why, outside, by, created_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                investigation.project.0,
                investigation.name,
                investigation.target,
                investigation.kind.as_str(),
                investigation.kind_why,
                investigation.outside,
                investigation.by.to_string(),
                investigation.created_ms,
            ],
        )?;
        Ok(InvestigationId(conn.last_insert_rowid()))
    }

    fn investigations(&self, project: ProjectId) -> Result<Vec<InvestigationRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{INVESTIGATION_SELECT} WHERE project = ?1 ORDER BY id");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![project.0], read_investigation)?;
        rows.map(|r| investigation_from_sql(r?)).collect()
    }

    fn investigation(
        &self,
        id: InvestigationId,
    ) -> Result<Option<InvestigationRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{INVESTIGATION_SELECT} WHERE id = ?1");
        conn.query_row(&sql, params![id.0], read_investigation)
            .optional()?
            .map(investigation_from_sql)
            .transpose()
    }

    fn delete_investigation(&self, id: InvestigationId) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "DELETE FROM evidence_investigations WHERE id = ?1",
            params![id.0],
        )? > 0)
    }

    fn put_run(&self, run: &RunRecord) -> Result<RunId, StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO evidence_runs \
             (investigation, kind, tool, session, state, error, started_ms, finished_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                run.investigation.0,
                run.kind.as_str(),
                run.tool,
                run.session.map(|session| session.0),
                run.state.as_str(),
                run.error,
                run.started_ms,
                run.finished_ms,
            ],
        )?;
        Ok(RunId(conn.last_insert_rowid()))
    }

    fn finish_run(
        &self,
        id: RunId,
        state: RunState,
        error: Option<&str>,
        at_ms: UnixMs,
    ) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE evidence_runs SET state = ?2, error = ?3, finished_ms = ?4 \
             WHERE id = ?1 AND state = 'running'",
            params![id.0, state.as_str(), error, at_ms],
        )? > 0)
    }

    fn runs(&self, investigation: InvestigationId) -> Result<Vec<RunRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{RUN_SELECT} WHERE investigation = ?1 ORDER BY id");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![investigation.0], read_run)?;
        rows.map(|r| run_from_sql(r?)).collect()
    }

    fn fail_running_runs(&self, reason: &str, at_ms: UnixMs) -> Result<u32, StoreError> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE evidence_runs SET state = 'failed', error = ?1, finished_ms = ?2 \
             WHERE state = 'running'",
            params![reason, at_ms],
        )?;
        u32::try_from(changed).map_err(|_| invalid_data("evidence_runs.changed"))
    }

    fn put_item(&self, item: &ItemRecord) -> Result<i64, StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO evidence_items (investigation, run, kind, summary, bytes, at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                item.investigation.0,
                item.run.0,
                item.kind.as_str(),
                item.summary,
                to_i64(item.bytes, "evidence_items.bytes")?,
                item.at_ms,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    fn items(&self, investigation: InvestigationId) -> Result<Vec<ItemRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{ITEM_SELECT} WHERE investigation = ?1 ORDER BY id");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![investigation.0], read_item)?;
        rows.map(|r| item_from_sql(r?)).collect()
    }

    fn item(&self, id: i64) -> Result<Option<ItemRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{ITEM_SELECT} WHERE id = ?1");
        conn.query_row(&sql, params![id], read_item)
            .optional()?
            .map(item_from_sql)
            .transpose()
    }

    fn put_note(&self, note: &NoteRecord) -> Result<i64, StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO evidence_notes (investigation, text, by, at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![
                note.investigation.0,
                note.text,
                note.by.to_string(),
                note.at_ms
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    fn notes(&self, investigation: InvestigationId) -> Result<Vec<NoteRecord>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, investigation, text, by, at_ms FROM evidence_notes \
             WHERE investigation = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![investigation.0], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        rows.map(|r| {
            let (id, investigation, text, by, at_ms): (i64, i64, String, String, UnixMs) = r?;
            Ok(NoteRecord {
                id,
                investigation: InvestigationId(investigation),
                text,
                by: parse_text(&by, "evidence_notes.by")?,
                at_ms,
            })
        })
        .collect()
    }

    fn put_finding(&self, finding: &FindingRecord) -> Result<FindingId, StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO evidence_findings \
             (investigation, kind, title, what, status, cites, by, created_ms, changed_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                finding.investigation.0,
                finding.kind.as_str(),
                finding.title,
                finding.what,
                finding.status.as_str(),
                cites_to_text(&finding.cites),
                finding.by.to_string(),
                finding.created_ms,
                finding.changed_ms,
            ],
        )?;
        Ok(FindingId(conn.last_insert_rowid()))
    }

    fn findings(
        &self,
        project: ProjectId,
        investigation: Option<InvestigationId>,
        status: Option<FindingStatus>,
    ) -> Result<Vec<FindingRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!(
            "{FINDING_SELECT} JOIN evidence_investigations i ON i.id = f.investigation \
             WHERE i.project = ?1 AND (?2 IS NULL OR f.investigation = ?2) \
             AND (?3 IS NULL OR f.status = ?3) ORDER BY f.id"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(
            params![
                project.0,
                investigation.map(|id| id.0),
                status.map(FindingStatus::as_str)
            ],
            read_finding,
        )?;
        rows.map(|r| finding_from_sql(r?)).collect()
    }

    fn finding(&self, id: FindingId) -> Result<Option<FindingRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{FINDING_SELECT} WHERE f.id = ?1");
        conn.query_row(&sql, params![id.0], read_finding)
            .optional()?
            .map(finding_from_sql)
            .transpose()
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
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let current: Option<String> = tx
            .query_row(
                "SELECT status FROM evidence_findings WHERE id = ?1",
                params![id.0],
                |r| r.get(0),
            )
            .optional()?;
        let Some(current) = current else {
            return Err(StoreError::NotFound("finding"));
        };
        let current: FindingStatus = parse_text(&current, "evidence_findings.status")?;
        if current != expected_from {
            return Ok(Err(current));
        }
        tx.execute(
            "UPDATE evidence_findings SET status = ?2, changed_ms = ?3 WHERE id = ?1",
            params![id.0, to.as_str(), at_ms],
        )?;
        tx.execute(
            "INSERT INTO evidence_moves (finding, from_status, to_status, reason, by, at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id.0,
                current.as_str(),
                to.as_str(),
                reason,
                by.to_string(),
                at_ms
            ],
        )?;
        tx.commit()?;
        Ok(Ok(()))
    }

    fn moves(&self, finding: FindingId) -> Result<Vec<MoveRecord>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, finding, from_status, to_status, reason, by, at_ms FROM evidence_moves \
             WHERE finding = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![finding.0], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })?;
        rows.map(|r| {
            let (id, finding, from, to, reason, by, at_ms): (
                i64,
                i64,
                String,
                String,
                Option<String>,
                String,
                UnixMs,
            ) = r?;
            Ok(MoveRecord {
                id,
                finding: FindingId(finding),
                from: parse_text(&from, "evidence_moves.from_status")?,
                to: parse_text(&to, "evidence_moves.to_status")?,
                reason,
                by: parse_text(&by, "evidence_moves.by")?,
                at_ms,
            })
        })
        .collect()
    }

    fn put_site(&self, site: &SiteRecord) -> Result<SiteId, StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO seo_sites (origin, name, project, by, added_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                site.origin,
                site.name,
                site.project.map(|project| project.0),
                site.by.to_string(),
                site.added_ms,
            ],
        )?;
        Ok(SiteId(conn.last_insert_rowid()))
    }

    fn sites(&self) -> Result<Vec<SiteRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{SITE_SELECT} ORDER BY id");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([], read_site)?;
        rows.map(|r| site_from_sql(r?)).collect()
    }

    fn site(&self, id: SiteId) -> Result<Option<SiteRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{SITE_SELECT} WHERE id = ?1");
        conn.query_row(&sql, params![id.0], read_site)
            .optional()?
            .map(site_from_sql)
            .transpose()
    }

    fn site_by_origin(&self, origin: &str) -> Result<Option<SiteRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{SITE_SELECT} WHERE origin = ?1");
        conn.query_row(&sql, params![origin], read_site)
            .optional()?
            .map(site_from_sql)
            .transpose()
    }

    fn link_site(&self, id: SiteId, project: Option<ProjectId>) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE seo_sites SET project = ?2 WHERE id = ?1",
            params![id.0, project.map(|project| project.0)],
        )? > 0)
    }

    fn delete_site(&self, id: SiteId) -> Result<u32, StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let audits: i64 = tx.query_row(
            "SELECT COUNT(*) FROM seo_audits WHERE site = ?1",
            params![id.0],
            |r| r.get(0),
        )?;
        tx.execute("DELETE FROM seo_findings WHERE site = ?1", params![id.0])?;
        if tx.execute("DELETE FROM seo_sites WHERE id = ?1", params![id.0])? == 0 {
            return Err(StoreError::NotFound("site"));
        }
        tx.commit()?;
        to_u32(audits, "seo_audits.count")
    }

    fn put_deep(&self, deep: &DeepRecord) -> Result<DeepId, StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO seo_deeps \
             (site, state, by, engine, model, project, pages, tokens, error, started_ms, finished_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                deep.site.0,
                deep.state.as_str(),
                deep.by.to_string(),
                serde_json::to_string(&deep.engine)?,
                deep.model,
                deep.project.0,
                deep.pages,
                deep.tokens.map(|n| i64::try_from(n).unwrap_or(i64::MAX)),
                deep.error,
                deep.started_ms,
                deep.finished_ms
            ],
        )?;
        Ok(DeepId(conn.last_insert_rowid()))
    }

    fn update_deep(&self, deep: &DeepRecord) -> Result<(), StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE seo_deeps SET state = ?2, pages = ?3, tokens = ?4, error = ?5, finished_ms = ?6 \
             WHERE id = ?1",
            params![
                deep.id.0,
                deep.state.as_str(),
                deep.pages,
                deep.tokens.map(|n| i64::try_from(n).unwrap_or(i64::MAX)),
                deep.error,
                deep.finished_ms
            ],
        )?;
        Ok(())
    }

    fn deeps(&self, site: SiteId) -> Result<Vec<DeepRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{DEEP_SELECT} WHERE site = ?1 ORDER BY id DESC");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![site.0], read_deep)?;
        rows.map(|r| deep_from_sql(r?)).collect()
    }

    fn deep(&self, id: DeepId) -> Result<Option<DeepRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{DEEP_SELECT} WHERE id = ?1");
        conn.query_row(&sql, params![id.0], read_deep)
            .optional()?
            .map(deep_from_sql)
            .transpose()
    }

    fn put_deep_part(&self, deep: DeepId, part: &DeepPartRecord) -> Result<(), StoreError> {
        let conn = self.lock()?;
        upsert_deep_part(&conn, deep, part)
    }

    fn deep_parts(&self, deep: DeepId) -> Result<Vec<DeepPartRecord>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT part, state, score, reason, summary, session, pages_checked \
             FROM seo_deep_parts WHERE deep = ?1",
        )?;
        let rows = stmt.query_map(params![deep.0], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<i64>>(5)?,
                r.get::<_, i64>(6)?,
            ))
        })?;
        let mut parts = rows
            .map(|row| {
                let (part, state, score, reason, summary, session, pages) = row?;
                Ok(DeepPartRecord {
                    part: parse_text(&part, "seo_deep_parts.part")?,
                    state: parse_text(&state, "seo_deep_parts.state")?,
                    score: score.and_then(|score| u8::try_from(score).ok()),
                    reason,
                    summary,
                    session: session.map(SessionId),
                    pages_checked: to_u32(pages, "seo_deep_parts.pages_checked")?,
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        parts.sort_by_key(|part| part.part);
        Ok(parts)
    }

    fn take_deep_hand_in(
        &self,
        deep: DeepId,
        part: &DeepPartRecord,
        findings: &[DeepFindingRow],
    ) -> Result<(), StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        upsert_deep_part(&tx, deep, part)?;
        tx.execute(
            "DELETE FROM seo_deep_findings WHERE deep = ?1 AND part = ?2",
            params![deep.0, part.part.as_str()],
        )?;
        for finding in findings {
            tx.execute(
                "INSERT INTO seo_deep_findings \
                 (deep, part, severity, title, detail, proof, urls, site_wide) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    deep.0,
                    finding.part.as_str(),
                    finding.severity.as_str(),
                    finding.title,
                    finding.detail,
                    finding.proof,
                    serde_json::to_string(&finding.urls)?,
                    finding.site_wide
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn deep_findings(&self, deep: DeepId) -> Result<Vec<DeepFindingRow>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, part, severity, title, detail, proof, urls, site_wide \
             FROM seo_deep_findings WHERE deep = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![deep.0], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, bool>(7)?,
            ))
        })?;
        rows.map(|row| {
            let (id, part, severity, title, detail, proof, urls, site_wide) = row?;
            Ok(DeepFindingRow {
                id: DeepFindingId(id),
                part: parse_text(&part, "seo_deep_findings.part")?,
                severity: parse_text(&severity, "seo_deep_findings.severity")?,
                title,
                detail,
                proof,
                urls: parse_json(&urls, "seo_deep_findings.urls")?,
                site_wide,
            })
        })
        .collect()
    }

    fn prune_deeps(&self, site: SiteId, keep: u32) -> Result<u32, StoreError> {
        let conn = self.lock()?;
        let gone = conn.execute(
            "DELETE FROM seo_deeps WHERE site = ?1 AND state NOT IN ('crawling', 'running') \
             AND id NOT IN (SELECT id FROM seo_deeps WHERE site = ?1 ORDER BY id DESC LIMIT ?2)",
            params![site.0, keep],
        )?;
        Ok(u32::try_from(gone).unwrap_or(u32::MAX))
    }

    fn stop_running_deeps(&self, reason: &str, at_ms: UnixMs) -> Result<u32, StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE seo_deep_parts SET state = 'not_checked', reason = ?1 \
             WHERE state IN ('waiting', 'running')",
            params![reason],
        )?;
        let gone = tx.execute(
            "UPDATE seo_deeps SET state = 'stopped', error = ?1, finished_ms = ?2 \
             WHERE state IN ('crawling', 'running')",
            params![reason, at_ms],
        )?;
        tx.commit()?;
        Ok(u32::try_from(gone).unwrap_or(u32::MAX))
    }

    fn put_audit(&self, audit: &AuditRecord) -> Result<AuditId, StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO seo_audits \
             (site, state, by, pages, errors, warnings, notices, robots, sitemap, error, \
              started_ms, finished_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                audit.site.0,
                audit.state.as_str(),
                audit.by.to_string(),
                audit.pages,
                audit.errors,
                audit.warnings,
                audit.notices,
                audit.robots,
                audit.sitemap,
                audit.error,
                audit.started_ms,
                audit.finished_ms,
            ],
        )?;
        Ok(AuditId(conn.last_insert_rowid()))
    }

    fn finish_audit(&self, id: AuditId, finish: &AuditFinish) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE seo_audits SET state = ?2, pages = ?3, errors = ?4, warnings = ?5, \
             notices = ?6, robots = ?7, sitemap = ?8, error = ?9, finished_ms = ?10 \
             WHERE id = ?1 AND state = 'running'",
            params![
                id.0,
                finish.state.as_str(),
                finish.pages,
                finish.errors,
                finish.warnings,
                finish.notices,
                finish.robots,
                finish.sitemap,
                finish.error,
                finish.at_ms,
            ],
        )? > 0)
    }

    fn audits(&self, site: SiteId, limit: u32) -> Result<Vec<AuditRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{AUDIT_SELECT} WHERE site = ?1 ORDER BY id DESC LIMIT ?2");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![site.0, limit], read_audit)?;
        rows.map(|r| audit_from_sql(r?)).collect()
    }

    fn audit(&self, id: AuditId) -> Result<Option<AuditRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{AUDIT_SELECT} WHERE id = ?1");
        conn.query_row(&sql, params![id.0], read_audit)
            .optional()?
            .map(audit_from_sql)
            .transpose()
    }

    fn latest_finished_audit(&self, site: SiteId) -> Result<Option<AuditRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!(
            "{AUDIT_SELECT} WHERE site = ?1 AND state = 'finished' ORDER BY id DESC LIMIT 1"
        );
        conn.query_row(&sql, params![site.0], read_audit)
            .optional()?
            .map(audit_from_sql)
            .transpose()
    }

    fn running_audit(&self, site: SiteId) -> Result<Option<AuditRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!(
            "{AUDIT_SELECT} WHERE site = ?1 AND state = 'running' ORDER BY id DESC LIMIT 1"
        );
        conn.query_row(&sql, params![site.0], read_audit)
            .optional()?
            .map(audit_from_sql)
            .transpose()
    }

    fn fail_running_audits(&self, reason: &str, at_ms: UnixMs) -> Result<u32, StoreError> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE seo_audits SET state = 'failed', error = ?1, finished_ms = ?2 \
             WHERE state = 'running'",
            params![reason, at_ms],
        )?;
        u32::try_from(changed).map_err(|_| invalid_data("seo_audits.changed"))
    }

    fn put_pages(&self, audit: AuditId, pages: &[PageRecord]) -> Result<(), StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO seo_pages \
                 (audit, url, status, title, description_chars, h1, canonical, noindex, depth, \
                  ms, bytes) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?;
            for page in pages {
                stmt.execute(params![
                    audit.0,
                    page.url,
                    page.status,
                    page.title,
                    page.description_chars,
                    page.h1,
                    page.canonical,
                    page.noindex,
                    page.depth,
                    page.ms,
                    page.bytes,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn pages(&self, audit: AuditId, after: u32, limit: u32) -> Result<Vec<PageRecord>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT url, status, title, description_chars, h1, canonical, noindex, depth, ms, \
             bytes FROM seo_pages WHERE audit = ?1 ORDER BY id LIMIT ?2 OFFSET ?3",
        )?;
        let rows = stmt.query_map(params![audit.0, limit, after], read_page)?;
        rows.map(|r| page_from_sql(r?)).collect()
    }

    fn count_pages(&self, audit: AuditId) -> Result<u32, StoreError> {
        let conn = self.lock()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM seo_pages WHERE audit = ?1",
            params![audit.0],
            |r| r.get(0),
        )?;
        to_u32(count, "seo_pages.count")
    }

    fn put_findings(
        &self,
        audit: AuditId,
        site: SiteId,
        findings: &[SeoFindingRecord],
    ) -> Result<(), StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO seo_findings (audit, site, rule, severity, url, detail) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for finding in findings {
                stmt.execute(params![
                    audit.0,
                    site.0,
                    finding.rule,
                    finding.severity.as_str(),
                    finding.url,
                    finding.detail,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn seo_findings(
        &self,
        query: &SeoFindingQuery<'_>,
    ) -> Result<Vec<SeoFindingRecord>, StoreError> {
        if query.sites.is_empty() {
            return Ok(Vec::new());
        }
        let sites = query
            .sites
            .iter()
            .map(|site| site.0.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let latest = if query.latest_only {
            " AND f.audit = (SELECT a.id FROM seo_audits a WHERE a.site = f.site \
              AND a.state = 'finished' ORDER BY a.id DESC LIMIT 1)"
        } else {
            ""
        };
        let conn = self.lock()?;
        let sql = format!(
            "{SEO_FINDING_SELECT} WHERE f.site IN ({sites}){latest} \
             AND (?1 IS NULL OR f.severity = ?1) AND (?2 IS NULL OR f.rule = ?2) \
             AND (?5 IS NULL OR f.audit = ?5) \
             ORDER BY CASE f.severity WHEN 'error' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END, \
             f.rule, f.url, f.id LIMIT ?3 OFFSET ?4"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params![
                query.severity.map(Severity::as_str),
                query.rule,
                query.limit,
                query.after,
                query.audit.map(|audit| audit.0)
            ],
            read_seo_finding,
        )?;
        rows.map(|r| seo_finding_from_sql(r?)).collect()
    }

    fn seo_finding(&self, id: SeoFindingId) -> Result<Option<SeoFindingRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{SEO_FINDING_SELECT} WHERE f.id = ?1");
        conn.query_row(&sql, params![id.0], read_seo_finding)
            .optional()?
            .map(seo_finding_from_sql)
            .transpose()
    }

    fn finding_counts(&self, audit: AuditId) -> Result<Vec<(String, Severity, u32)>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT rule, severity, COUNT(*) FROM seo_findings WHERE audit = ?1 \
             GROUP BY rule, severity \
             ORDER BY CASE severity WHEN 'error' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END, rule",
        )?;
        let rows = stmt.query_map(params![audit.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.map(|r| {
            let (rule, severity, count): (String, String, i64) = r?;
            Ok((
                rule,
                parse_text(&severity, "seo_findings.severity")?,
                to_u32(count, "seo_findings.count")?,
            ))
        })
        .collect()
    }

    fn prune_audits(&self, site: SiteId, keep: u32) -> Result<u32, StoreError> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "DELETE FROM seo_audits WHERE site = ?1 AND state != 'running' AND id NOT IN \
             (SELECT id FROM seo_audits WHERE site = ?1 ORDER BY id DESC LIMIT ?2)",
            params![site.0, keep],
        )?;
        u32::try_from(changed).map_err(|_| invalid_data("seo_audits.pruned"))
    }

    fn put_keyword(&self, keyword: &KeywordRecord) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "INSERT OR IGNORE INTO seo_keywords (site, keyword, page, by, added_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                keyword.site.0,
                keyword.keyword,
                keyword.page,
                keyword.by.to_string(),
                keyword.added_ms,
            ],
        )? > 0)
    }

    fn keywords(&self, site: SiteId) -> Result<Vec<KeywordRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{KEYWORD_SELECT} WHERE site = ?1 ORDER BY id");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![site.0], read_keyword)?;
        rows.map(|r| keyword_from_sql(r?)).collect()
    }

    fn delete_keyword(
        &self,
        site: SiteId,
        keyword: &str,
    ) -> Result<Option<KeywordRecord>, StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let sql = format!("{KEYWORD_SELECT} WHERE site = ?1 AND keyword = ?2 COLLATE NOCASE");
        let found = tx
            .query_row(&sql, params![site.0, keyword], read_keyword)
            .optional()?
            .map(keyword_from_sql)
            .transpose()?;
        if found.is_some() {
            tx.execute(
                "DELETE FROM seo_keywords WHERE site = ?1 AND keyword = ?2 COLLATE NOCASE",
                params![site.0, keyword],
            )?;
        }
        tx.commit()?;
        Ok(found)
    }

    fn put_report(&self, report: &ReportRecord) -> Result<ReportId, StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO seo_reports (site, audit, text, by, built_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                report.site.0,
                report.audit.0,
                report.text,
                report.by.to_string(),
                report.built_ms,
            ],
        )?;
        Ok(ReportId(conn.last_insert_rowid()))
    }

    fn reports(&self, site: SiteId) -> Result<Vec<ReportRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{REPORT_SELECT} WHERE site = ?1 ORDER BY id DESC");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![site.0], read_report)?;
        rows.map(|r| report_from_sql(r?)).collect()
    }

    fn report(&self, id: ReportId) -> Result<Option<ReportRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{REPORT_SELECT} WHERE id = ?1");
        conn.query_row(&sql, params![id.0], read_report)
            .optional()?
            .map(report_from_sql)
            .transpose()
    }

    fn prune_reports(&self, site: SiteId, keep: u32) -> Result<u32, StoreError> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "DELETE FROM seo_reports WHERE site = ?1 AND id NOT IN \
             (SELECT id FROM seo_reports WHERE site = ?1 ORDER BY id DESC LIMIT ?2)",
            params![site.0, keep],
        )?;
        u32::try_from(changed).map_err(|_| invalid_data("seo_reports.pruned"))
    }

    fn upsert_workflow(&self, workflow: &WorkflowUpsert) -> Result<WorkflowRecord, StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO workflows \
             (project, slug, name, hash, class, touches, triggers, valid, by, saved_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
             ON CONFLICT(project, slug) DO UPDATE SET \
             name = excluded.name, class = excluded.class, touches = excluded.touches, \
             triggers = excluded.triggers, valid = excluded.valid, by = excluded.by, \
             saved_ms = excluded.saved_ms, \
             enabled = CASE WHEN workflows.hash = excluded.hash AND excluded.valid = 1 \
             THEN workflows.enabled ELSE 0 END, \
             hash = excluded.hash",
            params![
                workflow.project.0,
                workflow.slug.as_str(),
                workflow.name,
                workflow.hash,
                enum_text(&workflow.class, "workflows.class")?,
                serde_json::to_string(&workflow.touches)?,
                serde_json::to_string(&workflow.triggers)?,
                workflow.valid,
                workflow.by.to_string(),
                workflow.saved_ms,
            ],
        )?;
        let sql = format!("{WORKFLOW_SELECT} WHERE project = ?1 AND slug = ?2");
        conn.query_row(
            &sql,
            params![workflow.project.0, workflow.slug.as_str()],
            read_workflow,
        )
        .map_err(StoreError::from)
        .and_then(workflow_from_sql)
    }

    fn workflows(&self, project: ProjectId) -> Result<Vec<WorkflowRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{WORKFLOW_SELECT} WHERE project = ?1 ORDER BY slug");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![project.0], read_workflow)?;
        rows.map(|r| workflow_from_sql(r?)).collect()
    }

    fn workflow(
        &self,
        project: ProjectId,
        slug: &wf::WorkflowSlug,
    ) -> Result<Option<WorkflowRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{WORKFLOW_SELECT} WHERE project = ?1 AND slug = ?2");
        conn.query_row(&sql, params![project.0, slug.as_str()], read_workflow)
            .optional()?
            .map(workflow_from_sql)
            .transpose()
    }

    fn enabled_workflows(&self) -> Result<Vec<WorkflowRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!(
            "{WORKFLOW_SELECT} WHERE enabled = 1 AND valid = 1 AND approved_hash = hash \
             ORDER BY project, slug"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([], read_workflow)?;
        rows.map(|r| workflow_from_sql(r?)).collect()
    }

    fn enable_workflow(
        &self,
        id: wf::WorkflowId,
        approved_hash: &str,
        hook_token_sha: Option<String>,
        at_ms: UnixMs,
    ) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE workflows SET enabled = 1, approved_hash = ?2, approved_ms = ?3, \
             hook_token_sha = COALESCE(?4, hook_token_sha) \
             WHERE id = ?1 AND hash = ?2 AND valid = 1",
            params![id.0, approved_hash, at_ms, hook_token_sha],
        )? > 0)
    }

    fn disable_workflow(&self, id: wf::WorkflowId) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE workflows SET enabled = 0 WHERE id = ?1",
            params![id.0],
        )? > 0)
    }

    fn delete_workflow(&self, id: wf::WorkflowId) -> Result<u32, StoreError> {
        let conn = self.lock()?;
        let runs: i64 = conn.query_row(
            "SELECT COUNT(*) FROM workflow_runs WHERE workflow = ?1",
            params![id.0],
            |r| r.get(0),
        )?;
        if conn.execute("DELETE FROM workflows WHERE id = ?1", params![id.0])? == 0 {
            return Err(StoreError::NotFound("workflow"));
        }
        to_u32(runs, "workflow_runs.count")
    }

    fn put_workflow_run(&self, run: &NewRun) -> Result<WorkflowRunRecord, StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let n: i64 = tx.query_row(
            "SELECT COALESCE(MAX(n), 0) + 1 FROM workflow_runs WHERE workflow = ?1",
            params![run.workflow.0],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO workflow_runs \
             (workflow, n, trigger, note, by, state, hash, inputs, started_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                run.workflow.0,
                n,
                run.trigger.as_str(),
                run.note,
                run.by.to_string(),
                run.state.as_str(),
                run.hash,
                serde_json::to_string(&run.inputs)?,
                run.started_ms,
            ],
        )?;
        let id = tx.last_insert_rowid();
        let sql = format!("{WF_RUN_SELECT} WHERE id = ?1");
        let record = tx.query_row(&sql, params![id], read_workflow_run)?;
        tx.commit()?;
        workflow_run_from_sql(record)
    }

    fn run(
        &self,
        workflow: wf::WorkflowId,
        n: wf::RunNo,
    ) -> Result<Option<WorkflowRunRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{WF_RUN_SELECT} WHERE workflow = ?1 AND n = ?2");
        conn.query_row(&sql, params![workflow.0, n.0], read_workflow_run)
            .optional()?
            .map(workflow_run_from_sql)
            .transpose()
    }

    fn workflow_runs(
        &self,
        workflow: wf::WorkflowId,
        before: Option<wf::RunNo>,
        limit: u32,
    ) -> Result<Vec<WorkflowRunRecord>, StoreError> {
        let conn = self.lock()?;
        let sql =
            format!("{WF_RUN_SELECT} WHERE workflow = ?1 AND n < ?2 ORDER BY n DESC LIMIT ?3");
        let before = before.map_or(i64::MAX, |n| i64::from(n.0));
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![workflow.0, before, limit], read_workflow_run)?;
        rows.map(|r| workflow_run_from_sql(r?)).collect()
    }

    fn active_run(
        &self,
        workflow: wf::WorkflowId,
    ) -> Result<Option<WorkflowRunRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!(
            "{WF_RUN_SELECT} WHERE workflow = ?1 AND state IN ('running', 'waiting') \
             ORDER BY n DESC LIMIT 1"
        );
        conn.query_row(&sql, params![workflow.0], read_workflow_run)
            .optional()?
            .map(workflow_run_from_sql)
            .transpose()
    }

    fn update_run(&self, id: RunRowId, update: &RunUpdate) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE workflow_runs SET state = COALESCE(?2, state), \
             session = COALESCE(?3, session), failed_step = COALESCE(?4, failed_step), \
             error = COALESCE(?5, error), finished_ms = COALESCE(?6, finished_ms) \
             WHERE id = ?1",
            params![
                id.0,
                update.state.map(wf::RunState::as_str),
                update.session.map(|session| session.0),
                update.failed_step.as_ref().map(wf::StepId::as_str),
                update.error,
                update.finished_ms,
            ],
        )? > 0)
    }

    fn put_steps(&self, run: RunRowId, steps: &[NewStep]) -> Result<Vec<StepRowId>, StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let mut ids = Vec::with_capacity(steps.len());
        for step in steps {
            tx.execute(
                "INSERT INTO workflow_steps (run, idx, phase, step, kind, state) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    run.0,
                    step.idx,
                    step.phase.as_str(),
                    step.step.as_str(),
                    step.kind.as_str(),
                    step.state.as_str(),
                ],
            )?;
            ids.push(StepRowId(tx.last_insert_rowid()));
        }
        tx.commit()?;
        Ok(ids)
    }

    fn update_step(&self, id: StepRowId, update: &StepUpdate) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE workflow_steps SET state = COALESCE(?2, state), note = COALESCE(?3, note), \
             decided_by = COALESCE(?4, decided_by), started_ms = COALESCE(?5, started_ms), \
             finished_ms = COALESCE(?6, finished_ms) WHERE id = ?1",
            params![
                id.0,
                update.state.map(wf::StepState::as_str),
                update.note,
                update.decided_by.map(|by| by.to_string()),
                update.started_ms,
                update.finished_ms,
            ],
        )? > 0)
    }

    fn set_step_log(&self, id: StepRowId, log: &str) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE workflow_steps SET log = ?2 WHERE id = ?1",
            params![id.0, log_tail(log)],
        )? > 0)
    }

    fn steps(&self, run: RunRowId) -> Result<Vec<WorkflowStepRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!(
            "{STEP_SELECT} WHERE run = ?1 ORDER BY CASE phase WHEN 'main' THEN 0 ELSE 1 END, idx"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![run.0], read_workflow_step)?;
        rows.map(|r| workflow_step_from_sql(r?)).collect()
    }

    fn fail_unfinished_runs(&self, reason: &str, at_ms: UnixMs) -> Result<u32, StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE workflow_steps SET state = 'failed', finished_ms = ?1 \
             WHERE state IN ('running', 'waiting') AND run IN \
             (SELECT id FROM workflow_runs WHERE state IN ('running', 'waiting'))",
            params![at_ms],
        )?;
        let changed = tx.execute(
            "UPDATE workflow_runs SET state = 'failed', error = ?1, finished_ms = ?2 \
             WHERE state IN ('running', 'waiting')",
            params![reason, at_ms],
        )?;
        tx.commit()?;
        u32::try_from(changed).map_err(|_| invalid_data("workflow_runs.failed"))
    }

    fn prune_runs(&self, workflow: wf::WorkflowId, keep: u32) -> Result<u32, StoreError> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "DELETE FROM workflow_runs WHERE workflow = ?1 \
             AND state NOT IN ('running', 'waiting') AND id NOT IN \
             (SELECT id FROM workflow_runs WHERE workflow = ?1 ORDER BY n DESC LIMIT ?2)",
            params![workflow.0, keep],
        )?;
        u32::try_from(changed).map_err(|_| invalid_data("workflow_runs.pruned"))
    }

    fn remote_config(&self) -> Result<RemoteConfig, StoreError> {
        let conn = self.lock()?;
        let row = conn
            .query_row(
                "SELECT mode, interface, hosts, port, abilities, files, token_days \
                 FROM remote_config WHERE id = 1",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, i64>(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((mode, interface, hosts, port, abilities, files, token_days)) = row else {
            return Ok(RemoteConfig::default());
        };
        Ok(RemoteConfig {
            mode: mode
                .parse()
                .map_err(|_| invalid_data("remote_config.mode"))?,
            interface,
            hosts: serde_json::from_str(&hosts)?,
            port: u16::try_from(port).map_err(|_| invalid_data("remote_config.port"))?,
            abilities: serde_json::from_str(&abilities)?,
            files: files
                .parse()
                .map_err(|_| invalid_data("remote_config.files"))?,
            token_days: u16::try_from(token_days)
                .map_err(|_| invalid_data("remote_config.token_days"))?,
        })
    }

    fn set_remote_config(&self, config: &RemoteConfig) -> Result<(), StoreError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO remote_config \
             (id, mode, interface, hosts, port, abilities, files, token_days, updated_ms) \
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
             ON CONFLICT(id) DO UPDATE SET mode = excluded.mode, \
             interface = excluded.interface, hosts = excluded.hosts, port = excluded.port, \
             abilities = excluded.abilities, files = excluded.files, \
             token_days = excluded.token_days, updated_ms = excluded.updated_ms",
            params![
                config.mode.as_str(),
                config.interface,
                serde_json::to_string(&config.hosts)?,
                config.port,
                serde_json::to_string(&config.abilities)?,
                config.files.as_str(),
                config.token_days,
                now_ms(),
            ],
        )?;
        Ok(())
    }

    fn add_device(&self, device: &NewDevice) -> Result<DeviceRecord, StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let live: i64 = tx.query_row(
            "SELECT COUNT(*) FROM remote_devices WHERE revoked_ms IS NULL AND expires_ms > ?1",
            params![device.paired_ms],
            |r| r.get(0),
        )?;
        if live >= i64::from(MAX_DEVICES) {
            return Err(StoreError::Full {
                what: "paired phones",
                max: u32::from(MAX_DEVICES),
            });
        }
        tx.execute(
            "INSERT INTO remote_devices (name, agent, token_sha, paired_ms, expires_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                device.name,
                device.agent,
                device.token_sha,
                device.paired_ms,
                device.expires_ms
            ],
        )?;
        let id = tx.last_insert_rowid();
        let sql = format!("{DEVICE_SELECT} WHERE id = ?1");
        let record = tx.query_row(&sql, params![id], read_device)?;
        tx.commit()?;
        Ok(record)
    }

    fn device(&self, id: DeviceId) -> Result<Option<DeviceRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!("{DEVICE_SELECT} WHERE id = ?1");
        Ok(conn
            .query_row(&sql, params![id.0], read_device)
            .optional()?)
    }

    fn devices(&self) -> Result<Vec<DeviceRecord>, StoreError> {
        let conn = self.lock()?;
        let sql = format!(
            "{DEVICE_SELECT} ORDER BY (revoked_ms IS NOT NULL OR expires_ms <= ?1), \
             paired_ms DESC, id DESC"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![now_ms()], read_device)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn touch_device(&self, id: DeviceId, now_ms: UnixMs) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE remote_devices SET last_seen_ms = ?2 WHERE id = ?1 AND revoked_ms IS NULL",
            params![id.0, now_ms],
        )? > 0)
    }

    fn revoke_device(&self, id: DeviceId, now_ms: UnixMs) -> Result<bool, StoreError> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE remote_devices SET revoked_ms = ?2 WHERE id = ?1 AND revoked_ms IS NULL",
            params![id.0, now_ms],
        )? > 0)
    }

    fn prune_devices(&self, now_ms: UnixMs) -> Result<u32, StoreError> {
        let conn = self.lock()?;
        let cutoff = now_ms.saturating_sub(DEVICE_KEEP_MS);
        let changed = conn.execute(
            "DELETE FROM remote_devices WHERE revoked_ms < ?1 OR expires_ms < ?1",
            params![cutoff],
        )?;
        u32::try_from(changed).map_err(|_| invalid_data("remote_devices.pruned"))
    }
}

const DEVICE_KEEP_MS: UnixMs = 30 * 24 * 60 * 60 * 1000;

const DEVICE_SELECT: &str = "SELECT id, name, agent, token_sha, paired_ms, expires_ms, \
     last_seen_ms, revoked_ms FROM remote_devices";

fn read_device(r: &rusqlite::Row<'_>) -> rusqlite::Result<DeviceRecord> {
    Ok(DeviceRecord {
        id: DeviceId(r.get(0)?),
        name: r.get(1)?,
        agent: r.get(2)?,
        token_sha: r.get(3)?,
        paired_ms: r.get(4)?,
        expires_ms: r.get(5)?,
        last_seen_ms: r.get(6)?,
        revoked_ms: r.get(7)?,
    })
}

fn log_tail(log: &str) -> &str {
    let mut start = log.len().saturating_sub(wf::LOG_TAIL);
    while !log.is_char_boundary(start) {
        start += 1;
    }
    &log[start..]
}

const WORKFLOW_SELECT: &str = "SELECT id, project, slug, name, hash, class, touches, triggers, \
     valid, enabled, approved_hash, approved_ms, hook_token_sha, by, saved_ms FROM workflows";

type WorkflowSqlRow = (
    (i64, i64, String, String, String, String, String, String),
    (
        bool,
        bool,
        Option<String>,
        Option<i64>,
        Option<String>,
        String,
        i64,
    ),
);

fn read_workflow(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkflowSqlRow> {
    Ok((
        (
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
            r.get(7)?,
        ),
        (
            r.get(8)?,
            r.get(9)?,
            r.get(10)?,
            r.get(11)?,
            r.get(12)?,
            r.get(13)?,
            r.get(14)?,
        ),
    ))
}

fn workflow_from_sql(
    (
        (id, project, slug, name, hash, class, touches, triggers),
        (valid, enabled, approved_hash, approved_ms, hook_token_sha, by, saved_ms),
    ): WorkflowSqlRow,
) -> Result<WorkflowRecord, StoreError> {
    Ok(WorkflowRecord {
        id: wf::WorkflowId(id),
        project: ProjectId(project),
        slug: wf::WorkflowSlug::try_from(slug).map_err(|_| invalid_data("workflows.slug"))?,
        name,
        hash,
        class: parse_enum_text(&class, "workflows.class")?,
        touches: parse_json(&touches, "workflows.touches")?,
        triggers: parse_json(&triggers, "workflows.triggers")?,
        valid,
        enabled,
        approved_hash,
        approved_ms,
        hook_token_sha,
        by: parse_text(&by, "workflows.by")?,
        saved_ms,
    })
}

const WF_RUN_SELECT: &str = "SELECT id, workflow, n, trigger, note, by, state, hash, inputs, \
     session, failed_step, error, started_ms, finished_ms FROM workflow_runs";

type WorkflowRunSqlRow = (
    (i64, i64, i64, String, String, String, String),
    (
        String,
        String,
        Option<i64>,
        Option<String>,
        Option<String>,
        i64,
        Option<i64>,
    ),
);

fn read_workflow_run(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkflowRunSqlRow> {
    Ok((
        (
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
        ),
        (
            r.get(7)?,
            r.get(8)?,
            r.get(9)?,
            r.get(10)?,
            r.get(11)?,
            r.get(12)?,
            r.get(13)?,
        ),
    ))
}

fn workflow_run_from_sql(
    (
        (id, workflow, n, trigger, note, by, state),
        (hash, inputs, session, failed_step, error, started_ms, finished_ms),
    ): WorkflowRunSqlRow,
) -> Result<WorkflowRunRecord, StoreError> {
    Ok(WorkflowRunRecord {
        id: RunRowId(id),
        workflow: wf::WorkflowId(workflow),
        n: wf::RunNo(to_u32(n, "workflow_runs.n")?),
        trigger: parse_text(&trigger, "workflow_runs.trigger")?,
        note,
        by: parse_text(&by, "workflow_runs.by")?,
        state: parse_text(&state, "workflow_runs.state")?,
        hash,
        inputs: parse_json(&inputs, "workflow_runs.inputs")?,
        session: session.map(SessionId),
        failed_step: failed_step
            .map(|step| {
                wf::StepId::try_from(step).map_err(|_| invalid_data("workflow_runs.failed_step"))
            })
            .transpose()?,
        error,
        started_ms,
        finished_ms,
    })
}

const STEP_SELECT: &str = "SELECT id, run, idx, phase, step, kind, state, note, log, decided_by, \
     started_ms, finished_ms FROM workflow_steps";

type WorkflowStepSqlRow = (
    (i64, i64, i64, String, String, String),
    (
        String,
        String,
        String,
        Option<String>,
        Option<i64>,
        Option<i64>,
    ),
);

fn read_workflow_step(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkflowStepSqlRow> {
    Ok((
        (
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
        ),
        (
            r.get(6)?,
            r.get(7)?,
            r.get(8)?,
            r.get(9)?,
            r.get(10)?,
            r.get(11)?,
        ),
    ))
}

fn workflow_step_from_sql(
    (
        (id, run, idx, phase, step, kind),
        (state, note, log, decided_by, started_ms, finished_ms),
    ): WorkflowStepSqlRow,
) -> Result<WorkflowStepRecord, StoreError> {
    Ok(WorkflowStepRecord {
        id: StepRowId(id),
        run: RunRowId(run),
        idx: to_u32(idx, "workflow_steps.idx")?,
        phase: parse_text(&phase, "workflow_steps.phase")?,
        step: wf::StepId::try_from(step).map_err(|_| invalid_data("workflow_steps.step"))?,
        kind: parse_text(&kind, "workflow_steps.kind")?,
        state: parse_text(&state, "workflow_steps.state")?,
        note,
        log,
        decided_by: decided_by
            .map(|by| parse_text(&by, "workflow_steps.decided_by"))
            .transpose()?,
        started_ms,
        finished_ms,
    })
}

fn to_u32(value: i64, field: &str) -> Result<u32, StoreError> {
    u32::try_from(value).map_err(|_| invalid_data(field))
}

fn to_u8(value: i64, field: &str) -> Result<u8, StoreError> {
    u8::try_from(value).map_err(|_| invalid_data(field))
}

const SITE_SELECT: &str = "SELECT id, origin, name, project, by, added_ms FROM seo_sites";

type SiteSqlRow = (i64, String, String, Option<i64>, String, UnixMs);

fn read_site(r: &rusqlite::Row<'_>) -> rusqlite::Result<SiteSqlRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
    ))
}

fn site_from_sql(
    (id, origin, name, project, by, added_ms): SiteSqlRow,
) -> Result<SiteRecord, StoreError> {
    Ok(SiteRecord {
        id: SiteId(id),
        origin,
        name,
        project: project.map(ProjectId),
        by: parse_text(&by, "seo_sites.by")?,
        added_ms,
    })
}

const AUDIT_SELECT: &str = "SELECT id, site, state, by, pages, errors, warnings, notices, robots, \
     sitemap, error, started_ms, finished_ms FROM seo_audits";

type AuditSqlRow = (
    i64,
    i64,
    String,
    String,
    i64,
    i64,
    i64,
    i64,
    String,
    String,
    Option<String>,
    UnixMs,
    Option<UnixMs>,
);

const DEEP_SELECT: &str = "SELECT id, site, state, by, engine, model, project, pages, tokens, \
     error, started_ms, finished_ms FROM seo_deeps";

type DeepSqlRow = (
    (i64, i64, String, String, String, Option<String>),
    (
        i64,
        i64,
        Option<i64>,
        Option<String>,
        UnixMs,
        Option<UnixMs>,
    ),
);

fn read_deep(r: &rusqlite::Row<'_>) -> rusqlite::Result<DeepSqlRow> {
    Ok((
        (
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
        ),
        (
            r.get(6)?,
            r.get(7)?,
            r.get(8)?,
            r.get(9)?,
            r.get(10)?,
            r.get(11)?,
        ),
    ))
}

fn deep_from_sql(
    (
        (id, site, state, by, engine, model),
        (project, pages, tokens, error, started_ms, finished_ms),
    ): DeepSqlRow,
) -> Result<DeepRecord, StoreError> {
    Ok(DeepRecord {
        id: DeepId(id),
        site: SiteId(site),
        state: parse_text(&state, "seo_deeps.state")?,
        by: parse_text(&by, "seo_deeps.by")?,
        engine: parse_json(&engine, "seo_deeps.engine")?,
        model,
        project: ProjectId(project),
        pages: to_u32(pages, "seo_deeps.pages")?,
        tokens: tokens.and_then(|n| u64::try_from(n).ok()),
        error,
        started_ms,
        finished_ms,
    })
}

fn upsert_deep_part(
    conn: &Connection,
    deep: DeepId,
    part: &DeepPartRecord,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT OR REPLACE INTO seo_deep_parts \
         (deep, part, state, score, reason, summary, session, pages_checked) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            deep.0,
            part.part.as_str(),
            part.state.as_str(),
            part.score,
            part.reason,
            part.summary,
            part.session.map(|session| session.0),
            part.pages_checked
        ],
    )?;
    Ok(())
}

fn read_audit(r: &rusqlite::Row<'_>) -> rusqlite::Result<AuditSqlRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
        r.get(9)?,
        r.get(10)?,
        r.get(11)?,
        r.get(12)?,
    ))
}

fn audit_from_sql(
    (
        id,
        site,
        state,
        by,
        pages,
        errors,
        warnings,
        notices,
        robots,
        sitemap,
        error,
        started_ms,
        finished_ms,
    ): AuditSqlRow,
) -> Result<AuditRecord, StoreError> {
    Ok(AuditRecord {
        id: AuditId(id),
        site: SiteId(site),
        state: parse_text(&state, "seo_audits.state")?,
        by: parse_text(&by, "seo_audits.by")?,
        pages: to_u32(pages, "seo_audits.pages")?,
        errors: to_u32(errors, "seo_audits.errors")?,
        warnings: to_u32(warnings, "seo_audits.warnings")?,
        notices: to_u32(notices, "seo_audits.notices")?,
        robots,
        sitemap,
        error,
        started_ms,
        finished_ms,
    })
}

type PageSqlRow = (
    String,
    i64,
    Option<String>,
    Option<i64>,
    i64,
    Option<String>,
    bool,
    i64,
    i64,
    i64,
);

fn read_page(r: &rusqlite::Row<'_>) -> rusqlite::Result<PageSqlRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
        r.get(9)?,
    ))
}

fn page_from_sql(
    (url, status, title, description_chars, h1, canonical, noindex, depth, ms, bytes): PageSqlRow,
) -> Result<PageRecord, StoreError> {
    Ok(PageRecord {
        url,
        status: u16::try_from(status).map_err(|_| invalid_data("seo_pages.status"))?,
        title,
        description_chars: description_chars
            .map(|chars| to_u32(chars, "seo_pages.description_chars"))
            .transpose()?,
        h1: to_u8(h1, "seo_pages.h1")?,
        canonical,
        noindex,
        depth: to_u8(depth, "seo_pages.depth")?,
        ms: to_u32(ms, "seo_pages.ms")?,
        bytes: to_u32(bytes, "seo_pages.bytes")?,
    })
}

const SEO_FINDING_SELECT: &str =
    "SELECT f.id, f.audit, f.site, f.rule, f.severity, f.url, f.detail FROM seo_findings f";

type SeoFindingSqlRow = (i64, i64, i64, String, String, String, String);

fn read_seo_finding(r: &rusqlite::Row<'_>) -> rusqlite::Result<SeoFindingSqlRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
    ))
}

fn seo_finding_from_sql(
    (id, audit, site, rule, severity, url, detail): SeoFindingSqlRow,
) -> Result<SeoFindingRecord, StoreError> {
    Ok(SeoFindingRecord {
        id: SeoFindingId(id),
        audit: AuditId(audit),
        site: SiteId(site),
        rule,
        severity: parse_text(&severity, "seo_findings.severity")?,
        url,
        detail,
    })
}

const KEYWORD_SELECT: &str = "SELECT site, keyword, page, by, added_ms FROM seo_keywords";

type KeywordSqlRow = (i64, String, Option<String>, String, UnixMs);

fn read_keyword(r: &rusqlite::Row<'_>) -> rusqlite::Result<KeywordSqlRow> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
}

fn keyword_from_sql(
    (site, keyword, page, by, added_ms): KeywordSqlRow,
) -> Result<KeywordRecord, StoreError> {
    Ok(KeywordRecord {
        site: SiteId(site),
        keyword,
        page,
        by: parse_text(&by, "seo_keywords.by")?,
        added_ms,
    })
}

const REPORT_SELECT: &str = "SELECT id, site, audit, text, by, built_ms FROM seo_reports";

type ReportSqlRow = (i64, i64, i64, String, String, UnixMs);

fn read_report(r: &rusqlite::Row<'_>) -> rusqlite::Result<ReportSqlRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
    ))
}

fn report_from_sql(
    (id, site, audit, text, by, built_ms): ReportSqlRow,
) -> Result<ReportRecord, StoreError> {
    Ok(ReportRecord {
        id: ReportId(id),
        site: SiteId(site),
        audit: AuditId(audit),
        text,
        by: parse_text(&by, "seo_reports.by")?,
        built_ms,
    })
}

const INVESTIGATION_SELECT: &str = "SELECT id, project, name, target, kind, kind_why, outside, by, \
     created_ms FROM evidence_investigations";

type InvestigationSqlRow = (
    i64,
    i64,
    String,
    String,
    String,
    String,
    bool,
    String,
    UnixMs,
);

fn read_investigation(r: &rusqlite::Row<'_>) -> rusqlite::Result<InvestigationSqlRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
    ))
}

fn investigation_from_sql(
    (id, project, name, target, kind, kind_why, outside, by, created_ms): InvestigationSqlRow,
) -> Result<InvestigationRecord, StoreError> {
    Ok(InvestigationRecord {
        id: InvestigationId(id),
        project: ProjectId(project),
        name,
        target,
        kind: parse_text(&kind, "evidence_investigations.kind")?,
        kind_why,
        outside,
        by: parse_text(&by, "evidence_investigations.by")?,
        created_ms,
    })
}

const RUN_SELECT: &str = "SELECT id, investigation, kind, tool, session, state, error, \
     started_ms, finished_ms FROM evidence_runs";

type RunSqlRow = (
    i64,
    i64,
    String,
    Option<String>,
    Option<i64>,
    String,
    Option<String>,
    UnixMs,
    Option<UnixMs>,
);

fn read_run(r: &rusqlite::Row<'_>) -> rusqlite::Result<RunSqlRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
    ))
}

fn run_from_sql(
    (id, investigation, kind, tool, session, state, error, started_ms, finished_ms): RunSqlRow,
) -> Result<RunRecord, StoreError> {
    Ok(RunRecord {
        id: RunId(id),
        investigation: InvestigationId(investigation),
        kind: parse_text(&kind, "evidence_runs.kind")?,
        tool,
        session: session.map(SessionId),
        state: parse_text(&state, "evidence_runs.state")?,
        error,
        started_ms,
        finished_ms,
    })
}

const ITEM_SELECT: &str =
    "SELECT id, investigation, run, kind, summary, bytes, at_ms FROM evidence_items";

type ItemSqlRow = (i64, i64, i64, String, String, i64, UnixMs);

fn read_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<ItemSqlRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
    ))
}

fn item_from_sql(
    (id, investigation, run, kind, summary, bytes, at_ms): ItemSqlRow,
) -> Result<ItemRecord, StoreError> {
    Ok(ItemRecord {
        id,
        investigation: InvestigationId(investigation),
        run: RunId(run),
        kind: parse_text(&kind, "evidence_items.kind")?,
        summary,
        bytes: to_u64(bytes, "evidence_items.bytes")?,
        at_ms,
    })
}

const FINDING_SELECT: &str = "SELECT f.id, f.investigation, f.kind, f.title, f.what, f.status, \
     f.cites, f.by, f.created_ms, f.changed_ms FROM evidence_findings f";

type FindingSqlRow = (
    i64,
    i64,
    String,
    String,
    String,
    String,
    String,
    String,
    UnixMs,
    UnixMs,
);

fn read_finding(r: &rusqlite::Row<'_>) -> rusqlite::Result<FindingSqlRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
        r.get(9)?,
    ))
}

fn finding_from_sql(
    (id, investigation, kind, title, what, status, cites, by, created_ms, changed_ms): FindingSqlRow,
) -> Result<FindingRecord, StoreError> {
    Ok(FindingRecord {
        id: FindingId(id),
        investigation: InvestigationId(investigation),
        kind: parse_text(&kind, "evidence_findings.kind")?,
        title,
        what,
        status: parse_text(&status, "evidence_findings.status")?,
        cites: cites_from_text(&cites).map_err(|_| invalid_data("evidence_findings.cites"))?,
        by: parse_text(&by, "evidence_findings.by")?,
        created_ms,
        changed_ms,
    })
}

fn parse_text<T: std::str::FromStr>(text: &str, field: &str) -> Result<T, StoreError> {
    text.parse().map_err(|_| invalid_data(field))
}

const ARTIFACT_EDITS_KEPT: i64 = 200;

const ARTIFACT_EDIT_SELECT: &str =
    "SELECT id, project, canvas, board, rev, by, what, tokens, undo, at_ms FROM artifact_edits";

type ArtifactEditSqlRow = (i64, ArtifactEditRecord, i64);

fn read_artifact_edit(r: &rusqlite::Row<'_>) -> rusqlite::Result<ArtifactEditSqlRow> {
    Ok((
        r.get(0)?,
        ArtifactEditRecord {
            id: 0,
            project: ProjectId(r.get(1)?),
            canvas: r.get(2)?,
            board: r.get(3)?,
            rev: 0,
            by: r.get(5)?,
            what: r.get(6)?,
            tokens: r.get(7)?,
            undo: r.get(8)?,
            at_ms: r.get(9)?,
        },
        r.get(4)?,
    ))
}

fn artifact_edit_from_sql(
    (id, mut record, rev): ArtifactEditSqlRow,
) -> Result<ArtifactEditRecord, StoreError> {
    record.id = to_u64(id, "artifact_edits.id")?;
    record.rev = to_u64(rev, "artifact_edits.rev")?;
    Ok(record)
}

fn board_rev(
    conn: &Connection,
    project: ProjectId,
    canvas: &str,
    board: &str,
) -> Result<Option<BoardRev>, StoreError> {
    let found: Option<(i64, String, UnixMs)> = conn
        .query_row(
            "SELECT rev, sha256, changed_ms FROM artifact_boards \
             WHERE project = ?1 AND canvas = ?2 AND board = ?3",
            params![project.0, canvas, board],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    found
        .map(|(rev, sha256, changed_ms)| {
            Ok(BoardRev {
                rev: to_u64(rev, "artifact_boards.rev")?,
                sha256,
                changed_ms,
            })
        })
        .transpose()
}

const PLUGIN_SELECT: &str = "SELECT id, version, folder, manifest_json, manifest_sha256, source, \
     signer, enabled, previous_json, installed_ms, updated_ms, rev FROM plugins";

type PluginSqlRow = (PluginRecord, i64);

fn read_plugin(r: &rusqlite::Row<'_>) -> rusqlite::Result<PluginSqlRow> {
    Ok((
        PluginRecord {
            id: r.get(0)?,
            version: r.get(1)?,
            folder: r.get(2)?,
            manifest_json: r.get(3)?,
            manifest_sha256: r.get(4)?,
            source: r.get(5)?,
            signer: r.get(6)?,
            enabled: r.get(7)?,
            previous_json: r.get(8)?,
            installed_ms: r.get(9)?,
            updated_ms: r.get(10)?,
            rev: 0,
        },
        r.get(11)?,
    ))
}

fn plugin_from_sql((mut record, rev): PluginSqlRow) -> Result<PluginRecord, StoreError> {
    record.rev = to_u64(rev, "plugins.rev")?;
    Ok(record)
}

fn upsert_grants(
    conn: &Connection,
    plugin: &str,
    grants: &[(String, GrantState)],
    at_ms: UnixMs,
) -> Result<(), StoreError> {
    for (key, state) in grants {
        conn.execute(
            "INSERT INTO plugin_grants (plugin, key, state, changed_ms) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(plugin, key) DO UPDATE SET \
             changed_ms = CASE WHEN state = excluded.state THEN changed_ms \
             ELSE excluded.changed_ms END, state = excluded.state",
            params![plugin, key, state.as_str(), at_ms],
        )?;
    }
    Ok(())
}

const PLANNER_SELECT: &str = "SELECT c.session_id, s.project_id, c.rank, c.queued_brief, \
     c.created_by, c.claimed_ms, c.done_ms, c.done_by, c.removed_ms \
     FROM planner_cards c JOIN sessions s ON s.id = c.session_id";

fn read_planner_card(r: &rusqlite::Row<'_>) -> rusqlite::Result<PlannerCardRecord> {
    Ok(PlannerCardRecord {
        session: SessionId(r.get(0)?),
        project: ProjectId(r.get(1)?),
        rank: r.get(2)?,
        queued_brief: r.get(3)?,
        created_by: r.get(4)?,
        claimed_ms: r.get(5)?,
        done_ms: r.get(6)?,
        done_by: r.get(7)?,
        removed_ms: r.get(8)?,
    })
}

const MCP_SELECT: &str = "SELECT name, doc_json, origin, enabled, reason, test_json, \
     created_ms, updated_ms, rev FROM mcp_servers";

type McpSqlRow = (McpServerRecord, i64);

fn read_mcp_server(r: &rusqlite::Row<'_>) -> rusqlite::Result<McpSqlRow> {
    Ok((
        McpServerRecord {
            name: r.get(0)?,
            doc_json: r.get(1)?,
            origin: r.get(2)?,
            enabled: r.get(3)?,
            reason: r.get(4)?,
            test_json: r.get(5)?,
            created_ms: r.get(6)?,
            updated_ms: r.get(7)?,
            rev: 0,
        },
        r.get(8)?,
    ))
}

fn mcp_from_sql((mut record, rev): McpSqlRow) -> Result<McpServerRecord, StoreError> {
    record.rev = to_u64(rev, "mcp_servers.rev")?;
    Ok(record)
}

fn current_rev(
    conn: &Connection,
    table: &str,
    key_column: &str,
    key: &str,
) -> Result<Option<u64>, StoreError> {
    let sql = format!("SELECT rev FROM {table} WHERE {key_column} = ?1");
    let rev: Option<i64> = conn
        .query_row(&sql, params![key], |r| r.get(0))
        .optional()?;
    rev.map(|v| to_u64(v, "rev")).transpose()
}

fn seed_by_session(conn: &Connection, session: SessionId) -> Result<Option<SeedRow>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT seed, fresh, then_prompt FROM session_seeds WHERE session_id = ?1",
            params![session.0],
            |r| Ok((r.get(0)?, r.get::<_, bool>(1)?, r.get(2)?)),
        )
        .optional()?)
}
