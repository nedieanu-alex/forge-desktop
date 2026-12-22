use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use forge_core::ipc::IpcError;
use forge_core::ipc_seo::{
    AuditFinishedEvent, AuditId, AuditState, SeoBy, SeoFindingId, SeoRefusal, SeoReply, Severity,
    SiteId,
};
use forge_core::{ProjectId, now_ms, settings};
use forge_seo::crawl::{
    CancellationFlag, CrawlLimits, CrawlResult, MAX_PAGES_CAP, MAX_PAGES_DEFAULT, RATE_DEFAULT,
    RATE_MAX, crawl,
};
use forge_seo::fetch::{Fetcher, ReqwestFetcher};
use forge_seo::{Found, SiteOrigin, audit};
use forge_store::{AuditFinish, AuditRecord, PageRecord, SeoFindingRecord, SiteRecord, Store};
use tokio::sync::{Semaphore, watch};

use crate::hub::{EventHub, blocking};
use crate::server::{Shared, store_error};

pub const RESTART_REASON: &str = "Forge restarted while this audit was going";
pub const AUDIT_SLOTS: usize = 2;
pub const KEEP_AUDITS: u32 = 3;
pub const MAX_PAGES_MIN: u32 = 10;
const CANCEL_WAIT: Duration = Duration::from_secs(10);
const CANCEL_POLL: Duration = Duration::from_millis(50);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug)]
struct Running {
    audit: AuditId,
    cancel: CancellationFlag,
    done: watch::Receiver<bool>,
}

#[derive(Debug)]
struct RunsInner {
    running: Mutex<HashMap<SiteId, Running>>,
    slots: Arc<Semaphore>,
}

#[derive(Debug, Clone)]
pub struct SeoRuns {
    inner: Arc<RunsInner>,
}

impl Default for SeoRuns {
    fn default() -> Self {
        SeoRuns {
            inner: Arc::new(RunsInner {
                running: Mutex::new(HashMap::new()),
                slots: Arc::new(Semaphore::new(AUDIT_SLOTS)),
            }),
        }
    }
}

impl SeoRuns {
    pub fn running_count(&self) -> usize {
        lock(&self.inner.running).len()
    }

    pub fn running(&self, site: SiteId) -> Option<AuditId> {
        lock(&self.inner.running).get(&site).map(|run| run.audit)
    }

    pub async fn cancel_all(&self) -> u32 {
        let sites: Vec<SiteId> = lock(&self.inner.running).keys().copied().collect();
        let mut count = 0;
        for site in sites {
            count += self.cancel_site(site).await;
        }
        count
    }

    pub async fn cancel_site(&self, site: SiteId) -> u32 {
        let found = lock(&self.inner.running)
            .get(&site)
            .map(|run| (run.cancel.clone(), run.done.clone()));
        let Some((cancel, mut done)) = found else {
            return 0;
        };
        cancel.cancel();
        let _ = tokio::time::timeout(CANCEL_WAIT, done.wait_for(|finished| *finished)).await;
        1
    }
}

#[derive(Clone)]
pub struct AuditDeps {
    pub store: Arc<dyn Store>,
    pub hub: Arc<EventHub>,
    pub runs: SeoRuns,
    pub fetcher: Arc<dyn Fetcher>,
}

enum Outcome {
    Finished(Box<CrawlResult>, Vec<Found>),
    Cancelled,
    Failed(String),
}

pub fn limits(max_pages: Option<u64>, rate: Option<u64>) -> CrawlLimits {
    let pick = |value: Option<u64>, default: u32, min: u32, max: u32| {
        value
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(default)
            .clamp(min, max)
    };
    CrawlLimits {
        max_pages: pick(max_pages, MAX_PAGES_DEFAULT, MAX_PAGES_MIN, MAX_PAGES_CAP),
        per_second: pick(rate, RATE_DEFAULT, 1, RATE_MAX),
        ..CrawlLimits::default()
    }
}

