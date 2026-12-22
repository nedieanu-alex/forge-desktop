pub mod deep;

use std::future::Future;
use std::pin::Pin;

use forge_core::ipc::{IpcError, IpcErrorCode, Reply, Request};
use forge_core::ipc_m8::{PlannerCall, PlannerReply};
use forge_core::ipc_plugins::{PluginCall, PluginReply};
use forge_core::ipc_repo::{RepoOutcome, RepoReply, RepoRequest};
use forge_core::ipc_seo::{
    AuditId, AuditState, AuditSummary, AuditView, CheckRow, CheckState, ConnState, ConnectionRow,
    FIX_FINDINGS_MAX, FindingsPage, KEYWORD_MAX, KEYWORDS_PER_SITE, KeywordRow, NAME_MAX, PageRow,
    PagesPage, REPORTS_KEPT, ReportId, ReportPage, ReportRow, SeoBy, SeoCall, SeoFindingId,
    SeoFindingRow, SeoRefusal, SeoReply, Severity, SiteChange, SiteChangedEvent, SiteId, SiteRow,
    SiteView, TOP_FINDINGS, TileRow,
};
use forge_core::surface::plugins::redact_secrets;
use forge_core::surface::seo::{FINDINGS_PER_PAGE, PAGES_PER_PAGE, REPORT_PAGE_BYTES};
use forge_core::views_m8::GrantValue;
use forge_core::{NewEvent, Project, ProjectId, SessionId, now_ms};
use forge_seo::brief::fix_brief;
use forge_seo::report::report_markdown;
use forge_seo::{CheckGroup, Rule, SiteOrigin};
use forge_store::{
    AuditRecord, KeywordRecord, PageRecord, ReportRecord, SeoFindingQuery, SeoFindingRecord,
    SiteRecord, Store, StoreError,
};

use crate::hub::blocking;
use crate::plugins_wire::{PluginsPort, PortCx};
use crate::server::{ConnectionState, Shared, handle_request};

const VALID_SHOWN: usize = 20;
const REPORT_FINDINGS: usize = 500;
const BRANCH_TRIES: u32 = 50;
const CARD_TITLE_MAX: usize = 120;
const NOT_LINKED: &str = "is not linked to your project";
const SOURCE_NOTE: &str = "needs a source · not in this Forge yet";

enum Fail {
    Refused(SeoRefusal),
    Ipc(IpcError),
}

type Done<T> = Result<T, Fail>;
type CancelFuture<'a> = Pin<Box<dyn Future<Output = u32> + Send + 'a>>;
type RepoFuture<'a> = Pin<Box<dyn Future<Output = Done<RepoOutcome>> + Send + 'a>>;

impl From<StoreError> for Fail {
    fn from(err: StoreError) -> Self {
        Fail::Ipc(IpcError {
            code: IpcErrorCode::Store,
            message: err.to_string(),
        })
    }
}

impl From<SeoRefusal> for Fail {
    fn from(refusal: SeoRefusal) -> Self {
        Fail::Refused(refusal)
    }
}

fn internal(message: impl Into<String>) -> Fail {
    Fail::Ipc(IpcError {
        code: IpcErrorCode::Internal,
        message: message.into(),
    })
}

fn invalid(field: &str, why: impl Into<String>) -> Fail {
    Fail::Refused(SeoRefusal::Invalid {
        field: field.to_owned(),
        why: why.into(),
    })
}

fn not_found(what: impl Into<String>, valid: Vec<String>) -> Fail {
    Fail::Refused(SeoRefusal::NotFound {
        what: what.into(),
        valid,
    })
}

fn unavailable(reason: impl Into<String>) -> Fail {
    Fail::Refused(SeoRefusal::Unavailable {
        reason: reason.into(),
    })
}

trait Cancel: Sync {
    fn cancel(&self, site: SiteId) -> CancelFuture<'_>;
}

impl Cancel for Shared {
    fn cancel(&self, site: SiteId) -> CancelFuture<'_> {
        Box::pin(async move {
            self.seo_deeps.stop_and_wait(site).await;
            crate::seo_runs::cancel_site(self, site).await
        })
    }
}

#[derive(Clone, Copy)]
struct Reach {
    own: Option<ProjectId>,
    grant: GrantValue,
}

impl Reach {
    fn allows(self, linked: Option<ProjectId>, write: bool) -> bool {
        let Some(own) = self.own else {
            return true;
        };
        linked == Some(own)
            || match self.grant {
                GrantValue::Write => true,
                GrantValue::Read => !write,
                GrantValue::None | GrantValue::Project => false,
            }
    }
}

