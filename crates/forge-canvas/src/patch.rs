use std::ops::Range;

use forge_core::ipc_artifacts::{BoardEdit, Place};

use crate::scan::{Doc, Element, FID_ATTR, attr_spans, escape_attr, escape_text, normalize, scan};
use crate::{BOARD_MAX_BYTES, CanvasError};

pub type PatchError = CanvasError;

pub const BOARD_ROOT: &str = "board";
pub const WHAT_MAX_CHARS: usize = 120;

const BANNED_TAGS: &[&str] = &[
    "script",
    "iframe",
    "object",
    "embed",
    "base",
    "frame",
    "frameset",
    "applet",
    "portal",
    "xmp",
    "noscript",
    "noembed",
    "noframes",
    "plaintext",
];
pub const IDS_MAX: usize = 64;
const URL_ATTRS: &[&str] = &[
    "href",
    "src",
    "srcset",
    "action",
    "formaction",
    "poster",
    "data",
    "background",
    "xlink:href",
    "cite",
    "longdesc",
    "ping",
    "manifest",
    "codebase",
    "lowsrc",
    "dynsrc",
];
const BAD_SCHEMES: &[&str] = &[
    "javascript:",
    "vbscript:",
    "data:text/html",
    "data:application",
];
const EXTERNAL: &[&str] = &[
    "http:", "https:", "//", "\\\\", "ftp:", "ws:", "wss:", "file:",
];
const BAD_CSS: &[&str] = &[
    "expression(",
    "javascript:",
    "vbscript:",
    "@import",
    "behavior:",
    "-moz-binding",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub html: String,
    pub what: String,
    pub new_nodes: Vec<String>,
}

fn invalid(field: &str, why: impl Into<String>) -> CanvasError {
    CanvasError::Invalid {
        field: field.to_owned(),
        why: why.into(),
    }
}

fn unsafe_what(what: impl Into<String>) -> CanvasError {
    CanvasError::Unsafe { what: what.into() }
}

fn squash(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_whitespace() && !ch.is_control())
        .collect::<String>()
        .to_ascii_lowercase()
}

pub fn check_url(value: &str) -> Result<(), PatchError> {
    let squashed = squash(&crate::scan::decode_entities(value)).replace('\\', "/");
    if let Some(scheme) = BAD_SCHEMES.iter().find(|s| squashed.starts_with(**s)) {
        let name = scheme.split(['/', ':']).next().unwrap_or(scheme);
        return Err(unsafe_what(format!("a {name}: URL")));
    }
    if EXTERNAL.iter().any(|prefix| squashed.starts_with(prefix)) {
        return Err(unsafe_what(format!(
            "an external URL ({})",
            value.trim().chars().take(60).collect::<String>()
        )));
    }
    Ok(())
}

fn check_srcset(value: &str) -> Result<(), PatchError> {
    for candidate in value.split(',') {
        let url = candidate.split_whitespace().next().unwrap_or_default();
        check_url(url)?;
    }
    Ok(())
}

pub fn check_css(css: &str) -> Result<(), PatchError> {
    let squashed = squash(&crate::scan::decode_entities(css)).replace('\\', "");
    if let Some(bad) = BAD_CSS.iter().find(|bad| squashed.contains(**bad)) {
        return Err(unsafe_what(format!("`{bad}` in styles")));
    }
    let mut rest = squashed.as_str();
    while let Some(open) = rest.find("url(") {
        let inner = &rest[open + 4..];
        let close = inner.find(')').unwrap_or(inner.len());
        let url = inner[..close].trim_matches(['"', '\'']);
        check_url(url)?;
        rest = &inner[close..];
    }
    Ok(())
}

fn check_attr(tag: &str, name: &str, value: &str) -> Result<(), PatchError> {
    if name.starts_with("on") {
        return Err(unsafe_what(format!("the {name} attribute")));
    }
    if name == "srcdoc" {
        return Err(unsafe_what("the srcdoc attribute"));
    }
    if tag == "meta" && name == "http-equiv" {
        return Err(unsafe_what("<meta http-equiv>"));
    }
    if name == "style" {
        return check_css(value);
    }
    if name == "srcset" || name == "imagesrcset" {
        return check_srcset(value);
    }
    if URL_ATTRS.contains(&name) {
        return check_url(value);
    }
    Ok(())
}

