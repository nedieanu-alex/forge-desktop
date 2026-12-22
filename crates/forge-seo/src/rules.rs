use std::collections::HashMap;

use forge_core::ipc_seo::{RobotsState, Severity, SitemapState};
use url::Url;

use crate::crawl::CrawlResult;
use crate::page::{PageFacts, cap, path_of};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Rule {
    TitleMissing,
    TitleDuplicate,
    TitleLength,
    DescriptionMissing,
    DescriptionDuplicate,
    DescriptionLength,
    H1Missing,
    H1Multiple,
    JsonLdInvalid,
    LangMissing,
    ImgAltMissing,
    PageStatus,
    LinkBroken,
    RedirectInternal,
    RedirectOffsite,
    RobotsMissing,
    SitemapMissing,
    SitemapUrlBroken,
    CanonicalOffsite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CheckGroup {
    TitlesMeta,
    HeadingsData,
    LinksRedirects,
    SitemapRobots,
    Speed,
    Indexing,
}

impl CheckGroup {
    pub const ALL: [CheckGroup; 6] = [
        CheckGroup::TitlesMeta,
        CheckGroup::HeadingsData,
        CheckGroup::LinksRedirects,
        CheckGroup::SitemapRobots,
        CheckGroup::Speed,
        CheckGroup::Indexing,
    ];

    pub fn id(self) -> &'static str {
        match self {
            CheckGroup::TitlesMeta => "titles_meta",
            CheckGroup::HeadingsData => "headings_data",
            CheckGroup::LinksRedirects => "links_redirects",
            CheckGroup::SitemapRobots => "sitemap_robots",
            CheckGroup::Speed => "speed",
            CheckGroup::Indexing => "indexing",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            CheckGroup::TitlesMeta => "Titles & meta",
            CheckGroup::HeadingsData => "Headings & data",
            CheckGroup::LinksRedirects => "Links & redirects",
            CheckGroup::SitemapRobots => "Sitemap & robots",
            CheckGroup::Speed => "Speed",
            CheckGroup::Indexing => "Indexing coverage",
        }
    }

    pub fn needs_source(self) -> bool {
        matches!(self, CheckGroup::Speed | CheckGroup::Indexing)
    }

    pub fn parse(id: &str) -> Option<CheckGroup> {
        CheckGroup::ALL.into_iter().find(|group| group.id() == id)
    }
}

