use std::ops::Range;

use crate::{CanvasError, ELEMENTS_MAX};

pub type ScanError = CanvasError;

pub const FID_ATTR: &str = "data-fid";
pub const DEPTH_MAX: usize = 200;

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];
const RAW_TEXT: &[&str] = &["script", "style", "textarea", "title"];
const OPTIONAL_CLOSE: &[&str] = &[
    "p", "li", "dt", "dd", "option", "optgroup", "tr", "td", "th", "thead", "tbody", "tfoot",
    "colgroup", "rt", "rp",
];
const CLOSES_P: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "details",
    "div",
    "dl",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "ul",
];
const NEAREST_MAX: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    pub tag: String,
    pub depth: u8,
    pub parent: Option<usize>,
    pub start: usize,
    pub open_end: usize,
    pub inner_end: usize,
    pub end: usize,
    pub attrs: Vec<(String, String)>,
}

impl Element {
    pub fn is_void(&self) -> bool {
        self.open_end == self.end
    }

    pub fn is_raw_text(&self) -> bool {
        RAW_TEXT.contains(&self.tag.as_str())
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn fid(&self) -> Option<&str> {
        self.attr(FID_ATTR)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttrSpan {
    pub name: String,
    pub whole: Range<usize>,
    pub value: Option<Range<usize>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Doc {
    pub elements: Vec<Element>,
}

impl Doc {
    pub fn children(&self, parent: Option<usize>) -> impl Iterator<Item = usize> + '_ {
        self.elements
            .iter()
            .enumerate()
            .filter(move |(_, el)| el.parent == parent)
            .map(|(index, _)| index)
    }

    pub fn child_count(&self, index: usize) -> usize {
        self.children(Some(index)).count()
    }

    pub fn is_inside(&self, index: usize, ancestor: usize) -> bool {
        let mut at = self.elements.get(index).and_then(|el| el.parent);
        while let Some(parent) = at {
            if parent == ancestor {
                return true;
            }
            at = self.elements.get(parent).and_then(|el| el.parent);
        }
        false
    }

    pub fn path(&self, index: usize) -> String {
        let mut parts = Vec::new();
        let mut at = Some(index);
        while let Some(current) = at {
            let parent = self.elements.get(current).and_then(|el| el.parent);
            let position = self
                .children(parent)
                .position(|sibling| sibling == current)
                .unwrap_or_default();
            parts.push((position + 1).to_string());
            at = parent;
        }
        parts.reverse();
        format!("p{}", parts.join("."))
    }

    pub fn id(&self, index: usize) -> String {
        match self.elements.get(index).and_then(Element::fid) {
            Some(fid) if !fid.is_empty() => fid.to_owned(),
            _ => self.path(index),
        }
    }

    pub fn find(&self, id: &str) -> Option<usize> {
        if let Some(index) = self.elements.iter().position(|el| el.fid() == Some(id)) {
            return Some(index);
        }
        let path = id.strip_prefix('p')?;
        let mut at: Option<usize> = None;
        for part in path.split('.') {
            let n: usize = part.parse().ok()?;
            at = Some(self.children(at).nth(n.checked_sub(1)?)?);
        }
        let found = at?;
        (self.id(found) == id).then_some(found)
    }

    pub fn ids(&self) -> Vec<String> {
        let mut counts: std::collections::HashMap<Option<usize>, usize> =
            std::collections::HashMap::new();
        let mut paths: Vec<String> = Vec::with_capacity(self.elements.len());
        for el in &self.elements {
            let count = counts.entry(el.parent).or_default();
            *count += 1;
            let path = match el.parent.and_then(|parent| paths.get(parent)) {
                Some(parent) => format!("{parent}.{count}"),
                None => format!("p{count}"),
            };
            paths.push(path);
        }
        self.elements
            .iter()
            .zip(paths)
            .map(|(el, path)| match el.fid() {
                Some(fid) if !fid.is_empty() => fid.to_owned(),
                _ => path,
            })
            .collect()
    }

    pub fn fids(&self) -> Vec<String> {
        self.elements
            .iter()
            .filter_map(|el| el.fid().map(str::to_owned))
            .collect()
    }

    pub fn nearest(&self, wanted: &str) -> Vec<String> {
        let number = |id: &str| id.strip_prefix('n').and_then(|n| n.parse::<i64>().ok());
        let mut ids = self.ids();
        match number(wanted) {
            Some(target) => {
                ids.sort_by_key(|id| number(id).map_or(i64::MAX, |n| (n - target).abs()))
            }
            None => ids.sort_by_key(|id| {
                let shared = id
                    .chars()
                    .zip(wanted.chars())
                    .take_while(|(a, b)| a == b)
                    .count();
                usize::MAX - shared
            }),
        }
        ids.truncate(NEAREST_MAX);
        ids
    }

    pub fn text(&self, html: &str, index: usize) -> String {
        self.text_of(html, index, false)
    }

    pub fn own_text(&self, html: &str, index: usize) -> String {
        self.text_of(html, index, true)
    }

    fn text_of(&self, html: &str, index: usize, own_only: bool) -> String {
        let Some(el) = self.elements.get(index) else {
            return String::new();
        };
        if el.is_raw_text() || el.is_void() {
            return String::new();
        }
        let mut skip: Vec<Range<usize>> = Vec::new();
        for child in self.elements.iter().skip(index + 1) {
            if child.start >= el.inner_end {
                break;
            }
            if own_only {
                if child.parent == Some(index) {
                    skip.push(child.start..child.end);
                }
            } else if child.is_raw_text() {
                skip.push(child.start..child.end);
            } else {
                skip.push(child.start..child.open_end);
                skip.push(child.inner_end..child.end);
            }
        }
        skip.sort_by_key(|range| range.start);
        let mut raw = String::new();
        let mut at = el.open_end;
        for range in skip {
            if range.start > at {
                raw.push_str(&html[at..range.start]);
                raw.push(' ');
            }
            at = at.max(range.end);
        }
        if el.inner_end > at {
            raw.push_str(&html[at..el.inner_end]);
        }
        collapse(&decode_entities(&strip_comments(&raw)))
    }
}

pub fn line_of(html: &str, pos: usize) -> u32 {
    let end = pos.min(html.len());
    let lines = html.as_bytes()[..end]
        .iter()
        .filter(|b| **b == b'\n')
        .count();
    u32::try_from(lines + 1).unwrap_or(u32::MAX)
}

fn bad(html: &str, pos: usize, why: impl Into<String>) -> CanvasError {
    CanvasError::BadHtml {
        line: line_of(html, pos),
        why: why.into(),
    }
}

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b':' || byte == b'_' || byte == b'.'
}

fn name_end(bytes: &[u8], from: usize) -> usize {
    let mut at = from;
    while at < bytes.len() && is_name_byte(bytes[at]) {
        at += 1;
    }
    at
}

pub(crate) struct OpenTag {
    pub attrs: Vec<AttrSpan>,
    pub end: usize,
    pub self_closing: bool,
}

pub(crate) fn parse_open_tag(html: &str, after_name: usize) -> Result<OpenTag, String> {
    let bytes = html.as_bytes();
    let mut at = after_name;
    let mut attrs = Vec::new();
    loop {
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        match bytes.get(at) {
            None => return Err("tag is not closed with >".to_owned()),
            Some(b'>') => {
                return Ok(OpenTag {
                    attrs,
                    end: at + 1,
                    self_closing: false,
                });
            }
            Some(b'/') if bytes.get(at + 1) == Some(&b'>') => {
                return Ok(OpenTag {
                    attrs,
                    end: at + 2,
                    self_closing: true,
                });
            }
            Some(b'/') => {
                at += 1;
                continue;
            }
            Some(_) => {}
        }
        let start = at;
        while at < bytes.len()
            && !bytes[at].is_ascii_whitespace()
            && !matches!(bytes[at], b'=' | b'>' | b'/')
        {
            at += 1;
        }
        let name = html[start..at].to_ascii_lowercase();
        let mut look = at;
        while look < bytes.len() && bytes[look].is_ascii_whitespace() {
            look += 1;
        }
        if bytes.get(look) != Some(&b'=') {
            attrs.push(AttrSpan {
                name,
                whole: start..at,
                value: None,
            });
            continue;
        }
        at = look + 1;
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        let value = match bytes.get(at) {
            Some(quote @ (b'"' | b'\'')) => {
                let open = at + 1;
                let Some(close) = html[open..].find(char::from(*quote)) else {
                    return Err(format!("attribute {name} has no closing quote"));
                };
                at = open + close + 1;
                open..open + close
            }
            Some(_) => {
                let open = at;
                while at < bytes.len() && !bytes[at].is_ascii_whitespace() && bytes[at] != b'>' {
                    at += 1;
                }
                open..at
            }
            None => return Err("tag is not closed with >".to_owned()),
        };
        attrs.push(AttrSpan {
            name,
            whole: start..at,
            value: Some(value),
        });
    }
}

pub fn attr_spans(html: &str, el: &Element) -> Vec<AttrSpan> {
    let after_name = el.start + 1 + el.tag.len();
    parse_open_tag(html, after_name)
        .map(|tag| tag.attrs)
        .unwrap_or_default()
}

fn closes_on_open(top: &str, opening: &str) -> bool {
    match top {
        "p" => CLOSES_P.contains(&opening),
        "li" => opening == "li",
        "dt" | "dd" => matches!(opening, "dt" | "dd"),
        "option" => matches!(opening, "option" | "optgroup"),
        "td" | "th" => matches!(opening, "td" | "th" | "tr"),
        "tr" => opening == "tr",
        _ => false,
    }
}

fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    let needle = needle.as_bytes();
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}

pub fn scan(html: &str) -> Result<Doc, ScanError> {
    let bytes = html.as_bytes();
    let mut elements: Vec<Element> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut at = 0;
    while let Some(offset) = html[at..].find('<') {
        let i = at + offset;
        let rest = &html[i..];
        if rest.starts_with("<!--") {
            let Some(close) = html[i + 4..].find("-->") else {
                return Err(bad(html, i, "unclosed comment <!--"));
            };
            at = i + 4 + close + 3;
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            let Some(close) = rest.find('>') else {
                return Err(bad(html, i, "unclosed <!"));
            };
            at = i + close + 1;
            continue;
        }
        if rest.starts_with("</") {
            let name_start = i + 2;
            let end_of_name = name_end(bytes, name_start);
            if end_of_name == name_start {
                at = name_start;
                continue;
            }
            let name = html[name_start..end_of_name].to_ascii_lowercase();
            let Some(close) = html[end_of_name..].find('>') else {
                return Err(bad(html, i, format!("unclosed </{name}")));
            };
            let close = end_of_name + close + 1;
            if !stack.iter().any(|open| elements[*open].tag == name) {
                if VOID.contains(&name.as_str()) {
                    at = close;
                    continue;
                }
                return Err(bad(html, i, format!("unexpected </{name}>")));
            }
            while let Some(top) = stack.pop() {
                let el = &mut elements[top];
                if el.tag == name {
                    el.inner_end = i;
                    el.end = close;
                    break;
                }
                if !OPTIONAL_CLOSE.contains(&el.tag.as_str()) {
                    let (start, tag) = (el.start, el.tag.clone());
                    return Err(bad(html, start, format!("unclosed <{tag}>")));
                }
                el.inner_end = i;
                el.end = i;
            }
            at = close;
            continue;
        }
        let name_start = i + 1;
        if !bytes.get(name_start).is_some_and(u8::is_ascii_alphabetic) {
            at = name_start;
            continue;
        }
        let end_of_name = name_end(bytes, name_start);
        let tag = html[name_start..end_of_name].to_ascii_lowercase();
        let open = parse_open_tag(html, end_of_name).map_err(|why| bad(html, i, why))?;
        while let Some(&top) = stack.last() {
            if !closes_on_open(&elements[top].tag, &tag) {
                break;
            }
            elements[top].inner_end = i;
            elements[top].end = i;
            stack.pop();
        }
        if elements.len() >= ELEMENTS_MAX {
            return Err(CanvasError::TooLarge {
                what: "a board with that many elements".to_owned(),
                max: ELEMENTS_MAX as u64,
            });
        }
        if stack.len() >= DEPTH_MAX {
            return Err(bad(html, i, format!("nesting deeper than {DEPTH_MAX}")));
        }
        let attrs = open
            .attrs
            .iter()
            .map(|span| {
                let value = span
                    .value
                    .clone()
                    .map(|range| decode_entities(&html[range]))
                    .unwrap_or_default();
                (span.name.clone(), value)
            })
            .collect();
        let index = elements.len();
        elements.push(Element {
            depth: u8::try_from(stack.len()).unwrap_or(u8::MAX),
            parent: stack.last().copied(),
            start: i,
            open_end: open.end,
            inner_end: open.end,
            end: open.end,
            attrs,
            tag: tag.clone(),
        });
        at = open.end;
        if open.self_closing || VOID.contains(&tag.as_str()) {
            continue;
        }
        if RAW_TEXT.contains(&tag.as_str()) {
            let closing = format!("</{tag}");
            let Some(found) = find_ci(&html[open.end..], &closing) else {
                return Err(bad(html, i, format!("unclosed <{tag}>")));
            };
            let inner_end = open.end + found;
            let Some(close) = html[inner_end..].find('>') else {
                return Err(bad(html, inner_end, format!("unclosed </{tag}")));
            };
            elements[index].inner_end = inner_end;
            elements[index].end = inner_end + close + 1;
            at = elements[index].end;
            continue;
        }
        stack.push(index);
    }
    while let Some(top) = stack.pop() {
        let el = &mut elements[top];
        if !OPTIONAL_CLOSE.contains(&el.tag.as_str()) {
            let (start, tag) = (el.start, el.tag.clone());
            return Err(bad(html, start, format!("unclosed <{tag}>")));
        }
        el.inner_end = html.len();
        el.end = html.len();
    }
    Ok(Doc { elements })
}

pub fn next_fid(doc: &Doc) -> u64 {
    doc.elements
        .iter()
        .filter_map(|el| el.fid()?.strip_prefix('n')?.parse::<u64>().ok())
        .max()
        .unwrap_or(0)
        + 1
}

pub fn normalize(html: &str) -> String {
    let Ok(doc) = scan(html) else {
        return html.to_owned();
    };
    let first = next_fid(&doc);
    let mut out = String::with_capacity(html.len() + doc.elements.len() * 16);
    let mut at = 0;
    let missing = doc.elements.iter().filter(|el| el.fid().is_none());
    for (next, el) in (first..).zip(missing) {
        let insert = el.start + 1 + el.tag.len();
        out.push_str(&html[at..insert]);
        out.push_str(&format!(" {FID_ATTR}=\"n{next}\""));
        at = insert;
    }
    out.push_str(&html[at..]);
    out
}

pub fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

pub fn escape_attr(text: &str) -> String {
    escape_text(text).replace('"', "&quot;")
}

pub fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let decoded = rest.find(';').filter(|semi| *semi <= 10).and_then(|semi| {
            let name = &rest[1..semi];
            let ch = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                "colon" => Some(':'),
                "Tab" => Some('\t'),
                "NewLine" => Some('\n'),
                _ => name
                    .strip_prefix("#x")
                    .or_else(|| name.strip_prefix("#X"))
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .or_else(|| name.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                    .and_then(char::from_u32),
            };
            ch.map(|ch| (ch, semi + 1))
        });
        match decoded {
            Some((ch, used)) => {
                out.push(ch);
                rest = &rest[used..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find("<!--") {
        out.push_str(&rest[..open]);
        match rest[open..].find("-->") {
            Some(close) => rest = &rest[open + close + 3..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