fn check_element(html: &str, el: &Element) -> Result<(), PatchError> {
    if BANNED_TAGS.contains(&el.tag.as_str()) {
        return Err(unsafe_what(format!("<{}>", el.tag)));
    }
    for (name, value) in &el.attrs {
        check_attr(&el.tag, name, value)?;
    }
    if el.tag == "style" {
        let css = html.get(el.open_end..el.inner_end).unwrap_or_default();
        if css.contains('<') {
            return Err(unsafe_what("a `<` inside <style> (write \\3c in CSS text)"));
        }
        check_css(css)?;
    }
    Ok(())
}

fn check_raw_markers(text: &str) -> Result<(), PatchError> {
    let lower = text.to_ascii_lowercase();
    for tag in BANNED_TAGS {
        if lower.contains(&format!("<{tag}")) {
            return Err(unsafe_what(format!("<{tag}>")));
        }
    }
    if lower.contains("http-equiv") {
        return Err(unsafe_what("<meta http-equiv>"));
    }
    Ok(())
}

pub fn check_safe(html: &str) -> Result<(), PatchError> {
    check_raw_markers(html)?;
    let doc = scan(html)?;
    for el in &doc.elements {
        check_element(html, el)?;
    }
    Ok(())
}

fn check_region(html: &str, doc: &Doc, region: &Range<usize>) -> Result<(), PatchError> {
    for el in &doc.elements {
        let open_overlaps = el.start < region.end && region.start < el.open_end;
        let style_overlaps =
            el.tag == "style" && el.open_end < region.end && region.start < el.inner_end;
        let inside = region.start <= el.start && el.end <= region.end;
        if open_overlaps || style_overlaps || inside {
            check_element(html, el)?;
        }
    }
    Ok(())
}

pub fn fid_values(text: &str) -> Vec<String> {
    let lower = text.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = lower[from..].find(FID_ATTR) {
        let mut at = from + offset + FID_ATTR.len();
        let bytes = text.as_bytes();
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if bytes.get(at) == Some(&b'=') {
            at += 1;
            while at < bytes.len() && bytes[at].is_ascii_whitespace() {
                at += 1;
            }
            let value: String = match bytes.get(at) {
                Some(quote @ (b'"' | b'\'')) => text[at + 1..]
                    .chars()
                    .take_while(|ch| *ch != char::from(*quote))
                    .collect(),
                _ => text[at..]
                    .chars()
                    .take_while(|ch| !ch.is_whitespace() && *ch != '>')
                    .collect(),
            };
            found.push(value);
        } else {
            found.push(String::new());
        }
        from = at.max(from + offset + 1);
    }
    found
}

fn check_size(html: &str) -> Result<(), PatchError> {
    if html.len() as u64 > BOARD_MAX_BYTES {
        return Err(CanvasError::TooLarge {
            what: format!("board would be {} KiB", html.len().div_ceil(1024)),
            max: BOARD_MAX_BYTES,
        });
    }
    Ok(())
}

fn resolve(doc: &Doc, id: &str, field: &str) -> Result<usize, PatchError> {
    if id.trim().is_empty() {
        return Err(invalid(field, "name a node id from artifact.tree"));
    }
    doc.find(id).ok_or_else(|| CanvasError::NotFound {
        what: format!("node {id}"),
        valid: doc.nearest(id),
    })
}

fn fid_at(doc: &Doc, index: usize) -> Result<String, PatchError> {
    doc.elements
        .get(index)
        .and_then(Element::fid)
        .map(str::to_owned)
        .ok_or_else(|| invalid("node", "the node lost its id"))
}

fn find_fid(doc: &Doc, fid: &str) -> Result<usize, PatchError> {
    doc.elements
        .iter()
        .position(|el| el.fid() == Some(fid))
        .ok_or_else(|| CanvasError::NotFound {
            what: format!("node {fid}"),
            valid: doc.nearest(fid),
        })
}