async fn reach_of(shared: &Shared, actor: Option<SessionId>) -> Done<Reach> {
    let Some(me) = actor else {
        return Ok(Reach {
            own: None,
            grant: GrantValue::Write,
        });
    };
    let own = blocking(&shared.store, move |s| s.session_row(me))
        .await?
        .session
        .project;
    let grant = crate::grants_wire::session_grant(shared, me, own).await?;
    Ok(Reach {
        own: Some(own),
        grant,
    })
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: SeoCall,
) -> Result<Reply, IpcError> {
    let by = actor.map_or(SeoBy::You, SeoBy::Session);
    let reply = match dispatch(shared, actor, by, call).await {
        Ok(reply) => reply,
        Err(Fail::Refused(refusal)) => SeoReply::Refused(refusal),
        Err(Fail::Ipc(err)) => return Err(err),
    };
    Ok(Reply::Seo { reply })
}

async fn dispatch(
    shared: &Shared,
    actor: Option<SessionId>,
    by: SeoBy,
    call: SeoCall,
) -> Done<SeoReply> {
    match call {
        SeoCall::Sites => sites(shared, actor).await,
        SeoCall::Site { site } => site_view(shared, actor, site).await,
        SeoCall::Audit { site, audit } => audit_view(shared, actor, site, audit).await,
        SeoCall::Findings {
            site,
            all,
            severity,
            rule,
            cursor,
        } => {
            let query = FindingsQuery {
                site,
                all,
                severity,
                rule,
                cursor: cursor.unwrap_or_default(),
            };
            findings(shared, actor, query).await
        }
        SeoCall::Pages {
            site,
            audit,
            cursor,
        } => pages(shared, actor, site, audit, cursor.unwrap_or_default()).await,
        SeoCall::Keywords { site } => keywords(shared, actor, site).await,
        SeoCall::Reports {
            site,
            report,
            cursor,
        } => reports(shared, actor, site, report, cursor.unwrap_or_default()).await,
        SeoCall::AuditRun { site } => audit_run(shared, actor, by, site).await,
        SeoCall::KeywordAdd {
            site,
            keyword,
            page,
        } => keyword_add(shared, actor, by, site, &keyword, page).await,
        SeoCall::KeywordRemove { site, keyword } => {
            keyword_remove(shared, actor, site, &keyword).await
        }
        SeoCall::ReportBuild { site, audit } => report_build(shared, actor, by, site, audit).await,
        SeoCall::FixBranch {
            site,
            findings,
            start,
            deep,
        } => fix_branch(shared, actor, site, findings, start, deep).await,
        SeoCall::Deep {
            site,
            project,
            deep,
            part,
            severity,
            cursor,
            limit,
        } => {
            let query = deep::ViewQuery {
                site,
                project,
                deep,
                part,
                severity,
                cursor: cursor.unwrap_or_default(),
                limit: limit.unwrap_or(forge_core::ipc_seo::DEEP_PAGE_SIZE),
            };
            deep::view(shared, actor, query).await
        }
        SeoCall::DeepCompare { site, deep, with } => {
            deep::compare(shared, actor, site, deep, with).await
        }
        SeoCall::DeepRun {
            site,
            project,
            engine,
            model,
        } => deep::run(shared, actor, by, site, project, engine, model).await,
        SeoCall::DeepStop { site } => deep::stop(shared, actor, site).await,
        SeoCall::DeepSubmit { session, hand } => deep::submit(shared, actor, session, *hand).await,
        SeoCall::DeepPrintable { site, deep } => deep::printable(shared, actor, site, deep).await,
        SeoCall::DeepPage {
            site,
            address,
            view,
            cursor,
        } => deep::page(shared, actor, site, &address, view, cursor).await,
        SeoCall::SiteAdd { url, name, project } => {
            people_only(actor)?;
            site_add(shared, by, &url, name, project).await
        }
        SeoCall::SiteLink { site, project } => {
            people_only(actor)?;
            site_link(shared, site, project).await
        }
        SeoCall::SiteRemove { site } => {
            people_only(actor)?;
            site_remove(shared, site).await
        }
    }
}

fn people_only(actor: Option<SessionId>) -> Done<()> {
    match actor {
        None => Ok(()),
        Some(_) => Err(unavailable(
            "only people can add, link or remove sites; ask the user (SEO › + Add website)",
        )),
    }
}

fn summary_of(record: &AuditRecord) -> AuditSummary {
    AuditSummary {
        id: record.id,
        state: record.state,
        pages: record.pages,
        errors: record.errors,
        warnings: record.warnings,
        notices: record.notices,
        started_ms: record.started_ms,
        finished_ms: record.finished_ms,
        by: record.by,
    }
}

fn site_row(
    s: &dyn Store,
    record: &SiteRecord,
    projects: &[Project],
) -> Result<SiteRow, StoreError> {
    let last_audit = s.audits(record.id, 1)?.first().map(summary_of);
    let keywords = u32::try_from(s.keywords(record.id)?.len()).unwrap_or(u32::MAX);
    Ok(SiteRow {
        id: record.id,
        origin: record.origin.clone(),
        name: record.name.clone(),
        project: record.project,
        project_name: record.project.and_then(|project| {
            projects
                .iter()
                .find(|known| known.id == project)
                .map(|known| known.name.clone())
        }),
        last_audit,
        keywords,
    })
}

