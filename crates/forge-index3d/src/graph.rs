use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub const F_EXPORTED: u8 = 1;
pub const F_TEST: u8 = 2;
pub const F_METHOD: u8 = 4;
pub const F_DEFAULT: u8 = 8;

pub const E_FS: u16 = 1;
pub const E_PROCESS: u16 = 2;
pub const E_NET: u16 = 4;
pub const E_AWAIT: u16 = 8;
pub const E_UNSAFE: u16 = 16;
pub const E_PANIC: u16 = 32;
pub const E_TRY: u16 = 64;
pub const E_ENV: u16 = 128;
pub const E_LOCK: u16 = 256;
pub const E_DB: u16 = 512;
pub const E_CLIENT: u16 = 1024;
pub const E_SERVER: u16 = 2048;

pub const EFFECT_NAMES: [(u16, &str); 12] = [
    (E_FS, "fs"),
    (E_PROCESS, "process"),
    (E_NET, "network"),
    (E_AWAIT, "await"),
    (E_UNSAFE, "unsafe"),
    (E_PANIC, "panics"),
    (E_TRY, "errors"),
    (E_ENV, "env"),
    (E_LOCK, "lock"),
    (E_DB, "db"),
    (E_CLIENT, "use client"),
    (E_SERVER, "use server"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    #[serde(rename = "f")]
    File,
    #[serde(rename = "m")]
    Module,
    #[serde(rename = "t")]
    Type,
    #[serde(rename = "n")]
    Fn,
    #[serde(rename = "i")]
    Item,
}

impl Kind {
    pub fn code(self) -> u8 {
        match self {
            Kind::File => 0,
            Kind::Module => 1,
            Kind::Type => 2,
            Kind::Fn => 3,
            Kind::Item => 4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Lang {
    #[serde(rename = "rs")]
    Rust,
    #[serde(rename = "ts")]
    Ts,
    #[serde(rename = "tsx")]
    Tsx,
    #[serde(rename = "js")]
    Js,
    #[serde(rename = "py")]
    Py,
    #[serde(rename = "sf")]
    Sfc,
    #[serde(rename = "ol")]
    Outline,
    #[serde(rename = "tx")]
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RefKind {
    #[serde(rename = "c")]
    Call,
    #[serde(rename = "m")]
    Method,
    #[serde(rename = "t")]
    Type,
    #[serde(rename = "i")]
    Ident,
    #[serde(rename = "j")]
    Jsx,
    #[serde(rename = "a")]
    Macro,
    #[serde(rename = "p")]
    Impl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EdgeKind {
    Contains,
    Call,
    Import,
    TypeUse,
    Implements,
    Jsx,
}

impl EdgeKind {
    pub fn weight(self) -> f32 {
        match self {
            EdgeKind::Contains => 0.7,
            EdgeKind::Call => 1.0,
            EdgeKind::Import => 0.5,
            EdgeKind::TypeUse => 0.6,
            EdgeKind::Implements => 0.6,
            EdgeKind::Jsx => 1.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawNode {
    pub k: Kind,
    pub n: String,
    pub q: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sig: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc: String,
    pub sl: u32,
    pub el: u32,
    pub sb: u32,
    pub eb: u32,
    pub p: Option<u32>,
    pub h: u64,
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub f: u8,
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub e: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mp: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ow: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ids: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lit: String,
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawRef {
    pub f: u32,
    #[serde(with = "shared")]
    pub n: Arc<str>,
    #[serde(with = "shared", default, skip_serializing_if = "is_blank")]
    pub q: Arc<str>,
    pub k: RefKind,
}

fn is_blank(v: &Arc<str>) -> bool {
    v.is_empty()
}

mod shared {
    use std::sync::Arc;

    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &Arc<str>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(v)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<str>, D::Error> {
        String::deserialize(d).map(Arc::from)
    }
}

#[derive(Debug, Default)]
pub struct Names(HashSet<Arc<str>>);

impl Names {
    pub fn share(&mut self, rec: &mut FileRec) {
        for r in &mut rec.refs {
            for name in [&mut r.n, &mut r.q] {
                match self.0.get(&**name) {
                    Some(kept) => *name = kept.clone(),
                    None => {
                        self.0.insert(name.clone());
                    }
                }
            }
        }
    }

    pub fn est_bytes(&self) -> u64 {
        self.0.iter().map(|n| n.len() as u64 + 40).sum()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawImport {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub s: String,
    pub l: String,
    pub p: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub n: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub g: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub x: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileRec {
    pub path: String,
    pub len: u64,
    pub mt: u64,
    pub lang: Lang,
    pub h: u64,
    pub lines: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub meta: String,
    pub nodes: Vec<RawNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<RawRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<RawImport>,
}

#[derive(Debug, Clone, Copy)]
pub struct Edge {
    pub to: u32,
    pub kind: EdgeKind,
    pub out: bool,
    pub w: f32,
}

#[derive(Debug, Default)]
pub struct Graph {
    pub files: Vec<FileRec>,
    pub base: Vec<u32>,
    pub nfile: Vec<u32>,
    pub ids: Vec<u64>,
    pub ord: Vec<u16>,
    pub off: Vec<u32>,
    pub edges: Vec<Edge>,
    pub path_index: HashMap<String, u32>,
    pub by_name: HashMap<String, Vec<u32>>,
    pub id_index: HashMap<u64, u32>,
    pub unresolved: u64,
}

impl Graph {
    pub fn node_count(&self) -> usize {
        self.nfile.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len() / 2
    }

    pub fn file_of(&self, g: u32) -> &FileRec {
        &self.files[self.nfile[g as usize] as usize]
    }

    pub fn node(&self, g: u32) -> &RawNode {
        let f = self.nfile[g as usize] as usize;
        &self.files[f].nodes[(g - self.base[f]) as usize]
    }

    pub fn local(&self, g: u32) -> u32 {
        g - self.base[self.nfile[g as usize] as usize]
    }

    pub fn global(&self, file: u32, local: u32) -> u32 {
        self.base[file as usize] + local
    }

    pub fn path(&self, g: u32) -> &str {
        &self.file_of(g).path
    }

    pub fn edges_of(&self, g: u32) -> &[Edge] {
        let a = self.off[g as usize] as usize;
        let b = self.off[g as usize + 1] as usize;
        &self.edges[a..b]
    }

    pub fn key(&self, g: u32) -> String {
        let node = self.node(g);
        let ord = self.ord[g as usize];
        if node.k == Kind::File {
            return self.path(g).to_string();
        }
        if ord > 1 {
            format!("{}#{}~{}", self.path(g), node.q, ord)
        } else {
            format!("{}#{}", self.path(g), node.q)
        }
    }

    pub fn find_key(&self, key: &str) -> Option<u32> {
        let (path, rest) = match key.split_once('#') {
            Some((p, r)) => (p, Some(r)),
            None => (key, None),
        };
        let file = *self.path_index.get(&path.replace('\\', "/"))?;
        let rec = &self.files[file as usize];
        let Some(rest) = rest else {
            return Some(self.global(file, 0));
        };
        let (qname, want_ord) = match rest.rsplit_once('~') {
            Some((q, n)) => match n.parse::<u16>() {
                Ok(n) => (q, n),
                Err(_) => (rest, 1),
            },
            None => (rest, 1),
        };
        let mut seen = 0u16;
        for (i, node) in rec.nodes.iter().enumerate().skip(1) {
            if node.q == qname {
                seen += 1;
                if seen == want_ord {
                    return Some(self.global(file, i as u32));
                }
            }
        }
        None
    }

    pub fn find_id(&self, id: u64) -> Option<u32> {
        self.id_index.get(&id).copied()
    }

    pub fn lines(&self, g: u32) -> u32 {
        let node = self.node(g);
        node.el.saturating_sub(node.sl) + 1
    }
}

pub fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

pub fn node_id(path: &str, qname: &str, kind: Kind, ordinal: u16) -> u64 {
    let mut h = fnv(path.as_bytes());
    for part in [qname.as_bytes(), &[kind.code()], &ordinal.to_le_bytes()] {
        h ^= fnv(part);
        h = h.wrapping_mul(0x0100_0000_01b3);
        h = h.rotate_left(17);
    }
    h
}
