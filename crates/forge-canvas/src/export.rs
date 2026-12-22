use crate::doc::board_document;
use crate::{BOARD_MAX_BYTES, CanvasError};

const BASE_TAG: &str = "<base href=\".\">";
const SHELL_END: &str = "</body></html>";
const DROP_WITH_CONTENT: [&str; 8] = [
    "script",
    "iframe",
    "object",
    "xmp",
    "noscript",
    "noembed",
    "noframes",
    "plaintext",
];
const FOREIGN: [&str; 2] = ["svg", "math"];
const DROP_ALONE: [&str; 2] = ["embed", "base"];
const LOADING_ATTRS: [&str; 7] = [
    "src",
    "srcset",
    "poster",
    "data",
    "background",
    "action",
    "formaction",
];
const EXTERNAL_PREFIXES: [&str; 6] = ["http:", "https:", "//", "ftp:", "ws:", "wss:"];

struct Attr<'a> {
    name: String,
    value: Option<&'a str>,
}

fn too_large(what: &str) -> CanvasError {
    CanvasError::TooLarge {
        what: what.to_owned(),
        max: BOARD_MAX_BYTES,
    }
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let decoded = tail.find(';').filter(|end| *end <= 10).and_then(|end| {
            let name = tail[1..end].to_ascii_lowercase();
            let ch = match name.as_str() {
                "colon" => Some(':'),
                "tab" => Some('\t'),
                "newline" => Some('\n'),
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => match name.strip_prefix('#') {
                    Some(hex) if hex.starts_with('x') => u32::from_str_radix(&hex[1..], 16)
                        .ok()
                        .and_then(char::from_u32),
                    Some(digits) => digits.parse::<u32>().ok().and_then(char::from_u32),
                    None => None,
                },
            };
            ch.map(|ch| (ch, end + 1))
        });
        match decoded {
            Some((ch, used)) => {
                out.push(ch);
                rest = &tail[used..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn normalise_url(value: &str) -> String {
    decode_entities(value)
        .chars()
        .filter(|ch| !ch.is_whitespace() && !ch.is_control())
        .map(|ch| {
            if ch == '\\' {
                '/'
            } else {
                ch.to_ascii_lowercase()
            }
        })
        .collect()
}

fn is_external(normalised: &str) -> bool {
    EXTERNAL_PREFIXES
        .iter()
        .any(|prefix| normalised.starts_with(prefix))
}

fn is_script_url(normalised: &str) -> bool {
    normalised.starts_with("javascript:") || normalised.starts_with("vbscript:")
}

fn clean_css(css: &str) -> (String, u32) {
    let lower = css.to_ascii_lowercase();
    let mut out = String::with_capacity(css.len());
    let mut removed = 0;
    let mut at = 0;
    while at < css.len() {
        let rest = &lower[at..];
        if rest.starts_with("@import") {
            at += rest.find(';').map_or(rest.len(), |end| end + 1);
            removed += 1;
            continue;
        }
        if rest.starts_with("url(")
            && let Some(close) = rest.find(')')
        {
            let arg = css[at + 4..at + close]
                .trim()
                .trim_matches(['"', '\''])
                .trim();
            let normalised = normalise_url(arg);
            if is_external(&normalised) || is_script_url(&normalised) {
                out.push_str("url()");
                at += close + 1;
                removed += 1;
                continue;
            }
        }
        let Some(ch) = css[at..].chars().next() else {
            break;
        };
        out.push(ch);
        at += ch.len_utf8();
    }
    (out, removed)
}

fn tag_end(tag: &str) -> usize {
    let mut quote: Option<char> = None;
    let mut after_eq = false;
    for (at, ch) in tag.char_indices() {
        match quote {
            Some(open) if ch == open => quote = None,
            Some(_) => {}
            None if after_eq && (ch == '"' || ch == '\'') => quote = Some(ch),
            None if ch == '>' => return at + 1,
            None => {}
        }
        after_eq = quote.is_none() && (ch == '=' || (after_eq && ch.is_whitespace()));
    }
    tag.len()
}

fn is_attr_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.'))
}

fn name_end(text: &str) -> usize {
    text.find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == ':' || ch == '-'))
        .unwrap_or(text.len())
}

fn parse_attrs(text: &str) -> Vec<Attr<'_>> {
    let mut attrs = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let skipped = rest
            .find(|ch: char| !(ch.is_whitespace() || ch == '/'))
            .unwrap_or(rest.len());
        at += skipped;
        let rest = &text[at..];
        if rest.is_empty() {
            break;
        }
        let name_len = rest
            .find(|ch: char| ch.is_whitespace() || ch == '=' || ch == '/' || ch == '>')
            .unwrap_or(rest.len())
            .max(1);
        let name = &rest[..name_len];
        let after_name = &rest[name_len..];
        let trimmed = after_name.trim_start();
        let mut used = name_len;
        let mut value = None;
        if let Some(eq) = trimmed.strip_prefix('=') {
            let eq = eq.trim_start();
            let consumed_before = rest.len() - eq.len();
            let (text_value, len) = match eq.chars().next() {
                Some(open @ ('"' | '\'')) => {
                    let body = &eq[1..];
                    let close = body.find(open).unwrap_or(body.len());
                    (&body[..close], (close + 2).min(eq.len()))
                }
                _ => {
                    let end = eq
                        .find(|ch: char| ch.is_whitespace() || ch == '>')
                        .unwrap_or(eq.len());
                    (&eq[..end], end)
                }
            };
            value = Some(text_value);
            used = consumed_before + len;
        }
        attrs.push(Attr {
            name: name.to_ascii_lowercase(),
            value,
        });
        at += used;
    }
    attrs
}