fn finding_row(record: &SeoFindingRecord) -> SeoFindingRow {
    SeoFindingRow {
        id: record.id,
        site: record.site,
        audit: record.audit,
        rule: record.rule.clone(),
        severity: record.severity,
        url: record.url.clone(),
        detail: record.detail.clone(),
    }
}

fn keyword_row(record: &KeywordRecord) -> KeywordRow {
    KeywordRow {
        keyword: record.keyword.clone(),
        page: record.page.clone(),
        position: None,
        change: None,
        by: record.by,
    }
}

fn page_row(record: &PageRecord) -> PageRow {
    PageRow {
        url: record.url.clone(),
        status: record.status,
        title: record.title.clone(),
        description_chars: record.description_chars,
        h1: record.h1,
        canonical: record.canonical.clone(),
        noindex: record.noindex,
        depth: record.depth,
        ms: record.ms,
    }
}

fn report_row(record: &ReportRecord) -> ReportRow {
    ReportRow {
        id: record.id,
        audit: record.audit,
        chars: u32::try_from(record.text.chars().count()).unwrap_or(u32::MAX),
        by: record.by,
        built_ms: record.built_ms,
    }
}

async fn load_site(
    shared: &Shared,
    actor: Option<SessionId>,
    id: SiteId,
    write: bool,
) -> Done<SiteRecord> {
    let reach = reach_of(shared, actor).await?;
    let found = blocking(&shared.store, move |s| {
        Ok(match s.site(id)? {
            Some(record) => Ok(record),
            None => Err(s
                .sites()?
                .iter()
                .filter(|record| reach.allows(record.project, false))
                .take(VALID_SHOWN)
                .map(|record| record.id.0.to_string())
                .collect::<Vec<_>>()),
        })
    })
    .await?;
    match found {
        Err(valid) => Err(not_found(format!("site {}", id.0), valid)),
        Ok(record) if reach.allows(record.project, write) => Ok(record),
        Ok(record) if !write && actor.is_some_and(|me| shared.seo_deeps.lent(me, id)) => Ok(record),
        Ok(record) => Err(unavailable(format!(
            "site {} {NOT_LINKED}; {} it needs the workspace {} grant",
            record.id.0,
            if write { "changing" } else { "reading" },
            if write { "write" } else { "read" },
        ))),
    }
}

async fn sites(shared: &Shared, actor: Option<SessionId>) -> Done<SeoReply> {
    let reach = reach_of(shared, actor).await?;
    let (rows, skipped) = blocking(&shared.store, move |s| {
        let projects = s.projects()?;
        let mut rows = Vec::new();
        let mut skipped = 0u32;
        for record in s.sites()? {
            if reach.allows(record.project, false) {
                rows.push(site_row(s, &record, &projects)?);
            } else {
                skipped += 1;
            }
        }
        Ok((rows, skipped))
    })
    .await?;
    Ok(SeoReply::Sites { rows, skipped })
}

fn declared_title(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("SEO source ")?;
    Some(rest.strip_suffix(" (arrives later)").unwrap_or(rest))
}

async fn declared_sources(shared: &Shared) -> Vec<(String, String)> {
    let cx = PortCx {
        actor: None,
        project_root: None,
    };
    let PluginReply::Plugins { rows, .. } = shared.plugins.call(cx, PluginCall::List).await else {
        return Vec::new();
    };
    rows.iter()
        .filter(|row| row.enabled)
        .flat_map(|row| {
            row.shown_only
                .iter()
                .filter_map(|line| declared_title(line))
                .map(|title| (title.to_owned(), row.display_name.clone()))
        })
        .take(VALID_SHOWN)
        .collect()
}

fn connections(declared: &[(String, String)]) -> Vec<ConnectionRow> {
    let mut rows = vec![ConnectionRow {
        name: "Crawler".to_owned(),
        state: ConnState::Ready,
        note: "built in; it fetches only this site's own origin when an audit runs".to_owned(),
    }];
    for name in ["PageSpeed", "Search Console", "Analytics", "Rank tracking"] {
        rows.push(ConnectionRow {
            name: name.to_owned(),
            state: ConnState::NotAvailable,
            note: SOURCE_NOTE.to_owned(),
        });
    }
    for (title, plugin) in declared {
        rows.push(ConnectionRow {
            name: clean(title, 40),
            state: ConnState::Declared,
            note: format!("declared by {}; not run yet", clean(plugin, 40)),
        });
    }
    rows
}

fn tiles() -> Vec<TileRow> {
    ["Clicks", "Impressions", "Avg. position", "Core Web Vitals"]
        .into_iter()
        .map(|label| TileRow {
            label: label.to_owned(),
            value: None,
            source: SOURCE_NOTE.to_owned(),
        })
        .collect()
}

