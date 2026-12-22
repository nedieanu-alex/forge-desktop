use std::collections::{HashMap, HashSet};

use forge_core::index::{Lod, ViewStats, ViewText};

use crate::graph::{E_PANIC, EFFECT_NAMES, EdgeKind, F_TEST, Graph, Kind, Lang, fnv};
use crate::memory::{EpochMem, Pending, SeenState};
use crate::repo::Repo;
use crate::view::{Item, Selection, lod_rank};
use crate::weights::Weights;

pub const VIEW_CEILING: usize = 32 * 1024;
const MAX_LIST: usize = 8;
const FILE_EXPAND_LINES: usize = 2000;

#[derive(Debug)]
pub enum RenderError {
    Stale(Vec<String>),
}

struct Files<'r> {
    repo: &'r Repo,
    cache: HashMap<u32, Option<Vec<u8>>>,
    stale: Vec<String>,
}

impl<'r> Files<'r> {
    fn new(repo: &'r Repo) -> Self {
        Files {
            repo,
            cache: HashMap::new(),
            stale: Vec::new(),
        }
    }

    fn bytes(&mut self, file: u32) -> Option<&Vec<u8>> {
        if !self.cache.contains_key(&file) {
            let rel = &self.repo.graph.files[file as usize].path;
            let data = self.repo.read_file(rel);
            self.cache.insert(file, data);
        }
        self.cache.get(&file).and_then(|v| v.as_ref())
    }

    fn source(&mut self, g: u32) -> Option<String> {
        let graph = &self.repo.graph;
        let file = graph.nfile[g as usize];
        let node = graph.node(g).clone();
        let path = graph.files[file as usize].path.clone();
        let whole_hash = graph.files[file as usize].h;
        let ok = match self.bytes(file) {
            Some(bytes) => {
                if node.k == Kind::File {
                    (fnv(bytes) == whole_hash).then(|| String::from_utf8_lossy(bytes).into_owned())
                } else {
                    bytes
                        .get(node.sb as usize..node.eb as usize)
                        .filter(|s| fnv(s) == node.h)
                        .map(|s| String::from_utf8_lossy(s).into_owned())
                }
            }
            None => None,
        };
        if ok.is_none() && !self.stale.contains(&path) {
            self.stale.push(path);
        }
        ok
    }
}

fn kind_word(g: &Graph, gi: u32) -> &'static str {
    let node = g.node(gi);
    match node.k {
        Kind::Fn => "fn",
        Kind::File => "file",
        Kind::Module => {
            if g.file_of(gi).lang == Lang::Rust {
                "mod"
            } else {
                "namespace"
            }
        }
        Kind::Type => {
            if node.ow == "impl" {
                return "impl";
            }
            for w in node.sig.split(|c: char| !c.is_alphanumeric()) {
                match w {
                    "struct" => return "struct",
                    "enum" => return "enum",
                    "union" => return "union",
                    "trait" => return "trait",
                    "class" => return "class",
                    "interface" => return "interface",
                    "type" => return "type",
                    _ => {}
                }
            }
            "type"
        }
        Kind::Item => {
            for w in node.sig.split(|c: char| !c.is_alphanumeric() && c != '_') {
                match w {
                    "const" => return "const",
                    "static" => return "static",
                    "macro_rules" => return "macro",
                    "let" | "var" => return "var",
                    _ => {}
                }
            }
            "item"
        }
    }
}

fn short(s: &str, cap: usize) -> String {
    if s.chars().count() <= cap {
        return s.to_string();
    }
    let cut: String = s.chars().take(cap).collect();
    format!("{cut}...")
}

fn range(g: &Graph, gi: u32) -> String {
    let n = g.node(gi);
    if n.k == Kind::File {
        return g.path(gi).to_string();
    }
    if n.sl == n.el {
        format!("{}:{}", g.path(gi), n.sl)
    } else {
        format!("{}:{}-{}", g.path(gi), n.sl, n.el)
    }
}

