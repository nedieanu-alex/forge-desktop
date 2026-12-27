use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use forge_browser::service::{BrowserService, BrowserServiceConfig, Caller};
use forge_browser::{NoSignIns, ViewHost};
use forge_core::browser::{
    BrowserAccess, BrowserCall, BrowserError, BrowserInput, BrowserPush, BrowserTabView,
    BrowserView, ControlCmd, HttpUrl, TabId, TabOwner, strip_url_query_and_fragment,
};
use forge_core::ipc_browser::{
    BrowserAdmin, BrowserAdminReply, BrowserEvent, HistoryStep, TabLifecycle, ViewportHint,
};
use forge_core::{NewEvent, ProjectId, SessionId, Topic};
use forge_store::Store;
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::mpsc;

use crate::hub::{EventHub, blocking};
use crate::hydra_wire::McpCaps;

pub trait BrowserFactory: std::fmt::Debug + Send + Sync + 'static {
    fn build(&self, config: BrowserServiceConfig) -> BrowserService;
}

#[derive(Debug, Default)]
pub struct DefaultBrowserFactory;

impl BrowserFactory for DefaultBrowserFactory {
    fn build(&self, config: BrowserServiceConfig) -> BrowserService {
        BrowserService::new(config, Arc::new(NoSignIns))
    }
}

const VIEW_PUSH_CAP: usize = 64;

#[derive(Debug, Default)]
pub struct ViewHosts {
    windows: Mutex<Vec<mpsc::Sender<BrowserPush>>>,
}

impl ViewHosts {
    pub fn attach(&self) -> mpsc::Receiver<BrowserPush> {
        let (tx, rx) = mpsc::channel(VIEW_PUSH_CAP);
        let mut windows = lock(&self.windows);
        windows.retain(|window| !window.is_closed());
        windows.push(tx);
        tracing::info!(target: "forge::browser", windows = windows.len(), "Forge window hosts browser views");
        rx
    }

    fn live(&self) -> Vec<mpsc::Sender<BrowserPush>> {
        let mut windows = lock(&self.windows);
        windows.retain(|window| !window.is_closed());
        windows.clone()
    }
}

impl ViewHost for ViewHosts {
    fn attached(&self) -> bool {
        !self.live().is_empty()
    }

    fn open_view(
        &self,
        tab: TabId,
        owner: TabOwner,
        profile: PathBuf,
        url: String,
    ) -> Result<(), BrowserError> {
        let push = BrowserPush::OpenView {
            tab,
            owner,
            profile,
            url,
        };
        for window in self.live().iter().rev() {
            match window.try_send(push.clone()) {
                Ok(()) => return Ok(()),
                Err(mpsc::error::TrySendError::Full(_)) => {
                    return Err(BrowserError::Backend(
                        "the Forge window is busy; try again".into(),
                    ));
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {}
            }
        }
        Err(BrowserError::NoWindow)
    }

    fn close_view(&self, tab: TabId) {
        for window in self.live() {
            let _ = window.try_send(BrowserPush::CloseView { tab });
        }
    }
}

struct ServicesInner {
    store: Arc<dyn Store>,
    hub: Arc<EventHub>,
    factory: Arc<dyn BrowserFactory>,
    views: Arc<ViewHosts>,
    services: AsyncMutex<HashMap<ProjectId, BrowserService>>,
    tabs: Mutex<HashMap<TabId, ProjectId>>,
    pages: Mutex<HashMap<SessionId, ProjectId>>,
    published_steps: Mutex<HashMap<ProjectId, u64>>,
    event_order: AsyncMutex<()>,
    preview: crate::preview_files::PreviewFiles,
}

#[derive(Clone)]
pub struct BrowserServices {
    inner: Arc<ServicesInner>,
}

impl std::fmt::Debug for BrowserServices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserServices").finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn durable_tab_row(row: &BrowserTabView) -> BrowserTabView {
    let mut row = row.clone();
    row.url = strip_url_query_and_fragment(&row.url);
    row
}

