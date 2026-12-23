use std::collections::HashMap;
use std::sync::Arc;

use forge_core::agent::TurnId;
use forge_core::browser::BrowserAccess;
use forge_core::hydra::{McpCap, McpScope};
use forge_core::{NewEvent, ProjectId, SessionId};
use forge_hydra::{HeadEventSink, HeadTurnError, HeadTurnLaunch, HeadTurns};
use forge_store::StoreError;
use tokio::sync::watch;

use crate::heard::Heard;
use crate::hub::EventHub;
use crate::turns::{TurnError, TurnService};

/// In-memory turn-scoped capability registry. Caps are never persisted or logged.
#[derive(Default)]
pub struct McpCaps {
    inner: std::sync::Mutex<HashMap<String, CapEntry>>,
}

#[derive(Clone)]
struct CapEntry {
    lead: SessionId,
    turn: Option<TurnId>,
    scope: McpScope,
    cross_session: u32,
    heard: Heard,
}

impl std::fmt::Debug for McpCaps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("McpCaps(<redacted>)")
    }
}

impl McpCaps {
    /// Mint a fresh 128-bit capability for a lead session and tool scope.
    pub fn mint(&self, lead: SessionId, scope: McpScope) -> McpCap {
        let mut bytes = [0_u8; 16];
        if getrandom::fill(&mut bytes).is_err() {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let now = forge_core::now_ms() as u64;
            let n = NEXT.fetch_add(1, Ordering::SeqCst);
            bytes[..8].copy_from_slice(&now.to_le_bytes());
            bytes[8..].copy_from_slice(&n.to_le_bytes());
        }
        let text = bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let cap = McpCap::try_from(text).unwrap_or_else(|_| unreachable!());
        let mut guard = lock_caps(&self.inner);
        guard.insert(
            cap.as_str().to_owned(),
            CapEntry {
                lead,
                turn: None,
                scope,
                cross_session: 0,
                heard: Heard::default(),
            },
        );
        cap
    }

    pub fn attach(&self, cap: &McpCap, turn: TurnId) {
        let mut guard = lock_caps(&self.inner);
        if let Some(entry) = guard.get_mut(cap.as_str()) {
            entry.turn = Some(turn);
        }
    }

    /// Resolve a Hydra-authorized capability to its lead session.
    pub fn lead(&self, cap: &McpCap) -> Option<SessionId> {
        lock_caps(&self.inner)
            .get(cap.as_str())
            .filter(|entry| entry.scope.allows_heads())
            .map(|entry| entry.lead)
    }

    /// Resolve an index-authorized capability to its lead session.
    pub fn index_lead(&self, cap: &McpCap) -> Option<SessionId> {
        lock_caps(&self.inner)
            .get(cap.as_str())
            .filter(|entry| entry.scope.allows_index())
            .map(|entry| entry.lead)
    }

    pub fn session(&self, cap: &McpCap) -> Option<(SessionId, McpScope)> {
        lock_caps(&self.inner)
            .get(cap.as_str())
            .map(|entry| (entry.lead, entry.scope))
    }

    pub fn scope(&self, cap: &McpCap) -> Option<McpScope> {
        lock_caps(&self.inner)
            .get(cap.as_str())
            .map(|entry| entry.scope)
    }

    pub fn browser_access_of(&self, session: SessionId) -> BrowserAccess {
        let rank = |access: BrowserAccess| match access {
            BrowserAccess::None => 0,
            BrowserAccess::ReadOnly => 1,
            BrowserAccess::Full => 2,
        };
        lock_caps(&self.inner)
            .values()
            .filter(|entry| entry.lead == session)
            .map(|entry| entry.scope.browser_access())
            .min_by_key(|access| rank(*access))
            .unwrap_or(BrowserAccess::None)
    }