fn checks(counts: Option<&[(String, Severity, u32)]>) -> Vec<CheckRow> {
    CheckGroup::ALL
        .into_iter()
        .map(|group| {
            let state = if group.needs_source() {
                CheckState::NeedsSource
            } else {
                match counts {
                    None => CheckState::NotRun,
                    Some(counts) => {
                        let issues: u32 = counts
                            .iter()
                            .filter(|(rule, _, _)| {
                                Rule::parse(rule).is_some_and(|rule| rule.group() == group)
                            })
                            .map(|(_, _, count)| *count)
                            .sum();
                        if issues == 0 {
                            CheckState::Pass
                        } else {
                            CheckState::Issues(issues)
                        }
                    }
                }
            };
            CheckRow {
                group: group.id().to_owned(),
                label: group.label().to_owned(),
                how: if group.needs_source() {
                    "source".to_owned()
                } else {
                    "crawler".to_owned()
                },
                state,
            }
        })
        .collect()
}

fn clean(text: &str, max_chars: usize) -> String {
    let flat: String = redact_secrets(text)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    flat.chars().take(max_chars).collect()
}

async fn site_view(shared: &Shared, actor: Option<SessionId>, id: SiteId) -> Done<SeoReply> {
    let record = load_site(shared, actor, id, false).await?;
    let declared = declared_sources(shared).await;
    let (row, counts) = blocking(&shared.store, move |s| {
        let projects = s.projects()?;
        let row = site_row(s, &record, &projects)?;
        let counts = match s.latest_finished_audit(record.id)? {
            Some(audit) => Some(s.finding_counts(audit.id)?),
            None => None,
        };
        Ok((row, counts))
    })
    .await?;
    Ok(SeoReply::Site(Box::new(SiteView {
        row,
        connections: connections(&declared),
        tiles: tiles(),
        checks: checks(counts.as_deref()),
    })))
}

fn findings_of_audit(
    s: &dyn Store,
    site: SiteId,
    audit: &AuditRecord,
    limit: usize,
) -> Result<Vec<SeoFindingRecord>, StoreError> {
    s.seo_findings(&SeoFindingQuery {
        sites: &[site],
        latest_only: false,
        audit: Some(audit.id),
        severity: None,
        rule: None,
        after: 0,
        limit: u32::try_from(limit).unwrap_or(u32::MAX),
    })
}

fn view_of(
    s: &dyn Store,
    record: &AuditRecord,
    top: usize,
) -> Result<(AuditView, Vec<SeoFindingRecord>), StoreError> {
    let by_rule = s.finding_counts(record.id)?;
    let found = findings_of_audit(s, record.site, record, top)?;
    let view = AuditView {
        site: record.site,
        summary: summary_of(record),
        robots: record.robots.clone(),
        sitemap: record.sitemap.clone(),
        by_rule,
        top: found.iter().take(TOP_FINDINGS).map(finding_row).collect(),
    };
    Ok((view, found))
}

async fn audit_view(
    shared: &Shared,
    actor: Option<SessionId>,
    id: SiteId,
    audit: Option<AuditId>,
) -> Done<SeoReply> {
    let record = load_site(shared, actor, id, false).await?;
    let site = record.id;
    let found = blocking(&shared.store, move |s| {
        let chosen = match audit {
            Some(wanted) => match s.audit(wanted)? {
                Some(found) if found.site == site => Some(found),
                Some(_) | None => return Ok(Err(true)),
            },
            None => match s.latest_finished_audit(site)? {
                Some(found) => Some(found),
                None => s.running_audit(site)?,
            },
        };
        let Some(chosen) = chosen else {
            return Ok(Err(false));
        };
        Ok(Ok(view_of(s, &chosen, TOP_FINDINGS)?.0))
    })
    .await?;
    match found {
        Ok(view) => Ok(SeoReply::Audit(Box::new(view))),
        Err(true) => Err(not_found(
            format!("audit {} on site {}", audit.map_or(0, |a| a.0), site.0),
            Vec::new(),
        )),
        Err(false) => Err(SeoRefusal::NoAudit { site }.into()),
    }
}

struct FindingsQuery {
    site: Option<SiteId>,
    all: bool,
    severity: Option<Severity>,
    rule: Option<String>,
    cursor: u32,
}

