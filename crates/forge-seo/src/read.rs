use std::fmt::Write as _;
use std::time::Duration;

use forge_canvas::scan::decode_entities;
use forge_core::ipc_seo::DeepPageView;
use forge_core::surface::plugins::redact_secrets;
use tokio::time::Instant;
pub use url::Url;

use crate::crawl::{RATE_DEFAULT, robots_rules};
use crate::fetch::{FetchError, FetchRequest, FetchResponse, Fetcher};
use crate::origin::SiteOrigin;
use crate::page::{attributes, find_ci, is_html, path_of};
use crate::robots::Robots;

pub const HOPS_MAX: usize = 5;
const HEADER_SHOWN: usize = 200;
const LINE_COST: usize = 3;
const SKIPPED: &[&str] = &["script", "style", "noscript", "template", "svg", "textarea"];
const BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "br",
    "dd",
    "div",
    "dl",
    "dt",
    "figcaption",
    "footer",
    "form",
    "header",
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "tr",
    "ul",
];

#[derive(Debug)]
pub struct Pace {
    gap: Duration,
    next: Option<Instant>,
}

impl Default for Pace {
    fn default() -> Self {
        Pace {
            gap: Duration::from_secs(1) / RATE_DEFAULT,
            next: None,
        }
    }
}

impl Pace {
    async fn wait(&mut self) {
        if let Some(next) = self.next {
            tokio::time::sleep_until(next).await;
        }
        self.next = Some(Instant::now() + self.gap);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadError {
    #[error("it redirects to {0}, which is not on this site")]
    OffSite(String),
    #[error("robots.txt does not allow {0}")]
    Blocked(String),
    #[error("it redirects more than {HOPS_MAX} times")]
    Loop,
    #[error(transparent)]
    Fetch(#[from] FetchError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    pub url: Url,
    pub hops: Vec<(u16, String)>,
    pub reply: FetchResponse,
    pub encoding: Option<Option<String>>,
}

fn request(origin: &SiteOrigin, url: Url) -> FetchRequest {
    FetchRequest {
        url,
        origin: origin.clone(),
    }
}

pub async fn robots(fetcher: &dyn Fetcher, origin: &SiteOrigin, pace: &mut Pace) -> Robots {
    let Some(url) = origin.join("/robots.txt") else {
        return Robots::disallow_all();
    };
    pace.wait().await;
    robots_rules(&fetcher.fetch(request(origin, url)).await).1
}

pub async fn read(
    fetcher: &dyn Fetcher,
    origin: &SiteOrigin,
    robots: &Robots,
    pace: &mut Pace,
    mut url: Url,
) -> Result<Fetched, ReadError> {
    let mut hops = Vec::new();
    let mut ms = 0_u32;
    loop {
        if !origin.owns(&url) {
            return Err(ReadError::OffSite(url.to_string()));
        }
        let path = path_of(&url);
        if path != "/robots.txt" && !robots.allows(&path) {
            return Err(ReadError::Blocked(path));
        }
        pace.wait().await;
        let mut reply = fetcher.fetch(request(origin, url.clone())).await?;
        ms = ms.saturating_add(reply.ms);
        let target = (300..400)
            .contains(&reply.status)
            .then_some(reply.location.as_deref())
            .flatten()
            .and_then(|location| url.join(location.trim()).ok());
        if let Some(mut target) = target {
            if hops.len() >= HOPS_MAX {
                return Err(ReadError::Loop);
            }
            target.set_fragment(None);
            hops.push((reply.status, path));
            url = target;
            continue;
        }
        reply.ms = ms;
        let encoding = if is_html(reply.content_type.as_deref()) {
            pace.wait().await;
            fetcher.encoding(request(origin, url.clone())).await
        } else {
            None
        };
        return Ok(Fetched {
            url,
            hops,
            reply,
            encoding,
        });
    }
}

impl Fetched {
    fn header(&self, name: &str) -> Option<&str> {
        self.reply
            .headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn bytes(&self) -> u64 {
        if self.reply.body.is_empty()
            && let Some(length) = self.header("content-length").and_then(|v| v.parse().ok())
        {
            return length;
        }
        self.reply.body.len() as u64
    }

    fn headers(&self, out: &mut String) {
        if let Some(kind) = &self.reply.content_type {
            let _ = writeln!(out, "content-type: {}", short(kind));
        }
        match &self.encoding {
            Some(Some(encoding)) => {
                let _ = writeln!(out, "compression when asked: {}", short(encoding));
            }
            Some(None) => out.push_str("compression when asked: none\n"),
            None => {}
        }
        for (name, value) in &self.reply.headers {
            let _ = writeln!(out, "{name}: {}", short(value));
        }
    }

    pub fn document(&self, view: DeepPageView) -> String {
        let mut out = String::new();
        for (status, from) in &self.hops {
            let _ = writeln!(out, "redirected: {status} from {}", short(from));
        }
        let body = String::from_utf8_lossy(&self.reply.body).replace("\r\n", "\n");
        if view == DeepPageView::Head {
            self.headers(&mut out);
        }
        if !is_html(self.reply.content_type.as_deref()) {
            if body.is_empty() {
                out.push_str("no text body\n");
            } else {
                out.push_str(&body);
            }
        } else {
            match view {
                DeepPageView::Head => head(&body, &mut out),
                DeepPageView::Text => text(&body, &mut out),
                DeepPageView::Images => images(&body, &mut out),
                DeepPageView::Html => out.push_str(&body),
            }
        }
        redact_secrets(&out).to_string()
    }
}

fn short(text: &str) -> String {
    crate::page::cap(text, HEADER_SHOWN)
}

fn flat(text: &str) -> String {
    decode_entities(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

enum Token<'a> {
    Text(&'a str),
    Open {
        name: String,
        attrs: Vec<(String, &'a str)>,
        inner: &'a str,
    },
    Close(String),
}

fn name_of(text: &str) -> String {
    text.chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | ':'))
        .collect::<String>()
        .to_ascii_lowercase()
}

fn tokens(html: &str, mut seen: impl FnMut(Token<'_>)) {
    let mut at = 0;
    while at < html.len() {
        let rest = &html[at..];
        let Some(offset) = rest.find('<') else {
            seen(Token::Text(rest));
            return;
        };
        if offset > 0 {
            seen(Token::Text(&rest[..offset]));
        }
        let start = at + offset;
        let rest = &html[start..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            at = comment
                .find("-->")
                .map_or(html.len(), |end| start + 4 + end + 3);
            continue;
        }
        let end_of_tag = || rest.find('>').map_or(html.len(), |end| start + end + 1);
        if rest.starts_with("<!") || rest.starts_with("<?") {
            at = end_of_tag();
            continue;
        }
        if let Some(closing) = rest.strip_prefix("</") {
            seen(Token::Close(name_of(closing)));
            at = end_of_tag();
            continue;
        }
        let name = name_of(&rest[1..]);
        if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
            seen(Token::Text("<"));
            at = start + 1;
            continue;
        }
        let (attrs, open_end) = attributes(html, start + 1 + name.len());
        at = open_end;
        let mut inner = "";
        if SKIPPED.contains(&name.as_str()) || name == "title" {
            let body = &html[open_end..];
            let closing = format!("</{name}");
            let inner_end = find_ci(body, &closing).map_or(html.len(), |end| open_end + end);
            inner = &html[open_end..inner_end];
            at = html[inner_end..]
                .find('>')
                .map_or(html.len(), |end| inner_end + end + 1);
        }
        seen(Token::Open { name, attrs, inner });
    }
}

fn attr(attrs: &[(String, &str)], name: &str) -> Option<String> {
    attrs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| decode_entities(value))
}

fn head(html: &str, out: &mut String) {
    let mut titled = false;
    let mut jsonld = 0;
    tokens(html, |token| {
        let Token::Open { name, attrs, inner } = token else {
            return;
        };
        let get = |key: &str| attr(&attrs, key);
        match name.as_str() {
            "html" => {
                let _ = writeln!(out, "html lang: {}", get("lang").unwrap_or_default());
            }
            "title" if !titled => {
                titled = true;
                let _ = writeln!(out, "title: {}", flat(inner));
            }
            "meta" => {
                let key = get("name").or_else(|| get("property"));
                if let (Some(key), Some(content)) = (key, get("content")) {
                    let _ = writeln!(out, "meta {key}: {}", short(&content));
                }
            }
            "link" => {
                let rel = get("rel").unwrap_or_default().to_ascii_lowercase();
                let href = get("href").unwrap_or_default();
                if rel == "canonical" {
                    let _ = writeln!(out, "canonical: {href}");
                } else if rel == "alternate"
                    && let Some(lang) = get("hreflang")
                {
                    let _ = writeln!(out, "hreflang {lang}: {href}");
                }
            }
            "script"
                if get("type")
                    .is_some_and(|k| k.trim().eq_ignore_ascii_case("application/ld+json")) =>
            {
                jsonld += 1;
                let _ = writeln!(out, "json-ld {jsonld}:\n{}", inner.trim());
            }
            _ => {}
        }
    });
    if !titled {
        out.push_str("title: none\n");
    }
    if jsonld == 0 {
        out.push_str("json-ld: none\n");
    }
}

fn heading(name: &str) -> bool {
    matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

fn flush(line: &mut String, level: &mut Option<String>, out: &mut String) {
    let text = flat(line);
    line.clear();
    match level.take() {
        Some(level) if text.is_empty() => {
            let _ = writeln!(out, "{level}: (empty)");
        }
        Some(level) => {
            let _ = writeln!(out, "{level}: {text}");
        }
        None if text.is_empty() => {}
        None => {
            out.push_str(&text);
            out.push('\n');
        }
    }
}

fn text(html: &str, out: &mut String) {
    let mut line = String::new();
    let mut level: Option<String> = None;
    tokens(html, |token| match token {
        Token::Text(text) => line.push_str(text),
        Token::Open { name, .. } => {
            if heading(&name) {
                flush(&mut line, &mut level, out);
                level = Some(name);
            } else if level.is_none() && BLOCKS.contains(&name.as_str()) {
                flush(&mut line, &mut level, out);
            } else {
                line.push(' ');
            }
        }
        Token::Close(name) => {
            if heading(&name) || level.is_none() && BLOCKS.contains(&name.as_str()) {
                flush(&mut line, &mut level, out);
            }
        }
    });
    flush(&mut line, &mut level, out);
}

fn images(html: &str, out: &mut String) {
    let mut lines = Vec::new();
    let mut without = 0;
    tokens(html, |token| {
        let Token::Open { name, attrs, .. } = token else {
            return;
        };
        if name != "img" {
            return;
        }
        let get = |key: &str| attr(&attrs, key);
        let alt = match get("alt") {
            Some(alt) => format!("alt=\"{}\"", short(&flat(&alt))),
            None => {
                without += 1;
                "no alt".to_owned()
            }
        };
        let size = match (get("width"), get("height")) {
            (None, None) => "no size".to_owned(),
            (w, h) => format!(
                "{}x{}",
                w.unwrap_or_else(|| "?".to_owned()),
                h.unwrap_or_else(|| "?".to_owned())
            ),
        };
        let mut line = format!(
            "{} · {alt} · {size}",
            short(&get("src").unwrap_or_default())
        );
        if let Some(loading) = get("loading") {
            let _ = write!(line, " · loading={loading}");
        }
        if let Some(srcset) = get("srcset") {
            let _ = write!(line, " · srcset={}", short(&srcset));
        }
        lines.push(line);
    });
    let _ = writeln!(out, "{} pictures, {without} without alt", lines.len());
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
}

pub fn slice(doc: &str, cursor: usize, budget: usize) -> (&str, Option<usize>) {
    let mut start = cursor.min(doc.len());
    while !doc.is_char_boundary(start) {
        start -= 1;
    }
    let rest = &doc[start..];
    let mut used = 0;
    let mut last_line = 0;
    for (at, c) in rest.char_indices() {
        used += c.len_utf8() + if c == '\n' { LINE_COST } else { 0 };
        if used > budget {
            let end = if last_line > at / 2 { last_line } else { at };
            return (&rest[..end], Some(start + end));
        }
        if c == '\n' {
            last_line = at + 1;
        }
    }
    (rest, None)
}
