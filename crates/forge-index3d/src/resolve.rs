use std::collections::{HashMap, HashSet};

use crate::graph::{
    Edge, EdgeKind, F_DEFAULT, F_EXPORTED, F_METHOD, FileRec, Graph, Kind, Lang, RefKind, fnv,
    node_id,
};
use crate::lang::strip_generics;

mod incremental;
mod outline;
mod py;

pub use incremental::LinkCache;
use incremental::Run;

const MAX_CANDIDATES: usize = 8;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkStats {
    pub exact: u64,
    pub fallback: u64,
    pub dropped: u64,
    pub external: u64,
}

type Triple = (u32, u32, EdgeKind, f32);

pub fn link(files: Vec<FileRec>) -> (Graph, LinkStats) {
    let (g, stats, _) = relink(files, None);
    (g, stats)
}

pub fn relink(
    mut files: Vec<FileRec>,
    prev: Option<(&Graph, LinkCache)>,
) -> (Graph, LinkStats, LinkCache) {
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let mut g = Graph::default();
    let mut total = 0u32;
    for rec in &files {
        g.base.push(total);
        total += rec.nodes.len() as u32;
    }
    g.base.push(total);
    g.nfile = Vec::with_capacity(total as usize);
    for (fi, rec) in files.iter().enumerate() {
        g.path_index.insert(rec.path.clone(), fi as u32);
        let mut counts: HashMap<&str, u16> = HashMap::new();
        for (i, node) in rec.nodes.iter().enumerate() {
            g.nfile.push(fi as u32);
            let ord = if i == 0 {
                1
            } else {
                let c = counts.entry(node.q.as_str()).or_insert(0);
                *c = c.saturating_add(1);
                *c
            };
            g.ord.push(ord);
            g.ids.push(node_id(&rec.path, &node.q, node.k, ord));
        }
    }
    g.files = files;
    for (idx, id) in g.ids.iter().enumerate() {
        g.id_index.insert(*id, idx as u32);
    }
    for idx in 0..total {
        let node = g.node(idx);
        if node.k != Kind::File {
            let name = node.n.clone();
            g.by_name.entry(name).or_default().push(idx);
        }
    }
    let mut triples: Vec<Triple> = Vec::new();
    for fi in 0..g.files.len() as u32 {
        for (i, node) in g.files[fi as usize].nodes.iter().enumerate().skip(1) {
            if let Some(p) = node.p {
                triples.push((
                    g.global(fi, p),
                    g.global(fi, i as u32),
                    EdgeKind::Contains,
                    EdgeKind::Contains.weight(),
                ));
            }
        }
    }
    let (mut cache, mut run) = incremental::prepare(prev, &g);
    rust_links(&g, &mut run);
    ts_links(&g, &mut run);
    py::links(&g, &mut run);
    outline::links(&g, &mut run);
    let stats = incremental::finish(&mut cache, run, &mut triples);
    build_csr(&mut g, triples);
    g.unresolved = stats.dropped + stats.external;
    (g, stats, cache)
}

