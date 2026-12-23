use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use forge_core::agent::{
    AgentMode, ModelId, SessionPatch, SessionSettings, StartTurn, TurnId, TurnRow,
};
use forge_core::engine::{EngineKind, TurnEnd};
use forge_core::hydra::RoleId;
use forge_core::ipc::Reply;
use forge_core::ipc_m8::{LibraryCall, LibraryReply};
use forge_core::ipc_seo::{
    AuditState, DEEP_ALL, DEEP_AT_A_TIME, DEEP_CRAWL_FRESH_MS, DEEP_DETAIL_CHARS,
    DEEP_FINDINGS_PER_PART, DEEP_PAGES_CHECKED_MAX, DEEP_PART_BYTES, DEEP_PROOF_CHARS,
    DEEP_READS_PER_SPECIALIST, DEEP_REASON_CHARS, DEEP_RUNS_KEPT, DEEP_SUMMARY_CHARS,
    DEEP_TITLE_CHARS, DEEP_URL_CHARS, DEEP_URLS_PER_FINDING, DeepDiff, DeepEvent, DeepFindingId,
    DeepFindingRow, DeepHandIn, DeepId, DeepPage, DeepPageView, DeepPart, DeepPartChange,
    DeepPartRow, DeepPlan, DeepReport, DeepRow, DeepSeverity, DeepState, DeepView, PartState,
    SeoBy, SeoRefusal, SeoReply, SiteId,
};
use forge_core::surface::seo::deep::{SEO_DEEP_CHANGED, SEO_DEEP_FINISHED};
use forge_core::{ProjectId, SessionId, now_ms};
use forge_seo::SiteOrigin;
use forge_seo::deep as score;
use forge_seo::read::{Fetched, Pace, ReadError, Url, read, robots, slice};
use forge_seo::robots::Robots;
use forge_store::{DeepPartRecord, DeepRecord, SiteRecord, Store, StoreError};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;

use super::{Done, Fail, clean, internal, invalid, load_site, not_found, unavailable};
use crate::hub::blocking;
use crate::server::Shared;

pub const STOPPED_BY_RESTART: &str = "Forge restarted while this deep audit was going";
const STOPPED: &str = "the deep audit was stopped";
const PACK: &str = "seo";
const SCORING: &str = "Score your part only:";
const SPECIALIST_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const INTERRUPT_WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(100);
const PAGES_LOOKED_AT: u32 = 500;
const CACHE_BYTES: usize = 32 * 1024 * 1024;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

type Running = HashMap<SiteId, watch::Sender<bool>>;

#[derive(Debug, Default)]
struct Cache {
    pace: Pace,
    robots: Option<Robots>,
    pages: VecDeque<(String, Arc<Fetched>)>,
}

#[derive(Debug, Default)]
struct Reads {
    asked: Mutex<HashMap<SessionId, HashSet<String>>>,
    cache: tokio::sync::Mutex<Cache>,
}

#[derive(Debug, Clone, Default)]
pub struct DeepRuns {
    running: Arc<Mutex<Running>>,
    specialists: Arc<Mutex<HashMap<SessionId, SiteId>>>,
    reads: Arc<Mutex<HashMap<SiteId, Arc<Reads>>>>,
}

impl DeepRuns {
    fn claim(&self, site: SiteId) -> Option<watch::Receiver<bool>> {
        let mut running = lock(&self.running);
        if running.contains_key(&site) {
            return None;
        }
        let (stop, stopped) = watch::channel(false);
        running.insert(site, stop);
        Some(stopped)
    }

    pub fn lent(&self, session: SessionId, site: SiteId) -> bool {
        lock(&self.specialists).get(&session) == Some(&site)
    }

    fn lend(&self, session: SessionId, site: SiteId) {
        lock(&self.specialists).insert(session, site);
    }

    fn take_back(&self, session: SessionId) {
        lock(&self.specialists).remove(&session);
    }

    fn reads(&self, site: SiteId) -> Arc<Reads> {
        Arc::clone(lock(&self.reads).entry(site).or_default())
    }

    fn release(&self, site: SiteId) {
        lock(&self.reads).remove(&site);
        lock(&self.running).remove(&site);
        lock(&self.specialists).retain(|_, lent| *lent != site);
    }

    pub fn stop(&self, site: SiteId) -> bool {
        lock(&self.running)
            .get(&site)
            .is_some_and(|stop| stop.send(true).is_ok())
    }

    pub async fn stop_and_wait(&self, site: SiteId) {
        self.stop(site);
        let _ = tokio::time::timeout(INTERRUPT_WAIT, async {
            while lock(&self.running).contains_key(&site) {
                tokio::time::sleep(POLL).await;
            }
        })
        .await;
    }

    pub async fn stop_all(&self) {
        let sites: Vec<SiteId> = lock(&self.running).keys().copied().collect();
        for site in sites {
            self.stop_and_wait(site).await;
        }
    }
}

pub fn stop_running_at_start(store: &dyn Store) {
    match store.stop_running_deeps(STOPPED_BY_RESTART, now_ms()) {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, "deep audits left running were stopped"),
        Err(err) => tracing::warn!(%err, "could not stop deep audits left running"),
    }
}

fn row_of(record: &DeepRecord, parts: &[DeepPartRow]) -> DeepRow {
    DeepRow {
        id: record.id,
        state: record.state,
        started_ms: record.started_ms,
        finished_ms: record.finished_ms,
        score: (!record.state.active())
            .then(|| score::total(parts))
            .flatten(),
        pages: record.pages,
        checked_parts: parts
            .iter()
            .filter(|part| part.state == PartState::Checked)
            .count() as u32,
    }
}

struct Loaded {
    record: DeepRecord,
    parts: Vec<DeepPartRow>,
    findings: Vec<DeepFindingRow>,
}

impl Loaded {
    fn checked(&self) -> Vec<DeepPart> {
        self.parts
            .iter()
            .filter(|part| part.state == PartState::Checked)
            .map(|part| part.part)
            .collect()
    }

    fn row(&self) -> DeepRow {
        row_of(&self.record, &self.parts)
    }
}

