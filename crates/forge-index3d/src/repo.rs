use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use forge_core::index::IndexError;
use forge_paths::fence::ProcessFence;

use crate::attention::Attention;
use crate::graph::{F_TEST, FileRec, Graph, Lang, Names, fnv};
use crate::lang::{self, is_code, lang_for_path, text_file};
use crate::lexical::Lexical;
use crate::resolve::{LinkCache, LinkStats, relink};
use crate::store::{Loaded, MAX_SNAPSHOT_BYTES, Store, StoreError, oversize_reason};
use crate::symbols::NameTable;
use crate::{Index3dStats, perf};

fn has_sibling(dir: &Path, file: &str) -> bool {
    dir.parent().is_some_and(|p| p.join(file).is_file())
}

pub fn is_build_output_dir(dir: &Path) -> bool {
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    match name {
        "node_modules" | ".turbo" => true,
        "target" => has_sibling(dir, "Cargo.toml"),
        ".next" => has_sibling(dir, "package.json"),
        _ => false,
    }
}

pub fn is_skipped_dir(dir: &Path) -> bool {
    let tool_dir = dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| matches!(name, ".git" | ".codegraph" | ".forge"));
    tool_dir || is_build_output_dir(dir)
}
const SKIPPED_FILES: [&str; 5] = [
    "Cargo.lock",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "bun.lockb",
];
const MAX_CODE_BYTES: u64 = 1_000_000;
const MAX_TEXT_BYTES: u64 = 400_000;
const WORKER_STACK: usize = 16 << 20;

#[derive(Debug, Clone)]
pub struct ScanEntry {
    pub rel: String,
    pub abs: PathBuf,
    pub len: u64,
    pub mt: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub changed: bool,
    pub reparsed: usize,
    pub deleted: usize,
    pub added: usize,
}

pub fn store_error(e: StoreError) -> IndexError {
    match e {
        StoreError::Io { path, source } => IndexError::io(path, &source),
        other => IndexError::Backend(other.to_string()),
    }
}

pub fn scan(root: &Path) -> Vec<ScanEntry> {
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(8);
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .require_git(false)
        .parents(false)
        .max_depth(Some(64))
        .threads(threads)
        .filter_entry(|entry| {
            if entry.depth() == 0 || !entry.file_type().is_some_and(|t| t.is_dir()) {
                return true;
            }
            if entry.path().ends_with(".claude/worktrees") {
                return false;
            }
            !is_skipped_dir(entry.path())
        })
        .build_parallel();
    let found = Mutex::new(Vec::new());
    walker.run(|| {
        Box::new(|entry| {
            if let Ok(entry) = entry
                && let Some(file) = scan_entry(root, &entry)
                && let Ok(mut found) = found.lock()
            {
                found.push(file);
            }
            ignore::WalkState::Continue
        })
    });
    let mut out = found.into_inner().unwrap_or_default();
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    out
}

fn scan_entry(root: &Path, entry: &ignore::DirEntry) -> Option<ScanEntry> {
    if !entry.file_type().is_some_and(|t| t.is_file()) {
        return None;
    }
    let name = entry.file_name().to_str()?;
    if SKIPPED_FILES.contains(&name) || name.ends_with(".min.js") || name.ends_with(".min.css") {
        return None;
    }
    let rel = entry.path().strip_prefix(root).ok()?.to_str()?;
    let rel = rel.replace('\\', "/");
    let lang = lang_for_path(&rel)?;
    let meta = entry.metadata().ok()?;
    let cap = if is_code(lang) {
        MAX_CODE_BYTES
    } else {
        MAX_TEXT_BYTES
    };
    if meta.len() > cap {
        return None;
    }
    let mt = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Some(ScanEntry {
        rel,
        abs: entry.path().to_path_buf(),
        len: meta.len(),
        mt,
    })
}

pub fn is_test_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.contains("/tests/")
        || path.starts_with("tests/")
        || path.contains("/__tests__/")
        || path.contains("/benches/")
        || name.ends_with("_test.rs")
        || name.ends_with("_tests.rs")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.ends_with(".py") && (name.starts_with("test_") || name.ends_with("_test.py"))
        || name.ends_with("_test.go")
        || name.ends_with("_spec.rb")
        || path.contains("src/test/")
}

pub fn strip_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)
}

pub fn parse_entry(e: &ScanEntry, parser: &mut tree_sitter::Parser) -> Option<FileRec> {
    let raw = std::fs::read(&e.abs).ok()?;
    let src = strip_bom(&raw);
    if src.iter().take(8000).any(|b| *b == 0) {
        return None;
    }
    let mut lang = lang_for_path(&e.rel)?;
    let lines = src.iter().filter(|b| **b == b'\n').count() as u64 + 1;
    if is_code(lang) && src.len() as u64 / lines > 400 {
        lang = Lang::Text;
    }
    let parsed =
        std::panic::catch_unwind(AssertUnwindSafe(|| lang::parse(&e.rel, lang, src, parser)))
            .unwrap_or_else(|_| text_file(&e.rel, src));
    let mut nodes = parsed.nodes;
    if is_test_path(&e.rel) {
        for n in &mut nodes {
            n.f |= F_TEST;
        }
    }
    Some(FileRec {
        path: e.rel.clone(),
        len: e.len,
        mt: e.mt,
        lang,
        h: fnv(src),
        lines: lines as u32,
        meta: parsed.meta,
        nodes,
        refs: parsed.refs,
        imports: parsed.imports,
    })
}