async fn findings(
    shared: &Shared,
    actor: Option<SessionId>,
    query: FindingsQuery,
) -> Done<SeoReply> {
    if let Some(rule) = &query.rule
        && Rule::parse(rule).is_none()
    {
        return Err(invalid("rule", format!("no rule \"{}\"", clean(rule, 40))));
    }
    let (ids, total, skipped) = match (query.site, query.all) {
        (Some(site), _) => {
            let record = load_site(shared, actor, site, false).await?;
            (vec![record.id], 1u32, 0u32)
        }
        (None, true) => {
            let reach = reach_of(shared, actor).await?;
            let all = blocking(&shared.store, |s| s.sites()).await?;
            let (reachable, other): (Vec<_>, Vec<_>) = all
                .iter()
                .partition(|record| reach.allows(record.project, false));
            let count = u32::try_from(reachable.len()).unwrap_or(u32::MAX);
            let hidden = u32::try_from(other.len()).unwrap_or(u32::MAX);
            (
                reachable.iter().map(|record| record.id).collect(),
                count,
                hidden,
            )
        }
        (None, false) => {
            return Err(invalid(
                "site",
                "name a site, or pass all: true for every site you can reach",
            ));
        }
    };
    let FindingsQuery {
        severity,
        rule,
        cursor,
        ..
    } = query;
    let mut rows = blocking(&shared.store, move |s| {
        s.seo_findings(&SeoFindingQuery {
            sites: &ids,
            latest_only: true,
            audit: None,
            severity,
            rule: rule.as_deref(),
            after: cursor,
            limit: FINDINGS_PER_PAGE + 1,
        })
    })
    .await?;
    let more = (rows.len() > FINDINGS_PER_PAGE as usize).then_some(cursor + FINDINGS_PER_PAGE);
    rows.truncate(FINDINGS_PER_PAGE as usize);
    Ok(SeoReply::Findings(FindingsPage {
        rows: rows.iter().map(finding_row).collect(),
        sites: total,
        skipped_sites: skipped,
        more,
    }))
}

async fn pages(
    shared: &Shared,
    actor: Option<SessionId>,
    id: SiteId,
    audit: Option<AuditId>,
    cursor: u32,
) -> Done<SeoReply> {
    let record = load_site(shared, actor, id, false).await?;
    let site = record.id;
    let found = blocking(&shared.store, move |s| {
        let chosen = match audit {
            Some(wanted) => match s.audit(wanted)? {
                Some(found) if found.site == site => Some(found),
                Some(_) | None => return Ok(Err(true)),
            },
            None => s.latest_finished_audit(site)?,
        };
        let Some(chosen) = chosen else {
            return Ok(Err(false));
        };
        let mut rows = s.pages(chosen.id, cursor, PAGES_PER_PAGE + 1)?;
        let total = s.count_pages(chosen.id)?;
        let more = (rows.len() > PAGES_PER_PAGE as usize).then_some(cursor + PAGES_PER_PAGE);
        rows.truncate(PAGES_PER_PAGE as usize);
        Ok(Ok(PagesPage {
            audit: chosen.id,
            rows: rows.iter().map(page_row).collect(),
            total,
            more,
        }))
    })
    .await?;
    match found {
        Ok(page) => Ok(SeoReply::Pages(page)),
        Err(true) => Err(not_found(
            format!("audit {} on site {}", audit.map_or(0, |a| a.0), site.0),
            Vec::new(),
        )),
        Err(false) => Err(SeoRefusal::NoAudit { site }.into()),
    }
}

async fn keywords(shared: &Shared, actor: Option<SessionId>, id: SiteId) -> Done<SeoReply> {
    let record = load_site(shared, actor, id, false).await?;
    let site = record.id;
    let rows = blocking(&shared.store, move |s| s.keywords(site)).await?;
    Ok(SeoReply::Keywords(rows.iter().map(keyword_row).collect()))
}

fn page_slice(text: &str, from: u32) -> (String, Option<u32>) {
    let mut start = (from as usize).min(text.len());
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let mut end = (start + REPORT_PAGE_BYTES).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let more = (end < text.len()).then(|| u32::try_from(end).unwrap_or(u32::MAX));
    (text[start..end].to_owned(), more)
}

async fn reports(
    shared: &Shared,
    actor: Option<SessionId>,
    id: SiteId,
    report: Option<ReportId>,
    cursor: u32,
) -> Done<SeoReply> {
    let record = load_site(shared, actor, id, false).await?;
    let site = record.id;
    let Some(wanted) = report else {
        let rows = blocking(&shared.store, move |s| s.reports(site)).await?;
        return Ok(SeoReply::Reports(rows.iter().map(report_row).collect()));
    };
    let found = blocking(&shared.store, move |s| {
        Ok(match s.report(wanted)? {
            Some(found) if found.site == site => Ok(found),
            Some(_) | None => Err(s
                .reports(site)?
                .iter()
                .take(VALID_SHOWN)
                .map(|row| row.id.0.to_string())
                .collect::<Vec<_>>()),
        })
    })
    .await?;
    match found {
        Ok(found) => {
            let (text, more) = page_slice(&found.text, cursor);
            Ok(SeoReply::Report(ReportPage {
                id: found.id,
                text,
                more,
            }))
        }
        Err(valid) => Err(not_found(
            format!("report {} on site {}", wanted.0, site.0),
            valid,
        )),
    }
}

