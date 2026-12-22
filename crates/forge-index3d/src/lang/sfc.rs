use std::sync::Arc;

use tree_sitter::Parser;

use super::{Decl, Ex, Parsed, line_start, ts};
use crate::graph::{F_DEFAULT, F_EXPORTED, Kind, Lang, RefKind, fnv};

#[derive(Debug, PartialEq, Eq)]
struct Script {
    body: (usize, usize),
    lang: Lang,
}

fn find(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    hay.get(from..)?
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
        .map(|p| from + p)
}

fn blocks(src: &[u8]) -> (Vec<Script>, Vec<(usize, usize)>) {
    let mut scripts = Vec::new();
    let mut skipped = Vec::new();
    let mut i = 0;
    while let Some(open) = find(src, i, b"<") {
        if src[open..].starts_with(b"<!--") {
            let end = find(src, open + 4, b"-->").map_or(src.len(), |e| e + 3);
            skipped.push((open, end));
            i = end;
            continue;
        }
        let tag: &[u8] = if find(src, open, b"<script") == Some(open) {
            b"script"
        } else if find(src, open, b"<style") == Some(open) {
            b"style"
        } else {
            i = open + 1;
            continue;
        };
        let Some(head_end) = find(src, open, b">") else {
            break;
        };
        if src[head_end - 1] == b'/' {
            i = head_end + 1;
            continue;
        }
        let head = String::from_utf8_lossy(&src[open..head_end]).to_ascii_lowercase();
        let close = [b"</".as_slice(), tag].concat();
        let body_end = find(src, head_end + 1, &close).unwrap_or(src.len());
        if tag == b"script" {
            let lang = if head.contains("lang=\"ts\"") || head.contains("lang='ts'") {
                Lang::Ts
            } else if head.contains("lang=\"tsx\"") || head.contains("lang='tsx'") {
                Lang::Tsx
            } else {
                Lang::Js
            };
            scripts.push(Script {
                body: (head_end + 1, body_end),
                lang,
            });
        }
        let end = find(src, body_end, b">").map_or(src.len(), |e| e + 1);
        skipped.push((open, end));
        i = end;
    }
    (scripts, skipped)
}

fn pascal(tag: &str) -> String {
    tag.split('-')
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |c| {
                c.to_ascii_uppercase().to_string() + chars.as_str()
            })
        })
        .collect()
}

pub fn parse(path: &str, src: &[u8], parser: &mut Parser) -> Parsed {
    let (scripts, skipped) = blocks(src);
    let mut masked: Vec<u8> = src
        .iter()
        .map(|b| if matches!(b, b'\n' | b'\r') { *b } else { b' ' })
        .collect();
    let mut lang = Lang::Js;
    for s in &scripts {
        masked[s.body.0..s.body.1].copy_from_slice(&src[s.body.0..s.body.1]);
        if s.lang != Lang::Js {
            lang = s.lang;
        }
    }
    let file = path.rsplit('/').next().unwrap_or(path);
    let name = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let language = match lang {
        Lang::Ts => ts::typescript(),
        Lang::Tsx => ts::tsx(),
        _ => ts::javascript(),
    };
    let tree = parser
        .set_language(&language)
        .ok()
        .and_then(|()| parser.parse(&masked, None));
    let mut script = match &tree {
        Some(tree) if !scripts.is_empty() => {
            let mut ex = Ex::new(path, &masked);
            ts::extract(&mut ex, tree.root_node(), lang);
            ex.finish()
        }
        _ => Ex::new(path, &masked).finish(),
    };
    for node in &mut script.nodes {
        let (a, b) = (node.sb as usize, node.eb as usize);
        node.h = fnv(src.get(a..b).unwrap_or(&[]));
    }
    let mut ex = Ex::new(path, src);
    let tags = template_tags(src, &skipped);
    let component = ex.declare(Decl {
        kind: Kind::Type,
        name: name.to_string(),
        qname: name.to_string(),
        sig: format!("component {name}"),
        doc: String::new(),
        lines: (1, ex.nodes[0].el - u32::from(src.ends_with(b"\n"))),
        bytes: (line_start(src, 0) as usize, src.len()),
        parent: 0,
        flags: F_EXPORTED | F_DEFAULT,
        module: String::new(),
        owner_type: String::new(),
    });
    for tag in &tags {
        ex.ident(component, tag);
    }
    let mut parsed = ex.finish();
    for tag in tags {
        let component_like = tag.contains('-') || tag.starts_with(|c: char| c.is_ascii_uppercase());
        if component_like {
            parsed.refs.push(crate::graph::RawRef {
                f: component,
                n: pascal(tag).into(),
                q: Arc::default(),
                k: RefKind::Jsx,
            });
        }
    }
    let base = parsed.nodes.len() as u32 - 1;
    let shift = |local: u32| if local == 0 { 0 } else { local + base };
    if let Some(root) = script.nodes.first() {
        parsed.nodes[0].ids.clone_from(&root.ids);
        parsed.nodes[0].lit.clone_from(&root.lit);
        parsed.nodes[0].e |= root.e;
    }
    for mut node in script.nodes.into_iter().skip(1) {
        node.p = node.p.map(shift);
        parsed.nodes.push(node);
    }
    for mut r in script.refs {
        r.f = shift(r.f);
        parsed.refs.push(r);
    }
    parsed.imports = script.imports;
    parsed
}

fn template_tags<'a>(src: &'a [u8], skipped: &[(usize, usize)]) -> Vec<&'a str> {
    let mut out: Vec<&str> = Vec::new();
    let mut i = 0;
    while let Some(open) = find(src, i, b"<") {
        if let Some((_, end)) = skipped.iter().find(|(a, b)| open >= *a && open < *b) {
            i = *end;
            continue;
        }
        let start = open + 1;
        let mut end = start;
        while src
            .get(end)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-')
        {
            end += 1;
        }
        if end > start
            && src[start].is_ascii_alphabetic()
            && let Ok(tag) = std::str::from_utf8(&src[start..end])
            && !out.contains(&tag)
            && out.len() < 64
        {
            out.push(tag);
        }
        i = start;
    }
    out
}
