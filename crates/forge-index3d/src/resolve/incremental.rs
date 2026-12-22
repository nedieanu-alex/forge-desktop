use std::collections::{HashMap, HashSet};

use super::{LinkStats, MAX_CANDIDATES, Triple};
use crate::graph::{EdgeKind, F_DEFAULT, FileRec, Graph, Lang, RefKind, fnv};

const FROM_BITS: u32 = 26;
const KINDS: [EdgeKind; 6] = [
    EdgeKind::Contains,
    EdgeKind::Call,
    EdgeKind::Import,
    EdgeKind::TypeUse,
    EdgeKind::Implements,
    EdgeKind::Jsx,
];

pub(super) struct Run {
    pub(super) todo: Vec<bool>,
    pub(super) found: Vec<Vec<Triple>>,
    pub(super) stats: Vec<LinkStats>,
}

impl Run {
    pub(super) fn new(todo: Vec<bool>) -> Run {
        let n = todo.len();
        Run {
            todo,
            found: vec![Vec::new(); n],
            stats: vec![LinkStats::default(); n],
        }
    }

    pub(super) fn wants(&self, g: &Graph, lang: impl Fn(Lang) -> bool) -> bool {
        g.files
            .iter()
            .zip(&self.todo)
            .any(|(f, todo)| *todo && lang(f.lang))
    }
}

#[derive(Clone, Copy)]
struct Packed {
    from: u32,
    to: u32,
}

impl Packed {
    fn new((from, to, kind, w): Triple) -> Option<Packed> {
        let n = (1..=MAX_CANDIDATES as u32)
            .find(|n| (kind.weight() * (1.0 / *n as f32)).to_bits() == w.to_bits())?;
        (from < 1 << FROM_BITS).then_some(Packed {
            from: from | (kind as u32) << FROM_BITS | (n - 1) << (FROM_BITS + 3),
            to,
        })
    }

    fn source(self) -> u32 {
        self.from & ((1 << FROM_BITS) - 1)
    }