fn sort_by_source(n: usize, triples: &[Triple]) -> Vec<Triple> {
    let mut start = vec![0usize; n + 1];
    for t in triples.iter().filter(|t| t.0 != t.1) {
        start[t.0 as usize + 1] += 1;
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut out = vec![(0, 0, EdgeKind::Contains, 0.0); start[n]];
    let mut cursor = start.clone();
    for t in triples.iter().filter(|t| t.0 != t.1) {
        out[cursor[t.0 as usize]] = *t;
        cursor[t.0 as usize] += 1;
    }
    for i in 0..n {
        out[start[i]..start[i + 1]].sort_unstable_by(|a, b| {
            (a.1, a.2 as u8)
                .cmp(&(b.1, b.2 as u8))
                .then(b.3.total_cmp(&a.3))
        });
    }
    out.dedup_by(|b, a| a.0 == b.0 && a.1 == b.1 && a.2 == b.2);
    out
}

fn build_csr(g: &mut Graph, triples: Vec<Triple>) {
    let n = g.node_count();
    let triples = sort_by_source(n, &triples);
    let mut counts = vec![0u32; n + 1];
    for t in &triples {
        counts[t.0 as usize] += 1;
        counts[t.1 as usize] += 1;
    }
    let mut off = vec![0u32; n + 1];
    for i in 0..n {
        off[i + 1] = off[i] + counts[i];
    }
    let mut cursor = off.clone();
    let blank = Edge {
        to: 0,
        kind: EdgeKind::Contains,
        out: true,
        w: 0.0,
    };
    let mut edges = vec![blank; off[n] as usize];
    for (from, to, kind, w) in triples {
        let a = cursor[from as usize] as usize;
        edges[a] = Edge {
            to,
            kind,
            out: true,
            w,
        };
        cursor[from as usize] += 1;
        let b = cursor[to as usize] as usize;
        edges[b] = Edge {
            to: from,
            kind,
            out: false,
            w,
        };
        cursor[to as usize] += 1;
    }
    g.off = off;
    g.edges = edges;
}

fn edge_for(kind: RefKind) -> EdgeKind {
    match kind {
        RefKind::Call | RefKind::Method | RefKind::Macro => EdgeKind::Call,
        RefKind::Jsx => EdgeKind::Jsx,
        RefKind::Type | RefKind::Ident => EdgeKind::TypeUse,
        RefKind::Impl => EdgeKind::Implements,
    }
}

struct RustFile {
    krate: String,
    segs: Vec<String>,
}

fn crate_registry(g: &Graph) -> Vec<(String, String)> {
    let mut crates: Vec<(String, String)> = g
        .files
        .iter()
        .filter(|f| f.path.ends_with("Cargo.toml") && !f.meta.is_empty())
        .map(|f| {
            let dir = f.path.trim_end_matches("Cargo.toml").to_string();
            (dir, f.meta.replace('-', "_"))
        })
        .collect();
    crates.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
    crates
}

fn rust_file_module(path: &str, crates: &[(String, String)]) -> RustFile {
    let found = crates
        .iter()
        .find(|(dir, _)| path.starts_with(dir.as_str()));
    let (dir_len, pkg) = match found {
        Some((dir, name)) => (dir.len(), name.clone()),
        None => (0, "crate".to_string()),
    };
    let rel = &path[dir_len..];
    let strip = |s: &str| -> Vec<String> {
        let s = s.strip_suffix(".rs").unwrap_or(s);
        let mut segs: Vec<String> = s.split('/').map(str::to_string).collect();
        if segs.last().is_some_and(|l| l == "mod") {
            segs.pop();
        }
        segs
    };
    if let Some(rest) = rel.strip_prefix("src/") {
        if rest == "lib.rs" || rest == "main.rs" {
            return RustFile {
                krate: pkg,
                segs: Vec::new(),
            };
        }
        if let Some(bin) = rest.strip_prefix("bin/") {
            let mut segs = strip(bin);
            let first = segs.remove(0);
            return RustFile { krate: first, segs };
        }
        return RustFile {
            krate: pkg,
            segs: strip(rest),
        };
    }
    for kind in ["tests", "benches", "examples"] {
        if let Some(rest) = rel.strip_prefix(&format!("{kind}/")) {
            let mut segs = strip(rest);
            if segs.len() > 1 {
                return RustFile {
                    krate: format!("{pkg}@{kind}"),
                    segs,
                };
            }
            segs.clear();
            return RustFile {
                krate: format!("{pkg}@{}", rest.trim_end_matches(".rs")),
                segs,
            };
        }
    }
    if found.is_none() {
        return RustFile {
            krate: pkg,
            segs: strip(rel),
        };
    }
    RustFile {
        krate: format!("{pkg}@{}", rel.trim_end_matches(".rs")),
        segs: Vec::new(),
    }
}

struct RustCx<'g> {
    g: &'g Graph,
    files: Vec<Option<RustFile>>,
    crate_names: HashSet<String>,
    defs: Keyed,
    aliases: HashMap<String, Vec<String>>,
    globs: HashMap<String, Vec<String>>,
    bindings: HashMap<String, HashMap<String, Vec<String>>>,
    by_owner: Keyed,
}

#[derive(Default)]
struct Keyed(Vec<(u64, u32)>);

impl Keyed {
    fn settle(&mut self) {
        self.0.sort_by_key(|e| e.0);
    }

    fn get(&self, key: u64) -> Vec<u32> {
        let lo = self.0.partition_point(|e| e.0 < key);
        self.0[lo..]
            .iter()
            .take_while(|e| e.0 == key)
            .map(|e| e.1)
            .collect()
    }
}

fn owner_key(owner: &str, name: &str) -> u64 {
    fnv(format!("{owner}\0{name}").as_bytes())
}

fn join(parts: &[String]) -> String {
    parts.join("::")
}

fn module_of(file: &RustFile, mp: &str) -> Vec<String> {
    let mut m = vec![file.krate.clone()];
    m.extend(file.segs.iter().cloned());
    if !mp.is_empty() {
        m.extend(mp.split("::").map(str::to_string));
    }
    m
}

fn normalize_use(path: &str, m: &[String], crate_names: &HashSet<String>) -> Vec<String> {
    let segs: Vec<&str> = path.split("::").filter(|s| !s.is_empty()).collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    let mut base: Option<Vec<String>> = None;
    while i < segs.len() {
        match segs[i] {
            "crate" if i == 0 => base = Some(vec![m[0].clone()]),
            "self" if i == 0 => base = Some(m.to_vec()),
            "super" => {
                let mut cur = base.take().unwrap_or_else(|| m.to_vec());
                if cur.len() > 1 {
                    cur.pop();
                }
                base = Some(cur);
            }
            _ => break,
        }
        i += 1;
    }
    let mut result = base.unwrap_or_default();
    let had_base = !result.is_empty();
    for s in &segs[i..] {
        out.push((*s).to_string());
    }
    if !had_base
        && let Some(first) = out.first_mut()
        && crate_names.contains(&first.replace('-', "_"))
    {
        *first = first.replace('-', "_");
    }
    result.extend(out);
    result
}

