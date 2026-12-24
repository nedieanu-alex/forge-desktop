use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::sync::Mutex;
use std::time::Duration;

use forge_core::hydra::{McpCap, UiAccess};
use forge_core::ui_drive::{UiCall, UiError, UiReply, UiRequest, UiTarget, describe, ui_allows};
use forge_core::{NewEvent, ProjectId, SessionId, Topic};
use tokio::sync::{mpsc, oneshot};

use crate::hub::blocking;
use crate::server::Shared;

pub const UI_ACCESS_ENV: &str = "FORGE_DEV_UI_ACCESS";
const HOST_PUSH_CAP: usize = 16;
const CALL_DEADLINE: Duration = Duration::from_secs(15);
const WAIT_GRACE_S: u64 = 5;

pub fn ui_access_for(dev_build: bool, env: Option<&str>, is_head: bool) -> UiAccess {
    if !dev_build || is_head {
        return UiAccess::None;
    }
    match env.map(str::trim) {
        Some("read") => UiAccess::Read,
        Some("drive") => UiAccess::Drive,
        _ => UiAccess::None,
    }
}

pub const fn dev_build() -> bool {
    cfg!(feature = "dev-ui-drive")
}

#[cfg(feature = "dev-ui-drive")]
pub fn forge_source_root() -> Option<std::path::PathBuf> {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map(std::path::Path::to_path_buf)
}

#[cfg(not(feature = "dev-ui-drive"))]
pub fn forge_source_root() -> Option<std::path::PathBuf> {
    None
}

pub fn is_forge_project(
    forge_root: Option<&std::path::Path>,
    project_root: &std::path::Path,
) -> bool {
    let Some(forge_root) = forge_root else {
        return false;
    };
    let (Ok(forge), Ok(project)) = (forge_root.canonicalize(), project_root.canonicalize()) else {
        return false;
    };
    if cfg!(windows) {
        forge.to_string_lossy().to_lowercase() == project.to_string_lossy().to_lowercase()
    } else {
        forge == project
    }
}

pub fn env_value() -> Option<String> {
    if dev_build() {
        std::env::var(UI_ACCESS_ENV).ok()
    } else {
        None
    }
}

pub fn deadline_for(request: &UiRequest) -> Duration {
    match request {
        UiRequest::WaitFor { timeout_s, .. } => {
            Duration::from_secs(u64::from(*timeout_s) + WAIT_GRACE_S)
        }
        _ => CALL_DEADLINE,
    }
}

struct PendingCall {
    host: u64,
    reply: oneshot::Sender<Result<UiReply, UiError>>,
    ran: Vec<String>,
    driver: Option<SessionId>,
}

#[derive(Default)]
struct Guarded {
    generation: u64,
    refs: HashSet<String>,
    ids: HashSet<String>,
}

fn approval_family(id: &str) -> bool {
    matches!(id.split([':', '.']).next(), Some("approval" | "approvals"))
}

fn remote_family(id: &str) -> bool {
    let mut parts = id.split([':', '.']);
    parts.next() == Some("settings") && parts.next() == Some("remote") && parts.next().is_some()
}

fn protected_tag(line: &str) -> Option<&str> {
    let body = line.trim_end().strip_suffix(']')?;
    let (body, tag) = body.rsplit_once(" [")?;
    let unquoted: String = body.split('"').step_by(2).collect();
    unquoted
        .split_whitespace()
        .any(|word| word == "protected")
        .then_some(tag)
}

impl Guarded {
    fn remember(&mut self, text: &str, generation: u64) {
        if generation != self.generation {
            self.generation = generation;
            self.refs.clear();
        }
        for tag in text.lines().filter_map(protected_tag) {
            match tag.parse::<UiTarget>() {
                Ok(UiTarget::Ref(reference)) => {
                    self.refs.insert(reference.as_str().to_owned());
                }
                Ok(UiTarget::Id(id)) => {
                    self.ids.insert(id.as_str().to_owned());
                }
                Ok(UiTarget::Region(_)) | Err(_) => {}
            }
        }
    }

