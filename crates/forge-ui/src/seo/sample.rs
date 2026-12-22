use forge_core::ipc_seo::{
    AuditId, AuditState, AuditSummary, AuditView, CheckRow, CheckState, ConnState, ConnectionRow,
    DeepDiff, DeepFindingId, DeepFindingRow, DeepId, DeepPart, DeepPartChange, DeepPartRow,
    DeepPlan, DeepReport, DeepRow, DeepSeverity, DeepState, DeepView, KeywordRow, PageRow,
    PartState, ReportId, ReportRow, SeoBy, SeoFindingId, SeoFindingRow, Severity, SiteId, SiteRow,
    SiteView, TileRow, rule_group,
};
use forge_core::{ProjectId, now_ms};

pub const LINKED: SiteId = SiteId(1);
pub const CLIENT: SiteId = SiteId(2);
pub const OTHER: SiteId = SiteId(3);

fn summary(id: i64, site: SiteId, pages: u32, ago_ms: i64) -> AuditSummary {
    let rows = findings(site);
    let of = |severity| rows.iter().filter(|row| row.severity == severity).count() as u32;
    let (errors, warnings, notices) = (
        of(Severity::Error),
        of(Severity::Warning),
        of(Severity::Notice),
    );
    AuditSummary {
        id: AuditId(id),
        state: AuditState::Finished,
        pages,
        errors,
        warnings,
        notices,
        started_ms: now_ms() - ago_ms - 60_000,
        finished_ms: Some(now_ms() - ago_ms),
        by: SeoBy::You,
    }
}

pub fn sites() -> Vec<SiteRow> {
    vec![
        SiteRow {
            id: LINKED,
            origin: "https://acmeweb.example".to_owned(),
            name: "acmeweb.example".to_owned(),
            project: Some(ProjectId(1)),
            project_name: Some("acmeweb-v2".to_owned()),
            last_audit: Some(summary(12, LINKED, 41, 2 * 3_600_000)),
            keywords: 3,
        },
        SiteRow {
            id: CLIENT,
            origin: "https://clientshop.example".to_owned(),
            name: "clientshop.example".to_owned(),
            project: None,
            project_name: None,
            last_audit: Some(summary(9, CLIENT, 212, 26 * 3_600_000)),
            keywords: 3,
        },
        SiteRow {
            id: OTHER,
            origin: "https://competitor.example".to_owned(),
            name: "competitor.example".to_owned(),
            project: None,
            project_name: None,
            last_audit: None,
            keywords: 0,
        },
    ]
}

fn check(group: &str, label: &str, how: &str, state: CheckState) -> CheckRow {
    CheckRow {
        group: group.to_owned(),
        label: label.to_owned(),
        how: how.to_owned(),
        state,
    }
}

pub fn view(site: SiteId) -> SiteView {
    let row = sites()
        .into_iter()
        .find(|row| row.id == site)
        .unwrap_or_else(|| sites().remove(0));
    let audited = row.last_audit.is_some();
    let rows = findings(site);
    let run = |group: &str| {
        let issues = rows
            .iter()
            .filter(|row| rule_group(&row.rule) == Some(group))
            .count() as u32;
        if !audited {
            CheckState::NotRun
        } else if issues == 0 {
            CheckState::Pass
        } else {
            CheckState::Issues(issues)
        }
    };
    let connections = vec![
        ConnectionRow {
            name: "Crawler".to_owned(),
            state: ConnState::Ready,
            note: "built in".to_owned(),
        },
        ConnectionRow {
            name: "Search Console".to_owned(),
            state: ConnState::NotAvailable,
            note: "needs a source".to_owned(),
        },
        ConnectionRow {
            name: "Analytics (GA4)".to_owned(),
            state: ConnState::NotAvailable,
            note: "needs a source".to_owned(),
        },
        ConnectionRow {
            name: "PageSpeed".to_owned(),
            state: ConnState::NotAvailable,
            note: "needs a source".to_owned(),
        },
        ConnectionRow {
            name: "Business Profile".to_owned(),
            state: ConnState::NotAvailable,
            note: "needs a source".to_owned(),
        },
        ConnectionRow {
            name: "Bing Webmaster".to_owned(),
            state: ConnState::NotAvailable,
            note: "needs a source".to_owned(),
        },
    ];
    let tile = |label: &str, source: &str| TileRow {
        label: label.to_owned(),
        value: None,
        source: source.to_owned(),
    };
    SiteView {
        row,
        connections,
        tiles: vec![
            tile("Clicks", "Search Console"),
            tile("Impressions", "Search Console"),
            tile("Avg. position", "Search Console"),
            tile("Core Web Vitals", "PageSpeed \u{b7} run audit"),
        ],
        checks: vec![
            check(
                "titles_meta",
                "Titles & meta descriptions",
                "crawl",
                run("titles_meta"),
            ),
            check(
                "headings_data",
                "Headings & structured data",
                "crawl",
                run("headings_data"),
            ),
            check(
                "links_redirects",
                "Broken links & redirects",
                "crawl",
                run("links_redirects"),
            ),
            check(
                "sitemap_robots",
                "Sitemap & robots.txt",
                "crawl",
                run("sitemap_robots"),
            ),
            check(
                "speed",
                "Speed & Core Web Vitals",
                "PageSpeed",
                CheckState::NeedsSource,
            ),
            check(
                "indexing",
                "Indexing coverage",
                "Search Console",
                CheckState::NeedsSource,
            ),
        ],
    }
}