async fn audit_run(
    shared: &Shared,
    actor: Option<SessionId>,
    by: SeoBy,
    id: SiteId,
) -> Done<SeoReply> {
    let record = load_site(shared, actor, id, true).await?;
    let arc = shared
        .arc()
        .ok_or_else(|| internal("the daemon is shutting down"))?;
    crate::seo_runs::audit_run(&arc, by, &record)
        .await
        .map_err(Fail::Ipc)
}

async fn keyword_add(
    shared: &Shared,
    actor: Option<SessionId>,
    by: SeoBy,
    id: SiteId,
    keyword: &str,
    page: Option<String>,
) -> Done<SeoReply> {
    let record = load_site(shared, actor, id, true).await?;
    let keyword = keyword.trim().to_owned();
    if keyword.is_empty() || keyword.chars().count() > KEYWORD_MAX {
        return Err(invalid(
            "keyword",
            format!("a keyword is 1 to {KEYWORD_MAX} characters"),
        ));
    }
    if keyword.chars().any(char::is_control) {
        return Err(invalid("keyword", "a keyword is one line of text"));
    }
    let page = page
        .map(|page| page.trim().to_owned())
        .filter(|page| !page.is_empty());
    if let Some(page) = &page
        && (!page.starts_with('/')
            || page.chars().count() > 200
            || page.chars().any(|c| c.is_control() || c.is_whitespace()))
    {
        return Err(invalid("page", "a page is a path like /services"));
    }
    let site = record.id;
    let shown = keyword.clone();
    let row = KeywordRecord {
        site,
        keyword,
        page,
        by,
        added_ms: now_ms(),
    };
    let stored = blocking(&shared.store, move |s| {
        if s.keywords(site)?.len() >= KEYWORDS_PER_SITE {
            return Ok(Err(true));
        }
        Ok(if s.put_keyword(&row)? {
            Ok(keyword_row(&row))
        } else {
            Err(false)
        })
    })
    .await?;
    match stored {
        Ok(row) => Ok(SeoReply::KeywordAdded(row)),
        Err(true) => Err(invalid(
            "keyword",
            format!(
                "site {} already tracks {KEYWORDS_PER_SITE} keywords",
                site.0
            ),
        )),
        Err(false) => Err(invalid(
            "keyword",
            format!("site {} already tracks \"{}\"", site.0, clean(&shown, 80)),
        )),
    }
}

async fn keyword_remove(
    shared: &Shared,
    actor: Option<SessionId>,
    id: SiteId,
    keyword: &str,
) -> Done<SeoReply> {
    let record = load_site(shared, actor, id, true).await?;
    let site = record.id;
    let text = keyword.trim().to_owned();
    let wanted = text.clone();
    let removed = blocking(&shared.store, move |s| s.delete_keyword(site, &wanted)).await?;
    match removed {
        Some(record) => Ok(SeoReply::KeywordRemoved(keyword_row(&record))),
        None => Err(not_found(
            format!("keyword \"{}\" on site {}", clean(&text, 80), site.0),
            Vec::new(),
        )),
    }
}

async fn report_build(
    shared: &Shared,
    actor: Option<SessionId>,
    by: SeoBy,
    id: SiteId,
    audit: Option<AuditId>,
) -> Done<SeoReply> {
    let record = load_site(shared, actor, id, true).await?;
    let site = record.id;
    let gathered = blocking(&shared.store, move |s| {
        let chosen = match audit {
            Some(wanted) => s.audit(wanted)?.filter(|found| found.site == site),
            None => s.latest_finished_audit(site)?,
        };
        let Some(chosen) = chosen.filter(|found| found.state == AuditState::Finished) else {
            return Ok(None);
        };
        let projects = s.projects()?;
        let row = site_row(s, &record, &projects)?;
        let (view, found) = view_of(s, &chosen, REPORT_FINDINGS)?;
        let keywords: Vec<KeywordRow> = s.keywords(site)?.iter().map(keyword_row).collect();
        let found: Vec<SeoFindingRow> = found.iter().map(finding_row).collect();
        Ok(Some((row, view, found, keywords)))
    })
    .await?;
    let Some((row, view, found, keywords)) = gathered else {
        return Err(match audit {
            Some(wanted) => not_found(
                format!("finished audit {} on site {}", wanted.0, site.0),
                Vec::new(),
            ),
            None => SeoRefusal::NoAudit { site }.into(),
        });
    };
    let text = report_markdown(&row, &view, &found, &keywords);
    let audit_id = view.summary.id;
    let stored = ReportRecord {
        id: ReportId(0),
        site,
        audit: audit_id,
        text,
        by,
        built_ms: now_ms(),
    };
    let saved = blocking(&shared.store, move |s| {
        let id = s.put_report(&stored)?;
        s.prune_reports(site, REPORTS_KEPT)?;
        Ok(ReportRecord { id, ..stored })
    })
    .await?;
    Ok(SeoReply::ReportBuilt(report_row(&saved)))
}

