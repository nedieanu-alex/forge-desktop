use crate::graph::{FileRec, Graph};
use crate::lexical::Lexical;

fn rec_bytes(rec: &FileRec) -> usize {
    let mut n = 160 + rec.path.capacity() + rec.meta.capacity();
    for node in &rec.nodes {
        n += 176
            + node.n.capacity()
            + node.q.capacity()
            + node.sig.capacity()
            + node.doc.capacity()
            + node.mp.capacity()
            + node.ow.capacity()
            + node.ids.capacity();
    }
    n += rec.refs.len() * std::mem::size_of::<crate::graph::RawRef>();
    for i in &rec.imports {
        n += 112 + i.s.capacity() + i.l.capacity() + i.p.capacity() + i.n.capacity();
    }
    n
}

pub fn estimate_heap(graph: &Graph, lex: &Lexical) -> u64 {
    let files: usize = graph.files.iter().map(rec_bytes).sum();
    let arrays = graph.nfile.len() * (4 + 8 + 2 + 4)
        + graph.edges.len() * std::mem::size_of::<crate::graph::Edge>()
        + graph.off.len() * 4;
    let maps: usize = graph
        .by_name
        .iter()
        .map(|(k, v)| k.len() + 48 + v.len() * 4)
        .sum::<usize>()
        + graph.id_index.len() * 24
        + graph.path_index.keys().map(|k| k.len() + 40).sum::<usize>();
    files as u64 + arrays as u64 + maps as u64 + lex.est_bytes()
}

pub fn percentile(sorted_ms: &[f64], p: f64) -> f64 {
    if sorted_ms.is_empty() {
        return 0.0;
    }
    let rank = ((sorted_ms.len() as f64 - 1.0) * p).round() as usize;
    sorted_ms[rank.min(sorted_ms.len() - 1)]
}
