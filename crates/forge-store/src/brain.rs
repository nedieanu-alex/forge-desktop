//! SQL of the brain: lessons, the changes to them, who was given which, and the reports.

use forge_core::brain::{
    BrainScope, Change, GIVEN_KEPT_MS, Lesson, LessonId, LessonState, Outcome, WRONG_OFF,
};
use forge_core::{SessionId, UnixMs};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::StoreError;

const CHANGES_KEPT: usize = 200;
const COLUMNS: &str = "id, given, helped, wrong, used_ms, doc_json";

fn json<T: serde::Serialize>(value: &T) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|err| StoreError::InvalidData(err.to_string()))
}

fn parse<T: serde::de::DeserializeOwned>(doc: &str) -> Result<T, StoreError> {
    serde_json::from_str(doc).map_err(|err| StoreError::InvalidData(format!("brain row: {err}")))
}

type Raw = (i64, u32, u32, u32, i64, String);

fn raw(row: &Row<'_>) -> rusqlite::Result<Raw> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}

fn lesson_of((id, given, helped, wrong, used_ms, doc): Raw) -> Result<Lesson, StoreError> {
    let mut lesson: Lesson = parse(&doc)?;
    lesson.id = LessonId(id);
    lesson.given = given;
    lesson.helped = helped;
    lesson.wrong = wrong;
    lesson.used_ms = used_ms;
    Ok(lesson)
}

fn project_of(scope: BrainScope) -> Option<i64> {
    scope.project().map(|project| project.0)
}

pub(crate) fn lesson(conn: &Connection, id: LessonId) -> Result<Option<Lesson>, StoreError> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM brain_lessons WHERE id = ?1"),
        params![id.0],
        raw,
    )
    .optional()?
    .map(lesson_of)
    .transpose()
}

pub(crate) fn lessons(conn: &Connection, scope: BrainScope) -> Result<Vec<Lesson>, StoreError> {
    let mut query = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM brain_lessons WHERE project_id IS ?1 ORDER BY id"
    ))?;
    let rows = query.query_map(params![project_of(scope)], raw)?;
    rows.map(|row| lesson_of(row?)).collect()
}

pub(crate) fn insert(conn: &Connection, lesson: &Lesson) -> Result<LessonId, StoreError> {
    conn.execute(
        "INSERT INTO brain_lessons (project_id, used_ms, doc_json) VALUES (?1, ?2, ?3)",
        params![project_of(lesson.scope), lesson.used_ms, json(lesson)?],
    )?;
    Ok(LessonId(conn.last_insert_rowid()))
}

/// Everything but the counters, which only giving and reporting move.
pub(crate) fn update(conn: &Connection, lesson: &Lesson) -> Result<(), StoreError> {
    let changed = conn.execute(
        "UPDATE brain_lessons SET used_ms = ?2, doc_json = ?3 WHERE id = ?1",
        params![lesson.id.0, lesson.used_ms, json(lesson)?],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound("lesson"));
    }
    Ok(())
}

pub(crate) fn forgive(conn: &Connection, id: LessonId) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE brain_lessons SET wrong = 0 WHERE id = ?1",
        params![id.0],
    )?;
    Ok(())
}

fn trim(conn: &Connection, now: UnixMs) -> Result<(), StoreError> {
    for table in ["brain_given", "brain_reports"] {
        conn.execute(
            &format!("DELETE FROM {table} WHERE at_ms < ?1"),
            params![now.saturating_sub(GIVEN_KEPT_MS)],
        )?;
    }
    Ok(())
}