fn read_run(s: &dyn Store, record: DeepRecord) -> Result<Loaded, StoreError> {
    let parts = s.deep_parts(record.id)?;
    let mut findings = s.deep_findings(record.id)?;
    let pages_of = |part: DeepPart| {
        parts
            .iter()
            .find(|row| row.part == part)
            .map_or(0, |row| row.pages_checked)
    };
    score::order(&mut findings, pages_of);
    let rows = parts
        .iter()
        .map(|part| DeepPartRow {
            part: part.part,
            state: part.state,
            score: part.score,
            reason: part.reason.clone(),
            summary: part.summary.clone(),
            session: part.session,
            findings: findings.iter().filter(|f| f.part == part.part).count() as u32,
        })
        .collect();
    Ok(Loaded {
        record,
        parts: rows,
        findings,
    })
}

fn chosen(
    s: &dyn Store,
    site: SiteId,
    wanted: Option<DeepId>,
    records: &[DeepRecord],
) -> Result<Result<Option<Loaded>, Vec<String>>, StoreError> {
    let found = match wanted {
        None => records.first().cloned(),
        Some(id) => match s.deep(id)?.filter(|record| record.site == site) {
            Some(record) => Some(record),
            None => {
                return Ok(Err(records
                    .iter()
                    .take(20)
                    .map(|record| record.id.0.to_string())
                    .collect()));
            }
        },
    };
    Ok(Ok(found.map(|record| read_run(s, record)).transpose()?))
}

fn effective_model(engine: EngineKind, model: Option<String>) -> Option<String> {
    let model = model.and_then(|model| ModelId::try_from(model.as_str()).ok());
    forge_engines::modes::resolve(AgentMode::Ask, engine, model.clone(), model)
        .model
        .map(|model| model.as_str().to_owned())
}

fn default_model(engine: EngineKind) -> Option<String> {
    (engine == EngineKind::Claude).then(|| "sonnet".to_owned())
}

async fn installed(shared: &Shared) -> Vec<EngineKind> {
    shared
        .turns
        .engines()
        .await
        .into_iter()
        .filter(|info| info.installed && info.acp.is_none())
        .map(|info| info.kind)
        .collect()
}

async fn pick(
    shared: &Shared,
    records: &[DeepRecord],
    engine: Option<EngineKind>,
    model: Option<String>,
) -> (EngineKind, Option<String>) {
    let installed = installed(shared).await;
    let last = records.first();
    let engine = engine
        .or_else(|| {
            last.map(|record| record.engine)
                .filter(|kind| installed.contains(kind))
        })
        .or_else(|| {
            installed
                .contains(&EngineKind::Claude)
                .then_some(EngineKind::Claude)
        })
        .or_else(|| installed.first().copied())
        .unwrap_or(EngineKind::Claude);
    let model = model
        .filter(|model| !model.trim().is_empty())
        .or_else(|| {
            last.filter(|record| record.engine == engine)
                .and_then(|record| record.model.clone())
        })
        .or_else(|| default_model(engine));
    (engine, effective_model(engine, model))
}

async fn pack_on(shared: &Shared, project: ProjectId) -> Done<bool> {
    Ok(blocking(&shared.store, move |s| s.settings_rows(project))
        .await
        .map(|rows| {
            crate::library_wire::packs_on(&rows, project)
                .iter()
                .any(|pack| pack.id == PACK)
        })?)
}

async fn fresh_audit(shared: &Shared, site: SiteId) -> Done<Option<forge_store::AuditRecord>> {
    let latest = blocking(&shared.store, move |s| s.latest_finished_audit(site)).await?;
    Ok(latest.filter(|audit| {
        audit
            .finished_ms
            .is_some_and(|at| now_ms() - at < DEEP_CRAWL_FRESH_MS)
    }))
}

async fn session_project(shared: &Shared, actor: Option<SessionId>) -> Done<Option<ProjectId>> {
    match actor {
        None => Ok(None),
        Some(me) => Ok(Some(
            blocking(&shared.store, move |s| s.session_row(me))
                .await?
                .session
                .project,
        )),
    }
}

pub(super) struct ViewQuery {
    pub site: SiteId,
    pub project: Option<ProjectId>,
    pub deep: Option<DeepId>,
    pub part: Option<DeepPart>,
    pub severity: Option<DeepSeverity>,
    pub cursor: u32,
    pub limit: u32,
}

pub(super) async fn view(
    shared: &Shared,
    actor: Option<SessionId>,
    query: ViewQuery,
) -> Done<SeoReply> {
    let record = load_site(shared, actor, query.site, false).await?;
    let site = record.id;
    let wanted = query.deep;
    let (records, found, summaries) = blocking(&shared.store, move |s| {
        let records = s.deeps(site)?;
        let found = chosen(s, site, wanted, &records)?;
        let mut summaries = Vec::new();
        for record in &records {
            summaries.push(read_run(s, record.clone())?.row());
        }
        Ok((records, found, summaries))
    })
    .await?;
    let found = found.map_err(|valid| {
        not_found(
            format!(
                "deep audit {} on site {}",
                wanted.map_or(0, |d| d.0),
                site.0
            ),
            valid,
        )
    })?;
    let project = record.project.or(query.project);
    let (engine, model) = pick(shared, &records, None, None).await;
    let plan = DeepPlan {
        engine,
        model,
        last_tokens: records
            .iter()
            .filter(|record| record.state == DeepState::Finished)
            .find_map(|record| record.tokens.filter(|tokens| *tokens > 0)),
        pack_on: match project {
            Some(project) => pack_on(shared, project).await?,
            None => false,
        },
        crawl_ms: fresh_audit(shared, site)
            .await?
            .and_then(|audit| audit.finished_ms),
        project,
    };
    let limit = query.limit.clamp(1, DEEP_ALL);
    let report = found.map(|loaded| {
        let row = loaded.row();
        let (headline, advice) = score::verdict(row.score, &loaded.findings);
        let matching: Vec<&DeepFindingRow> = loaded
            .findings
            .iter()
            .filter(|f| query.part.is_none_or(|part| f.part == part))
            .filter(|f| query.severity.is_none_or(|severity| f.severity == severity))
            .collect();
        let total = matching.len() as u32;
        let findings: Vec<DeepFindingRow> = matching
            .into_iter()
            .skip(query.cursor as usize)
            .take(limit as usize)
            .cloned()
            .collect();
        let next = query.cursor.saturating_add(findings.len() as u32);
        DeepReport {
            row,
            engine: loaded.record.engine,
            model: loaded.record.model.clone(),
            tokens: loaded.record.tokens,
            error: loaded.record.error.clone(),
            headline,
            advice,
            parts: loaded.parts,
            findings,
            total_findings: total,
            more: (next < total).then_some(next),
        }
    });
    Ok(SeoReply::Deep(Box::new(DeepView {
        site,
        plan,
        runs: summaries,
        report,
    })))
}

