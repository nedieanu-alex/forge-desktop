pub mod exec;
pub mod form;
pub mod hook;
pub mod interp;
pub mod load;
pub mod model;
pub mod plain;
pub mod redact;
pub mod runner;
pub mod schedule;
pub mod schema_doc;
pub mod smoke;
pub mod templates;
pub mod validate;

use std::path::PathBuf;

pub use load::{Loaded, Problem, hash, list, load};
pub use validate::{ValidateCtx, validate};

pub const NOT_BUILT: &str = forge_core::ipc_workflow::NOT_BUILT;

#[derive(Debug, thiserror::Error)]
pub enum AutoError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot write {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path} is {bytes} bytes; a workflow file holds at most {max}")]
    TooLarge {
        path: PathBuf,
        bytes: u64,
        max: usize,
    },
    #[error("a project holds at most {max} workflows")]
    TooMany { max: usize },
    #[error("{0}")]
    NotBuilt(&'static str),
}