fn build_rust(g: &Graph) -> RustCx<'_> {
    let crates = crate_registry(g);
    let mut cx = RustCx {
        g,
        files: Vec::with_capacity(g.files.len()),
        crate_names: crates.iter().map(|c| c.1.clone()).collect(),
        defs: Keyed::default(),
        aliases: HashMap::new(),
        globs: HashMap::new(),
        bindings: HashMap::new(),
        by_owner: Keyed::default(),
    };
    for rec in &g.files {
        cx.files.push(if rec.lang == Lang::Rust {
            Some(rust_file_module(&rec.path, &crates))
        } else {
            None
        });
    }
    cx.crate_names
        .extend(cx.files.iter().flatten().map(|f| f.krate.clone()));
    let rust: Vec<usize> = (0..g.files.len())
        .filter(|fi| cx.files[*fi].is_some())
        .collect();
    let mut tables = par_map(&rust, |fi| {
        cx.files[fi]
            .as_ref()
            .map(|rf| rust_tables(g, fi as u32, rf, &cx.crate_names))
    });
    tables.sort_unstable_by_key(|t| t.0);
    for (_, t) in tables {
        let Some(t) = t else {
            continue;
        };
        cx.defs.0.extend(t.defs);
        cx.by_owner.0.extend(t.owned);
        for (module, cands) in t.globs {
            let entry = cx.globs.entry(module).or_default();
            for c in cands {
                if !entry.contains(&c) {
                    entry.push(c);
                }
            }
        }
        for (key, cands) in t.aliases {
            cx.aliases.entry(key).or_default().extend(cands);
        }
        for (module, label, cands) in t.bindings {
            cx.bindings
                .entry(module)
                .or_default()
                .entry(label)
                .or_default()
                .extend(cands);
        }
    }
    cx.defs.settle();
    cx.by_owner.settle();
    cx
}

#[derive(Default)]
struct RustTables {
    defs: Vec<(u64, u32)>,
    owned: Vec<(u64, u32)>,
    globs: Vec<(String, Vec<String>)>,
    aliases: Vec<(String, Vec<String>)>,
    bindings: Vec<(String, String, Vec<String>)>,
}

fn rust_tables(g: &Graph, fi: u32, rf: &RustFile, crate_names: &HashSet<String>) -> RustTables {
    let rec = &g.files[fi as usize];
    let mut out = RustTables::default();
    let base_s = join(&module_of(rf, ""));
    out.defs.push((fnv(base_s.as_bytes()), g.global(fi, 0)));
    for (i, node) in rec.nodes.iter().enumerate().skip(1) {
        if node.ow == "impl" {
            continue;
        }
        let gi = g.global(fi, i as u32);
        let key = format!("{base_s}::{}", node.q);
        out.defs.push((fnv(key.as_bytes()), gi));
        if node.k == Kind::Fn && !node.ow.is_empty() {
            out.owned.push((owner_key(&node.ow, &node.n), gi));
        }
    }
    for imp in &rec.imports {
        let m = module_of(rf, &imp.s);
        let ms = join(&m);
        let target = normalize_use(&imp.p, &m, crate_names);
        let mut cands = vec![join(&target)];
        if !imp.p.starts_with("crate") && !imp.p.starts_with("self") && !imp.p.starts_with("super")
        {
            let mut rel = m.clone();
            rel.extend(imp.p.split("::").map(str::to_string));
            cands.push(join(&rel));
        }
        if imp.g {
            out.globs.push((ms, cands));
            continue;
        }
        if imp.l.is_empty() {
            continue;
        }
        if imp.x {
            out.aliases
                .push((format!("{ms}::{}", imp.l), cands.clone()));
        }
        out.bindings.push((ms, imp.l.clone(), cands));
    }
    out
}