fn cut_what(what: String) -> String {
    if what.chars().count() <= WHAT_MAX_CHARS {
        return what;
    }
    let mut short: String = what.chars().take(WHAT_MAX_CHARS - 1).collect();
    short.push('…');
    short
}

fn ids_text(ids: &[String]) -> String {
    ids.join(" ")
}

fn slice(html: &str, range: Range<usize>) -> Result<&str, PatchError> {
    html.get(range).ok_or_else(|| {
        invalid(
            "edit",
            "the edit landed inside a character; read artifact.tree and retry",
        )
    })
}

fn check_list(field: &str, list: &[String], key: fn(&str) -> String) -> Result<(), PatchError> {
    if list.len() > IDS_MAX {
        return Err(invalid(
            field,
            format!("{} entries; send at most {IDS_MAX} per patch", list.len()),
        ));
    }
    let mut seen: Vec<String> = Vec::with_capacity(list.len());
    for entry in list {
        let wanted = key(entry);
        if seen.contains(&wanted) {
            return Err(invalid(
                field,
                format!("`{wanted}` is named twice; name each once"),
            ));
        }
        seen.push(wanted);
    }
    Ok(())
}

fn id_key(entry: &str) -> String {
    entry.trim().to_owned()
}

fn style_key(entry: &str) -> String {
    entry
        .split_once(':')
        .map_or(entry, |(prop, _)| prop)
        .trim()
        .to_ascii_lowercase()
}

fn attr_key(entry: &str) -> String {
    entry
        .split_once('=')
        .map_or(entry, |(name, _)| name)
        .trim()
        .to_ascii_lowercase()
}

fn distinct(field: &str, indexes: &[usize]) -> Result<(), PatchError> {
    for (at, index) in indexes.iter().enumerate() {
        if indexes[..at].contains(index) {
            return Err(invalid(
                field,
                "two ids name the same node; name each node once",
            ));
        }
    }
    Ok(())
}

fn check_result(before: &str, after: &str) -> Result<(), PatchError> {
    let Err(err) = check_safe(after) else {
        return Ok(());
    };
    if check_safe(before).is_ok() {
        return Err(err);
    }
    let what = match err {
        CanvasError::Unsafe { what } => what,
        other => other.to_string(),
    };
    Err(unsafe_what(format!(
        "{what} (already in the board file; send old/new that removes it, or fix the file on disk)"
    )))
}

