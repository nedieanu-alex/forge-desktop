use std::collections::{HashMap, HashSet};

use egui::{Align, Layout, Rect, Sense, Ui, UiBuilder, pos2};
use forge_core::ipc_seo::{
    AuditFinishedEvent, AuditId, AuditState, AuditView, CheckRow, CheckState, DeepEvent, DeepState,
    FIX_FINDINGS_MAX, KeywordRow, PageRow, ReportId, ReportRow, SeoCall, SeoFindingId,
    SeoFindingRow, SeoRefusal, Severity, SiteChange, SiteChangedEvent, SiteId, SiteRow, SiteView,
    rule_group,
};
use forge_core::surface::seo::deep::{SEO_DEEP_CHANGED, SEO_DEEP_FINISHED};
use forge_core::surface::seo::{SEO_AUDIT_FINISHED, SEO_SITE_CHANGED};
use forge_core::{Event, ProjectId, SessionId};

use crate::agent::port::PortConnection;
use crate::agent::{AgentPort, PortCommandId, PortEvent};
use crate::drive::mark::VIEW_ONLY_CLASS;
use crate::kit::{Block, gap};
use crate::settings::Cx;
use crate::shell::{Toast, ToastTone};
use crate::theme::Theme;

const CENTRE_MIN_WITH_SIDE: f32 = 660.0;

pub mod deep;
pub mod dialogs;
pub mod overview;
mod run;
pub mod sample;
pub mod sites;
pub mod tabs;

pub const RELOAD_GAP: f64 = 0.25;
pub const ROWS_CAP: usize = 2_000;
pub const REPORT_LINES_CAP: usize = 4_000;
pub const URL_CAP: usize = 200;
pub const TITLE_CAP: usize = 120;
pub const DETAIL_CAP: usize = 200;
pub const NAME_CAP: usize = 80;
pub const KEYWORD_CAP: usize = 80;
pub const ERROR_CAP: usize = 300;
pub const NOTE_SHOWN: usize = 8;
pub const VIEW_NOTE: &str = "sites, audits, findings, pages, keywords and reports are listed here; read them with seo.site and seo.findings";
pub const SAMPLE_CHIP: &str = "sample data";
pub const SAMPLE_NOTE: &str = "Sample data \u{2014} nothing on this screen is real";
pub const WEBSITES: &str = "Websites";
pub const CONNECTIONS: &str = "Connections";
pub const LINKED_GROUP: &str = "Linked to a project \u{b7} agents can fix";
pub const MONITOR_GROUP: &str = "Monitor only \u{b7} no source code";
pub const ADD_WEBSITE: &str = crate::copy::SEO_ADD_WEBSITE;
pub const NO_SITES: &str = "No websites yet";
pub const NO_SITES_BODY: &str = "Add a site to start. Forge crawls only the site's own address, and only when you run an audit.";
pub const NOT_YET: &str = "not in this Forge yet";
pub const SEARCH_RESULTS: &str = "Search results";
pub const SOURCES_NOTE: &str = "needs Google sources";
pub const OTHER_FINDINGS: &str = "Other findings";
pub const OPEN_AUDIT: &str = "Open the Audit tab";
pub const CRAWLER_SAW: &str = "What the crawler saw";
pub const FIX_LANDS: &str = "Where the fix lands";
pub const CONNECT_GOOGLE: &str = "Connect Google";
pub const TRACKED_KEYWORDS: &str = "Tracked keywords";
pub const KEYWORDS_NOTE: &str =
    "Positions show \u{2014} until a rank source is connected. Sources are not in this Forge yet.";
pub const SITE_AUDIT: &str = "Site audit";
pub const RUN_AUDIT: &str = "Run audit";
pub const FIX_WITH_AGENT: &str = "Fix with agent";
pub const EXPORT_FINDINGS: &str = "Export findings";
pub const COPY_AS_TASK: &str = "Copy as task";
pub const LINK_PROJECT: &str = "Link a project\u{2026}";
pub const MONITOR_NOTE: &str = "No agent fixes here: this site has no linked project, so there is no source code for an agent to change. Send the findings to whoever owns the site, or link a project to get fix branches.";
pub const AUTOMATIONS_HEAD: &str = "Automations for this site";
pub const AUTOMATIONS_NOTE: &str =
    "Automations that touch this site run from Automations. Audits also run from this screen.";