impl RustCx<'_> {
    fn lookup(&self, cand: &str, depth: u32) -> Vec<u32> {
        if depth > 5 {
            return Vec::new();
        }
        let found = self.defs.get(fnv(cand.as_bytes()));
        if !found.is_empty() {
            return found;
        }
        if let Some(targets) = self.aliases.get(cand) {
            for t in targets {
                if t != cand {
                    let r = self.lookup(t, depth + 1);
                    if !r.is_empty() {
                        return r;
                    }
                }
            }
        }
        let Some((parent, last)) = cand.rsplit_once("::") else {
            return Vec::new();
        };
        if let Some(globs) = self.globs.get(parent) {
            for gl in globs {
                if gl != parent {
                    let r = self.lookup(&format!("{gl}::{last}"), depth + 1);
                    if !r.is_empty() {
                        return r;
                    }
                }
            }
        }
        let segs: Vec<&str> = cand.split("::").collect();
        for i in (1..segs.len().saturating_sub(1)).rev() {
            let prefix = segs[..=i].join("::");
            if let Some(targets) = self.aliases.get(&prefix) {
                let rest = segs[i + 1..].join("::");
                for t in targets {
                    if *t != prefix {
                        let r = self.lookup(&format!("{t}::{rest}"), depth + 1);
                        if !r.is_empty() {
                            return r;
                        }
                    }
                }
            }
        }
        let parents = self.lookup(parent, depth + 1);
        let types: Vec<u32> = parents
            .into_iter()
            .filter(|p| self.g.node(*p).k == Kind::Type)
            .collect();
        if types.is_empty() {
            return Vec::new();
        }
        let mut methods = Vec::new();
        for t in &types {
            let name = &self.g.node(*t).n;
            methods.extend(self.by_owner.get(owner_key(name, last)));
        }
        if methods.is_empty() { types } else { methods }
    }

    fn resolve_path(&self, segs: &[String], m: &[String]) -> Vec<u32> {
        if segs.is_empty() {
            return Vec::new();
        }
        let ms = join(m);
        let first = segs[0].as_str();
        let rest = &segs[1..];
        let mut cands: Vec<String> = Vec::new();
        let push_rest = |base: &str, cands: &mut Vec<String>| {
            let mut s = base.to_string();
            for r in rest {
                s.push_str("::");
                s.push_str(r);
            }
            cands.push(s);
        };
        match first {
            "crate" => {
                let mut v = vec![m[0].clone()];
                v.extend(rest.iter().cloned());
                cands.push(join(&v));
            }
            "self" | "super" => {
                let mut v = normalize_use(&segs.join("::"), m, &self.crate_names);
                v.shrink_to_fit();
                cands.push(join(&v));
            }
            _ => {
                if let Some(b) = self.bindings.get(&ms).and_then(|b| b.get(first)) {
                    for t in b {
                        push_rest(t, &mut cands);
                    }
                }
                push_rest(&format!("{ms}::{first}"), &mut cands);
                if let Some(globs) = self.globs.get(&ms) {
                    for gl in globs {
                        push_rest(&format!("{gl}::{first}"), &mut cands);
                    }
                }
                if self.crate_names.contains(first) {
                    cands.push(segs.join("::"));
                }
            }
        }
        for c in cands {
            let r = self.lookup(&c, 0);
            if !r.is_empty() {
                return r;
            }
        }
        Vec::new()
    }
}

