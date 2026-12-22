use super::outline_lex::{Dialect, Lexed, T, lex};
use super::{
    Decl, Ex, MAX_DEPTH, MAX_EXTRA_NODES, Parsed, collapse, first_paragraph, is_generated,
    line_start, text_file,
};
use crate::graph::{F_EXPORTED, Kind};

pub fn parse(path: &str, src: &[u8]) -> Parsed {
    let mut parsed = text_file(path, src);
    if is_generated(src) {
        return parsed;
    }
    let ext = path.rsplit_once('.').map_or("", |(_, e)| e);
    let mut ex = Ex::new(path, src);
    match ext.to_ascii_lowercase().as_str() {
        "md" | "markdown" => markdown(&mut ex),
        "css" => styles(&mut ex, Dialect::Css),
        "scss" => styles(&mut ex, Dialect::Scss),
        _ => return parsed,
    }
    parsed.nodes.extend(ex.finish().nodes.into_iter().skip(1));
    parsed
}

struct Heading<'a> {
    line: usize,
    level: usize,
    title: &'a str,
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let level = rest.len() - rest.trim_start_matches('#').len();
    if !(1..=6).contains(&level) {
        return None;
    }
    let title = &rest[level..];
    if !title.is_empty() && !title.starts_with([' ', '\t']) {
        return None;
    }
    let title = title.trim().trim_end_matches('#').trim();
    (!title.is_empty()).then_some((level, title))
}

fn markdown(ex: &mut Ex<'_>) {
    let src = ex.src;
    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut at = 0;
    for raw in src.split_inclusive(|b| *b == b'\n') {
        let text = std::str::from_utf8(raw)
            .unwrap_or("")
            .trim_end_matches(['\n', '\r']);
        lines.push((at, text));
        at += raw.len();
    }
    let mut headings: Vec<Heading<'_>> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut front = lines.first().is_some_and(|l| l.1 == "---");
    for (i, (_, text)) in lines.iter().enumerate() {
        if front {
            front = i == 0 || !matches!(*text, "---" | "...");
            continue;
        }
        let t = text.trim_start();
        let mark = t.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = mark.map_or(0, |m| t.chars().take_while(|c| *c == m).count());
        match (fence, mark) {
            (Some((m, n)), Some(found)) if found == m && run >= n && t[run..].trim().is_empty() => {
                fence = None;
                continue;
            }
            (Some(_), _) => continue,
            (None, Some(m)) if run >= 3 => {
                fence = Some((m, run));
                continue;
            }
            _ => {}
        }
        if let Some((level, title)) = heading(text) {
            headings.push(Heading {
                line: i,
                level,
                title,
            });
        }
    }
    let mut stack: Vec<(usize, u32, String)> = Vec::new();
    for (k, h) in headings.iter().take(MAX_EXTRA_NODES).enumerate() {
        let next_same = headings[k + 1..]
            .iter()
            .find(|n| n.level <= h.level)
            .map_or(lines.len(), |n| n.line);
        let mut last = next_same - 1;
        while last > h.line && lines[last].1.trim().is_empty() {
            last -= 1;
        }
        while stack.last().is_some_and(|s| s.0 >= h.level) {
            stack.pop();
        }
        let (parent, prefix) = stack
            .last()
            .map_or((0, String::new()), |s| (s.1, s.2.clone()));
        let title = collapse(h.title, 80);
        let qname = format!("{prefix}{title}");
        let own_end = headings.get(k + 1).map_or(lines.len(), |n| n.line);
        let body: Vec<String> = lines[h.line + 1..own_end]
            .iter()
            .take(40)
            .map(|l| l.1.to_string())
            .collect();
        let idx = ex.declare(Decl {
            kind: Kind::Item,
            name: title.clone(),
            qname: qname.clone(),
            sig: format!("{} {title}", "#".repeat(h.level)),
            doc: first_paragraph(&body, 160),
            lines: (h.line as u32 + 1, last as u32 + 1),
            bytes: (lines[h.line].0, lines[last].0 + lines[last].1.len()),
            parent,
            flags: F_EXPORTED,
            module: String::new(),
            owner_type: String::new(),
        });
        for (_, text) in &lines[h.line..own_end] {
            for word in text.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
                if word.len() >= 3 {
                    ex.ident(idx, word);
                }
            }
        }
        stack.push((h.level, idx, format!("{qname} / ")));
    }
}

fn styles(ex: &mut Ex<'_>, dialect: Dialect) {
    let src = ex.src;
    let lx = lex(src, dialect);
    let mut mate = vec![usize::MAX; lx.toks.len()];
    let mut open = Vec::new();
    for (i, t) in lx.toks.iter().enumerate() {
        match &src[t.a..t.b] {
            b"{" => open.push(i),
            b"}" => {
                let Some(o) = open.pop() else { return };
                mate[o] = i;
            }
            _ => {}
        }
    }
    if !open.is_empty() {
        return;
    }
    rules(ex, &lx, &mate, (0, lx.toks.len()), 0, 0);
}

fn rules(
    ex: &mut Ex<'_>,
    lx: &Lexed,
    mate: &[usize],
    (lo, hi): (usize, usize),
    parent: u32,
    depth: u32,
) {
    let src = ex.src;
    let mut head = lo;
    let mut i = lo;
    while i < hi {
        let t = lx.toks[i];
        let text = &src[t.a..t.b];
        if text == b";" {
            head = i + 1;
        } else if text == b"{" && i > 0 && src[lx.toks[i - 1].b - 1] == b'#' {
            i = mate[i] + 1;
            continue;
        } else if text == b"{" {
            let end = mate[i];
            if head < i && ex.nodes.len() <= MAX_EXTRA_NODES && depth < MAX_DEPTH {
                let first = lx.toks[head];
                let name = std::str::from_utf8(&src[first.a..t.a]).unwrap_or("");
                let name = collapse(name.trim(), 80);
                let group = [
                    "@media",
                    "@supports",
                    "@layer",
                    "@container",
                    "@include",
                    "@if",
                    "@else",
                    "@each",
                    "@for",
                    "@while",
                ]
                .iter()
                .any(|g| name.starts_with(g));
                let idx = if group || name.is_empty() {
                    parent
                } else {
                    ex.declare(Decl {
                        kind: Kind::Item,
                        name: name.clone(),
                        qname: name.clone(),
                        sig: name.clone(),
                        doc: String::new(),
                        lines: (first.line, lx.toks[end].end_line),
                        bytes: (line_start(src, first.a as u32) as usize, lx.toks[end].b),
                        parent,
                        flags: F_EXPORTED,
                        module: String::new(),
                        owner_type: String::new(),
                    })
                };
                for tok in &lx.toks[head..end] {
                    if tok.t == T::Word
                        && tok.b - tok.a >= 3
                        && let Ok(word) = std::str::from_utf8(&src[tok.a..tok.b])
                    {
                        ex.ident(idx, word);
                    }
                }
                if !name.starts_with("@keyframes") {
                    rules(ex, lx, mate, (i + 1, end), idx, depth + 1);
                }
            }
            i = end + 1;
            head = i;
            continue;
        }
        i += 1;
    }
}