    fn guards(&self, target: &UiTarget) -> bool {
        match target {
            UiTarget::Id(id) => {
                approval_family(id.as_str())
                    || remote_family(id.as_str())
                    || self.ids.contains(id.as_str())
            }
            UiTarget::Ref(reference) => self.refs.contains(reference.as_str()),
            UiTarget::Region(_) => false,
        }
    }

    fn refusal(&self, request: &UiRequest) -> Option<UiError> {
        let target = match request {
            UiRequest::Click { target, .. }
            | UiRequest::Type {
                target: Some(target),
                ..
            } => target,
            UiRequest::Snapshot { .. }
            | UiRequest::Type { target: None, .. }
            | UiRequest::Key { .. }
            | UiRequest::Scroll { .. }
            | UiRequest::WaitFor { .. }
            | UiRequest::Assert { .. }
            | UiRequest::Screenshot { .. } => return None,
        };
        self.guards(target).then(|| UiError::Protected {
            what: target.to_string(),
        })
    }
}

struct Inner {
    next_host: u64,
    next_call: u64,
    hosts: Vec<(u64, mpsc::Sender<(u64, UiCall)>)>,
    pending: HashMap<u64, PendingCall>,
    guarded: Guarded,
}

fn call_id_base() -> u64 {
    let nonce = RandomState::new().hash_one(std::process::id());
    nonce & !u64::from(u32::MAX)
}

impl Default for Inner {
    fn default() -> Self {
        Inner {
            next_host: 0,
            next_call: call_id_base(),
            hosts: Vec::new(),
            pending: HashMap::new(),
            guarded: Guarded::default(),
        }
    }
}

#[derive(Default)]
pub struct UiHosts {
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for UiHosts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiHosts").finish_non_exhaustive()
    }
}

impl UiHosts {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn attach(&self) -> (u64, mpsc::Receiver<(u64, UiCall)>) {
        let (tx, rx) = mpsc::channel(HOST_PUSH_CAP);
        let mut inner = self.lock();
        inner.hosts.retain(|(_, host)| !host.is_closed());
        inner.next_host += 1;
        let id = inner.next_host;
        inner.hosts.push((id, tx));
        tracing::info!(target: "forge::ui", windows = inner.hosts.len(), "Forge window hosts ui calls");
        (id, rx)
    }

    pub fn hosted(&self) -> bool {
        self.lock().hosts.iter().any(|(_, host)| !host.is_closed())
    }

    pub fn detach(&self, host: u64) {
        let mut inner = self.lock();
        inner.hosts.retain(|(id, _)| *id != host);
        let lost: Vec<u64> = inner
            .pending
            .iter()
            .filter(|(_, call)| call.host == host)
            .map(|(id, _)| *id)
            .collect();
        for id in lost {
            if let Some(call) = inner.pending.remove(&id) {
                let _ = call.reply.send(Err(UiError::NoWindow));
            }
        }
    }

    pub async fn call(&self, call: UiCall, deadline: Duration) -> Result<UiReply, UiError> {
        self.call_by(call, deadline, None).await
    }

    pub fn driver(&self) -> Option<SessionId> {
        self.lock().pending.values().find_map(|call| call.driver)
    }