    pub(crate) fn builds(&self, session: SessionId) -> bool {
        let guard = lock_caps(&self.inner);
        let mut live = guard
            .values()
            .filter(|entry| entry.lead == session)
            .peekable();
        live.peek().is_some() && live.all(|entry| entry.scope.allows_build())
    }

    pub fn bump_cross_session(&self, cap: &McpCap) -> u32 {
        lock_caps(&self.inner)
            .get_mut(cap.as_str())
            .map_or(u32::MAX, |entry| {
                entry.cross_session = entry.cross_session.saturating_add(1);
                entry.cross_session
            })
    }

    pub(crate) fn heard(&self, cap: &McpCap) -> Heard {
        lock_caps(&self.inner)
            .get(cap.as_str())
            .map(|entry| entry.heard.clone())
            .unwrap_or_default()
    }

    pub(crate) fn note_heard(&self, cap: &McpCap, note: impl FnOnce(&mut Heard)) {
        if let Some(entry) = lock_caps(&self.inner).get_mut(cap.as_str()) {
            note(&mut entry.heard);
        }
    }

    pub fn revoke_turn(&self, turn: TurnId) {
        lock_caps(&self.inner).retain(|_, entry| entry.turn != Some(turn));
    }

    pub fn revoke_cap(&self, cap: &McpCap) {
        lock_caps(&self.inner).remove(cap.as_str());
    }
}

pub struct HubHeadEvents {
    hub: Arc<EventHub>,
}

impl HubHeadEvents {
    pub fn new(hub: Arc<EventHub>) -> Self {
        Self { hub }
    }
}

impl HeadEventSink for HubHeadEvents {
    fn publish<'a>(
        &'a self,
        event: NewEvent,
    ) -> forge_hydra::BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move { self.hub.publish(event).await.map(|_| ()) })
    }
}

pub struct DaemonHeadTurns {
    turns: TurnService,
}

impl DaemonHeadTurns {
    pub fn new(turns: TurnService) -> Self {
        Self { turns }
    }
}

impl HeadTurns for DaemonHeadTurns {
    fn start<'a>(
        &'a self,
        launch: HeadTurnLaunch,
    ) -> forge_hydra::BoxFuture<'a, Result<TurnId, HeadTurnError>> {
        Box::pin(async move {
            self.turns
                .start_turn_in(
                    launch.start,
                    launch.project_root,
                    launch.cwd,
                    launch.fence_slug.as_ref(),
                )
                .await
                .map_err(map_turn_error)
        })
    }

    fn interrupt<'a>(&'a self, turn: TurnId) -> forge_hydra::BoxFuture<'a, ()> {
        Box::pin(async move { self.turns.interrupt_turn(turn).await })
    }

    fn ended(&self) -> watch::Receiver<u64> {
        self.turns.turn_endings()
    }

    fn lead_running<'a>(&'a self, lead: SessionId) -> forge_hydra::BoxFuture<'a, bool> {
        Box::pin(async move { self.turns.session_running(lead).await })
    }

    fn lead_turn<'a>(&'a self, lead: SessionId) -> forge_hydra::BoxFuture<'a, Option<TurnId>> {
        Box::pin(async move { self.turns.session_turn(lead).await })
    }

    fn checkout_running<'a>(&'a self, project: ProjectId) -> forge_hydra::BoxFuture<'a, bool> {
        Box::pin(async move { self.turns.checkout_running(project).await })
    }
}

fn map_turn_error(err: TurnError) -> HeadTurnError {
    match err {
        TurnError::SessionBusy(message) => HeadTurnError::Busy(message.to_owned()),
        TurnError::NoEngine => HeadTurnError::NoEngine,
        TurnError::BadInput(message) => HeadTurnError::BadInput(message),
        other => HeadTurnError::Other(other.to_string()),
    }
}

fn lock_caps<'a>(
    mutex: &'a std::sync::Mutex<HashMap<String, CapEntry>>,
) -> std::sync::MutexGuard<'a, HashMap<String, CapEntry>> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