pub fn keywords(site: SiteId) -> Vec<KeywordRow> {
    if site == OTHER {
        return Vec::new();
    }
    ["/", "/our-services", "/blog"]
        .iter()
        .enumerate()
        .map(|(index, page)| KeywordRow {
            keyword: format!("[keyword {}]", index + 1),
            page: Some((*page).to_owned()),
            position: None,
            change: None,
            by: SeoBy::You,
        })
        .collect()
}

fn finding(
    id: i64,
    rule: &str,
    severity: Severity,
    url: &str,
    detail: &str,
    site: SiteId,
) -> SeoFindingRow {
    SeoFindingRow {
        id: SeoFindingId(id),
        site,
        audit: AuditId(if site == LINKED { 12 } else { 9 }),
        rule: rule.to_owned(),
        severity,
        url: url.to_owned(),
        detail: detail.to_owned(),
    }
}

pub fn findings(site: SiteId) -> Vec<SeoFindingRow> {
    if site == OTHER {
        return Vec::new();
    }
    vec![
        finding(
            88,
            "link.broken",
            Severity::Error,
            "/pricing",
            "404 (linked from /)",
            site,
        ),
        finding(
            89,
            "link.broken",
            Severity::Error,
            "/blog/old-post",
            "404 (linked from /blog)",
            site,
        ),
        finding(
            90,
            "page.status",
            Severity::Error,
            "/contact",
            "responded 500",
            site,
        ),
        finding(
            91,
            "title.missing",
            Severity::Error,
            "/our-services",
            "no <title> element",
            site,
        ),
        finding(
            92,
            "description.missing",
            Severity::Warning,
            "/blog",
            "no meta description",
            site,
        ),
        finding(
            93,
            "h1.multiple",
            Severity::Notice,
            "/",
            "3 h1 elements",
            site,
        ),
        finding(
            94,
            "img.alt_missing",
            Severity::Warning,
            "/about",
            "4 images without alt text",
            site,
        ),
        finding(
            95,
            "description.missing",
            Severity::Warning,
            "/pricing",
            "no meta description",
            site,
        ),
        finding(
            96,
            "title.duplicate",
            Severity::Warning,
            "/blog/old-post",
            "same title as /blog",
            site,
        ),
        finding(
            97,
            "img.alt_missing",
            Severity::Warning,
            "/our-services",
            "2 images without alt text",
            site,
        ),
        finding(
            98,
            "title.length",
            Severity::Notice,
            "/about",
            "title is 74 characters; aim for 10 to 60",
            site,
        ),
        finding(
            99,
            "description.length",
            Severity::Notice,
            "/",
            "description is 31 characters; aim for 50 to 160",
            site,
        ),
        finding(
            100,
            "redirect.internal",
            Severity::Notice,
            "/services",
            "301 to /our-services",
            site,
        ),
    ]
}