fn split_q(q: &str) -> Vec<String> {
    if q.is_empty() {
        return Vec::new();
    }
    let clean = if q.contains('<') {
        strip_generics(q)
    } else {
        q.to_string()
    };
    clean
        .split("::")
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn push_edges(out: &mut Vec<Triple>, from: u32, targets: &[u32], kind: EdgeKind, factor: f32) {
    for t in targets {
        out.push((from, *t, kind, kind.weight() * factor));
    }
}

fn rust_links(g: &Graph, run: &mut Run) {
    if !run.wants(g, |lang| lang == Lang::Rust) {
        return;
    }
    let cx = build_rust(g);
    let macros: HashMap<&str, Vec<u32>> = {
        let mut m: HashMap<&str, Vec<u32>> = HashMap::new();
        for (name, list) in &g.by_name {
            for idx in list {
                let node = g.node(*idx);
                if node.k == Kind::Item
                    && node.sig.starts_with("macro_rules")
                    && g.file_of(*idx).lang == Lang::Rust
                {
                    m.entry(name.as_str()).or_default().push(*idx);
                }
            }
        }
        m
    };
    let work = |lo: usize, hi: usize, out: &mut Vec<Triple>, stats: &mut LinkStats| {
        for (fi, rec) in g.files.iter().enumerate().take(hi).skip(lo) {
            let Some(rf) = &cx.files[fi] else {
                continue;
            };
            let fi = fi as u32;
            let file_node = g.global(fi, 0);
            for imp in &rec.imports {
                if imp.g || imp.l.is_empty() {
                    continue;
                }
                let m = module_of(rf, &imp.s);
                let target = normalize_use(&imp.p, &m, &cx.crate_names);
                let mut hit = cx.lookup(&join(&target), 0);
                if hit.is_empty() && !imp.p.starts_with("crate") {
                    let mut rel = m.clone();
                    rel.extend(imp.p.split("::").map(str::to_string));
                    hit = cx.lookup(&join(&rel), 0);
                }
                hit.truncate(MAX_CANDIDATES);
                push_edges(out, file_node, &hit, EdgeKind::Import, 1.0);
            }
            let mut impl_targets: HashMap<u32, Vec<u32>> = HashMap::new();
            for r in &rec.refs {
                let from_local = r.f;
                let Some(node) = rec.nodes.get(from_local as usize) else {
                    continue;
                };
                let from = g.global(fi, from_local);
                let m = module_of(rf, &node.mp);
                let kind = edge_for(r.k);
                let is_call = matches!(r.k, RefKind::Call | RefKind::Method);
                let mut segs = split_q(&r.q);
                let mut resolved: Vec<u32> = Vec::new();
                let mut exact = false;
                match r.k {
                    RefKind::Method => {
                        if &*r.q == "self" && !node.ow.is_empty() && node.ow != "impl" {
                            resolved = cx.by_owner.get(owner_key(&node.ow, &r.n));
                            exact = !resolved.is_empty();
                        }
                        if resolved.is_empty()
                            && &*r.q == "self"
                            && let Some(owner) = enclosing_owner(rec, from_local)
                        {
                            resolved = cx.by_owner.get(owner_key(&owner, &r.n));
                            exact = !resolved.is_empty();
                        }
                    }
                    RefKind::Macro => {
                        segs.push(r.n.to_string());
                        resolved = cx.resolve_path(&segs, &m);
                        exact = !resolved.is_empty();
                        if resolved.is_empty()
                            && let Some(v) = macros.get(&*r.n)
                        {
                            resolved = v.clone();
                        }
                    }
                    _ => {
                        if &*r.n == "Self" {
                            if let Some(owner) = enclosing_owner(rec, from_local)
                                && let Some(v) = g.by_name.get(&owner)
                            {
                                resolved = v
                                    .iter()
                                    .copied()
                                    .filter(|i| {
                                        g.node(*i).k == Kind::Type && g.node(*i).ow != "impl"
                                    })
                                    .collect();
                                exact = !resolved.is_empty();
                            }
                        } else {
                            let first_is_self = segs.first().is_some_and(|s| s == "Self");
                            if first_is_self && segs.len() == 1 {
                                if let Some(owner) = enclosing_owner(rec, from_local) {
                                    resolved = cx.by_owner.get(owner_key(&owner, &r.n));
                                    exact = !resolved.is_empty();
                                }
                            } else {
                                segs.push(r.n.to_string());
                                resolved = cx.resolve_path(&segs, &m);
                                exact = !resolved.is_empty();
                            }
                        }
                    }
                }
                if exact && resolved.len() > 1 {
                    let inherent: Vec<u32> = resolved
                        .iter()
                        .copied()
                        .filter(|i| !in_trait_impl(g, *i))
                        .collect();
                    if !inherent.is_empty() && inherent.len() < resolved.len() {
                        resolved = inherent;
                    }
                    let others: Vec<u32> =
                        resolved.iter().copied().filter(|i| *i != from).collect();
                    if !others.is_empty() {
                        resolved = others;
                    }
                }
                if resolved.is_empty() {
                    let allow_global = !matches!(r.k, RefKind::Ident)
                        && !(r.k == RefKind::Call && !r.q.is_empty());
                    let pool = if allow_global {
                        g.by_name.get(&*r.n)
                    } else {
                        None
                    };
                    let want = |idx: u32| {
                        let n = g.node(idx);
                        if g.file_of(idx).lang != Lang::Rust || n.ow == "impl" {
                            return false;
                        }
                        match r.k {
                            RefKind::Method => n.k == Kind::Fn && n.f & F_METHOD != 0,
                            RefKind::Call => n.k == Kind::Fn || n.k == Kind::Item,
                            RefKind::Type | RefKind::Impl => n.k == Kind::Type,
                            _ => true,
                        }
                    };
                    let mut cands: Vec<u32> = pool
                        .map(|p| p.iter().copied().filter(|i| want(*i)).collect())
                        .unwrap_or_default();
                    if cands.len() > MAX_CANDIDATES {
                        let krate = rf.krate.as_str();
                        let same: Vec<u32> = cands
                            .iter()
                            .copied()
                            .filter(|i| {
                                cx.files[g.nfile[*i as usize] as usize]
                                    .as_ref()
                                    .is_some_and(|f| f.krate == krate)
                            })
                            .collect();
                        if !same.is_empty() && same.len() <= MAX_CANDIDATES {
                            cands = same;
                        }
                    }
                    if cands.is_empty() {
                        if is_call {
                            stats.external += 1;
                        }
                        continue;
                    }
                    if cands.len() > MAX_CANDIDATES {
                        if is_call {
                            stats.dropped += 1;
                        }
                        continue;
                    }
                    let factor = 1.0 / cands.len() as f32;
                    if is_call {
                        stats.fallback += 1;
                    }
                    push_edges(out, from, &cands, kind, factor);
                    continue;
                }
                if resolved.len() > MAX_CANDIDATES {
                    if is_call {
                        stats.dropped += 1;
                    }
                    continue;
                }
                if exact && is_call {
                    stats.exact += 1;
                }
                let factor = 1.0 / resolved.len() as f32;
                push_edges(out, from, &resolved, kind, factor);
                if node.ow == "impl" && matches!(r.k, RefKind::Type | RefKind::Impl) {
                    let entry = impl_targets.entry(from).or_default();
                    if r.k == RefKind::Type {
                        entry.extend(resolved.iter().copied());
                    }
                }
            }
            for (impl_idx, types) in impl_targets {
                let impl_local = g.local(impl_idx);
                let traits: Vec<u32> = rec
                    .refs
                    .iter()
                    .filter(|r| r.f == impl_local && r.k == RefKind::Impl)
                    .flat_map(|r| {
                        let mut segs = split_q(&r.q);
                        segs.push(r.n.to_string());
                        let m = module_of(rf, &rec.nodes[impl_local as usize].mp);
                        cx.resolve_path(&segs, &m)
                    })
                    .collect();
                let children: Vec<u32> = rec
                    .nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.p == Some(impl_local))
                    .map(|(i, _)| g.global(fi, i as u32))
                    .collect();
                for t in &types {
                    if g.node(*t).k != Kind::Type {
                        continue;
                    }
                    for tr in &traits {
                        out.push((*t, *tr, EdgeKind::Implements, EdgeKind::Implements.weight()));
                    }
                    for c in &children {
                        out.push((*t, *c, EdgeKind::Contains, EdgeKind::Contains.weight()));
                    }
                }
            }
        }
    };
    par_files(work, run);
}

