use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

use forge_core::index::{Intent, Lod, ViewParams};

use crate::graph::{F_TEST, Kind, Lang};
use crate::lexical::{QUERY_STOP, is_section, query_tokens};
use crate::memory::EpochMem;
use crate::repo::Repo;
use crate::weights::Weights;

const MAX_NEARBY: usize = 8;
const GROUP_SEED_FLOOR: f32 = 0.5;
const SHORT_LINES: u32 = 14;
const SHORT_BUDGET_LINES: u32 = 120;
const TEST_SLOTS: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Item {
    pub g: u32,
    pub lod: Lod,
    pub s: f32,
    pub cut: bool,
    pub shown_end: u32,
}

#[derive(Debug, Default)]
pub struct Selection {
    pub items: Vec<Item>,
    pub nearby: Vec<(u32, f32)>,
    pub seeds: Vec<(u32, f32)>,
    pub explicit_files: HashSet<u32>,
    pub candidates: usize,
    pub top: Vec<(u32, [f32; 4])>,
    pub terms: Vec<String>,
}

#[derive(Debug, Default, Clone)]
pub struct QueryParts {
    pub files: Vec<String>,
    pub dirs: Vec<String>,
    pub symbols: Vec<String>,
    pub words: Vec<String>,
    pub wants_tests: bool,
}

const FILE_EXTS: [&str; 14] = [
    "rs", "ts", "tsx", "js", "jsx", "mjs", "py", "md", "toml", "json", "yaml", "yml", "css", "html",
];

fn trim_token(t: &str) -> &str {
    t.trim_matches(|c: char| {
        matches!(
            c,
            '`' | '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '<' | '>' | '*'
        )
    })
}

fn strip_line_suffix(t: &str) -> &str {
    if let Some((head, tail)) = t.rsplit_once(':')
        && !tail.is_empty()
        && tail.chars().all(|c| c.is_ascii_digit() || c == '-')
    {
        return head;
    }
    if let Some((head, tail)) = t.rsplit_once('#')
        && tail.starts_with('L')
    {
        return head;
    }
    t
}

fn trim_end_punct(t: &str) -> &str {
    t.trim_end_matches(['.', ':', '?', '!'])
}

pub fn parse_query(text: &str) -> QueryParts {
    let mut parts = QueryParts {
        words: query_tokens(text),
        ..QueryParts::default()
    };
    let lower = text.to_lowercase();
    parts.wants_tests = lower.split(|c: char| !c.is_alphanumeric()).any(|w| {
        matches!(
            w,
            "test" | "tests" | "testing" | "spec" | "specs" | "fixture"
        )
    });
    for raw in text.split_whitespace() {
        let quoted = raw
            .trim_start_matches(['(', '[', '"', '\''])
            .starts_with('`');
        let t = trim_end_punct(trim_token(raw));
        let t = strip_line_suffix(t);
        let t = trim_end_punct(t);
        if t.len() < 2 {
            continue;
        }
        let norm = t.replace('\\', "/");
        let norm = norm.trim_start_matches("./").to_string();
        let ext = norm.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
        let has_ext = ext
            .as_deref()
            .is_some_and(|e| FILE_EXTS.contains(&e) && !norm.ends_with('.'));
        if has_ext && !norm.contains("::") {
            parts.files.push(norm);
            continue;
        }
        if norm.contains('/') && !norm.contains("://") {
            parts.dirs.push(norm.trim_end_matches('/').to_string());
            continue;
        }
        if norm.contains("::") || norm.contains('.') {
            let cleaned: String = norm
                .chars()
                .filter(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '.' | '$'))
                .collect();
            if cleaned.len() >= 3 {
                parts.symbols.push(cleaned);
            }
            continue;
        }
        let ident = norm
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$');
        let plain = !norm.contains('_')
            && !norm.chars().skip(1).any(char::is_uppercase)
            && !norm.contains('$');
        let filler = plain && QUERY_STOP.contains(&norm.to_lowercase().as_str());
        let prose_word = plain && !quoted && norm.chars().next().is_some_and(char::is_uppercase);
        if ident && norm.len() >= 3 && !filler && !prose_word {
            parts.symbols.push(norm);
        }
    }
    parts.symbols.dedup();
    parts
}