fn by_rule(rows: &[SeoFindingRow]) -> Vec<(String, Severity, u32)> {
    let mut out: Vec<(String, Severity, u32)> = Vec::new();
    for row in rows {
        match out.iter_mut().find(|(rule, _, _)| *rule == row.rule) {
            Some((_, _, count)) => *count += 1,
            None => out.push((row.rule.clone(), row.severity, 1)),
        }
    }
    out
}

pub fn audit(site: SiteId) -> Option<AuditView> {
    let summary = sites().into_iter().find(|row| row.id == site)?.last_audit?;
    Some(AuditView {
        site,
        summary,
        robots: "found".to_owned(),
        sitemap: "found, 38 urls".to_owned(),
        by_rule: by_rule(&findings(site)),
        top: findings(site),
    })
}

pub fn pages(site: SiteId) -> Vec<PageRow> {
    if site == OTHER {
        return Vec::new();
    }
    let row =
        |url: &str, status: u16, title: Option<&str>, desc: Option<u32>, h1: u8, depth: u8| {
            PageRow {
                url: url.to_owned(),
                status,
                title: title.map(str::to_owned),
                description_chars: desc,
                h1,
                canonical: None,
                noindex: false,
                depth,
                ms: 120 + u32::from(depth) * 40,
            }
        };
    vec![
        row("/", 200, Some("[page title 1]"), Some(148), 3, 0),
        row("/our-services", 200, None, Some(120), 1, 1),
        row("/blog", 200, Some("[page title 3]"), None, 1, 1),
        row("/pricing", 404, None, None, 0, 1),
        row("/contact", 500, None, None, 0, 1),
        row("/about", 200, Some("[page title 6]"), Some(155), 1, 1),
    ]
}