impl BrowserServices {
    pub fn new(
        store: Arc<dyn Store>,
        hub: Arc<EventHub>,
        factory: Option<Arc<dyn BrowserFactory>>,
    ) -> Self {
        Self {
            inner: Arc::new(ServicesInner {
                store,
                hub,
                factory: factory.unwrap_or_else(|| Arc::new(DefaultBrowserFactory)),
                views: Arc::new(ViewHosts::default()),
                services: AsyncMutex::new(HashMap::new()),
                tabs: Mutex::new(HashMap::new()),
                pages: Mutex::new(HashMap::new()),
                published_steps: Mutex::new(HashMap::new()),
                event_order: AsyncMutex::new(()),
                preview: crate::preview_files::PreviewFiles::new(),
            }),
        }
    }

    async fn project_root(&self, project: ProjectId) -> Result<PathBuf, BrowserError> {
        let projects = blocking(&self.inner.store, move |store| store.projects())
            .await
            .map_err(|err| BrowserError::Backend(format!("store: {err}")))?;
        projects
            .into_iter()
            .find(|row| row.id == project)
            .map(|row| row.root)
            .ok_or_else(|| BrowserError::Refused("browser project not found".into()))
    }

    pub async fn service(&self, project: ProjectId) -> Result<BrowserService, BrowserError> {
        if let Some(service) = self.inner.services.lock().await.get(&project).cloned() {
            return Ok(service);
        }
        let root = self.project_root(project).await?;
        let mut services = self.inner.services.lock().await;
        if let Some(service) = services.get(&project) {
            return Ok(service.clone());
        }
        let tab_base = (project.0.max(0) as u64).saturating_mul(1_u64 << 32);
        let config = BrowserServiceConfig::new(project, root.clone(), self.inner.views.clone())
            .with_tab_base(tab_base);
        let service = self.inner.factory.build(config);
        services.insert(project, service.clone());
        Ok(service)
    }

    fn remember_tabs(&self, project: ProjectId, view: &BrowserView) {
        let mut tabs = lock(&self.inner.tabs);
        for row in &view.tabs {
            tabs.insert(row.id, project);
        }
    }

    fn project_for_tab(&self, tab: TabId) -> Result<ProjectId, BrowserError> {
        lock(&self.inner.tabs)
            .get(&tab)
            .copied()
            .ok_or_else(|| BrowserError::Refused("browser tab not found".into()))
    }

    /// Current view, also refreshing the daemon's tab-to-project index.
    pub async fn view(&self, project: ProjectId) -> Result<BrowserView, BrowserError> {
        let service = self.service(project).await?;
        let view = service.view();
        self.remember_tabs(project, &view);
        Ok(view)
    }

    pub async fn admin(&self, admin: BrowserAdmin) -> Result<BrowserAdminReply, BrowserError> {
        match admin {
            BrowserAdmin::SetEnabled { project, enabled } => {
                let service = self.service(project).await?;
                service
                    .admin(BrowserAdmin::SetEnabled { project, enabled })
                    .await
            }
            BrowserAdmin::CloseTab { tab } => {
                self.close_tab(tab).await?;
                Ok(BrowserAdminReply::Ok)
            }
            BrowserAdmin::MoveTab { tab, to } => {
                self.move_tab(tab, to).await?;
                Ok(BrowserAdminReply::Ok)
            }
            BrowserAdmin::OpenFile { .. } => Err(BrowserError::Refused(
                "opening a project file needs an agent turn".into(),
            )),
        }
    }

    /// Resolve an MCP capability to the caller the service expects. The session and access
    /// never come from tool parameters.
    pub fn caller(
        &self,
        caps: &McpCaps,
        cap: &forge_core::hydra::McpCap,
    ) -> Result<(Caller, SessionId, BrowserAccess), BrowserError> {
        let scope = caps.scope(cap).ok_or_else(|| {
            BrowserError::Refused("unknown or expired browser MCP capability".into())
        })?;
        let access = scope.browser_access();
        if access == BrowserAccess::None {
            return Err(BrowserError::Refused(access.refusal().into()));
        }
        let session = caps.index_lead(cap).ok_or_else(|| {
            BrowserError::Refused("unknown or expired browser MCP capability".into())
        })?;
        Ok((Caller::Agent { session, access }, session, access))
    }

