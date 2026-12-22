use std::collections::HashMap;

use crate::graph::{FileRec, Graph, Kind, Lang, RawNode};
use crate::lang::ts::route_tokens;

const K1: f32 = 1.2;
const B: f32 = 0.6;
const PATH_WEIGHT: f32 = 0.25;
const Q_WEIGHT: f32 = 0.3;
const LIT_WEIGHT: f32 = 0.8;
const STOP: &[&str] = &[
    "the", "and", "for", "with", "from", "this", "that", "are", "was", "has", "have", "not", "but",
    "you", "your", "can", "all", "any", "its", "fn", "pub", "let", "mut", "self", "impl", "use",
    "mod", "ref", "str", "into", "out", "get", "set", "too", "one", "per", "via", "also", "rs",
    "ts", "js",
];

pub const QUERY_STOP: &[&str] = &[
    "where",
    "how",
    "what",
    "when",
    "why",
    "which",
    "does",
    "doing",
    "work",
    "works",
    "handled",
    "handle",
    "handling",
    "handles",
    "find",
    "show",
    "implement",
    "implemented",
    "implementation",
    "used",
    "using",
    "add",
    "fix",
    "bug",
    "change",
    "update",
    "make",
    "need",
    "want",
    "should",
    "would",
    "could",
    "please",
    "there",
    "their",
    "about",
    "code",
    "file",
    "function",
    "method",
    "class",
    "module",
    "who",
    "is",
];