    fn triple(self) -> Triple {
        let kind = KINDS[((self.from >> FROM_BITS) & 7) as usize % KINDS.len()];
        let n = (self.from >> (FROM_BITS + 3)) + 1;
        (
            self.source(),
            self.to,
            kind,
            kind.weight() * (1.0 / n as f32),
        )
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
struct Name {
    name: u64,
    print: u64,
    default: bool,
}

#[derive(Default)]
struct Summary {
    path: u64,
    h: u64,
    global: u64,
    names: Vec<Name>,
    imports: Vec<(u64, u64, u64)>,
    mentions: Box<[u64]>,
}

#[derive(Default)]
struct FileLinks {
    summary: Summary,
    edges: Box<[Packed]>,
    stale: bool,
    stats: LinkStats,
}

#[derive(Default)]
pub struct LinkCache {
    files: Vec<FileLinks>,
    pub relinked: u32,
}

impl LinkCache {
    pub fn est_bytes(&self) -> u64 {
        self.files
            .iter()
            .map(|f| {
                120 + f.edges.len() * std::mem::size_of::<Packed>()
                    + f.summary.mentions.len() * 8
                    + f.summary.names.len() * std::mem::size_of::<Name>()
                    + f.summary.imports.len() * 24
            })
            .sum::<usize>() as u64
    }
}

fn mix(h: u64, part: &[u8]) -> u64 {
    (h.rotate_left(23) ^ fnv(part)).wrapping_mul(0x0100_0000_01b3)
}

fn hash_of(parts: &[&str]) -> u64 {
    parts.iter().fold(0, |h, p| mix(h, p.as_bytes()))
}

fn segments(path: &str) -> impl Iterator<Item = &str> {
    path.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .filter(|s| !s.is_empty())
}

fn summarize(rec: &FileRec) -> Summary {
    let mut names: HashMap<u64, Name> = HashMap::new();
    let mut mentions: Vec<u64> = Vec::new();
    for node in rec.nodes.iter().skip(1) {
        let parent = node
            .p
            .and_then(|p| rec.nodes.get(p as usize))
            .map_or("", |p| p.q.as_str());
        let macro_rules = if node.sig.starts_with("macro_rules") {
            "!"
        } else {
            ""
        };
        let entry = names.entry(fnv(node.n.as_bytes())).or_default();
        entry.name = fnv(node.n.as_bytes());
        entry.print = mix(
            mix(
                entry.print,
                &[node.k.code(), node.f, u8::from(node.p == Some(0))],
            ),
            &hash_of(&[&node.q, &node.ow, &node.mp, parent, macro_rules]).to_le_bytes(),
        );
        entry.default |= node.f & F_DEFAULT != 0;
        if !node.ow.is_empty() {
            mentions.push(fnv(node.ow.as_bytes()));
        }
        if node.ow == "impl" {
            mentions.push(fnv(node.n.as_bytes()));
        }
    }
    let mut global = hash_of(&[&rec.meta]);
    global = mix(global, &[rec.lang as u8]);
    let mut imports = Vec::new();
    for imp in &rec.imports {
        let flags = if imp.x { "x" } else { "" };
        let sig = hash_of(&[&imp.s, &imp.l, &imp.p, &imp.n, flags]);
        if imp.g {
            global = mix(global, &sig.to_le_bytes());
        }
        let imported = if imp.n.is_empty() {
            segments(&imp.p).last().unwrap_or("")
        } else {
            imp.n.as_str()
        };
        imports.push((sig, fnv(imported.as_bytes()), fnv(imp.l.as_bytes())));
        let parts = [imp.l.as_str(), imp.n.as_str()];
        mentions.extend(
            parts
                .into_iter()
                .chain(segments(&imp.p))
                .map(|s| fnv(s.as_bytes())),
        );
    }
    for r in &rec.refs {
        mentions.push(fnv(r.n.as_bytes()));
        mentions.extend(segments(&r.q).map(|s| fnv(s.as_bytes())));
        if rec.lang == Lang::Py
            && r.k == RefKind::Impl
            && let Some(class) = rec.nodes.get(r.f as usize)
        {
            let sig = hash_of(&[&class.q, &r.q, &r.n]);
            imports.push((sig, fnv(r.n.as_bytes()), fnv(class.n.as_bytes())));
        }
    }
    mentions.sort_unstable();
    mentions.dedup();
    let mut names: Vec<Name> = names.into_values().collect();
    names.sort_unstable_by_key(|n| n.name);
    imports.sort_unstable();
    Summary {
        path: fnv(rec.path.as_bytes()),
        h: rec.h,
        global,
        names,
        imports,
        mentions: mentions.into_boxed_slice(),
    }
}

fn differences(old: &Summary, new: &Summary, out: &mut HashSet<u64>) {
    let before: HashMap<u64, &Name> = old.names.iter().map(|n| (n.name, n)).collect();
    let after: HashMap<u64, &Name> = new.names.iter().map(|n| (n.name, n)).collect();
    for name in old.names.iter().chain(&new.names) {
        let (a, b) = (before.get(&name.name), after.get(&name.name));
        if a != b {
            out.insert(name.name);
            if a.is_some_and(|n| n.default) || b.is_some_and(|n| n.default) {
                out.insert(fnv(b"default"));
            }
        }
    }
    let before: HashSet<&(u64, u64, u64)> = old.imports.iter().collect();
    let after: HashSet<&(u64, u64, u64)> = new.imports.iter().collect();
    let star = fnv(b"*");
    for (_, imported, label) in before.symmetric_difference(&after).copied() {
        out.extend([*imported, *label].into_iter().filter(|n| *n != star));
    }
}

fn follow_aliases(files: &[FileLinks], changed: &mut HashSet<u64>) {
    let aliases: Vec<(u64, u64)> = files
        .iter()
        .flat_map(|f| f.summary.imports.iter())
        .filter(|(_, imported, label)| imported != label)
        .map(|(_, imported, label)| (*imported, *label))
        .collect();
    loop {
        let mut grew = false;
        for (imported, label) in &aliases {
            if changed.contains(imported) {
                grew |= changed.insert(*label);
            }
        }
        if !grew {
            break;
        }
    }
}

fn plan(old: &Graph, cache: &mut LinkCache, g: &Graph) -> Option<Vec<bool>> {
    let same_files = cache.files.len() == g.files.len()
        && cache
            .files
            .iter()
            .zip(&g.files)
            .all(|(c, f)| c.summary.path == fnv(f.path.as_bytes()));
    if !same_files || old.base.len() != g.base.len() {
        return None;
    }
    let mut todo = vec![false; g.files.len()];
    let mut moved = vec![false; g.files.len()];
    let mut changed = HashSet::new();
    for (fi, rec) in g.files.iter().enumerate() {
        let entry = &mut cache.files[fi];
        if entry.summary.h == rec.h {
            todo[fi] = entry.stale;
            continue;
        }
        let next = summarize(rec);
        if next.global != entry.summary.global {
            return None;
        }
        differences(&entry.summary, &next, &mut changed);
        entry.summary = next;
        todo[fi] = true;
        moved[fi] = true;
    }
    if !changed.is_empty() {
        follow_aliases(&cache.files, &mut changed);
        for (fi, entry) in cache.files.iter().enumerate() {
            todo[fi] |= entry.summary.mentions.iter().any(|m| changed.contains(m));
        }
    }
    let renumber = |node: u32| -> Option<u32> {
        let file = *old.nfile.get(node as usize)? as usize;
        if !moved[file] {
            return Some(g.base[file] + (node - old.base[file]));
        }
        let now = g.find_id(old.ids[node as usize])?;
        (g.nfile[now as usize] as usize == file).then_some(now)
    };
    for (fi, entry) in cache.files.iter_mut().enumerate() {
        if todo[fi] {
            continue;
        }
        for edge in &mut entry.edges {
            let (from, to) = (renumber(edge.source()), renumber(edge.to));
            let (Some(from), Some(to)) = (from, to) else {
                todo[fi] = true;
                break;
            };
            edge.from = edge.from - edge.source() + from;
            edge.to = to;
        }
    }
    Some(todo)
}

pub(super) fn prepare(prev: Option<(&Graph, LinkCache)>, g: &Graph) -> (LinkCache, Run) {
    if let Some((old, mut cache)) = prev
        && let Some(todo) = plan(old, &mut cache, g)
    {
        return (cache, Run::new(todo));
    }
    let files = g
        .files
        .iter()
        .map(|rec| FileLinks {
            summary: summarize(rec),
            ..FileLinks::default()
        })
        .collect();
    let cache = LinkCache { files, relinked: 0 };
    (cache, Run::new(vec![true; g.files.len()]))
}

pub(super) fn finish(cache: &mut LinkCache, run: Run, out: &mut Vec<Triple>) -> LinkStats {
    let mut total = LinkStats::default();
    cache.relinked = run.todo.iter().filter(|t| **t).count() as u32;
    for (fi, (found, stats)) in run.found.into_iter().zip(run.stats).enumerate() {
        let entry = &mut cache.files[fi];
        if run.todo[fi] {
            let packed: Vec<Packed> = found.iter().filter_map(|t| Packed::new(*t)).collect();
            entry.stale = packed.len() != found.len();
            entry.edges = packed.into_boxed_slice();
            entry.stats = stats;
            out.extend(found);
        } else {
            out.extend(entry.edges.iter().map(|e| e.triple()));
        }
        total.exact += entry.stats.exact;
        total.fallback += entry.stats.fallback;
        total.dropped += entry.stats.dropped;
        total.external += entry.stats.external;
    }
    total
}