pub fn apply(html: &str, edit: &BoardEdit) -> Result<Applied, PatchError> {
    check_list("move", &edit.r#move, id_key)?;
    check_list("remove", &edit.remove, id_key)?;
    check_list("styles", &edit.styles, style_key)?;
    check_list("attrs", &edit.attrs, attr_key)?;
    let node_ops = edit.text.is_some() || !edit.styles.is_empty() || !edit.attrs.is_empty();
    let moves = !edit.r#move.is_empty();
    let removes = !edit.remove.is_empty();
    let checked = edit.run.is_some() && edit.text.is_some() && edit.new.is_none();
    if (edit.old.is_some() && !checked) || edit.new.is_some() {
        if node_ops
            || moves
            || removes
            || edit.node.is_some()
            || edit.to.is_some()
            || edit.place.is_some()
        {
            return Err(invalid(
                "old",
                "old/new go alone; send other changes in another patch",
            ));
        }
        return str_replace(html, edit.old.as_deref(), edit.new.as_deref());
    }
    if edit.run.is_some() && edit.text.is_none() {
        return Err(invalid(
            "run",
            "run says which piece of text to set; send text too",
        ));
    }
    if node_ops && edit.node.is_none() {
        return Err(invalid(
            "node",
            "text, styles and attrs need the node they change",
        ));
    }
    if edit.node.is_some() && !node_ops {
        return Err(invalid("node", "say what to change: text, styles or attrs"));
    }
    if !moves && (edit.to.is_some() || edit.place.is_some()) {
        return Err(invalid("move", "to and place need the nodes to move"));
    }
    if moves && edit.to.is_none() {
        return Err(invalid("to", "name the node to move next to"));
    }
    if !node_ops && !moves && !removes {
        return Err(invalid(
            "edit",
            "nothing to change; send text, styles, attrs, remove, move or old/new",
        ));
    }
    let raw = scan(html)?;
    let node = edit
        .node
        .as_deref()
        .map(|id| resolve(&raw, id, "node"))
        .transpose()?;
    let moved: Vec<usize> = edit
        .r#move
        .iter()
        .map(|id| resolve(&raw, id, "move"))
        .collect::<Result<_, _>>()?;
    let to = edit
        .to
        .as_deref()
        .map(|id| resolve(&raw, id, "to"))
        .transpose()?;
    let removed: Vec<usize> = edit
        .remove
        .iter()
        .map(|id| resolve(&raw, id, "remove"))
        .collect::<Result<_, _>>()?;
    distinct("move", &moved)?;
    distinct("remove", &removed)?;
    if removed
        .iter()
        .any(|one| removed.iter().any(|other| raw.is_inside(*one, *other)))
    {
        return Err(invalid("remove", "remove a node or its parent, not both"));
    }
    if let Some(to) = to {
        for one in &moved {
            if *one == to || raw.is_inside(to, *one) {
                return Err(invalid("to", "a node cannot move next to or into itself"));
            }
            if moved.iter().any(|other| raw.is_inside(*one, *other)) {
                return Err(invalid("move", "move a node or its parent, not both"));
            }
        }
    }
    if let Some(node) = node
        && removed
            .iter()
            .any(|gone| *gone == node || raw.is_inside(node, *gone))
    {
        return Err(invalid("remove", "the edited node would be removed too"));
    }

    let mut current = normalize(html);
    let doc = scan(&current)?;
    let node = node.map(|index| fid_at(&doc, index)).transpose()?;
    let moved: Vec<String> = moved
        .iter()
        .map(|index| fid_at(&doc, *index))
        .collect::<Result<_, _>>()?;
    let to = to.map(|index| fid_at(&doc, index)).transpose()?;
    let removed: Vec<String> = removed
        .iter()
        .map(|index| fid_at(&doc, *index))
        .collect::<Result<_, _>>()?;

    let mut what = Vec::new();
    if let Some(fid) = &node {
        if let Some(text) = &edit.text {
            current = set_text(&current, fid, text, edit.run, edit.old.as_deref())?;
            what.push(format!("set_text {fid}"));
        }
        if !edit.styles.is_empty() {
            current = update_styles(&current, fid, &edit.styles)?;
            what.push(format!("update_styles {fid} ×{}", edit.styles.len()));
        }
        if !edit.attrs.is_empty() {
            current = set_attrs(&current, fid, &edit.attrs)?;
            what.push(format!("set_attr {fid} ×{}", edit.attrs.len()));
        }
    }
    if let Some(to) = &to {
        let place = edit.place.unwrap_or(Place::After);
        current = move_nodes(&current, &moved, to, place)?;
        what.push(format!(
            "move_nodes {} {} {to}",
            ids_text(&moved),
            place_word(place)
        ));
    }
    if !removed.is_empty() {
        for fid in &removed {
            let doc = scan(&current)?;
            let index = find_fid(&doc, fid)?;
            let el = &doc.elements[index];
            current = cut_span(&current, el.start..el.end)?;
        }
        what.push(format!("remove_nodes {}", ids_text(&removed)));
    }
    scan(&current)?;
    check_size(&current)?;
    check_result(html, &current)?;
    Ok(Applied {
        html: current,
        what: cut_what(what.join(" + ")),
        new_nodes: Vec::new(),
    })
}

pub fn place_word(place: Place) -> &'static str {
    match place {
        Place::Before => "before",
        Place::After => "after",
        Place::First => "first",
        Place::Last => "last",
    }
}