pub fn parse_many(entries: &[ScanEntry], workers: usize) -> Vec<FileRec> {
    let workers = workers.clamp(1, 8).min(entries.len().max(1));
    let next = AtomicUsize::new(0);
    let tally = crate::progress::current();
    if let Some(tally) = &tally {
        tally.start(entries.len());
    }
    let tally = tally.as_deref();
    let mut out: Vec<FileRec> = Vec::with_capacity(entries.len());
    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for _ in 0..workers {
            let next = &next;
            let spawned = std::thread::Builder::new()
                .stack_size(WORKER_STACK)
                .spawn_scoped(s, move || {
                    let mut parser = tree_sitter::Parser::new();
                    let mut local = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(entry) = entries.get(i) else {
                            break;
                        };
                        if let Some(rec) = parse_entry(entry, &mut parser) {
                            local.push(rec);
                        }
                        if let Some(tally) = tally {
                            tally.step();
                        }
                    }
                    local
                });
            if let Ok(h) = spawned {
                handles.push(h);
            }
        }
        for h in handles {
            if let Ok(v) = h.join() {
                out.extend(v);
            }
        }
    });
    out
}

pub struct Repo {
    pub root: PathBuf,
    pub graph: Graph,
    pub lex: Lexical,
    pub attn: Attention,
    pub store: Store,
    pub link: LinkStats,
    pub links: LinkCache,
    pub names: Names,
    pub table: OnceLock<NameTable>,
    pub workers: usize,
}

impl Repo {
    fn assemble(
        root: &Path,
        mut files: Vec<FileRec>,
        attn: Attention,
        store: Store,
        workers: usize,
    ) -> Repo {
        let mut names = Names::default();
        for rec in &mut files {
            names.share(rec);
        }
        let (graph, link, links) = relink(files, None);
        let lex = Lexical::build(&graph);
        Repo {
            root: root.to_path_buf(),
            graph,
            lex,
            attn,
            store,
            link,
            links,
            names,
            table: OnceLock::new(),
            workers,
        }
    }

    pub fn build(
        root: &Path,
        fence: &ProcessFence,
        workers: usize,
        weights_hash: &str,
        store_dir: Option<&Path>,
    ) -> Result<Repo, IndexError> {
        if !root.is_dir() {
            return Err(IndexError::Refused(
                "project root is not a directory".into(),
            ));
        }
        let mut store = Store::open_in(root, store_dir).map_err(store_error)?;
        let entries = scan(root);
        let files = parse_many(&entries, workers);
        let attn = Attention::load(fence, root);
        let nodes: usize = files.iter().map(|f| f.nodes.len()).sum();
        let mut sorted: Vec<&FileRec> = files.iter().collect();
        sorted.sort_by(|a, b| a.path.cmp(&b.path));
        let ordered: Vec<FileRec> = sorted.into_iter().cloned().collect();
        store
            .write_all(&ordered, nodes, weights_hash)
            .map_err(store_error)?;
        Ok(Repo::assemble(root, files, attn, store, workers))
    }

    pub fn from_snapshot(
        root: &Path,
        fence: &ProcessFence,
        workers: usize,
        store_dir: Option<&Path>,
    ) -> Result<Option<Repo>, IndexError> {
        let mut store = Store::open_in(root, store_dir).map_err(store_error)?;
        match store.load(workers).map_err(store_error)? {
            Loaded::Missing | Loaded::Invalid(_) => Ok(None),
            Loaded::Records { files, .. } => {
                let attn = Attention::load(fence, root);
                Ok(Some(Repo::assemble(root, files, attn, store, workers)))
            }
        }
    }

    pub fn snapshot_state(root: &Path, store_dir: Option<&Path>) -> SnapshotState {
        let Ok(mut store) = Store::open_in(root, store_dir) else {
            return SnapshotState::Missing;
        };
        if !store.path().exists() {
            return SnapshotState::Missing;
        }
        let bytes = store.disk_bytes();
        if bytes > MAX_SNAPSHOT_BYTES {
            return SnapshotState::Invalid(oversize_reason(bytes));
        }
        match Store::read_header_in(root, store_dir) {
            Some(h) => SnapshotState::Present {
                files: h.files,
                nodes: h.nodes,
            },
            None => {
                let _ = &mut store;
                SnapshotState::Invalid("unreadable or from another version".into())
            }
        }
    }