pub async fn start_audit(
    deps: &AuditDeps,
    by: SeoBy,
    site: &SiteRecord,
    limits: CrawlLimits,
) -> Result<SeoReply, IpcError> {
    let origin = match SiteOrigin::parse(&site.origin) {
        Ok(origin) => origin,
        Err(err) => {
            return Ok(SeoReply::Refused(SeoRefusal::Invalid {
                field: "site".to_owned(),
                why: err.to_string(),
            }));
        }
    };
    let cancel = CancellationFlag::new();
    let (done_tx, done_rx) = watch::channel(false);
    {
        let mut running = lock(&deps.runs.inner.running);
        if let Some(run) = running.get(&site.id) {
            return Ok(SeoReply::Refused(SeoRefusal::Busy { audit: run.audit }));
        }
        running.insert(
            site.id,
            Running {
                audit: AuditId(0),
                cancel: cancel.clone(),
                done: done_rx,
            },
        );
    }
    let record = AuditRecord {
        id: AuditId(0),
        site: site.id,
        state: AuditState::Running,
        by,
        pages: 0,
        errors: 0,
        warnings: 0,
        notices: 0,
        robots: String::new(),
        sitemap: String::new(),
        error: None,
        started_ms: now_ms(),
        finished_ms: None,
    };
    let audit = match blocking(&deps.store, move |store| store.put_audit(&record)).await {
        Ok(audit) => audit,
        Err(err) => {
            lock(&deps.runs.inner.running).remove(&site.id);
            return Err(store_error(&err));
        }
    };
    if let Some(run) = lock(&deps.runs.inner.running).get_mut(&site.id) {
        run.audit = audit;
    }
    let site_id = site.id;
    let work = tokio::spawn(run(deps.clone(), origin, limits, cancel));
    let deps = deps.clone();
    tokio::spawn(async move {
        let outcome = match work.await {
            Ok(outcome) => outcome,
            Err(err) => {
                tracing::warn!(%err, audit = audit.0, "an SEO audit crashed");
                Outcome::Failed("the audit crashed inside Forge; run it again".to_owned())
            }
        };
        finish(&deps, site_id, audit, outcome).await;
        let _ = done_tx.send(true);
    });
    Ok(SeoReply::AuditStarted {
        site: site.id,
        audit,
    })
}

async fn cancelled(flag: &CancellationFlag) {
    while !flag.is_cancelled() {
        tokio::time::sleep(CANCEL_POLL).await;
    }
}

async fn run(
    deps: AuditDeps,
    origin: SiteOrigin,
    limits: CrawlLimits,
    cancel: CancellationFlag,
) -> Outcome {
    let slots = Arc::clone(&deps.runs.inner.slots);
    let permit = tokio::select! {
        permit = slots.acquire_owned() => permit,
        () = cancelled(&cancel) => return Outcome::Cancelled,
    };
    let Ok(_permit) = permit else {
        return Outcome::Failed("the audit slots closed".to_owned());
    };
    let result = crawl(deps.fetcher.as_ref(), &origin, limits, cancel.clone()).await;
    if cancel.is_cancelled() {
        return Outcome::Cancelled;
    }
    let found = audit(&result);
    Outcome::Finished(Box::new(result), found)
}

fn finish_of(state: AuditState, error: Option<String>) -> AuditFinish {
    AuditFinish {
        state,
        pages: 0,
        errors: 0,
        warnings: 0,
        notices: 0,
        robots: String::new(),
        sitemap: String::new(),
        error,
        at_ms: now_ms(),
    }
}

async fn finish(deps: &AuditDeps, site: SiteId, audit: AuditId, outcome: Outcome) {
    let finish = match outcome {
        Outcome::Finished(result, found) => save(deps, site, audit, &result, &found).await,
        Outcome::Cancelled => finish_of(AuditState::Cancelled, Some("cancelled".to_owned())),
        Outcome::Failed(error) => finish_of(AuditState::Failed, Some(error)),
    };
    let event = AuditFinishedEvent {
        site,
        audit,
        state: finish.state,
        pages: finish.pages,
        errors: finish.errors,
        warnings: finish.warnings,
        notices: finish.notices,
    };
    let saved = blocking(&deps.store, move |store| {
        store.finish_audit(audit, &finish)?;
        if finish.state == AuditState::Finished {
            store.prune_audits(site, KEEP_AUDITS)?;
        }
        Ok(())
    })
    .await;
    if let Err(err) = saved {
        tracing::warn!(%err, audit = audit.0, "an SEO audit could not be finished");
    }
    lock(&deps.runs.inner.running).remove(&site);
    if let Err(err) = deps.hub.publish(event.into_event()).await {
        tracing::warn!(%err, audit = audit.0, "the SEO audit event could not be published");
    }
}