fn str_replace(html: &str, old: Option<&str>, new: Option<&str>) -> Result<Applied, PatchError> {
    let (Some(old), Some(new)) = (old, new) else {
        return Err(invalid("old", "old and new go together"));
    };
    if old.is_empty() {
        return Err(invalid("old", "old text is empty"));
    }
    let count = html.matches(old).count();
    match count {
        0 => {
            return Err(invalid(
                "old",
                "old text not found; copy it exactly from the board file",
            ));
        }
        1 => {}
        many => {
            return Err(invalid(
                "old",
                format!("old text found {many} times; include more context"),
            ));
        }
    }
    check_raw_markers(new)?;
    let mut allowed = fid_values(old);
    for fid in fid_values(new) {
        match allowed.iter().position(|kept| *kept == fid) {
            Some(found) => {
                allowed.swap_remove(found);
            }
            None => return Err(unsafe_what("data-fid edits")),
        }
    }
    let Some(pos) = html.find(old) else {
        return Err(invalid("old", "old text not found"));
    };
    let replaced = format!(
        "{}{new}{}",
        slice(html, 0..pos)?,
        slice(html, pos + old.len()..html.len())?
    );
    let region = pos..pos + new.len();
    finish_insert(html, &replaced, region, "str_replace".to_owned())
}

fn finish_insert(
    before: &str,
    raw: &str,
    region: Range<usize>,
    what: String,
) -> Result<Applied, PatchError> {
    let doc = scan(raw)?;
    check_region(raw, &doc, &region)?;
    check_result(before, raw)?;
    let fresh: Vec<usize> = doc
        .elements
        .iter()
        .enumerate()
        .filter(|(_, el)| region.start <= el.start && el.start < region.end && el.fid().is_none())
        .map(|(index, _)| index)
        .collect();
    let html = normalize(raw);
    let after = scan(&html)?;
    let new_nodes = fresh
        .iter()
        .filter_map(|index| after.elements.get(*index).and_then(Element::fid))
        .map(str::to_owned)
        .collect();
    check_size(&html)?;
    Ok(Applied {
        html,
        what: cut_what(what),
        new_nodes,
    })
}

pub fn insert(html: &str, at: &str, place: Place, fragment: &str) -> Result<Applied, PatchError> {
    check_safe(fragment)?;
    if !fid_values(fragment).is_empty() {
        return Err(unsafe_what("data-fid edits"));
    }
    let doc = scan(html)?;
    let pos = if at == BOARD_ROOT {
        match place {
            Place::First => 0,
            Place::Last => html.len(),
            Place::Before | Place::After => {
                return Err(invalid("place", "at \"board\" takes place first or last"));
            }
        }
    } else {
        let el = &doc.elements[resolve(&doc, at, "at")?];
        match place {
            Place::Before => el.start,
            Place::After => el.end,
            Place::First | Place::Last if el.is_void() || el.is_raw_text() => {
                return Err(invalid(
                    "place",
                    format!("<{}> cannot hold blocks; use before or after", el.tag),
                ));
            }
            Place::First => el.open_end,
            Place::Last => el.inner_end,
        }
    };
    let raw = format!(
        "{}{fragment}{}",
        slice(html, 0..pos)?,
        slice(html, pos..html.len())?
    );
    finish_insert(
        html,
        &raw,
        pos..pos + fragment.len(),
        format!("insert {} {at}", place_word(place)),
    )
}

fn set_text(
    html: &str,
    fid: &str,
    text: &str,
    run: Option<u16>,
    was: Option<&str>,
) -> Result<String, PatchError> {
    let doc = scan(html)?;
    let index = find_fid(&doc, fid)?;
    let el = &doc.elements[index];
    if el.is_void() || el.is_raw_text() {
        return Err(invalid("text", format!("<{}> has no text to set", el.tag)));
    }
    let children = doc.child_count(index);
    let span = match run.map(usize::from) {
        None if children > 0 => {
            return Err(invalid(
                "text",
                format!(
                    "{fid} holds other nodes; add run (0 to {children}) to set one piece of its own text, or set text on a child"
                ),
            ));
        }
        Some(run) if run > children => {
            return Err(invalid(
                "run",
                format!("{fid} has text pieces 0 to {children}"),
            ));
        }
        run => run_span(&doc, index, run.unwrap_or(0)),
    };
    if run.is_some() && slice(html, span.clone())?.contains("<!--") {
        return Err(invalid("run", "that piece holds a comment; use old/new"));
    }
    if let Some(was) = was {
        let now = crate::scan::decode_entities(slice(html, span.clone())?);
        if !names_an_entity(&now) && !now.split_whitespace().eq(was.split_whitespace()) {
            return Err(CanvasError::NotFound {
                what: format!(
                    "the text `{}` in {fid}",
                    was.trim().chars().take(40).collect::<String>()
                ),
                valid: Vec::new(),
            });
        }
    }
    Ok(format!(
        "{}{}{}",
        slice(html, 0..span.start)?,
        escape_text(text),
        slice(html, span.end..html.len())?
    ))
}