fn par_map<T: Send>(items: &[usize], f: impl Fn(usize) -> T + Sync) -> Vec<(usize, T)> {
    const CHUNK: usize = 16;
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(8);
    if threads <= 1 || items.len() <= CHUNK {
        return items.iter().map(|i| (*i, f(*i))).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let lo = next.fetch_add(CHUNK, std::sync::atomic::Ordering::Relaxed);
                        if lo >= items.len() {
                            break;
                        }
                        let chunk = &items[lo..(lo + CHUNK).min(items.len())];
                        done.extend(chunk.iter().map(|i| (*i, f(*i))));
                    }
                    done
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().ok())
            .flatten()
            .collect()
    })
}

fn par_files(work: impl Fn(usize, usize, &mut Vec<Triple>, &mut LinkStats) + Sync, run: &mut Run) {
    let files: Vec<usize> = (0..run.todo.len()).filter(|i| run.todo[*i]).collect();
    let results = par_map(&files, |fi| {
        let mut out = Vec::new();
        let mut stats = LinkStats::default();
        work(fi, fi + 1, &mut out, &mut stats);
        (out, stats)
    });
    for (fi, (out, stats)) in results {
        run.found[fi].extend(out);
        let total = &mut run.stats[fi];
        total.exact += stats.exact;
        total.fallback += stats.fallback;
        total.dropped += stats.dropped;
        total.external += stats.external;
    }
}

fn in_trait_impl(g: &Graph, gi: u32) -> bool {
    let Some(parent) = g.node(gi).p else {
        return false;
    };
    g.node(g.global(g.nfile[gi as usize], parent))
        .q
        .contains(" for ")
}

fn enclosing_owner(rec: &FileRec, local: u32) -> Option<String> {
    let mut cur = Some(local);
    let mut guard = 0;
    while let Some(i) = cur {
        let node = rec.nodes.get(i as usize)?;
        if !node.ow.is_empty() && node.ow != "impl" {
            return Some(node.ow.clone());
        }
        if node.k == Kind::Type && node.ow == "impl" {
            return Some(node.n.clone());
        }
        cur = node.p;
        guard += 1;
        if guard > 64 {
            break;
        }
    }
    None
}

struct TsConfig {
    dir: String,
    base: Option<String>,
    paths: Vec<(String, Vec<String>)>,
}

struct TsCx<'g> {
    g: &'g Graph,
    configs: Vec<TsConfig>,
    top: Vec<HashMap<&'g str, Vec<u32>>>,
}

fn is_ts(lang: Lang) -> bool {
    matches!(lang, Lang::Ts | Lang::Tsx | Lang::Js | Lang::Sfc)
}

fn normalize_rel(dir: &str, spec: &str) -> String {
    let mut parts: Vec<&str> = if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    for seg in spec.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn build_ts(g: &Graph) -> TsCx<'_> {
    let mut configs = Vec::new();
    for rec in &g.files {
        let name = rec.path.rsplit('/').next().unwrap_or("");
        if rec.meta.is_empty() || !(name.starts_with("tsconfig") || name.starts_with("jsconfig")) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&rec.meta) else {
            continue;
        };
        let dir = rec.path.rsplit_once('/').map_or("", |(d, _)| d).to_string();
        let base = v["baseUrl"].as_str().map(|b| normalize_rel(&dir, b));
        let mut paths = Vec::new();
        if let Some(obj) = v["paths"].as_object() {
            for (pat, targets) in obj {
                let list: Vec<String> = targets
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|t| t.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                paths.push((pat.clone(), list));
            }
        }
        configs.push(TsConfig { dir, base, paths });
    }
    configs.sort_by_key(|a| std::cmp::Reverse(a.dir.len()));
    let mut top = Vec::with_capacity(g.files.len());
    for rec in &g.files {
        let mut m: HashMap<&str, Vec<u32>> = HashMap::new();
        if is_ts(rec.lang) {
            for (i, node) in rec.nodes.iter().enumerate().skip(1) {
                if node.mp.is_empty() && node.ow.is_empty() && node.p == Some(0) {
                    m.entry(node.n.as_str()).or_default().push(i as u32);
                }
            }
        }
        top.push(m);
    }
    TsCx { g, configs, top }
}

const TS_EXT: [&str; 6] = [".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs"];

