use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use forge_core::ipc_remote::PAIR_TTL_S;

use crate::token;

pub struct PairingLink(String);

impl PairingLink {
    pub fn new(link: impl Into<String>) -> Self {
        PairingLink(link.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for PairingLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[pairing link]")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairRefusal {
    NoCode,
    Expired,
    Wrong,
    TooMany { retry_after: Duration },
    PeerLocked { until: Instant },
    Locked { until: Instant },
}

pub const CODE_BYTES: usize = 16;
pub const PEER_WRONG_MAX: u32 = 5;
pub const PEER_LOCK: Duration = Duration::from_secs(15 * 60);
pub const CODE_WRONG_MAX: u32 = 10;
pub const BURN_LOCK: Duration = Duration::from_secs(5 * 60);
const CODE_CHARS_MAX: usize = 64;
const PEERS_MAX: usize = 4096;

struct Live {
    sha: String,
    expires: Instant,
    wrong: u32,
}

struct PeerMisses {
    count: u32,
    since: Instant,
    locked_until: Option<Instant>,
}

pub struct Pairing {
    pub ttl: Duration,
    live: Option<Live>,
    burned_until: Option<Instant>,
    peers: HashMap<IpAddr, PeerMisses>,
}

impl std::fmt::Debug for Pairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pairing")
            .field("ttl", &self.ttl)
            .field("live", &self.live.is_some())
            .field("burned_until", &self.burned_until)
            .finish_non_exhaustive()
    }
}

impl Default for Pairing {
    fn default() -> Self {
        Pairing {
            ttl: Duration::from_secs(PAIR_TTL_S),
            live: None,
            burned_until: None,
            peers: HashMap::new(),
        }
    }
}

impl Pairing {
    pub fn with_ttl(ttl: Duration) -> Self {
        Pairing {
            ttl,
            ..Pairing::default()
        }
    }

    pub fn start(&mut self, now: Instant) -> Result<(String, Instant), PairRefusal> {
        if let Some(until) = self.burned_until {
            if until > now {
                return Err(PairRefusal::Locked { until });
            }
            self.burned_until = None;
        }
        let code = token::random_text(CODE_BYTES).map_err(|_| PairRefusal::NoCode)?;
        let expires = now + self.ttl;
        self.live = Some(Live {
            sha: token::sha_hex(&code),
            expires,
            wrong: 0,
        });
        Ok((code.to_string(), expires))
    }

    pub fn stop(&mut self) {
        self.live = None;
    }

    pub fn locked_until(&self, now: Instant) -> Option<Instant> {
        self.burned_until.filter(|until| *until > now)
    }

    pub fn redeem(&mut self, peer: IpAddr, code: &str, now: Instant) -> Result<(), PairRefusal> {
        let peer = crate::net::canonical(peer);
        if let Some(until) = self
            .peers
            .get(&peer)
            .and_then(|misses| misses.locked_until)
            .filter(|until| *until > now)
        {
            return Err(PairRefusal::PeerLocked { until });
        }
        let outcome = self.check(code, now);
        if outcome.is_err() {
            self.miss(peer, now);
        }
        outcome
    }

    fn check(&mut self, code: &str, now: Instant) -> Result<(), PairRefusal> {
        let Some(live) = self.live.as_mut() else {
            return Err(PairRefusal::NoCode);
        };
        if live.expires <= now {
            self.live = None;
            return Err(PairRefusal::Expired);
        }
        let given = if code.len() <= CODE_CHARS_MAX {
            token::sha_hex(code)
        } else {
            String::new()
        };
        if token::same_secret(&given, &live.sha) {
            self.live = None;
            return Ok(());
        }
        live.wrong += 1;
        if live.wrong >= CODE_WRONG_MAX {
            self.live = None;
            self.burned_until = Some(now + BURN_LOCK);
        }
        Err(PairRefusal::Wrong)
    }

    fn miss(&mut self, peer: IpAddr, now: Instant) {
        if self.peers.len() >= PEERS_MAX && !self.peers.contains_key(&peer) {
            self.peers.retain(|_, misses| {
                misses.locked_until.is_some_and(|until| until > now)
                    || now.saturating_duration_since(misses.since) < PEER_LOCK
            });
        }
        let misses = self.peers.entry(peer).or_insert(PeerMisses {
            count: 0,
            since: now,
            locked_until: None,
        });
        if now.saturating_duration_since(misses.since) >= PEER_LOCK || misses.locked_until.is_some()
        {
            misses.count = 0;
            misses.since = now;
            misses.locked_until = None;
        }
        misses.count += 1;
        if misses.count >= PEER_WRONG_MAX {
            misses.locked_until = Some(now + PEER_LOCK);
        }
    }

    pub fn live_until(&self, now: Instant) -> Option<Instant> {
        self.live
            .as_ref()
            .map(|live| live.expires)
            .filter(|expires| *expires > now)
    }
}
