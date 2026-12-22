use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

pub use crate::ipc_seo_deep::*;
use crate::{NewEvent, ProjectId, SessionId, Topic, UnixMs};

pub const NOT_BUILT: &str = "not built yet";

pub const NAME_MAX: usize = 80;
pub const KEYWORD_MAX: usize = 80;
pub const KEYWORDS_PER_SITE: usize = 200;
pub const FIX_FINDINGS_MAX: usize = 20;
pub const REPORT_MAX_BYTES: usize = 64 * 1024;
pub const BRIEF_MAX_CHARS: usize = 4_000;
pub const DETAIL_MAX: usize = 200;
pub const TOP_FINDINGS: usize = 20;
pub const REPORTS_KEPT: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SiteId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AuditId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SeoFindingId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReportId(pub i64);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{value}` is not one of: {valid}")]
pub struct InvalidSeoValue {
    pub value: String,
    pub valid: &'static str,
}

macro_rules! text_enum {
    ($name:ident, $valid:literal, { $($variant:ident => $text:literal),+ $(,)? }) => {
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text),+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = InvalidSeoValue;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                match text {
                    $($text => Ok($name::$variant),)+
                    other => Err(InvalidSeoValue {
                        value: other.to_owned(),
                        valid: $valid,
                    }),
                }
            }
        }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Notice,
}

text_enum!(Severity, "error, warning, notice", {
    Error => "error",
    Warning => "warning",
    Notice => "notice",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditState {
    Running,
    Finished,
    Failed,
    Cancelled,
}

text_enum!(AuditState, "running, finished, failed, cancelled", {
    Running => "running",
    Finished => "finished",
    Failed => "failed",
    Cancelled => "cancelled",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnState {
    Ready,
    NotAvailable,
    Declared,
}

text_enum!(ConnState, "ready, not_available, declared", {
    Ready => "ready",
    NotAvailable => "not_available",
    Declared => "declared",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    NotRun,
    Pass,
    Issues(u32),
    NeedsSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SeoBy {
    You,
    Session(SessionId),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not one of: you, session:<id>")]
pub struct InvalidSeoBy(pub String);

impl fmt::Display for SeoBy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SeoBy::You => f.write_str("you"),
            SeoBy::Session(id) => write!(f, "session:{}", id.0),
        }
    }
}

impl FromStr for SeoBy {
    type Err = InvalidSeoBy;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "you" => Ok(SeoBy::You),
            other => other
                .strip_prefix("session:")
                .and_then(|id| id.parse::<i64>().ok())
                .map(|id| SeoBy::Session(SessionId(id)))
                .ok_or_else(|| InvalidSeoBy(text.to_owned())),
        }
    }
}

impl Serialize for SeoBy {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for SeoBy {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "seo_op", rename_all = "snake_case")]
pub enum SeoCall {
    Sites,
    Site {
        site: SiteId,
    },
    Audit {
        site: SiteId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audit: Option<AuditId>,
    },
    Findings {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        site: Option<SiteId>,
        #[serde(default)]
        all: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        severity: Option<Severity>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rule: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<u32>,
    },
    Pages {
        site: SiteId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audit: Option<AuditId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<u32>,
    },
    Keywords {
        site: SiteId,
    },
    Reports {
        site: SiteId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        report: Option<ReportId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<u32>,
    },
    AuditRun {
        site: SiteId,
    },
    KeywordAdd {
        site: SiteId,
        keyword: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page: Option<String>,
    },
    KeywordRemove {
        site: SiteId,
        keyword: String,
    },
    ReportBuild {
        site: SiteId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audit: Option<AuditId>,
    },
    FixBranch {
        site: SiteId,
        findings: Vec<SeoFindingId>,
        #[serde(default)]
        start: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deep: Option<DeepId>,
    },
    Deep {
        site: SiteId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deep: Option<DeepId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part: Option<DeepPart>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        severity: Option<DeepSeverity>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    DeepCompare {
        site: SiteId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deep: Option<DeepId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        with: Option<DeepId>,
    },
    DeepRun {
        site: SiteId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        engine: Option<crate::engine::EngineKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    DeepStop {
        site: SiteId,
    },
    DeepSubmit {
        session: SessionId,
        hand: Box<DeepHandIn>,
    },
    DeepPrintable {
        site: SiteId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deep: Option<DeepId>,
    },
    DeepPage {
        site: SiteId,
        address: String,
        #[serde(default)]
        view: DeepPageView,
        #[serde(default)]
        cursor: u32,
    },
    SiteAdd {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
    },
    SiteLink {
        site: SiteId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
    },
    SiteRemove {
        site: SiteId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "seo_r", content = "value", rename_all = "snake_case")]
pub enum SeoReply {
    Sites {
        rows: Vec<SiteRow>,
        skipped: u32,
    },
    Site(Box<SiteView>),
    Audit(Box<AuditView>),
    Findings(FindingsPage),
    Pages(PagesPage),
    Keywords(Vec<KeywordRow>),
    Reports(Vec<ReportRow>),
    Report(ReportPage),
    AuditStarted {
        site: SiteId,
        audit: AuditId,
    },
    KeywordAdded(KeywordRow),
    KeywordRemoved(KeywordRow),
    ReportBuilt(ReportRow),
    FixBranched {
        project: ProjectId,
        branch: String,
        card: SessionId,
        findings: u32,
    },
    SiteAdded(SiteRow),
    SiteLinked {
        site: SiteId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
    },
    SiteRemoved {
        site: SiteId,
        audits: u32,
    },
    Refused(SeoRefusal),
    Deep(Box<DeepView>),
    DeepCompare(Box<DeepDiff>),
    DeepStarted {
        site: SiteId,
        deep: DeepId,
    },
    DeepStopped {
        site: SiteId,
        deep: DeepId,
    },
    DeepTaken {
        deep: DeepId,
        part: DeepPart,
        score: Option<u8>,
    },
    DeepPrintable {
        deep: DeepId,
        name: String,
        html: String,
    },
    DeepPage(Box<DeepPage>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteRow {
    pub id: SiteId,
    pub origin: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_audit: Option<AuditSummary>,
    pub keywords: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditSummary {
    pub id: AuditId,
    pub state: AuditState,
    pub pages: u32,
    pub errors: u32,
    pub warnings: u32,
    pub notices: u32,
    pub started_ms: UnixMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<UnixMs>,
    pub by: SeoBy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteView {
    pub row: SiteRow,
    pub connections: Vec<ConnectionRow>,
    pub tiles: Vec<TileRow>,
    pub checks: Vec<CheckRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionRow {
    pub name: String,
    pub state: ConnState,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TileRow {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRow {
    pub group: String,
    pub label: String,
    pub how: String,
    pub state: CheckState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditView {
    pub site: SiteId,
    pub summary: AuditSummary,
    pub robots: String,
    pub sitemap: String,
    pub by_rule: Vec<(String, Severity, u32)>,
    pub top: Vec<SeoFindingRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeoFindingRow {
    pub id: SeoFindingId,
    pub site: SiteId,
    pub audit: AuditId,
    pub rule: String,
    pub severity: Severity,
    pub url: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingsPage {
    pub rows: Vec<SeoFindingRow>,
    pub sites: u32,
    pub skipped_sites: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRow {
    pub url: String,
    pub status: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description_chars: Option<u32>,
    pub h1: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<String>,
    pub noindex: bool,
    pub depth: u8,
    pub ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PagesPage {
    pub audit: AuditId,
    pub rows: Vec<PageRow>,
    pub total: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeywordRow {
    pub keyword: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<i32>,
    pub by: SeoBy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportRow {
    pub id: ReportId,
    pub audit: AuditId,
    pub chars: u32,
    pub by: SeoBy,
    pub built_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportPage {
    pub id: ReportId,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "refusal", rename_all = "snake_case")]
pub enum SeoRefusal {
    NotFound { what: String, valid: Vec<String> },
    Invalid { field: String, why: String },
    Busy { audit: AuditId },
    NoAudit { site: SiteId },
    NoProject { site: SiteId },
    Duplicate { site: SiteId },
    Git { why: String },
    Unavailable { reason: String },
}

pub fn rule_group(rule: &str) -> Option<&'static str> {
    match rule.split_once('.')?.0 {
        "title" | "description" => Some("titles_meta"),
        "h1" | "jsonld" | "lang" | "img" => Some("headings_data"),
        "page" | "link" | "redirect" | "canonical" => Some("links_redirects"),
        "robots" | "sitemap" => Some("sitemap_robots"),
        _ => None,
    }
}

impl SeoRefusal {
    pub fn not_built() -> Self {
        SeoRefusal::Unavailable {
            reason: NOT_BUILT.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RobotsState {
    Found,
    Missing,
    Error(u16),
}

impl fmt::Display for RobotsState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RobotsState::Found => f.write_str("found"),
            RobotsState::Missing => f.write_str("missing"),
            RobotsState::Error(status) => write!(f, "error {status}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SitemapState {
    Found { urls: u32 },
    Missing,
    Error(u16),
}

impl fmt::Display for SitemapState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SitemapState::Found { urls } => write!(f, "found, {urls} urls"),
            SitemapState::Missing => f.write_str("missing"),
            SitemapState::Error(status) => write!(f, "error {status}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditFinishedEvent {
    pub site: SiteId,
    pub audit: AuditId,
    pub state: AuditState,
    pub pages: u32,
    pub errors: u32,
    pub warnings: u32,
    pub notices: u32,
}

impl AuditFinishedEvent {
    pub fn into_event(self) -> NewEvent {
        NewEvent {
            topic: Topic::site(self.site),
            kind: crate::surface::seo::SEO_AUDIT_FINISHED.to_owned(),
            payload: serde_json::to_value(&self).unwrap_or_default(),
        }
    }

    pub fn from_payload(payload: &serde_json::Value) -> Option<Self> {
        serde_json::from_value(payload.clone()).ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiteChange {
    Added,
    Linked,
    Unlinked,
    Removed,
}

text_enum!(SiteChange, "added, linked, unlinked, removed", {
    Added => "added",
    Linked => "linked",
    Unlinked => "unlinked",
    Removed => "removed",
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteChangedEvent {
    pub site: SiteId,
    pub change: SiteChange,
}

impl SiteChangedEvent {
    pub fn into_event(self) -> NewEvent {
        NewEvent {
            topic: Topic::site(self.site),
            kind: crate::surface::seo::SEO_SITE_CHANGED.to_owned(),
            payload: serde_json::to_value(&self).unwrap_or_default(),
        }
    }

    pub fn from_payload(payload: &serde_json::Value) -> Option<Self> {
        serde_json::from_value(payload.clone()).ok()
    }
}