fn name_of(g: &Graph, gi: u32) -> String {
    let n = g.node(gi);
    if n.k == Kind::File {
        return g.path(gi).to_string();
    }
    if n.q.len() <= 48 && n.ow != "impl" {
        n.q.clone()
    } else {
        n.n.clone()
    }
}

fn neighbors(g: &Graph, gi: u32, out: bool, kinds: &[EdgeKind]) -> Vec<u32> {
    let mut list: Vec<(u32, f32)> = Vec::new();
    for e in g.edges_of(gi) {
        if e.out != out || !kinds.contains(&e.kind) {
            continue;
        }
        if g.node(e.to).k == Kind::File || e.w < e.kind.weight() * 0.45 {
            continue;
        }
        match list.iter_mut().find(|(t, _)| *t == e.to) {
            Some(slot) => slot.1 = slot.1.max(e.w),
            None => list.push((e.to, e.w)),
        }
    }
    list.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    list.into_iter().map(|(t, _)| t).take(MAX_LIST).collect()
}

fn effects(node: &crate::graph::RawNode) -> String {
    let mut e = node.e;
    if node.f & F_TEST != 0 {
        e &= !E_PANIC;
    }
    let names: Vec<&str> = EFFECT_NAMES
        .iter()
        .filter(|(bit, _)| e & bit != 0)
        .map(|(_, n)| *n)
        .take(5)
        .collect();
    names.join(", ")
}

fn handle_list(g: &Graph, mem: &mut EpochMem, list: &[u32]) -> String {
    list.iter()
        .map(|t| format!("{} {}", name_of(g, *t), mem.handle(g.ids[*t as usize])))
        .collect::<Vec<_>>()
        .join(", ")
}

fn l2_detail(g: &Graph, gi: u32, mem: &mut EpochMem, outline: bool) -> String {
    let node = g.node(gi);
    let mut parts: Vec<String> = Vec::new();
    if !node.doc.is_empty() {
        parts.push(format!("\"{}\"", short(&node.doc, 160)));
    }
    if node.k == Kind::File {
        if outline {
            let fi = g.nfile[gi as usize];
            let names: Vec<String> = g.files[fi as usize]
                .nodes
                .iter()
                .skip(1)
                .filter(|n| n.p == Some(0) && n.ow != "impl")
                .take(24)
                .map(|n| n.n.clone())
                .collect();
            if !names.is_empty() {
                parts.push(format!("defines {}", names.join(", ")));
            }
        }
        return parts.join(" · ");
    }
    if node.k == Kind::Type {
        let fi = g.nfile[gi as usize];
        let local = g.local(gi);
        let mut methods: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for (i, n) in g.files[fi as usize].nodes.iter().enumerate() {
            if n.p == Some(local) && n.k == Kind::Fn && seen.insert(n.n.clone()) {
                methods.push(n.n.clone());
            }
            let _ = i;
        }
        for e in g.edges_of(gi) {
            if e.out && e.kind == EdgeKind::Contains && g.node(e.to).k == Kind::Fn {
                let n = g.node(e.to);
                if seen.insert(n.n.clone()) {
                    methods.push(n.n.clone());
                }
            }
        }
        if !methods.is_empty() {
            let more = methods.len().saturating_sub(14);
            methods.truncate(14);
            let tail = if more > 0 {
                format!(", +{more}")
            } else {
                String::new()
            };
            parts.push(format!("methods {}{}", methods.join(", "), tail));
        }
        let implements = neighbors(g, gi, true, &[EdgeKind::Implements]);
        if !implements.is_empty() {
            parts.push(format!("implements {}", handle_list(g, mem, &implements)));
        }
        let users = neighbors(g, gi, false, &[EdgeKind::TypeUse]);
        if !users.is_empty() {
            parts.push(format!(
                "used by {}",
                handle_list(g, mem, &users[..users.len().min(5)])
            ));
        }
    } else {
        let calls = neighbors(g, gi, true, &[EdgeKind::Call, EdgeKind::Jsx]);
        if !calls.is_empty() {
            parts.push(format!("calls {}", handle_list(g, mem, &calls)));
        }
        let callers = neighbors(g, gi, false, &[EdgeKind::Call, EdgeKind::Jsx]);
        if !callers.is_empty() {
            parts.push(format!("called by {}", handle_list(g, mem, &callers)));
        }
        let uses: Vec<u32> = neighbors(g, gi, true, &[EdgeKind::TypeUse])
            .into_iter()
            .take(6)
            .collect();
        if !uses.is_empty() {
            parts.push(format!("uses {}", handle_list(g, mem, &uses)));
        }
    }
    let fx = effects(node);
    if !fx.is_empty() {
        parts.push(format!("effects: {fx}"));
    }
    parts.push(format!("{} lines", g.lines(gi)));
    parts.join(" · ")
}

