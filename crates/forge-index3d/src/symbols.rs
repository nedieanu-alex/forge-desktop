use forge_core::index::{SymbolHit, SymbolPage};

use crate::graph::{F_METHOD, F_TEST, Kind, Lang};
use crate::repo::Repo;

fn humps(name: &str) -> String {
    let mut out = String::new();
    let mut boundary = true;
    let mut lower = false;
    for ch in name.chars() {
        if ch == '_' || ch == '-' {
            boundary = true;
            lower = false;
            continue;
        }
        if boundary || (lower && ch.is_uppercase()) {
            out.extend(ch.to_lowercase());
        }
        boundary = false;
        lower = ch.is_lowercase() || ch.is_numeric();
    }
    out
}

fn tier(query: &str, lower: &str, humps: &str) -> Option<u8> {
    if lower == query {
        Some(0)
    } else if lower.starts_with(query) {
        Some(1)
    } else if lower.contains(query) {
        Some(2)
    } else if humps.starts_with(query) {
        Some(3)
    } else {
        None
    }
}

struct Name {
    lower: Box<str>,
    humps: Box<str>,
    name: Box<str>,
}

pub struct NameTable(Vec<Name>);

impl NameTable {
    fn build(repo: &Repo) -> NameTable {
        let mut names: Vec<Name> = repo
            .graph
            .by_name
            .keys()
            .map(|name| Name {
                lower: name.to_lowercase().into(),
                humps: humps(name).into(),
                name: name.as_str().into(),
            })
            .collect();
        names.sort_unstable_by(|a, b| a.lower.cmp(&b.lower));
        NameTable(names)
    }

    fn starting_with<'a>(&'a self, query: &'a str) -> impl Iterator<Item = &'a Name> {
        let from = self.0.partition_point(|name| &*name.lower < query);
        self.0[from..]
            .iter()
            .take_while(move |name| name.lower.starts_with(query))
    }
}

type Rank<'a> = ((u8, bool, usize, &'a str, u32), u32);

fn ranked(repo: &Repo, g: u32, tier: u8, len: usize) -> Option<Rank<'_>> {
    let file = repo.graph.file_of(g);
    let node = repo.graph.node(g);
    (node.k != Kind::File && file.lang != Lang::Text).then(|| {
        let test = node.f & F_TEST != 0;
        ((tier, test, len, file.path.as_str(), node.sl), g)
    })
}

fn matches<'a>(repo: &'a Repo, query: &str, wanted: usize) -> Vec<Rank<'a>> {
    let mut hits = Vec::new();
    if query.contains("::") || query.contains('.') {
        for g in 0..repo.graph.node_count() as u32 {
            let q = &repo.graph.node(g).q;
            if let Some(tier) = tier(query, &q.to_lowercase(), "") {
                hits.extend(ranked(repo, g, tier, q.len()));
            }
        }
        return hits;
    }
    let table = repo.table.get_or_init(|| NameTable::build(repo));
    let add = |hits: &mut Vec<Rank<'a>>, name: &Name, tier: u8| {
        for &g in repo.graph.by_name.get(&*name.name).into_iter().flatten() {
            hits.extend(ranked(repo, g, tier, name.name.len()));
        }
    };
    for name in table.starting_with(query) {
        add(&mut hits, name, u8::from(&*name.lower != query));
    }
    if hits.len() <= wanted {
        for name in &table.0 {
            if !name.lower.starts_with(query)
                && let Some(tier) = tier(query, &name.lower, &name.humps)
            {
                add(&mut hits, name, tier);
            }
        }
    }
    hits
}

pub fn find(repo: &Repo, query: &str, limit: usize, offset: usize) -> SymbolPage {
    let query = query.trim().to_lowercase();
    let mut hits = if query.is_empty() {
        Vec::new()
    } else {
        matches(repo, &query, offset + limit)
    };
    hits.sort_unstable();
    let total = u32::try_from(hits.len()).unwrap_or(u32::MAX);
    let page: Vec<SymbolHit> = hits
        .iter()
        .skip(offset)
        .take(limit)
        .map(|(_, g)| {
            let node = repo.graph.node(*g);
            let kind = match node.k {
                Kind::Module => "module",
                Kind::Type => "type",
                Kind::Fn if node.f & F_METHOD != 0 => "method",
                Kind::Fn => "function",
                Kind::Item | Kind::File => "item",
            };
            SymbolHit {
                name: node.n.clone(),
                kind: kind.to_owned(),
                path: repo.graph.file_of(*g).path.clone(),
                line: node.sl,
            }
        })
        .collect();
    let next = offset + page.len();
    let more = (next < hits.len()).then(|| u32::try_from(next).unwrap_or(u32::MAX));
    SymbolPage {
        hits: page,
        total,
        more,
    }
}