    pub fn sync(
        &mut self,
        fence: &ProcessFence,
        weights_hash: &str,
    ) -> Result<SyncReport, IndexError> {
        let entries = scan(&self.root);
        let known: HashMap<&str, (u64, u64)> = self
            .graph
            .files
            .iter()
            .map(|f| (f.path.as_str(), (f.len, f.mt)))
            .collect();
        let live: HashSet<&str> = entries.iter().map(|e| e.rel.as_str()).collect();
        let changed: Vec<ScanEntry> = entries
            .iter()
            .filter(|e| known.get(e.rel.as_str()) != Some(&(e.len, e.mt)))
            .cloned()
            .collect();
        let deleted: Vec<String> = self
            .graph
            .files
            .iter()
            .filter(|f| !live.contains(f.path.as_str()))
            .map(|f| f.path.clone())
            .collect();
        if changed.is_empty() && deleted.is_empty() {
            self.attn.refresh(fence, &self.root);
            return Ok(SyncReport::default());
        }
        self.apply(&changed, &deleted, fence, weights_hash)
    }

    pub fn reparse(
        &mut self,
        paths: &[String],
        fence: &ProcessFence,
        weights_hash: &str,
    ) -> Result<SyncReport, IndexError> {
        let mut changed = Vec::new();
        let mut deleted = Vec::new();
        for rel in paths {
            let abs = self.root.join(rel);
            match std::fs::metadata(&abs) {
                Ok(meta) => {
                    let mt = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0);
                    changed.push(ScanEntry {
                        rel: rel.clone(),
                        abs,
                        len: meta.len(),
                        mt,
                    });
                }
                Err(_) => deleted.push(rel.clone()),
            }
        }
        self.apply(&changed, &deleted, fence, weights_hash)
    }

    fn apply(
        &mut self,
        changed: &[ScanEntry],
        deleted: &[String],
        fence: &ProcessFence,
        weights_hash: &str,
    ) -> Result<SyncReport, IndexError> {
        self.table = OnceLock::new();
        let parsed = parse_many(changed, self.workers);
        let mut files = std::mem::take(&mut self.graph.files);
        let mut report = SyncReport::default();
        let mut appended: Vec<FileRec> = Vec::new();
        let mut index: HashMap<String, usize> = files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.clone(), i))
            .collect();
        for mut rec in parsed {
            self.names.share(&mut rec);
            match index.get(&rec.path).copied() {
                Some(i) if files[i].h == rec.h => {
                    files[i].len = rec.len;
                    files[i].mt = rec.mt;
                }
                Some(i) => {
                    self.attn.mark_changed(&rec.path);
                    appended.push(rec.clone());
                    files[i] = rec;
                    report.reparsed += 1;
                }
                None => {
                    self.attn.mark_changed(&rec.path);
                    appended.push(rec.clone());
                    index.insert(rec.path.clone(), files.len());
                    files.push(rec);
                    report.added += 1;
                }
            }
        }
        let gone: HashSet<&str> = deleted
            .iter()
            .map(String::as_str)
            .filter(|p| index.contains_key(*p))
            .collect();
        let before = files.len();
        files.retain(|f| !gone.contains(f.path.as_str()));
        report.deleted = before - files.len();
        report.changed = report.reparsed + report.added + report.deleted > 0;
        if !report.changed {
            self.graph.files = files;
            return Ok(report);
        }
        let prev = (&self.graph, std::mem::take(&mut self.links));
        let (graph, link, links) = relink(files, Some(prev));
        self.links = links;
        self.graph = graph;
        self.link = link;
        self.lex = Lexical::rebuild(std::mem::take(&mut self.lex), &self.graph);
        let refs: Vec<&FileRec> = appended.iter().collect();
        let gone_list: Vec<&str> = gone.into_iter().collect();
        self.store.append(&refs, &gone_list).map_err(store_error)?;
        if self.store.needs_compaction() {
            let nodes = self.graph.node_count();
            self.store
                .write_all(&self.graph.files, nodes, weights_hash)
                .map_err(store_error)?;
        }
        self.attn.refresh(fence, &self.root);
        Ok(report)
    }

    pub fn stats(&self) -> Index3dStats {
        Index3dStats {
            nodes: self.graph.node_count() as u64,
            edges: self.graph.edge_count() as u64,
            files: self.graph.files.len() as u64,
            disk_bytes: self.store.disk_bytes(),
            est_heap_bytes: perf::estimate_heap(&self.graph, &self.lex)
                + self.links.est_bytes()
                + self.names.est_bytes(),
            unresolved_refs: self.graph.unresolved,
        }
    }

    pub fn read_file(&self, rel: &str) -> Option<Vec<u8>> {
        let raw = std::fs::read(self.root.join(rel)).ok()?;
        Some(strip_bom(&raw).to_vec())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotState {
    Missing,
    Invalid(String),
    Present { files: u32, nodes: u32 },
}