fn names_an_entity(text: &str) -> bool {
    text.split('&').skip(1).any(|rest| {
        rest.split_once(';').is_some_and(|(name, _)| {
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric())
        })
    })
}

fn run_span(doc: &Doc, index: usize, run: usize) -> Range<usize> {
    let el = &doc.elements[index];
    let start = run
        .checked_sub(1)
        .and_then(|before| doc.children(Some(index)).nth(before))
        .map_or(el.open_end, |child| doc.elements[child].end);
    let end = doc
        .children(Some(index))
        .nth(run)
        .map_or(el.inner_end, |child| doc.elements[child].start);
    start..end
}

fn parse_style(value: &str) -> Vec<(String, String)> {
    value
        .split(';')
        .filter_map(|decl| {
            let (prop, val) = decl.split_once(':')?;
            let prop = prop.trim().to_ascii_lowercase();
            (!prop.is_empty()).then(|| (prop, val.trim().to_owned()))
        })
        .collect()
}

fn is_css_prop(prop: &str) -> bool {
    !prop.is_empty()
        && prop
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn update_styles(html: &str, fid: &str, styles: &[String]) -> Result<String, PatchError> {
    let doc = scan(html)?;
    let index = find_fid(&doc, fid)?;
    let el = &doc.elements[index];
    let mut decls = parse_style(el.attr("style").unwrap_or_default());
    for style in styles {
        let Some((prop, value)) = style.split_once(':') else {
            return Err(invalid(
                "styles",
                format!("`{style}` is not prop:value (an empty value removes the prop)"),
            ));
        };
        let prop = prop.trim().to_ascii_lowercase();
        let value = value.trim();
        if !is_css_prop(&prop) {
            return Err(invalid("styles", format!("`{prop}` is not a CSS property")));
        }
        if value.contains([';', '"', '<', '>', '{', '}']) {
            return Err(invalid(
                "styles",
                format!("the value of {prop} has ; \" < > {{ or }}"),
            ));
        }
        check_css(value)?;
        match (decls.iter().position(|(p, _)| *p == prop), value.is_empty()) {
            (Some(found), true) => {
                decls.remove(found);
            }
            (Some(found), false) => decls[found].1 = value.to_owned(),
            (None, true) => {}
            (None, false) => decls.push((prop, value.to_owned())),
        }
    }
    let joined = decls
        .iter()
        .map(|(prop, value)| format!("{prop}:{value}"))
        .collect::<Vec<_>>()
        .join("; ");
    write_attr(
        html,
        el,
        "style",
        (!joined.is_empty()).then_some(joined.as_str()),
    )
}

fn write_attr(
    html: &str,
    el: &Element,
    name: &str,
    value: Option<&str>,
) -> Result<String, PatchError> {
    let spans = attr_spans(html, el);
    let existing = spans.iter().find(|span| span.name == name);
    let len = html.len();
    Ok(match (existing, value) {
        (Some(span), Some(value)) => {
            let quoted = format!("\"{}\"", escape_attr(value));
            let range = match &span.value {
                Some(range) => {
                    let quoted_before = range.start > 0
                        && matches!(html.as_bytes().get(range.start - 1), Some(b'"' | b'\''));
                    if quoted_before {
                        range.start - 1..range.end + 1
                    } else {
                        range.clone()
                    }
                }
                None => span.whole.end..span.whole.end,
            };
            let glue = if span.value.is_none() { "=" } else { "" };
            format!(
                "{}{glue}{quoted}{}",
                slice(html, 0..range.start)?,
                slice(html, range.end.min(len)..len)?
            )
        }
        (Some(span), None) => {
            let mut start = span.whole.start;
            while start > el.start
                && html
                    .as_bytes()
                    .get(start - 1)
                    .is_some_and(u8::is_ascii_whitespace)
            {
                start -= 1;
            }
            format!(
                "{}{}",
                slice(html, 0..start)?,
                slice(html, span.whole.end..len)?
            )
        }
        (None, Some(value)) => {
            let insert = spans
                .last()
                .map_or(el.start + 1 + el.tag.len(), |span| span.whole.end);
            format!(
                "{} {name}=\"{}\"{}",
                slice(html, 0..insert)?,
                escape_attr(value),
                slice(html, insert..len)?
            )
        }
        (None, None) => html.to_owned(),
    })
}

fn set_attrs(html: &str, fid: &str, attrs: &[String]) -> Result<String, PatchError> {
    let mut current = html.to_owned();
    for attr in attrs {
        let (name, value) = match attr.split_once('=') {
            Some((name, value)) => (name.trim().to_ascii_lowercase(), Some(value)),
            None => (attr.trim().to_ascii_lowercase(), None),
        };
        let valid = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b':');
        if !valid {
            return Err(invalid(
                "attrs",
                format!("`{attr}` is not name=value (a bare name removes it)"),
            ));
        }
        if name == FID_ATTR {
            return Err(unsafe_what("data-fid edits"));
        }
        if name == "style" {
            return Err(invalid("attrs", "set styles with the styles field"));
        }
        let doc = scan(&current)?;
        let index = find_fid(&doc, fid)?;
        let el = &doc.elements[index];
        check_attr(&el.tag, &name, value.unwrap_or_default())?;
        current = write_attr(&current, el, &name, value)?;
    }
    Ok(current)
}

