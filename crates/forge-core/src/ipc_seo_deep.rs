use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::engine::EngineKind;
use crate::ipc_seo::{InvalidSeoValue, SiteId};
use crate::{NewEvent, ProjectId, SessionId, Topic, UnixMs};

pub const DEEP_RUNS_KEPT: u32 = 20;
pub const DEEP_AT_A_TIME: usize = 3;
pub const DEEP_CRAWL_FRESH_MS: UnixMs = 60 * 60 * 1000;
pub const DEEP_PAGE_SIZE: u32 = 20;
pub const DEEP_ALL: u32 = 500;
pub const DEEP_FINDINGS_PER_PART: usize = 20;
pub const DEEP_URLS_PER_FINDING: usize = 50;
pub const DEEP_TITLE_CHARS: usize = 120;
pub const DEEP_DETAIL_CHARS: usize = 600;
pub const DEEP_PROOF_CHARS: usize = 400;
pub const DEEP_SUMMARY_CHARS: usize = 600;
pub const DEEP_REASON_CHARS: usize = 200;
pub const DEEP_URL_CHARS: usize = 500;
pub const DEEP_PAGES_CHECKED_MAX: u32 = 5_000;
pub const DEEP_READS_PER_SPECIALIST: usize = 20;
pub const DEEP_PART_BYTES: usize = 2_500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeepId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeepFindingId(pub i64);

macro_rules! words {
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
#[serde(rename_all = "kebab-case")]
pub enum DeepPart {
    Technical,
    Content,
    Schema,
    Speed,
    Images,
    AiSearch,
    Sitemap,
    Intent,
}

words!(
    DeepPart,
    "technical, content, schema, speed, images, ai-search, sitemap, intent",
    {
        Technical => "technical",
        Content => "content",
        Schema => "schema",
        Speed => "speed",
        Images => "images",
        AiSearch => "ai-search",
        Sitemap => "sitemap",
        Intent => "intent",
    }
);

impl DeepPart {
    pub fn label(self) -> &'static str {
        match self {
            DeepPart::Technical => "Technical",
            DeepPart::Content => "Content",
            DeepPart::Schema => "Structured data",
            DeepPart::Speed => "Speed",
            DeepPart::Images => "Images",
            DeepPart::AiSearch => "AI search",
            DeepPart::Sitemap => "Sitemap",
            DeepPart::Intent => "Search intent",
        }
    }

    pub fn role_id(self) -> String {
        format!("seo-{}-specialist", self.as_str())
    }

    pub fn weight(self) -> u32 {
        match self {
            DeepPart::Content => 43,
            DeepPart::Technical => 19,
            DeepPart::Sitemap => 3,
            DeepPart::Schema | DeepPart::Speed | DeepPart::AiSearch => 10,
            DeepPart::Images => 5,
            DeepPart::Intent => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeepSeverity {
    High,
    Medium,
    Low,
}

words!(DeepSeverity, "high, medium, low", {
    High => "high",
    Medium => "medium",
    Low => "low",
});

impl DeepSeverity {
    pub fn label(self) -> &'static str {
        match self {
            DeepSeverity::High => "High",
            DeepSeverity::Medium => "Medium",
            DeepSeverity::Low => "Low",
        }
    }

    pub fn points(self) -> f64 {
        match self {
            DeepSeverity::High => 20.0,
            DeepSeverity::Medium => 10.0,
            DeepSeverity::Low => 4.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeepState {
    Crawling,
    Running,
    Finished,
    Stopped,
    Failed,
}

words!(DeepState, "crawling, running, finished, stopped, failed", {
    Crawling => "crawling",
    Running => "running",
    Finished => "finished",
    Stopped => "stopped",
    Failed => "failed",
});

impl DeepState {
    pub fn active(self) -> bool {
        matches!(self, DeepState::Crawling | DeepState::Running)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartState {
    Waiting,
    Running,
    Checked,
    NotChecked,
}

words!(PartState, "waiting, running, checked, not_checked", {
    Waiting => "waiting",
    Running => "running",
    Checked => "checked",
    NotChecked => "not_checked",
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepFindingInput {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub proof: String,
    #[serde(default)]
    pub urls: Vec<String>,
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub site_wide: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepHandIn {
    pub deep: DeepId,
    pub part: DeepPart,
    pub checked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub pages_checked: u32,
    #[serde(default)]
    pub findings: Vec<DeepFindingInput>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeepPageView {
    #[default]
    Head,
    Text,
    Images,
    Html,
}

impl DeepPageView {
    pub const fn as_str(self) -> &'static str {
        match self {
            DeepPageView::Head => "head",
            DeepPageView::Text => "text",
            DeepPageView::Images => "images",
            DeepPageView::Html => "html",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepPage {
    pub site: SiteId,
    pub url: String,
    pub status: u16,
    pub ms: u32,
    pub bytes: u64,
    pub content_type: Option<String>,
    pub view: DeepPageView,
    pub part: String,
    pub cursor: u32,
    pub next: Option<u32>,
    pub total: u32,
    pub reads_left: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepPlan {
    pub engine: EngineKind,
    pub model: Option<String>,
    pub last_tokens: Option<u64>,
    pub pack_on: bool,
    pub crawl_ms: Option<UnixMs>,
    pub project: Option<ProjectId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepRow {
    pub id: DeepId,
    pub state: DeepState,
    pub started_ms: UnixMs,
    pub finished_ms: Option<UnixMs>,
    pub score: Option<u8>,
    pub pages: u32,
    pub checked_parts: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepPartRow {
    pub part: DeepPart,
    pub state: PartState,
    pub score: Option<u8>,
    pub reason: Option<String>,
    pub summary: String,
    pub session: Option<SessionId>,
    pub findings: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepFindingRow {
    pub id: DeepFindingId,
    pub part: DeepPart,
    pub severity: DeepSeverity,
    pub title: String,
    pub detail: String,
    pub proof: String,
    pub urls: Vec<String>,
    pub site_wide: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepReport {
    pub row: DeepRow,
    pub engine: EngineKind,
    pub model: Option<String>,
    pub tokens: Option<u64>,
    pub error: Option<String>,
    pub headline: String,
    pub advice: String,
    pub parts: Vec<DeepPartRow>,
    pub findings: Vec<DeepFindingRow>,
    pub total_findings: u32,
    pub more: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepView {
    pub site: SiteId,
    pub plan: DeepPlan,
    pub runs: Vec<DeepRow>,
    pub report: Option<DeepReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepPartChange {
    pub part: DeepPart,
    pub before: Option<u8>,
    pub now: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepDiff {
    pub now: DeepRow,
    pub before: DeepRow,
    pub parts: Vec<DeepPartChange>,
    pub fresh: Vec<DeepFindingRow>,
    pub fixed: Vec<DeepFindingRow>,
    pub still: Vec<DeepFindingRow>,
    pub unknown: Vec<DeepFindingRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepEvent {
    pub site: SiteId,
    pub deep: DeepId,
    pub state: DeepState,
    pub checked: u32,
    pub not_checked: u32,
    pub findings: u32,
}

impl DeepEvent {
    pub fn into_event(self, kind: &str) -> NewEvent {
        NewEvent {
            topic: Topic::site(self.site),
            kind: kind.to_owned(),
            payload: serde_json::to_value(&self).unwrap_or_default(),
        }
    }

    pub fn from_payload(payload: &serde_json::Value) -> Option<Self> {
        serde_json::from_value(payload.clone()).ok()
    }
}
