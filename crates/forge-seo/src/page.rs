use url::Url;

use crate::fetch::FetchResponse;
use crate::origin::SiteOrigin;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageFacts {
    pub url: String,
    pub status: u16,
    pub html: bool,
    pub title: Option<String>,
    pub description: Option<String>,
    pub h1: u8,
    pub lang: bool,
    pub canonical: Option<String>,
    pub noindex: bool,
    pub jsonld_bad: u8,
    pub img_no_alt: u16,
    pub links: Vec<String>,
    pub external: u16,
    pub location: Option<String>,
    pub depth: u8,
    pub ms: u32,
    pub bytes: u32,
    pub error: Option<String>,
}

pub const TEXT_MAX: usize = 200;
pub const DESCRIPTION_MAX: usize = 500;
pub const URL_MAX: usize = 2_048;
pub const LINKS_MAX: usize = 1_000;
const RAW_TEXT: &[&str] = &["script", "style", "title", "textarea"];

pub fn path_of(url: &Url) -> String {
    let path = match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_owned(),
    };
    cap(&path, URL_MAX)
}

pub fn cap(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => text[..at].to_owned(),
        None => text.to_owned(),
    }
}

pub fn is_html(content_type: Option<&str>) -> bool {
    let Some(kind) = content_type else {
        return false;
    };
    let base = kind.split(';').next().unwrap_or_default().trim();
    base.eq_ignore_ascii_case("text/html") || base.eq_ignore_ascii_case("application/xhtml+xml")
}

pub fn failed(url: &Url, error: &str, depth: u8) -> PageFacts {
    PageFacts {
        url: path_of(url),
        status: 0,
        html: false,
        title: None,
        description: None,
        h1: 0,
        lang: false,
        canonical: None,
        noindex: false,
        jsonld_bad: 0,
        img_no_alt: 0,
        links: Vec::new(),
        external: 0,
        location: None,
        depth,
        ms: 0,
        bytes: 0,
        error: Some(cap(error, TEXT_MAX)),
    }
}

pub fn facts(origin: &SiteOrigin, url: &Url, resp: &FetchResponse, depth: u8) -> PageFacts {
    let html = (200..300).contains(&resp.status) && is_html(resp.content_type.as_deref());
    let location = resp
        .location
        .as_deref()
        .and_then(|target| url.join(target.trim()).ok())
        .map(|mut target| {
            target.set_fragment(None);
            cap(target.as_str(), URL_MAX)
        });
    let mut page = PageFacts {
        url: path_of(url),
        status: resp.status,
        html,
        title: None,
        description: None,
        h1: 0,
        lang: false,
        canonical: None,
        noindex: false,
        jsonld_bad: 0,
        img_no_alt: 0,
        links: Vec::new(),
        external: 0,
        location,
        depth,
        ms: resp.ms,
        bytes: u32::try_from(resp.body.len()).unwrap_or(u32::MAX),
        error: None,
    };
    if html {
        read_html(origin, url, &String::from_utf8_lossy(&resp.body), &mut page);
    }
    page
}

struct Tag<'a> {
    name: String,
    attrs: Vec<(String, &'a str)>,
    inner: Option<&'a str>,
}

impl Tag<'_> {
    fn attr(&self, name: &str) -> Option<String> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| forge_canvas::scan::decode_entities(value))
    }
}

fn read_html(origin: &SiteOrigin, url: &Url, html: &str, page: &mut PageFacts) {
    let mut seen = std::collections::HashSet::new();
    for tag in tags(html) {
        match tag.name.as_str() {
            "html" => {
                page.lang |= tag.attr("lang").is_some_and(|lang| !lang.trim().is_empty());
            }
            "title" if page.title.is_none() => {
                let text = clean(tag.inner.unwrap_or_default());
                page.title = (!text.is_empty()).then(|| cap(&text, TEXT_MAX));
            }
            "meta" => {
                let name = tag.attr("name").unwrap_or_default().to_ascii_lowercase();
                let content = tag.attr("content").unwrap_or_default();
                if name == "description" && page.description.is_none() {
                    let text = clean(&content);
                    page.description = (!text.is_empty()).then(|| cap(&text, DESCRIPTION_MAX));
                } else if name == "robots" && content.to_ascii_lowercase().contains("noindex") {
                    page.noindex = true;
                }
            }
            "link" if page.canonical.is_none() => {
                let rel = tag.attr("rel").unwrap_or_default().to_ascii_lowercase();
                if rel.split_ascii_whitespace().any(|part| part == "canonical") {
                    page.canonical = tag
                        .attr("href")
                        .and_then(|href| url.join(href.trim()).ok())
                        .map(|target| cap(target.as_str(), URL_MAX));
                }
            }
            "h1" => page.h1 = page.h1.saturating_add(1),
            "img" if tag.attr("alt").is_none() => {
                page.img_no_alt = page.img_no_alt.saturating_add(1);
            }
            "script" => {
                let kind = tag.attr("type").unwrap_or_default();
                if kind.trim().eq_ignore_ascii_case("application/ld+json")
                    && serde_json::from_str::<serde_json::Value>(tag.inner.unwrap_or_default())
                        .is_err()
                {
                    page.jsonld_bad = page.jsonld_bad.saturating_add(1);
                }
            }
            "a" => {
                if let Some(href) = tag.attr("href") {
                    link(origin, url, href.trim(), page, &mut seen);
                }
            }
            _ => {}
        }
    }
}