impl TsCx<'_> {
    fn probe(&self, base: &str) -> Option<u32> {
        let idx = &self.g.path_index;
        if let Some(f) = idx.get(base)
            && is_ts(self.g.files[*f as usize].lang)
        {
            return Some(*f);
        }
        let stem = base
            .strip_suffix(".js")
            .or_else(|| base.strip_suffix(".jsx"))
            .or_else(|| base.strip_suffix(".mjs"));
        if let Some(stem) = stem {
            for ext in [".ts", ".tsx"] {
                if let Some(f) = idx.get(&format!("{stem}{ext}")) {
                    return Some(*f);
                }
            }
        }
        for ext in TS_EXT {
            if let Some(f) = idx.get(&format!("{base}{ext}")) {
                return Some(*f);
            }
        }
        for ext in TS_EXT {
            if let Some(f) = idx.get(&format!("{base}/index{ext}")) {
                return Some(*f);
            }
        }
        None
    }

    fn resolve_spec(&self, from_path: &str, spec: &str) -> Option<u32> {
        let dir = from_path.rsplit_once('/').map_or("", |(d, _)| d);
        if spec.starts_with("./") || spec.starts_with("../") || spec == "." || spec == ".." {
            return self.probe(&normalize_rel(dir, spec));
        }
        for cfg in &self.configs {
            let inside = cfg.dir.is_empty() || from_path.starts_with(&format!("{}/", cfg.dir));
            if !inside {
                continue;
            }
            for (pat, targets) in &cfg.paths {
                let matched = match pat.split_once('*') {
                    Some((pre, post)) => {
                        if spec.len() >= pre.len() + post.len()
                            && spec.starts_with(pre)
                            && spec.ends_with(post)
                        {
                            Some(&spec[pre.len()..spec.len() - post.len()])
                        } else {
                            None
                        }
                    }
                    None => (spec == pat).then_some(""),
                };
                let Some(star) = matched else {
                    continue;
                };
                for t in targets {
                    let sub = t.replace('*', star);
                    let root = cfg.base.as_deref().unwrap_or(&cfg.dir);
                    if let Some(f) = self.probe(&normalize_rel(root, &sub)) {
                        return Some(f);
                    }
                }
            }
            if let Some(base) = &cfg.base
                && let Some(f) = self.probe(&normalize_rel(base, spec))
            {
                return Some(f);
            }
        }
        None
    }

    fn export_lookup(&self, file: u32, name: &str, depth: u32) -> Vec<u32> {
        if depth > 4 {
            return Vec::new();
        }
        let rec = &self.g.files[file as usize];
        for imp in &rec.imports {
            if !imp.x || imp.g || imp.l != name {
                continue;
            }
            if imp.p.is_empty() {
                if let Some(v) = self.top[file as usize].get(imp.n.as_str()) {
                    return v.iter().map(|l| self.g.global(file, *l)).collect();
                }
            } else if let Some(target) = self.resolve_spec(&rec.path, &imp.p) {
                let r = self.export_lookup(target, &imp.n, depth + 1);
                if !r.is_empty() {
                    return r;
                }
            }
        }
        if name == "default" {
            for (i, node) in rec.nodes.iter().enumerate().skip(1) {
                if node.f & F_DEFAULT != 0 {
                    return vec![self.g.global(file, i as u32)];
                }
            }
        }
        if let Some(v) = self.top[file as usize].get(name) {
            let exported: Vec<u32> = v
                .iter()
                .filter(|l| rec.nodes[**l as usize].f & F_EXPORTED != 0)
                .copied()
                .collect();
            let pick = if exported.is_empty() {
                v.clone()
            } else {
                exported
            };
            return pick.iter().map(|l| self.g.global(file, *l)).collect();
        }
        for imp in &rec.imports {
            if imp.x
                && imp.g
                && let Some(target) = self.resolve_spec(&rec.path, &imp.p)
            {
                let r = self.export_lookup(target, name, depth + 1);
                if !r.is_empty() {
                    return r;
                }
            }
        }
        Vec::new()
    }
}