pub const HOW_FIXES_LAND: &str = "How fixes land";
pub const HOW_FIXES_BODY: &str = "Nothing is ever pushed to your live site. Each fix is a branch in the linked repo that an agent session works on; you review and merge it yourself.";
pub const MONITOR_HEAD: &str = "Monitor only";
pub const MONITOR_BODY: &str = "Audits and reports work here, run by you. Nothing on the site is changed, and no agent session starts for it: there is no source code to fix.";
pub const FOOTER: &str = "Crawler ready \u{b7} Google sources not connected";
pub const NO_LINKED_SITE: &str = "No site is linked to this project yet.";
pub const NEEDS_AUDIT: &str = "run an audit first";
pub const NEEDS_FINDINGS: &str = "no errors or warnings to fix";
pub const AUDIT_RUNNING: &str = "an audit is running";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum View {
    #[default]
    Overview,
    Deep,
    Keywords,
    Pages,
    Audit,
    Reports,
}

impl View {
    pub const ALL: [View; 6] = [
        View::Overview,
        View::Deep,
        View::Keywords,
        View::Pages,
        View::Audit,
        View::Reports,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            View::Overview => "overview",
            View::Deep => "deep",
            View::Keywords => "keywords",
            View::Pages => "pages",
            View::Audit => "audit",
            View::Reports => "reports",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            View::Overview => "Overview",
            View::Deep => "Deep audit",
            View::Keywords => "Keywords",
            View::Pages => "Pages",
            View::Audit => "Audit",
            View::Reports => "Reports",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddForm {
    pub url: String,
    pub name: String,
    pub project: Option<ProjectId>,
    pub error: Option<String>,
    pub focused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkForm {
    pub site: Option<SiteId>,
    pub project: Option<ProjectId>,
    pub error: Option<String>,
    pub focused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dialog {
    Add(AddForm),
    Link(LinkForm),
    Remove(SiteId),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeywordForm {
    pub open: bool,
    pub keyword: String,
    pub page: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportView {
    pub id: ReportId,
    pub lines: Vec<String>,
    pub more: Option<u32>,
    pub loading: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixDone {
    pub site: SiteId,
    pub branch: String,
    pub card: SessionId,
    pub findings: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RunBatch {
    pub waiting: u32,
    pub started: u32,
    pub busy: u32,
    pub failed: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Pending {
    Sites,
    Site(SiteId),
    Audit(SiteId),
    Findings {
        site: SiteId,
        append: bool,
        severity: Option<Severity>,
        rule: Option<String>,
    },
    Pages {
        site: SiteId,
        append: bool,
    },
    Keywords(SiteId),
    RuleFindings {
        site: SiteId,
        audit: AuditId,
        rule: String,
    },
    Reports(SiteId),
    Report(ReportId, bool),
    Run {
        site: SiteId,
        batch: bool,
    },
    KeywordAdd(String),
    KeywordRemove(String),
    ReportBuild(SiteId),
    Fix(SiteId),
    Export {
        task: bool,
    },
    SiteAdd,
    SiteLink,
    SiteRemove(SiteId),
    Deep(SiteId),
    DeepRun(SiteId),
    DeepCompare(SiteId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    Deep(deep::DeepDo),
    Select(SiteId),
    SetView(View),
    RunAudit,
    RunAll,
    FixAgent,
    FixSelected,
    PickCheck(String),
    FocusFinding(SeoFindingId),
    CopyCheck,
    Export,
    CopyTask,
    AddOpen,
    LinkOpen(Option<SiteId>),
    RemoveAsk(SiteId),
    DialogCancel,
    AddSubmit,
    LinkSubmit,
    RemoveConfirm,
    KeywordFormOpen,
    KeywordAdd,
    KeywordRemove(String),
    ReportBuild,
    ReportOpen(ReportId),
    ReportCopy,
    ReportMore,
    ReportClose,
    PagesMore,
    FindingsMore,
    Check(SeoFindingId),
    Severity(Option<Severity>),
    Rule(Option<String>),
    OpenSession(SessionId),
    OpenSettings,
    OpenAutomations,
    Retry,
}

#[derive(Default)]
pub struct SeoState {
    pub sample: bool,
    pub loaded: bool,
    pub sites: Vec<SiteRow>,
    pub skipped: u32,
    pub open: Option<SiteId>,
    pub view: Option<SiteView>,
    pub screen: View,
    pub keywords: Vec<KeywordRow>,
    pub audit: Option<AuditView>,
    pub findings: Vec<SeoFindingRow>,
    pub findings_more: Option<u32>,
    pub severity: Option<Severity>,
    pub rule: Option<String>,
    pub checked: HashSet<SeoFindingId>,
    pub picked_check: Option<String>,
    pub focused: Option<SeoFindingId>,
    pub(crate) rule_findings: HashMap<String, Vec<SeoFindingRow>>,
    pub(crate) rules_asked: HashSet<String>,
    pub pages: Vec<PageRow>,
    pub pages_total: u32,
    pub pages_more: Option<u32>,
    pub reports: Vec<ReportRow>,
    pub report: Option<ReportView>,
    pub deep: deep::DeepPane,
    pub keyword_form: KeywordForm,
    pub dialog: Option<Dialog>,
    pub projects: Vec<(ProjectId, String)>,
    pub project: Option<ProjectId>,
    pub focus_project: Option<ProjectId>,
    pub no_linked: bool,
    pub beside: HashMap<String, String>,
    pub last_fix: Option<FixDone>,
    pub copied: Option<String>,
    pub(crate) pending: Vec<(PortCommandId, Pending)>,
    pub(crate) batch: Option<RunBatch>,
    pub(crate) to_copy: Option<String>,
    pub(crate) read_report: Option<(ReportId, Option<u32>)>,
    started: bool,
    dirty_list: bool,
    dirty_site: bool,
    dirty_keywords: bool,
    dirty_audit: bool,
    dirty_findings: bool,
    dirty_pages: bool,
    dirty_reports: bool,
    run_all: bool,
    seen_audit: Option<(AuditId, AuditState)>,
    last_load: f64,
    notice: Option<Toast>,
}

pub fn clean(text: &str, max: usize) -> String {
    let flat: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    cap(&flat, max)
}

pub fn cap(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('\u{2026}');
    out
}

pub fn severity_label(severity: Severity) -> &'static str {
    severity.as_str()
}

pub fn severity_ink(theme: &Theme, severity: Severity) -> egui::Color32 {
    match severity {
        Severity::Error => theme.colors.error,
        Severity::Warning => theme.colors.warn,
        Severity::Notice => theme.colors.text_muted,
    }
}

pub fn audit_label(id: AuditId) -> String {
    format!("a-{}", id.0)
}

pub fn host_of(origin: &str) -> &str {
    origin
        .split_once("://")
        .map_or(origin, |(_, rest)| rest)
        .trim_end_matches('/')
}

pub fn refusal_text(refusal: &SeoRefusal) -> String {
    match refusal {
        SeoRefusal::NotFound { what, valid } if valid.is_empty() => {
            format!("{} was not found", clean(what, ERROR_CAP))
        }
        SeoRefusal::NotFound { what, valid } => format!(
            "{} was not found; valid: {}",
            clean(what, ERROR_CAP),
            valid.join(", ")
        ),
        SeoRefusal::Invalid { field, why } => format!("{field}: {}", clean(why, ERROR_CAP)),
        SeoRefusal::Busy { audit } => format!("Audit {} is still running", audit_label(*audit)),
        SeoRefusal::NoAudit { site } => format!(
            "Site {} has no finished audit yet. Run an audit first",
            site.0
        ),
        SeoRefusal::NoProject { .. } => {
            "This site has no linked project, so there is no code to fix. Link a project first"
                .to_owned()
        }
        SeoRefusal::Duplicate { site } => format!("That site is already added as site {}", site.0),
        SeoRefusal::Git { why } => {
            format!("Could not create the branch: {}", clean(why, ERROR_CAP))
        }
        SeoRefusal::Unavailable { reason } => clean(reason, ERROR_CAP),
    }
}

pub fn tasks_text(site: &SiteRow, audit: &AuditView, findings: &[SeoFindingRow]) -> String {
    let mut out = format!(
        "SEO fixes for {}\nAudit {}: {} errors, {} warnings, {} notices\n\n",
        clean(host_of(&site.origin), URL_CAP),
        audit_label(audit.summary.id),
        audit.summary.errors,
        audit.summary.warnings,
        audit.summary.notices,
    );
    for finding in findings {
        out.push_str(&format!(
            "- [{}] {} {}: {}\n",
            severity_label(finding.severity),
            clean(&finding.rule, NAME_CAP),
            clean(&finding.url, URL_CAP),
            clean(&finding.detail, DETAIL_CAP),
        ));
    }
    out
}

impl SeoState {
    pub fn on_port_event(&mut self, event: &PortEvent) {
        match event {
            PortEvent::Command { id, result, .. } => self.apply(*id, result),
            PortEvent::Daemon(daemon) => self.on_event(daemon),
            PortEvent::Connection(PortConnection::Connected { .. }) => {
                self.deep.away = false;
                self.reconnected();
            }
            PortEvent::Connection(_) => self.deep.away = true,
            PortEvent::TerminalData { .. } | PortEvent::TerminalDropped { .. } => {}
        }
    }

    pub fn reconnected(&mut self) {
        self.pending.clear();
        self.batch = None;
        self.mark_all_dirty();
    }

    fn mark_all_dirty(&mut self) {
        self.dirty_list = true;
        self.dirty_site = true;
        self.dirty_keywords = true;
        self.dirty_audit = true;
        self.dirty_findings = true;
        self.dirty_pages = true;
        self.dirty_reports = true;
        self.deep.dirty = true;
    }

    pub fn show_sample_deep(&mut self, sample: sample::DeepSample) {
        let Some(site) = self.open else {
            return;
        };
        self.screen = View::Deep;
        self.deep.view = Some(sample::deep_view(site, sample));
        self.deep.diff = (sample == sample::DeepSample::Compare).then(sample::deep_diff);
        if sample == sample::DeepSample::Report {
            self.deep.ticked = [1, 2, 3]
                .into_iter()
                .map(forge_core::ipc_seo::DeepFindingId)
                .collect();
        }
    }

    pub fn load_sample(&mut self) {
        self.sample = true;
        self.loaded = true;
        self.sites = sample::sites();
        self.open = self.sites.first().map(|row| row.id);
        self.fill_sample();
        self.apply_focus();
    }

    fn fill_sample(&mut self) {
        let Some(site) = self.open else {
            return;
        };
        self.view = Some(sample::view(site));
        self.keywords = sample::keywords(site);
        self.audit = sample::audit(site);
        self.findings = sample::findings(site);
        self.pages = sample::pages(site);
        self.pages_total = self.pages.len() as u32;
        self.reports = sample::reports(site);
    }

    pub fn current(&self) -> Option<&SiteRow> {
        let open = self.open?;
        self.sites.iter().find(|row| row.id == open)
    }

    pub fn is_linked(&self) -> bool {
        self.current().is_some_and(|row| row.project.is_some())
    }

    pub fn running(&self) -> bool {
        self.current()
            .and_then(|row| row.last_audit.as_ref())
            .is_some_and(|audit| audit.state == AuditState::Running)
    }

    pub fn has_finished_audit(&self) -> bool {
        self.audit.is_some()
    }

    pub fn selected_findings(&self) -> Vec<SeoFindingId> {
        let rows: Vec<&SeoFindingRow> = if self.screen == View::Overview {
            let others = self.other_findings().into_iter().take(NOTE_SHOWN);
            self.check_findings()
                .into_iter()
                .take(NOTE_SHOWN)
                .chain(others)
                .collect()
        } else {
            self.findings.iter().collect()
        };
        rows.into_iter()
            .filter(|finding| self.checked.contains(&finding.id))
            .map(|finding| finding.id)
            .collect()
    }

    pub(crate) fn fix_selected_off(&self, chosen: usize) -> Option<&'static str> {
        if chosen == 0 {
            Some("check one to twenty findings first")
        } else if chosen > FIX_FINDINGS_MAX {
            Some("a fix branch takes at most 20 findings")
        } else if self.running() {
            Some(AUDIT_RUNNING)
        } else {
            None
        }
    }

    pub fn shown_check(&self) -> Option<&CheckRow> {
        let checks = &self.view.as_ref()?.checks;
        checks
            .iter()
            .find(|check| Some(&check.group) == self.picked_check.as_ref())
            .or_else(|| {
                checks
                    .iter()
                    .find(|check| matches!(check.state, CheckState::Issues(_)))
            })
            .or_else(|| checks.first())
    }

    fn check_rules(&self) -> Vec<&(String, Severity, u32)> {
        let Some(check) = self.shown_check() else {
            return Vec::new();
        };
        let mut rules: Vec<_> = self
            .audit
            .iter()
            .flat_map(|audit| audit.by_rule.iter())
            .filter(|(rule, _, _)| rule_group(rule) == Some(check.group.as_str()))
            .collect();
        rules.sort_by_key(|(_, severity, _)| *severity);
        rules
    }

    fn top_of_rule<'a>(&'a self, rule: &'a str) -> impl Iterator<Item = &'a SeoFindingRow> {
        self.audit
            .iter()
            .flat_map(|audit| audit.top.iter())
            .filter(move |finding| finding.rule == rule)
    }

    pub fn check_findings(&self) -> Vec<&SeoFindingRow> {
        self.check_rules()
            .into_iter()
            .flat_map(|(rule, _, _)| -> Vec<&SeoFindingRow> {
                match self.rule_findings.get(rule) {
                    Some(rows) => rows.iter().collect(),
                    None => self.top_of_rule(rule).collect(),
                }
            })
            .collect()
    }

    pub fn other_findings(&self) -> Vec<&SeoFindingRow> {
        let shown = self.shown_check().map(|check| check.group.as_str());
        let mut rows: Vec<&SeoFindingRow> = self
            .audit
            .iter()
            .flat_map(|audit| audit.top.iter())
            .filter(|finding| rule_group(&finding.rule) != shown)
            .collect();
        rows.sort_by_key(|finding| finding.severity);
        rows
    }

    fn drive_check(&mut self, port: &mut dyn AgentPort, site: SiteId) {
        let Some(audit) = self.audit.as_ref().map(|audit| audit.summary.id) else {
            return;
        };
        let missing: Vec<String> = self
            .check_rules()
            .into_iter()
            .filter(|(rule, _, count)| {
                !self.rules_asked.contains(rule) && self.top_of_rule(rule).count() < *count as usize
            })
            .map(|(rule, _, _)| rule.clone())
            .collect();
        for rule in missing {
            self.rules_asked.insert(rule.clone());
            self.issue(
                port,
                SeoCall::Findings {
                    site: Some(site),
                    all: false,
                    severity: None,
                    rule: Some(rule.clone()),
                    cursor: None,
                },
                Pending::RuleFindings { site, audit, rule },
            );
        }
    }

    pub(crate) fn forget_checks(&mut self) {
        self.focused = None;
        self.rule_findings.clear();
        self.rules_asked.clear();
        self.beside.remove("check");
    }

    pub fn fixable(&self) -> Vec<SeoFindingId> {
        let top = || self.audit.iter().flat_map(|audit| audit.top.iter());
        [Severity::Error, Severity::Warning]
            .into_iter()
            .flat_map(|severity| top().filter(move |finding| finding.severity == severity))
            .take(forge_core::ipc_seo::FIX_FINDINGS_MAX)
            .map(|finding| finding.id)
            .collect()
    }

    pub fn site_name(&self, id: SiteId) -> String {
        self.sites.iter().find(|row| row.id == id).map_or_else(
            || format!("site {}", id.0),
            |row| clean(&row.name, NAME_CAP),
        )
    }

    pub fn open_add(&mut self, project: Option<ProjectId>) {
        self.beside.remove("add");
        self.dialog = Some(Dialog::Add(AddForm {
            url: String::new(),
            name: String::new(),
            project,
            error: None,
            focused: false,
        }));
    }

    pub fn open_link(&mut self, site: Option<SiteId>, project: Option<ProjectId>) {
        self.beside.remove("link");
        let linked = site
            .and_then(|id| self.sites.iter().find(|row| row.id == id))
            .and_then(|row| row.project);
        self.dialog = Some(Dialog::Link(LinkForm {
            site: site.or(self.open),
            project: project.or(linked),
            error: None,
            focused: false,
        }));
    }

    pub(crate) fn run_all_held(&self) -> bool {
        self.run_all
    }

    pub fn request_run_all(&mut self) {
        self.run_all = true;
    }

    pub fn focus_project(&mut self, project: Option<ProjectId>) {
        self.focus_project = project;
        self.apply_focus();
    }

    fn apply_focus(&mut self) {
        let Some(project) = self.focus_project else {
            return;
        };
        if !self.loaded {
            return;
        }
        let site = self
            .sites
            .iter()
            .find(|row| row.project == Some(project))
            .map(|row| row.id);
        self.focus_project = None;
        self.no_linked = site.is_none();
        if let Some(site) = site {
            self.select(site);
        }
    }

    pub fn select(&mut self, id: SiteId) {
        if self.open == Some(id) && self.view.is_some() {
            return;
        }
        self.open = Some(id);
        self.view = None;
        self.keywords.clear();
        self.audit = None;
        self.findings.clear();
        self.findings_more = None;
        self.checked.clear();
        self.picked_check = None;
        self.forget_checks();
        self.rule = None;
        self.pages.clear();
        self.pages_more = None;
        self.pages_total = 0;
        self.reports.clear();
        self.report = None;
        self.deep.forget();
        self.last_fix = None;
        self.keyword_form = KeywordForm::default();
        self.seen_audit = None;
        self.beside.retain(|key, _| key == "list");
        if self.sample {
            self.fill_sample();
        } else {
            self.mark_all_dirty();
            self.dirty_list = false;
        }
    }

    pub fn set_view(&mut self, view: View) {
        self.screen = view;
        match view {
            View::Overview => {
                self.dirty_keywords = true;
                self.dirty_audit = true;
                self.dirty_site = true;
            }
            View::Keywords => self.dirty_keywords = true,
            View::Pages => {
                self.pages.clear();
                self.pages_more = None;
                self.dirty_pages = true;
            }
            View::Audit => {
                self.dirty_audit = true;
                self.dirty_findings = true;
            }
            View::Reports => self.dirty_reports = true,
            View::Deep => self.deep.dirty = true,
        }
    }

    pub(crate) fn reset_findings(&mut self) {
        self.findings.clear();
        self.findings_more = None;
        self.checked.clear();
        self.dirty_findings = true;
    }

    pub(crate) fn toast(&mut self, tone: ToastTone, title: &str, sub: impl Into<String>) {
        self.notice = Some(Toast {
            tone,
            title: title.to_owned(),
            sub: sub.into(),
            undo: None,
        });
    }

    pub(crate) fn set_notice(&mut self, toast: Toast) {
        self.notice = Some(toast);
    }

    pub(crate) fn mark_list_dirty(&mut self) {
        self.dirty_list = true;
    }

    pub(crate) fn mark_keywords_dirty(&mut self) {
        self.dirty_keywords = true;
    }

    pub(crate) fn mark_site_dirty(&mut self) {
        self.dirty_site = true;
    }

    pub(crate) fn mark_reports_dirty(&mut self) {
        self.dirty_reports = true;
    }

    pub(crate) fn mark_audit_dirty(&mut self) {
        self.dirty_audit = true;
        self.dirty_findings = true;
        self.dirty_pages = true;
        self.dirty_site = true;
    }

    fn on_event(&mut self, event: &Event) {
        match event.kind.as_str() {
            SEO_AUDIT_FINISHED => {
                let Some(done) = AuditFinishedEvent::from_payload(&event.payload) else {
                    return;
                };
                self.dirty_list = true;
                if Some(done.site) == self.open {
                    self.mark_audit_dirty();
                }
                let (tone, title) = match done.state {
                    AuditState::Finished => (ToastTone::Changed, "Audit finished"),
                    AuditState::Failed => (ToastTone::Refused, "Audit failed"),
                    AuditState::Cancelled => (ToastTone::Undone, "Audit cancelled"),
                    AuditState::Running => return,
                };
                self.toast(
                    tone,
                    title,
                    format!(
                        "{}: {} pages \u{b7} {} errors \u{b7} {} warnings",
                        self.site_name(done.site),
                        done.pages,
                        done.errors,
                        done.warnings
                    ),
                );
            }
            SEO_DEEP_CHANGED | SEO_DEEP_FINISHED => {
                let Some(found) = DeepEvent::from_payload(&event.payload) else {
                    return;
                };
                if Some(found.site) == self.open {
                    self.deep.dirty = true;
                }
                if event.kind != SEO_DEEP_FINISHED {
                    return;
                }
                let (tone, title) = match found.state {
                    DeepState::Finished => (ToastTone::Changed, "Deep audit finished"),
                    DeepState::Failed => (ToastTone::Refused, "Deep audit failed"),
                    DeepState::Stopped => (ToastTone::Undone, "Deep audit stopped"),
                    DeepState::Crawling | DeepState::Running => return,
                };
                self.toast(
                    tone,
                    title,
                    format!(
                        "{}: {} parts checked \u{b7} {} findings",
                        self.site_name(found.site),
                        found.checked,
                        found.findings
                    ),
                );
            }
            SEO_SITE_CHANGED => {
                let Some(changed) = SiteChangedEvent::from_payload(&event.payload) else {
                    return;
                };
                self.dirty_list = true;
                if Some(changed.site) == self.open {
                    if changed.change == SiteChange::Removed {
                        self.open = None;
                        self.view = None;
                    } else {
                        self.dirty_site = true;
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn drive(&mut self, now_f: f64, port: &mut dyn AgentPort) {
        if self.sample {
            return;
        }
        if !self.started {
            self.started = true;
            self.dirty_list = true;
            self.last_load = now_f - RELOAD_GAP;
        }
        if self.dirty_list
            && now_f - self.last_load >= RELOAD_GAP
            && !self.waiting(|kind| matches!(kind, Pending::Sites))
        {
            self.dirty_list = false;
            self.last_load = now_f;
            self.issue(port, SeoCall::Sites, Pending::Sites);
        }
        if self.run_all && self.loaded {
            self.run_all = false;
            self.run_every_site(port);
        }
        let Some(site) = self.open else {
            return;
        };
        self.drive_report(port);
        self.drive_deep(port, site);
        let audited = self
            .current()
            .and_then(|row| row.last_audit.as_ref())
            .is_some();
        let wants = |me: &Self, kind: &Pending| me.waiting(|have| have == kind);
        if self.dirty_site && !wants(self, &Pending::Site(site)) {
            self.dirty_site = false;
            self.issue(port, SeoCall::Site { site }, Pending::Site(site));
        }
        let overview_or_keywords = matches!(self.screen, View::Overview | View::Keywords);
        if self.dirty_keywords && overview_or_keywords && !wants(self, &Pending::Keywords(site)) {
            self.dirty_keywords = false;
            self.issue(port, SeoCall::Keywords { site }, Pending::Keywords(site));
        }
        let wants_audit = matches!(self.screen, View::Overview | View::Audit);
        if self.dirty_audit && wants_audit && audited && !wants(self, &Pending::Audit(site)) {
            self.dirty_audit = false;
            self.issue(
                port,
                SeoCall::Audit { site, audit: None },
                Pending::Audit(site),
            );
        }
        if self.screen == View::Overview {
            self.drive_check(port, site);
        }
        if self.dirty_findings && self.screen == View::Audit && audited {
            self.dirty_findings = false;
            self.issue_findings(port, site, None);
        }
        if self.dirty_pages && self.screen == View::Pages && audited {
            self.dirty_pages = false;
            self.issue_pages(port, site, None);
        }
        if self.dirty_reports
            && self.screen == View::Reports
            && !wants(self, &Pending::Reports(site))
        {
            self.dirty_reports = false;
            self.issue(
                port,
                SeoCall::Reports {
                    site,
                    report: None,
                    cursor: None,
                },
                Pending::Reports(site),
            );
        }
    }

    pub(crate) fn issue_findings(
        &mut self,
        port: &mut dyn AgentPort,
        site: SiteId,
        cursor: Option<u32>,
    ) {
        let kind = Pending::Findings {
            site,
            append: cursor.is_some(),
            severity: self.severity,
            rule: self.rule.clone(),
        };
        self.issue(
            port,
            SeoCall::Findings {
                site: Some(site),
                all: false,
                severity: self.severity,
                rule: self.rule.clone(),
                cursor,
            },
            kind,
        );
    }

    pub(crate) fn issue_pages(
        &mut self,
        port: &mut dyn AgentPort,
        site: SiteId,
        cursor: Option<u32>,
    ) {
        self.issue(
            port,
            SeoCall::Pages {
                site,
                audit: None,
                cursor,
            },
            Pending::Pages {
                site,
                append: cursor.is_some(),
            },
        );
    }

    fn run_every_site(&mut self, port: &mut dyn AgentPort) {
        let ids: Vec<SiteId> = self.sites.iter().map(|row| row.id).collect();
        if ids.is_empty() {
            self.toast(
                ToastTone::Refused,
                "Nothing to audit",
                "Add a site first, then run the full audit.",
            );
            return;
        }
        self.batch = Some(RunBatch {
            waiting: ids.len() as u32,
            ..RunBatch::default()
        });
        for site in ids {
            self.issue(
                port,
                SeoCall::AuditRun { site },
                Pending::Run { site, batch: true },
            );
        }
    }

    pub(crate) fn issue(&mut self, port: &mut dyn AgentPort, call: SeoCall, kind: Pending) {
        let id = port.seo(call);
        self.pending.push((id, kind));
    }

    pub(crate) fn waiting(&self, matcher: impl Fn(&Pending) -> bool) -> bool {
        self.pending.iter().any(|(_, kind)| matcher(kind))
    }

    pub fn busy_dialog(&self) -> bool {
        self.waiting(|kind| {
            matches!(
                kind,
                Pending::SiteAdd | Pending::SiteLink | Pending::SiteRemove(_)
            )
        })
    }
}

pub fn show(ui: &mut Ui, state: &mut SeoState, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    let now_f = ui.input(|input| input.time);
    state.project = cx.project;
    state.drive(now_f, port);
    if let Some(toast) = state.notice.take() {
        *cx.toast = Some(toast);
    }
    if let Some(text) = state.to_copy.take() {
        ui.ctx().copy_text(text.clone());
        state.copied = Some(text);
    }

    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, 0.0, theme.colors.bg);
    let bar_width = theme.sizes.activity_bar + theme.space.s4;
    let bar = Rect::from_min_max(full.min, pos2(full.left() + bar_width, full.bottom()));
    let gap = gap(&theme);
    let left_rect = Rect::from_min_max(
        pos2(bar.right() + gap, full.top()),
        pos2(bar.right() + gap + theme.sizes.explorer, full.bottom()),
    );
    let wide = !matches!(state.screen, View::Overview | View::Deep)
        && full.width()
            >= bar_width
                + theme.sizes.explorer
                + theme.sizes.browser_panel
                + CENTRE_MIN_WITH_SIDE
                + gap * 3.0;
    let right_rect = if wide {
        Rect::from_min_max(
            pos2(full.right() - theme.sizes.browser_panel, full.top()),
            full.max,
        )
    } else {
        Rect::from_min_max(full.right_top(), full.max)
    };
    let centre = Rect::from_min_max(
        pos2(left_rect.right() + gap, full.top()),
        if wide {
            pos2(right_rect.left() - gap, full.bottom())
        } else {
            full.max
        },
    );

    let mut todo = Vec::new();
    Block::new(&theme)
        .pad(0.0)
        .salt("seo_bar_block")
        .show(ui, bar, |ui| {
            let mut bar_ui = child(ui, bar);
            todo.extend(sites::activity(&mut bar_ui, state, &theme));
        });
    Block::new(&theme)
        .pad(0.0)
        .salt("seo_sites_block")
        .show(ui, left_rect, |ui| {
            let mut left_ui = child(ui, left_rect);
            todo.extend(sites::show(&mut left_ui, state, &theme));
        });
    if wide {
        Block::new(&theme)
            .pad(0.0)
            .salt("seo_side_block")
            .show(ui, right_rect, |ui| {
                let mut right_ui = child(ui, right_rect);
                todo.extend(overview::side(&mut right_ui, state, &theme));
            });
    }
    Block::new(&theme)
        .pad(0.0)
        .salt("seo_centre_block")
        .show(ui, centre, |ui| {
            todo.extend(show_centre(ui, state, &theme, centre));
        });
    todo.extend(dialogs::show(ui, state, &theme));
    todo.extend(deep::dialogs(ui, state, &theme, cx.engines));
    state.save_deep_page(ui.ctx());
    for action in todo {
        state.run(port, cx, action);
    }
    ui.advance_cursor_after_rect(full);
}

fn child(ui: &mut Ui, rect: Rect) -> Ui {
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::LEFT)),
    );
    child.shrink_clip_rect(rect);
    child
}

fn show_centre(ui: &mut Ui, state: &mut SeoState, theme: &Theme, rect: Rect) -> Vec<Do> {
    let response = ui.interact(rect, ui.scope_id().with("seo.view"), Sense::hover());
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_author_id("seo.view");
        node.set_label("SEO view");
        node.set_description(VIEW_NOTE);
        node.set_class_name(VIEW_ONLY_CLASS);
    });
    let mut centre = child(ui, rect);
    overview::centre(&mut centre, state, theme)
}