    pub async fn agent_call(
        &self,
        project: ProjectId,
        caller: Caller,
        call: BrowserCall,
    ) -> Result<forge_core::browser::BrowserReply, BrowserError> {
        let service = self.service(project).await?;
        let before = service.view();
        if let (Caller::Agent { session, .. }, BrowserCall::Navigate { .. }) = (caller, &call) {
            lock(&self.inner.pages).insert(session, project);
        }
        let result = service.call(caller, call).await;
        let after = service.view();
        self.remember_tabs(project, &after);
        self.publish_diff(project, &before, &after).await;
        result
    }

    pub async fn open_file(
        &self,
        caps: &McpCaps,
        cap: &forge_core::hydra::McpCap,
        project: ProjectId,
        path: &str,
    ) -> Result<BrowserAdminReply, BrowserError> {
        let (caller, session, _) = self.caller(caps, cap)?;
        let root = self.project_root(project).await?;
        let address = self
            .inner
            .preview
            .address(&root, session, path)
            .await
            .map_err(|err| match err {
                crate::preview_files::PreviewError::Refused(text) => BrowserError::Refused(text),
                crate::preview_files::PreviewError::Unavailable(text) => {
                    BrowserError::Backend(text)
                }
            })?;
        let url = HttpUrl::new(address.clone())
            .map_err(|err| BrowserError::Backend(format!("file address: {err}")))?;
        self.agent_call(project, caller, BrowserCall::Navigate { url })
            .await?;
        let view = self.view(project).await?;
        let tab = view
            .tabs
            .iter()
            .filter(|tab| matches!(tab.owner, TabOwner::Agent { session: s } if s == session))
            .map(|tab| tab.id)
            .max();
        Ok(BrowserAdminReply::Opened { url: address, tab })
    }

    pub async fn open_user_tab(
        &self,
        project: ProjectId,
        url: Option<HttpUrl>,
    ) -> Result<TabId, BrowserError> {
        let started = std::time::Instant::now();
        let service = self.service(project).await?;
        let before = service.view();
        let result = service.open_user_tab(project, url).await;
        let opened_ms = started.elapsed().as_millis();
        let after = service.view();
        self.remember_tabs(project, &after);
        self.publish_diff(project, &before, &after).await;
        tracing::debug!(target: "forge::browser::timing", opened_ms, published_ms = started.elapsed().as_millis(), ok = result.is_ok(), "new tab: daemon request done");
        result
    }

    pub async fn control(
        &self,
        tab: TabId,
        cmd: ControlCmd,
    ) -> Result<forge_core::browser::Control, BrowserError> {
        let project = self.project_for_tab(tab)?;
        let service = self.service(project).await?;
        let before = service.view();
        let result = service.control(tab, cmd);
        let after = service.view();
        self.remember_tabs(project, &after);
        self.publish_diff(project, &before, &after).await;
        result
    }

    pub async fn input(&self, tab: TabId, input: BrowserInput) -> Result<(), BrowserError> {
        let project = self.project_for_tab(tab)?;
        let service = self.service(project).await?;
        service.input(tab, input).await
    }

    pub async fn navigate_user_tab(&self, tab: TabId, url: HttpUrl) -> Result<(), BrowserError> {
        let project = self.project_for_tab(tab)?;
        let service = self.service(project).await?;
        let before = service.view();
        let result = service.navigate_user_tab(tab, url).await;
        let after = service.view();
        self.publish_diff(project, &before, &after).await;
        result
    }

    pub async fn history(&self, tab: TabId, step: HistoryStep) -> Result<(), BrowserError> {
        let project = self.project_for_tab(tab)?;
        let service = self.service(project).await?;
        let before = service.view();
        let result = service.history(tab, step).await;
        let after = service.view();
        self.publish_diff(project, &before, &after).await;
        result
    }

    /// Where a session's pages open: its own project, and for the assistant's chat the
    /// project the person has open, because the Browser panel shows that one. A page already
    /// open stays where it is until the session navigates.
    pub async fn place(
        &self,
        session: SessionId,
        navigates: bool,
    ) -> Result<ProjectId, BrowserError> {
        let last = lock(&self.inner.pages).get(&session).copied();
        if let Some(last) = last.filter(|_| !navigates) {
            return Ok(last);
        }
        blocking(&self.inner.store, move |store| {
            let own = store.session_row(session)?.session.project;
            if crate::assistant_wire::home(store)? != Some(own) {
                return Ok(own);
            }
            let open = crate::assistant_wire::open_project(store)?;
            Ok(open.map_or(own, |project| project.id))
        })
        .await
        .map_err(|err| BrowserError::Backend(format!("store: {err}")))
    }

