pub mod brief;
pub mod capture;
pub mod export;
pub mod kind;
pub mod paths;
pub mod rea;
pub mod readiness;
pub mod status;

pub use paths::{EvidencePaths, PathError};

#[derive(Debug, thiserror::Error)]
pub enum EvidenceError {
    #[error("{what} is not built yet")]
    NotBuilt { what: &'static str },
    #[error(transparent)]
    Path(#[from] PathError),
}