pub(super) async fn compare(
    shared: &Shared,
    actor: Option<SessionId>,
    site: SiteId,
    deep: Option<DeepId>,
    with: Option<DeepId>,
) -> Done<SeoReply> {
    let record = load_site(shared, actor, site, false).await?;
    let site = record.id;
    let found = blocking(&shared.store, move |s| {
        let mut runs = Vec::new();
        for record in s.deeps(site)? {
            if !record.state.active() {
                let loaded = read_run(s, record)?;
                if !loaded.checked().is_empty() {
                    runs.push(loaded);
                }
            }
        }
        Ok(runs)
    })
    .await?;
    let valid = || {
        found
            .iter()
            .map(|run| run.record.id.0.to_string())
            .collect::<Vec<_>>()
    };
    let now = match deep {
        None => found.first(),
        Some(id) => found.iter().find(|run| run.record.id == id),
    };
    let Some(now) = now else {
        return Err(not_found(
            format!("deep audit with a report on site {}", site.0),
            valid(),
        ));
    };
    let before = match with {
        None => found.iter().find(|run| run.record.id < now.record.id),
        Some(id) => found
            .iter()
            .find(|run| run.record.id == id && id != now.record.id),
    };
    let Some(before) = before else {
        return Err(not_found(
            format!("earlier deep audit to compare with on site {}", site.0),
            valid(),
        ));
    };
    let matched = score::compare(&before.findings, &now.findings, &now.checked());
    let score_of = |run: &Loaded, part: DeepPart| {
        run.parts
            .iter()
            .find(|row| row.part == part && row.state == PartState::Checked)
            .and_then(|row| row.score)
    };
    let parts = DeepPart::ALL
        .iter()
        .map(|part| DeepPartChange {
            part: *part,
            before: score_of(before, *part),
            now: score_of(now, *part),
        })
        .collect();
    Ok(SeoReply::DeepCompare(Box::new(DeepDiff {
        now: now.row(),
        before: before.row(),
        parts,
        fresh: matched.fresh,
        fixed: matched.fixed,
        still: matched.still,
        unknown: matched.unknown,
    })))
}

fn day(ms: i64) -> String {
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

fn file_name(origin: &str, day: &str) -> String {
    let host: String = origin
        .split_once("://")
        .map_or(origin, |(_, rest)| rest)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '-'
            }
        })
        .take(60)
        .collect();
    format!("deep-audit-{host}-{day}.html")
}

pub(super) async fn printable(
    shared: &Shared,
    actor: Option<SessionId>,
    site: SiteId,
    deep: Option<DeepId>,
) -> Done<SeoReply> {
    let record = load_site(shared, actor, site, false).await?;
    let site = record.id;
    let found = blocking(&shared.store, move |s| {
        let records = s.deeps(site)?;
        chosen(s, site, deep, &records)
    })
    .await?;
    let Ok(Some(run)) = found else {
        return Err(not_found(
            format!("deep audit on site {}", site.0),
            Vec::new(),
        ));
    };
    let row = run.row();
    let (headline, advice) = score::verdict(row.score, &run.findings);
    let day = day(row.started_ms);
    let html = score::printable(&score::Printable {
        site: &record.origin,
        date: &format!("{day} (UTC) · {} pages", row.pages),
        score: row.score,
        headline: &headline,
        advice: &advice,
        parts: &run.parts,
        findings: &run.findings,
    });
    Ok(SeoReply::DeepPrintable {
        deep: row.id,
        name: file_name(&record.origin, &day),
        html,
    })
}

pub(super) async fn fix_rows(
    shared: &Shared,
    site: SiteId,
    deep: DeepId,
    wanted: Vec<i64>,
) -> Done<Vec<DeepFindingRow>> {
    let found = blocking(&shared.store, move |s| {
        let records = s.deeps(site)?;
        chosen(s, site, Some(deep), &records)
    })
    .await?;
    let run = match found {
        Ok(Some(run)) => run,
        Ok(None) => return Err(not_found(format!("deep audit {}", deep.0), Vec::new())),
        Err(valid) => {
            return Err(not_found(
                format!("deep audit {} on site {}", deep.0, site.0),
                valid,
            ));
        }
    };
    let mut rows = Vec::new();
    for id in wanted {
        let Some(row) = run.findings.iter().find(|f| f.id == DeepFindingId(id)) else {
            return Err(not_found(
                format!("finding {id} in deep audit {}", deep.0),
                run.findings
                    .iter()
                    .take(20)
                    .map(|f| f.id.0.to_string())
                    .collect(),
            ));
        };
        rows.push(row.clone());
    }
    Ok(rows)
}

const NOT_A_SPECIALIST: &str = "only the specialists of a running deep audit use seo.page; read seo.audit, seo.findings and seo.pages for the crawl";