    async fn running(&self) -> Vec<(ProjectId, BrowserService)> {
        let services = self.inner.services.lock().await;
        services
            .iter()
            .map(|(project, service)| (*project, service.clone()))
            .collect()
    }

    /// `own` is the deleted chat's project, `everywhere` is for the assistant's chat, whose
    /// pages open in any project.
    pub async fn end_session(&self, session: SessionId, own: ProjectId, everywhere: bool) {
        lock(&self.inner.pages).remove(&session);
        let running: Vec<(ProjectId, BrowserService)> = self
            .running()
            .await
            .into_iter()
            .filter(|(project, _)| everywhere || *project == own)
            .collect();
        for (project, service) in &running {
            let before = service.view();
            service.end_session(session).await;
            let after = service.view();
            self.publish_diff(*project, &before, &after).await;
        }
        let seen: Vec<ProjectId> = running.iter().map(|(project, _)| *project).collect();
        let swept = blocking(&self.inner.store, move |store| {
            let mut projects = store.projects()?;
            projects
                .retain(|project| (everywhere || project.id == own) && !seen.contains(&project.id));
            for project in projects {
                if let Err(err) = forge_browser::views::remove_agent_profile(&project.root, session)
                {
                    tracing::debug!(%err, session = session.0, "agent browser profile not removed");
                }
            }
            Ok(())
        })
        .await;
        if let Err(err) = swept {
            tracing::debug!(%err, session = session.0, "agent browser profiles not looked up");
        }
    }

    pub async fn end_turn(&self, session: SessionId) {
        let head = blocking(&self.inner.store, move |store| {
            store.head_by_session(session)
        })
        .await;
        let stays = matches!(head, Ok(None));
        for (project, service) in self.running().await {
            let before = service.view();
            service.end_turn(session, stays);
            let after = service.view();
            let open = |tab: &BrowserTabView| matches!(tab.owner, TabOwner::Agent { session: s } if s == session);
            if !after.tabs.iter().any(open) {
                let mut pages = lock(&self.inner.pages);
                if pages.get(&session) == Some(&project) {
                    pages.remove(&session);
                }
            }
            self.publish_diff(project, &before, &after).await;
        }
    }

