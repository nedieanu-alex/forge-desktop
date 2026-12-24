use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use xn::quantized::ggml_file::qtensor_from_ggml;
use xn::quantized::{GgmlDType, QTensor};

use crate::fault::{Fault, Result};

const WORDS: &str = "asr.tokenizer.vocab";
const STRING: u32 = 8;
const ARRAY: u32 = 9;
const ALIGNMENT: u64 = 32;

struct Place {
    kind: GgmlDType,
    dims: Vec<usize>,
    offset: u64,
}

pub struct Gguf {
    path: PathBuf,
    file: BufReader<File>,
    length: u64,
    at: u64,
    data: u64,
    places: HashMap<String, Place>,
    vocabulary: Vec<String>,
}

impl Gguf {
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path).map_err(|e| Fault::unreadable(path, e))?;
        let length = file
            .metadata()
            .map_err(|e| Fault::unreadable(path, e))?
            .len();
        let mut this = Self {
            path: path.to_path_buf(),
            file: BufReader::new(file),
            length,
            at: 0,
            data: 0,
            places: HashMap::new(),
            vocabulary: Vec::new(),
        };
        this.header()?;
        Ok(this)
    }

    pub fn vocabulary(&mut self) -> Vec<String> {
        std::mem::take(&mut self.vocabulary)
    }

    pub fn dims(&self, name: &str) -> Option<&[usize]> {
        self.places.get(name).map(|p| p.dims.as_slice())
    }

    pub fn tensor(&mut self, name: &str, dims: &[usize]) -> Result<QTensor> {
        let Some(place) = self.places.get(name) else {
            return Err(self.damaged(format!("{name} is not in it")));
        };
        if place.dims != dims {
            return Err(self.damaged(format!("{name} has the shape {:?}", place.dims)));
        }
        let (kind, from) = (place.kind, self.data.saturating_add(place.offset));
        let elements: usize = dims.iter().product();
        let size = elements / kind.block_size() * kind.type_size();
        if from.saturating_add(size as u64) > self.length {
            return Err(self.damaged(format!("{name} is cut off")));
        }
        let mut raw = vec![0; size];
        self.file
            .seek(SeekFrom::Start(from))
            .and_then(|_| self.file.read_exact(&mut raw))
            .map_err(|e| Fault::unreadable(&self.path, e))?;
        Ok(qtensor_from_ggml(kind, &raw, dims.to_vec())?)
    }

    pub fn damaged(&self, what: impl std::fmt::Display) -> Fault {
        Fault::damaged(&self.path, what)
    }

    fn bytes(&mut self, count: u64) -> Result<Vec<u8>> {
        if count > self.length.saturating_sub(self.at) {
            return Err(self.damaged("it is cut off"));
        }
        let mut out = vec![0; count as usize];
        self.file
            .read_exact(&mut out)
            .map_err(|e| Fault::unreadable(&self.path, e))?;
        self.at += count;
        Ok(out)
    }

    fn number(&mut self, size: u64) -> Result<u64> {
        let bytes = self.bytes(size)?;
        Ok(bytes
            .iter()
            .rev()
            .fold(0, |sum, byte| sum << 8 | u64::from(*byte)))
    }

    fn string(&mut self) -> Result<String> {
        let length = self.number(8)?;
        Ok(String::from_utf8_lossy(&self.bytes(length)?).into_owned())
    }

    fn size_of(&self, kind: u32) -> Result<Option<u64>> {
        match kind {
            0 | 1 | 7 => Ok(Some(1)),
            2 | 3 => Ok(Some(2)),
            4..=6 => Ok(Some(4)),
            10..=12 => Ok(Some(8)),
            STRING => Ok(None),
            _ => Err(self.damaged("it holds a value of an unknown kind")),
        }
    }

    fn header(&mut self) -> Result<()> {
        if self.bytes(4)? != b"GGUF" || !matches!(self.number(4)?, 2 | 3) {
            return Err(self.damaged("it is not a GGUF file"));
        }
        let tensors = self.number(8)?;
        let notes = self.number(8)?;
        for _ in 0..notes {
            let key = self.string()?;
            match self.number(4)? as u32 {
                ARRAY => {
                    let kind = self.number(4)? as u32;
                    let count = self.number(8)?;
                    match self.size_of(kind)? {
                        Some(size) => {
                            self.bytes(size.saturating_mul(count))?;
                        }
                        None => {
                            for _ in 0..count {
                                let word = self.string()?;
                                if key == WORDS {
                                    self.vocabulary.push(word);
                                }
                            }
                        }
                    }
                }
                kind => match self.size_of(kind)? {
                    Some(size) if key == "general.alignment" => {
                        if self.number(size)? != ALIGNMENT {
                            return Err(self.damaged("it has another alignment"));
                        }
                    }
                    Some(size) => {
                        self.bytes(size)?;
                    }
                    None => {
                        self.string()?;
                    }
                },
            }
        }
        for _ in 0..tensors {
            let name = self.string()?;
            let rank = self.number(4)?;
            if rank > 4 {
                return Err(self.damaged(format!("{name} has {rank} dimensions")));
            }
            let mut dims = Vec::new();
            for _ in 0..rank {
                dims.push(self.number(8)? as usize);
            }
            dims.reverse();
            let kind = match self.number(4)? {
                0 => GgmlDType::F32,
                1 => GgmlDType::F16,
                8 => GgmlDType::Q8_0,
                other => return Err(self.damaged(format!("{name} has the number format {other}"))),
            };
            let offset = self.number(8)?;
            self.places.insert(name, Place { kind, dims, offset });
        }
        self.data = self.at.next_multiple_of(ALIGNMENT);
        Ok(())
    }
}
