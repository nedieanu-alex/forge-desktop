use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use forge_core::ipc_seo::{RobotsState, SitemapState};
use tokio::time::Instant;
use url::Url;

use crate::fetch::{FetchError, FetchRequest, FetchResponse, Fetcher};
use crate::origin::SiteOrigin;
use crate::page::{PageFacts, facts, failed, path_of};
use crate::robots::Robots;
use crate::sitemap::{is_index, sitemap_urls};

pub const MAX_PAGES_DEFAULT: u32 = 500;
pub const RATE_DEFAULT: u32 = 2;
pub const DEPTH_MAX: u8 = 10;
pub const BODY_MAX_BYTES: usize = 2 * 1024 * 1024;
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
pub const AUDIT_DEADLINE: Duration = Duration::from_secs(30 * 60);
pub const ROBOTS_MAX_BYTES: usize = 512 * 1024;
pub const SITEMAP_MAX_BYTES: usize = 512 * 1024;
pub const SITEMAP_URLS_MAX: usize = 5_000;

#[derive(Debug, Clone, Default)]
pub struct CancellationFlag(Arc<AtomicBool>);

impl CancellationFlag {
    pub fn new() -> Self {
        CancellationFlag::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrawlLimits {
    pub max_pages: u32,
    pub per_second: u32,
    pub depth: u8,
    pub deadline: Duration,
}

impl Default for CrawlLimits {
    fn default() -> Self {
        CrawlLimits {
            max_pages: MAX_PAGES_DEFAULT,
            per_second: RATE_DEFAULT,
            depth: DEPTH_MAX,
            deadline: AUDIT_DEADLINE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrawlResult {
    pub origin: SiteOrigin,
    pub pages: Vec<PageFacts>,
    pub robots: RobotsState,
    pub sitemap: SitemapState,
    pub sitemap_urls: Vec<(String, u16)>,
    pub linked_from: HashMap<String, String>,
}

pub const SITEMAP_DOCS_MAX: usize = 10;
pub const MAX_PAGES_CAP: u32 = 5_000;
pub const RATE_MAX: u32 = 10;
const CANCEL_POLL: Duration = Duration::from_millis(50);

struct Crawler<'a> {
    fetcher: &'a dyn Fetcher,
    origin: &'a SiteOrigin,
    cancel: CancellationFlag,
    deadline: Instant,
    gap: Duration,
    next: Instant,
}

impl Crawler<'_> {
    async fn get(&mut self, url: Url) -> Option<Result<FetchResponse, FetchError>> {
        if self.cancel.is_cancelled() || Instant::now() >= self.deadline {
            return None;
        }
        tokio::select! {
            () = tokio::time::sleep_until(self.next.min(self.deadline)) => {}
            () = cancelled(&self.cancel) => return None,
        }
        let now = Instant::now();
        if now >= self.deadline {
            return None;
        }
        self.next = now + self.gap;
        let limit = (REQUEST_TIMEOUT + Duration::from_secs(1)).min(self.deadline - now);
        let req = FetchRequest {
            url,
            origin: self.origin.clone(),
        };
        tokio::select! {
            result = tokio::time::timeout(limit, self.fetcher.fetch(req)) => {
                Some(result.unwrap_or(Err(FetchError::Timeout)))
            }
            () = cancelled(&self.cancel) => None,
        }
    }
}

async fn cancelled(flag: &CancellationFlag) {
    while !flag.is_cancelled() {
        tokio::time::sleep(CANCEL_POLL).await;
    }
}

pub(crate) fn robots_rules(reply: &Result<FetchResponse, FetchError>) -> (RobotsState, Robots) {
    match reply {
        Ok(resp) if (200..300).contains(&resp.status) => (
            RobotsState::Found,
            Robots::parse(&text_of(&resp.body, ROBOTS_MAX_BYTES)),
        ),
        Ok(resp) if (400..500).contains(&resp.status) => (RobotsState::Missing, Robots::default()),
        Ok(resp) if (300..400).contains(&resp.status) => {
            (RobotsState::Error(resp.status), Robots::default())
        }
        Ok(resp) => (RobotsState::Error(resp.status), Robots::disallow_all()),
        Err(_) => (RobotsState::Error(0), Robots::disallow_all()),
    }
}

fn text_of(body: &[u8], max: usize) -> String {
    String::from_utf8_lossy(&body[..body.len().min(max)]).into_owned()
}

pub async fn crawl(
    f: &dyn Fetcher,
    origin: &SiteOrigin,
    limits: CrawlLimits,
    cancel: CancellationFlag,
) -> CrawlResult {
    let started = Instant::now();
    let mut crawler = Crawler {
        fetcher: f,
        origin,
        cancel,
        deadline: started + limits.deadline,
        gap: Duration::from_secs(1) / limits.per_second.clamp(1, RATE_MAX),
        next: started,
    };
    let mut result = CrawlResult {
        origin: origin.clone(),
        pages: Vec::new(),
        robots: RobotsState::Missing,
        sitemap: SitemapState::Missing,
        sitemap_urls: Vec::new(),
        linked_from: HashMap::new(),
    };
    let root = origin.root().clone();
    let Some(robots_url) = origin.join("/robots.txt") else {
        return result;
    };
    let Some(reply) = crawler.get(robots_url).await else {
        return result;
    };
    let (state, robots) = robots_rules(&reply);
    result.robots = state;
    if !robots.allows("/") {
        return result;
    }
    let Some(listed) = read_sitemaps(&mut crawler, &robots, &mut result).await else {
        return result;
    };
    let max_pages = limits.max_pages.clamp(1, MAX_PAGES_CAP) as usize;
    let queue_max = max_pages * 4 + 100;
    let depth_max = limits.depth.min(DEPTH_MAX);
    let mut queue: VecDeque<(Url, u8)> = VecDeque::new();
    let mut queued: HashSet<String> = HashSet::new();
    let mut push = |queue: &mut VecDeque<(Url, u8)>, url: Url, depth: u8, follow: bool| -> bool {
        let key = path_of(&url);
        if follow && queued.len() < queue_max && queued.insert(key.clone()) {
            queue.push_back((url, depth));
            return true;
        }
        queued.contains(&key)
    };
    push(&mut queue, root, 0, true);
    for url in &listed {
        push(&mut queue, url.clone(), depth_max.min(1), true);
    }
    while let Some((url, depth)) = queue.pop_front() {
        if result.pages.len() >= max_pages {
            break;
        }
        if !robots.allows(&path_of(&url)) {
            continue;
        }
        let mut page = match crawler.get(url.clone()).await {
            None => break,
            Some(Ok(resp)) => facts(origin, &url, &resp, depth),
            Some(Err(err)) => failed(&url, &err.to_string(), depth),
        };
        if (300..400).contains(&page.status)
            && let Some(target) = page
                .location
                .as_deref()
                .and_then(|loc| Url::parse(loc).ok())
            && origin.owns(&target)
        {
            push(&mut queue, target, depth, true);
        }
        let links = std::mem::take(&mut page.links);
        for link in links {
            if let Some(target) = origin.join(&link)
                && push(&mut queue, target, depth + 1, depth < depth_max)
            {
                result
                    .linked_from
                    .entry(link)
                    .or_insert_with(|| page.url.clone());
            }
        }
        result.pages.push(page);
    }
    let statuses: HashMap<&str, u16> = result
        .pages
        .iter()
        .map(|page| (page.url.as_str(), page.status))
        .collect();
    result.sitemap_urls = listed
        .iter()
        .filter_map(|url| {
            let path = path_of(url);
            statuses.get(path.as_str()).map(|status| (path, *status))
        })
        .collect();
    result
}

async fn read_sitemaps(
    crawler: &mut Crawler<'_>,
    robots: &Robots,
    result: &mut CrawlResult,
) -> Option<Vec<Url>> {
    let origin = crawler.origin;
    let mut docs: VecDeque<(Url, bool)> = robots
        .sitemaps()
        .iter()
        .filter_map(|loc| origin.join(loc))
        .take(SITEMAP_DOCS_MAX)
        .map(|url| (url, true))
        .collect();
    if docs.is_empty() {
        docs.extend(origin.join("/sitemap.xml").map(|url| (url, true)));
    }
    let mut fetched = 0;
    let mut found = false;
    let mut listed: Vec<Url> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    while let Some((url, top)) = docs.pop_front() {
        if fetched >= SITEMAP_DOCS_MAX {
            break;
        }
        fetched += 1;
        let state = match crawler.get(url).await? {
            Ok(resp) if (200..300).contains(&resp.status) => {
                found = true;
                let xml = text_of(&resp.body, SITEMAP_MAX_BYTES);
                let room = SITEMAP_URLS_MAX.saturating_sub(listed.len());
                if is_index(&xml) {
                    if top {
                        for loc in sitemap_urls(&xml, SITEMAP_DOCS_MAX) {
                            docs.extend(origin.join(&loc).map(|child| (child, false)));
                        }
                    }
                } else {
                    for loc in sitemap_urls(&xml, room) {
                        if let Some(page) = origin.join(&loc)
                            && seen.insert(path_of(&page))
                        {
                            listed.push(page);
                        }
                    }
                }
                continue;
            }
            Ok(resp) if resp.status == 404 || resp.status == 410 => SitemapState::Missing,
            Ok(resp) => SitemapState::Error(resp.status),
            Err(_) => SitemapState::Error(0),
        };
        if !found && result.sitemap == SitemapState::Missing {
            result.sitemap = state;
        }
    }
    if found {
        result.sitemap = SitemapState::Found {
            urls: u32::try_from(listed.len()).unwrap_or(u32::MAX),
        };
    }
    Some(listed)
}