fn starts_entity(rest: &str) -> bool {
    rest.char_indices()
        .skip(1)
        .find(|(_, ch)| !(ch.is_ascii_alphanumeric() || *ch == '#'))
        .is_some_and(|(at, ch)| ch == ';' && at > 1)
}

fn attr_escape(text: &str, keep_entities: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for (at, ch) in text.char_indices() {
        match ch {
            '&' if keep_entities && starts_entity(&text[at..]) => out.push('&'),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

fn keep_attr(tag: &str, attr: &Attr<'_>, stripped: &mut u32) -> Option<String> {
    let name = attr.name.as_str();
    if name.starts_with("on") || name == "http-equiv" || !is_attr_name(name) {
        *stripped += 1;
        return None;
    }
    let Some(value) = attr.value else {
        return Some(name.to_owned());
    };
    if name == "style" {
        let (cleaned, removed) = clean_css(&decode_entities(value));
        if removed == 0 {
            return Some(format!("style=\"{}\"", attr_escape(value, true)));
        }
        *stripped += removed;
        return Some(format!("style=\"{}\"", attr_escape(&cleaned, false)));
    }
    let normalised = normalise_url(value);
    let is_href = name == "href" || name == "xlink:href";
    let loads = LOADING_ATTRS.contains(&name) || (is_href && !matches!(tag, "a" | "area"));
    let bad = if name == "srcset" {
        normalised.contains("http:")
            || normalised.contains("https:")
            || normalised.contains("//")
            || normalised.contains("javascript:")
    } else if loads {
        is_external(&normalised) || is_script_url(&normalised)
    } else if is_href {
        is_script_url(&normalised)
    } else {
        false
    };
    if bad {
        *stripped += 1;
        return None;
    }
    Some(format!("{name}=\"{}\"", attr_escape(value, true)))
}

fn rewrite_tag(tag: &str, name: &str, stripped: &mut u32) -> Option<String> {
    let inner = tag.strip_suffix('>').unwrap_or(tag);
    let self_closing = inner.trim_end().ends_with('/');
    let attr_text = inner.get(1 + name.len()..).unwrap_or_default();
    let attrs = parse_attrs(attr_text);
    if name == "meta" && attrs.iter().any(|attr| attr.name == "http-equiv") {
        *stripped += 1;
        return None;
    }
    let mut out = format!("<{name}");
    for attr in &attrs {
        if let Some(kept) = keep_attr(name, attr, stripped) {
            out.push(' ');
            out.push_str(&kept);
        }
    }
    if self_closing {
        out.push_str(" /");
    }
    out.push('>');
    Some(out)
}

fn find_closer(lower: &str, from: usize, name: &str) -> Option<usize> {
    lower[from..].find(&format!("</{name}")).map(|at| from + at)
}

fn strip_markup(html: &str) -> (String, u32) {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut stripped = 0;
    let mut at = 0;
    let mut foreign = 0usize;
    while at < html.len() {
        let Some(found) = html[at..].find('<') else {
            out.push_str(&html[at..]);
            break;
        };
        let lt = at + found;
        out.push_str(&html[at..lt]);
        let rest = &html[lt..];
        if rest.starts_with("<!--") {
            at = lt + rest.find("-->").map_or(rest.len(), |end| end + 3);
            continue;
        }
        let closing = rest[1..].starts_with('/');
        let name_start = if closing { 2 } else { 1 };
        let name = rest[name_start..]
            .get(..name_end(&rest[name_start..]))
            .unwrap_or_default()
            .to_ascii_lowercase();
        if name.is_empty() {
            out.push('<');
            at = lt + 1;
            continue;
        }
        let end = tag_end(rest);
        at = lt + end;
        if closing {
            if FOREIGN.contains(&name.as_str()) {
                foreign = foreign.saturating_sub(1);
            }
            if !DROP_WITH_CONTENT.contains(&name.as_str()) && !DROP_ALONE.contains(&name.as_str()) {
                out.push_str(&format!("</{name}>"));
            }
            continue;
        }
        if DROP_WITH_CONTENT.contains(&name.as_str()) {
            stripped += 1;
            at = match find_closer(&lower, at, &name) {
                Some(closer) => closer + tag_end(&html[closer..]),
                None => html.len(),
            };
            continue;
        }
        if DROP_ALONE.contains(&name.as_str()) {
            stripped += 1;
            continue;
        }
        let self_closing = rest[..end].trim_end_matches('>').trim_end().ends_with('/');
        if FOREIGN.contains(&name.as_str()) && !self_closing {
            foreign += 1;
        }
        if let Some(tag) = rewrite_tag(&rest[..end], &name, &mut stripped) {
            out.push_str(&tag);
        }
        if name == "style" && foreign == 0 {
            let stop = find_closer(&lower, at, "style").unwrap_or(html.len());
            let (css, removed) = clean_css(&html[at..stop]);
            stripped += removed;
            out.push_str(&css.replace('<', "\\3c "));
            at = stop;
        }
    }
    (out, stripped)
}

pub fn standalone_html(
    fragment: &str,
    canvas_css: Option<&str>,
) -> Result<(String, u32), CanvasError> {
    if u64::try_from(fragment.len()).unwrap_or(u64::MAX) > BOARD_MAX_BYTES {
        return Err(too_large("the board"));
    }
    if canvas_css.is_some_and(|css| u64::try_from(css.len()).unwrap_or(u64::MAX) > BOARD_MAX_BYTES)
    {
        return Err(too_large("canvas.css"));
    }
    let (body, mut stripped) = strip_markup(fragment);
    let css = canvas_css.map(|css| {
        let (cleaned, removed) = clean_css(css);
        stripped += removed;
        cleaned
    });
    let shell = board_document("", css.as_deref(), ".").replacen(BASE_TAG, "", 1);
    let cut = shell.len() - SHELL_END.len();
    if !shell.ends_with(SHELL_END) {
        return Err(CanvasError::Invalid {
            field: "export".to_owned(),
            why: "the document shell changed; update forge-canvas export".to_owned(),
        });
    }
    Ok((
        format!("{}{}{}", &shell[..cut], body, &shell[cut..]),
        stripped,
    ))
}