impl Rule {
    pub const ALL: [Rule; 19] = [
        Rule::TitleMissing,
        Rule::TitleDuplicate,
        Rule::TitleLength,
        Rule::DescriptionMissing,
        Rule::DescriptionDuplicate,
        Rule::DescriptionLength,
        Rule::H1Missing,
        Rule::H1Multiple,
        Rule::JsonLdInvalid,
        Rule::LangMissing,
        Rule::ImgAltMissing,
        Rule::PageStatus,
        Rule::LinkBroken,
        Rule::RedirectInternal,
        Rule::RedirectOffsite,
        Rule::RobotsMissing,
        Rule::SitemapMissing,
        Rule::SitemapUrlBroken,
        Rule::CanonicalOffsite,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Rule::TitleMissing => "title.missing",
            Rule::TitleDuplicate => "title.duplicate",
            Rule::TitleLength => "title.length",
            Rule::DescriptionMissing => "description.missing",
            Rule::DescriptionDuplicate => "description.duplicate",
            Rule::DescriptionLength => "description.length",
            Rule::H1Missing => "h1.missing",
            Rule::H1Multiple => "h1.multiple",
            Rule::JsonLdInvalid => "jsonld.invalid",
            Rule::LangMissing => "lang.missing",
            Rule::ImgAltMissing => "img.alt_missing",
            Rule::PageStatus => "page.status",
            Rule::LinkBroken => "link.broken",
            Rule::RedirectInternal => "redirect.internal",
            Rule::RedirectOffsite => "redirect.offsite",
            Rule::RobotsMissing => "robots.missing",
            Rule::SitemapMissing => "sitemap.missing",
            Rule::SitemapUrlBroken => "sitemap.url_broken",
            Rule::CanonicalOffsite => "canonical.offsite",
        }
    }

    pub fn severity(self) -> Severity {
        match self {
            Rule::TitleMissing | Rule::PageStatus | Rule::LinkBroken | Rule::SitemapUrlBroken => {
                Severity::Error
            }
            Rule::TitleDuplicate
            | Rule::DescriptionMissing
            | Rule::DescriptionDuplicate
            | Rule::H1Missing
            | Rule::JsonLdInvalid
            | Rule::ImgAltMissing
            | Rule::RedirectOffsite
            | Rule::SitemapMissing
            | Rule::CanonicalOffsite => Severity::Warning,
            Rule::TitleLength
            | Rule::DescriptionLength
            | Rule::H1Multiple
            | Rule::LangMissing
            | Rule::RedirectInternal
            | Rule::RobotsMissing => Severity::Notice,
        }
    }

    pub fn group(self) -> CheckGroup {
        match self {
            Rule::TitleMissing
            | Rule::TitleDuplicate
            | Rule::TitleLength
            | Rule::DescriptionMissing
            | Rule::DescriptionDuplicate
            | Rule::DescriptionLength => CheckGroup::TitlesMeta,
            Rule::H1Missing
            | Rule::H1Multiple
            | Rule::JsonLdInvalid
            | Rule::LangMissing
            | Rule::ImgAltMissing => CheckGroup::HeadingsData,
            Rule::PageStatus
            | Rule::LinkBroken
            | Rule::RedirectInternal
            | Rule::RedirectOffsite
            | Rule::CanonicalOffsite => CheckGroup::LinksRedirects,
            Rule::RobotsMissing | Rule::SitemapMissing | Rule::SitemapUrlBroken => {
                CheckGroup::SitemapRobots
            }
        }
    }

    pub fn parse(id: &str) -> Option<Rule> {
        Rule::ALL.into_iter().find(|rule| rule.id() == id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub rule: Rule,
    pub url: String,
    pub detail: String,
}

pub const DETAIL_MAX: usize = 200;
pub const TITLE_CHARS: std::ops::RangeInclusive<usize> = 10..=60;
pub const DESCRIPTION_CHARS: std::ops::RangeInclusive<usize> = 50..=160;

fn found(rule: Rule, url: &str, detail: String) -> Found {
    Found {
        rule,
        url: url.to_owned(),
        detail: cap(&detail, DETAIL_MAX),
    }
}

fn duplicates<'a>(
    pages: &[&'a PageFacts],
    text: impl Fn(&PageFacts) -> Option<&str>,
) -> HashMap<&'a str, &'a str> {
    let mut groups: HashMap<String, Vec<&'a str>> = HashMap::new();
    for page in pages {
        if let Some(value) = text(page) {
            groups
                .entry(value.to_lowercase())
                .or_default()
                .push(page.url.as_str());
        }
    }
    let mut out = HashMap::new();
    for urls in groups.values().filter(|urls| urls.len() > 1) {
        for (at, url) in urls.iter().enumerate() {
            let other = if at == 0 { urls[1] } else { urls[0] };
            out.insert(*url, other);
        }
    }
    out
}

fn status_text(page: &PageFacts) -> String {
    match &page.error {
        Some(error) => format!("no answer: {error}"),
        None => page.status.to_string(),
    }
}

fn canonical_elsewhere(origin: &crate::SiteOrigin, page: &PageFacts) -> bool {
    page.canonical
        .as_deref()
        .and_then(|canonical| Url::parse(canonical).ok())
        .is_some_and(|target| origin.owns(&target) && path_of(&target) != page.url)
}

pub fn audit(crawl: &CrawlResult) -> Vec<Found> {
    let mut out = Vec::new();
    let origin = &crawl.origin;
    let html: Vec<&PageFacts> = crawl.pages.iter().filter(|page| page.html).collect();
    let canonical_pages: Vec<&PageFacts> = html
        .iter()
        .copied()
        .filter(|page| !page.noindex && !canonical_elsewhere(origin, page))
        .collect();
    let titles = duplicates(&canonical_pages, |page| page.title.as_deref());
    let descriptions = duplicates(&canonical_pages, |page| page.description.as_deref());
    let linked_from: HashMap<&str, &str> = crawl
        .linked_from
        .iter()
        .map(|(link, from)| (link.as_str(), from.as_str()))
        .collect();
    let listed: HashMap<&str, u16> = crawl
        .sitemap_urls
        .iter()
        .map(|(url, status)| (url.as_str(), *status))
        .collect();
    for page in &html {
        let url = page.url.as_str();
        match page.title.as_deref() {
            None => out.push(found(Rule::TitleMissing, url, "no <title>".to_owned())),
            Some(title) => {
                let chars = title.chars().count();
                if !TITLE_CHARS.contains(&chars) {
                    out.push(found(
                        Rule::TitleLength,
                        url,
                        format!("title is {chars} characters; aim for 10 to 60"),
                    ));
                }
            }
        }
        if let Some(other) = titles.get(url) {
            out.push(found(
                Rule::TitleDuplicate,
                url,
                format!("same title as {other}"),
            ));
        }
        match page.description.as_deref() {
            None => out.push(found(
                Rule::DescriptionMissing,
                url,
                "no <meta name=\"description\">".to_owned(),
            )),
            Some(text) => {
                let chars = text.chars().count();
                if !DESCRIPTION_CHARS.contains(&chars) {
                    out.push(found(
                        Rule::DescriptionLength,
                        url,
                        format!("description is {chars} characters; aim for 50 to 160"),
                    ));
                }
            }
        }
        if let Some(other) = descriptions.get(url) {
            out.push(found(
                Rule::DescriptionDuplicate,
                url,
                format!("same description as {other}"),
            ));
        }
        match page.h1 {
            0 => out.push(found(Rule::H1Missing, url, "no <h1>".to_owned())),
            1 => {}
            many => out.push(found(
                Rule::H1Multiple,
                url,
                format!("{many} <h1> elements"),
            )),
        }
        if page.jsonld_bad > 0 {
            out.push(found(
                Rule::JsonLdInvalid,
                url,
                format!("{} JSON-LD block(s) are not valid JSON", page.jsonld_bad),
            ));
        }
        if !page.lang {
            out.push(found(
                Rule::LangMissing,
                url,
                "<html> has no lang".to_owned(),
            ));
        }
        if page.img_no_alt > 0 {
            out.push(found(
                Rule::ImgAltMissing,
                url,
                format!("{} image(s) without alt", page.img_no_alt),
            ));
        }
        if let Some(canonical) = page.canonical.as_deref() {
            let owned = Url::parse(canonical).is_ok_and(|target| origin.owns(&target));
            if !owned {
                let host = Url::parse(canonical)
                    .ok()
                    .and_then(|target| target.host_str().map(str::to_owned))
                    .unwrap_or_else(|| "an unreadable address".to_owned());
                out.push(found(
                    Rule::CanonicalOffsite,
                    url,
                    format!("canonical points to {host}"),
                ));
            }
        }
    }
    for page in &crawl.pages {
        let url = page.url.as_str();
        let status = page.status;
        if (300..400).contains(&status) {
            let target = page
                .location
                .as_deref()
                .and_then(|loc| Url::parse(loc).ok());
            match target {
                Some(target) if origin.owns(&target) => out.push(found(
                    Rule::RedirectInternal,
                    url,
                    format!("{status} → {}", path_of(&target)),
                )),
                Some(target) => out.push(found(
                    Rule::RedirectOffsite,
                    url,
                    format!(
                        "{status} → {}://{} (not followed)",
                        target.scheme(),
                        target.host_str().unwrap_or_default()
                    ),
                )),
                None => out.push(found(
                    Rule::PageStatus,
                    url,
                    format!("{status} without a usable Location"),
                )),
            }
            continue;
        }
        let linked = linked_from.get(url);
        let broken_link = (400..500).contains(&status) && linked.is_some();
        if broken_link && let Some(from) = linked {
            out.push(found(
                Rule::LinkBroken,
                url,
                format!("{status} (linked from {from})"),
            ));
        }
        let failed = status == 0 || status >= 500;
        let lone_4xx = (400..500).contains(&status) && !broken_link && !listed.contains_key(url);
        if failed || lone_4xx || (status < 200 && status != 0) {
            out.push(found(Rule::PageStatus, url, status_text(page)));
        }
    }
    for (url, status) in &crawl.sitemap_urls {
        if !(200..300).contains(status) {
            let text = crawl
                .pages
                .iter()
                .find(|page| page.url == *url)
                .map_or_else(|| status.to_string(), status_text);
            out.push(found(
                Rule::SitemapUrlBroken,
                url,
                format!("listed in the sitemap, answered {text}"),
            ));
        }
    }
    match crawl.robots {
        RobotsState::Found => {}
        RobotsState::Missing => out.push(found(
            Rule::RobotsMissing,
            "/robots.txt",
            "no robots.txt".to_owned(),
        )),
        RobotsState::Error(0) => out.push(found(
            Rule::RobotsMissing,
            "/robots.txt",
            "robots.txt could not be read, so nothing else was crawled".to_owned(),
        )),
        RobotsState::Error(status) if status >= 500 => out.push(found(
            Rule::RobotsMissing,
            "/robots.txt",
            format!("robots.txt answered {status}, so nothing else was crawled"),
        )),
        RobotsState::Error(status) => out.push(found(
            Rule::RobotsMissing,
            "/robots.txt",
            format!("robots.txt answered {status} (not followed)"),
        )),
    }
    match crawl.sitemap {
        SitemapState::Found { .. } => {}
        SitemapState::Missing => out.push(found(
            Rule::SitemapMissing,
            "/sitemap.xml",
            "no sitemap in robots.txt or at /sitemap.xml".to_owned(),
        )),
        SitemapState::Error(status) => out.push(found(
            Rule::SitemapMissing,
            "/sitemap.xml",
            format!("the sitemap could not be read ({status})"),
        )),
    }
    out.sort_by(|a, b| {
        (a.rule.severity(), a.rule, &a.url).cmp(&(b.rule.severity(), b.rule, &b.url))
    });
    out.dedup_by(|a, b| a.rule == b.rule && a.url == b.url);
    out
}
