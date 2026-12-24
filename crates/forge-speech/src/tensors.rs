use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::fault::{Fault, Result};

pub struct Tensors {
    path: PathBuf,
    bytes: Vec<u8>,
    data: usize,
    header: Value,
}

impl Tensors {
    pub fn open(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).map_err(|e| Fault::unreadable(path, e))?;
        let damaged = || Fault::damaged(path, "it is cut off or not a safetensors file");
        let (length, rest) = bytes.split_first_chunk::<8>().ok_or_else(damaged)?;
        let length = usize::try_from(u64::from_le_bytes(*length)).map_err(|_| damaged())?;
        let header = rest.get(..length).ok_or_else(damaged)?;
        let header = serde_json::from_slice(header).map_err(|_| damaged())?;
        Ok(Self {
            path: path.to_path_buf(),
            bytes,
            data: 8 + length,
            header,
        })
    }

    pub fn damaged(&self, what: impl std::fmt::Display) -> Fault {
        Fault::damaged(&self.path, what)
    }

    pub fn dims(&self, name: &str) -> Option<Vec<usize>> {
        self.header[name]["shape"]
            .as_array()?
            .iter()
            .map(|d| usize::try_from(d.as_u64()?).ok())
            .collect()
    }

    fn raw(&self, name: &str, kind: &str) -> Option<&[u8]> {
        let entry = &self.header[name];
        if entry["dtype"].as_str()? != kind {
            return None;
        }
        let end = |i: usize| usize::try_from(entry["data_offsets"][i].as_u64()?).ok();
        self.bytes.get(self.data..)?.get(end(0)?..end(1)?)
    }

    pub fn floats(&self, name: &str, dims: &[usize]) -> Result<Vec<f32>> {
        let raw = self
            .raw(name, "F32")
            .filter(|_| self.dims(name).is_some_and(|d| d == dims))
            .ok_or_else(|| self.damaged(format!("{name} is not in it as it should be")))?;
        let (fours, _) = raw.as_chunks::<4>();
        if fours.len() != dims.iter().product::<usize>() {
            return Err(self.damaged(format!("{name} is cut off")));
        }
        Ok(fours.iter().map(|b| f32::from_le_bytes(*b)).collect())
    }

    pub fn whole(&self, name: &str) -> Option<u64> {
        let first = self.raw(name, "I64")?.first_chunk::<8>()?;
        u64::try_from(i64::from_le_bytes(*first)).ok()
    }
}
