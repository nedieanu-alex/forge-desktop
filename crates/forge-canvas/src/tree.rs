use forge_core::ipc_artifacts::NodeLine;

use crate::CanvasError;
use crate::scan::Doc;

pub const NODES_MAX: usize = 80;
pub const DEPTH_MAX: u8 = 8;
pub const TEXT_CHARS: usize = 40;
pub const CLASS_CHARS: usize = 40;

const KEY_STYLES: &[&str] = &[
    "font-size",
    "font-weight",
    "color",
    "background",
    "background-color",
    "width",
    "max-width",
    "height",
    "display",
    "gap",
    "padding",
    "margin",
    "text-align",
];
const STYLES_MAX: usize = 4;
const STYLE_VALUE_CHARS: usize = 30;

fn cut(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    short.push('…');
    short
}

fn key_styles(style: &str) -> Vec<String> {
    style
        .split(';')
        .filter_map(|decl| {
            let (prop, value) = decl.split_once(':')?;
            let prop = prop.trim().to_ascii_lowercase();
            KEY_STYLES
                .contains(&prop.as_str())
                .then(|| format!("{prop}:{}", cut(value.trim(), STYLE_VALUE_CHARS)))
        })
        .take(STYLES_MAX)
        .collect()
}

pub fn line(doc: &Doc, html: &str, index: usize) -> Option<NodeLine> {
    let el = doc.elements.get(index)?;
    let children = doc.child_count(index);
    let text = doc.own_text(html, index);
    Some(NodeLine {
        id: doc.id(index),
        depth: el.depth,
        tag: el.tag.clone(),
        class: el
            .attr("class")
            .map(str::trim)
            .filter(|class| !class.is_empty())
            .map(|class| cut(class, CLASS_CHARS)),
        text: (!text.is_empty()).then(|| cut(&text, TEXT_CHARS)),
        styles: el.attr("style").map(key_styles).unwrap_or_default(),
        children: u32::try_from(children).unwrap_or(u32::MAX),
    })
}

fn matches(doc: &Doc, html: &str, index: usize, id: &str, query: &str) -> bool {
    let Some(el) = doc.elements.get(index) else {
        return false;
    };
    el.tag == query
        || id.eq_ignore_ascii_case(query)
        || el
            .attr("class")
            .is_some_and(|class| class.to_lowercase().contains(query))
        || el
            .attr("id")
            .is_some_and(|name| name.to_lowercase().contains(query))
        || doc.own_text(html, index).to_lowercase().contains(query)
}

pub fn outline(
    doc: &Doc,
    html: &str,
    node: Option<&str>,
    depth: u8,
    find: Option<&str>,
) -> Result<Vec<NodeLine>, CanvasError> {
    let depth = depth.clamp(1, DEPTH_MAX);
    let root = match node {
        Some(id) => Some(doc.find(id).ok_or_else(|| CanvasError::NotFound {
            what: format!("node {id}"),
            valid: doc.nearest(id),
        })?),
        None => None,
    };
    let query = find
        .map(|q| q.trim().to_lowercase())
        .filter(|q| !q.is_empty());
    let base = root.map_or(0, |index| usize::from(doc.elements[index].depth));
    let ids = doc.ids();
    let mut lines = Vec::new();
    for (index, el) in doc.elements.iter().enumerate() {
        if let Some(root) = root
            && index != root
            && !doc.is_inside(index, root)
        {
            continue;
        }
        let keep = match &query {
            Some(query) => matches(doc, html, index, &ids[index], query),
            None => usize::from(el.depth) < base + usize::from(depth),
        };
        if !keep {
            continue;
        }
        if let Some(mut line) = line(doc, html, index) {
            line.id.clone_from(&ids[index]);
            lines.push(line);
        }
        if lines.len() > NODES_MAX {
            break;
        }
    }
    Ok(lines)
}