pub(super) async fn page(
    shared: &Shared,
    actor: Option<SessionId>,
    site: SiteId,
    address: &str,
    view: DeepPageView,
    cursor: u32,
) -> Done<SeoReply> {
    let Some(me) = actor.filter(|me| shared.seo_deeps.lent(*me, site)) else {
        return Err(unavailable(NOT_A_SPECIALIST));
    };
    let record = load_site(shared, actor, site, false).await?;
    let origin = SiteOrigin::parse(&record.origin)
        .map_err(|_| internal("the site's address is not valid"))?;
    let url = score::address(&origin, address)
        .and_then(|path| origin.join(&path))
        .ok_or_else(|| {
            invalid(
                "address",
                format!(
                    "\"{}\" is not an address on {origin}; use a path like /services",
                    clean(address, 60)
                ),
            )
        })?;
    let key = url.to_string();
    let reads = shared.seo_deeps.reads(site);
    let (new, left) = {
        let mut asked = lock(&reads.asked);
        let mine = asked.entry(me).or_default();
        let new = !mine.contains(&key);
        if new && mine.len() >= DEEP_READS_PER_SPECIALIST {
            return Err(unavailable(format!(
                "you have read {DEEP_READS_PER_SPECIALIST} addresses, the limit for one specialist; judge from what you have and hand in"
            )));
        }
        mine.insert(key.clone());
        (new, DEEP_READS_PER_SPECIALIST - mine.len())
    };
    let fetched = match cached(shared, &reads, &origin, &key, url).await? {
        Ok(found) => found,
        Err(ReadError::Fetch(err)) => {
            return Err(unavailable(format!(
                "that address could not be read: {err}; say so in your finding or try another"
            )));
        }
        Err(err) => {
            if new && let Some(mine) = lock(&reads.asked).get_mut(&me) {
                mine.remove(&key);
            }
            return Err(unavailable(format!("{err}; leave that address out")));
        }
    };
    let document = fetched.document(view);
    let total = u32::try_from(document.len()).unwrap_or(u32::MAX);
    let (part, next) = slice(&document, cursor as usize, DEEP_PART_BYTES);
    Ok(SeoReply::DeepPage(Box::new(DeepPage {
        site,
        url: fetched.url.to_string(),
        status: fetched.reply.status,
        ms: fetched.reply.ms,
        bytes: fetched.bytes(),
        content_type: fetched.reply.content_type.clone(),
        view,
        part: part.to_owned(),
        cursor,
        next: next.and_then(|next| u32::try_from(next).ok()),
        total,
        reads_left: u32::try_from(left).unwrap_or(0),
    })))
}

async fn cached(
    shared: &Shared,
    reads: &Reads,
    origin: &SiteOrigin,
    key: &str,
    url: Url,
) -> Done<Result<Arc<Fetched>, ReadError>> {
    let mut cache = reads.cache.lock().await;
    if let Some((_, found)) = cache.pages.iter().find(|(known, _)| known == key) {
        return Ok(Ok(Arc::clone(found)));
    }
    let fetcher = crate::seo_runs::fetcher(shared)
        .map_err(|err| internal(format!("the page reader could not start: {err}")))?;
    let Cache {
        pace,
        robots: known,
        ..
    } = &mut *cache;
    let rules = match known {
        Some(rules) => rules,
        None => known.insert(robots(fetcher.as_ref(), origin, pace).await),
    };
    let found = match read(fetcher.as_ref(), origin, rules, pace, url).await {
        Ok(found) => Arc::new(found),
        Err(err) => return Ok(Err(err)),
    };
    cache.pages.push_back((key.to_owned(), Arc::clone(&found)));
    let mut held: usize = cache.pages.iter().map(|(_, p)| p.reply.body.len()).sum();
    while held > CACHE_BYTES
        && let Some((_, gone)) = cache.pages.pop_front()
    {
        held -= gone.reply.body.len();
    }
    Ok(Ok(found))
}

struct Job {
    shared: Arc<Shared>,
    record: DeepRecord,
    site: SiteRecord,
    root: PathBuf,
    linked: bool,
    prompts: HashMap<DeepPart, String>,
    stopped: watch::Receiver<bool>,
}

async fn publish(shared: &Shared, site: SiteId, deep: DeepId, kind: &str) {
    let counted = blocking(&shared.store, move |s| {
        let Some(record) = s.deep(deep)? else {
            return Ok(None);
        };
        let parts = s.deep_parts(deep)?;
        let findings = s.deep_findings(deep)?.len() as u32;
        Ok(Some((record.state, parts, findings)))
    })
    .await;
    let Ok(Some((state, parts, findings))) = counted else {
        return;
    };
    let count = |wanted| parts.iter().filter(|part| part.state == wanted).count() as u32;
    let event = DeepEvent {
        site,
        deep,
        state,
        checked: count(PartState::Checked),
        not_checked: count(PartState::NotChecked),
        findings,
    };
    if let Err(err) = shared.hub.publish(event.into_event(kind)).await {
        tracing::warn!(%err, "the deep audit event could not be published");
    }
}