pub(crate) fn delete(conn: &Connection, id: LessonId) -> Result<(), StoreError> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM brain_lessons WHERE id = ?1", params![id.0])?;
    for table in ["brain_changes", "brain_given", "brain_reports"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE lesson_id = ?1"),
            params![id.0],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn log(conn: &Connection, change: &Change) -> Result<(), StoreError> {
    let project = project_of(change.scope);
    conn.execute(
        "INSERT INTO brain_changes (lesson_id, project_id, at_ms, doc_json) \
         VALUES (?1, ?2, ?3, ?4)",
        params![change.lesson.0, project, change.at_ms, json(change)?],
    )?;
    conn.execute(
        "DELETE FROM brain_changes WHERE project_id IS ?1 AND id <= \
         (SELECT id FROM brain_changes WHERE project_id IS ?1 ORDER BY id DESC LIMIT 1 OFFSET ?2)",
        params![project, CHANGES_KEPT as i64],
    )?;
    Ok(())
}

pub(crate) fn changes(
    conn: &Connection,
    scope: BrainScope,
    limit: usize,
) -> Result<Vec<Change>, StoreError> {
    let mut query = conn.prepare(
        "SELECT id, doc_json FROM brain_changes WHERE project_id IS ?1 ORDER BY id DESC LIMIT ?2",
    )?;
    let rows = query.query_map(params![project_of(scope), limit as i64], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.map(|row| {
        let (id, doc) = row?;
        let mut change: Change = parse(&doc)?;
        change.id = id;
        Ok(change)
    })
    .collect()
}

pub(crate) fn give(
    conn: &Connection,
    session: SessionId,
    turn: u32,
    ids: &[LessonId],
    at_ms: UnixMs,
) -> Result<(), StoreError> {
    let tx = conn.unchecked_transaction()?;
    for id in ids {
        let added = tx.execute(
            "INSERT OR IGNORE INTO brain_given (lesson_id, session_id, turn, at_ms) \
             VALUES (?1, ?2, ?3, ?4)",
            params![id.0, session.0, turn, at_ms],
        )?;
        if added > 0 {
            tx.execute(
                "UPDATE brain_lessons SET given = given + 1, used_ms = ?2 WHERE id = ?1",
                params![id.0, at_ms],
            )?;
        }
    }
    trim(&tx, at_ms)?;
    tx.commit()?;
    Ok(())
}

/// What this session was given in turn `from` and after.
pub(crate) fn given(
    conn: &Connection,
    session: SessionId,
    from: u32,
) -> Result<Vec<LessonId>, StoreError> {
    let mut query = conn.prepare(
        "SELECT DISTINCT lesson_id FROM brain_given WHERE session_id = ?1 AND turn >= ?2",
    )?;
    let rows = query.query_map(params![session.0, from], |row| row.get(0).map(LessonId))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Count one report per lesson and turn; a second wrong one switches the lesson off.
/// `None` when the lesson is gone or this turn already reported it.
pub(crate) fn report(
    conn: &Connection,
    id: LessonId,
    session: SessionId,
    turn: u32,
    outcome: Outcome,
    at_ms: UnixMs,
) -> Result<Option<Lesson>, StoreError> {
    let tx = conn.unchecked_transaction()?;
    let Some(mut held) = lesson(&tx, id)? else {
        return Ok(None);
    };
    let helped = outcome == Outcome::Helped;
    let added = tx.execute(
        "INSERT OR IGNORE INTO brain_reports (lesson_id, session_id, turn, helped, at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id.0, session.0, turn, helped, at_ms],
    )?;
    if added == 0 {
        return Ok(None);
    }
    if helped {
        held.helped = held.helped.saturating_add(1);
    } else {
        held.wrong = held.wrong.saturating_add(1);
    }
    if !helped && held.wrong >= WRONG_OFF {
        held.state = LessonState::Off;
        held.updated_ms = at_ms;
    }
    tx.execute(
        "UPDATE brain_lessons SET helped = ?2, wrong = ?3, doc_json = ?4 WHERE id = ?1",
        params![id.0, held.helped, held.wrong, json(&held)?],
    )?;
    tx.commit()?;
    Ok(Some(held))
}

/// Times given and times helped since `since`, over the lessons of one scope.
pub(crate) fn totals(
    conn: &Connection,
    scope: BrainScope,
    since: UnixMs,
) -> Result<(u32, u32), StoreError> {
    let count =
        |sql: &str| conn.query_row(sql, params![project_of(scope), since], |row| row.get(0));
    let given = count(
        "SELECT COUNT(*) FROM brain_given g JOIN brain_lessons l ON l.id = g.lesson_id \
         WHERE l.project_id IS ?1 AND g.at_ms >= ?2",
    )?;
    let helped = count(
        "SELECT COUNT(*) FROM brain_reports r JOIN brain_lessons l ON l.id = r.lesson_id \
         WHERE l.project_id IS ?1 AND r.helped = 1 AND r.at_ms >= ?2",
    )?;
    Ok((given, helped))
}