fn move_nodes(html: &str, moved: &[String], to: &str, place: Place) -> Result<String, PatchError> {
    let doc = scan(html)?;
    let mut spans: Vec<Range<usize>> = moved
        .iter()
        .map(|fid| {
            find_fid(&doc, fid).map(|index| {
                let el = &doc.elements[index];
                el.start..el.end
            })
        })
        .collect::<Result<_, _>>()?;
    spans.sort_by_key(|span| span.start);
    if spans.windows(2).any(|pair| pair[1].start < pair[0].end) {
        return Err(invalid(
            "move",
            "the moved nodes overlap; name each node once",
        ));
    }
    let carried: String = spans
        .iter()
        .map(|span| slice(html, span.clone()))
        .collect::<Result<_, _>>()?;
    let mut rest = html.to_owned();
    for span in spans.iter().rev() {
        rest = cut_span(&rest, span.clone())?;
    }
    let doc = scan(&rest)?;
    let target = &doc.elements[find_fid(&doc, to)?];
    let pos = match place {
        Place::Before => target.start,
        Place::After => target.end,
        Place::First | Place::Last if target.is_void() || target.is_raw_text() => {
            return Err(invalid(
                "place",
                format!("<{}> cannot hold nodes; use before or after", target.tag),
            ));
        }
        Place::First => target.open_end,
        Place::Last => target.inner_end,
    };
    Ok(format!(
        "{}{carried}{}",
        slice(&rest, 0..pos)?,
        slice(&rest, pos..rest.len())?
    ))
}

fn cut_span(html: &str, span: Range<usize>) -> Result<String, PatchError> {
    let bytes = html.as_bytes();
    slice(html, span.clone())?;
    let line_start = slice(html, 0..span.start)?.rfind('\n').map_or(0, |n| n + 1);
    let alone_before = bytes[line_start..span.start]
        .iter()
        .all(|b| *b == b' ' || *b == b'\t');
    let mut after = span.end;
    while after < bytes.len() && (bytes[after] == b' ' || bytes[after] == b'\t') {
        after += 1;
    }
    let alone_after = after == bytes.len() || bytes[after] == b'\n' || bytes[after] == b'\r';
    if alone_before && alone_after && line_start < span.start {
        if bytes.get(after) == Some(&b'\r') {
            after += 1;
        }
        if bytes.get(after) == Some(&b'\n') {
            after += 1;
        }
        return Ok(format!("{}{}", &html[..line_start], &html[after..]));
    }
    Ok(format!("{}{}", &html[..span.start], &html[span.end..]))
}
