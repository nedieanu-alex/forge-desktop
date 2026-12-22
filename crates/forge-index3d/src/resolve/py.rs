use std::collections::HashMap;

use super::{LinkStats, MAX_CANDIDATES, Run, Triple, edge_for, par_files, push_edges};
use crate::graph::{EdgeKind, F_METHOD, FileRec, Graph, Kind, Lang, RawImport, RefKind};

struct PyCx<'g> {
    g: &'g Graph,
    top: Vec<HashMap<&'g str, Vec<u32>>>,
    suffixes: HashMap<String, Vec<u32>>,
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

fn join(dir: &str, rest: &str) -> String {
    match (dir.is_empty(), rest.is_empty()) {
        (true, _) => rest.to_string(),
        (_, true) => dir.to_string(),
        _ => format!("{dir}/{rest}"),
    }
}

fn module_suffixes(path: &str) -> impl Iterator<Item = &str> {
    let stem = path.rsplit_once('.').map_or(path, |(s, _)| s);
    let stem = stem.strip_suffix("/__init__").unwrap_or(stem);
    stem.match_indices('/').map(move |(i, _)| &stem[i + 1..])
}

fn build(g: &Graph) -> PyCx<'_> {
    let mut top = Vec::with_capacity(g.files.len());
    let mut suffixes: HashMap<String, Vec<u32>> = HashMap::new();
    for (fi, rec) in g.files.iter().enumerate() {
        let mut m: HashMap<&str, Vec<u32>> = HashMap::new();
        if rec.lang == Lang::Py {
            for (i, node) in rec.nodes.iter().enumerate().skip(1) {
                if node.p == Some(0) {
                    m.entry(node.n.as_str()).or_default().push(i as u32);
                }
            }
            for suffix in module_suffixes(&rec.path).filter(|s| s.contains('/')) {
                suffixes
                    .entry(suffix.to_string())
                    .or_default()
                    .push(fi as u32);
            }
        }
        top.push(m);
    }
    PyCx { g, top, suffixes }
}

