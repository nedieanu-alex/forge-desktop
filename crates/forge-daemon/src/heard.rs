use std::collections::HashMap;

use forge_core::SessionId;
use forge_core::surface::sessions::SESSION_SEND;
use serde_json::Value;

const MARKS_KEPT: usize = 256;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Heard {
    first: Option<u64>,
    areas: HashMap<String, u64>,
    sent: HashMap<SessionId, u64>,
    marks: HashMap<(&'static str, Option<SessionId>), u64>,
}

fn area(id: &str) -> &str {
    id.split('.').next().unwrap_or(id)
}

impl Heard {
    pub(crate) fn acted(&mut self, action: &str, input: &Value, before: u64) {
        self.first.get_or_insert(before);
        let mark = self.areas.entry(area(action).to_owned()).or_insert(before);
        *mark = (*mark).min(before);
        if action == SESSION_SEND
            && let Some(session) = input.get("session").and_then(Value::as_i64)
        {
            let mark = self.sent.entry(SessionId(session)).or_insert(before);
            *mark = (*mark).max(before);
        }
    }

    pub(crate) fn waited(
        &mut self,
        topics: impl Iterator<Item = &'static str>,
        session: Option<SessionId>,
        rev: u64,
    ) {
        for topic in topics {
            let mark = self.marks.entry((topic, session)).or_insert(rev);
            *mark = (*mark).max(rev);
        }
        if self.marks.len() > MARKS_KEPT {
            self.first = self.marks.values().copied().max().max(self.first);
            self.areas.clear();
            self.sent.clear();
            self.marks.clear();
        }
    }

    pub(crate) fn up_to(&self, topic: &'static str, session: Option<SessionId>) -> Option<u64> {
        let every = self.marks.get(&(topic, None)).copied();
        let one = session.and_then(|_| self.marks.get(&(topic, session)).copied());
        let sent = session
            .filter(|_| area(topic) == area(SESSION_SEND))
            .and_then(|session| self.sent.get(&session).copied());
        let begun = self.areas.get(area(topic)).copied().or(self.first);
        begun.max(sent).max(every).max(one)
    }
}