fn ts_links(g: &Graph, run: &mut Run) {
    if !run.wants(g, is_ts) {
        return;
    }
    let cx = build_ts(g);
    let work = |lo: usize, hi: usize, out: &mut Vec<Triple>, stats: &mut LinkStats| {
        for (fi, rec) in g.files.iter().enumerate().take(hi).skip(lo) {
            if !is_ts(rec.lang) {
                continue;
            }
            let fi = fi as u32;
            let file_node = g.global(fi, 0);
            let mut bindings: HashMap<&str, (Option<u32>, &str)> = HashMap::new();
            for imp in &rec.imports {
                if imp.x || imp.g || imp.l.is_empty() {
                    continue;
                }
                let target = cx.resolve_spec(&rec.path, &imp.p);
                bindings.insert(imp.l.as_str(), (target, imp.n.as_str()));
                if let Some(t) = target {
                    let hit = if imp.n == "*" {
                        Vec::new()
                    } else {
                        cx.export_lookup(t, &imp.n, 0)
                    };
                    if hit.is_empty() {
                        out.push((
                            file_node,
                            g.global(t, 0),
                            EdgeKind::Import,
                            EdgeKind::Import.weight(),
                        ));
                    } else {
                        push_edges(
                            out,
                            file_node,
                            &hit[..hit.len().min(MAX_CANDIDATES)],
                            EdgeKind::Import,
                            1.0,
                        );
                    }
                }
            }
            for imp in &rec.imports {
                if imp.x
                    && imp.g
                    && let Some(t) = cx.resolve_spec(&rec.path, &imp.p)
                {
                    out.push((
                        file_node,
                        g.global(t, 0),
                        EdgeKind::Import,
                        EdgeKind::Import.weight(),
                    ));
                }
            }
            for r in &rec.refs {
                let Some(node) = rec.nodes.get(r.f as usize) else {
                    continue;
                };
                let from = g.global(fi, r.f);
                let kind = edge_for(r.k);
                let is_call = matches!(r.k, RefKind::Call | RefKind::Method);
                let mut resolved: Vec<u32> = Vec::new();
                let mut exact = false;
                let want = |idx: u32| -> bool {
                    let n = g.node(idx);
                    match r.k {
                        RefKind::Call => matches!(n.k, Kind::Fn | Kind::Type | Kind::Item),
                        RefKind::Jsx => matches!(n.k, Kind::Fn | Kind::Type | Kind::Item),
                        RefKind::Type | RefKind::Impl => n.k == Kind::Type,
                        RefKind::Method => n.k == Kind::Fn,
                        _ => true,
                    }
                };
                if r.k == RefKind::Method && r.q.is_empty() {
                } else if r.q.is_empty() {
                    if let Some(v) = cx.top[fi as usize].get(&*r.n) {
                        resolved = v
                            .iter()
                            .map(|l| g.global(fi, *l))
                            .filter(|i| want(*i))
                            .collect();
                        exact = !resolved.is_empty();
                    }
                    if resolved.is_empty()
                        && let Some((Some(t), name)) = bindings.get(&*r.n)
                    {
                        resolved = cx
                            .export_lookup(*t, name, 0)
                            .into_iter()
                            .filter(|i| want(*i))
                            .collect();
                        exact = !resolved.is_empty();
                    }
                } else if &*r.q == "this" {
                    if !node.ow.is_empty() {
                        let want_q = format!("{}.{}", node.ow, r.n);
                        resolved = rec
                            .nodes
                            .iter()
                            .enumerate()
                            .filter(|(_, n)| n.q == want_q)
                            .map(|(i, _)| g.global(fi, i as u32))
                            .collect();
                        exact = !resolved.is_empty();
                    }
                } else {
                    let head = r.q.split('.').next().unwrap_or("");
                    if let Some((target, imported)) = bindings.get(head).copied()
                        && let Some(t) = target
                    {
                        if imported == "*" {
                            resolved = cx.export_lookup(t, &r.n, 0);
                        } else {
                            let classes = cx.export_lookup(t, imported, 0);
                            let class_name = classes.first().map(|c| g.node(*c).q.clone());
                            if let Some(cq) = class_name {
                                let member = format!("{cq}.{}", r.n);
                                let tf = g.files.get(g.nfile[classes[0] as usize] as usize);
                                if let Some(tf) = tf {
                                    let tfi = g.nfile[classes[0] as usize];
                                    resolved = tf
                                        .nodes
                                        .iter()
                                        .enumerate()
                                        .filter(|(_, n)| n.q == member)
                                        .map(|(i, _)| g.global(tfi, i as u32))
                                        .collect();
                                }
                            }
                        }
                        exact = !resolved.is_empty();
                    } else if let Some(v) = cx.top[fi as usize].get(head) {
                        let member = format!("{head}.{}", r.n);
                        resolved = v
                            .iter()
                            .flat_map(|_| {
                                rec.nodes
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, n)| n.q == member)
                                    .map(|(i, _)| g.global(fi, i as u32))
                            })
                            .collect();
                        exact = !resolved.is_empty();
                    }
                }
                if resolved.is_empty() {
                    let allow_global = r.k != RefKind::Ident && &*r.q != "this";
                    let mut cands: Vec<u32> = if allow_global {
                        g.by_name
                            .get(&*r.n)
                            .map(|p| {
                                p.iter()
                                    .copied()
                                    .filter(|i| is_ts(g.file_of(*i).lang) && want(*i))
                                    .filter(|i| {
                                        r.k != RefKind::Method || g.node(*i).f & F_METHOD != 0
                                    })
                                    .collect()
                            })
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    if cands.len() > MAX_CANDIDATES {
                        let dir = rec.path.rsplit_once('/').map_or("", |(d, _)| d);
                        let near: Vec<u32> = cands
                            .iter()
                            .copied()
                            .filter(|i| g.path(*i).starts_with(dir))
                            .collect();
                        if !near.is_empty() && near.len() <= MAX_CANDIDATES {
                            cands = near;
                        }
                    }
                    if cands.is_empty() {
                        if is_call {
                            stats.external += 1;
                        }
                        continue;
                    }
                    if cands.len() > MAX_CANDIDATES {
                        if is_call {
                            stats.dropped += 1;
                        }
                        continue;
                    }
                    if is_call {
                        stats.fallback += 1;
                    }
                    push_edges(out, from, &cands, kind, 1.0 / cands.len() as f32);
                    continue;
                }
                if resolved.len() > MAX_CANDIDATES {
                    if is_call {
                        stats.dropped += 1;
                    }
                    continue;
                }
                if exact && is_call {
                    stats.exact += 1;
                }
                push_edges(out, from, &resolved, kind, 1.0 / resolved.len() as f32);
            }
        }
    };
    par_files(work, run);
}
