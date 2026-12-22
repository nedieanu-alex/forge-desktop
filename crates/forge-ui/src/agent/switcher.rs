use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use forge_core::SessionId;
use forge_core::agent::{SessionRow, SessionStatus};
use forge_core::ipc_session::{LinkKind, SessionLink};

pub const STRIP_MAX: usize = 6;
const OPENED_MAX: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkRow {
    Continued {
        to: SessionId,
        status: SessionStatus,
        unread: u32,
    },
    ForkedFrom {
        from: SessionId,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    HandedOffTo(SessionId),
    TookOverFrom(SessionId),
    ForkedFrom(SessionId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StripTab {
    pub session: SessionId,
    pub index: usize,
    pub follows: Option<SessionId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuRow {
    pub index: usize,
    pub relation: bool,
}

#[derive(Debug, Default)]
pub struct MenuView {
    pub rows: Vec<MenuRow>,
    pub with_relation: usize,
}

#[derive(Debug, Default)]
pub struct SwitcherState {
    pub menu_open: bool,
    pub filter: String,
    pub highlight: Option<usize>,
    pub focus_filter: bool,
    unread: HashMap<SessionId, u32>,
    handed_to: HashMap<SessionId, SessionId>,
    origin: HashMap<SessionId, (SessionId, LinkKind)>,
    links_requested: HashSet<SessionId>,
    opened: Vec<SessionId>,
    rev: u64,
    strip: Vec<StripTab>,
    strip_key: Option<u64>,
    menu: MenuView,
    menu_key: Option<u64>,
}

fn status_code(status: SessionStatus) -> u8 {
    match status {
        SessionStatus::Idle => 0,
        SessionStatus::Running => 1,
        SessionStatus::PlanWaiting => 2,
    }
}

fn urgency(status: SessionStatus) -> u8 {
    match status {
        SessionStatus::PlanWaiting => 0,
        SessionStatus::Running => 1,
        SessionStatus::Idle => 2,
    }
}

impl SwitcherState {
    pub fn open_menu(&mut self) {
        self.menu_open = true;
        self.focus_filter = true;
    }

    pub fn unread(&self, session: SessionId) -> u32 {
        self.unread.get(&session).copied().unwrap_or(0)
    }

    pub fn note_turn_ended(&mut self, session: SessionId, selected: Option<SessionId>) {
        if selected != Some(session) {
            *self.unread.entry(session).or_insert(0) += 1;
            self.rev += 1;
        }
    }

    pub fn mark_viewed(&mut self, session: SessionId) {
        if self.unread.remove(&session).is_some() {
            self.rev += 1;
        }
    }

    pub fn note_opened(&mut self, session: SessionId) {
        if self.opened.contains(&session) {
            return;
        }
        if self.opened.len() >= OPENED_MAX {
            self.opened.remove(0);
        }
        self.opened.push(session);
        self.rev += 1;
    }

    pub fn forget(&mut self, session: SessionId) {
        self.unread.remove(&session);
        self.opened.retain(|id| *id != session);
        self.handed_to
            .retain(|from, to| *from != session && *to != session);
        self.origin
            .retain(|to, (from, _)| *to != session && *from != session);
        self.links_requested.remove(&session);
        self.rev += 1;
    }

    pub fn apply_links(&mut self, links: &[SessionLink]) {
        for link in links {
            if link.kind == LinkKind::Handoff {
                self.handed_to.insert(link.from, link.to);
            }
            self.origin.insert(link.to, (link.from, link.kind));
        }
        self.rev += 1;
    }

    pub fn stale_links(&mut self, session: SessionId) {
        self.links_requested.remove(&session);
    }

    pub fn reset_requests(&mut self) {
        self.links_requested.clear();
    }

    pub fn handed_to(&self, session: SessionId) -> Option<SessionId> {
        self.handed_to.get(&session).copied()
    }

    pub fn relation(&self, session: SessionId) -> Option<Relation> {
        if let Some(to) = self.handed_to.get(&session) {
            return Some(Relation::HandedOffTo(*to));
        }
        match self.origin.get(&session) {
            Some((from, LinkKind::Handoff)) => Some(Relation::TookOverFrom(*from)),
            Some((from, LinkKind::Fork)) => Some(Relation::ForkedFrom(*from)),
            None => None,
        }
    }

    pub fn link_row(&self, selected: SessionId, rows: &[SessionRow]) -> Option<LinkRow> {
        if let Some(to) = self.handed_to.get(&selected) {
            let target = rows.iter().find(|row| row.session.id == *to)?;
            return Some(LinkRow::Continued {
                to: *to,
                status: target.status,
                unread: self.unread(*to),
            });
        }
        match self.origin.get(&selected) {
            Some((from, LinkKind::Fork)) if rows.iter().any(|row| row.session.id == *from) => {
                Some(LinkRow::ForkedFrom { from: *from })
            }
            _ => None,
        }
    }

    pub fn links_to_request(
        &mut self,
        selected: Option<SessionId>,
        rows: &[SessionRow],
        with_strip: bool,
    ) -> Vec<SessionId> {
        let mut wanted = Vec::new();
        if let Some(selected) = selected
            && self.links_requested.insert(selected)
        {
            wanted.push(selected);
        }
        if with_strip {
            self.sync_strip(selected, rows);
            for tab in &self.strip {
                if self.links_requested.insert(tab.session) {
                    wanted.push(tab.session);
                }
            }
        }
        wanted
    }

    pub fn strip_tabs(&self) -> &[StripTab] {
        &self.strip
    }

    pub fn menu_view(&self) -> &MenuView {
        &self.menu
    }

    pub fn sync_strip(&mut self, selected: Option<SessionId>, rows: &[SessionRow]) {
        let mut hasher = DefaultHasher::new();
        selected.hash(&mut hasher);
        self.rev.hash(&mut hasher);
        for row in rows {
            row.session.id.hash(&mut hasher);
            status_code(row.status).hash(&mut hasher);
            row.session.title.hash(&mut hasher);
        }
        let key = hasher.finish();
        if self.strip_key != Some(key) {
            self.strip = self.build_strip(selected, rows);
            self.strip_key = Some(key);
        }
    }

    fn build_strip(&self, selected: Option<SessionId>, rows: &[SessionRow]) -> Vec<StripTab> {
        let near = selected.map(|session| {
            (
                self.handed_to.get(&session).copied(),
                self.origin.get(&session).map(|(from, _)| *from),
            )
        });
        let mut ranked: Vec<(u8, usize)> = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            let id = row.session.id;
            let rank = if Some(id) == selected {
                0
            } else if row.status == SessionStatus::PlanWaiting {
                1
            } else if self.unread(id) > 0 {
                2
            } else if row.status == SessionStatus::Running {
                3
            } else if near.is_some_and(|(to, from)| to == Some(id) || from == Some(id))
                || self
                    .origin
                    .get(&id)
                    .is_some_and(|(from, _)| Some(*from) == selected)
            {
                4
            } else if self.opened.contains(&id) {
                5
            } else {
                continue;
            };
            ranked.push((rank, index));
        }
        ranked.sort_unstable();
        ranked.truncate(STRIP_MAX);
        ranked.sort_unstable_by_key(|(_, index)| *index);

        let member = |id: SessionId| {
            ranked
                .iter()
                .any(|(_, index)| rows[*index].session.id == id)
        };
        let mut placed: Vec<SessionId> = Vec::new();
        let mut tabs = Vec::new();
        for (_, index) in &ranked {
            let id = rows[*index].session.id;
            if placed.contains(&id) {
                continue;
            }
            placed.push(id);
            tabs.push(StripTab {
                session: id,
                index: *index,
                follows: None,
            });
            let mut current = id;
            while let Some(next) = self.handed_to.get(&current).copied() {
                if !member(next) || placed.contains(&next) {
                    break;
                }
                placed.push(next);
                let next_index = ranked
                    .iter()
                    .map(|(_, index)| *index)
                    .find(|index| rows[*index].session.id == next)
                    .unwrap_or(*index);
                tabs.push(StripTab {
                    session: next,
                    index: next_index,
                    follows: Some(current),
                });
                current = next;
            }
        }
        tabs
    }

    pub fn sync_menu(&mut self, selected: Option<SessionId>, rows: &[SessionRow]) {
        let mut hasher = DefaultHasher::new();
        selected.hash(&mut hasher);
        self.rev.hash(&mut hasher);
        self.filter.hash(&mut hasher);
        for row in rows {
            row.session.id.hash(&mut hasher);
            status_code(row.status).hash(&mut hasher);
            row.session.title.hash(&mut hasher);
            row.last_active_ms.hash(&mut hasher);
        }
        let key = hasher.finish();
        if self.menu_key != Some(key) {
            self.menu = self.build_menu(rows);
            self.menu_key = Some(key);
            self.highlight = None;
        }
    }

    fn build_menu(&self, rows: &[SessionRow]) -> MenuView {
        let needle = self.filter.trim().to_lowercase();
        let needle = needle.trim_start_matches('#');
        let mut listed: Vec<usize> = (0..rows.len())
            .filter(|index| {
                let row = &rows[*index];
                needle.is_empty()
                    || row.session.title.to_lowercase().contains(needle)
                    || row.session.id.0.to_string() == needle
            })
            .collect();
        listed.sort_by_key(|index| {
            let row = &rows[*index];
            (urgency(row.status), std::cmp::Reverse(row.last_active_ms))
        });
        let mut view = MenuView::default();
        for index in listed {
            let relation = self.relation(rows[index].session.id).is_some();
            view.with_relation += usize::from(relation);
            view.rows.push(MenuRow { index, relation });
        }
        view
    }
}