async fn role_prompts(
    shared: &Shared,
    root: Option<PathBuf>,
    project: ProjectId,
) -> Done<HashMap<DeepPart, String>> {
    let rows = blocking(&shared.store, move |s| s.settings_rows(project)).await?;
    let packs = crate::library_wire::packs_on(&rows, project);
    let dirs = crate::library_wire::role_dirs(root.as_deref(), Some(&shared.data));
    let mut prompts = HashMap::new();
    for part in DeepPart::ALL {
        let id = RoleId::try_from(part.role_id().as_str())
            .map_err(|_| internal("a specialist role has a bad id"))?;
        let role = crate::library_wire::find_role(&dirs, &packs, &id).ok_or_else(|| {
            unavailable(format!(
                "the role {} is missing; turn the SEO skill pack on in Settings",
                part.role_id()
            ))
        })?;
        prompts.insert(*part, role.prompt);
    }
    Ok(prompts)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run(
    shared: &Shared,
    actor: Option<SessionId>,
    by: SeoBy,
    id: SiteId,
    project: Option<ProjectId>,
    engine: Option<EngineKind>,
    model: Option<String>,
) -> Done<SeoReply> {
    let site = load_site(shared, actor, id, true).await?;
    let project = project_for(shared, actor, &site, project).await?;
    let root = blocking(&shared.store, |s| s.projects())
        .await?
        .into_iter()
        .find(|known| known.id == project)
        .map(|known| known.root)
        .ok_or_else(|| not_found(format!("project {}", project.0), Vec::new()))?;
    if let Some(model) = &model
        && ModelId::try_from(model.as_str()).is_err()
    {
        return Err(invalid("model", "that is not a model id"));
    }
    let site_id = site.id;
    let records = blocking(&shared.store, move |s| s.deeps(site_id)).await?;
    let (engine, model) = pick(shared, &records, engine, model).await;
    if !installed(shared).await.contains(&engine) {
        return Err(unavailable(
            "that engine is not installed on this PC; pick another one",
        ));
    }
    let Some(stopped) = shared.seo_deeps.claim(site.id) else {
        return Err(unavailable(format!(
            "a deep audit of site {} is already running; wait for seo.deep.finished or stop it",
            site.id.0
        )));
    };
    let person = by_the_person(actor);
    match prepare(shared, person, by, &site, project, &root, engine, model).await {
        Ok((record, prompts)) => {
            let Some(arc) = shared.arc() else {
                shared.seo_deeps.release(site.id);
                return Err(internal("the daemon is shutting down"));
            };
            let deep = record.id;
            let linked = site.project.is_some();
            let job = Job {
                shared: arc,
                root: if linked { root } else { PathBuf::new() },
                record,
                site,
                linked,
                prompts,
                stopped,
            };
            publish(shared, site_id, deep, SEO_DEEP_CHANGED).await;
            tokio::spawn(drive(job));
            Ok(SeoReply::DeepStarted {
                site: site_id,
                deep,
            })
        }
        Err(err) => {
            shared.seo_deeps.release(site.id);
            Err(err)
        }
    }
}

const PERSON_TURNS_PACK_ON: &str =
    "the SEO skill pack is off; a person turns the SEO pack on in Settings > Skills";

fn by_the_person(actor: Option<SessionId>) -> bool {
    actor.is_none()
        && crate::surface_wire::current_workflow().is_none()
        && crate::surface_wire::current_device().is_none()
}

async fn project_for(
    shared: &Shared,
    actor: Option<SessionId>,
    site: &SiteRecord,
    project: Option<ProjectId>,
) -> Done<ProjectId> {
    let own = session_project(shared, actor).await?;
    site.project.or(own).or(project).ok_or_else(|| {
        unavailable(
            "open a project first: the specialists need one to run in, and this site has no linked project",
        )
    })
}

pub(crate) async fn card_notes(
    shared: &Shared,
    me: SessionId,
    id: SiteId,
    project: Option<ProjectId>,
    engine: Option<EngineKind>,
    model: Option<String>,
) -> Result<Vec<String>, String> {
    let said = |err: Fail| match err {
        Fail::Ipc(err) => err.message,
        Fail::Refused(SeoRefusal::Unavailable { reason }) => reason,
        Fail::Refused(refusal) => format!("{refusal:?}"),
    };
    let actor = Some(me);
    let site = load_site(shared, actor, id, true).await.map_err(said)?;
    let project = project_for(shared, actor, &site, project)
        .await
        .map_err(said)?;
    if !pack_on(shared, project).await.map_err(said)? {
        return Err(PERSON_TURNS_PACK_ON.to_owned());
    }
    let site_id = site.id;
    let records = blocking(&shared.store, move |s| s.deeps(site_id))
        .await
        .map_err(|err| err.to_string())?;
    let last = records
        .iter()
        .filter(|record| record.state == DeepState::Finished)
        .find_map(|record| record.tokens.filter(|tokens| *tokens > 0));
    let (engine, model) = pick(shared, &records, engine, model).await;
    Ok(vec![
        format!("site {}", clean(&site.origin, 160)),
        format!(
            "engine {} · model {}",
            serde_json::to_value(engine)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default(),
            model.as_deref().map_or_else(
                || "the engine's default".to_owned(),
                |model| clean(model, 64)
            ),
        ),
        last.map_or_else(
            || "no earlier run to tell the tokens from".to_owned(),
            |tokens| format!("the last run used {tokens} tokens"),
        ),
    ])
}

#[allow(clippy::too_many_arguments)]
async fn prepare(
    shared: &Shared,
    person: bool,
    by: SeoBy,
    site: &SiteRecord,
    project: ProjectId,
    root: &std::path::Path,
    engine: EngineKind,
    model: Option<String>,
) -> Done<(DeepRecord, HashMap<DeepPart, String>)> {
    if !pack_on(shared, project).await? {
        if !person {
            return Err(unavailable(PERSON_TURNS_PACK_ON));
        }
        let call = LibraryCall::PackSet {
            project,
            id: PACK.to_owned(),
            on: true,
        };
        match crate::library_wire::handle(shared, None, call)
            .await
            .map_err(Fail::Ipc)?
        {
            Reply::Library {
                reply: LibraryReply::Switched { .. },
            } => {}
            _ => {
                return Err(unavailable(
                    "the SEO skill pack could not be turned on; turn it on in Settings and try again",
                ));
            }
        }
    }
    let linked_root = site.project.map(|_| root.to_path_buf());
    let prompts = role_prompts(shared, linked_root, project).await?;
    let mut record = DeepRecord {
        id: DeepId(0),
        site: site.id,
        state: DeepState::Crawling,
        by,
        engine,
        model,
        project,
        pages: 0,
        tokens: None,
        error: None,
        started_ms: now_ms(),
        finished_ms: None,
    };
    let stored = record.clone();
    record.id = blocking(&shared.store, move |s| {
        let id = s.put_deep(&stored)?;
        for part in DeepPart::ALL {
            s.put_deep_part(id, &empty_part(*part))?;
        }
        Ok(id)
    })
    .await?;
    Ok((record, prompts))
}

fn empty_part(part: DeepPart) -> DeepPartRecord {
    DeepPartRecord {
        part,
        state: PartState::Waiting,
        score: None,
        reason: None,
        summary: String::new(),
        session: None,
        pages_checked: 0,
    }
}

async fn until_stopped(stopped: &mut watch::Receiver<bool>) {
    if stopped.wait_for(|stop| *stop).await.is_err() {
        std::future::pending::<()>().await;
    }
}

async fn crawl(job: &mut Job) -> Result<u32, String> {
    let shared = Arc::clone(&job.shared);
    let site = job.site.id;
    let said = |err: Fail| match err {
        Fail::Ipc(err) => err.message,
        Fail::Refused(refusal) => format!("{refusal:?}"),
    };
    let audit = match fresh_audit(&shared, site).await.map_err(said)? {
        Some(audit) => audit,
        None => {
            let started = crate::seo_runs::audit_run(&shared, job.record.by, &job.site)
                .await
                .map_err(|err| err.message)?;
            let audit = match started {
                SeoReply::AuditStarted { audit, .. } => audit,
                SeoReply::Refused(forge_core::ipc_seo::SeoRefusal::Busy { audit }) => audit,
                _ => return Err("the site could not be crawled".to_owned()),
            };
            loop {
                let found = blocking(&shared.store, move |s| s.audit(audit))
                    .await
                    .map_err(|err| err.to_string())?
                    .ok_or_else(|| "the crawl was removed".to_owned())?;
                if found.state != AuditState::Running {
                    break found;
                }
                tokio::select! {
                    () = until_stopped(&mut job.stopped) => return Err(STOPPED.to_owned()),
                    () = tokio::time::sleep(POLL) => {}
                }
            }
        }
    };
    if audit.state != AuditState::Finished {
        return Err(format!(
            "the crawl did not finish: {}",
            audit.error.unwrap_or_else(|| audit.state.to_string())
        ));
    }
    let id = audit.id;
    let answered = blocking(&shared.store, move |s| {
        Ok(s.pages(id, 0, PAGES_LOOKED_AT)?
            .iter()
            .any(|page| (200..400).contains(&page.status)))
    })
    .await
    .map_err(|err| err.to_string())?;
    if !answered {
        return Err("the site could not be reached: the crawl got no page from it".to_owned());
    }
    Ok(audit.pages)
}

async fn save(shared: &Shared, record: &DeepRecord) {
    let stored = record.clone();
    if let Err(err) = blocking(&shared.store, move |s| s.update_deep(&stored)).await {
        tracing::warn!(%err, "a deep audit could not be saved");
    }
}

fn without_scoring(role: &str) -> String {
    role.split("\n\n")
        .filter(|paragraph| !paragraph.trim_start().starts_with(SCORING))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn task(job: &Job, part: DeepPart) -> String {
    let role = without_scoring(job.prompts.get(&part).map_or("", String::as_str));
    let code = if job.linked {
        "This site is linked to the project you are in; you may read its files."
    } else {
        "You have no source code for this site."
    };
    format!(
        "{role}\n\n## Your task\n\nSite number {site}, address {origin}. This is deep audit {deep}; your part is `{part}`. \
         Forge crawled {pages} pages of it; read them with forge_read(\"seo.audit\", {{\"site\": {site}}}), \"seo.findings\" and \"seo.pages\". {code}\n\
         Read a page with forge_read(\"seo.page\", {{\"site\": {site}, \"address\": \"/\", \"view\": \"head|text|images|html\"}}); robots.txt, sitemaps and llms.txt the same way. At most {cap} addresses. Do not use your own web tools or a browser.\n\n\
         Hand in your result once with forge_do(\"seo.deep.submit\", {{\"deep\": {deep}, \"part\": \"{part}\", \"checked\": true, \"pages_checked\": <pages you looked at>, \"summary\": \"...\", \"findings\": [{{\"title\", \"detail\", \"proof\", \"urls\": [addresses on this site], \"severity\": \"high|medium|low\", \"site_wide\": false}}]}}). \
         If your part cannot be checked, send \"checked\": false with a \"reason\". A refused hand-in says what to fix: fix it and send it again. \
         Group one fault across pages into one finding. Do not give a score; Forge works scores out. Change nothing.",
        site = job.site.id.0,
        origin = job.site.origin,
        deep = job.record.id.0,
        pages = job.record.pages,
        cap = DEEP_READS_PER_SPECIALIST,
    )
}

async fn set_part(shared: &Shared, deep: DeepId, part: DeepPartRecord) {
    if let Err(err) = blocking(&shared.store, move |s| s.put_deep_part(deep, &part)).await {
        tracing::warn!(%err, "a deep audit part could not be saved");
    }
}

async fn part_of(shared: &Shared, deep: DeepId, part: DeepPart) -> Option<DeepPartRecord> {
    blocking(&shared.store, move |s| s.deep_parts(deep))
        .await
        .ok()?
        .into_iter()
        .find(|row| row.part == part)
}

async fn not_checked(shared: &Shared, deep: DeepId, part: DeepPart, reason: &str) {
    let mut row = part_of(shared, deep, part)
        .await
        .unwrap_or_else(|| empty_part(part));
    if row.state == PartState::Checked || (row.state == PartState::NotChecked) {
        return;
    }
    row.state = PartState::NotChecked;
    row.reason = Some(clean(reason, DEEP_REASON_CHARS));
    set_part(shared, deep, row).await;
}

async fn turns_of(shared: &Shared, session: SessionId) -> Vec<TurnRow> {
    blocking(&shared.store, move |s| s.turns(session))
        .await
        .unwrap_or_default()
}

async fn ended(shared: &Shared, session: SessionId, turn: TurnId) -> TurnRow {
    let mut endings = shared.turns.turn_endings();
    loop {
        if let Some(row) = turns_of(shared, session)
            .await
            .into_iter()
            .find(|row| row.id == turn && row.ended_ms.is_some())
        {
            return row;
        }
        tokio::select! {
            _ = endings.changed() => {}
            () = tokio::time::sleep(POLL) => {}
        }
    }
}

async fn open_session(job: &Job, part: DeepPart) -> Result<SessionId, String> {
    let shared = &job.shared;
    let session = shared
        .turns
        .create_session(job.record.project)
        .await
        .map_err(|err| err.to_string())?
        .session
        .id;
    let model = job
        .record
        .model
        .as_deref()
        .and_then(|model| ModelId::try_from(model).ok());
    let settings = SessionSettings {
        engine: job.record.engine,
        model: model.clone(),
        ask_model: model,
        mode: AgentMode::Ask,
        ..SessionSettings::default()
    };
    shared
        .turns
        .update_session(
            session,
            SessionPatch {
                title: Some(format!("Deep audit {}: {}", job.record.id.0, part.label())),
                settings: Some(settings),
            },
        )
        .await
        .map_err(|err| err.to_string())?;
    Ok(session)
}

fn working_folders(job: &Job) -> Result<(PathBuf, PathBuf), String> {
    if job.linked {
        return Ok((job.root.clone(), job.root.clone()));
    }
    let folder = job
        .shared
        .data
        .tmp_dir()
        .map_err(|err| err.to_string())?
        .join("seo-deep")
        .join(job.record.id.0.to_string());
    std::fs::create_dir_all(&folder).map_err(|err| err.to_string())?;
    Ok((folder.clone(), folder))
}

async fn specialist(job: Arc<Job>, part: DeepPart) {
    let shared = Arc::clone(&job.shared);
    let deep = job.record.id;
    let mut stopped = job.stopped.clone();
    if *stopped.borrow() {
        return not_checked(&shared, deep, part, STOPPED).await;
    }
    let started = async {
        let (root, cwd) = working_folders(&job)?;
        let session = open_session(&job, part).await?;
        shared.seo_deeps.lend(session, job.site.id);
        let mut row = empty_part(part);
        row.state = PartState::Running;
        row.session = Some(session);
        set_part(&shared, deep, row).await;
        let model = job
            .record
            .model
            .as_deref()
            .and_then(|model| ModelId::try_from(model).ok());
        let start = StartTurn {
            session,
            prompt: task(&job, part),
            mode: AgentMode::Ask,
            engine: job.record.engine,
            model,
            effort: None,
            attachments: Vec::new(),
            approves_plan: None,
            acp: None,
        };
        let turn = shared
            .turns
            .start_turn_in(start, root, cwd, None)
            .await
            .map_err(|err| format!("the specialist did not start: {err}"))?;
        Ok::<_, String>((session, turn))
    }
    .await;
    let (session, turn) = match started {
        Ok(found) => found,
        Err(why) => return not_checked(&shared, deep, part, &why).await,
    };
    publish(&shared, job.site.id, deep, SEO_DEEP_CHANGED).await;
    let why = tokio::select! {
        row = ended(&shared, session, turn) => match row.outcome {
            Some(TurnEnd::Completed { .. }) => "the specialist ended without handing in a result",
            Some(TurnEnd::Interrupted) => "the specialist was stopped before handing in",
            _ => "the engine failed before the specialist handed in",
        },
        () = until_stopped(&mut stopped) => {
            shared.turns.interrupt_turn(turn).await;
            let _ = tokio::time::timeout(INTERRUPT_WAIT, ended(&shared, session, turn)).await;
            STOPPED
        }
        () = tokio::time::sleep(SPECIALIST_TIMEOUT) => {
            shared.turns.interrupt_turn(turn).await;
            "the specialist took longer than 20 minutes and was stopped"
        }
    };
    shared.seo_deeps.take_back(session);
    not_checked(&shared, deep, part, why).await;
    publish(&shared, job.site.id, deep, SEO_DEEP_CHANGED).await;
}

async fn drive(mut job: Job) {
    let shared = Arc::clone(&job.shared);
    let (site, deep) = (job.site.id, job.record.id);
    match crawl(&mut job).await {
        Ok(pages) => {
            job.record.pages = pages;
            job.record.state = DeepState::Running;
            save(&shared, &job.record).await;
            publish(&shared, site, deep, SEO_DEEP_CHANGED).await;
            let job_arc = Arc::new(job);
            let slots = Arc::new(Semaphore::new(DEEP_AT_A_TIME));
            let mut all = JoinSet::new();
            for part in DeepPart::ALL {
                let job = Arc::clone(&job_arc);
                let slot = Arc::clone(&slots).acquire_owned().await;
                let part = *part;
                all.spawn(async move {
                    let _slot = slot;
                    specialist(job, part).await;
                });
            }
            while let Some(done) = all.join_next().await {
                if let Err(err) = done {
                    tracing::warn!(%err, "a deep audit specialist crashed");
                }
            }
            finish(&job_arc, None).await;
        }
        Err(why) => finish(&Arc::new(job), Some(why)).await,
    }
    shared.seo_deeps.release(site);
    publish(&shared, site, deep, SEO_DEEP_FINISHED).await;
}

async fn finish(job: &Arc<Job>, failed: Option<String>) {
    let shared = &job.shared;
    let (site, deep) = (job.site.id, job.record.id);
    let stopped = *job.stopped.borrow();
    for part in DeepPart::ALL {
        let why = if stopped {
            STOPPED
        } else {
            failed.as_deref().unwrap_or("the specialist did not finish")
        };
        not_checked(shared, deep, *part, why).await;
    }
    let parts = blocking(&shared.store, move |s| s.deep_parts(deep))
        .await
        .unwrap_or_default();
    let mut tokens = 0u64;
    for session in parts.iter().filter_map(|part| part.session) {
        for turn in turns_of(shared, session).await {
            tokens = tokens
                .saturating_add(turn.input_tokens.unwrap_or(0))
                .saturating_add(turn.output_tokens.unwrap_or(0));
        }
    }
    let any = parts.iter().any(|part| part.state == PartState::Checked);
    let mut record = job.record.clone();
    record.state = match (stopped, &failed) {
        (true, _) => DeepState::Stopped,
        (false, Some(_)) => DeepState::Failed,
        (false, None) if any => DeepState::Finished,
        (false, None) => DeepState::Failed,
    };
    record.error = match record.state {
        DeepState::Stopped => Some(STOPPED.to_owned()),
        DeepState::Failed => Some(clean(
            failed
                .as_deref()
                .unwrap_or("no specialist handed in a result"),
            DEEP_REASON_CHARS,
        )),
        _ => None,
    };
    record.tokens = (tokens > 0).then_some(tokens);
    record.finished_ms = Some(now_ms());
    if !job.linked
        && let Ok((folder, _)) = working_folders(job)
        && let Err(err) = std::fs::remove_dir_all(&folder)
    {
        tracing::debug!(%err, "a deep audit folder could not be removed");
    }
    save(shared, &record).await;
    if let Err(err) = blocking(&shared.store, move |s| s.prune_deeps(site, DEEP_RUNS_KEPT)).await {
        tracing::warn!(%err, "old deep audits could not be pruned");
    }
}

pub(super) async fn stop(shared: &Shared, actor: Option<SessionId>, id: SiteId) -> Done<SeoReply> {
    let site = load_site(shared, actor, id, true).await?.id;
    let latest = blocking(&shared.store, move |s| s.deeps(site))
        .await?
        .into_iter()
        .find(|record| record.state.active());
    match latest {
        Some(record) if shared.seo_deeps.stop(site) => Ok(SeoReply::DeepStopped {
            site,
            deep: record.id,
        }),
        _ => Err(unavailable(format!(
            "no deep audit of site {} is running",
            site.0
        ))),
    }
}

fn text(field: &str, value: &str, max: usize, why: &str) -> Done<String> {
    let value = value.trim();
    let length = value.chars().count();
    if length == 0 {
        return Err(invalid(field, why));
    }
    if length > max {
        return Err(invalid(
            field,
            format!("at most {max} characters; shorten it"),
        ));
    }
    Ok(clean(value, max))
}

fn checked_findings(origin: &SiteOrigin, hand: &DeepHandIn) -> Done<Vec<DeepFindingRow>> {
    if hand.findings.len() > DEEP_FINDINGS_PER_PART {
        return Err(invalid(
            "findings",
            format!(
                "at most {DEEP_FINDINGS_PER_PART}; group one fault across pages into one finding"
            ),
        ));
    }
    let mut rows = Vec::new();
    for (index, finding) in hand.findings.iter().enumerate() {
        let at = |name: &str| format!("findings[{index}].{name}");
        let severity: DeepSeverity = finding
            .severity
            .parse()
            .map_err(|_| invalid(&at("severity"), "say high, medium or low"))?;
        if finding.urls.is_empty() || finding.urls.len() > DEEP_URLS_PER_FINDING {
            return Err(invalid(
                &at("urls"),
                format!("give 1 to {DEEP_URLS_PER_FINDING} addresses on this site"),
            ));
        }
        let mut urls = Vec::new();
        for url in &finding.urls {
            let found = (url.chars().count() <= DEEP_URL_CHARS)
                .then(|| score::address(origin, url))
                .flatten()
                .ok_or_else(|| {
                    invalid(
                        &at("urls"),
                        format!(
                            "\"{}\" is not an address on {origin}; use a path like /services",
                            clean(url, 60)
                        ),
                    )
                })?;
            if !urls.contains(&found) {
                urls.push(found);
            }
        }
        rows.push(DeepFindingRow {
            id: DeepFindingId(0),
            part: hand.part,
            severity,
            title: text(
                &at("title"),
                &finding.title,
                DEEP_TITLE_CHARS,
                "say the problem in a few words",
            )?,
            detail: text(
                &at("detail"),
                &finding.detail,
                DEEP_DETAIL_CHARS,
                "say why it matters",
            )?,
            proof: text(
                &at("proof"),
                &finding.proof,
                DEEP_PROOF_CHARS,
                "every finding needs proof: what was seen at the address",
            )?,
            urls,
            site_wide: finding.site_wide,
        });
    }
    Ok(rows)
}

pub(super) async fn submit(
    shared: &Shared,
    actor: Option<SessionId>,
    session: SessionId,
    hand: DeepHandIn,
) -> Done<SeoReply> {
    if actor != Some(session) {
        return Err(unavailable(
            "only a specialist started by a deep audit hands in a part",
        ));
    }
    let (deep, part) = (hand.deep, hand.part);
    let found = blocking(&shared.store, move |s| {
        let Some(record) = s.deep(deep)? else {
            return Ok(None);
        };
        let Some(site) = s.site(record.site)? else {
            return Ok(None);
        };
        Ok(Some((record, site, s.deep_parts(deep)?)))
    })
    .await?;
    let Some((record, site, parts)) = found else {
        return Err(not_found(format!("deep audit {}", deep.0), Vec::new()));
    };
    let Some(mine) = parts.iter().find(|row| row.session == Some(session)) else {
        return Err(unavailable(
            "this session is not a specialist of that deep audit, so it cannot hand in",
        ));
    };
    if mine.part != part {
        return Err(invalid("part", format!("your part is {}", mine.part)));
    }
    if record.state != DeepState::Running {
        return Err(unavailable(format!(
            "deep audit {} is {}; nothing more can be handed in",
            deep.0, record.state
        )));
    }
    if mine.state != PartState::Running {
        return Err(unavailable(format!(
            "the {part} part was already handed in; there is nothing more to do"
        )));
    }
    let mut row = mine.clone();
    let findings = if hand.checked {
        if hand.pages_checked == 0 || hand.pages_checked > DEEP_PAGES_CHECKED_MAX {
            return Err(invalid(
                "pages_checked",
                format!("say how many pages you looked at, 1 to {DEEP_PAGES_CHECKED_MAX}"),
            ));
        }
        let origin = SiteOrigin::parse(&site.origin)
            .map_err(|_| internal("the site's address is not valid"))?;
        let findings = checked_findings(&origin, &hand)?;
        row.state = PartState::Checked;
        row.reason = None;
        row.summary = text(
            "summary",
            &hand.summary,
            DEEP_SUMMARY_CHARS,
            "say in a sentence or two what you found",
        )?;
        row.pages_checked = hand.pages_checked;
        row.score = Some(score::part_score(&findings, hand.pages_checked));
        findings
    } else {
        if !hand.findings.is_empty() {
            return Err(invalid(
                "findings",
                "a part that was not checked has no findings; send checked: true instead",
            ));
        }
        row.state = PartState::NotChecked;
        row.reason = Some(text(
            "reason",
            hand.reason.as_deref().unwrap_or_default(),
            DEEP_REASON_CHARS,
            "say why your part could not be checked",
        )?);
        row.score = None;
        Vec::new()
    };
    let score = row.score;
    blocking(&shared.store, move |s| {
        s.take_deep_hand_in(deep, &row, &findings)
    })
    .await?;
    publish(shared, record.site, deep, SEO_DEEP_CHANGED).await;
    Ok(SeoReply::DeepTaken { deep, part, score })
}