pub fn split_ident(run: &str) -> Vec<String> {
    let chars: Vec<char> = run.chars().collect();
    let mut parts = Vec::new();
    let mut cur = String::new();
    for i in 0..chars.len() {
        let c = chars[i];
        if c == '_' || c == '-' {
            if !cur.is_empty() {
                parts.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if !cur.is_empty() && c.is_uppercase() {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if prev.is_lowercase() || prev.is_ascii_digit() || (prev.is_uppercase() && next_lower) {
                parts.push(std::mem::take(&mut cur));
            }
        }
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

pub fn stem(t: &str) -> String {
    if t.len() > 4 && t.ends_with("ies") {
        return format!("{}y", &t[..t.len() - 3]);
    }
    if t.len() > 3
        && t.ends_with('s')
        && !t.ends_with("ss")
        && !t.ends_with("us")
        && !t.ends_with("is")
    {
        return t[..t.len() - 1].to_string();
    }
    t.to_string()
}

pub fn tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for run in s.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-')) {
        if run.len() < 2 {
            continue;
        }
        let parts = split_ident(run);
        for p in &parts {
            if p.chars().count() >= 2 && !STOP.contains(&p.as_str()) {
                out.push(stem(p));
            }
        }
        if parts.len() > 1 {
            let whole: String = parts.concat();
            if whole.chars().count() >= 3 {
                out.push(stem(&whole));
            }
        }
    }
    out
}

pub fn query_tokens(s: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for run in s.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-')) {
        let lower = run.to_lowercase();
        if QUERY_STOP.contains(&lower.as_str()) {
            continue;
        }
        for t in tokens(run) {
            if !QUERY_STOP.contains(&t.as_str()) && seen.insert(t.clone()) {
                out.push(t);
            }
        }
    }
    out
}

#[derive(Debug, Default)]
struct Corpus {
    postings: Vec<Vec<(u32, f32)>>,
    docs: usize,
    avg: f32,
}

#[derive(Debug)]
struct Placed {
    path: String,
    h: u64,
    base: u32,
    len: u32,
}

#[derive(Debug, Default)]
pub struct Lexical {
    terms: HashMap<String, u32>,
    code: Corpus,
    sections: Corpus,
    dl: Vec<f32>,
    placed: Vec<Placed>,
}

const GONE: u32 = u32::MAX;

pub fn is_section(rec: &FileRec, node: &RawNode) -> bool {
    rec.lang == Lang::Text && node.k != Kind::File
}

fn add(field: &[String], weight: f32, acc: &mut Vec<(u32, f32)>, terms: &mut HashMap<String, u32>) {
    for t in field {
        let id = match terms.get(t.as_str()) {
            Some(id) => *id,
            None => {
                let id = terms.len() as u32;
                terms.insert(t.clone(), id);
                id
            }
        };
        acc.push((id, weight));
    }
}

fn file_docs(rec: &FileRec, terms: &mut HashMap<String, u32>) -> Vec<Vec<(u32, f32)>> {
    let mut path_tokens = tokens(&rec.path);
    for r in route_tokens(&rec.path) {
        path_tokens.extend(tokens(&r));
    }
    let mut acc: Vec<(u32, f32)> = Vec::new();
    let mut docs = Vec::with_capacity(rec.nodes.len());
    for node in &rec.nodes {
        acc.clear();
        add(&tokens(&node.n), 3.0, &mut acc, terms);
        add(&tokens(&node.q), Q_WEIGHT, &mut acc, terms);
        if !node.sig.is_empty() {
            add(&tokens(&node.sig), 1.5, &mut acc, terms);
        }
        if !node.doc.is_empty() {
            add(&tokens(&node.doc), 1.0, &mut acc, terms);
        }
        if !node.ids.is_empty() {
            let weight = if node.k == Kind::File { 0.8 } else { 0.5 };
            add(&tokens(&node.ids), weight, &mut acc, terms);
        }
        if !node.lit.is_empty() {
            add(&tokens(&node.lit), LIT_WEIGHT, &mut acc, terms);
        }
        let path_weight = if node.k == Kind::File {
            1.0
        } else {
            PATH_WEIGHT
        };
        add(&path_tokens, path_weight, &mut acc, terms);
        acc.sort_unstable_by_key(|a| a.0);
        let mut merged: Vec<(u32, f32)> = Vec::with_capacity(acc.len());
        for (t, w) in acc.iter() {
            match merged.last_mut() {
                Some(last) if last.0 == *t => last.1 += *w,
                _ => merged.push((*t, *w)),
            }
        }
        docs.push(merged);
    }
    docs
}

impl Corpus {
    fn keep(&mut self, moved: &[u32]) {
        for list in &mut self.postings {
            list.retain_mut(|e| {
                e.0 = moved.get(e.0 as usize).copied().unwrap_or(GONE);
                e.0 != GONE
            });
        }
    }

    fn settle(&mut self, mut touched: Vec<u32>) {
        touched.sort_unstable();
        touched.dedup();
        for t in touched {
            let list = &mut self.postings[t as usize];
            list.sort_unstable_by_key(|e| e.0);
            list.shrink_to_fit();
        }
    }

    fn search(&self, ids: &[u32], dl: &[f32]) -> HashMap<u32, (f32, u16)> {
        let mut scores: HashMap<u32, (f32, u16)> = HashMap::new();
        for id in ids {
            let Some(list) = self.postings.get(*id as usize) else {
                continue;
            };
            let df = list.len() as f32;
            let idf = (1.0 + (self.docs as f32 - df + 0.5) / (df + 0.5)).ln();
            for (doc, tf) in list {
                let dl = dl[*doc as usize];
                let norm = tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * dl / self.avg));
                let slot = scores.entry(*doc).or_insert((0.0, 0));
                slot.0 += idf * norm;
                slot.1 += 1;
            }
        }
        scores
    }
}

fn ranked(mut out: Vec<(u32, f32)>, limit: usize) -> Vec<(u32, f32)> {
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    out.truncate(limit);
    out
}

impl Lexical {
    pub fn build(g: &Graph) -> Self {
        Self::rebuild(Lexical::default(), g)
    }

