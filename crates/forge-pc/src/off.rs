use crate::types::{PcApp, PcAppId, PcControl, PcDriver, PcError, PcLook, PcRef, PcStep, PcTree};

#[derive(Debug)]
pub(crate) struct Unavailable;

fn off<T>() -> Result<T, PcError> {
    Err(PcError::Unavailable {
        why: "it works on Windows, macOS and Linux only".to_owned(),
    })
}

impl PcDriver for Unavailable {
    fn apps(&self) -> Result<Vec<PcApp>, PcError> {
        off()
    }

    fn app(&self, _app: &PcAppId) -> Result<PcApp, PcError> {
        off()
    }

    fn read(&self, _app: &PcAppId, _find: Option<&str>) -> Result<PcTree, PcError> {
        off()
    }

    fn look(&self, _app: &PcAppId, _at: PcRef) -> Result<PcLook, PcError> {
        off()
    }

    fn act(&self, _app: &PcAppId, _step: &PcStep, _seen: &PcControl) -> Result<(), PcError> {
        off()
    }

    fn person_is_in(&self, _app: &PcAppId) -> Result<bool, PcError> {
        off()
    }

    fn language(&self) -> Option<String> {
        None
    }

    fn drop_refs(&self) {}

    fn rest(&self) {}
}