fn suffix_match(path: &str, token: &str) -> bool {
    path == token
        || (path.len() > token.len()
            && path.ends_with(token)
            && path.as_bytes()[path.len() - token.len() - 1] == b'/')
}

fn add_seed(seeds: &mut HashMap<u32, f32>, g: u32, w: f32) {
    let e = seeds.entry(g).or_insert(0.0);
    if w > *e {
        *e = w;
    }
}

fn distinctive(sym: &str) -> bool {
    sym.contains('_')
        || sym.contains("::")
        || sym.contains('.')
        || sym.chars().skip(1).any(|c| c.is_uppercase())
        || sym.chars().next().is_some_and(|c| c.is_uppercase())
        || sym.len() >= 8
}

fn symbol_seeds(repo: &Repo, sym: &str, weight: f32, seeds: &mut HashMap<u32, f32>) {
    let g = &repo.graph;
    let (qual, last) = if let Some((q, l)) = sym.rsplit_once("::") {
        (Some(q.to_string()), l)
    } else if let Some((q, l)) = sym.rsplit_once('.') {
        (Some(q.to_string()), l)
    } else {
        (None, sym)
    };
    if last.is_empty() {
        return;
    }
    let Some(list) = g.by_name.get(last) else {
        return;
    };
    let matched: Vec<u32> = match &qual {
        Some(q) => {
            let full = format!("{q}::{last}").replace('.', "::");
            list.iter()
                .copied()
                .filter(|i| {
                    let nq = g.node(*i).q.replace('.', "::");
                    nq == full
                        || nq.ends_with(&format!("::{full}"))
                        || (nq.contains("::") && full.ends_with(&format!("::{nq}")))
                })
                .collect()
        }
        None => {
            if !distinctive(sym) {
                return;
            }
            list.clone()
        }
    };
    if matched.is_empty() || matched.len() > 24 {
        return;
    }
    let w = if matched.len() <= 3 {
        weight
    } else {
        weight * (3.0 / matched.len() as f32).max(GROUP_SEED_FLOOR)
    };
    for i in matched {
        if g.node(i).ow == "impl" && qual.is_none() {
            continue;
        }
        add_seed(seeds, i, w);
    }
}

fn file_seeds(
    repo: &Repo,
    parts: &QueryParts,
    seeds: &mut HashMap<u32, f32>,
    explicit: &mut HashSet<u32>,
) {
    let g = &repo.graph;
    for token in &parts.files {
        let hits: Vec<u32> = g
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| suffix_match(&f.path, token))
            .map(|(i, _)| g.global(i as u32, 0))
            .collect();
        if hits.is_empty() || hits.len() > 20 {
            continue;
        }
        let w = if hits.len() <= 3 {
            1.0
        } else {
            3.0 / hits.len() as f32
        };
        for h in hits {
            add_seed(seeds, h, w);
            explicit.insert(h);
        }
    }
    for token in &parts.dirs {
        let needle = format!("{token}/");
        let mut hits: Vec<u32> = g
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| f.path.starts_with(&needle) || f.path.contains(&format!("/{needle}")))
            .map(|(i, _)| g.global(i as u32, 0))
            .collect();
        if hits.is_empty() {
            continue;
        }
        let q = repo.lex.search(&parts.words, 2000);
        let score: HashMap<u32, f32> = q.into_iter().collect();
        hits.sort_by(|a, b| {
            score
                .get(b)
                .copied()
                .unwrap_or(0.0)
                .total_cmp(&score.get(a).copied().unwrap_or(0.0))
                .then(a.cmp(b))
        });
        for h in hits.into_iter().take(12) {
            add_seed(seeds, h, 0.5);
        }
    }
}

#[derive(PartialEq)]
struct Frontier(f32, u32, u8);

impl Eq for Frontier {}

impl PartialOrd for Frontier {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Frontier {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0).then(other.1.cmp(&self.1))
    }
}

