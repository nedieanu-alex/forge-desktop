use std::future::Future;
use std::pin::Pin;

use forge_core::ipc_m8::ThemeKind;
use forge_core::views_m8::StoreRow;

pub(crate) type StoreFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, StoreError>> + Send + 'a>>;

#[derive(Debug, thiserror::Error)]
pub(crate) enum StoreError {
    #[error("it is not connected yet; import a theme file or folder instead")]
    NotConnected,
    #[cfg_attr(not(test), allow(dead_code))]
    #[error("{0}")]
    Failed(String),
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Download {
    Theme(Vec<u8>),
    Icons {
        manifest: Vec<u8>,
        files: Vec<(String, Vec<u8>)>,
    },
}

impl Download {
    pub(crate) fn bytes(&self) -> usize {
        match self {
            Download::Theme(bytes) => bytes.len(),
            Download::Icons { manifest, files } => {
                manifest.len() + files.iter().map(|(_, bytes)| bytes.len()).sum::<usize>()
            }
        }
    }
}

pub(crate) trait ZedStore: Send + Sync {
    fn search<'a>(&'a self, query: &'a str) -> StoreFuture<'a, Vec<StoreRow>>;

    fn download<'a>(&'a self, id: &'a str, kind: ThemeKind) -> StoreFuture<'a, Download>;
}

pub(crate) struct NotConnected;

impl ZedStore for NotConnected {
    fn search<'a>(&'a self, _query: &'a str) -> StoreFuture<'a, Vec<StoreRow>> {
        Box::pin(async { Err(StoreError::NotConnected) })
    }

    fn download<'a>(&'a self, _id: &'a str, _kind: ThemeKind) -> StoreFuture<'a, Download> {
        Box::pin(async { Err(StoreError::NotConnected) })
    }
}
