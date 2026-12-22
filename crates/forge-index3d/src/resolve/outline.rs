use std::collections::HashMap;

use super::{LinkStats, MAX_CANDIDATES, Run, Triple, edge_for, par_files, push_edges};
use crate::graph::{EdgeKind, F_METHOD, FileRec, Graph, Kind, Lang, RefKind};
use crate::lang::outline::Dialect;

fn family(d: Dialect) -> u8 {
    match d {
        Dialect::C | Dialect::Cpp => 1,
        Dialect::Java | Dialect::Kotlin => 2,
        Dialect::Go => 3,
        Dialect::CSharp => 4,
        Dialect::Php => 5,
        Dialect::Swift => 6,
        Dialect::Ruby => 7,
        Dialect::Sql => 8,
        Dialect::Shell => 9,
        Dialect::PowerShell => 10,
        Dialect::Proto => 11,
        Dialect::GraphQl => 12,
        Dialect::Css | Dialect::Scss => 13,
    }
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

fn normalize(dir: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for seg in rel.split('/') {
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

struct Cx<'g> {
    g: &'g Graph,
    family: Vec<u8>,
    by_base: HashMap<&'g str, Vec<u32>>,
    go_dirs: HashMap<&'g str, Vec<u32>>,
}

impl Cx<'_> {
    fn suffix_files(&self, rel: &str) -> Vec<u32> {
        let base = rel.rsplit('/').next().unwrap_or(rel);
        let tail = format!("/{rel}");
        self.by_base
            .get(base)
            .map(|v| {
                v.iter()
                    .copied()
                    .filter(|f| {
                        let path = &self.g.files[*f as usize].path;
                        path == rel || path.ends_with(&tail)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn import_targets(&self, rec: &FileRec, fam: u8, spec: &str) -> Vec<u32> {
        match fam {
            1 => {
                let near = normalize(dir_of(&rec.path), spec);
                match self.g.path_index.get(&near) {
                    Some(f) => vec![*f],
                    None => self.suffix_files(spec),
                }
            }
            2 => {
                let rel = spec.replace('.', "/");
                let mut hit = self.suffix_files(&format!("{rel}.java"));
                hit.extend(self.suffix_files(&format!("{rel}.kt")));
                hit
            }
            3 => {
                let segments: Vec<&str> = spec.split('/').collect();
                (0..segments.len().saturating_sub(1).max(1))
                    .find_map(|skip| self.go_dirs.get(segments[skip..].join("/").as_str()))
                    .cloned()
                    .unwrap_or_default()
            }
            7 => {
                let rel = format!("{spec}.rb");
                match self.g.path_index.get(&normalize(dir_of(&rec.path), &rel)) {
                    Some(f) => vec![*f],
                    None => self.suffix_files(&rel),
                }
            }
            _ => Vec::new(),
        }
    }
}

pub(super) fn links(g: &Graph, run: &mut Run) {
    if !run.wants(g, |lang| lang == Lang::Outline) {
        return;
    }
    let mut cx = Cx {
        g,
        family: Vec::with_capacity(g.files.len()),
        by_base: HashMap::new(),
        go_dirs: HashMap::new(),
    };
    for (fi, rec) in g.files.iter().enumerate() {
        let fam = match rec.lang {
            Lang::Outline => Dialect::of(&rec.path).map_or(0, family),
            _ => 0,
        };
        cx.family.push(fam);
        if fam != 0 {
            let base = rec.path.rsplit('/').next().unwrap_or(&rec.path);
            cx.by_base.entry(base).or_default().push(fi as u32);
        }
        if fam == 3 && !rec.path.ends_with("_test.go") {
            cx.go_dirs
                .entry(dir_of(&rec.path))
                .or_default()
                .push(fi as u32);
        }
    }
    let work = |lo: usize, hi: usize, out: &mut Vec<Triple>, stats: &mut LinkStats| {
        for (fi, rec) in g.files.iter().enumerate().take(hi).skip(lo) {
            let fam = cx.family[fi];
            if fam != 0 {
                link_file(&cx, fi as u32, fam, rec, out, stats);
            }
        }
    };
    par_files(work, run);
}

fn link_file(
    cx: &Cx<'_>,
    fi: u32,
    fam: u8,
    rec: &FileRec,
    out: &mut Vec<Triple>,
    stats: &mut LinkStats,
) {
    let g = cx.g;
    let file_node = g.global(fi, 0);
    for imp in &rec.imports {
        for t in cx
            .import_targets(rec, fam, &imp.p)
            .into_iter()
            .take(MAX_CANDIDATES)
        {
            out.push((
                file_node,
                g.global(t, 0),
                EdgeKind::Import,
                EdgeKind::Import.weight(),
            ));
        }
    }
    let same_family = |i: u32| cx.family[g.nfile[i as usize] as usize] == fam;
    for (i, node) in rec.nodes.iter().enumerate().skip(1) {
        if fam != 3 || node.ow.is_empty() || node.p != Some(0) {
            continue;
        }
        let dir = dir_of(&rec.path);
        let owner = g.by_name.get(&node.ow).and_then(|list| {
            list.iter().copied().find(|t| {
                same_family(*t) && g.node(*t).k == Kind::Type && dir_of(g.path(*t)) == dir
            })
        });
        if let Some(owner) = owner {
            out.push((
                owner,
                g.global(fi, i as u32),
                EdgeKind::Contains,
                EdgeKind::Contains.weight(),
            ));
        }
    }
    for r in &rec.refs {
        let from = g.global(fi, r.f);
        let kind = edge_for(r.k);
        let is_call = matches!(r.k, RefKind::Call | RefKind::Method);
        let mut cands: Vec<u32> = g
            .by_name
            .get(&*r.n)
            .map(|list| {
                list.iter()
                    .copied()
                    .filter(|i| *i != from && same_family(*i))
                    .filter(|i| {
                        let n = g.node(*i);
                        match r.k {
                            RefKind::Type | RefKind::Impl | RefKind::Ident => n.k == Kind::Type,
                            RefKind::Method => n.k == Kind::Fn,
                            _ => n.k != Kind::Module,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut exact = false;
        if !r.q.is_empty() {
            let owned: Vec<u32> = cands
                .iter()
                .copied()
                .filter(|i| *g.node(*i).ow == *r.q)
                .collect();
            if !owned.is_empty() {
                cands = owned;
                exact = true;
            }
        }
        if !exact {
            let here: Vec<u32> = cands
                .iter()
                .copied()
                .filter(|i| g.nfile[*i as usize] == fi)
                .filter(|i| r.k != RefKind::Method || g.node(*i).f & F_METHOD != 0)
                .collect();
            if !here.is_empty() {
                cands = here;
                exact = true;
            }
        }
        if cands.len() > MAX_CANDIDATES {
            let dir = dir_of(&rec.path);
            cands.retain(|i| dir_of(g.path(*i)) == dir);
        }
        if cands.is_empty() {
            stats.external += u64::from(is_call);
            continue;
        }
        if cands.len() > MAX_CANDIDATES {
            stats.dropped += u64::from(is_call);
            continue;
        }
        if is_call {
            if exact {
                stats.exact += 1;
            } else {
                stats.fallback += 1;
            }
        }
        push_edges(out, from, &cands, kind, 1.0 / cands.len() as f32);
    }
}