impl PyCx<'_> {
    fn probe(&self, base: &str) -> Option<u32> {
        if base.is_empty() {
            return self.g.path_index.get("__init__.py").copied();
        }
        [".py", "/__init__.py", ".pyi"]
            .iter()
            .find_map(|ext| self.g.path_index.get(&format!("{base}{ext}")).copied())
    }

    fn module(&self, from: &str, spec: &str) -> Option<u32> {
        let rest = spec.trim_start_matches('.');
        let dots = spec.len() - rest.len();
        let rest = rest.replace('.', "/");
        let mut dir = dir_of(from);
        if dots > 0 {
            for _ in 1..dots {
                dir = dir_of(dir);
            }
            return self.probe(&join(dir, &rest));
        }
        loop {
            if let Some(f) = self.probe(&join(dir, &rest)) {
                return Some(f);
            }
            if dir.is_empty() {
                break;
            }
            dir = dir_of(dir);
        }
        if let Some(f) = self.probe(&join("src", &rest)) {
            return Some(f);
        }
        match self.suffixes.get(&rest).map(Vec::as_slice) {
            Some([only]) => Some(*only),
            _ => None,
        }
    }

    fn submodule(&self, from: &str, imp: &RawImport) -> Option<u32> {
        let joined = if imp.p.ends_with('.') {
            format!("{}{}", imp.p, imp.n)
        } else {
            format!("{}.{}", imp.p, imp.n)
        };
        self.module(from, &joined)
    }

    fn member(&self, file: u32, name: &str, depth: u32) -> Vec<u32> {
        if depth > 4 {
            return Vec::new();
        }
        if let Some(v) = self.top[file as usize].get(name) {
            return v.iter().map(|l| self.g.global(file, *l)).collect();
        }
        let rec = &self.g.files[file as usize];
        for imp in &rec.imports {
            if !imp.g && imp.l == name && imp.n != "*" {
                if let Some(t) = self.module(&rec.path, &imp.p) {
                    let found = self.member(t, &imp.n, depth + 1);
                    if !found.is_empty() {
                        return found;
                    }
                }
                if let Some(sub) = self.submodule(&rec.path, imp) {
                    return vec![self.g.global(sub, 0)];
                }
            }
        }
        for imp in rec.imports.iter().filter(|i| i.g) {
            if let Some(t) = self.module(&rec.path, &imp.p) {
                let found = self.member(t, name, depth + 1);
                if !found.is_empty() {
                    return found;
                }
            }
        }
        Vec::new()
    }

    fn methods(&self, class: u32, name: &str, depth: u32) -> Vec<u32> {
        if depth > 4 {
            return Vec::new();
        }
        let fi = self.g.nfile[class as usize];
        let rec = &self.g.files[fi as usize];
        let local = self.g.local(class);
        let own: Vec<u32> = rec
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.p == Some(local) && n.n == name)
            .map(|(i, _)| self.g.global(fi, i as u32))
            .collect();
        if !own.is_empty() {
            return own;
        }
        rec.refs
            .iter()
            .filter(|r| r.f == local && r.k == RefKind::Impl)
            .flat_map(|r| {
                self.named(rec, fi, &r.n)
                    .into_iter()
                    .filter(|b| *b != class)
                    .flat_map(|b| self.methods(b, name, depth + 1))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn named(&self, rec: &FileRec, fi: u32, name: &str) -> Vec<u32> {
        if let Some(v) = self.top[fi as usize].get(name) {
            return v.iter().map(|l| self.g.global(fi, *l)).collect();
        }
        for imp in &rec.imports {
            if !imp.g && imp.l == name && imp.n != "*" {
                if let Some(t) = self.module(&rec.path, &imp.p) {
                    let found = self.member(t, &imp.n, 0);
                    if !found.is_empty() {
                        return found;
                    }
                }
                if let Some(sub) = self.submodule(&rec.path, imp) {
                    return vec![self.g.global(sub, 0)];
                }
            }
        }
        for imp in rec.imports.iter().filter(|i| i.g) {
            if let Some(t) = self.module(&rec.path, &imp.p) {
                let found = self.member(t, name, 0);
                if !found.is_empty() {
                    return found;
                }
            }
        }
        Vec::new()
    }

    fn enclosing_class(&self, rec: &FileRec, local: u32) -> Option<u32> {
        let mut cur = local;
        for _ in 0..32 {
            let node = rec.nodes.get(cur as usize)?;
            if node.k == Kind::Type {
                return Some(cur);
            }
            cur = node.p?;
        }
        None
    }
}

pub(super) fn links(g: &Graph, run: &mut Run) {
    if !run.wants(g, |lang| lang == Lang::Py) {
        return;
    }
    let cx = build(g);
    let work = |lo: usize, hi: usize, out: &mut Vec<Triple>, stats: &mut LinkStats| {
        for (fi, rec) in g.files.iter().enumerate().take(hi).skip(lo) {
            if rec.lang != Lang::Py {
                continue;
            }
            link_file(&cx, fi as u32, rec, out, stats);
        }
    };
    par_files(work, run);
}

fn link_file(cx: &PyCx<'_>, fi: u32, rec: &FileRec, out: &mut Vec<Triple>, stats: &mut LinkStats) {
    let g = cx.g;
    let file_node = g.global(fi, 0);
    let mut modules: HashMap<&str, Option<u32>> = HashMap::new();
    let mut external: Vec<&str> = Vec::new();
    for imp in &rec.imports {
        let whole = imp.n == "*" || imp.g;
        let target = cx.module(&rec.path, &imp.p);
        let hit = match target {
            Some(t) if !whole => cx.member(t, &imp.n, 0),
            _ => Vec::new(),
        };
        let sub = if whole || !hit.is_empty() {
            None
        } else {
            cx.submodule(&rec.path, imp)
        };
        let file_target = sub.or(if hit.is_empty() { target } else { None });
        if imp.n == "*" {
            modules.insert(imp.l.as_str(), target);
        } else if sub.is_some() {
            modules.insert(imp.l.as_str(), sub);
        }
        if target.is_none() && sub.is_none() {
            external.push(imp.l.as_str());
        }
        if let Some(t) = file_target {
            out.push((
                file_node,
                g.global(t, 0),
                EdgeKind::Import,
                EdgeKind::Import.weight(),
            ));
        }
        push_edges(
            out,
            file_node,
            &hit[..hit.len().min(MAX_CANDIDATES)],
            EdgeKind::Import,
            1.0,
        );
    }
    for r in &rec.refs {
        let Some(node) = rec.nodes.get(r.f as usize) else {
            continue;
        };
        let from = g.global(fi, r.f);
        let kind = edge_for(r.k);
        let is_call = matches!(r.k, RefKind::Call | RefKind::Method);
        let mut foreign = false;
        let mut resolved: Vec<u32> = Vec::new();
        if r.q.is_empty() {
            if r.k != RefKind::Method {
                resolved = cx.named(rec, fi, &r.n);
                foreign = external.contains(&&*r.n);
            }
        } else if &*r.q == "self" || &*r.q == "super" {
            if let Some(class) = cx.enclosing_class(rec, r.f) {
                let class = g.global(fi, class);
                resolved = cx.methods(class, &r.n, 0);
                if &*r.q == "super" {
                    resolved.retain(|t| *t != from);
                }
            }
        } else if let Some(target) = modules.get(&*r.q) {
            match target {
                Some(t) => resolved = cx.member(*t, &r.n, 0),
                None => foreign = true,
            }
        } else {
            let head = r.q.split('.').next().unwrap_or("");
            foreign = external.contains(&head);
            for owner in cx.named(rec, fi, &r.q) {
                if g.node(owner).k == Kind::Type {
                    resolved.extend(cx.methods(owner, &r.n, 0));
                } else if g.node(owner).k == Kind::File {
                    resolved.extend(cx.member(g.nfile[owner as usize], &r.n, 0));
                }
            }
        }
        resolved.retain(|t| *t != from);
        let exact = !resolved.is_empty();
        if !exact {
            let allow = !foreign && r.k != RefKind::Ident && &*r.q != "self" && &*r.q != "super";
            let mut cands: Vec<u32> = if allow {
                g.by_name
                    .get(&*r.n)
                    .map(|list| {
                        list.iter()
                            .copied()
                            .filter(|i| g.file_of(*i).lang == Lang::Py && *i != from)
                            .filter(|i| {
                                let n = g.node(*i);
                                match r.k {
                                    RefKind::Method => n.k == Kind::Fn && n.f & F_METHOD != 0,
                                    RefKind::Type | RefKind::Impl => n.k == Kind::Type,
                                    _ => n.f & F_METHOD == 0,
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            if cands.len() > MAX_CANDIDATES {
                let dir = dir_of(&rec.path);
                cands.retain(|i| dir_of(g.path(*i)) == dir);
                if cands.is_empty() {
                    stats.dropped += u64::from(is_call);
                    continue;
                }
            }
            if cands.is_empty() || cands.len() > MAX_CANDIDATES {
                stats.external += u64::from(is_call);
                continue;
            }
            stats.fallback += u64::from(is_call);
            push_edges(out, from, &cands, kind, 1.0 / cands.len() as f32);
            continue;
        }
        if resolved.len() > MAX_CANDIDATES || node.k == Kind::Module {
            stats.dropped += u64::from(is_call);
            continue;
        }
        stats.exact += u64::from(is_call);
        push_edges(out, from, &resolved, kind, 1.0 / resolved.len() as f32);
    }
}