fn host_of(origin: &str) -> &str {
    origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .unwrap_or(origin)
}

fn repo_call(shared: &Shared, request: RepoRequest) -> RepoFuture<'_> {
    Box::pin(async move {
        let reply = handle_request(shared, &ConnectionState::default(), Request::Repo(request))
            .await
            .map(|(reply, _)| reply)
            .map_err(Fail::Ipc)?;
        match reply {
            Reply::Repo(RepoReply { result: Ok(done) }) => Ok(done),
            Reply::Repo(RepoReply { result: Err(err) }) => Err(SeoRefusal::Git {
                why: err.to_string(),
            }
            .into()),
            _ => Err(internal("the repository service answered something else")),
        }
    })
}

async fn free_branch(shared: &Shared, project: ProjectId, stem: &str) -> Done<String> {
    let taken = match repo_call(shared, RepoRequest::Branches { project }).await? {
        RepoOutcome::Branches(list) => list.branches,
        _ => return Err(internal("the repository service answered something else")),
    };
    (1..=BRANCH_TRIES)
        .map(|n| format!("{stem}-{n}"))
        .find(|name| !taken.contains(name))
        .ok_or_else(|| {
            SeoRefusal::Git {
                why: format!("{stem}-1 to -{BRANCH_TRIES} already exist"),
            }
            .into()
        })
}

async fn fix_branch(
    shared: &Shared,
    actor: Option<SessionId>,
    id: SiteId,
    wanted: Vec<SeoFindingId>,
    start: bool,
    from_deep: Option<forge_core::ipc_seo::DeepId>,
) -> Done<SeoReply> {
    let record = load_site(shared, actor, id, true).await?;
    let site = record.id;
    let Some(project) = record.project else {
        return Err(SeoRefusal::NoProject { site }.into());
    };
    let mut unique: Vec<SeoFindingId> = Vec::new();
    for finding in wanted {
        if !unique.contains(&finding) {
            unique.push(finding);
        }
        if unique.len() > FIX_FINDINGS_MAX {
            break;
        }
    }
    if unique.is_empty() || unique.len() > FIX_FINDINGS_MAX {
        return Err(invalid(
            "findings",
            format!("a fix branch takes 1 to {FIX_FINDINGS_MAX} findings"),
        ));
    }
    if let Some(deep) = from_deep {
        let ids = unique.iter().map(|id| id.0).collect();
        let found = deep::fix_rows(shared, site, deep, ids).await?;
        let projects = blocking(&shared.store, |s| s.projects()).await?;
        let row = blocking(&shared.store, move |s| site_row(s, &record, &projects)).await?;
        let branch = free_branch(shared, project, &format!("seo/fix-d{}", deep.0)).await?;
        let brief = forge_seo::deep::fix_brief(&row, &branch, deep, &found);
        let count = u32::try_from(found.len()).unwrap_or(u32::MAX);
        return open_fix_card(
            shared,
            actor,
            (project, &row.origin),
            branch,
            brief,
            count,
            start,
        )
        .await;
    }
    let gathered = blocking(&shared.store, move |s| {
        let Some(latest) = s.latest_finished_audit(site)? else {
            return Ok(Err(None));
        };
        let mut rows = Vec::new();
        for finding in &unique {
            match s.seo_finding(*finding)? {
                Some(found) if found.site == site && found.audit == latest.id => {
                    rows.push(finding_row(&found));
                }
                Some(_) | None => {
                    let valid = findings_of_audit(s, site, &latest, VALID_SHOWN)?
                        .iter()
                        .map(|found| found.id.0.to_string())
                        .collect::<Vec<_>>();
                    return Ok(Err(Some((finding.0, valid))));
                }
            }
        }
        let projects = s.projects()?;
        Ok(Ok((latest.id, rows, site_row(s, &record, &projects)?)))
    })
    .await?;
    let (audit, rows, row) = match gathered {
        Ok(found) => found,
        Err(None) => return Err(SeoRefusal::NoAudit { site }.into()),
        Err(Some((finding, valid))) => {
            return Err(not_found(
                format!("finding {finding} in site {}'s latest audit", site.0),
                valid,
            ));
        }
    };
    let branch = free_branch(shared, project, &format!("seo/fix-a{}", audit.0)).await?;
    let count = u32::try_from(rows.len()).unwrap_or(u32::MAX);
    let brief = fix_brief(&row, &branch, &rows);
    open_fix_card(
        shared,
        actor,
        (project, &row.origin),
        branch,
        brief,
        count,
        start,
    )
    .await
}

