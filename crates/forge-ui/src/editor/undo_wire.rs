use std::time::Instant;

use ropey::Rope;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::document::{
    EditKind, EditRecord, HistoryInner, HistoryRepr, UNDO_COALESCE, UndoHistory,
};

pub const HISTORY_FORMAT: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditOp {
    pub at: usize,
    pub removed: String,
    pub inserted: String,
    pub kind: u8,
    pub cursor_after: usize,
    pub before_revision: u64,
    pub after_revision: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompactHistory {
    pub version: u32,
    pub text_hash: u64,
    pub revision: u64,
    pub saved_revision: u64,
    pub undo: Vec<EditOp>,
    pub redo: Vec<EditOp>,
}

fn kind_code(kind: EditKind) -> u8 {
    match kind {
        EditKind::Insert => 0,
        EditKind::Delete => 1,
        EditKind::Replace => 2,
    }
}

fn kind_from(code: u8) -> Option<EditKind> {
    match code {
        0 => Some(EditKind::Insert),
        1 => Some(EditKind::Delete),
        2 => Some(EditKind::Replace),
        _ => None,
    }
}

pub fn text_hash(text: &Rope) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for chunk in text.chunks() {
        for byte in chunk.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn compact_op(record: &EditRecord) -> EditOp {
    let at = record.cursor_before;
    let removed = record
        .before
        .slice(at..(at + record.removed_chars).min(record.before.len_chars()))
        .to_string();
    let inserted = record
        .after
        .slice(at.min(record.after.len_chars())..record.end_char.min(record.after.len_chars()))
        .to_string();
    EditOp {
        at,
        removed,
        inserted,
        kind: kind_code(record.kind),
        cursor_after: record.cursor_after,
        before_revision: record.before_revision,
        after_revision: record.after_revision,
    }
}

impl CompactHistory {
    pub(super) fn from_live(inner: &HistoryInner) -> Self {
        Self {
            version: HISTORY_FORMAT,
            text_hash: text_hash(&inner.text),
            revision: inner.revision,
            saved_revision: inner.saved_revision,
            undo: inner.undo.iter().map(compact_op).collect(),
            redo: inner.redo.iter().map(compact_op).collect(),
        }
    }

    pub fn cost(&self) -> usize {
        self.undo
            .iter()
            .chain(&self.redo)
            .map(|op| op.removed.len() + op.inserted.len())
            .sum()
    }

    pub(super) fn expand(&self, text: &Rope) -> Option<(Vec<EditRecord>, Vec<EditRecord>)> {
        if self.version != HISTORY_FORMAT || self.text_hash != text_hash(text) {
            return None;
        }
        let quiet = Instant::now()
            .checked_sub(UNDO_COALESCE * 2)
            .unwrap_or_else(Instant::now);
        let mut redo = Vec::with_capacity(self.redo.len());
        let mut current = text.clone();
        for op in self.redo.iter().rev() {
            let before = current;
            let after = apply(&before, op.at, op.removed.chars().count(), &op.inserted)?;
            redo.push(record(op, before, after.clone(), quiet)?);
            current = after;
        }
        redo.reverse();
        let mut undo = Vec::with_capacity(self.undo.len());
        let mut current = text.clone();
        for op in self.undo.iter().rev() {
            let after = current;
            let before = apply(&after, op.at, op.inserted.chars().count(), &op.removed)?;
            undo.push(record(op, before.clone(), after, quiet)?);
            current = before;
        }
        undo.reverse();
        Some((undo, redo))
    }
}

fn apply(text: &Rope, at: usize, remove: usize, insert: &str) -> Option<Rope> {
    let end = at.checked_add(remove)?;
    if end > text.len_chars() {
        return None;
    }
    let mut next = text.clone();
    next.remove(at..end);
    next.insert(at, insert);
    Some(next)
}

fn record(op: &EditOp, before: Rope, after: Rope, at: Instant) -> Option<EditRecord> {
    Some(EditRecord {
        before,
        after,
        before_revision: op.before_revision,
        after_revision: op.after_revision,
        cursor_before: op.at,
        cursor_after: op.cursor_after,
        kind: kind_from(op.kind)?,
        end_char: op.at + op.inserted.chars().count(),
        at,
        touched: op.removed.len() + op.inserted.len(),
        removed_chars: op.removed.chars().count(),
    })
}

impl Serialize for UndoHistory {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.0 {
            HistoryRepr::Live(inner) => CompactHistory::from_live(inner).serialize(serializer),
            HistoryRepr::Compact(compact) => compact.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for UndoHistory {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        CompactHistory::deserialize(deserializer)
            .map(|compact| UndoHistory(HistoryRepr::Compact(std::sync::Arc::new(compact))))
    }
}

pub fn lenient_history<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<UndoHistory>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value::<UndoHistory>(value).ok()))
}