fn link(
    origin: &SiteOrigin,
    url: &Url,
    href: &str,
    page: &mut PageFacts,
    seen: &mut std::collections::HashSet<String>,
) {
    if href.is_empty() || href.starts_with('#') {
        return;
    }
    let Ok(mut target) = url.join(href) else {
        return;
    };
    if !matches!(target.scheme(), "http" | "https") {
        return;
    }
    target.set_fragment(None);
    if !origin.owns(&target) {
        page.external = page.external.saturating_add(1);
        return;
    }
    let path = path_of(&target);
    if page.links.len() < LINKS_MAX && seen.insert(path.clone()) {
        page.links.push(path);
    }
}

fn clean(text: &str) -> String {
    forge_canvas::scan::decode_entities(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    let needle = needle.as_bytes();
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}

fn tags(html: &str) -> Vec<Tag<'_>> {
    let bytes = html.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(offset) = html.get(at..).and_then(|rest| rest.find('<')) {
        let start = at + offset;
        let rest = &html[start..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            at = comment
                .find("-->")
                .map_or(html.len(), |end| start + 4 + end + 3);
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") || rest.starts_with("</") {
            at = rest.find('>').map_or(html.len(), |end| start + end + 1);
            continue;
        }
        let name_start = start + 1;
        let mut name_end = name_start;
        while name_end < bytes.len()
            && (bytes[name_end].is_ascii_alphanumeric() || matches!(bytes[name_end], b'-' | b':'))
        {
            name_end += 1;
        }
        if name_end == name_start || !bytes[name_start].is_ascii_alphabetic() {
            at = name_start;
            continue;
        }
        let name = html[name_start..name_end].to_ascii_lowercase();
        let (attrs, open_end) = attributes(html, name_end);
        let mut tag = Tag {
            name,
            attrs,
            inner: None,
        };
        at = open_end;
        if RAW_TEXT.contains(&tag.name.as_str()) {
            let closing = format!("</{}", tag.name);
            let body = &html[open_end..];
            let inner_end = find_ci(body, &closing).map_or(html.len(), |end| open_end + end);
            tag.inner = Some(&html[open_end..inner_end]);
            at = html[inner_end..]
                .find('>')
                .map_or(html.len(), |end| inner_end + end + 1);
        }
        out.push(tag);
    }
    out
}

pub(crate) fn attributes(html: &str, from: usize) -> (Vec<(String, &str)>, usize) {
    let bytes = html.as_bytes();
    let mut attrs = Vec::new();
    let mut at = from;
    loop {
        while at < bytes.len() && (bytes[at].is_ascii_whitespace() || bytes[at] == b'/') {
            at += 1;
        }
        match bytes.get(at) {
            None => return (attrs, html.len()),
            Some(b'>') => return (attrs, at + 1),
            Some(_) => {}
        }
        let start = at;
        while at < bytes.len()
            && !bytes[at].is_ascii_whitespace()
            && !matches!(bytes[at], b'=' | b'>')
        {
            at += 1;
        }
        let name = html[start..at].to_ascii_lowercase();
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if bytes.get(at) != Some(&b'=') {
            attrs.push((name, ""));
            continue;
        }
        at += 1;
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        let value = match bytes.get(at) {
            Some(quote @ (b'"' | b'\'')) => {
                let open = at + 1;
                let close = html[open..]
                    .find(char::from(*quote))
                    .map_or(html.len(), |end| open + end);
                at = (close + 1).min(html.len());
                &html[open..close]
            }
            _ => {
                let open = at;
                while at < bytes.len() && !bytes[at].is_ascii_whitespace() && bytes[at] != b'>' {
                    at += 1;
                }
                &html[open..at]
            }
        };
        attrs.push((name, value));
    }
}
