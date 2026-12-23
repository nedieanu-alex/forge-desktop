//! Per-tab state owned by the browser service. The handle is shared with the CDP event pump;
//! actions are serialized by one async lock per tab while control changes stay synchronous.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use forge_core::browser::{
    BrowserPush, ConsoleLine, Control, DevicePreset, FrameBytes, NetworkRow, RefTable, TabId,
    TabOwner,
};
use forge_core::ipc_browser::ViewportHint;
use forge_core::now_ms;
use tokio::sync::{Notify, mpsc, watch};

use crate::cdp::{CdpLink, CdpSession};
use crate::record::Recorder;
use crate::redact::Redactor;
use crate::snapshot::SnapshotTarget;

const CONSOLE_CAP: usize = 500;
const NETWORK_CAP: usize = 1_000;
const PENDING_NETWORK_CAP: usize = 2_000;
const DOCUMENT: &str = "Document";

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

#[derive(Debug, Clone)]
pub(crate) struct Subscriber {
    pub(crate) events: mpsc::Sender<BrowserPush>,
    pub(crate) frames: watch::Sender<Option<BrowserPush>>,
}

#[derive(Debug, Default)]
pub(crate) struct PendingNetwork {
    pub(crate) method: String,
    pub(crate) url: String,
    pub(crate) kind: String,
    pub(crate) started_ms: i64,
    pub(crate) status: Option<u16>,
}

/// Mutable per-tab state. No CDP await happens while this is locked.
pub(crate) struct TabState {
    pub(crate) control: Control,
    pub(crate) device: DevicePreset,
    pub(crate) refs: RefTable,
    pub(crate) snapshot_targets: HashMap<String, SnapshotTarget>,
    pub(crate) console: VecDeque<ConsoleLine>,
    pub(crate) network: VecDeque<NetworkRow>,
    pub(crate) pending_network: HashMap<String, PendingNetwork>,
    pub(crate) next_console_seq: u64,
    pub(crate) next_network_seq: u64,
    pub(crate) url: String,
    pub(crate) title: String,
    pub(crate) loading: bool,
    pub(crate) can_back: bool,
    pub(crate) latest_frame: Option<BrowserPush>,
    pub(crate) subscribers: HashMap<u64, Subscriber>,
    pub(crate) viewport: ViewportHint,
    pub(crate) screencast_active: bool,
    pub(crate) steer: VecDeque<String>,
    pub(crate) steer_read_at: Option<forge_core::UnixMs>,
    pub(crate) user_drove: bool,
    pub(crate) recording: Option<Recorder>,
    pub(crate) closed: Option<&'static str>,
}

impl TabState {
    fn new(owner: TabOwner) -> Self {
        TabState {
            control: Control::initial(owner),
            device: DevicePreset::Desktop,
            refs: RefTable::default(),
            snapshot_targets: HashMap::new(),
            console: VecDeque::new(),
            network: VecDeque::new(),
            pending_network: HashMap::new(),
            next_console_seq: 0,
            next_network_seq: 0,
            url: "about:blank".into(),
            title: String::new(),
            loading: false,
            can_back: false,
            latest_frame: None,
            subscribers: HashMap::new(),
            viewport: ViewportHint {
                width: 800,
                height: 600,
            },
            screencast_active: false,
            steer: VecDeque::new(),
            steer_read_at: None,
            user_drove: false,
            recording: None,
            closed: None,
        }
    }

    pub(crate) fn push_console(&mut self, level: impl Into<String>, text: impl Into<String>) {
        self.next_console_seq = self.next_console_seq.saturating_add(1);
        self.console.push_back(ConsoleLine {
            seq: self.next_console_seq,
            at_ms: now_ms(),
            level: level.into(),
            text: text.into(),
        });
        while self.console.len() > CONSOLE_CAP {
            self.console.pop_front();
        }
    }

    pub(crate) fn push_network(&mut self, row: NetworkRow) {
        self.network.push_back(row);
        while self.network.len() > NETWORK_CAP {
            self.network.pop_front();
        }
    }

    pub(crate) fn insert_pending_network(&mut self, id: String, pending: PendingNetwork) {
        if self.pending_network.len() >= PENDING_NETWORK_CAP
            && !self.pending_network.contains_key(&id)
        {
            let oldest = self
                .pending_network
                .iter()
                .min_by_key(|(_, pending)| pending.started_ms)
                .map(|(oldest, _)| oldest.clone());
            if let Some(oldest) = oldest {
                self.pending_network.remove(&oldest);
            }
        }
        self.pending_network.insert(id, pending);
    }

