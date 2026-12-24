use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::fault::{Fault, Result};

const GRAPH: u64 = 7;
const CONSTANT: u64 = 5;
const DIMS: u64 = 1;
const KIND: u64 = 2;
const FLOATS: u64 = 4;
const WHOLES: u64 = 5;
const NAME: u64 = 8;
const RAW: u64 = 9;

#[derive(Clone, Copy)]
enum Kind {
    F32,
    U8,
    I8,
    I32,
}

struct Constant {
    kind: Kind,
    dims: Vec<usize>,
    raw: Range<usize>,
    listed: Vec<f32>,
}

pub struct Onnx {
    path: PathBuf,
    bytes: Vec<u8>,
    constants: HashMap<String, Constant>,
}

enum Field {
    Number(u64),
    Bytes(Range<usize>),
    Skipped,
}

struct Walk<'a> {
    bytes: &'a [u8],
    at: usize,
    end: usize,
}

impl Walk<'_> {
    fn number(&mut self) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            if self.at >= self.end {
                return None;
            }
            let byte = self.bytes[self.at];
            self.at += 1;
            value |= u64::from(byte & 127) << shift;
            if byte < 128 {
                return Some(value);
            }
        }
        None
    }

    fn take(&mut self, count: u64) -> Option<Range<usize>> {
        let from = self.at;
        let to = from.checked_add(usize::try_from(count).ok()?)?;
        self.at = to;
        (to <= self.end).then_some(from..to)
    }

    fn next(&mut self) -> Option<Option<(u64, Field)>> {
        if self.at >= self.end {
            return None;
        }
        Some(self.field())
    }

    fn field(&mut self) -> Option<(u64, Field)> {
        let key = self.number()?;
        let field = match key & 7 {
            0 => Field::Number(self.number()?),
            1 => self.take(8).map(|_| Field::Skipped)?,
            2 => {
                let count = self.number()?;
                Field::Bytes(self.take(count)?)
            }
            5 => self.take(4).map(|_| Field::Skipped)?,
            _ => return None,
        };
        Some((key >> 3, field))
    }
}

fn constants(bytes: &[u8]) -> Option<HashMap<String, Constant>> {
    let walk = |range: Range<usize>| Walk {
        bytes,
        at: range.start,
        end: range.end,
    };
    let mut found = HashMap::new();
    let mut file = walk(0..bytes.len());
    while let Some(field) = file.next() {
        let (GRAPH, Field::Bytes(graph)) = field? else {
            continue;
        };
        let mut graph = walk(graph);
        while let Some(field) = graph.next() {
            let (CONSTANT, Field::Bytes(constant)) = field? else {
                continue;
            };
            let mut constant = walk(constant);
            let (mut name, mut kind) = (String::new(), 0);
            let (mut dims, mut raw, mut listed) = (Vec::new(), 0..0, Vec::new());
            while let Some(field) = constant.next() {
                match field? {
                    (DIMS, Field::Number(dim)) => dims.push(dim as usize),
                    (DIMS, Field::Bytes(packed)) => {
                        let mut packed = walk(packed);
                        while packed.at < packed.end {
                            dims.push(packed.number()? as usize);
                        }
                    }
                    (KIND, Field::Number(number)) => kind = number,
                    (FLOATS, Field::Bytes(packed)) => {
                        let (fours, _) = bytes[packed].as_chunks::<4>();
                        listed.extend(fours.iter().map(|b| f32::from_le_bytes(*b)));
                    }
                    (WHOLES, Field::Bytes(packed)) => {
                        let mut packed = walk(packed);
                        while packed.at < packed.end {
                            listed.push(packed.number()? as i32 as f32);
                        }
                    }
                    (NAME, Field::Bytes(text)) => {
                        name = String::from_utf8_lossy(&bytes[text]).into_owned();
                    }
                    (RAW, Field::Bytes(range)) => raw = range,
                    _ => {}
                }
            }
            let kind = match kind {
                1 => Kind::F32,
                2 => Kind::U8,
                3 => Kind::I8,
                6 => Kind::I32,
                _ => continue,
            };
            let constant = Constant {
                kind,
                dims,
                raw,
                listed,
            };
            found.insert(name, constant);
        }
    }
    Some(found)
}

impl Onnx {
    pub fn open(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).map_err(|e| Fault::unreadable(path, e))?;
        let constants =
            constants(&bytes).ok_or_else(|| Fault::damaged(path, "it is cut off or not ONNX"))?;
        Ok(Self {
            path: path.to_path_buf(),
            bytes,
            constants,
        })
    }

    pub fn floats(&self, name: &str, dims: &[usize]) -> Result<Vec<f32>> {
        let damaged = |what: &str| Fault::damaged(&self.path, format!("{name} {what}"));
        let found = self
            .constants
            .get(name)
            .ok_or_else(|| damaged("is not in it"))?;
        let raw = &self.bytes[found.raw.clone()];
        let count: usize = dims.iter().product();
        let size = match found.kind {
            Kind::F32 | Kind::I32 => 4,
            Kind::U8 | Kind::I8 => 1,
        };
        if found.dims != dims {
            return Err(damaged("has another shape"));
        }
        if raw.is_empty() && found.listed.len() == count {
            return Ok(found.listed.clone());
        }
        if raw.len() != count * size {
            return Err(damaged("is cut off"));
        }
        let (fours, _) = raw.as_chunks::<4>();
        Ok(match found.kind {
            Kind::F32 => fours.iter().map(|b| f32::from_le_bytes(*b)).collect(),
            Kind::I32 => fours
                .iter()
                .map(|b| i32::from_le_bytes(*b) as f32)
                .collect(),
            Kind::U8 => raw.iter().map(|b| f32::from(*b)).collect(),
            Kind::I8 => raw.iter().map(|b| f32::from(*b as i8)).collect(),
        })
    }

    pub fn number(&self, name: &str) -> Result<f32> {
        Ok(self.floats(name, &[])?[0])
    }

    pub fn quantized(&self, name: &str, dims: &[usize], by_row: bool) -> Result<Vec<f32>> {
        let channels = if by_row {
            dims[0]
        } else {
            dims[dims.len() - 1]
        };
        let end = if name.ends_with(".bias") {
            "_quantized"
        } else {
            ""
        };
        let mut values = self.floats(&format!("{name}_quantized"), dims)?;
        let scales = self.floats(&format!("{name}{end}_scale"), &[channels])?;
        let zeros = self
            .floats(&format!("{name}{end}_zero_point"), &[channels])
            .or_else(|_| {
                let one = self.number(&format!("{name}{end}_zero_point"))?;
                Ok::<_, Fault>(vec![one; channels])
            })?;
        let row = values.len() / channels;
        for (i, value) in values.iter_mut().enumerate() {
            let channel = if by_row { i / row } else { i % channels };
            *value = (*value - zeros[channel]) * scales[channel];
        }
        Ok(values)
    }
}