    pub async fn call_by(
        &self,
        call: UiCall,
        deadline: Duration,
        driver: Option<SessionId>,
    ) -> Result<UiReply, UiError> {
        let (id, answer) = {
            let mut inner = self.lock();
            inner.hosts.retain(|(_, host)| !host.is_closed());
            let Some((host_id, host)) = inner.hosts.last().cloned() else {
                return Err(UiError::NoWindow);
            };
            inner.next_call = inner.next_call.wrapping_add(1);
            let id = inner.next_call;
            match host.try_send((id, call)) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => return Err(UiError::Busy),
                Err(mpsc::error::TrySendError::Closed(_)) => return Err(UiError::NoWindow),
            }
            let (reply, answer) = oneshot::channel();
            inner.pending.insert(
                id,
                PendingCall {
                    host: host_id,
                    reply,
                    ran: Vec::new(),
                    driver,
                },
            );
            (id, answer)
        };
        match tokio::time::timeout(deadline, answer).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(UiError::NoWindow),
            Err(_) => {
                self.lock().pending.remove(&id);
                Err(UiError::NotVisible)
            }
        }
    }

    pub fn answer(&self, call: u64, result: Result<UiReply, UiError>) -> bool {
        let Some(pending) = self.lock().pending.remove(&call) else {
            return false;
        };
        let result = result.map(|mut reply| {
            if let UiReply::Acted(report) = &mut reply {
                report.ran.extend(pending.ran.iter().cloned());
            }
            reply
        });
        pending.reply.send(result).is_ok()
    }

    pub fn refusal(&self, request: &UiRequest) -> Option<UiError> {
        self.lock().guarded.refusal(request)
    }

    pub fn remember(&self, reply: &UiReply) {
        if let UiReply::Snapshot { text, generation } = reply {
            self.lock().guarded.remember(text, *generation);
        }
    }

    pub fn note_user_action(&self, id: &'static str) {
        for call in self.lock().pending.values_mut() {
            call.ran.push(id.to_owned());
        }
    }
}

pub(crate) struct HostGuard {
    pub(crate) hosts: std::sync::Arc<UiHosts>,
    pub(crate) host: u64,
}

impl Drop for HostGuard {
    fn drop(&mut self) {
        self.hosts.detach(self.host);
    }
}

pub(crate) async fn handle(
    shared: &Shared,
    cap: Option<McpCap>,
    request: UiRequest,
) -> Result<UiReply, UiError> {
    let Some(cap) = cap else {
        return Err(UiError::NotAllowed(
            "window calls need an agent turn".into(),
        ));
    };
    let Some((lead, scope)) = shared.caps.session(&cap) else {
        return Err(UiError::NotAllowed(
            "this turn has ended; start a new one".into(),
        ));
    };
    match scope.ui_access() {
        UiAccess::None => {
            return Err(UiError::NotAllowed(
                "window access is off for this turn".into(),
            ));
        }
        access if !ui_allows(access, &request) => {
            return Err(UiError::NotAllowed(
                "this turn may look at the window but not drive it".into(),
            ));
        }
        _ => {}
    }
    request.validate()?;
    let project = blocking(&shared.store, move |s| s.session_row(lead))
        .await
        .map_err(|err| UiError::Unavailable(err.to_string()))?
        .session
        .project;
    let deadline = deadline_for(&request);
    let (tool, step) = describe(&request);
    let driver = (!ui_allows(UiAccess::Read, &request)).then_some(lead);
    let result = match shared.ui.refusal(&request) {
        Some(refused) => Err(refused),
        None => {
            shared
                .ui
                .call_by(
                    UiCall {
                        project: Some(project),
                        request,
                    },
                    deadline,
                    driver,
                )
                .await
        }
    };
    if let Ok(reply) = &result {
        shared.ui.remember(reply);
    }
    let event = step_event(project, lead, tool, step, &result);
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(target: "forge::ui", %err, "ui.step event could not be published");
    }
    result
}

fn step_event(
    project: ProjectId,
    session: SessionId,
    tool: &str,
    step: String,
    result: &Result<UiReply, UiError>,
) -> NewEvent {
    let outcome = match result {
        Ok(_) => "ok".to_owned(),
        Err(err) => err
            .to_text()
            .split(':')
            .next()
            .unwrap_or_default()
            .to_owned(),
    };
    NewEvent {
        topic: Topic::project(project),
        kind: "ui.step".into(),
        payload: serde_json::json!({
            "session": session,
            "tool": tool,
            "step": step,
            "outcome": outcome,
        }),
    }
}