fn lines_of(src: &str) -> Vec<&str> {
    let mut v: Vec<&str> = src.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    if v.last().is_some_and(|l| l.is_empty()) {
        v.pop();
    }
    v
}

fn changed_mark(state: SeenState) -> &'static str {
    if state == SeenState::Changed {
        CHANGED_MARK
    } else {
        ""
    }
}

const CHANGED_MARK: &str = " · changed since you saw it";

const WINDOW_HEAD: usize = 10;
const WINDOW_LINES: usize = 16;
const WINDOW_COUNT: usize = 2;
const MATCH_LINES: usize = 60;
const MATCH_MIN_SCORE: u32 = 8;
const MAX_TERM_MASK: usize = 64;

const PEEK_LINES: usize = 14;
const PEEK_MIN_SCORE: u32 = 12;
const PEEKS_PER_VIEW: usize = 4;

struct Evidence<'a> {
    terms: &'a [String],
    peeks_left: usize,
}

fn best_windows(
    all: &[&str],
    from: usize,
    size: usize,
    count: usize,
    min_score: u32,
    terms: &[String],
) -> Vec<(u32, usize)> {
    let terms = &terms[..terms.len().min(MAX_TERM_MASK)];
    if terms.is_empty() || all.len() < from + size {
        return Vec::new();
    }
    let masks: Vec<u64> = all
        .iter()
        .map(|line| {
            let toks = crate::lexical::tokens(line);
            terms
                .iter()
                .enumerate()
                .filter(|(_, t)| toks.contains(t))
                .fold(0u64, |m, (i, _)| m | (1 << i))
        })
        .collect();
    let mut scored: Vec<(u32, usize)> = Vec::new();
    for start in from..=(all.len() - size) {
        let window = &masks[start..start + size];
        let union = window.iter().fold(0u64, |m, x| m | x);
        let lines = window.iter().filter(|m| **m != 0).count() as u32;
        scored.push((union.count_ones() * 4 + lines, start));
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut picked: Vec<(u32, usize)> = Vec::new();
    for (score, start) in scored {
        if score < min_score || picked.len() >= count {
            break;
        }
        if picked.iter().all(|(_, s)| start.abs_diff(*s) >= size) {
            picked.push((score, start));
        }
    }
    picked
}

fn long_segments(all: &[&str], cut_head: usize, terms: &[String]) -> Vec<(usize, usize)> {
    let plain = vec![(0, cut_head.min(all.len()))];
    let picked = best_windows(all, WINDOW_HEAD, WINDOW_LINES, WINDOW_COUNT, 8, terms);
    if picked.is_empty() {
        return plain;
    }
    let mut spans: Vec<(usize, usize)> = vec![(0, WINDOW_HEAD)];
    spans.extend(picked.iter().map(|(_, s)| (*s, *s + WINDOW_LINES)));
    spans.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (a, b) in spans {
        match merged.last_mut() {
            Some(last) if a <= last.1 + 1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    merged
}

#[allow(clippy::too_many_arguments)]
fn render_item(
    files: &mut Files<'_>,
    mem: &mut EpochMem,
    it: &Item,
    state: SeenState,
    explicit: bool,
    full: bool,
    cut_head: usize,
    ev: &mut Evidence<'_>,
) -> Option<String> {
    let repo = files.repo;
    let g = &repo.graph;
    let gi = it.g;
    let node = g.node(gi);
    let h = mem.handle(g.ids[gi as usize]);
    let loc = range(g, gi);
    let mark = changed_mark(state);
    match it.lod {
        Lod::L0 => Some(format!(
            "L0 {h} {loc} {} {}{mark}",
            kind_word(g, gi),
            name_of(g, gi)
        )),
        Lod::L1 => {
            let doc = if node.doc.is_empty() {
                String::new()
            } else {
                format!(" — \"{}\"", short(&node.doc, 110))
            };
            let sig = if node.k == Kind::File {
                "file".to_string()
            } else {
                short(&node.sig, 170)
            };
            let tail = if node.k == Kind::File && explicit {
                let d = l2_detail(g, gi, mem, true);
                d.split(" · ")
                    .find(|p| p.starts_with("defines"))
                    .map(|p| format!(" · {p}"))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            Some(format!("L1 {h} {loc} {sig}{doc}{tail}{mark}"))
        }
        Lod::L2 => {
            let sig = if node.k == Kind::File {
                "file".to_string()
            } else {
                short(&node.sig, 200)
            };
            let detail = l2_detail(g, gi, mem, explicit);
            let mut out = format!("L2 {h} {loc} {sig}\n   {detail}{mark}");
            if ev.peeks_left > 0
                && node.k == Kind::Fn
                && g.lines(gi) > PEEK_LINES as u32
                && let Some(src) = files.source(gi)
            {
                let all = lines_of(&src);
                if let Some((_, start)) =
                    best_windows(&all, 0, PEEK_LINES, 1, PEEK_MIN_SCORE, ev.terms).first()
                {
                    ev.peeks_left -= 1;
                    out.push_str(&format!(
                        "\n   lines {}-{}:\n{}",
                        node.sl as usize + start,
                        node.sl as usize + start + PEEK_LINES - 1,
                        all[*start..*start + PEEK_LINES].join("\n")
                    ));
                }
            }
            Some(out)
        }
        Lod::L3 => {
            let src = files.source(gi)?;
            let all = lines_of(&src);
            let head = format!("L3 {h} {loc} {} {}", kind_word(g, gi), name_of(g, gi));
            if it.cut && !full {
                let segments = long_segments(&all, cut_head, ev.terms);
                let detail = l2_detail(g, gi, mem, false);
                let spans: Vec<String> = segments
                    .iter()
                    .map(|(a, b)| format!("{}-{}", node.sl as usize + a, node.sl as usize + b - 1))
                    .collect();
                let mut out = format!(
                    "{head} (long: lines {} of {} shown){mark}\n   {detail}\n",
                    spans.join(", "),
                    node.el
                );
                let mut at = 0;
                let mut shown = 0;
                for (a, b) in &segments {
                    if *a > at {
                        out.push_str(&format!(
                            "... {} lines omitted, then {}:{}-{}\n",
                            a - at,
                            g.path(gi),
                            node.sl as usize + a,
                            node.sl as usize + b - 1
                        ));
                    }
                    out.push_str(&all[*a..*b].join("\n"));
                    out.push('\n');
                    shown += b - a;
                    at = *b;
                }
                out.push_str(&format!(
                    "... {} more lines · expand {h}",
                    all.len() - shown
                ));
                return Some(out);
            }
            let limit = if node.k == Kind::File {
                FILE_EXPAND_LINES
            } else {
                usize::MAX
            };
            if all.len() > limit {
                let mut out = format!("{head}{mark}\n{}", all[..limit].join("\n"));
                out.push_str(&format!("\n... {} more lines", all.len() - limit));
                return Some(out);
            }
            Some(format!("{head}{mark}\n{}", all.join("\n")))
        }
    }
}

fn long_match(files: &mut Files<'_>, gi: u32, terms: &[String]) -> Option<String> {
    let repo = files.repo;
    let node = repo.graph.node(gi);
    let src = files.source(gi)?;
    let all = lines_of(&src);
    let (_, start) = *best_windows(&all, 0, MATCH_LINES, 1, MATCH_MIN_SCORE, terms).first()?;
    let first = node.sl as usize + start;
    Some(format!(
        "\n   match {}:{first}-{}",
        repo.graph.path(gi),
        first + MATCH_LINES - 1
    ))
}

fn tokens_label(bytes: usize) -> String {
    let t = bytes / 4;
    if t >= 1000 {
        format!("~{:.1}k tokens", t as f32 / 1000.0)
    } else {
        format!("~{t} tokens")
    }
}

fn focus_label(g: &Graph, sel: &Selection) -> String {
    let names: Vec<String> = sel
        .seeds
        .iter()
        .filter(|(_, w)| *w >= 0.5)
        .take(2)
        .map(|(gi, _)| name_of(g, *gi))
        .collect();
    if names.is_empty() {
        sel.items
            .first()
            .map(|i| name_of(g, i.g))
            .unwrap_or_else(|| "none".to_string())
    } else {
        names.join(", ")
    }
}

struct Piece {
    item: Item,
    text: String,
    seen: bool,
    cut: bool,
    file_rank: usize,
}

fn group_one_liners(
    g: &Graph,
    mem: &mut EpochMem,
    pieces: &[Piece],
) -> (HashMap<usize, String>, HashMap<usize, usize>) {
    let mut tails: HashMap<usize, String> = HashMap::new();
    let mut absorbed: HashMap<usize, usize> = HashMap::new();
    let mut first_of: HashMap<u32, usize> = HashMap::new();
    for (i, p) in pieces.iter().enumerate() {
        if p.seen
            || p.item.lod != Lod::L0
            || p.text.ends_with(CHANGED_MARK)
            || p.text.contains('\n')
        {
            continue;
        }
        let Some(first) = first_of.get(&g.nfile[p.item.g as usize]).copied() else {
            first_of.insert(g.nfile[p.item.g as usize], i);
            continue;
        };
        let node = g.node(p.item.g);
        let lines = if node.sl == node.el {
            node.sl.to_string()
        } else {
            format!("{}-{}", node.sl, node.el)
        };
        tails.entry(first).or_default().push_str(&format!(
            " · {} {lines} {} {}",
            mem.handle(g.ids[p.item.g as usize]),
            kind_word(g, p.item.g),
            name_of(g, p.item.g)
        ));
        absorbed.insert(i, first);
    }
    (tails, absorbed)
}

pub fn render_view(
    repo: &Repo,
    sel: &Selection,
    mem: &mut EpochMem,
    w: &Weights,
    track: bool,
    expand_hint: &str,
) -> Result<(ViewText, Vec<Pending>), RenderError> {
    let g = &repo.graph;
    let mut files = Files::new(repo);
    let mut best: HashMap<u32, f32> = HashMap::new();
    for it in &sel.items {
        let f = g.nfile[it.g as usize];
        let e = best.entry(f).or_insert(0.0);
        if it.s > *e {
            *e = it.s;
        }
    }
    let mut order: Vec<(u32, f32)> = best.into_iter().collect();
    order.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let rank: HashMap<u32, usize> = order
        .iter()
        .enumerate()
        .map(|(i, (f, _))| (*f, i))
        .collect();
    let mut pieces: Vec<Piece> = Vec::new();
    let mut ev = Evidence {
        terms: &sel.terms,
        peeks_left: PEEKS_PER_VIEW,
    };
    for it in &sel.items {
        let node = g.node(it.g);
        let id = g.ids[it.g as usize];
        let state = if track {
            mem.state(id, it.lod, node.h)
        } else {
            SeenState::Fresh
        };
        let file_rank = rank.get(&g.nfile[it.g as usize]).copied().unwrap_or(0);
        if state == SeenState::Back {
            let h = mem.handle(id);
            let text = format!(
                "seen {h} {} (L{}, unchanged)",
                range(g, it.g),
                lod_rank(it.lod)
            );
            mem.touch(id, it.lod);
            pieces.push(Piece {
                item: *it,
                text,
                seen: true,
                cut: false,
                file_rank,
            });
            continue;
        }
        let explicit = sel.explicit_files.contains(&it.g);
        if let Some(mut text) = render_item(
            &mut files,
            mem,
            it,
            state,
            explicit,
            false,
            usize::from(w.cut_head),
            &mut ev,
        ) {
            if it.lod != Lod::L3
                && node.k != Kind::File
                && g.lines(it.g) > u32::from(w.cut_over)
                && let Some(found) = long_match(&mut files, it.g, &sel.terms)
            {
                text.push_str(&found);
            }
            pieces.push(Piece {
                item: *it,
                text,
                seen: false,
                cut: it.cut && it.lod == Lod::L3,
                file_rank,
            });
        }
    }
    if !files.stale.is_empty() {
        return Err(RenderError::Stale(files.stale));
    }
    pieces.sort_by(|a, b| {
        a.file_rank
            .cmp(&b.file_rank)
            .then(g.node(a.item.g).sl.cmp(&g.node(b.item.g).sl))
            .then(a.item.g.cmp(&b.item.g))
    });
    let mut total: usize = pieces.iter().map(|p| p.text.len() + 1).sum();
    let mut dropped: Vec<u32> = Vec::new();
    if total > VIEW_CEILING {
        let mut victims: Vec<(usize, usize, f32)> = pieces
            .iter()
            .enumerate()
            .map(|(i, p)| (i, lod_rank(p.item.lod), p.item.s))
            .collect();
        victims.sort_by(|a, b| a.1.cmp(&b.1).then(a.2.total_cmp(&b.2)));
        let mut remove: HashSet<usize> = HashSet::new();
        for (i, _, _) in victims {
            if total <= VIEW_CEILING {
                break;
            }
            total -= pieces[i].text.len() + 1;
            remove.insert(i);
            dropped.push(pieces[i].item.g);
        }
        let mut idx = 0;
        pieces.retain(|_| {
            let keep = !remove.contains(&idx);
            idx += 1;
            keep
        });
    }
    let mut stats = ViewStats::default();
    let mut body = String::new();
    let mut pending: Vec<Pending> = Vec::new();
    let (tails, absorbed) = group_one_liners(g, mem, &pieces);
    let mut group_end: HashMap<usize, usize> = HashMap::new();
    for (i, p) in pieces.iter().enumerate() {
        if p.seen {
            stats.seen += 1;
        } else {
            match p.item.lod {
                Lod::L3 => stats.l3 += 1,
                Lod::L2 => stats.l2 += 1,
                Lod::L1 => stats.l1 += 1,
                Lod::L0 => stats.l0 += 1,
            }
        }
        if let Some(first) = absorbed.get(&i) {
            if track {
                pending.push(Pending {
                    id: g.ids[p.item.g as usize],
                    lod: p.item.lod,
                    hash: g.node(p.item.g).h,
                    end: group_end.get(first).copied().unwrap_or(body.len()),
                });
            }
            continue;
        }
        let tail = tails.get(&i).map_or("", String::as_str);
        if track && !p.seen {
            pending.push(Pending {
                id: g.ids[p.item.g as usize],
                lod: if p.cut { Lod::L2 } else { p.item.lod },
                hash: g.node(p.item.g).h,
                end: body.len() + p.text.len() + tail.len() + 1,
            });
        }
        body.push_str(&p.text);
        body.push_str(tail);
        body.push('\n');
        if !tail.is_empty() {
            group_end.insert(i, body.len());
        }
    }
    let mut near: Vec<u32> = dropped;
    near.extend(sel.nearby.iter().map(|(gi, _)| *gi));
    near.truncate(MAX_LIST);
    let mut footer = String::new();
    if !near.is_empty() {
        let list: Vec<String> = near
            .iter()
            .map(|gi| {
                format!(
                    "{} {} {}",
                    name_of(g, *gi),
                    mem.handle(g.ids[*gi as usize]),
                    range(g, *gi)
                )
            })
            .collect();
        footer.push_str(&format!("nearby: {}\n", list.join(" · ")));
    }
    if !expand_hint.is_empty() && (!pieces.is_empty() || !near.is_empty()) {
        footer.push_str(expand_hint);
        footer.push('\n');
    }
    stats.nodes =
        u32::from(stats.l3) + u32::from(stats.l2) + u32::from(stats.l1) + u32::from(stats.l0);
    let head_len = body.len() + footer.len();
    let header = format!(
        "index · 3d · focus {} · {} nodes (L3 {}, L2 {}, L1 {}, L0 {}, seen {}) · {}\n",
        focus_label(g, sel),
        stats.nodes,
        stats.l3,
        stats.l2,
        stats.l1,
        stats.l0,
        stats.seen,
        tokens_label(head_len)
    );
    let text = format!("{header}{body}{footer}");
    stats.bytes = u32::try_from(text.len()).unwrap_or(u32::MAX);
    for p in &mut pending {
        p.end += header.len();
    }
    Ok((
        ViewText {
            text,
            stale: false,
            stats,
            more: None,
        },
        pending,
    ))
}

pub const DEFAULT_EXPAND_HINT: &str =
    "expand: query \"@handle\" or index.expand {\"node\":\"@handle\"}";

pub fn render_expand(
    repo: &Repo,
    gi: u32,
    lod: Lod,
    mem: &mut EpochMem,
    track: bool,
) -> Result<ViewText, RenderError> {
    let g = &repo.graph;
    let node = g.node(gi);
    let mut files = Files::new(repo);
    let it = Item {
        g: gi,
        lod,
        s: 1.0,
        cut: false,
        shown_end: node.el,
    };
    let text = if node.k == Kind::File && lod != Lod::L3 {
        outline(repo, gi, lod, mem)
    } else {
        let mut ev = Evidence {
            terms: &[],
            peeks_left: 0,
        };
        render_item(
            &mut files,
            mem,
            &it,
            SeenState::Fresh,
            true,
            true,
            0,
            &mut ev,
        )
    };
    if !files.stale.is_empty() {
        return Err(RenderError::Stale(files.stale));
    }
    let body = text.unwrap_or_default();
    let mut stats = ViewStats {
        nodes: 1,
        ..ViewStats::default()
    };
    match lod {
        Lod::L3 => stats.l3 = 1,
        Lod::L2 => stats.l2 = 1,
        Lod::L1 => stats.l1 = 1,
        Lod::L0 => stats.l0 = 1,
    }
    if track {
        mem.record(g.ids[gi as usize], lod, node.h);
    }
    let text = format!("{body}\n");
    stats.bytes = u32::try_from(text.len()).unwrap_or(u32::MAX);
    Ok(ViewText {
        text,
        stale: false,
        stats,
        more: None,
    })
}

fn outline(repo: &Repo, gi: u32, lod: Lod, mem: &mut EpochMem) -> Option<String> {
    let g = &repo.graph;
    let fi = g.nfile[gi as usize];
    let rec = &g.files[fi as usize];
    let mut out = format!("{} file {} lines\n", g.path(gi), rec.lines);
    for (i, n) in rec.nodes.iter().enumerate().skip(1) {
        if n.p != Some(0) {
            continue;
        }
        let child = g.global(fi, i as u32);
        let it = Item {
            g: child,
            lod: if lod == Lod::L0 { Lod::L0 } else { Lod::L1 },
            s: 1.0,
            cut: false,
            shown_end: n.el,
        };
        let h = mem.handle(g.ids[child as usize]);
        let loc = range(g, child);
        if it.lod == Lod::L0 {
            out.push_str(&format!(
                "L0 {h} {loc} {} {}\n",
                kind_word(g, child),
                name_of(g, child)
            ));
        } else {
            let doc = if n.doc.is_empty() {
                String::new()
            } else {
                format!(" — \"{}\"", short(&n.doc, 90))
            };
            out.push_str(&format!("L1 {h} {loc} {}{doc}\n", short(&n.sig, 170)));
        }
    }
    Some(out.trim_end().to_string())
}