async fn save(
    deps: &AuditDeps,
    site: SiteId,
    audit: AuditId,
    result: &CrawlResult,
    found: &[Found],
) -> AuditFinish {
    let pages: Vec<PageRecord> = result
        .pages
        .iter()
        .map(|page| PageRecord {
            url: page.url.clone(),
            status: page.status,
            title: page.title.clone(),
            description_chars: page
                .description
                .as_ref()
                .map(|text| u32::try_from(text.chars().count()).unwrap_or(u32::MAX)),
            h1: page.h1,
            canonical: page.canonical.clone(),
            noindex: page.noindex,
            depth: page.depth,
            ms: page.ms,
            bytes: page.bytes,
        })
        .collect();
    let findings: Vec<SeoFindingRecord> = found
        .iter()
        .map(|found| SeoFindingRecord {
            id: SeoFindingId(0),
            audit,
            site,
            rule: found.rule.id().to_owned(),
            severity: found.rule.severity(),
            url: found.url.clone(),
            detail: found.detail.clone(),
        })
        .collect();
    let count = |severity: Severity| {
        u32::try_from(
            found
                .iter()
                .filter(|f| f.rule.severity() == severity)
                .count(),
        )
        .unwrap_or(u32::MAX)
    };
    let mut finish = AuditFinish {
        state: AuditState::Finished,
        pages: u32::try_from(pages.len()).unwrap_or(u32::MAX),
        errors: count(Severity::Error),
        warnings: count(Severity::Warning),
        notices: count(Severity::Notice),
        robots: result.robots.to_string(),
        sitemap: result.sitemap.to_string(),
        error: None,
        at_ms: now_ms(),
    };
    let stored = blocking(&deps.store, move |store| {
        store.put_pages(audit, &pages)?;
        store.put_findings(audit, site, &findings)
    })
    .await;
    if let Err(err) = stored {
        finish = finish_of(
            AuditState::Failed,
            Some(format!("the audit could not be saved: {err}")),
        );
    }
    finish
}

pub(crate) fn fetcher(shared: &Shared) -> Result<Arc<dyn Fetcher>, forge_seo::fetch::FetchError> {
    if let Some(fetcher) = shared.seo_fetcher.get() {
        return Ok(Arc::clone(fetcher));
    }
    let built: Arc<dyn Fetcher> = Arc::new(ReqwestFetcher::new()?);
    Ok(Arc::clone(shared.seo_fetcher.get_or_init(|| built)))
}

async fn number(shared: &Shared, layer: ProjectId, key: &'static str) -> Option<u64> {
    crate::settings_wire::value(shared, layer, key)
        .await
        .ok()
        .flatten()
        .and_then(|value| value.as_u64())
}

pub(crate) async fn audit_run(
    shared: &Arc<Shared>,
    by: SeoBy,
    site: &SiteRecord,
) -> Result<SeoReply, IpcError> {
    let fetcher = match fetcher(shared) {
        Ok(fetcher) => fetcher,
        Err(err) => {
            return Ok(SeoReply::Refused(SeoRefusal::Unavailable {
                reason: format!("the crawler could not start: {err}"),
            }));
        }
    };
    let layer = site.project.unwrap_or(ProjectId(0));
    let limits = limits(
        number(shared, layer, settings::SEO_CRAWL_MAX_PAGES).await,
        number(shared, layer, settings::SEO_CRAWL_RATE).await,
    );
    let deps = AuditDeps {
        store: Arc::clone(&shared.store),
        hub: Arc::clone(&shared.hub),
        runs: shared.seo_runs.clone(),
        fetcher,
    };
    start_audit(&deps, by, site, limits).await
}

pub(crate) async fn cancel_site(shared: &Shared, site: SiteId) -> u32 {
    shared.seo_runs.cancel_site(site).await
}

pub fn fail_running_at_start(store: &dyn Store) {
    match store.fail_running_audits(RESTART_REASON, forge_core::now_ms()) {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, "SEO audits left running were failed"),
        Err(err) => tracing::warn!(%err, "could not fail SEO audits left running"),
    }
}
