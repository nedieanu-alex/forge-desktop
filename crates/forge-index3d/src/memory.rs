use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use forge_core::index::{Lod, SessionKey, ViewParams, ViewText};

pub const SEEN_WINDOW: u32 = 8;
pub const MAX_LIVE_EPOCHS: usize = 64;
const MAX_FORGOTTEN: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeenState {
    Fresh,
    Back,
    Changed,
}

#[derive(Debug, Clone, Copy)]
struct Seen {
    hash: u64,
    at: [Option<u32>; 4],
}

#[derive(Debug, Clone, Copy)]
pub struct Pending {
    pub id: u64,
    pub lod: Lod,
    pub hash: u64,
    pub end: usize,
}

#[derive(Debug, Clone)]
pub struct LastView {
    pub params: ViewParams,
    pub view: ViewText,
    pub pending: Vec<Pending>,
}

#[derive(Debug, Default)]
pub struct EpochMem {
    call: u32,
    seen: HashMap<u64, Seen>,
    handles: HashMap<String, u64>,
    by_id: HashMap<u64, String>,
    next: u32,
    pub last_focus: Vec<u64>,
    revealed: HashMap<u64, u32>,
    pub last_view: Option<LastView>,
}

fn base36(mut n: u32) -> String {
    if n == 0 {
        return "0".into();
    }
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    while n > 0 {
        out.push(digits[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8_lossy(&out).into_owned()
}

impl EpochMem {
    pub fn begin_call(&mut self) {
        self.call += 1;
    }

    pub fn handle(&mut self, id: u64) -> String {
        if let Some(h) = self.by_id.get(&id) {
            return h.clone();
        }
        self.next += 1;
        let h = format!("@{}", base36(self.next));
        self.by_id.insert(id, h.clone());
        self.handles.insert(h.clone(), id);
        h
    }

    pub fn resolve(&self, handle: &str) -> Option<u64> {
        self.handles.get(handle).copied()
    }

    pub fn state(&self, id: u64, lod: Lod, hash: u64) -> SeenState {
        let Some(s) = self.seen.get(&id) else {
            return SeenState::Fresh;
        };
        let held = s.at[lod as usize..]
            .iter()
            .flatten()
            .any(|at| self.call.saturating_sub(*at) <= SEEN_WINDOW);
        if !held {
            return SeenState::Fresh;
        }
        if s.hash != hash {
            return SeenState::Changed;
        }
        SeenState::Back
    }

    pub fn record(&mut self, id: u64, lod: Lod, hash: u64) {
        let call = self.call;
        let entry = self.seen.entry(id).or_insert(Seen {
            hash,
            at: [None; 4],
        });
        if entry.hash != hash {
            *entry = Seen {
                hash,
                at: [None; 4],
            };
        }
        entry.at[lod as usize] = Some(call);
        self.revealed.insert(id, call);
    }

    pub fn touch(&mut self, id: u64, lod: Lod) {
        let call = self.call;
        if let Some(s) = self.seen.get_mut(&id)
            && let Some(slot) = s.at[lod as usize..]
                .iter_mut()
                .find(|at| at.is_some_and(|at| call.saturating_sub(at) <= SEEN_WINDOW))
        {
            *slot = Some(call);
        }
    }

    pub fn apply_pending(&mut self, pending: &mut Vec<Pending>, upto: usize) {
        let all = std::mem::take(pending);
        for p in all {
            if p.end <= upto {
                self.record(p.id, p.lod, p.hash);
            } else {
                pending.push(p);
            }
        }
    }

    pub fn session_score(&self, id: u64) -> f32 {
        match self.revealed.get(&id) {
            Some(call) => 0.7f32.powi(self.call.saturating_sub(*call) as i32),
            None => 0.0,
        }
    }

    pub fn calls(&self) -> u32 {
        self.call
    }
}

#[derive(Debug, Default)]
struct Epochs {
    live: HashMap<SessionKey, (EpochMem, u64)>,
    forgotten: HashSet<SessionKey>,
    forgotten_order: VecDeque<SessionKey>,
    tick: u64,
}

#[derive(Debug, Default)]
pub struct SessionMemory {
    epochs: Mutex<Epochs>,
    anon: Mutex<EpochMem>,
}

impl SessionMemory {
    pub fn with<R>(&self, key: Option<SessionKey>, f: impl FnOnce(&mut EpochMem, bool) -> R) -> R {
        match key {
            Some(k) => {
                let mut eps = self
                    .epochs
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if eps.forgotten.contains(&k) {
                    return f(&mut EpochMem::default(), false);
                }
                eps.tick += 1;
                let tick = eps.tick;
                if !eps.live.contains_key(&k) && eps.live.len() >= MAX_LIVE_EPOCHS {
                    let oldest = eps
                        .live
                        .iter()
                        .min_by_key(|(_, (_, t))| *t)
                        .map(|(key, _)| *key);
                    if let Some(old) = oldest {
                        eps.live.remove(&old);
                    }
                }
                let slot = eps.live.entry(k).or_default();
                slot.1 = tick;
                f(&mut slot.0, true)
            }
            None => {
                let mut mem = self
                    .anon
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                f(&mut mem, false)
            }
        }
    }

    pub fn forget(&self, key: SessionKey) {
        let mut eps = self
            .epochs
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        eps.live.remove(&key);
        if eps.forgotten.insert(key) {
            eps.forgotten_order.push_back(key);
            if eps.forgotten_order.len() > MAX_FORGOTTEN
                && let Some(old) = eps.forgotten_order.pop_front()
            {
                eps.forgotten.remove(&old);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.epochs
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .live
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