async fn open_fix_card(
    shared: &Shared,
    actor: Option<SessionId>,
    (project, origin): (ProjectId, &str),
    branch: String,
    brief: String,
    count: u32,
    start: bool,
) -> Done<SeoReply> {
    repo_call(
        shared,
        RepoRequest::CreateBranch {
            project,
            name: branch.clone(),
        },
    )
    .await?;
    let title: String = format!(
        "SEO fix: {} · {} finding{}",
        clean(host_of(origin), 60),
        count,
        if count == 1 { "" } else { "s" }
    )
    .chars()
    .take(CARD_TITLE_MAX)
    .collect();
    let created = crate::planner_wire::handle(
        shared,
        actor,
        PlannerCall::Create {
            project,
            title,
            brief,
            start,
        },
    )
    .await
    .map_err(Fail::Ipc)?;
    match created {
        Reply::Planner {
            reply: PlannerReply::Created { session, .. },
        } => Ok(SeoReply::FixBranched {
            project,
            branch,
            card: session,
            findings: count,
        }),
        Reply::Planner {
            reply: PlannerReply::Refused(refusal),
        } => {
            let cleanup = match shared.repo.delete_branch(project, branch.clone()).await {
                Ok(()) => format!("the branch {branch} was deleted again"),
                Err(err) => {
                    format!("the branch {branch} could not be deleted ({err}); delete it yourself")
                }
            };
            Err(unavailable(format!(
                "the Planner refused the card: {refusal}; {cleanup}"
            )))
        }
        _ => Err(internal("the planner answered something else")),
    }
}

async fn publish(shared: &Shared, event: NewEvent) {
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, "the site event could not be published");
    }
}

async fn known_project(shared: &Shared, project: ProjectId) -> Done<()> {
    let projects = blocking(&shared.store, |s| s.projects()).await?;
    if projects.iter().any(|known| known.id == project) {
        return Ok(());
    }
    Err(not_found(
        format!("project {}", project.0),
        projects
            .iter()
            .take(VALID_SHOWN)
            .map(|known| known.id.0.to_string())
            .collect(),
    ))
}

async fn site_add(
    shared: &Shared,
    by: SeoBy,
    url: &str,
    name: Option<String>,
    project: Option<ProjectId>,
) -> Done<SeoReply> {
    let origin = SiteOrigin::parse(url.trim()).map_err(|err| {
        invalid(
            "url",
            format!(
                "\"{}\" is not an http(s) origin like https://example.com ({err})",
                clean(url, 60)
            ),
        )
    })?;
    let name = name
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| origin.host().to_owned());
    if name.chars().count() > NAME_MAX || name.chars().any(char::is_control) {
        return Err(invalid(
            "name",
            format!("a name is one line of 1 to {NAME_MAX} characters"),
        ));
    }
    if let Some(project) = project {
        known_project(shared, project).await?;
    }
    let text = origin.as_str().to_owned();
    let existing = blocking(&shared.store, {
        let text = text.clone();
        move |s| s.site_by_origin(&text)
    })
    .await?;
    if let Some(existing) = existing {
        return Err(SeoRefusal::Duplicate { site: existing.id }.into());
    }
    let record = SiteRecord {
        id: SiteId(0),
        origin: text,
        name,
        project,
        by,
        added_ms: now_ms(),
    };
    let row = blocking(&shared.store, move |s| {
        let id = s.put_site(&record)?;
        let stored = SiteRecord { id, ..record };
        site_row(s, &stored, &s.projects()?)
    })
    .await?;
    publish(
        shared,
        SiteChangedEvent {
            site: row.id,
            change: SiteChange::Added,
        }
        .into_event(),
    )
    .await;
    Ok(SeoReply::SiteAdded(row))
}

async fn site_link(shared: &Shared, id: SiteId, project: Option<ProjectId>) -> Done<SeoReply> {
    let record = load_site(shared, None, id, true).await?;
    if let Some(project) = project {
        known_project(shared, project).await?;
    }
    let site = record.id;
    blocking(&shared.store, move |s| s.link_site(site, project)).await?;
    publish(
        shared,
        SiteChangedEvent {
            site,
            change: if project.is_some() {
                SiteChange::Linked
            } else {
                SiteChange::Unlinked
            },
        }
        .into_event(),
    )
    .await;
    Ok(SeoReply::SiteLinked { site, project })
}

async fn remove_with<C: Cancel>(
    store: &std::sync::Arc<dyn Store>,
    cancel: &C,
    site: SiteId,
) -> Done<u32> {
    cancel.cancel(site).await;
    Ok(blocking(store, move |s| s.delete_site(site)).await?)
}

async fn site_remove(shared: &Shared, id: SiteId) -> Done<SeoReply> {
    let record = load_site(shared, None, id, true).await?;
    let site = record.id;
    let audits = remove_with(&shared.store, shared, site).await?;
    publish(
        shared,
        SiteChangedEvent {
            site,
            change: SiteChange::Removed,
        }
        .into_event(),
    )
    .await;
    Ok(SeoReply::SiteRemoved { site, audits })
}