    pub fn rebuild(prev: Lexical, g: &Graph) -> Self {
        let mut lex = prev;
        let old_dl = std::mem::take(&mut lex.dl);
        let old: HashMap<String, Placed> = std::mem::take(&mut lex.placed)
            .into_iter()
            .map(|p| (p.path.clone(), p))
            .collect();
        let mut moved = vec![GONE; old_dl.len()];
        let mut dl = vec![0.0; g.node_count()];
        let mut fresh = Vec::new();
        for (fi, rec) in g.files.iter().enumerate() {
            let base = g.base[fi];
            let len = rec.nodes.len() as u32;
            match old.get(&rec.path) {
                Some(p) if p.h == rec.h && p.len == len => {
                    for i in 0..len {
                        moved[(p.base + i) as usize] = base + i;
                        dl[(base + i) as usize] = old_dl[(p.base + i) as usize];
                    }
                }
                _ => fresh.push(fi),
            }
            lex.placed.push(Placed {
                path: rec.path.clone(),
                h: rec.h,
                base,
                len,
            });
        }
        lex.code.keep(&moved);
        lex.sections.keep(&moved);
        let mut code_terms = Vec::new();
        let mut section_terms = Vec::new();
        for fi in fresh {
            let rec = &g.files[fi];
            let docs = file_docs(rec, &mut lex.terms);
            lex.code.postings.resize_with(lex.terms.len(), Vec::new);
            lex.sections.postings.resize_with(lex.terms.len(), Vec::new);
            for (i, (node, doc)) in rec.nodes.iter().zip(docs).enumerate() {
                let gi = g.base[fi] + i as u32;
                let (corpus, touched) = if is_section(rec, node) {
                    (&mut lex.sections, &mut section_terms)
                } else {
                    (&mut lex.code, &mut code_terms)
                };
                for (t, w) in doc {
                    dl[gi as usize] += w;
                    corpus.postings[t as usize].push((gi, w));
                    touched.push(t);
                }
            }
        }
        lex.code.settle(code_terms);
        lex.sections.settle(section_terms);
        let mut sums = [(0.0f32, 0usize); 2];
        for (fi, rec) in g.files.iter().enumerate() {
            for (i, node) in rec.nodes.iter().enumerate() {
                let slot = &mut sums[usize::from(is_section(rec, node))];
                slot.0 += dl[g.base[fi] as usize + i];
                slot.1 += 1;
            }
        }
        for (corpus, (sum, docs)) in [&mut lex.code, &mut lex.sections].into_iter().zip(sums) {
            corpus.docs = docs;
            corpus.avg = if docs == 0 {
                1.0
            } else {
                (sum / docs as f32).max(1.0)
            };
        }
        lex.dl = dl;
        lex
    }

    fn ids(&self, query: &[String]) -> Vec<u32> {
        query
            .iter()
            .filter_map(|t| self.terms.get(t).copied())
            .collect()
    }

    pub fn search(&self, query: &[String], limit: usize) -> Vec<(u32, f32)> {
        let found = self.code.search(&self.ids(query), &self.dl);
        ranked(found.into_iter().map(|(d, s)| (d, s.0)).collect(), limit)
    }

    pub fn search_sections(&self, query: &[String], limit: usize) -> Vec<(u32, f32)> {
        let need = query.len().min(2) as u16;
        let found = self.sections.search(&self.ids(query), &self.dl);
        ranked(
            found
                .into_iter()
                .filter(|(_, s)| s.1 >= need)
                .map(|(d, s)| (d, s.0))
                .collect(),
            limit,
        )
    }

    pub fn term_count(&self) -> usize {
        self.terms.len()
    }

    pub fn est_bytes(&self) -> u64 {
        let postings: usize = [&self.code, &self.sections]
            .iter()
            .flat_map(|c| c.postings.iter())
            .map(|p| p.len() * 8 + 24)
            .sum();
        let terms: usize = self.terms.keys().map(|k| k.len() + 40).sum();
        let placed: usize = self.placed.iter().map(|p| p.path.len() + 40).sum();
        (postings + terms + placed + self.dl.len() * 4) as u64
    }
}