fn spread(repo: &Repo, seeds: &HashMap<u32, f32>, w: &Weights) -> HashMap<u32, f32> {
    let g = &repo.graph;
    let mut best: HashMap<u32, f32> = HashMap::new();
    let mut heap = BinaryHeap::new();
    for (&s, &weight) in seeds {
        best.insert(s, weight);
        heap.push(Frontier(weight, s, 0));
    }
    while let Some(Frontier(score, node, hops)) = heap.pop() {
        if best.get(&node).is_some_and(|b| *b > score) {
            continue;
        }
        if hops >= w.max_hops {
            continue;
        }
        let edges = g.edges_of(node);
        let hub = if hops > 0 && edges.len() as f32 > w.hub_degree {
            (w.hub_degree / edges.len() as f32).sqrt()
        } else {
            1.0
        };
        for e in edges {
            let next = score * e.w * w.hop_decay * hub;
            if next < 0.02 {
                continue;
            }
            if best.get(&e.to).is_none_or(|b| next > *b) {
                best.insert(e.to, next);
                heap.push(Frontier(next, e.to, hops + 1));
            }
        }
    }
    best
}

pub fn lod_rank(l: Lod) -> usize {
    match l {
        Lod::L0 => 0,
        Lod::L1 => 1,
        Lod::L2 => 2,
        Lod::L3 => 3,
    }
}

fn lod_of(r: usize) -> Lod {
    match r {
        0 => Lod::L0,
        1 => Lod::L1,
        2 => Lod::L2,
        _ => Lod::L3,
    }
}

fn presets(w: &Weights, intent: Option<Intent>) -> (f32, f32, f32) {
    if let Some(i) = intent
        && let Some((_, p)) = w.presets.iter().find(|(k, _)| *k == i)
    {
        return (p[0], p[1], p[2]);
    }
    (w.x, w.y, w.z)
}