    pub(crate) fn next_network_seq(&mut self) -> u64 {
        self.next_network_seq = self.next_network_seq.saturating_add(1);
        self.next_network_seq
    }

    pub(crate) fn console_since(&self, since: Option<u64>) -> Vec<ConsoleLine> {
        self.console
            .iter()
            .filter(|line| since.is_none_or(|seq| line.seq > seq))
            .cloned()
            .collect()
    }

    pub(crate) fn document_status(&self, after: u64) -> Option<u16> {
        let finished = self
            .network
            .iter()
            .rev()
            .filter(|row| row.seq > after && row.kind == DOCUMENT)
            .find_map(|row| row.status);
        finished.or_else(|| {
            self.pending_network
                .values()
                .filter(|pending| pending.kind == DOCUMENT)
                .max_by_key(|pending| pending.started_ms)
                .and_then(|pending| pending.status)
        })
    }

    pub(crate) fn console_errors(&self, after: u64) -> Vec<String> {
        self.console
            .iter()
            .filter(|line| line.seq > after && line.level == "error")
            .map(|line| line.text.clone())
            .collect()
    }

    pub(crate) fn network_since(&self, since: Option<u64>) -> Vec<NetworkRow> {
        self.network
            .iter()
            .filter(|row| since.is_none_or(|seq| row.seq > seq))
            .cloned()
            .collect()
    }

    pub(crate) fn page_push(&self) -> BrowserPush {
        BrowserPush::Page {
            url: self.url.clone(),
            title: self.title.clone(),
            loading: self.loading,
            can_back: self.can_back,
            control: self.control,
            device: self.device,
            steer_read_at: self.steer_read_at,
        }
    }
}

pub(crate) struct TabHandle {
    pub(crate) id: TabId,
    pub(crate) owner: TabOwner,
    pub(crate) cdp_session: CdpSession,
    pub(crate) target_id: String,
    pub(crate) cdp: Arc<dyn CdpLink>,
    pub(crate) view_key: std::path::PathBuf,
    pub(crate) state: Mutex<TabState>,
    pub(crate) action_lock: tokio::sync::Mutex<()>,
    pub(crate) held: crate::actions::HeldAt,
    pub(crate) control_notify: Notify,
    pub(crate) closed_notify: Notify,
    pub(crate) redactor: Arc<Redactor>,
}

impl TabHandle {
    pub(crate) fn new(
        id: TabId,
        owner: TabOwner,
        cdp_session: CdpSession,
        target_id: String,
        cdp: Arc<dyn CdpLink>,
        view_key: std::path::PathBuf,
    ) -> Self {
        TabHandle {
            id,
            owner,
            cdp_session,
            target_id,
            cdp,
            view_key,
            state: Mutex::new(TabState::new(owner)),
            action_lock: tokio::sync::Mutex::new(()),
            held: crate::actions::HeldAt::default(),
            control_notify: Notify::new(),
            closed_notify: Notify::new(),
            redactor: Redactor::new(),
        }
    }

    pub(crate) fn page_snapshot(&self) -> BrowserPush {
        lock(&self.state).page_push()
    }

    pub(crate) fn mark_closed(&self, why: &'static str) {
        lock(&self.state).closed = Some(why);
        self.closed_notify.notify_waiters();
    }

    pub(crate) async fn closed(&self) -> &'static str {
        loop {
            let notified = self.closed_notify.notified();
            if let Some(why) = lock(&self.state).closed {
                return why;
            }
            let _ = tokio::time::timeout(std::time::Duration::from_millis(50), notified).await;
        }
    }

    pub(crate) fn invalidate_refs_after_user_drive(&self) {
        let mut state = lock(&self.state);
        state.refs.invalidate();
        state.snapshot_targets.clear();
        state.user_drove = true;
    }
}

pub(crate) fn frame_push(seq: u64, w: u32, h: u32, jpeg: Vec<u8>) -> BrowserPush {
    BrowserPush::Frame {
        seq,
        w,
        h,
        jpeg: FrameBytes::new(jpeg),
    }
}