pub fn reports(site: SiteId) -> Vec<ReportRow> {
    if site != LINKED {
        return Vec::new();
    }
    vec![ReportRow {
        id: ReportId(5),
        audit: AuditId(12),
        chars: 2_480,
        by: SeoBy::You,
        built_ms: now_ms() - 3_600_000,
    }]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeepSample {
    Report,
    Empty,
    Running,
    Compare,
}

fn deep_finding(
    id: i64,
    part: DeepPart,
    severity: DeepSeverity,
    title: &str,
    detail: &str,
    url: &str,
) -> DeepFindingRow {
    DeepFindingRow {
        id: DeepFindingId(id),
        part,
        severity,
        title: title.to_owned(),
        detail: detail.to_owned(),
        proof: format!("Seen at {url}."),
        urls: vec![url.to_owned()],
        site_wide: false,
    }
}

fn deep_findings() -> Vec<DeepFindingRow> {
    use DeepPart::{AiSearch, Content, Images, Intent, Schema, Speed, Technical};
    use DeepSeverity::{High, Low, Medium};
    vec![
        deep_finding(
            1,
            Schema,
            High,
            "No structured data on service pages",
            "6 pages. Google cannot show prices or reviews for them.",
            "/services",
        ),
        deep_finding(
            2,
            AiSearch,
            High,
            "AI crawlers are blocked in robots.txt",
            "Assistants cannot read or quote the site.",
            "/robots.txt",
        ),
        deep_finding(
            3,
            Speed,
            High,
            "Home page main picture loads late",
            "It is 1.8 MB and starts after the scripts.",
            "/",
        ),
        deep_finding(
            4,
            Content,
            Medium,
            "Blog posts name no author",
            "12 posts. Readers cannot tell who wrote them.",
            "/blog",
        ),
        deep_finding(
            5,
            Images,
            Medium,
            "Pictures have no alt text",
            "4 pages. Screen readers and search skip them.",
            "/about",
        ),
        deep_finding(
            6,
            Intent,
            Medium,
            "The pricing page answers a different question",
            "People searching prices get a feature list.",
            "/pricing",
        ),
        deep_finding(
            7,
            Technical,
            Low,
            "Two addresses serve the same page",
            "Search has to choose one of them.",
            "/our-services",
        ),
    ]
}

fn deep_parts(state: &[(PartState, Option<u8>)]) -> Vec<DeepPartRow> {
    DeepPart::ALL
        .iter()
        .zip(state)
        .map(|(part, (state, score))| DeepPartRow {
            part: *part,
            state: *state,
            score: *score,
            reason: (*state == PartState::NotChecked)
                .then(|| "The specialist ended without handing in a result.".to_owned()),
            summary: String::new(),
            session: None,
            findings: 0,
        })
        .collect()
}

fn deep_row(id: i64, score: Option<u8>, ago_ms: i64, state: DeepState) -> DeepRow {
    let started_ms = now_ms() - ago_ms;
    DeepRow {
        id: DeepId(id),
        state,
        started_ms,
        finished_ms: (!state.active()).then_some(started_ms + 12 * 60_000),
        score,
        pages: 41,
        checked_parts: 8,
    }
}

pub fn deep_view(site: SiteId, sample: DeepSample) -> DeepView {
    let plan = DeepPlan {
        engine: forge_core::engine::EngineKind::Claude,
        model: Some("sonnet".to_owned()),
        last_tokens: None,
        pack_on: true,
        crawl_ms: None,
        project: Some(ProjectId(1)),
    };
    if sample == DeepSample::Empty {
        return DeepView {
            site,
            plan,
            runs: Vec::new(),
            report: None,
        };
    }
    let now = deep_row(2, Some(74), 3_600_000, DeepState::Finished);
    let before = deep_row(1, Some(62), 8 * 86_400_000, DeepState::Finished);
    let checked = |score| (PartState::Checked, Some(score));
    if sample == DeepSample::Running {
        let run = deep_row(3, None, 4 * 60_000, DeepState::Running);
        let waiting = (PartState::Waiting, None);
        let running = (PartState::Running, None);
        let parts = deep_parts(&[
            checked(82),
            checked(71),
            checked(58),
            running,
            running,
            running,
            waiting,
            waiting,
        ]);
        return DeepView {
            site,
            plan,
            runs: vec![run.clone(), now],
            report: Some(DeepReport {
                row: run,
                engine: forge_core::engine::EngineKind::Claude,
                model: Some("sonnet".to_owned()),
                tokens: None,
                error: None,
                headline: String::new(),
                advice: String::new(),
                parts,
                findings: Vec::new(),
                total_findings: 0,
                more: None,
            }),
        };
    }
    let findings = deep_findings();
    DeepView {
        site,
        plan: DeepPlan {
            last_tokens: Some(412_000),
            ..plan
        },
        runs: vec![now.clone(), before],
        report: Some(DeepReport {
            row: now,
            engine: forge_core::engine::EngineKind::Claude,
            model: Some("sonnet".to_owned()),
            tokens: Some(412_000),
            error: None,
            headline: "Good base. Three things hold it back.".to_owned(),
            advice: "Structured data, AI search and speed. Fixing the first three findings should help the most.".to_owned(),
            parts: deep_parts(&[
                checked(82),
                checked(71),
                checked(58),
                checked(66),
                checked(77),
                checked(49),
                checked(95),
                checked(63),
            ]),
            total_findings: findings.len() as u32,
            findings,
            more: None,
        }),
    }
}

pub fn deep_diff() -> DeepDiff {
    let findings = deep_findings();
    DeepDiff {
        now: deep_row(2, Some(74), 3_600_000, DeepState::Finished),
        before: deep_row(1, Some(62), 8 * 86_400_000, DeepState::Finished),
        parts: DeepPart::ALL
            .iter()
            .zip([
                (70, 82),
                (71, 71),
                (40, 58),
                (60, 66),
                (77, 77),
                (49, 49),
                (80, 95),
                (55, 63),
            ])
            .map(|(part, (before, now))| DeepPartChange {
                part: *part,
                before: Some(before),
                now: Some(now),
            })
            .collect(),
        fresh: findings[2..3].to_vec(),
        fixed: vec![deep_finding(
            20,
            DeepPart::Technical,
            DeepSeverity::High,
            "Broken links in the menu",
            "2 links answered 404.",
            "/pricing",
        )],
        still: findings[..2].to_vec(),
        unknown: Vec::new(),
    }
}
