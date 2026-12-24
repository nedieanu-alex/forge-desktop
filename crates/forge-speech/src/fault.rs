use std::path::Path;

pub type Result<T> = std::result::Result<T, Fault>;

#[derive(Debug, thiserror::Error)]
pub enum Fault {
    #[error("{file} could not be read: {source}")]
    Unreadable {
        file: String,
        source: std::io::Error,
    },
    #[error("{file} is not the file it should be: {what}")]
    Damaged { file: String, what: String },
    #[error("a model stopped: {0}")]
    Model(#[from] xn::Error),
    #[error("{0} did not start")]
    Thread(&'static str),
}

impl Fault {
    pub fn damaged(file: &Path, what: impl std::fmt::Display) -> Self {
        Self::Damaged {
            file: name(file),
            what: what.to_string(),
        }
    }

    pub fn unreadable(file: &Path, source: std::io::Error) -> Self {
        Self::Unreadable {
            file: name(file),
            source,
        }
    }

    pub fn plain(&self) -> String {
        match self {
            Self::Unreadable { file, .. } | Self::Damaged { file, .. } => format!(
                "A voice file is missing or damaged ({file}). Remove the voice in Settings and download it again."
            ),
            Self::Model(_) | Self::Thread(_) => {
                "The voice ran into a problem and stopped. Leave this screen and open it again."
                    .to_owned()
            }
        }
    }
}

fn name(file: &Path) -> String {
    file.file_name()
        .unwrap_or(file.as_os_str())
        .to_string_lossy()
        .into_owned()
}