    pub fn close_tabs_after_turns(&self, mut endings: tokio::sync::broadcast::Receiver<SessionId>) {
        let services = self.clone();
        tokio::spawn(async move {
            loop {
                match endings.recv().await {
                    Ok(session) => services.end_turn(session).await,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                        tracing::warn!(target: "forge::browser", missed, "missed turn endings; their tabs stay until closed");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    pub async fn set_device(
        &self,
        tab: TabId,
        preset: forge_core::browser::DevicePreset,
    ) -> Result<(), BrowserError> {
        let project = self.project_for_tab(tab)?;
        let service = self.service(project).await?;
        let before = service.view();
        let result = service.set_device(tab, preset).await;
        let after = service.view();
        self.publish_diff(project, &before, &after).await;
        result
    }

    pub async fn steer(&self, session: SessionId, text: String) -> Result<(), BrowserError> {
        let project = self.place(session, false).await?;
        let service = self.service(project).await?;
        let before = service.view();
        service.steer(session, text);
        let after = service.view();
        self.publish_diff(project, &before, &after).await;
        Ok(())
    }

    pub async fn move_tab(&self, tab: TabId, to: u32) -> Result<(), BrowserError> {
        let project = self.project_for_tab(tab)?;
        let service = self.service(project).await?;
        service.move_tab(tab, to)?;
        let view = service.view();
        self.remember_tabs(project, &view);
        let _ordered = self.inner.event_order.lock().await;
        if let Some(row) = view.tabs.iter().find(|row| row.id == tab) {
            self.publish(
                project,
                "browser.tab",
                BrowserEvent::Tab {
                    tab,
                    lifecycle: TabLifecycle::Changed,
                    row: durable_tab_row(row),
                },
            )
            .await;
        }
        Ok(())
    }

    pub async fn close_tab(&self, tab: TabId) -> Result<(), BrowserError> {
        let project = self.project_for_tab(tab)?;
        let service = self.service(project).await?;
        let before = service.view();
        let result = service.close_tab(tab).await;
        let after = service.view();
        self.publish_diff(project, &before, &after).await;
        if result.is_ok() {
            lock(&self.inner.tabs).remove(&tab);
        }
        result
    }

    pub async fn subscribe(
        &self,
        tab: TabId,
        hint: ViewportHint,
    ) -> Result<forge_browser::BrowserSub, BrowserError> {
        let project = self.project_for_tab(tab)?;
        let service = self.service(project).await?;
        service.subscribe(tab, hint).await
    }

    pub fn host_views(&self) -> mpsc::Receiver<BrowserPush> {
        self.inner.views.attach()
    }

    pub async fn view_failed(&self, tab: TabId, message: String) {
        tracing::warn!(target: "forge::browser", tab = tab.0, %message, "the Forge window could not open a browser view");
        let services = self
            .inner
            .services
            .lock()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for service in services {
            service.view_failed(tab, message.clone());
        }
    }

    pub async fn still(&self, tab: TabId) -> Result<Vec<u8>, BrowserError> {
        let project = self.project_for_tab(tab)?;
        self.service(project).await?.still(tab).await
    }

    /// Stop every project browser. Agent turns are independent and are not interrupted.
    pub async fn shutdown(&self) {
        self.inner.preview.shutdown().await;
        let services = {
            let mut guard = self.inner.services.lock().await;
            guard
                .drain()
                .map(|(_, service)| service)
                .collect::<Vec<_>>()
        };
        for service in services {
            if let Err(err) = service.shutdown().await {
                tracing::warn!(%err, "browser service shutdown failed");
            }
        }
    }

    async fn publish_diff(&self, project: ProjectId, before: &BrowserView, after: &BrowserView) {
        let _ordered = self.inner.event_order.lock().await;
        let before_rows = before
            .tabs
            .iter()
            .map(|row| (row.id, row))
            .collect::<HashMap<_, _>>();
        let after_rows = after
            .tabs
            .iter()
            .map(|row| (row.id, row))
            .collect::<HashMap<_, _>>();
        for row in &after.tabs {
            let lifecycle = match before_rows.get(&row.id) {
                None => Some(TabLifecycle::Opened),
                Some(old) if *old != row => Some(TabLifecycle::Changed),
                _ => None,
            };
            if let Some(lifecycle) = lifecycle {
                self.publish(
                    project,
                    "browser.tab",
                    BrowserEvent::Tab {
                        tab: row.id,
                        lifecycle,
                        row: durable_tab_row(row),
                    },
                )
                .await;
            }
            if before_rows
                .get(&row.id)
                .is_some_and(|old| old.control != row.control)
            {
                self.publish(
                    project,
                    "browser.control",
                    BrowserEvent::Control {
                        tab: row.id,
                        control: row.control,
                    },
                )
                .await;
            }
        }
        for row in &before.tabs {
            if !after_rows.contains_key(&row.id) {
                self.publish(
                    project,
                    "browser.tab",
                    BrowserEvent::Tab {
                        tab: row.id,
                        lifecycle: TabLifecycle::Closed,
                        row: durable_tab_row(row),
                    },
                )
                .await;
            }
        }
        let published = lock(&self.inner.published_steps)
            .get(&project)
            .copied()
            .unwrap_or(0);
        let mut high_water = published;
        for step in after
            .steps
            .iter()
            .filter(|step| step.seq > published)
            .cloned()
        {
            self.publish(
                project,
                "browser.step",
                BrowserEvent::Step { step: step.clone() },
            )
            .await;
            high_water = high_water.max(step.seq);
        }
        if high_water != published {
            lock(&self.inner.published_steps).insert(project, high_water);
        }
    }

    async fn publish(&self, project: ProjectId, kind: &str, event: BrowserEvent) {
        let payload = serde_json::to_value(event)
            .unwrap_or_else(|_| serde_json::json!({"browser_event":"serialization_failed"}));
        let new = NewEvent {
            topic: Topic::project(project),
            kind: kind.to_owned(),
            payload,
        };
        if let Err(err) = self.inner.hub.publish(new).await {
            tracing::warn!(%err, %kind, "browser event could not be published");
        }
    }
}