pub fn select(repo: &Repo, p: &ViewParams, w: &Weights, mem: &EpochMem) -> Selection {
    let g = &repo.graph;
    let (wx, wy, wz) = presets(w, p.intent);
    let parts = parse_query(p.query.as_str());
    let mut seeds: HashMap<u32, f32> = HashMap::new();
    let mut explicit: HashSet<u32> = HashSet::new();
    file_seeds(repo, &parts, &mut seeds, &mut explicit);
    for sym in &parts.symbols {
        symbol_seeds(repo, sym, 1.0, &mut seeds);
    }
    for entry in &p.focus {
        let fp = parse_query(entry);
        let before = seeds.len();
        file_seeds(repo, &fp, &mut seeds, &mut explicit);
        for sym in &fp.symbols {
            symbol_seeds(repo, sym, 1.0, &mut seeds);
        }
        if seeds.len() == before {
            let found = repo.lex.search(&fp.words, 3);
            for (gi, _) in found {
                add_seed(&mut seeds, gi, 0.8);
            }
        }
    }
    let mut query_words = parts.words.clone();
    for entry in &p.focus {
        for t in query_tokens(entry) {
            if !query_words.contains(&t) {
                query_words.push(t);
            }
        }
    }
    let hits = repo.lex.search(&query_words, usize::from(w.lex_pool));
    let max_bm25 = hits.first().map_or(1.0, |h| h.1.max(1e-6));
    for (gi, score) in hits
        .iter()
        .filter(|(gi, _)| g.node(*gi).k != Kind::File || g.file_of(*gi).lang == Lang::Text)
        .take(usize::from(w.lex_seeds))
    {
        add_seed(&mut seeds, *gi, 0.8 * score / max_bm25);
    }
    for id in &mem.last_focus {
        if let Some(gi) = g.find_id(*id) {
            add_seed(&mut seeds, gi, 0.3);
        }
    }
    let x = spread(repo, &seeds, w);
    let bm: HashMap<u32, f32> = hits.iter().map(|(i, s)| (*i, s / max_bm25)).collect();
    let mut cand: HashSet<u32> = x.keys().copied().collect();
    cand.extend(bm.keys().copied());
    let mut scored: Vec<(u32, f32)> = Vec::with_capacity(cand.len());
    let mut parts_of: HashMap<u32, [f32; 4]> = HashMap::new();
    for gi in cand {
        let node = g.node(gi);
        let xv = x.get(&gi).copied().unwrap_or(0.0);
        let yv = bm.get(&gi).copied().unwrap_or(0.0);
        let zv = repo.attn.z_file(g.path(gi)) + 0.25 * mem.session_score(g.ids[gi as usize]);
        let mut s = wx * xv + wy * yv + wz * zv.min(1.0);
        if xv == 0.0 && yv == 0.0 {
            continue;
        }
        if node.f & F_TEST != 0 && !parts.wants_tests {
            s *= w.test_penalty;
        }
        if node.ow == "impl" && node.k == Kind::Type {
            continue;
        }
        if is_section(g.file_of(gi), node) && !explicit.contains(&g.global(g.nfile[gi as usize], 0))
        {
            continue;
        }
        parts_of.insert(gi, [xv, yv, zv.min(1.0), s]);
        scored.push((gi, s));
    }
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let candidates = scored.len();
    let top: Vec<(u32, [f32; 4])> = scored
        .iter()
        .take(30)
        .filter_map(|(gi, _)| parts_of.get(gi).map(|p| (*gi, *p)))
        .collect();
    let mut count = [0u16; 4];
    let mut items: Vec<Item> = Vec::new();
    let mut rest: Vec<(u32, f32)> = Vec::new();
    let mut tests_placed = 0usize;
    for (gi, s) in scored {
        let node = g.node(gi);
        let code_file = node.k == Kind::File && g.file_of(gi).lang != Lang::Text;
        if code_file && !explicit.contains(&gi) {
            continue;
        }
        let crowding = node.f & F_TEST != 0
            && !parts.wants_tests
            && !explicit.contains(&g.global(g.nfile[gi as usize], 0));
        if crowding && tests_placed >= TEST_SLOTS {
            rest.push((gi, s));
            continue;
        }
        let mut want = if s >= w.tau[3] {
            3
        } else if s >= w.tau[2] {
            2
        } else if s >= w.tau[1] {
            1
        } else if s >= w.tau[0] {
            0
        } else {
            rest.push((gi, s));
            continue;
        };
        if code_file {
            want = want.min(1);
        }
        let mut placed = None;
        for r in (0..=want).rev() {
            if count[r] >= w.caps[r] {
                continue;
            }
            placed = Some(r);
            break;
        }
        match placed {
            Some(r) => {
                count[r] += 1;
                if crowding {
                    tests_placed += 1;
                }
                items.push(Item {
                    g: gi,
                    lod: lod_of(r),
                    s,
                    cut: false,
                    shown_end: node.el,
                });
            }
            None => rest.push((gi, s)),
        }
    }
    promote_short(repo, &mut items, w);
    merge_types(repo, &mut items, w);
    mark_cuts(repo, &mut items, w);
    add_one_liners(repo, &mut items, &rest, w, parts.wants_tests);
    for (gi, _) in repo
        .lex
        .search_sections(&query_words, usize::from(w.sections))
    {
        if items.iter().all(|i| i.g != gi) {
            items.push(Item {
                g: gi,
                lod: Lod::L0,
                s: 0.0,
                cut: false,
                shown_end: g.node(gi).el,
            });
        }
    }
    let items = subsume(repo, items);
    let chosen: HashSet<u32> = items.iter().map(|i| i.g).collect();
    let nearby: Vec<(u32, f32)> = rest
        .into_iter()
        .filter(|(gi, s)| {
            !chosen.contains(gi)
                && *s >= w.tau[0] * 0.5
                && g.node(*gi).k != Kind::File
                && g.node(*gi).ow != "impl"
                && (parts.wants_tests || g.node(*gi).f & F_TEST == 0)
        })
        .take(MAX_NEARBY)
        .collect();
    let mut seed_list: Vec<(u32, f32)> = seeds.into_iter().collect();
    seed_list.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    Selection {
        items,
        nearby,
        seeds: seed_list,
        explicit_files: explicit,
        candidates,
        top,
        terms: query_words,
    }
}

fn add_one_liners(
    repo: &Repo,
    items: &mut Vec<Item>,
    rest: &[(u32, f32)],
    w: &Weights,
    wants_tests: bool,
) {
    let g = &repo.graph;
    let floor = w.tau[0] * 0.5;
    let mut have: HashSet<u32> = items.iter().map(|i| i.g).collect();
    let files: HashSet<u32> = items.iter().map(|i| g.nfile[i.g as usize]).collect();
    let bodies: Vec<(u32, u32, u32)> = items
        .iter()
        .filter(|i| i.lod == Lod::L3)
        .map(|i| (g.nfile[i.g as usize], g.node(i.g).sl, i.shown_end))
        .collect();
    let open: Vec<(u32, f32)> = rest
        .iter()
        .copied()
        .filter(|(gi, s)| {
            let node = g.node(*gi);
            let file = g.nfile[*gi as usize];
            let inside_a_body = bodies
                .iter()
                .any(|(f, sl, end)| *f == file && *sl <= node.sl && node.el <= *end);
            *s >= floor
                && !inside_a_body
                && node.k != Kind::File
                && node.ow != "impl"
                && (wants_tests || node.f & F_TEST == 0)
        })
        .collect();
    let mut per_file: HashMap<u32, u16> = HashMap::new();
    let mut extra_left = w.extra;
    for pass in 0..2 {
        for (gi, s) in &open {
            if have.contains(gi) {
                continue;
            }
            let file = g.nfile[*gi as usize];
            if pass == 0 {
                let used = per_file.entry(file).or_insert(0);
                if !files.contains(&file) || *used >= w.siblings {
                    continue;
                }
                *used += 1;
            } else if extra_left == 0 {
                break;
            } else {
                extra_left -= 1;
            }
            have.insert(*gi);
            items.push(Item {
                g: *gi,
                lod: Lod::L0,
                s: *s,
                cut: false,
                shown_end: g.node(*gi).el,
            });
        }
    }
}

fn promote_short(repo: &Repo, items: &mut [Item], w: &Weights) {
    let g = &repo.graph;
    let mut order: Vec<usize> = (0..items.len())
        .filter(|&i| {
            let it = &items[i];
            let n = g.node(it.g);
            it.lod != Lod::L3
                && it.s >= w.tau[1]
                && matches!(n.k, Kind::Fn | Kind::Item | Kind::Type)
                && n.ow != "impl"
                && g.lines(it.g) <= SHORT_LINES
        })
        .collect();
    order.sort_by(|a, b| items[*b].s.total_cmp(&items[*a].s).then(a.cmp(b)));
    let mut budget = SHORT_BUDGET_LINES;
    for i in order {
        let lines = g.lines(items[i].g);
        if lines > budget {
            continue;
        }
        budget -= lines;
        items[i].lod = Lod::L3;
    }
}

fn merge_types(repo: &Repo, items: &mut [Item], w: &Weights) {
    let g = &repo.graph;
    let l3: HashSet<u32> = items
        .iter()
        .filter(|i| i.lod == Lod::L3)
        .map(|i| i.g)
        .collect();
    for it in items.iter_mut() {
        let node = g.node(it.g);
        if node.k != Kind::Type || it.lod == Lod::L3 || g.lines(it.g) > u32::from(w.cut_over) {
            continue;
        }
        let fi = g.nfile[it.g as usize];
        let local = g.local(it.g);
        let kids = g.files[fi as usize]
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.p == Some(local))
            .filter(|(i, _)| l3.contains(&g.global(fi, *i as u32)))
            .count();
        if kids >= 2 {
            it.lod = Lod::L3;
        }
    }
}

fn mark_cuts(repo: &Repo, items: &mut [Item], w: &Weights) {
    let g = &repo.graph;
    for it in items.iter_mut() {
        let node = g.node(it.g);
        if it.lod == Lod::L3 && node.k != Kind::File && g.lines(it.g) > u32::from(w.cut_over) {
            it.cut = true;
            it.shown_end = node.sl + u32::from(w.cut_head) - 1;
        } else {
            it.shown_end = node.el;
        }
    }
}

fn subsume(repo: &Repo, items: Vec<Item>) -> Vec<Item> {
    let g = &repo.graph;
    let l3: Vec<Item> = items
        .iter()
        .copied()
        .filter(|i| i.lod == Lod::L3 && g.node(i.g).k != Kind::File)
        .collect();
    items
        .into_iter()
        .filter(|it| {
            let node = g.node(it.g);
            let fi = g.nfile[it.g as usize];
            !l3.iter().any(|o| {
                if o.g == it.g || g.nfile[o.g as usize] != fi || node.k == Kind::File {
                    return false;
                }
                let on = g.node(o.g);
                let contains = on.sl <= node.sl && node.el <= o.shown_end;
                let identical = on.sl == node.sl && on.el == node.el;
                contains && (!identical || o.g < it.g)
            })
        })
        .collect()
}
